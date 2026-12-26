//! How long you were typing before each prompt.
//!
//! A long prompt may have taken minutes to write or a second to paste, and no agent says
//! which. So presence, which already asks the OS once a second how long ago the last input
//! was, notes here when that input was typing in an agent app. The notes are times, kept in
//! memory for [`KEPT_SECS`] and never written down. What's recorded is one number
//! ([`hindsight_core::EventMeta::input_secs`]):
//!
//! * on a prompt, how many seconds you typed (or dictated, see [`Dictation`]) before it,
//!   since the prompt before, leaving out what you typed into a file ([`Prompt::edits`]);
//! * on input in an agent app, how many since the last such event. Only used for prompts sent
//!   to an agent on another computer, which can't see this one's typing.
//!
//! Prompts are recorded by `emit` (a process of its own), or read from a transcript after the
//! fact, so none of them has the notes at hand. They're stored without the number, and the
//! daemon adds it by the prompt's own time ([`fill`]): every few seconds while you type, and
//! at the latest right before the event is sealed for upload, after which it can't change.
//!
//! **Privacy:** which keys were pressed is never known here. The OS only says that there was
//! input; whether the mouse pointer moved (or, on macOS, how long ago any key was pressed)
//! tells typing from scrolling and clicking around. Of a microphone it only says whether one
//! is in use, never what it hears.
//!
//! No number means it wasn't measured, and the prompt's length decides as it always did: the
//! notes don't go back far enough (the daemon had just started, the computer slept, the prompt
//! was found late), or the desktop can't say which app is in front.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration as StdDuration;

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use hindsight_core::attention::{EDIT_BATCH_SECS, WRITING_LOOKBACK_SECS};

use crate::db::Db;

/// Prompts found this late (queued while the agent worked, or read from a transcript) are
/// still measured in full.
const LATE_SECS: i64 = 5 * 60;

/// How long typing is remembered: as far back as it counts for a prompt, and longer for
/// prompts found late.
const KEPT_SECS: i64 = WRITING_LOOKBACK_SECS + LATE_SECS;

/// Typing has to be known for this long before a prompt (or since the one before it) to say
/// how long writing it took. Most prompts take less.
const KNOWN_SECS: i64 = 5 * 60;

/// A pause in your typing up to this long is still writing: finding the next words.
const PAUSE_SECS: i64 = 10;

/// Samples further apart than this mean the computer slept or the OS stopped answering, so
/// what happened in between isn't known.
const MAX_SAMPLE_GAP_SECS: i64 = 15;

/// While you give no input, samples are this far apart at most, so typing up to a prompt this
/// long after the last sample may not be noted yet.
const SAMPLE_LAG_SECS: i64 = 6;

/// Typing an input event may count, at most: presence writes one down this often while you
/// keep at it.
const BLOCK_SECS: i64 = 20;

/// A prompt is measured once it's this old, unless it's about to be sealed: your editor says
/// what you typed into files a little later ([`EDIT_BATCH_SECS`]).
const SETTLED_SECS: i64 = EDIT_BATCH_SECS + 5;

/// Dictation in one go counts for at most this long, in case a microphone is left on.
const MAX_DICTATION_SECS: i64 = 5 * 60;

/// Where the input since the last sample went, if there was any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// The keyboard, in an agent app.
    Typing,
    /// Your voice, in an agent app.
    Dictating,
    /// The mouse, or another app.
    Other,
    /// This desktop can't say which app is in front.
    Unknown,
}

/// How long you spent writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Written {
    /// Seconds of typing and dictating, short pauses included.
    pub secs: u32,
    /// How many of those you were dictating.
    pub dictated: u32,
}

impl Written {
    pub fn note(self, meta: &mut hindsight_core::EventMeta) {
        meta.input_secs = Some(self.secs);
        meta.dictated_secs = (self.dictated > 0).then_some(self.dictated);
    }
}

/// Tells when you're dictating: a microphone is in use that was turned on while an agent app
/// was in front. That leaves out a call, which starts in another app, and a microphone that is
/// always on (a noise filter). Dictation gives no input of its own while you speak, and its
/// text arrives all at once, which looks exactly like a paste.
#[derive(Debug, Default)]
pub struct Dictation {
    /// The microphones in use a sample ago. `None` before the first.
    before: Option<BTreeSet<String>>,
    /// The ones turned on in an agent app, and when the last of them was.
    with: BTreeSet<String>,
    since: DateTime<Utc>,
}

impl Dictation {
    /// Whether what's in front matters for the microphones now `in_use`.
    pub fn asks(&self, in_use: &BTreeSet<String>) -> bool {
        !self.with.is_empty()
            || self
                .before
                .as_ref()
                .is_some_and(|before| !in_use.is_subset(before))
    }

    /// One sample: the microphones `in_use`, and whether an `agent_app` is in front. Whether
    /// you're dictating into it.
    pub fn step(&mut self, now: DateTime<Utc>, in_use: BTreeSet<String>, agent_app: bool) -> bool {
        self.with.retain(|mic| in_use.contains(mic));
        if let Some(before) = self.before.as_ref().filter(|_| agent_app) {
            for mic in in_use.difference(before) {
                self.with.insert(mic.clone());
                self.since = now;
            }
        }
        self.before = Some(in_use);
        if now - self.since > Duration::seconds(MAX_DICTATION_SECS) {
            self.with.clear();
        }
        agent_app && !self.with.is_empty()
    }
}

/// A prompt to measure, in unix milliseconds.
#[derive(Debug, Default)]
pub struct Prompt {
    pub at: i64,
    /// When the prompt before it was sent.
    pub previous: Option<i64>,
    /// Typing after this went to a later prompt that can't change any more. This one was found
    /// after that one was sealed.
    pub taken_from: Option<i64>,
    /// When your editor said you typed into a file: each says so of the [`EDIT_BATCH_SECS`]
    /// before it. That was writing code, not the prompt.
    pub edits: Vec<i64>,
}

impl Prompt {
    /// Whether what you typed at `t` can have been this prompt.
    fn may_have(&self, t: i64) -> bool {
        // The two clocks round differently.
        let edited = |&e: &i64| t > e - EDIT_BATCH_SECS * 1000 && t <= e + 500;
        self.taken_from.is_none_or(|taken| t <= taken) && !self.edits.iter().any(edited)
    }
}

/// When you were writing. Times are in unix milliseconds.
#[derive(Debug, Default)]
pub struct Samples {
    /// The last input of each sample that saw typing or dictation, oldest first, and whether
    /// it was dictation.
    typed: VecDeque<(i64, bool)>,
    /// Everything between these two is known: the first sample in a row, and the last.
    since: Option<i64>,
    until: i64,
}

impl Samples {
    pub const fn new() -> Self {
        Samples {
            typed: VecDeque::new(),
            since: None,
            until: 0,
        }
    }

    /// One sample: `idle` is how long ago the last input was, `input` where it went (`None`
    /// if presence saw nothing new).
    pub fn step(&mut self, now: DateTime<Utc>, idle: Option<StdDuration>, input: Option<Input>) {
        let now = now.timestamp_millis();
        let before = std::mem::replace(&mut self.until, now);
        let idle = idle.and_then(|i| i64::try_from(i.as_millis()).ok());
        let (Some(idle), false) = (idle, input == Some(Input::Unknown)) else {
            self.typed.clear();
            self.since = None;
            return;
        };
        let in_a_row = (0..=MAX_SAMPLE_GAP_SECS * 1000).contains(&(now - before));
        let since = match self.since {
            Some(since) if in_a_row => since,
            _ => {
                self.typed.clear();
                self.since = Some(now);
                return;
            }
        };
        let at = now - idle;
        match input {
            Some(Input::Typing) if at > before => self.typed.push_back((at, false)),
            // You're speaking right now, however long ago you last touched anything.
            Some(Input::Dictating) => self.typed.push_back((now, true)),
            _ => {}
        }
        let oldest = now - KEPT_SECS * 1000;
        while self.typed.front().is_some_and(|&(t, _)| t < oldest) {
            self.typed.pop_front();
        }
        self.since = Some(since.max(oldest));
    }

    /// Whether you wrote in the last minute or two, so a prompt may just have been sent.
    fn recent(&self) -> bool {
        self.typed
            .back()
            .is_some_and(|&(t, _)| self.until - t < 120_000)
    }

    /// The writing in `(from, to]` that `counts`, pauses up to [`PAUSE_SECS`] included. With
    /// `carry_on`, a pause that began before `from` counts from there. `None` if any of that
    /// time isn't known.
    fn written(
        &self,
        from: i64,
        to: i64,
        carry_on: bool,
        counts: impl Fn(i64) -> bool,
    ) -> Option<Written> {
        if self.since? > from || to - self.until > SAMPLE_LAG_SECS * 1000 {
            return None;
        }
        let first = self.typed.partition_point(|&(t, _)| t <= from);
        let mut last = first
            .checked_sub(1)
            .filter(|_| carry_on)
            .map(|i| self.typed[i].0);
        let (mut ms, mut dictated) = (0, 0);
        for &(t, voice) in self.typed.range(first..).take_while(|&&(t, _)| t <= to) {
            if !counts(t) {
                last = None;
                continue;
            }
            let took = match last {
                Some(l) if t - l <= PAUSE_SECS * 1000 => t - l.max(from),
                // A key on its own: the second it was pressed in.
                _ => 1000,
            };
            ms += took;
            if voice {
                dictated += took;
            }
            last = Some(t);
        }
        let secs = |ms: i64| u32::try_from((ms.min(to - from) + 500) / 1000).ok();
        Some(Written {
            secs: secs(ms)?,
            dictated: secs(dictated)?,
        })
    }

    /// The writing before `prompt`, since the one before it.
    fn before_prompt(&self, prompt: &Prompt) -> Option<Written> {
        let at = prompt.at;
        let from = at - WRITING_LOOKBACK_SECS * 1000;
        let from = prompt.previous.map_or(from, |p| p.max(from));
        // What's known since, if that's long enough.
        let since = self.since.filter(|&s| s <= at - KNOWN_SECS * 1000);
        let from = since.map_or(from, |s| s.max(from));
        self.written(from, at, false, |t| prompt.may_have(t))
    }

    /// The writing up to the input at `at`, since the one recorded at `previous`.
    fn before_input(&self, at: i64, previous: Option<i64>) -> Option<Written> {
        let from = at - BLOCK_SECS * 1000;
        self.written(previous.map_or(from, |p| p.max(from)), at, true, |_| true)
    }
}

/// This daemon's samples. Empty in every other process (`emit`, `sync`), where nothing is
/// ever measured.
static SAMPLES: Mutex<Samples> = Mutex::new(Samples::new());

fn samples() -> MutexGuard<'static, Samples> {
    SAMPLES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Note one of presence's samples (see [`Samples::step`]).
pub fn sample(now: DateTime<Utc>, idle: Option<StdDuration>, input: Option<Input>) {
    samples().step(now, idle, input);
}

/// The writing up to the input at `at`, since the one recorded at `previous`, once the server
/// takes it.
pub fn before_input(
    db: &Db,
    at: DateTime<Utc>,
    previous: Option<DateTime<Utc>>,
) -> Option<Written> {
    crate::sync::stored_rules(db).typing.then(|| {
        samples().before_input(
            at.timestamp_millis(),
            previous.map(|p| p.timestamp_millis()),
        )
    })?
}

/// Add how long you typed to the prompts that don't say, if you typed lately.
pub fn fill_recent(db: &Db) -> Result<()> {
    let samples = samples();
    if samples.recent() {
        fill_from(db, &samples, false)?;
    }
    Ok(())
}

/// Add how long you typed to the prompts that don't say, before they're sealed.
pub fn fill(db: &Db) -> Result<()> {
    fill_from(db, &samples(), true)
}

/// `sealing`: there's no later. Otherwise a prompt waits [`SETTLED_SECS`], for the key that sent
/// it and for what your editor has to say.
fn fill_from(db: &Db, samples: &Samples, sealing: bool) -> Result<()> {
    if samples.since.is_none() || !crate::sync::stored_rules(db).typing {
        return Ok(());
    }
    db.measure_prompts(|prompt| {
        if !sealing && prompt.at > samples.until - SETTLED_SECS * 1000 {
            return None;
        }
        samples.before_prompt(prompt)
    })
}

/// How far back a prompt can be found and still be measured.
pub const MAX_LATE: Duration = Duration::seconds(KEPT_SECS - KNOWN_SECS);

#[cfg(test)]
mod tests {
    use super::*;
    use hindsight_core::{Event, EventKind, Source};

    const START: i64 = 1_790_000_000;

    fn ts(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(START + secs, 0).unwrap()
    }
    fn ms(secs: i64) -> i64 {
        ts(secs).timestamp_millis()
    }

    /// A sample a second over `[0, to]`, with `input(second)` right before each.
    fn sampled(to: i64, input: impl Fn(i64) -> Option<Input>) -> Samples {
        let mut s = Samples::new();
        let mut last = 0;
        for t in 0..=to {
            let i = input(t);
            if i.is_some() {
                last = t;
            }
            let idle = StdDuration::from_millis((t - last) as u64 * 1000 + 100);
            s.step(ts(t), Some(idle), i);
        }
        s
    }

    fn typed(s: &Samples, at: i64, previous: Option<i64>) -> Option<u32> {
        let prompt = Prompt {
            at,
            previous,
            ..Prompt::default()
        };
        s.before_prompt(&prompt).map(|w| w.secs)
    }

    fn typing(on: bool) -> Option<Input> {
        on.then_some(Input::Typing)
    }

    #[test]
    fn typing_counts_with_its_short_pauses() {
        // 40 seconds of typing, 8 to think, 30 more, then Enter.
        let s = sampled(500, |t| {
            typing((400..440).contains(&t) || (448..=478).contains(&t))
        });
        assert_eq!(typed(&s, ms(478), None), Some(79));
        // A long pause isn't writing.
        let s = sampled(500, |t| {
            typing((400..410).contains(&t) || (450..460).contains(&t))
        });
        assert_eq!(typed(&s, ms(460), None), Some(20));
    }

    #[test]
    fn scrolling_and_pasting_is_only_the_paste() {
        let s = sampled(500, |t| match t {
            400..=460 => Some(Input::Other),
            463 | 464 => Some(Input::Typing),
            _ => None,
        });
        assert_eq!(typed(&s, ms(465), None), Some(2));
        // Sent with a click after pasting with one: nothing typed, which was measured.
        let s = sampled(500, |t| (t > 400).then_some(Input::Other));
        assert_eq!(typed(&s, ms(465), None), Some(0));
    }

    #[test]
    fn typing_counts_for_one_prompt_only() {
        let s = sampled(500, |t| typing((400..=430).contains(&t) || t == 441));
        assert_eq!(typed(&s, ms(431), None), Some(31));
        assert_eq!(typed(&s, ms(442), Some(ms(431))), Some(1));
        // Nor does typing from more than ten minutes before.
        let s = sampled(800, |t| typing((50..100).contains(&t)));
        assert_eq!(typed(&s, ms(750), None), Some(0));
    }

    #[test]
    fn a_long_prompt_is_measured_in_full() {
        let s = sampled(1_000, |t| typing((400..=880).contains(&t)));
        assert_eq!(typed(&s, ms(881), None), Some(481));
        // Found minutes later.
        let s = sampled(1_180, |t| typing((400..=880).contains(&t)));
        assert_eq!(typed(&s, ms(881), None), Some(481));
    }

    #[test]
    fn what_was_not_watched_is_not_measured() {
        let s = sampled(1_000, |t| typing(t > 900));
        assert_eq!(typed(&s, ms(1_000), None), Some(100));
        // Found too late, or sent before the daemon had started.
        assert_eq!(typed(&s, ms(300), None), None);
        assert_eq!(typed(&s, ms(700), None), Some(0));
        // Far ahead of the last sample.
        assert_eq!(typed(&s, ms(1_010), None), None);
        assert_eq!(typed(&sampled(200, |_| None), ms(200), None), None);
        // Unless the last prompt was after it started.
        let s = sampled(200, |t| typing(t > 190));
        assert_eq!(typed(&s, ms(200), Some(ms(100))), Some(10));

        // Asleep in between.
        let mut s = sampled(500, |t| typing(t > 400));
        s.step(ts(600), Some(StdDuration::ZERO), Some(Input::Typing));
        s.step(ts(601), Some(StdDuration::ZERO), Some(Input::Typing));
        assert_eq!(typed(&s, ms(601), None), None);
        // A desktop that can't say which app is in front, or how long you've been idle.
        assert_eq!(
            typed(&sampled(500, |_| Some(Input::Unknown)), ms(500), None),
            None
        );
        let mut s = sampled(500, |t| typing(t > 400));
        s.step(ts(501), None, None);
        assert_eq!(typed(&s, ms(501), None), None);
    }

    #[test]
    fn typing_is_forgotten_after_fifteen_minutes() {
        let s = sampled(5_000, |_| Some(Input::Typing));
        assert!(s.typed.len() as i64 <= KEPT_SECS + 1, "{}", s.typed.len());
        assert_eq!(s.since, Some(ms(5_000) - KEPT_SECS * 1000));
    }

    #[test]
    fn blocks_of_input_add_up_to_the_typing() {
        let s = sampled(500, |t| typing((400..=460).contains(&t)));
        let blocks: Vec<_> = (415..=460)
            .step_by(15)
            .map(|t| s.before_input(ms(t), Some(ms(t - 15))).map(|w| w.secs))
            .collect();
        assert_eq!(blocks, [Some(15); 4]);
        // The first input in a while.
        let first = s.before_input(ms(400), Some(ms(50)));
        assert_eq!(first.map(|w| w.secs), Some(1));
        assert_eq!(s.before_input(ms(5), None), None);
    }

    #[test]
    fn dictating_is_writing_though_the_keyboard_is_quiet() {
        // The hotkey, a minute of speech, its text all at once, two words fixed, Enter.
        let s = sampled(500, |t| match t {
            400 => Some(Input::Typing),
            401..=460 => Some(Input::Dictating),
            463..=470 => Some(Input::Typing),
            _ => None,
        });
        let prompt = Prompt {
            at: ms(471),
            ..Prompt::default()
        };
        let w = s.before_prompt(&prompt).unwrap();
        assert_eq!((w.secs, w.dictated), (71, 60));
        // On a prompt only typed there's nothing to say about it.
        let mut meta = hindsight_core::EventMeta::default();
        w.note(&mut meta);
        assert_eq!((meta.input_secs, meta.dictated_secs), (Some(71), Some(60)));
        Written {
            secs: 5,
            dictated: 0,
        }
        .note(&mut meta);
        assert_eq!((meta.input_secs, meta.dictated_secs), (Some(5), None));
    }

    #[test]
    fn a_microphone_turned_on_in_an_agent_app_is_dictation() {
        let mics =
            |names: &[&str]| -> BTreeSet<String> { names.iter().map(|n| n.to_string()).collect() };
        let mut d = Dictation::default();
        // A noise filter that was on all along.
        assert!(!d.step(ts(0), mics(&["filter"]), true));
        assert!(!d.asks(&mics(&["filter"])));
        assert!(!d.step(ts(1), mics(&["filter"]), true));
        // Dictation, until it's turned off.
        assert!(d.asks(&mics(&["filter", "dictation"])));
        assert!(d.step(ts(2), mics(&["filter", "dictation"]), true));
        assert!(d.asks(&mics(&["filter", "dictation"])));
        assert!(d.step(ts(40), mics(&["filter", "dictation"]), true));
        // Speaking into another app isn't writing a prompt.
        assert!(!d.step(ts(41), mics(&["filter", "dictation"]), false));
        assert!(d.step(ts(42), mics(&["filter", "dictation"]), true));
        assert!(!d.step(ts(43), mics(&["filter"]), true));
        assert!(!d.asks(&mics(&["filter"])));

        // A call starts in its own app, and goes on while you're back in the editor.
        assert!(!d.step(ts(50), mics(&["call"]), false));
        assert!(!d.step(ts(60), mics(&["call"]), true));
        // Dictating during it still counts.
        assert!(d.step(ts(61), mics(&["call", "dictation"]), true));
        assert!(!d.step(ts(62), mics(&["call"]), true));

        // Left on.
        assert!(d.step(ts(100), mics(&["dictation"]), true));
        assert!(d.step(ts(400), mics(&["dictation"]), true));
        assert!(!d.step(ts(401), mics(&["dictation"]), true));
        assert!(!d.step(ts(900), mics(&["dictation"]), true));
    }

    fn prompt(at: DateTime<Utc>) -> Event {
        let mut e = Event::new(at, Source::ClaudeCode, EventKind::PromptSubmitted);
        e.meta.text_len = Some(300);
        e
    }

    fn measured(db: &Db) -> Vec<Option<u32>> {
        db.events_since(ts(0))
            .unwrap()
            .iter()
            .filter(|e| e.kind == EventKind::PromptSubmitted)
            .map(|e| e.meta.input_secs)
            .collect()
    }

    /// Your editor's report that you typed in a file, `permille` of it.
    fn edit(at: DateTime<Utc>, permille: u16) -> Event {
        let mut e = Event::new(at, Source::Editor, EventKind::EditorActivity);
        (e.meta.text_len, e.meta.typed_permille) = (Some(60), Some(permille));
        e
    }

    #[test]
    fn typing_code_is_not_writing_the_next_prompt() {
        let db = Db::open_in_memory().unwrap();
        crate::sync::save_rules(&db, Default::default()).unwrap();
        db.insert_event(&prompt(ts(0))).unwrap();
        // Five minutes of code, then watching the agent, then a paste and Enter.
        let s = sampled(700, |t| match t {
            31..=330 | 599 | 600 => Some(Input::Typing),
            331..=598 => Some(Input::Other),
            _ => None,
        });
        for at in (45..=330).step_by(15) {
            db.insert_event(&edit(ts(at), 1000)).unwrap();
        }
        db.insert_event(&prompt(ts(600))).unwrap();
        fill_from(&db, &s, true).unwrap();
        assert_eq!(measured(&db)[1], Some(2));
    }

    #[test]
    fn a_prompt_begun_before_a_fix_in_the_code_keeps_its_writing() {
        let db = Db::open_in_memory().unwrap();
        crate::sync::save_rules(&db, Default::default()).unwrap();
        // A minute of the prompt, a word fixed in a file, the rest of the prompt.
        let s = sampled(700, |t| {
            typing((400..460).contains(&t) || (480..485).contains(&t) || (500..520).contains(&t))
        });
        db.insert_event(&edit(ts(484), 1000)).unwrap();
        // The agent's own edit of an open file isn't yours.
        db.insert_event(&edit(ts(450), 0)).unwrap();
        db.insert_event(&prompt(ts(520))).unwrap();
        fill_from(&db, &s, true).unwrap();
        assert_eq!(measured(&db), [Some(80)]);
    }

    #[test]
    fn a_prompt_found_late_shares_no_typing_with_the_next() {
        // A long prompt that waits in a queue, and a short one to another session.
        let s = sampled(700, |t| {
            typing((400..600).contains(&t) || (640..655).contains(&t))
        });
        for sealed in [false, true] {
            let db = Db::open_in_memory().unwrap();
            crate::sync::save_rules(&db, Default::default()).unwrap();
            db.insert_event(&prompt(ts(655))).unwrap();
            fill_from(&db, &s, false).unwrap();
            assert_eq!(measured(&db), [Some(215)], "it's all there is so far");
            if sealed {
                db.seal_pending().unwrap();
            }
            db.insert_event(&prompt(ts(600))).unwrap();
            fill_from(&db, &s, false).unwrap();
            let shared = if sealed { [0, 215] } else { [200, 15] };
            assert_eq!(measured(&db), shared.map(Some), "sealed: {sealed}");
            // And that's how it stays.
            fill_from(&db, &s, true).unwrap();
            assert_eq!(measured(&db), shared.map(Some));
        }
    }

    #[test]
    fn prompts_get_the_typing_before_them_until_they_are_sealed() {
        let db = Db::open_in_memory().unwrap();
        let s = sampled(500, |t| typing((400..=430).contains(&t) || t == 470));
        db.insert_event(&prompt(ts(200))).unwrap();
        db.seal_pending().unwrap();
        // One stored by `emit`, one found in a transcript, and one sent this very second.
        for at in [431, 471, 501] {
            db.insert_event(&prompt(ts(at))).unwrap();
        }

        // A server that doesn't say it takes this gets none: it would refuse the upload, and a
        // sealed event can't be changed.
        for old in [
            r#"{"window_s":35,"confirm_s":20}"#,
            r#"{"window_s":35,"confirm_s":20,"testing":true,"previews":true}"#,
        ] {
            crate::sync::save_rules(&db, serde_json::from_str(old).unwrap()).unwrap();
            fill_from(&db, &s, true).unwrap();
            assert_eq!(measured(&db), [None; 4]);
        }

        crate::sync::save_rules(&db, Default::default()).unwrap();
        fill_from(&db, &s, false).unwrap();
        assert_eq!(measured(&db), [None, Some(31), Some(1), None]);
        // About to be sealed: the newest can't wait for the next sample.
        fill_from(&db, &s, true).unwrap();
        assert_eq!(measured(&db), [None, Some(31), Some(1), Some(0)]);

        // Sealed, it stays as it is, and the chain holds.
        db.insert_event(&prompt(ts(502))).unwrap();
        db.seal_pending().unwrap();
        fill_from(&db, &s, true).unwrap();
        assert_eq!(measured(&db)[4], None);
        assert_eq!(db.verify_chain().unwrap(), Ok(2));
    }
}
