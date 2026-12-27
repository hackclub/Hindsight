//! Recap: Hands-on, Watching, Testing and Unattended time for a span of time (usually a day),
//! overall and per project. The server computes the official one from uploaded events; the
//! daemon computes the same thing locally as an offline estimate.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};

use crate::api::{Recap, RecapProject};
use crate::attention::{self, AttentionConfig, CreditKind, Device, LOCAL_DEVICE};
use crate::event::{Event, EventKind};

type TimeSpan = (DateTime<Utc>, DateTime<Utc>);

/// Compute the recap for `[start, now]`, labelled `date`.
///
/// Pass in events from a little before `start` as well (a couple of hours), so an agent run
/// that began before `start` is complete; its time is clipped to `start`.
pub fn compute(
    events: &[Event],
    cfg: &AttentionConfig,
    start: DateTime<Utc>,
    now: DateTime<Utc>,
    date: impl Into<String>,
) -> Recap {
    let tagged: Vec<(Device, &Event)> = events.iter().map(|e| (LOCAL_DEVICE, e)).collect();
    compute_devices(&tagged, cfg, start, now, date)
}

/// [`compute`] for events from several devices of the same person, counted together.
pub fn compute_devices(
    events: &[(Device, &Event)],
    cfg: &AttentionConfig,
    start: DateTime<Utc>,
    now: DateTime<Utc>,
    date: impl Into<String>,
) -> Recap {
    let mut per_project: BTreeMap<Option<String>, (u64, u64, u64, u64)> = BTreeMap::new();
    let (mut human, mut ai, mut testing) = (0u64, 0u64, 0u64);
    let (credited, unattended_runs) = attention::breakdown_devices(events, cfg, now);

    for iv in credited {
        // Clip to the range so a run that straddles `start` is only counted from there.
        let (s, e) = (iv.start.max(start), iv.end.min(now));
        if e <= s {
            continue;
        }
        let secs = (e - s).num_seconds().max(0) as u64;
        let entry = per_project.entry(iv.project).or_default();
        match iv.kind {
            CreditKind::HandsOn => {
                human += secs;
                entry.0 += secs;
            }
            CreditKind::Watching => {
                ai += secs;
                entry.1 += secs;
            }
            CreditKind::Testing => {
                testing += secs;
                entry.3 += secs;
            }
        }
    }

    // Unattended: agent time nobody was watching. Spans from parallel sessions are unioned
    // so two agents running at once don't double the clock; each project gets its own union.
    let mut away_spans: BTreeMap<Option<String>, Vec<TimeSpan>> = BTreeMap::new();
    for run in unattended_runs {
        let (s, e) = (run.start.max(start), run.end.min(now));
        if e > s {
            away_spans.entry(run.project).or_default().push((s, e));
        }
    }
    let mut all_spans = Vec::new();
    for (project, spans) in away_spans {
        per_project.entry(project).or_default().2 = union_seconds(&spans);
        all_spans.extend(spans);
    }
    let unattended = union_seconds(&all_spans);

    let checkins = events
        .iter()
        .map(|&(_, e)| e)
        .filter(|e| e.kind == EventKind::CheckinAnswered && e.ts >= start && e.ts <= now)
        .count() as u64;

    let mut projects: Vec<RecapProject> = per_project
        .into_iter()
        .map(|(project, (h, a, u, t))| RecapProject {
            project,
            human_seconds: h,
            ai_assisted_seconds: a,
            testing_seconds: t,
            unattended_seconds: u,
        })
        .filter(|p| p.effort_seconds() + p.unattended_seconds > 0)
        .collect();
    // Order by effort; unattended time doesn't earn a place at the top.
    projects.sort_by_key(|p| std::cmp::Reverse(p.effort_seconds()));

    Recap {
        date: date.into(),
        human_seconds: human,
        ai_assisted_seconds: ai,
        testing_seconds: testing,
        unattended_seconds: unattended,
        checkins,
        projects,
        estimated: false,
    }
}

/// Total seconds covered by the union of `spans`.
fn union_seconds(spans: &[TimeSpan]) -> u64 {
    let mut sorted = spans.to_vec();
    sorted.sort();
    let mut total = 0i64;
    let mut cur: Option<TimeSpan> = None;
    for (s, e) in sorted {
        cur = match cur {
            Some((cs, ce)) if s <= ce => Some((cs, ce.max(e))),
            Some((cs, ce)) => {
                total += (ce - cs).num_seconds();
                Some((s, e))
            }
            None => Some((s, e)),
        };
    }
    if let Some((cs, ce)) = cur {
        total += (ce - cs).num_seconds();
    }
    total.max(0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Source;
    use chrono::TimeZone;

    /// A round 300s window keeps the arithmetic readable. These tests are about adding up
    /// the recap, so they skip confirmation and the contribution rule (tested in
    /// `attention`), except where a test says otherwise.
    fn cfg() -> AttentionConfig {
        AttentionConfig::with_seconds(300)
            .without_confirmation()
            .without_contribution()
            .without_prompt_input()
    }

    fn ts(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(secs, 0).unwrap()
    }
    fn ev(kind: EventKind, secs: i64, project: &str) -> Event {
        let source = match kind {
            EventKind::UserActive => Source::Daemon,
            _ => Source::ClaudeCode,
        };
        Event::new(ts(secs), source, kind).with_project(Some(project.into()))
    }
    fn run(events: &[Event], cfg: &AttentionConfig, start: i64) -> Recap {
        compute(events, cfg, ts(start), ts(100_000), "test")
    }

    #[test]
    fn totals_and_projects() {
        let events = [
            ev(EventKind::PromptSubmitted, 1000, "a"),
            ev(EventKind::AgentRunStarted, 1000, "a"),
            ev(EventKind::CheckinAnswered, 1100, "a"),
            ev(EventKind::AgentRunFinished, 1400, "a"),
        ];
        let r = run(&events, &cfg(), 0);
        assert_eq!(r.date, "test");
        assert!(!r.estimated);
        assert_eq!(r.human_seconds, 100);
        assert_eq!(r.ai_assisted_seconds, 300);
        // The whole run sat inside the attention window, so nothing was unattended.
        assert_eq!(r.unattended_seconds, 0);
        assert_eq!(r.checkins, 1);
        assert_eq!(r.projects.len(), 1);
        assert_eq!(r.projects[0].project.as_deref(), Some("a"));
    }

    #[test]
    fn unattended_is_agent_time_outside_the_window() {
        // You prompt, then walk away. The agent runs 1000s, but only the first
        // 300s are inside your attention window.
        let events = [
            ev(EventKind::PromptSubmitted, 1000, "a"),
            ev(EventKind::AgentRunStarted, 1000, "a"),
            ev(EventKind::ToolUsed, 1500, "a"),
            ev(EventKind::AgentRunFinished, 2000, "a"),
        ];
        let r = run(&events, &cfg(), 0);
        assert_eq!(r.human_seconds, 0);
        assert_eq!(r.ai_assisted_seconds, 300);
        assert_eq!(r.unattended_seconds, 700);
        assert_eq!(r.projects[0].unattended_seconds, 700);
    }

    #[test]
    fn using_the_computer_while_an_agent_runs_is_effort_not_unattended() {
        // Prompt, then keep working elsewhere (presence every 30s) while the agent runs.
        let mut events = vec![
            ev(EventKind::PromptSubmitted, 1000, "a"),
            ev(EventKind::AgentRunStarted, 1000, "a"),
            ev(EventKind::ToolUsed, 1500, "a"),
            ev(EventKind::AgentRunFinished, 2000, "a"),
        ];
        events.extend(
            (1030..=2000)
                .step_by(30)
                .map(|t| ev(EventKind::UserActive, t, "a")),
        );
        let r = run(&events, &cfg(), 0);
        assert_eq!(r.unattended_seconds, 0);
        assert_eq!(r.effort_seconds(), 1000);
        assert_eq!(r.total_seconds(), 1000);
    }

    #[test]
    fn leaving_the_computer_mid_run_starts_the_unattended_clock_after_the_window() {
        // Present until 1300, so attention lasts until 1600; the run ends at 2000.
        let mut events = vec![
            ev(EventKind::PromptSubmitted, 1000, "a"),
            ev(EventKind::AgentRunStarted, 1000, "a"),
            ev(EventKind::ToolUsed, 1500, "a"),
            ev(EventKind::AgentRunFinished, 2000, "a"),
        ];
        events.extend(
            (1030..=1300)
                .step_by(30)
                .map(|t| ev(EventKind::UserActive, t, "a")),
        );
        let r = run(&events, &cfg(), 0);
        assert_eq!(r.unattended_seconds, 400);
        assert_eq!(r.effort_seconds(), 600);
        assert_eq!(r.total_seconds(), 1000);
    }

    #[test]
    fn parallel_sessions_do_not_double_the_unattended_clock() {
        // No human signal at all, so both 200s runs are entirely unattended.
        let with = |mut e: Event, s: &str| {
            e.meta.session_hash = Some(s.into());
            e
        };
        let events = [
            with(ev(EventKind::AgentRunStarted, 1000, "a"), "s1"),
            with(ev(EventKind::AgentRunStarted, 1000, "a"), "s2"),
            with(ev(EventKind::AgentRunFinished, 1200, "a"), "s1"),
            with(ev(EventKind::AgentRunFinished, 1200, "a"), "s2"),
        ];
        let r = run(&events, &cfg(), 0);
        assert_eq!(r.unattended_seconds, 200);
        assert_eq!(r.ai_assisted_seconds, 0);
    }

    #[test]
    fn the_other_agent_you_are_switching_with_is_not_unattended() {
        let with = |mut e: Event, s: &str| {
            e.meta.session_hash = Some(s.into());
            e
        };
        let mut events = vec![
            with(ev(EventKind::PromptSubmitted, 1000, "a"), "s1"),
            with(ev(EventKind::AgentRunStarted, 1000, "a"), "s1"),
            with(ev(EventKind::PromptSubmitted, 1010, "b"), "s2"),
            with(ev(EventKind::AgentRunStarted, 1010, "b"), "s2"),
            with(ev(EventKind::AgentRunFinished, 1200, "a"), "s1"),
            with(ev(EventKind::AgentRunFinished, 1200, "b"), "s2"),
        ];
        events.extend(
            (1030..=1200)
                .step_by(30)
                .map(|t| ev(EventKind::UserActive, t, "b")),
        );
        let r = run(&events, &cfg(), 0);
        // 200s of wall clock, all of it effort, none of it double counted.
        assert_eq!(r.effort_seconds(), 200);
        // Agent "a" ran 1010..1200 while "b" got the time. You were there all along, so
        // none of it is unattended.
        assert_eq!(r.unattended_seconds, 0);
        assert!(r.projects.iter().all(|p| p.unattended_seconds == 0));
    }

    #[test]
    fn unconfirmed_watching_lands_in_unattended() {
        // Prompt, then no reaction: the 300s of Watching is never confirmed.
        let events = [
            ev(EventKind::PromptSubmitted, 1000, "a"),
            ev(EventKind::AgentRunStarted, 1000, "a"),
            ev(EventKind::ToolUsed, 1500, "a"),
            ev(EventKind::AgentRunFinished, 2000, "a"),
        ];
        let strict = AttentionConfig::with_seconds(300).without_prompt_input();
        let r = run(&events, &strict, 0);
        assert_eq!(r.ai_assisted_seconds, 0);
        assert_eq!(r.unattended_seconds, 1000);

        // Reacting 10s after the window closed confirms it.
        let mut confirmed = events.to_vec();
        confirmed.push(ev(EventKind::UserActive, 1310, "a"));
        let r = run(&confirmed, &strict, 0);
        assert_eq!(r.ai_assisted_seconds, 300);
    }

    #[test]
    fn clips_to_the_start() {
        let events = [
            ev(EventKind::EditorActivity, 900, "a"),
            ev(EventKind::EditorActivity, 1100, "a"),
        ];
        let r = run(&events, &cfg(), 1000);
        assert_eq!(r.human_seconds, 100);
    }
}
