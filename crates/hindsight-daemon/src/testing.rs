//! Testing: noticing that you're trying out what you build.
//!
//! Switching to your own app or game, or to your site in the browser, ends Hands-on time
//! like switching to any other app. This records it as a test instead, and
//! [`hindsight_core::testing`] decides how much of it counts.
//!
//! * **An app.** When the window in front isn't an agent app's, presence asks [`OwnApps`]
//!   whether its program is inside a repo you've worked in (`target/debug/game.exe`, or
//!   Electron in `node_modules`).
//! * **A site.** The Hindsight browser extension says which page of this computer's own is
//!   open ([`crate::site`]). It only counts while the system says that browser is the app
//!   in front.
//!
//! * **A preview.** The Hindsight editor extension says when the tab you're in is a preview
//!   of a site ([`crate::preview`]). It only counts while that editor is the app in front.
//!
//! [`Tracker`] turns that into moments: a [`EventKind::TestStarted`] when you come to it,
//! and an [`EventKind::TestInput`] for the input you give it, at most every
//! [`RECORD_EVERY_SECS`] seconds and once more when you leave. Never a total: how long it
//! was, and how much of that counts, is worked out from them.
//!
//! Not seen: programs run by an interpreter or engine that lives elsewhere (`python game.py`,
//! play mode in Unity), builds kept outside the repo (Xcode's), and controllers, whose input
//! the system doesn't count.
//!
//! **Privacy:** the program's path is compared with your repos and thrown away. An event
//! says the project, whether it was an app or a site, a keyed hash that tells two apart, in
//! how many seconds there was input, how long ago the app was built, and a keyed hash that
//! says whether two tests were of the same code ([`git::code_state`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration as StdDuration, Instant};

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use hindsight_core::{Event, EventKind, Source, TestKind};

use crate::db::Db;
use crate::git;

/// While you keep using it, at most one [`EventKind::TestInput`] per this many seconds.
const RECORD_EVERY_SECS: i64 = 15;

/// Two samples further apart than this aren't one test: the computer slept in between.
const MAX_SAMPLE_GAP_SECS: i64 = 15;

/// What's being tested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub project: String,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// A program, by its path.
    App(PathBuf),
    /// A page, by a name of its own (its port and path).
    Site(String),
    /// A page in a preview tab of your editor, which doesn't say which page.
    Preview,
}

/// Tells programs you build from everything else on the computer.
#[derive(Default)]
pub struct OwnApps {
    /// The last program asked about and the project it's in, so the disk is only read when
    /// another one comes to the front. Not whether you've worked in that project: you may
    /// start to between two looks at the same program.
    last: Option<(PathBuf, Option<String>)>,
}

impl OwnApps {
    /// The project `exe` was built in, if it's one you've worked in.
    pub fn project(&mut self, db: &Db, exe: &Path) -> Option<String> {
        if self.last.as_ref().is_none_or(|(last, _)| last != exe) {
            self.last = Some((exe.to_path_buf(), project_of(exe)));
        }
        let project = self.last.as_ref()?.1.as_ref()?;
        // A repo you only cloned to run what's in it isn't your work.
        match db.repo_root(project) {
            Ok(root) => root.map(|_| project.clone()),
            Err(e) => {
                tracing::warn!(error = %e, "testing: can't look up your projects");
                None
            }
        }
    }
}

/// The project of the repo a program is inside.
fn project_of(exe: &Path) -> Option<String> {
    let checkout = git::repo_root(exe.parent()?)?;
    // `None` when the repo is your home folder or a whole drive (dotfiles kept in git):
    // every program you installed for yourself would be inside it.
    git::project_path(&checkout, &checkout, exe.to_str()?)?;
    git::project_name(&checkout)
}

/// Something to record about a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moment {
    pub at: DateTime<Utc>,
    pub subject: Subject,
    /// `None`: it began. Otherwise input, and in how many of the seconds since the test's
    /// last moment there was some.
    pub input_secs: Option<u32>,
    /// It ended with this.
    pub last: bool,
}

/// A test going on.
struct Open {
    subject: Subject,
    /// Its last recorded moment, and the last input in it.
    recorded: DateTime<Utc>,
    input: DateTime<Utc>,
    /// Seconds with input since `recorded`.
    input_secs: u32,
}

impl Open {
    fn input_at(&mut self, t: DateTime<Utc>) {
        if t > self.input {
            if t.timestamp() != self.input.timestamp() || self.input_secs == 0 {
                self.input_secs += 1;
            }
            self.input = t;
        }
    }

    /// The input since the last moment, if there was any.
    fn moment(&mut self) -> Option<Moment> {
        (self.input > self.recorded).then(|| {
            self.recorded = self.input;
            Moment {
                at: self.input,
                subject: self.subject.clone(),
                input_secs: Some(std::mem::take(&mut self.input_secs)),
                last: false,
            }
        })
    }
}

/// Turns samples of what's in front into the moments of your tests.
#[derive(Default)]
pub struct Tracker {
    open: Option<Open>,
    sampled: Option<DateTime<Utc>>,
}

impl Tracker {
    /// Whether a test is going on.
    pub fn testing(&self) -> bool {
        self.open.is_some()
    }

    /// `subject`: what's in front, if it's yours. `idle`: how long since the last input.
    pub fn step(
        &mut self,
        now: DateTime<Utc>,
        idle: Option<StdDuration>,
        subject: Option<Subject>,
    ) -> Vec<Moment> {
        let before = self.sampled.replace(now);
        let since =
            before.filter(|&b| now >= b && now - b <= Duration::seconds(MAX_SAMPLE_GAP_SECS));
        if since.is_none() {
            // Asleep, or just started. Input held back since then would be dated long
            // before it's written, so it's dropped with the test it was in.
            self.open = None;
        }
        // The last input, if it came after the last sample.
        let input = idle
            .and_then(|idle| Some(now - Duration::from_std(idle).ok()?))
            .filter(|&t| since.is_some_and(|b| t > b));

        let mut out = Vec::new();
        if let Some(open) = &mut self.open {
            let leaving = subject.as_ref() != Some(&open.subject);
            // The input that took you elsewhere is the last one here.
            if let Some(t) = input {
                open.input_at(t);
            }
            if leaving || (now - open.recorded).num_seconds() >= RECORD_EVERY_SECS {
                out.extend(open.moment().map(|m| Moment { last: leaving, ..m }));
            }
            if leaving {
                self.open = None;
            }
        }
        if let (None, Some(subject)) = (&self.open, subject) {
            // You came with the last input, unless the app came to the front by itself. A
            // moment later than the one it ended a test with, so the two stay in order.
            let at = input.unwrap_or(now) + Duration::milliseconds(1);
            out.push(Moment {
                at,
                subject: subject.clone(),
                input_secs: None,
                last: false,
            });
            self.open = Some(Open {
                subject,
                recorded: at,
                input: at,
                input_secs: 0,
            });
        }
        out
    }
}

/// What a project's code hashes to now, for the start and the end of a test.
#[derive(Default)]
pub struct Code {
    /// The last answer. Leaving one page for the next asks twice within a moment.
    last: Option<(Vec<PathBuf>, Instant, Option<String>)>,
    /// Repos that take too long to look through at every test.
    slow: HashSet<Vec<PathBuf>>,
}

impl Code {
    /// An answer is good for this long.
    const FRESH: StdDuration = StdDuration::from_secs(2);
    const TOO_SLOW: StdDuration = StdDuration::from_secs(5);
    /// More working trees than this aren't looked through.
    const MAX_CHECKOUTS: usize = 6;

    /// The code `subject` was built from: its own checkout. A page doesn't say which one
    /// serves it, so for a site or a preview it's
    /// all of the project's.
    fn checkouts(db: &Db, subject: &Subject) -> Option<Vec<PathBuf>> {
        let found = match &subject.what {
            What::App(exe) => vec![git::repo_root(exe.parent()?)?],
            What::Site(_) | What::Preview => {
                let root = db.repo_root(&subject.project).ok()??;
                git::checkouts(&git::repo_root(Path::new(&root))?)
            }
        };
        (found.len() <= Self::MAX_CHECKOUTS).then_some(found)
    }

    fn hash(&mut self, db: &Db, subject: &Subject) -> Option<String> {
        let checkouts = Self::checkouts(db, subject)?;
        if self.slow.contains(&checkouts) {
            return None;
        }
        if let Some((_, _, hash)) = self
            .last
            .as_ref()
            .filter(|(of, at, _)| *of == checkouts && at.elapsed() < Self::FRESH)
        {
            return hash.clone();
        }
        let started = Instant::now();
        let states: Option<Vec<String>> = checkouts.iter().map(|c| git::code_state(c)).collect();
        if started.elapsed() > Self::TOO_SLOW {
            tracing::info!("testing: this project is too large to compare its code between tests");
            self.slow.insert(checkouts.clone());
        }
        let hash = states.and_then(|s| Some(db.hasher().ok()?.hash(&s.join(" "))));
        self.last = Some((checkouts, Instant::now(), hash.clone()));
        hash
    }
}

/// Starts the thread that stores tests. Looking through a repo can take a second, and
/// presence can't wait for that: it would miss a test that short.
pub fn writer(db: Db) -> mpsc::Sender<Vec<Moment>> {
    let (tx, rx) = mpsc::channel::<Vec<Moment>>();
    std::thread::spawn(move || {
        let mut code = Code::default();
        for moments in rx {
            if let Err(e) = write(&db, &mut code, &moments) {
                tracing::warn!(error = %e, "recording a test failed");
            }
        }
    });
    tx
}

/// Stores the moments as events, once the server takes tests (see [`hindsight_core::api::CreditRules`]).
fn write(db: &Db, code: &mut Code, moments: &[Moment]) -> Result<()> {
    if moments.is_empty() {
        return Ok(());
    }
    let rules = crate::sync::stored_rules(db);
    if !rules.testing {
        return Ok(());
    }
    let hasher = db.hasher()?;
    for m in moments {
        if m.subject.what == What::Preview && !rules.previews {
            continue;
        }
        let kind = match m.input_secs {
            None => EventKind::TestStarted,
            Some(_) => EventKind::TestInput,
        };
        let mut e =
            Event::new(m.at, Source::Daemon, kind).with_project(Some(m.subject.project.clone()));
        e.meta.input_secs = m.input_secs;
        if m.input_secs.is_none() || m.last {
            e.meta.code_hash = code.hash(db, &m.subject);
        }
        match &m.subject.what {
            What::App(exe) => {
                e.meta.test_kind = Some(TestKind::App);
                e.meta.entity_hash = Some(hasher.hash(&exe.to_string_lossy()));
                if kind == EventKind::TestStarted {
                    e.meta.build_age_s = build_age(exe, m.at);
                }
            }
            What::Site(page) => {
                e.meta.test_kind = Some(TestKind::Site);
                e.meta.entity_hash = Some(hasher.hash(page));
            }
            What::Preview => {
                e.meta.test_kind = Some(TestKind::Preview);
                e.meta.entity_hash = Some(hasher.hash("preview"));
            }
        }
        e.check_text().map_err(|e| anyhow::anyhow!(e))?;
        db.insert_event(&e)?;
    }
    Ok(())
}

/// How many seconds before `at` the program was written, which is when it was built.
fn build_age(exe: &Path, at: DateTime<Utc>) -> Option<u64> {
    let built = std::fs::metadata(exe).ok()?.modified().ok()?;
    u64::try_from((at - DateTime::<Utc>::from(built)).num_seconds().max(0)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn ts(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_790_000_000 + secs, 0).unwrap()
    }

    fn idle(secs: u64) -> Option<StdDuration> {
        Some(StdDuration::from_secs(secs))
    }

    fn game() -> Option<String> {
        Some("game".into())
    }

    fn app() -> Option<Subject> {
        Some(Subject {
            project: "game".into(),
            what: What::App("/src/game/target/debug/game".into()),
        })
    }

    fn page(name: &str) -> Option<Subject> {
        Some(Subject {
            project: "site".into(),
            what: What::Site(name.into()),
        })
    }

    /// `(second, input_secs)` of each moment.
    fn short(moments: &[Moment]) -> Vec<(i64, Option<u32>)> {
        moments
            .iter()
            .map(|m| (m.at.timestamp() - ts(0).timestamp(), m.input_secs))
            .collect()
    }

    /// A tracker sampled at 0 with something else in front.
    fn elsewhere() -> Tracker {
        let mut t = Tracker::default();
        assert_eq!(t.step(ts(0), idle(0), None), []);
        t
    }

    /// A folder of its own under the system's temporary one, removed when dropped.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("hindsight-{}", uuid::Uuid::now_v7()));
            std::fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }

        fn repo(&self, name: &str) -> PathBuf {
            let root = self.0.join(name);
            std::fs::create_dir_all(root.join(".git")).unwrap();
            root
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_program_in_a_repo_you_work_in_is_yours() {
        let dir = Folder::new();
        let db = Db::open_in_memory().unwrap();
        let root = dir.repo("game");
        db.upsert_repo("game", &root.to_string_lossy()).unwrap();
        let mut own = OwnApps::default();
        let exe = root.join("target").join("debug").join("game.exe");
        assert_eq!(own.project(&db, &exe), game());
        // A repo no agent, editor or commit of yours was ever seen in.
        let cloned = dir.repo("emulator").join("emulator.exe");
        assert_eq!(own.project(&db, &cloned), None);
        // Outside any repo.
        assert_eq!(own.project(&db, &dir.0.join("discord.exe")), None);
        assert_eq!(own.project(&db, &exe), game());
    }

    #[test]
    fn a_program_becomes_yours_once_you_work_in_its_repo() {
        let dir = Folder::new();
        let db = Db::open_in_memory().unwrap();
        let root = dir.repo("game");
        let exe = root.join("game.exe");
        let mut own = OwnApps::default();
        assert_eq!(own.project(&db, &exe), None);
        // Only an editor was in front in between, which isn't asked about here.
        db.upsert_repo("game", &root.to_string_lossy()).unwrap();
        assert_eq!(own.project(&db, &exe), game());
    }

    #[test]
    fn a_program_built_in_a_worktree_belongs_to_the_main_repo() {
        let dir = Folder::new();
        let db = Db::open_in_memory().unwrap();
        let root = dir.repo("game");
        db.upsert_repo("game", &root.to_string_lossy()).unwrap();
        let linked = root.join(".git").join("worktrees").join("fix");
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(linked.join("commondir"), "../..\n").unwrap();
        let worktree = dir.0.join("game-fix");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", linked.display()),
        )
        .unwrap();
        assert_eq!(
            OwnApps::default().project(&db, &worktree.join("build").join("game")),
            game()
        );
    }

    #[test]
    fn a_home_folder_kept_in_git_makes_nothing_yours() {
        let db = Db::open_in_memory().unwrap();
        let dirs = directories::BaseDirs::new().unwrap();
        let home = dirs.home_dir();
        // Only meaningful where the home folder is a repo, so ask the rule itself too.
        let exe = home.join("AppData").join("Discord.exe");
        assert_eq!(git::project_path(home, home, exe.to_str().unwrap()), None);
        assert_eq!(OwnApps::default().project(&db, &exe), None);
    }

    #[test]
    fn using_your_app_is_recorded_every_fifteen_seconds() {
        let mut t = elsewhere();
        let mut out = Vec::new();
        for s in 1..=40 {
            out.extend(t.step(ts(s), idle(0), app()));
        }
        assert_eq!(short(&out), [(1, None), (17, Some(16)), (32, Some(15))]);
        assert!(t.testing());
        // Leaving records the rest, up to the input that took you elsewhere.
        assert_eq!(short(&t.step(ts(42), idle(1), None)), [(41, Some(9))]);
        assert!(!t.testing());
        assert_eq!(t.step(ts(43), idle(0), None), []);
    }

    #[test]
    fn a_look_of_a_few_seconds_is_a_test() {
        let mut t = elsewhere();
        // Clicked at 2, read, clicked away at 6.
        assert_eq!(short(&t.step(ts(3), idle(1), app())), [(2, None)]);
        assert_eq!(t.step(ts(5), idle(3), app()), []);
        assert_eq!(short(&t.step(ts(7), idle(1), None)), [(6, Some(1))]);
    }

    #[test]
    fn an_app_that_opens_by_itself_starts_when_seen() {
        let mut t = elsewhere();
        // The last input was in the terminal, before the last sample.
        assert_eq!(short(&t.step(ts(5), idle(8), app())), [(5, None)]);
        // Nothing touched since: nothing to record, however long.
        assert_eq!(t.step(ts(10), idle(13), app()), []);
        assert_eq!(t.step(ts(20), idle(23), app()), []);
        // Closed by itself too.
        assert_eq!(t.step(ts(25), idle(28), None), []);
    }

    #[test]
    fn held_back_input_is_recorded_when_it_happened() {
        let mut t = elsewhere();
        t.step(ts(5), idle(0), app());
        t.step(ts(10), idle(0), app());
        assert_eq!(t.step(ts(15), idle(5), app()), []);
        assert_eq!(short(&t.step(ts(21), idle(11), app())), [(10, Some(1))]);
        assert_eq!(t.step(ts(36), idle(26), app()), []);
    }

    #[test]
    fn another_page_is_another_test_in_order() {
        let mut t = elsewhere();
        t.step(ts(5), idle(0), page("5173/"));
        let moments = t.step(ts(10), idle(1), page("5173/about"));
        assert_eq!(short(&moments), [(9, Some(1)), (9, None)]);
        assert!(moments[0].at < moments[1].at);
        assert_eq!(moments[1].subject, page("5173/about").unwrap());
    }

    #[test]
    fn sleeping_ends_a_test_and_drops_what_was_held_back() {
        let mut t = elsewhere();
        t.step(ts(5), idle(0), app());
        t.step(ts(10), idle(0), app());
        assert_eq!(short(&t.step(ts(3600), idle(0), app())), [(3600, None)]);
        assert_eq!(t.step(ts(9000), idle(5000), None), []);
    }

    #[test]
    fn the_events_say_what_was_tested_and_not_where_it_is() {
        let dir = Folder::new();
        let db = Db::open_in_memory().unwrap();
        let exe = dir.0.join("secret-name.exe");
        std::fs::write(&exe, "").unwrap();
        let now = Utc::now();
        let moment = |what: What, secs, input_secs| Moment {
            at: now + Duration::seconds(secs),
            subject: Subject {
                project: "game".into(),
                what,
            },
            input_secs,
            last: input_secs.is_some(),
        };
        let mut code = Code::default();
        let moments = [
            moment(What::App(exe.clone()), 60, None),
            moment(What::App(exe), 70, Some(8)),
            moment(What::Site("5173/secret-name".into()), 80, None),
            moment(What::Preview, 90, None),
        ];
        // Nothing until the server says it takes tests: not before the first sync, and not
        // with a server that says nothing about them.
        write(&db, &mut code, &moments).unwrap();
        let old = serde_json::from_str(r#"{"window_s":35,"confirm_s":20}"#).unwrap();
        crate::sync::save_rules(&db, old).unwrap();
        write(&db, &mut code, &moments).unwrap();
        assert_eq!(db.event_count().unwrap(), 0);
        // Nor a preview, until the server says it takes those.
        let no_previews = r#"{"window_s":35,"confirm_s":20,"testing":true}"#;
        crate::sync::save_rules(&db, serde_json::from_str(no_previews).unwrap()).unwrap();
        write(&db, &mut code, &moments[3..]).unwrap();
        assert_eq!(db.event_count().unwrap(), 0);

        crate::sync::save_rules(&db, Default::default()).unwrap();
        write(&db, &mut code, &moments).unwrap();
        let events = db.events_since(now - Duration::minutes(1)).unwrap();
        let kinds: Vec<_> = events
            .iter()
            .map(|e| (e.kind, e.meta.test_kind, e.meta.input_secs))
            .collect();
        assert_eq!(
            kinds,
            [
                (EventKind::TestStarted, Some(TestKind::App), None),
                (EventKind::TestInput, Some(TestKind::App), Some(8)),
                (EventKind::TestStarted, Some(TestKind::Site), None),
                (EventKind::TestStarted, Some(TestKind::Preview), None),
            ]
        );
        let age = events[0].meta.build_age_s.unwrap();
        assert!((55..=65).contains(&age), "{age}");
        assert_eq!(events[0].meta.entity_hash, events[1].meta.entity_hash);
        assert_ne!(events[0].meta.entity_hash, events[2].meta.entity_hash);
        assert!(!serde_json::to_string(&events).unwrap().contains("secret"));
        // A test alone doesn't say what you're working on.
        assert_eq!(db.recent_project(now).unwrap(), None);
    }

    #[test]
    fn the_start_and_the_end_of_a_test_say_which_code_it_was_of() {
        let dir = Folder::new();
        let db = Db::open_in_memory().unwrap();
        crate::sync::save_rules(&db, Default::default()).unwrap();
        let root = dir.0.join("game");
        std::fs::create_dir_all(&root).unwrap();
        let init = std::process::Command::new("git")
            .arg("init")
            .arg(&root)
            .output();
        assert!(init.unwrap().status.success());
        std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
        db.upsert_repo("game", &root.to_string_lossy()).unwrap();
        let exe = root.join("game.exe");
        let now = Utc::now();
        let test = |at: i64, what: &What| {
            let moment = |s, input_secs, last| Moment {
                at: now + Duration::seconds(at + s),
                subject: Subject {
                    project: "game".into(),
                    what: what.clone(),
                },
                input_secs,
                last,
            };
            let moments = [
                moment(0, None, false),
                moment(15, Some(3), false),
                moment(20, Some(1), true),
            ];
            write(&db, &mut Code::default(), &moments).unwrap();
            let events = db.events_since(now + Duration::seconds(at)).unwrap();
            events
                .into_iter()
                .map(|e| e.meta.code_hash)
                .collect::<Vec<_>>()
        };
        let app = What::App(exe);
        let first = test(0, &app);
        assert_eq!(first.len(), 3);
        assert!(first[0].is_some() && first[0] == first[2] && first[1].is_none());
        // The raw hash never leaves: it could be matched against public code.
        assert_ne!(first[0], git::code_state(&root));
        std::fs::write(root.join("main.rs"), "fn main() { jump() }\n").unwrap();
        let second = test(100, &app);
        assert_ne!(first[0], second[0]);
        assert_eq!(test(200, &What::Site("5173/".into()))[0], second[0]);
        std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
        assert_eq!(test(300, &app)[0], first[0], "undone");
    }
}
