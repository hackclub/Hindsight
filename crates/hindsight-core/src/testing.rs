//! Testing time: trying out what you're building, in your own app or on your local site.
//!
//! The daemon records when a test starts ([`EventKind::TestStarted`]) and the input you gave
//! it ([`EventKind::TestInput`]), and this turns those moments into time. What counts:
//!
//! * **Input.** The time between two inputs of one test, at most the attention window apart:
//!   the rule Hands-on time follows. Coming to the app is an input (you clicked it), and so
//!   is leaving it, so a test of a few seconds counts too.
//! * **You came back to the work.** A test counts once you do something in its project within
//!   the contribution window (5 minutes) after it: a prompt, an edit, a review, a commit, an
//!   answer to Byte. Of a long one, the last [`MAX_SESSION_SECS`] before that. Until then
//!   it isn't counted, because nothing tells it from playing.
//! * **Wherever the site is open.** A preview tab in your editor
//!   ([`TestKind::Preview`]) is a test like any other. Presence sees your input there too,
//!   since the editor is an agent app, and it earns no Hands-on time on its own (see
//!   [`crate::attention`]).
//! * **Something changed.** Tests draw on a budget that a code change opens
//!   ([`budget_secs`]): [`MIN_BUDGET_SECS`], plus a second for every [`LINES_PER_SEC`]
//!   changed lines, up to [`MAX_BUDGET_SECS`]. A change is worth testing for
//!   [`CHANGE_LASTS_SECS`]; testing the same code again only uses what's left.
//! * **It wasn't tested already.** A test says which code it was of
//!   ([`crate::event::EventMeta::code_hash`]). Code that was tested in the last
//!   [`CHANGE_LASTS_SECS`] opens no new budget: a change that was undone, or a command that
//!   changed nothing.
//! * **It runs the change.** A program built [`OLD_BUILD_SECS`] before its test or longer ago
//!   can't have the change in it, though what it loads may: [`MIN_BUDGET_SECS`] at most.
//! * **At most [`MAX_HOUR_SECS`] in a clock hour**, of all projects together
//!   ([`cap_hours`]), so the smallest budgets don't add up to hours of play.
//! * **One budget for each time you came back.** An agent changing code all night opens one
//!   budget, not one for every edit: everything between two of your contributions shares it.
//!   A quick reply ("works, continue") confirms at most [`QUICK_REPLY_MAX_SECS`].
//!
//! Every input to this is within a few hours of the time it decides, so the server can
//! recompute a day from the events around it.

use std::collections::{BTreeMap, HashMap};

use crate::attention::{Device, Segs, Span, QUICK_REPLY_SECS};
use crate::event::{Event, EventKind, Source, TestKind};

/// Testing counts for this long after a change, however small...
pub const MIN_BUDGET_SECS: u64 = 2 * 60;
/// ...plus a second for each this many changed lines...
pub const LINES_PER_SEC: u64 = 2;
/// ...up to this long.
pub const MAX_BUDGET_SECS: u64 = 10 * 60;

/// How long after a change testing it counts.
pub const CHANGE_LASTS_SECS: i64 = 2 * 60 * 60;

/// How long before you came back a test may lie and still count.
pub const MAX_SESSION_SECS: i64 = 30 * 60;

/// The most a quick reply confirms: what it's worth to Hands-on, either side of it.
pub const QUICK_REPLY_MAX_SECS: i64 = 2 * QUICK_REPLY_SECS;

/// A program built this long before its test isn't what you're working on.
pub const OLD_BUILD_SECS: u64 = 24 * 60 * 60;

/// The most testing that counts in a clock hour. By the clock, and not in any 60 minutes, so
/// what counts in one hour never depends on the hour before it.
pub const MAX_HOUR_SECS: i64 = 20 * 60;

/// How far forward in time an event can change testing time: a change opens a budget for
/// [`CHANGE_LASTS_SECS`], and how much of it is left can depend on a test that long before.
pub const REACH_SECS: i64 = 2 * CHANGE_LASTS_SECS;

/// Editors report characters, not lines: this many make a line.
const CHARS_PER_LINE: u64 = 40;

/// How long testing counts after a change of `lines` lines.
pub fn budget_secs(lines: u64) -> u64 {
    (MIN_BUDGET_SECS + lines / LINES_PER_SEC).min(MAX_BUDGET_SECS)
}

/// A moment of a test, which only presence records: anything else saying so (a local
/// program posting to the daemon) can't earn time with it.
pub fn is_test(e: &Event) -> bool {
    matches!(e.kind, EventKind::TestStarted | EventKind::TestInput) && e.source == Source::Daemon
}

/// The time tests in an editor's preview tab took, whether it counts or not: from the first
/// moment to the last, over gaps of at most `window`, on any device.
pub(crate) fn previews(events: &[(Device, &Event)], window: i64) -> Vec<Span> {
    let mut open: HashMap<Device, i64> = HashMap::new();
    let mut out = Vec::new();
    for &(device, e) in events.iter().filter(|(_, e)| is_test(e)) {
        let t = e.ts.timestamp_millis();
        if e.meta.test_kind != Some(TestKind::Preview) {
            open.remove(&device);
            continue;
        }
        let before = open.insert(device, t);
        if let (EventKind::TestInput, Some(last)) = (e.kind, before) {
            if t > last && t - last <= window {
                out.push((last, t));
            }
        }
    }
    out
}

/// The names agents give the tool that runs commands. A command may have changed code or
/// not, and nothing says how much, so it opens the smallest budget.
fn runs_commands(tool: &str) -> bool {
    matches!(
        tool.to_ascii_lowercase().as_str(),
        "bash" | "shell" | "powershell" | "exec_command" | "run_shell_command" | "run_command"
    )
}

/// How many lines `e` changed, or `None` if it changed no code. Of an edit in an editor only
/// what you typed: a paste is a change, but its size is no work, and an agent's edit to an
/// open file is counted by the agent.
pub fn changed_lines(e: &Event) -> Option<u64> {
    let m = &e.meta;
    match e.kind {
        EventKind::ToolUsed if m.tool_failed == Some(true) => None,
        EventKind::ToolUsed => {
            let lines =
                u64::from(m.lines_added.unwrap_or(0)) + u64::from(m.lines_removed.unwrap_or(0));
            (lines > 0 || m.tool_name.as_deref().is_some_and(runs_commands)).then_some(lines)
        }
        EventKind::EditorActivity => {
            let typed = u64::from(m.text_len.unwrap_or(0))
                * u64::from(m.typed_permille.unwrap_or(0).min(1000))
                / 1000;
            Some(typed.div_ceil(CHARS_PER_LINE))
        }
        _ => None,
    }
}

/// Something you did to a project's code, which confirms the tests before it.
pub(crate) struct Return<'a> {
    pub at: i64,
    pub project: &'a str,
    /// A quick reply, or something you'd just written already.
    pub quick: bool,
}

/// Everything about one project that decides its testing time, in time order.
#[derive(Default)]
struct Project<'a> {
    /// Time between two inputs of a test, and whether it was in an old program.
    active: Vec<(Span, bool)>,
    /// Every moment of a test, and the code it was of where it says so.
    moments: Vec<(i64, Option<&'a str>)>,
    /// `(when, lines)`
    changes: Vec<(i64, u64)>,
    /// `(when, quick)`
    returns: Vec<(i64, bool)>,
}

/// The tests between two returns, which share a budget and are confirmed together.
#[derive(Default)]
struct Round {
    first: i64,
    last: i64,
    active: Vec<(Span, bool)>,
    /// It says what code it was of, and all of that was tested before.
    same_code: bool,
}

/// Whether a test that starts with `e` is of a program too old to be what you're building.
/// One that doesn't say when it was built doesn't get the benefit of the doubt.
fn is_old(e: &Event) -> bool {
    e.meta.test_kind == Some(TestKind::App)
        && e.meta.build_age_s.is_none_or(|s| s >= OLD_BUILD_SECS)
}

/// `tests` in time order, with no more than [`MAX_HOUR_SECS`] of each clock hour: the first.
pub(crate) fn cap_hours(tests: Segs) -> Segs {
    const HOUR: i64 = 60 * 60 * 1000;
    let mut out = Vec::new();
    let (mut hour, mut left) = (i64::MIN, 0);
    for ((mut s, e), project) in tests {
        while s < e {
            let h = s.div_euclid(HOUR);
            if h != hour {
                (hour, left) = (h, MAX_HOUR_SECS * 1000);
            }
            let end = e.min((h + 1) * HOUR);
            let counts = left.min(end - s);
            if counts > 0 {
                out.push(((s, s + counts), project.clone()));
                left -= counts;
            }
            s = end;
        }
    }
    out
}

/// Testing time that counts. `events` in time order; `window` is the attention window and
/// `confirm` how soon after a test you have to be back at the work, both in milliseconds.
pub(crate) fn credited(
    events: &[(Device, &Event)],
    returns: &[Return],
    window: i64,
    confirm: i64,
) -> Segs {
    let mut projects: BTreeMap<&str, Project<'_>> = BTreeMap::new();
    // Per device: the test going on there, its last moment, and if it's of an old program.
    let mut open: HashMap<Device, (&str, i64, bool)> = HashMap::new();
    for &(device, e) in events {
        let Some(name) = e.project.as_deref() else {
            continue;
        };
        let t = e.ts.timestamp_millis();
        if is_test(e) {
            let p = projects.entry(name).or_default();
            p.moments.push((t, e.meta.code_hash.as_deref()));
            let before = open.get(&device).copied();
            let old = match (e.kind, before) {
                (EventKind::TestInput, Some((.., old))) => old,
                _ => e.kind == EventKind::TestStarted && is_old(e),
            };
            open.insert(device, (name, t, old));
            if let (EventKind::TestInput, Some((same, last, _))) = (e.kind, before) {
                if same == name && t > last && t - last <= window {
                    p.active.push(((last, t), old));
                }
            }
        } else if let Some(lines) = changed_lines(e) {
            projects.entry(name).or_default().changes.push((t, lines));
        }
    }
    projects.retain(|_, p| !p.active.is_empty());
    if projects.is_empty() {
        return Vec::new();
    }
    for r in returns {
        if let Some(p) = projects.get_mut(r.project) {
            p.returns.push((r.at, r.quick));
        }
    }
    projects
        .into_iter()
        .flat_map(|(name, p)| {
            p.credited(confirm)
                .into_iter()
                .map(move |span| (span, Some(name.to_string())))
        })
        .collect()
}

impl Project<'_> {
    fn credited(mut self, confirm: i64) -> Vec<Span> {
        self.returns.sort_unstable();
        // The return that ends each round, by its place in `returns`.
        let next = |t: i64| self.returns.partition_point(|&(at, _)| at < t);
        let lasts = CHANGE_LASTS_SECS * 1000;
        let mut rounds: BTreeMap<usize, Round> = BTreeMap::new();
        // When each version of the code was last tested.
        let mut tested: HashMap<&str, i64> = HashMap::new();
        // The round going on, and if it has shown code that wasn't tested before.
        let mut new_code = (usize::MAX, false);
        for &(t, code) in &self.moments {
            let i = next(t);
            if new_code.0 != i {
                new_code = (i, false);
            }
            let r = rounds.entry(i).or_insert_with(|| Round {
                first: t,
                ..Round::default()
            });
            r.last = t;
            // The end of a test that says nothing (the computer slept) may be of new code.
            r.same_code = false;
            if let Some(code) = code {
                let before = tested.insert(code, t);
                new_code.1 |= before.is_none_or(|b| t - b > lasts);
                r.same_code = !new_code.1;
            }
        }
        for &(span, old) in &self.active {
            if let Some(r) = rounds.get_mut(&next(span.1)) {
                r.active.push((span, old));
            }
        }

        let mut out = Vec::new();
        // What's left of the budget, and when the change that opened it was made.
        let (mut left, mut changed_at) = (0, i64::MIN);
        let mut tested_to = i64::MIN;
        // A change that wasn't in the code yet when it was tested: an edit not saved.
        let mut unsaved: Option<i64> = None;
        for (i, r) in rounds {
            let oldest = r.first.saturating_sub(lasts);
            let from = tested_to.max(oldest);
            let new = self
                .changes
                .iter()
                .filter(|&&(t, _)| t > from && t <= r.last)
                .fold(None, |acc: Option<(i64, u64)>, &(t, lines)| {
                    let (_, sum) = acc.unwrap_or_default();
                    Some((t, sum.saturating_add(lines)))
                });
            if r.same_code {
                unsaved = new.map(|(t, _)| t).or(unsaved);
            }
            let new = new
                .or(unsaved.filter(|&t| t > oldest).map(|t| (t, 0)))
                .filter(|_| !r.same_code);
            if let Some((t, lines)) = new {
                unsaved = None;
                left = i64::try_from(budget_secs(lines) * 1000).unwrap_or(i64::MAX);
                changed_at = t;
            } else if r.first.saturating_sub(changed_at) > lasts {
                left = 0;
            }
            tested_to = r.last;

            let Some(&(back, quick)) = self.returns.get(i) else {
                continue;
            };
            if back - r.last > confirm {
                continue;
            }
            let mut allowed = if quick {
                left.min(QUICK_REPLY_MAX_SECS * 1000)
            } else {
                left
            };
            let mut allowed_old = MIN_BUDGET_SECS as i64 * 1000;
            for ((s, e), old) in r.active {
                let most = if old {
                    allowed.min(allowed_old)
                } else {
                    allowed
                };
                let s = s.max(back - MAX_SESSION_SECS * 1000);
                let e = e.min(s.saturating_add(most));
                if e > s {
                    out.push((s, e));
                    allowed -= e - s;
                    left -= e - s;
                    if old {
                        allowed_old -= e - s;
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention::{breakdown, AttentionConfig, CreditKind};
    use chrono::{DateTime, TimeZone, Utc};
    use EventKind::*;

    fn ts(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_790_000_000 + secs, 0).unwrap()
    }

    fn ev(kind: EventKind, secs: i64) -> Event {
        let source = match kind {
            TestStarted | TestInput | UserActive | FocusLost => Source::Daemon,
            _ => Source::ClaudeCode,
        };
        Event::new(ts(secs), source, kind).with_project(Some("game".into()))
    }

    fn edit(secs: i64, lines: u32) -> Event {
        let mut e = ev(ToolUsed, secs);
        e.meta.tool_name = Some("Edit".into());
        e.meta.lines_added = Some(lines);
        e
    }

    /// A test from `from` to `to` with input every 10 seconds and at the end.
    fn test(from: i64, to: i64) -> Vec<Event> {
        let mut out = vec![ev(TestStarted, from)];
        out.extend((from + 10..to).step_by(10).map(|s| ev(TestInput, s)));
        out.push(ev(TestInput, to));
        out
    }

    /// A prompt you typed, long enough to be a real one.
    fn prompt(secs: i64) -> [Event; 2] {
        prompt_of(secs, 200)
    }

    fn prompt_of(secs: i64, len: u32) -> [Event; 2] {
        let mut p = ev(PromptSubmitted, secs);
        p.meta.text_len = Some(len);
        [ev(UserActive, secs), p]
    }

    /// A test in an editor's preview tab: presence sees the same input.
    fn preview(from: i64, to: i64) -> Vec<Event> {
        let mut out = test(from, to);
        for e in &mut out {
            e.meta.test_kind = Some(TestKind::Preview);
        }
        out.extend((from..=to).step_by(12).map(|s| ev(UserActive, s)));
        out
    }

    /// Seconds of Hands-on, Watching and Testing.
    fn kinds(events: &[Event]) -> (i64, i64, i64) {
        let all = breakdown(events, &AttentionConfig::default(), ts(1_000_000)).0;
        let of = |kind| {
            all.iter()
                .filter(|i| i.kind == kind)
                .map(|i| i.seconds())
                .sum()
        };
        (
            of(CreditKind::HandsOn),
            of(CreditKind::Watching),
            of(CreditKind::Testing),
        )
    }

    #[test]
    fn a_preview_in_the_editor_is_testing_and_not_hands_on() {
        // The agent is done, and there's been time to read what it did.
        let mut e = vec![edit(0, 4), ev(AgentRunFinished, 1)];
        e.extend(preview(40, 280));
        e.extend([ev(UserActive, 285), ev(DiffReviewed, 285)]);
        // Two minutes for the small change. The rest is no Hands-on time, but for the five
        // seconds after the preview.
        assert_eq!(kinds(&e), (5, 0, 122));

        // Without a change there's nothing to test.
        e.drain(..2);
        assert_eq!(kinds(&e), (5, 0, 0));
        // The same input with the preview not in front is what it always was.
        e.retain(|e| !is_test(e));
        assert_eq!(kinds(&e), (245, 0, 0));
    }

    #[test]
    fn a_preview_left_open_beside_the_chat_costs_no_prompt() {
        // The editor still says the preview is the open tab while you write in the chat.
        let mut e = preview(0, 100);
        e.extend(prompt_of(100, 240));
        assert_eq!(kinds(&e), (80, 0, 0), "80 seconds to write 240 characters");
    }

    #[test]
    fn a_preview_left_open_beside_the_chat_costs_no_reading_or_watching() {
        let mut started = ev(AgentRunStarted, 0);
        started.meta.session_hash = Some("s".into());
        let mut finished = ev(AgentRunFinished, 60);
        finished.meta.session_hash = Some("s".into());
        finished.meta.reply_len = Some(900);
        let mut e = vec![started, finished];
        e.extend(prompt_of(0, 200));
        e.extend(preview(0, 180));
        // A minute of watching, then a minute to read 900 characters.
        assert_eq!(kinds(&e), (60, 60, 0));
    }

    fn spans(events: &[Event]) -> Vec<(i64, i64)> {
        let base = ts(0).timestamp();
        breakdown(events, &AttentionConfig::default(), ts(1_000_000))
            .0
            .into_iter()
            .filter(|i| i.kind == CreditKind::Testing)
            .map(|i| {
                assert_eq!(i.project.as_deref(), Some("game"));
                (i.start.timestamp() - base, i.end.timestamp() - base)
            })
            .collect()
    }

    fn total(events: &[Event]) -> i64 {
        spans(events).iter().map(|(s, e)| e - s).sum()
    }

    fn all(parts: impl IntoIterator<Item = Vec<Event>>) -> Vec<Event> {
        parts.into_iter().flatten().collect()
    }

    #[test]
    fn a_test_counts_once_you_are_back_at_the_work() {
        let tested = all([vec![edit(0, 10)], test(100, 160)]);
        assert_eq!(spans(&tested), []);
        let back = all([tested.clone(), prompt(200).into()]);
        assert_eq!(spans(&back), [(100, 160)]);
        // Five minutes at most, then nothing says you were testing.
        let late = all([tested, prompt(461).into()]);
        assert_eq!(spans(&late), []);
    }

    #[test]
    fn a_test_of_a_few_seconds_counts() {
        let quick = vec![edit(0, 10), ev(TestStarted, 100), ev(TestInput, 104)];
        assert_eq!(spans(&all([quick, prompt(130).into()])), [(100, 104)]);
    }

    #[test]
    fn only_time_between_inputs_counts() {
        let mut events = vec![
            edit(0, 10),
            ev(TestStarted, 100),
            ev(TestInput, 110),
            ev(TestInput, 145), // 35 seconds later: still counts
            ev(TestInput, 181), // 36: a pause
        ];
        events.extend(prompt(200));
        assert_eq!(spans(&events), [(100, 145)]);
    }

    #[test]
    fn the_time_between_two_tests_is_not_testing() {
        let events = all([
            vec![edit(0, 10)],
            test(100, 120),
            test(140, 160),
            prompt(200).into(),
        ]);
        assert_eq!(spans(&events), [(100, 120), (140, 160)]);
    }

    #[test]
    fn nothing_changed_nothing_counts() {
        let events = all([test(100, 160), prompt(200).into()]);
        assert_eq!(spans(&events), []);
        // Reading files, and an edit that failed, change nothing.
        let mut read = ev(ToolUsed, 10);
        read.meta.tool_name = Some("Read".into());
        let mut failed = edit(20, 50);
        failed.meta.tool_failed = Some(true);
        assert_eq!(spans(&all([vec![read, failed], events.clone()])), []);
        // Nor does a change in another project.
        let mut elsewhere = edit(10, 50);
        elsewhere.project = Some("site".into());
        assert_eq!(spans(&all([vec![elsewhere], events.clone()])), []);
        // A command may have.
        let mut bash = ev(ToolUsed, 10);
        bash.meta.tool_name = Some("Bash".into());
        assert_eq!(total(&all([vec![bash], events])), 60);
    }

    #[test]
    fn the_budget_grows_with_the_change() {
        let tested = |lines| {
            total(&all([
                vec![edit(0, lines)],
                test(100, 1300),
                prompt(1310).into(),
            ]))
        };
        assert_eq!(tested(1), 120);
        assert_eq!(tested(200), 220);
        assert_eq!(tested(960), 600);
        assert_eq!(tested(1_000_000), 600);
    }

    #[test]
    fn testing_the_same_code_again_uses_what_is_left() {
        let events = all([
            vec![edit(0, 1)],
            test(100, 200),
            prompt(210).into(),
            test(300, 400),
            prompt(410).into(),
            test(500, 600),
            prompt(610).into(),
        ]);
        assert_eq!(spans(&events), [(100, 200), (300, 320)]);
        // A new change opens a new one.
        let events = all([
            events,
            vec![edit(700, 1)],
            test(800, 900),
            prompt(910).into(),
        ]);
        assert_eq!(total(&events), 220);
    }

    #[test]
    fn a_change_is_worth_testing_for_two_hours() {
        let at = |t| {
            total(&all([
                vec![edit(0, 1)],
                test(t, t + 60),
                prompt(t + 70).into(),
            ]))
        };
        assert_eq!(at(7199), 60);
        assert_eq!(at(7201), 0);
        // What's left of a budget runs out with it.
        let again = all([
            vec![edit(0, 1)],
            test(100, 160),
            prompt(170).into(),
            test(7300, 7360),
            prompt(7370).into(),
        ]);
        assert_eq!(spans(&again), [(100, 160)]);
    }

    #[test]
    fn an_agent_working_all_night_opens_one_budget() {
        // An auto-clicker in the game for ten hours while the agent keeps editing.
        let mut events = test(0, 36_000);
        events.extend((0..36_000).step_by(60).map(|t| edit(t, 100)));
        events.sort_by_key(|e| e.ts);
        assert_eq!(total(&events), 0);
        events.extend(prompt(36_010));
        assert_eq!(total(&events), 600);
    }

    #[test]
    fn a_quick_reply_confirms_two_minutes() {
        let tested = all([vec![edit(0, 2000)], test(100, 700)]);
        assert_eq!(total(&all([tested.clone(), prompt(710).into()])), 600);
        let quick = all([tested, prompt_of(710, 8).into()]);
        assert_eq!(total(&quick), 120);
    }

    #[test]
    fn a_prompt_nobody_typed_confirms_nothing() {
        let mut events = all([vec![edit(0, 10)], test(100, 160)]);
        let [_, scripted] = prompt(200);
        events.push(scripted);
        assert_eq!(spans(&events), []);
    }

    #[test]
    fn only_the_last_half_hour_of_a_long_test_counts() {
        let events = all([vec![edit(0, 2000)], test(100, 3000), prompt(3010).into()]);
        assert_eq!(spans(&events), [(1210, 1810)]);
    }

    /// `events` with every test in them of the code named `code`.
    fn of_code(code: &str, mut events: Vec<Event>) -> Vec<Event> {
        for e in events.iter_mut().filter(|e| is_test(e)) {
            e.meta.code_hash = Some(code.into());
        }
        events
    }

    #[test]
    fn code_tested_already_opens_nothing_new() {
        let round = |at: i64, code: &str| {
            all([
                vec![edit(at, 1000)],
                of_code(code, test(at + 10, at + 110)),
                prompt(at + 120).into(),
            ])
        };
        // A change each time: 100 seconds each.
        let changed = all([round(0, "a"), round(200, "b"), round(400, "c")]);
        assert_eq!(total(&changed), 300);
        // Added, removed and added again: what the first round opened, 620 up to 600, has to
        // do for all of it.
        let undone = |rounds: i64| {
            let codes = ["a", "b"];
            total(&all(
                (0..rounds).map(|i| round(i * 200, codes[(i % 2) as usize]))
            ))
        };
        assert_eq!(undone(2), 200);
        assert_eq!(undone(8), 700, "b's 600, after the 100 of a");
        // The same for a command that changed nothing.
        let mut ls = ev(ToolUsed, 200);
        ls.meta.tool_name = Some("Bash".into());
        let events = all([
            vec![edit(0, 1)],
            of_code("a", test(10, 130)),
            prompt(140).into(),
            vec![ls],
            of_code("a", test(210, 330)),
            prompt(340).into(),
        ]);
        assert_eq!(spans(&events), [(10, 130)]);
        // After two hours it's worth another look.
        assert_eq!(total(&all([round(0, "a"), round(7400, "a")])), 200);
    }

    #[test]
    fn a_change_saved_after_a_test_still_opens_its_time() {
        let round =
            |at: i64, code: &str| all([of_code(code, test(at, at + 120)), prompt(at + 130).into()]);
        let events = |saved_at: i64| {
            all([
                vec![edit(0, 1)],
                round(10, "a"),
                // Edited, and tried before saving.
                vec![edit(150, 400)],
                round(160, "a"),
                round(saved_at, "b"),
                round(saved_at + 200, "b"),
            ])
        };
        assert_eq!(total(&events(400)), 240, "two minutes, once");
        assert_eq!(total(&events(400 + CHANGE_LASTS_SECS)), 120);
    }

    #[test]
    fn code_that_changes_during_a_test_is_new() {
        // The page reloads itself with what the agent just wrote.
        let first = all([
            vec![edit(0, 1)],
            of_code("a", test(10, 130)),
            prompt(140).into(),
        ]);
        let mut second = test(200, 260);
        second.first_mut().unwrap().meta.code_hash = Some("a".into());
        let mut written = all([first.clone(), second.clone(), vec![edit(230, 1)]]);
        written.extend(prompt(270));
        written.sort_by_key(|e| e.ts);
        // It ended without saying what it was of: the change counts.
        assert_eq!(total(&written), 180);
        second.last_mut().unwrap().meta.code_hash = Some("b".into());
        let mut said = all([first, second, vec![edit(230, 1)], prompt(270).into()]);
        said.sort_by_key(|e| e.ts);
        assert_eq!(total(&said), 180);
    }

    #[test]
    fn only_what_you_typed_is_a_bigger_change() {
        let edited = |len, permille| {
            let mut e = ev(EditorActivity, 0);
            e.source = Source::Editor;
            e.meta.text_len = Some(len);
            e.meta.typed_permille = permille;
            changed_lines(&e)
        };
        assert_eq!(edited(4000, Some(1000)), Some(100));
        assert_eq!(edited(4000, Some(10)), Some(1), "a paste");
        assert_eq!(edited(4000, Some(0)), Some(0), "still a change");
        assert_eq!(edited(4000, None), Some(0), "nobody says it was typed");
    }

    #[test]
    fn an_old_program_gets_the_smallest_budget() {
        let played = |age: Option<u64>| {
            let mut t = test(100, 700);
            t[0].meta.test_kind = Some(TestKind::App);
            t[0].meta.build_age_s = age;
            total(&all([vec![edit(0, 2000)], t, prompt(710).into()]))
        };
        assert_eq!(played(Some(60)), 600);
        assert_eq!(played(Some(OLD_BUILD_SECS)), 120);
        assert_eq!(played(None), 120, "it doesn't say");
        // A look at the real thing doesn't help the game next to it.
        let mut real = test(20, 40);
        real[0].meta.test_kind = Some(TestKind::App);
        real[0].meta.build_age_s = Some(5);
        let mut game = test(100, 700);
        game[0].meta.test_kind = Some(TestKind::App);
        game[0].meta.build_age_s = Some(OLD_BUILD_SECS * 300);
        let both = all([vec![edit(0, 2000)], real, game, prompt(710).into()]);
        assert_eq!(total(&both), 140);
    }

    #[test]
    fn twenty_minutes_of_an_hour_at_most() {
        // `ts(2800)` is on the hour. A tiny edit, two minutes of play, and again, for two
        // hours.
        let hour = 2800;
        assert_eq!(ts(hour).timestamp() % 3600, 0);
        let loops = |n: i64| {
            all((0..n).map(|i| {
                let at = hour + i * 150;
                all([
                    prompt(at + 1).into(),
                    vec![edit(at + 2, 1)],
                    test(at + 10, at + 130),
                ])
            }))
        };
        // The last one waits for its prompt.
        assert_eq!(total(&loops(6)), 5 * 120);
        assert_eq!(total(&loops(24)), 1200);
        assert_eq!(total(&loops(48)), 2400);
        let hours = |s: &[(i64, i64)]| {
            s.iter()
                .all(|(a, b)| (b - 1 - hour) / 3600 == (a - hour) / 3600)
        };
        assert!(hours(&spans(&loops(48))), "none crosses the hour");
        // Changing and trying for twenty seconds at a time never gets there.
        let tweaks = all((0..40).map(|i| {
            let at = hour + i * 60;
            all([
                prompt(at + 1).into(),
                vec![edit(at + 2, 1)],
                test(at + 20, at + 40),
            ])
        }));
        assert_eq!(total(&tweaks), 39 * 20);
    }

    #[test]
    fn a_test_only_presence_can_report() {
        let mut events = all([vec![edit(0, 10)], test(100, 160), prompt(200).into()]);
        for e in events.iter_mut().filter(|e| e.kind == TestInput) {
            e.source = Source::Editor;
        }
        assert_eq!(spans(&events), []);
    }

    #[test]
    fn testing_while_an_agent_works_is_testing_and_counts_once() {
        let mut events = vec![ev(AgentRunStarted, 0), edit(50, 100)];
        events.extend(prompt(0));
        events.push(ev(FocusLost, 95));
        events.extend(test(100, 160));
        events.extend(prompt(170));
        events.push(ev(AgentRunFinished, 400));
        let (credited, unattended) = breakdown(&events, &AttentionConfig::default(), ts(1_000_000));
        let base = ts(0).timestamp();
        assert_eq!(spans(&events), [(100, 160)]);
        for i in credited.iter().filter(|i| i.kind != CreditKind::Testing) {
            let (s, e) = (i.start.timestamp() - base, i.end.timestamp() - base);
            assert!(e <= 100 || s >= 160, "{s}..{e} is counted twice");
        }
        for u in &unattended {
            let (s, e) = (u.start.timestamp() - base, u.end.timestamp() - base);
            assert!(e <= 100 || s >= 160, "{s}..{e} was yours");
        }
    }

    #[test]
    fn a_short_test_inside_a_glance_is_testing_not_lost() {
        // Eight seconds away from the editor: a glance, which Hands-on carries on through.
        let mut events = vec![edit(0, 10)];
        events.extend(prompt(80));
        events.extend([ev(UserActive, 95), ev(FocusLost, 99)]);
        events.extend([ev(TestStarted, 100), ev(TestInput, 107)]);
        events.push(ev(UserActive, 108));
        events.extend(prompt(115));
        assert_eq!(spans(&events), [(100, 107)]);
        let effort = |events: &[Event]| -> i64 {
            breakdown(events, &AttentionConfig::default(), ts(1_000_000))
                .0
                .iter()
                .map(|i| i.seconds())
                .sum()
        };
        let without: Vec<Event> = events.iter().filter(|e| !is_test(e)).cloned().collect();
        assert_eq!(effort(&events), effort(&without));
    }
}
