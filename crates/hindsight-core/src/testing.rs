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
//! * **Something changed.** Tests draw on a budget that a code change opens
//!   ([`budget_secs`]): [`MIN_BUDGET_SECS`], plus a second for every [`LINES_PER_SEC`]
//!   changed lines, up to [`MAX_BUDGET_SECS`]. A change is worth testing for
//!   [`CHANGE_LASTS_SECS`]; testing the same code again only uses what's left.
//! * **One budget for each time you came back.** An agent changing code all night opens one
//!   budget, not one for every edit: everything between two of your contributions shares it.
//!   A quick reply ("works, continue") confirms at most [`QUICK_REPLY_MAX_SECS`].
//!
//! Every input to this is within a few hours of the time it decides, so the server can
//! recompute a day from the events around it.

use std::collections::{BTreeMap, HashMap};

use crate::attention::{Device, Segs, Span, QUICK_REPLY_SECS};
use crate::event::{Event, EventKind, Source};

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

/// The names agents give the tool that runs commands. A command may have changed code or
/// not, and nothing says how much, so it opens the smallest budget.
fn runs_commands(tool: &str) -> bool {
    matches!(
        tool.to_ascii_lowercase().as_str(),
        "bash" | "shell" | "powershell" | "exec_command" | "run_shell_command" | "run_command"
    )
}

/// How many lines `e` changed, or `None` if it changed no code.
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
            Some(u64::from(m.text_len.unwrap_or(0)).div_ceil(CHARS_PER_LINE))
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
struct Project {
    /// Time between two inputs of a test.
    active: Vec<Span>,
    /// Every moment of a test.
    moments: Vec<i64>,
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
    active: Vec<Span>,
}

/// Testing time that counts. `events` in time order; `window` is the attention window and
/// `confirm` how soon after a test you have to be back at the work, both in milliseconds.
pub(crate) fn credited(
    events: &[(Device, &Event)],
    returns: &[Return],
    window: i64,
    confirm: i64,
) -> Segs {
    let mut projects: BTreeMap<&str, Project> = BTreeMap::new();
    // Per device: the test going on there, and its last moment.
    let mut open: HashMap<Device, (&str, i64)> = HashMap::new();
    for &(device, e) in events {
        let Some(name) = e.project.as_deref() else {
            continue;
        };
        let t = e.ts.timestamp_millis();
        if is_test(e) {
            let p = projects.entry(name).or_default();
            p.moments.push(t);
            let before = open.insert(device, (name, t));
            if let (EventKind::TestInput, Some((same, last))) = (e.kind, before) {
                if same == name && t > last && t - last <= window {
                    p.active.push((last, t));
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

impl Project {
    fn credited(mut self, confirm: i64) -> Vec<Span> {
        self.returns.sort_unstable();
        // The return that ends each round, by its place in `returns`.
        let next = |t: i64| self.returns.partition_point(|&(at, _)| at < t);
        let mut rounds: BTreeMap<usize, Round> = BTreeMap::new();
        for &t in &self.moments {
            let r = rounds.entry(next(t)).or_insert_with(|| Round {
                first: t,
                ..Round::default()
            });
            r.last = t;
        }
        for &(s, e) in &self.active {
            if let Some(r) = rounds.get_mut(&next(e)) {
                r.active.push((s, e));
            }
        }

        let lasts = CHANGE_LASTS_SECS * 1000;
        let mut out = Vec::new();
        // What's left of the budget, and when the change that opened it was made.
        let (mut left, mut changed_at) = (0, i64::MIN);
        let mut tested_to = i64::MIN;
        for (i, r) in rounds {
            let from = tested_to.max(r.first.saturating_sub(lasts));
            let new = self
                .changes
                .iter()
                .filter(|&&(t, _)| t > from && t <= r.last)
                .fold(None, |acc: Option<(i64, u64)>, &(t, lines)| {
                    let (_, sum) = acc.unwrap_or_default();
                    Some((t, sum.saturating_add(lines)))
                });
            if let Some((t, lines)) = new {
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
            for (s, e) in r.active {
                let s = s.max(back - MAX_SESSION_SECS * 1000);
                let e = e.min(s.saturating_add(allowed));
                if e > s {
                    out.push((s, e));
                    allowed -= e - s;
                    left -= e - s;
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
