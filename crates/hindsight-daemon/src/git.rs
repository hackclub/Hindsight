//! Git: repo roots, paths inside a project, the `post-commit` hook that records commits,
//! and where you were in the repo when you took a snapshot.
//!
//! **Privacy:** only counts, the branch name and the abbreviated commit hash are recorded.
//! Commit messages are never read. A commit's added lines are read on this computer only to
//! hash them and count how many you typed (file names only to skip lockfiles); the lines,
//! hashes and names are never stored or uploaded.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use hindsight_core::{Event, EventKind, EventMeta, Source};

/// Comment line that marks a hook file as ours.
pub const HOOK_MARKER: &str = "# hindsight-git-hook";

/// The nearest ancestor of `dir` that holds `.git` (a directory, or a file in worktrees):
/// the checkout `dir` is in. Git commands run here, because `HEAD`, the index and the
/// branch belong to this checkout and not to the main repository's.
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .take(40)
        .find(|p| p.join(".git").exists())
        .map(Path::to_path_buf)
}

/// The folder a working directory's files are named relative to (see [`project_path`]):
/// its checkout's root, else the directory itself. In a linked worktree that is the
/// worktree, not the main repository: its files are the ones you edit.
pub fn project_root(dir: &Path) -> PathBuf {
    repo_root(dir).unwrap_or_else(|| dir.to_path_buf())
}

/// The repository a checkout belongs to, which is what names the project.
///
/// A linked worktree (`git worktree add`, which Claude Code, Codex and Cursor use, often
/// with a random folder name) is the same project as the repository it was made from, so its
/// time is counted there and not as a project of its own.
#[derive(Debug, PartialEq, Eq)]
pub struct MainRepo {
    /// The main working tree, or for a bare repository the repository's own folder.
    pub path: PathBuf,
    /// The project's name: the folder's, without `.git` for a bare repository.
    pub name: Option<String>,
    /// There's no working tree at `path`, so git commands can't run there.
    pub bare: bool,
}

/// The name of a folder, as a project name.
fn folder_name(dir: &Path) -> Option<String> {
    dir.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// `p` with its `.` and `..` components folded away, without touching the disk (unlike
/// `canonicalize`, which on Windows turns `C:\x` into `\\?\C:\x`).
pub(crate) fn tidy(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            c => out.push(c),
        }
    }
    out
}

/// Where the `.git` *file* of a worktree or submodule points (its `gitdir:` line), or `None`
/// when `.git` is a directory, is missing, or isn't a pointer.
fn gitdir_target(checkout: &Path) -> Option<PathBuf> {
    let dot_git = checkout.join(".git");
    // A pointer is one short line; don't read a huge file someone named `.git`.
    if !std::fs::metadata(&dot_git).is_ok_and(|m| m.is_file() && m.len() <= 4096) {
        return None;
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let target = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    // Relative to the checkout (newer git can write it that way); absolute replaces it.
    (!target.is_empty()).then(|| tidy(&checkout.join(target)))
}

/// The repository's own git folder, when `checkout` is a *linked worktree*: its `.git` file
/// points at `<common>/worktrees/<name>`, whose `commondir` file says where `<common>` is.
/// A submodule's `.git` file also points elsewhere (into the superproject's
/// `.git/modules`), but that folder has no `commondir`: a submodule is a repository of its
/// own, so this is `None` for it. `None` too when either file is gone or unreadable
/// (a worktree whose repository was moved or deleted).
///
/// Two small file reads, because hooks ask this on every event; no `git` is run.
fn linked_common_dir(checkout: &Path) -> Option<PathBuf> {
    let gitdir = gitdir_target(checkout)?;
    let common = std::fs::read_to_string(gitdir.join("commondir")).ok()?;
    let common = tidy(&gitdir.join(common.trim()));
    common.is_dir().then_some(common)
}

/// The folder holding the git data of `checkout` that worktrees share, and so its `hooks/`:
/// `.git` itself, or for a linked worktree the main repository's.
fn common_git_dir(checkout: &Path) -> Option<PathBuf> {
    let dot_git = checkout.join(".git");
    if dot_git.is_dir() {
        Some(dot_git)
    } else {
        linked_common_dir(checkout)
    }
}

/// The repository `checkout` (from [`repo_root`]) belongs to: itself, unless it's a linked
/// worktree, which resolves to the repository it was made from.
pub fn main_repo(checkout: &Path) -> MainRepo {
    let Some(common) = linked_common_dir(checkout) else {
        return MainRepo {
            path: checkout.to_path_buf(),
            name: folder_name(checkout),
            bare: false,
        };
    };
    // `<main>/.git`: the main working tree is its parent.
    if common
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(".git"))
    {
        if let Some(main) = common.parent() {
            return MainRepo {
                path: main.to_path_buf(),
                name: folder_name(main),
                bare: false,
            };
        }
    }
    // Anything else is a bare repository, usually `<name>.git`.
    let name = folder_name(&common).map(|n| match n.strip_suffix(".git") {
        Some(stem) if !stem.is_empty() => stem.to_string(),
        _ => n,
    });
    MainRepo {
        path: common,
        name,
        bare: true,
    }
}

/// The project name for a working directory: its repository's folder (a linked worktree's
/// is its main repository's), else the directory's own name.
pub fn project_name(dir: &Path) -> Option<String> {
    match repo_root(dir) {
        Some(checkout) => main_repo(&checkout).name,
        None => folder_name(dir),
    }
}

/// The path to remember for a project, for the `repos` table: where its repository is, for
/// the commands that run later with no working directory (a snapshot's branch and changed
/// files, and checking that the agent's lines were kept).
///
/// This is the main repository, not the worktree `checkout` that was just seen, though git
/// commands about *this* commit or *this* file always run in the checkout. Worktrees are
/// made and deleted by agents all the time under random names, so a remembered one would
/// soon be gone, and the project would flip to a different one with each worktree seen.
/// The main repository stays, and is the one place every worktree's merged code ends up.
/// A bare repository has no files to look at, so for one the checkout is the best there is.
pub fn recorded_root(checkout: &Path) -> PathBuf {
    let main = main_repo(checkout);
    if main.bare {
        checkout.to_path_buf()
    } else {
        main.path
    }
}

/// `file` as events name it ([`hindsight_core::EventMeta::file_path`]): relative to the
/// project at `root`, with `/` between folders. A relative `file` is taken from `cwd`.
/// `None` for a file outside the project, a folder, or a path that climbs out with `..`:
/// nothing about the rest of your computer is ever sent. `None` too when the "project" is
/// your home folder or holds it, or is a whole drive (an agent started in `~` with no repo):
/// everything you have would be inside it.
pub fn project_path(root: &Path, cwd: &Path, file: &str) -> Option<String> {
    let home = crate::config::home_dir();
    project_path_under(root, cwd, file, home.as_deref())
}

fn project_path_under(root: &Path, cwd: &Path, file: &str, home: Option<&Path>) -> Option<String> {
    use std::path::Component;
    let tidy_root = tidy(root);
    // Windows paths ignore case, and hooks spell the drive either way (`c:\` or `C:\`).
    let same = |a: Component, b: Component| {
        if cfg!(windows) {
            a.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
        } else {
            a == b
        }
    };
    let holds = |outer: &Path, inner: &Path| {
        let mut inner = inner.components();
        outer
            .components()
            .all(|o| inner.next().is_some_and(|i| same(o, i)))
    };
    if tidy_root.parent().is_none() || home.is_some_and(|h| holds(&tidy_root, &tidy(h))) {
        return None;
    }
    let full = cwd.join(file);
    if full.is_dir() {
        return None;
    }
    let mut rest = full.components().filter(|c| *c != Component::CurDir);
    for r in root.components().filter(|c| *c != Component::CurDir) {
        if !same(r, rest.next()?) {
            return None;
        }
    }
    let parts = rest
        .map(|c| match c {
            Component::Normal(s) => s.to_str().map(str::to_string),
            _ => None,
        })
        .collect::<Option<Vec<String>>>()?;
    let path = parts.join("/");
    hindsight_core::event::is_project_path(&path).then_some(path)
}

/// Git in `root`, only to read. Hindsight runs it by itself in any folder an agent worked in,
/// and a repository's own config can name programs git then starts, so those are off: the
/// file-system monitor here, and the filters in [`reading_files`].
fn git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    // `--no-optional-locks`: without taking the index's lock, which a git command of yours may
    // want at the same time. The monitor is set to nothing and not to `false`, which git
    // before 2.36 takes for a program's name.
    cmd.args(["--no-optional-locks", "-c", "core.fsmonitor=", "-C"])
        .arg(root)
        // A partial clone would fetch what's missing, over whatever the config calls ssh. Git
        // before 2.45 doesn't know the first of these; the second leaves it no way to connect.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "none")
        .env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// The filter settings (`filter.<name>.clean` and the like) `root`'s own config makes, each with
/// what your config says instead: nothing, unless you set up a filter by that name yourself, as
/// installing Git LFS does. `None` when git can't tell the two apart (before 2.26) or can't read
/// the config, and when a setting couldn't be passed back to git exactly.
fn own_filters(root: &Path) -> Option<Vec<(String, String)>> {
    // All of the config, and picked from here: asked for a pattern, git on macOS leaves out
    // the names that aren't UTF-8.
    let out = git(root)
        .args(["config", "--show-scope", "-z", "--list"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let mut config = String::new();
    let mut parts = out.stdout.split(|&b| b == 0);
    while let (Some(scope), Some(entry)) = (parts.next(), parts.next()) {
        if entry.starts_with(b"filter.") {
            for part in [scope, entry] {
                // Read loosely, a name that isn't UTF-8 would be replaced under another name.
                config.push_str(std::str::from_utf8(part).ok()?);
                config.push('\0');
            }
        }
    }
    let filters = without_repo_filters(&config);
    // `-c` takes everything up to the first `=` for the key.
    (!filters.iter().any(|(key, _)| key.contains('='))).then_some(filters)
}

/// [`own_filters`] from git's list: `<scope>` and `<key>\n<value>` by turns, each ended by a
/// NUL, the ones that win last.
fn without_repo_filters(config: &str) -> Vec<(String, String)> {
    let mut yours: BTreeMap<&str, &str> = BTreeMap::new();
    let mut theirs = std::collections::BTreeSet::new();
    let mut parts = config.split('\0');
    while let (Some(scope), Some(entry)) = (parts.next(), parts.next()) {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
        if matches!(scope, "system" | "global") {
            yours.insert(key, value);
        } else {
            theirs.insert(key);
        }
    }
    // Only what the repository sets: a `process` set to nothing would keep a `clean` of yours
    // from running.
    theirs
        .into_iter()
        .filter_map(|key| {
            let none = match key.rsplit_once('.')?.1 {
                "clean" | "process" => "",
                "required" => "false",
                _ => return None, // nothing here writes files, which is what `smudge` is for
            };
            let value = yours.get(key).copied().unwrap_or(none);
            Some((key.to_string(), value.to_string()))
        })
        .collect()
}

/// [`git`] for the commands that read the files on disk, which they'd pass through the
/// repository's filters: each is a program of the repository's choosing. Set with `-c`, since
/// git before 2.31 ignores settings in the environment.
fn reading_files(root: &Path) -> Option<Command> {
    let mut cmd = git(root);
    for (key, value) in own_filters(root)? {
        cmd.args(["-c", &format!("{key}={value}")]);
    }
    Some(cmd)
}

/// Run git in `root`; trimmed stdout on success.
fn run(root: &Path, args: &[&str]) -> Option<String> {
    let out = git(root).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Branch (`None` when detached) and abbreviated hash of `HEAD`.
pub fn head(root: &Path) -> (Option<String>, Option<String>) {
    let branch = run(root, &["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| b != "HEAD");
    let commit = run(root, &["rev-parse", "--short", "HEAD"]);
    (branch, commit)
}

/// Whether a rebase is replaying commits in `root`. Git runs `post-commit` for every commit
/// a rebase re-applies, but each was recorded when it was first made: counting the replays
/// would add commits and lines nobody just wrote, every one of them a sign you were there.
pub fn rebasing(root: &Path) -> bool {
    ["rebase-merge", "rebase-apply"].iter().any(|d| {
        // `--git-path` also finds a linked worktree's own rebase state.
        run(root, &["rev-parse", "--git-path", d]).is_some_and(|p| root.join(p).is_dir())
    })
}

/// Files with uncommitted changes (including untracked ones).
pub fn dirty_files(root: &Path) -> Option<u32> {
    // Submodules only count when they moved to another commit: looking inside one runs git
    // there with its own config.
    let out = reading_files(root)?
        .args(["status", "--porcelain", "--ignore-submodules=dirty"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let lines = String::from_utf8_lossy(&out.stdout).lines().count();
    Some(u32::try_from(lines).unwrap_or(u32::MAX))
}

/// `" 3 files changed, 10 insertions(+), 2 deletions(-)"` -> (3, 10, 2).
pub fn parse_shortstat(s: &str) -> (u32, u32, u32) {
    let (mut files, mut added, mut removed) = (0, 0, 0);
    for part in s.split(',') {
        let mut words = part.split_whitespace();
        let (Some(n), Some(what)) = (words.next(), words.next()) else {
            continue;
        };
        let Ok(n) = n.parse::<u32>() else { continue };
        if what.starts_with("file") {
            files = n;
        } else if what.starts_with("insertion") {
            added = n;
        } else if what.starts_with("deletion") {
            removed = n;
        }
    }
    (files, added, removed)
}

/// The agent whose shell this process runs in, if any: Claude Code sets `CLAUDECODE`,
/// OpenCode sets `OPENCODE_SESSION_ID` for its shell tool, Codex sets `CODEX_TOOL_CALL_ID`
/// for each command it runs, and Cursor's agent sets `CURSOR_AGENT=1` for its commands (in
/// the editor and in the CLI; terminals you open in Cursor don't get it, seen in Cursor
/// 3.32's code), and Antigravity's agent sets `ANTIGRAVITY_CONVERSATION_ID` for its commands
/// (`agy` 1.5.20; per conversation, like OpenCode's session id), and Copilot's agent sets
/// `COPILOT_AGENT_SESSION_ID` for its commands (VS Code 1.149). A commit made there is the
/// agent's, not yours.
///
/// OpenCode's plain `OPENCODE` is no sign: a terminal you open in OpenCode, or anything
/// started from it, can inherit that from OpenCode's own environment, and a commit you type
/// there is yours. Only the agent's command gets the session id.
pub fn agent_from_env(is_set: impl Fn(&str) -> bool) -> Option<Source> {
    if is_set("CLAUDECODE") {
        Some(Source::ClaudeCode)
    } else if is_set("OPENCODE_SESSION_ID") {
        Some(Source::opencode())
    } else if is_set("CODEX_TOOL_CALL_ID") {
        // Not `CODEX_THREAD_ID` or `CODEX_SESSION_ID`, which name the session and could
        // reach a terminal you open from Codex: only the agent's own commands get a call id.
        Some(Source::codex())
    } else if is_set("CURSOR_AGENT") {
        Some(Source::cursor_agent())
    } else if is_set("ANTIGRAVITY_CONVERSATION_ID") {
        Some(Source::antigravity_agent())
    } else if is_set("GEMINI_CLI") {
        // Gemini CLI puts `GEMINI_CLI=1` in the environment of its shell tool, not of its
        // hooks. Antigravity is checked first: its shell descends from Gemini CLI's.
        Some(Source::gemini_cli())
    } else if is_set("COPILOT_AGENT_SESSION_ID") {
        // Not `COPILOT_CLI`, `COPILOT_HOME` and the like, which Copilot's hooks and its
        // runtime carry too: only the agent's own commands get a session id.
        Some(Source::copilot())
    } else if is_set("KIMI_CODE_SESSION_ID") {
        // Kimi Code sets it for its shell tool only, not for its hooks.
        Some(Source::kimi_code())
    } else if is_set("QWEN_CODE_TOOL_CALL_ID") {
        Some(Source::qwen_code())
    } else if is_set("PI_SESSION_ID") {
        // Pi's bash tool sets it for the commands the agent runs, and takes an inherited one
        // out of everything else.
        Some(Source::pi())
    } else if is_set("KILO_SESSION_ID") {
        // Set by our Kilo Code plugin (`adapters/kilo-code`), through its `shell.env` hook.
        Some(Source::kilo_code())
    } else if is_set("AMP_CURRENT_THREAD_ID") {
        // Amp sets it for its shell tool only, not for its plugins.
        Some(Source::amp())
    } else if is_set("CLINE_CONNECTOR_CLI_LAUNCH") {
        // Cline's CLI sets it for itself, so its commands have it too (seen in 3.0.77). It
        // has nothing for its shell tool alone.
        Some(Source::cline())
    } else {
        None
    }
}

/// Which of the lines in the commit just made are new, so that none is counted twice.
#[derive(Debug, PartialEq, Eq)]
pub enum NewLines {
    /// All that it changes.
    All,
    /// `git commit --amend`: what changed since the commit it replaces, which was recorded when
    /// it was made.
    Since(String),
    /// None that can be told: a merge's were written on another branch, a cherry-pick's in the
    /// commit it copies, and a revert puts back what was there before.
    Nothing,
}

/// What git's own log of `HEAD` says made the commit it is at now: `commit`, `commit (amend)`,
/// `cherry-pick`... The rest of the entry, which holds the commit's subject, is dropped here.
/// `None` for a repository that keeps no such log, or no longer does.
fn made_by(root: &Path) -> Option<String> {
    let args = ["log", "-g", "-1", "-s", "--no-show-signature"];
    let last = run(root, &[&args[..], &["--format=%H %gs", "HEAD"]].concat())?;
    let (commit, entry) = last.split_once(' ')?;
    (run(root, &["rev-parse", "HEAD"])? == commit)
        .then(|| entry.split(':').next().unwrap_or_default().to_string())
}

/// See [`NewLines`]: about `HEAD`, right after it was committed.
pub fn new_lines(root: &Path) -> NewLines {
    match made_by(root).as_deref() {
        Some("commit (amend)") => {
            let replaced = run(root, &["rev-parse", "-q", "--verify", "HEAD@{1}^{commit}"]);
            replaced.map_or(NewLines::Nothing, NewLines::Since)
        }
        Some("cherry-pick" | "commit (cherry-pick)" | "revert") => NewLines::Nothing,
        _ if run(root, &["rev-parse", "-q", "--verify", "HEAD^2"]).is_some() => NewLines::Nothing,
        _ => NewLines::All,
    }
}

/// The diff that brought the `new` lines, in the form `how` asks for.
fn new_diff(root: &Path, new: &NewLines, how: &[&str]) -> Option<String> {
    let mut cmd = git(root);
    let from = match new {
        NewLines::All => {
            cmd.args(["show", "--format=", "--no-show-signature"]);
            None
        }
        NewLines::Since(commit) => {
            cmd.arg("diff");
            Some(commit)
        }
        NewLines::Nothing => return None,
    };
    // The config can name a program for diffs and one to convert files with, and ask for the
    // diff inside a submodule, which git makes by running there.
    let out = cmd
        .args(["--no-ext-diff", "--no-textconv", "--submodule=short"])
        .args(how)
        .args(from)
        .args(["HEAD", "--"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The commit just made in `root`, as an event. `root` is the checkout the commit was made
/// in (a linked worktree has its own `HEAD`), and the event is for the project that checkout
/// belongs to. `new` is which of its lines to count. `agent` is the agent that made it (see
/// [`agent_from_env`]); its commits don't count as a sign you were there.
pub fn commit_event(
    root: &Path,
    new: &NewLines,
    now: DateTime<Utc>,
    agent: Option<Source>,
) -> Event {
    let (branch, commit) = head(root);
    let changed = (*new != NewLines::Nothing).then(|| {
        let stat = new_diff(root, new, &["--shortstat"]).unwrap_or_default();
        parse_shortstat(&stat)
    });
    let meta = EventMeta {
        git_branch: branch.map(|b| {
            b.chars()
                .take(hindsight_core::event::MAX_BRANCH_CHARS)
                .collect()
        }),
        commit_hash: commit,
        files_changed: changed.map(|(files, _, _)| files),
        lines_added: changed.map(|(_, added, _)| added),
        lines_removed: changed.map(|(_, _, removed)| removed),
        ..EventMeta::default()
    };
    Event::new(now, agent.unwrap_or(Source::Git), EventKind::Commit)
        .with_project(project_name(root))
        .with_meta(meta)
}

/// Most added lines looked at in one commit; past that it's a vendored or generated drop.
const MAX_ATTRIBUTED_LINES: usize = 50_000;

/// Whether lines added to `path` say anything about who wrote the code: a source file, not
/// a lockfile or minified bundle.
fn is_authored_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let generated = name.ends_with(".lock")
        || name.ends_with("-lock.json")
        || name.ends_with("-lock.yaml")
        || name.ends_with(".min.js")
        || name.ends_with(".min.css");
    !generated && crate::hook::language_from_path(&name).is_some()
}

/// The lines a `git show --unified=0` diff adds to authored files, normalized like
/// kept-code tracking ([`crate::hook::tracked_line`]); short lines are left out.
pub fn parse_added_lines(diff: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut counting = false;
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ ") {
            let path = path.trim().trim_matches('"');
            counting = path != "/dev/null" && is_authored_file(path);
        } else if line.starts_with("diff ") || line.starts_with("--- ") {
            continue;
        } else if let Some(added) = line.strip_prefix('+') {
            if counting {
                out.extend(crate::hook::tracked_line(added));
                if out.len() >= MAX_ATTRIBUTED_LINES {
                    break;
                }
            }
        }
    }
    out
}

/// The tracked `new` lines of `HEAD` in authored files, read here and never stored. `None` when
/// none can be told to be new, or when git fails.
pub fn added_lines(root: &Path, new: &NewLines) -> Option<Vec<String>> {
    let diff = new_diff(root, new, &["--unified=0", "--no-color", "--no-renames"])?;
    Some(
        parse_added_lines(&diff)
            .into_iter()
            .map(String::from)
            .collect(),
    )
}

/// Every tracked file of the repo, as absolute paths. `None` when git can't say.
pub fn tracked_files(root: &Path) -> Option<Vec<PathBuf>> {
    let out = git(root).args(["ls-files", "-z"]).output().ok()?;
    out.status.success().then(|| {
        out.stdout
            .split(|&b| b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| root.join(String::from_utf8_lossy(p).as_ref()))
            .collect()
    })
}

/// The most files whose contents [`code_state`] reads: the uncommitted ones.
const MAX_READ_FILES: usize = 2_000;
/// And the largest. A bigger one counts by its size and when it was written.
const MAX_READ_BYTES: u64 = 1024 * 1024;

/// A hash of every file in the checkout as it is on disk now, but for the ignored ones: two
/// are the same exactly when the files are. Committing changes nothing, and neither does
/// changing something and changing it back. Only for comparing: it is keyed before it is
/// stored ([`crate::testing`]).
pub fn code_state(checkout: &Path) -> Option<String> {
    let list = |args: &[&str]| -> Option<Vec<String>> {
        let out = reading_files(checkout)?.args(args).output().ok()?;
        out.status.success().then(|| {
            out.stdout
                .split(|&b| b == 0)
                .filter(|p| !p.is_empty())
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect()
        })
    };
    // `<mode> <id> <stage>\t<path>`: what git has of each file, which holds for all but the
    // changed ones.
    let mut files: BTreeMap<String, String> = list(&["ls-files", "-s", "-z"])?
        .iter()
        .filter_map(|l| {
            let (info, path) = l.split_once('\t')?;
            Some((path.to_string(), info.split(' ').nth(1)?.to_string()))
        })
        .collect();
    let mut changed = list(&[
        "diff-files",
        "--name-only",
        "--ignore-submodules=dirty",
        "-z",
    ])?;
    changed.extend(list(&["ls-files", "-o", "--exclude-standard", "-z"])?);
    let mut read = Vec::new();
    for path in changed {
        files.remove(&path);
        let Ok(meta) = std::fs::metadata(checkout.join(&path)) else {
            continue; // deleted
        };
        if !meta.is_file() {
            continue; // a repository inside this one
        }
        if meta.len() <= MAX_READ_BYTES && read.len() < MAX_READ_FILES && !path.contains('\n') {
            read.push(path);
        } else {
            let written = meta.modified().ok().map(DateTime::<Utc>::from);
            let written = written.map_or(0, |t| t.timestamp_millis());
            files.insert(path, format!("{}:{written}", meta.len()));
        }
    }
    let ids = blob_ids(checkout, &read)?;
    files.extend(read.into_iter().zip(ids));

    let mut hash = blake3::Hasher::new();
    for (path, id) in &files {
        for part in [path, id] {
            hash.update(part.as_bytes());
            hash.update(&[0]);
        }
    }
    Some(hash.finalize().to_hex().to_string())
}

/// The id git would give each of these files, without storing them.
fn blob_ids(checkout: &Path, paths: &[String]) -> Option<Vec<String>> {
    if paths.is_empty() {
        return Some(Vec::new());
    }
    let mut child = reading_files(checkout)?
        .args(["hash-object", "--stdin-paths"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let lines = paths.join("\n") + "\n";
    // Written from a thread of its own: git answers while it still reads.
    let out = std::thread::scope(|s| {
        s.spawn(move || stdin.write_all(lines.as_bytes()));
        child.wait_with_output()
    })
    .ok()?;
    let ids: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    (out.status.success() && ids.len() == paths.len()).then_some(ids)
}

/// A checkout and every other working tree of its repository.
pub fn checkouts(checkout: &Path) -> Vec<PathBuf> {
    let mut out = vec![checkout.to_path_buf()];
    let main = main_repo(checkout);
    if !main.bare {
        out.push(main.path);
    }
    let linked = common_git_dir(checkout).map(|d| d.join("worktrees"));
    for entry in linked.and_then(|d| d.read_dir().ok()).into_iter().flatten() {
        // `gitdir` holds the path of the worktree's `.git` file.
        let tree = entry
            .ok()
            .and_then(|e| std::fs::read_to_string(e.path().join("gitdir")).ok())
            .and_then(|g| Path::new(g.trim()).parent().map(Path::to_path_buf));
        out.extend(tree.filter(|t| t.join(".git").exists()));
    }
    // One folder may go by two paths: on macOS, `/var` is a link to `/private/var`, and git
    // answers with the latter.
    let real = |p: &PathBuf| p.canonicalize().unwrap_or_else(|_| p.clone());
    out.sort_by_cached_key(real);
    out.dedup_by_key(|p| real(p));
    out
}

/// Tells the repository `checkout` belongs to from another one made at the same place later:
/// when its git folder was made. `None` where the file system doesn't say.
pub fn made_at(checkout: &Path) -> Option<String> {
    let made = common_git_dir(checkout)?.metadata().ok()?.created().ok()?;
    Some(DateTime::<Utc>::from(made).timestamp_millis().to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookState {
    /// Our hook is in place.
    Installed,
    /// The repo already has its own `post-commit` hook; we leave it alone.
    Foreign,
    /// No hook yet.
    Missing,
    /// Hooks live elsewhere (`core.hooksPath`), or there's no repository folder to put one
    /// in (a submodule's `.git` is a file, and a worktree whose repository is gone).
    Unavailable,
}

/// Where `root`'s `post-commit` hook goes. Every worktree of a repository shares the one
/// `hooks/` folder of its main repository, so that is where a worktree's hook lives, not
/// beside its `.git` file.
fn hook_path(root: &Path) -> Option<PathBuf> {
    Some(common_git_dir(root)?.join("hooks").join("post-commit"))
}

pub fn hook_state(root: &Path) -> HookState {
    let Some(path) = hook_path(root) else {
        return HookState::Unavailable;
    };
    match std::fs::read_to_string(&path) {
        Ok(s) if s.contains(HOOK_MARKER) => HookState::Installed,
        Ok(_) => HookState::Foreign,
        Err(_)
            if run(root, &["config", "--get", "core.hooksPath"]).is_some_and(|p| !p.is_empty()) =>
        {
            HookState::Unavailable
        }
        Err(_) => HookState::Missing,
    }
}

/// The hook script. It calls this daemon binary, falling back to whatever is on `PATH`.
pub fn hook_script(exe: &Path) -> String {
    let exe = exe
        .to_string_lossy()
        .replace('\\', "/")
        .replace('\'', "'\\''");
    format!(
        "#!/bin/sh\n\
         {HOOK_MARKER}\n\
         # Added by Hindsight: records that you committed (time, project, branch, line counts).\n\
         # The lines it adds are read here only to count which ones you typed: no code, file\n\
         # names or commit messages are kept or sent. Delete this file to stop.\n\
         exe='{exe}'\n\
         [ -x \"$exe\" ] || exe=hindsight-daemon\n\
         \"$exe\" git-hook >/dev/null 2>&1 || true\n"
    )
}

/// Install the hook unless the repo has its own. Returns the state afterwards.
pub fn install_hook(root: &Path, exe: &Path) -> Result<HookState> {
    let state = hook_state(root);
    if state != HookState::Missing {
        return Ok(state);
    }
    let path = hook_path(root).context("no .git directory")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, hook_script(exe))
        .with_context(|| format!("writing {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(HookState::Installed)
}

/// Set `HINDSIGHT_GIT_HOOK=off` to never install the hook automatically.
pub fn auto_install_enabled() -> bool {
    !std::env::var("HINDSIGHT_GIT_HOOK").is_ok_and(|v| v.eq_ignore_ascii_case("off"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_that_owns_the_shell_made_the_commit() {
        let with = |names: &'static [&'static str]| move |n: &str| names.contains(&n);
        assert_eq!(agent_from_env(with(&[])), None);
        assert_eq!(
            agent_from_env(with(&["CLAUDECODE"])),
            Some(Source::ClaudeCode)
        );
        // OpenCode's shell tool.
        assert_eq!(
            agent_from_env(with(&["OPENCODE", "OPENCODE_SESSION_ID"])),
            Some(Source::opencode())
        );
        // A terminal you opened in OpenCode: you made the commit.
        assert_eq!(
            agent_from_env(with(&["OPENCODE", "OPENCODE_TERMINAL"])),
            None
        );
        assert_eq!(agent_from_env(with(&["OPENCODE"])), None);
        // Kimi Code 2.11, Qwen Code 0.31, Pi 1.11 and Amp mark their shell tool's commands,
        // Cline 3.0 all of its own, and our plugin Kilo Code's.
        for (name, agent) in [
            ("KIMI_CODE_SESSION_ID", Source::kimi_code()),
            ("QWEN_CODE_TOOL_CALL_ID", Source::qwen_code()),
            ("PI_SESSION_ID", Source::pi()),
            ("KILO_SESSION_ID", Source::kilo_code()),
            ("AMP_CURRENT_THREAD_ID", Source::amp()),
            ("CLINE_CONNECTOR_CLI_LAUNCH", Source::cline()),
        ] {
            assert_eq!(agent_from_env(|v| v == name), Some(agent));
        }
        // Claude Code started from inside an OpenCode terminal is still Claude Code.
        assert_eq!(
            agent_from_env(with(&["OPENCODE", "OPENCODE_TERMINAL", "CLAUDECODE"])),
            Some(Source::ClaudeCode)
        );
        // Codex's command, as seen in `codex exec` 0.172; a terminal that only carries the
        // session's ids is yours.
        assert_eq!(
            agent_from_env(with(&[
                "CODEX_THREAD_ID",
                "CODEX_SESSION_ID",
                "CODEX_TOOL_CALL_ID"
            ])),
            Some(Source::codex())
        );
        assert_eq!(
            agent_from_env(with(&["CODEX_THREAD_ID", "CODEX_SESSION_ID"])),
            None
        );
        // Cursor's agent's command, as seen in Cursor 3.32; its hooks and your terminals
        // carry `CURSOR_VERSION` and the like, but not `CURSOR_AGENT`.
        assert_eq!(
            agent_from_env(with(&[
                "CURSOR_AGENT",
                "CURSOR_CONVERSATION_ID",
                "CURSOR_REQUEST_ID"
            ])),
            Some(Source::cursor_agent())
        );
        assert_eq!(
            agent_from_env(with(&["CURSOR_VERSION", "CURSOR_PROJECT_DIR"])),
            None
        );
        // Antigravity's agent's command, as seen in `agy` 1.5.20; the IDE's own terminals
        // carry only the IDE's variables.
        assert_eq!(
            agent_from_env(with(&[
                "ANTIGRAVITY_AGENT",
                "ANTIGRAVITY_CONVERSATION_ID",
                "ANTIGRAVITY_TRAJECTORY_ID"
            ])),
            Some(Source::antigravity_agent())
        );
        assert_eq!(agent_from_env(with(&["ANTIGRAVITY_VSCODE_HOST"])), None);
        // Gemini CLI's shell tool; Antigravity's own variables win over it.
        assert_eq!(
            agent_from_env(with(&["GEMINI_CLI"])),
            Some(Source::gemini_cli())
        );
        assert_eq!(
            agent_from_env(with(&["GEMINI_CLI", "ANTIGRAVITY_CONVERSATION_ID"])),
            Some(Source::antigravity_agent())
        );
        // Copilot's agent's command, as seen in VS Code 1.149 (the Copilot CLI's runtime sets
        // the same); its hooks' environment has the other `COPILOT_*` variables, not this one.
        assert_eq!(
            agent_from_env(with(&[
                "COPILOT_AGENT_SESSION_ID",
                "COPILOT_CLI",
                "COPILOT_ASKPASS_ENDPOINT"
            ])),
            Some(Source::copilot())
        );
        assert_eq!(
            agent_from_env(with(&[
                "COPILOT_CLI",
                "COPILOT_HOME",
                "COPILOT_HOOK_DEPTH",
                "COPILOT_PROJECT_DIR"
            ])),
            None
        );
    }

    #[test]
    fn shortstat_parses_every_shape() {
        assert_eq!(
            parse_shortstat(" 3 files changed, 10 insertions(+), 2 deletions(-)"),
            (3, 10, 2)
        );
        assert_eq!(
            parse_shortstat(" 1 file changed, 1 insertion(+)"),
            (1, 1, 0)
        );
        assert_eq!(
            parse_shortstat(" 1 file changed, 4 deletions(-)"),
            (1, 0, 4)
        );
        assert_eq!(parse_shortstat(""), (0, 0, 0));
    }

    #[test]
    fn added_lines_come_from_source_files_only() {
        let diff = "\
diff --git a/src/main.rs b/src/main.rs
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,0 +2,3 @@
+fn handwritten_helper() -> u32 {
+    }
+let value = handwritten_helper();
-let removed_line_here = 1;
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,0 +1,1 @@
+name = \"some-generated-crate\"
diff --git a/old.rs b/old.rs
--- a/old.rs
+++ /dev/null
diff --git a/web/package-lock.json b/web/package-lock.json
+++ b/web/package-lock.json
+  \"resolved\": \"https://registry.example/x\",
";
        assert_eq!(
            parse_added_lines(diff),
            vec![
                "fn handwritten_helper() -> u32 {",
                "let value = handwritten_helper();"
            ]
        );
    }

    #[test]
    fn hook_is_installed_once_and_never_over_a_foreign_one() {
        let dir = std::env::temp_dir().join(format!("hindsight-git-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(dir.join(".git").join("hooks")).unwrap();
        assert_eq!(hook_state(&dir), HookState::Missing);
        let exe = Path::new("C:\\Program Files\\it's\\hindsight-daemon.exe");
        assert_eq!(install_hook(&dir, exe).unwrap(), HookState::Installed);
        let script = std::fs::read_to_string(dir.join(".git/hooks/post-commit")).unwrap();
        assert!(script.contains("C:/Program Files/it'\\''s/hindsight-daemon.exe"));
        assert_eq!(install_hook(&dir, exe).unwrap(), HookState::Installed);

        std::fs::write(dir.join(".git/hooks/post-commit"), "#!/bin/sh\necho mine\n").unwrap();
        assert_eq!(install_hook(&dir, exe).unwrap(), HookState::Foreign);
        assert_eq!(
            std::fs::read_to_string(dir.join(".git/hooks/post-commit")).unwrap(),
            "#!/bin/sh\necho mine\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rebase_in_progress_is_noticed() {
        let dir = std::env::temp_dir().join(format!("hindsight-rebase-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(git(&dir).arg("init").output().unwrap().status.success());
        assert!(!rebasing(&dir));
        for state in ["rebase-merge", "rebase-apply"] {
            std::fs::create_dir_all(dir.join(".git").join(state)).unwrap();
            assert!(rebasing(&dir), "{state}");
            std::fs::remove_dir_all(dir.join(".git").join(state)).unwrap();
        }
        assert!(!rebasing(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paths_are_named_inside_their_project() {
        let dir = std::env::temp_dir().join(format!("hindsight-paths-{}", uuid::Uuid::now_v7()));
        let root = dir.join("proj");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let file = root.join("src").join("lib.rs");
        let full = file.to_str().unwrap();
        assert_eq!(project_root(&root.join("src")), root);
        assert_eq!(
            project_path(&root, &root, full).as_deref(),
            Some("src/lib.rs")
        );
        // Relative to the working directory, which may be a folder inside the project.
        assert_eq!(
            project_path(&root, &root.join("src"), "lib.rs").as_deref(),
            Some("src/lib.rs")
        );
        assert_eq!(
            project_path(&root, &root, "./src/lib.rs").as_deref(),
            Some("src/lib.rs")
        );
        // Outside the project, climbing out of it, or a folder: never named.
        let outside = dir.join("secret.txt");
        assert_eq!(project_path(&root, &root, outside.to_str().unwrap()), None);
        assert_eq!(project_path(&root, &root, "../secret.txt"), None);
        assert_eq!(project_path(&root, &root, "src/../../secret.txt"), None);
        assert_eq!(project_path(&root, &root, "src"), None);
        assert_eq!(
            project_path(&root, &root, full.trim_end_matches("lib.rs")),
            None
        );
        // A "project" that is your home folder, holds it, or is the whole drive names nothing.
        let home = dir.join("home").join("me");
        let key = home.join(".ssh").join("id_ed25519");
        let key = key.to_str().unwrap();
        for wide in [home.as_path(), &dir.join("home"), Path::new("/")] {
            assert_eq!(project_path_under(wide, wide, key, Some(&home)), None);
        }
        assert_eq!(
            project_path_under(
                &home.join("proj"),
                &home.join("proj"),
                "src/a.rs",
                Some(&home)
            )
            .as_deref(),
            Some("src/a.rs")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_match_whatever_the_case_of_the_drive() {
        let root = Path::new(r"C:\code\proj");
        assert_eq!(
            project_path(root, root, r"c:\code\proj\src\lib.rs").as_deref(),
            Some("src/lib.rs")
        );
        assert_eq!(
            project_path(root, root, "C:/code/proj/src/lib.rs").as_deref(),
            Some("src/lib.rs")
        );
    }

    #[test]
    fn repo_root_walks_up() {
        let dir = std::env::temp_dir().join(format!("hindsight-root-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        assert_eq!(repo_root(&dir.join("a/b")), Some(dir.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- worktrees ------------------------------------------------------------------------

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hindsight-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// How git spells a path inside the files it writes.
    fn spelled(p: &Path) -> String {
        p.to_string_lossy().replace('\\', "/")
    }

    /// Make `wt` a linked worktree of the repository whose git folder is `common`, laid out
    /// the way `git worktree add` does it.
    fn link_worktree(common: &Path, wt: &Path, name: &str) {
        let admin = common.join("worktrees").join(name);
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", spelled(&wt.join(".git"))),
        )
        .unwrap();
        std::fs::create_dir_all(wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", spelled(&admin))).unwrap();
    }

    #[test]
    fn a_worktree_is_its_main_repo_whatever_it_is_called() {
        let dir = temp_dir("wt");
        let main = dir.join("hindsight-main");
        std::fs::create_dir_all(main.join(".git")).unwrap();
        let wt = dir.join("zealous-otter-1f3a");
        link_worktree(&main.join(".git"), &wt, "zealous-otter-1f3a");
        std::fs::create_dir_all(wt.join("src/deep")).unwrap();

        for cwd in [&wt, &wt.join("src/deep"), &main] {
            assert_eq!(project_name(cwd).as_deref(), Some("hindsight-main"));
        }
        // Git commands and file paths still belong to the worktree's own checkout.
        assert_eq!(repo_root(&wt.join("src/deep")), Some(wt.clone()));
        assert_eq!(project_root(&wt.join("src")), wt);
        // What's remembered for the project is the main repo, from either.
        assert_eq!(recorded_root(&wt), main);
        assert_eq!(recorded_root(&main), main);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_worktree_inside_the_main_repo_is_its_main_repo() {
        // Claude Code puts its worktrees in `<repo>/.claude/worktrees/<name>`.
        let dir = temp_dir("nested");
        let main = dir.join("proj");
        std::fs::create_dir_all(main.join(".git")).unwrap();
        let wt = main.join(".claude/worktrees/bold-fox");
        link_worktree(&main.join(".git"), &wt, "bold-fox");

        assert_eq!(project_name(&wt).as_deref(), Some("proj"));
        assert_eq!(repo_root(&wt), Some(wt.clone()));
        assert_eq!(recorded_root(&wt), main);
        // Before the agent has stepped into it, the folder is just inside the main repo.
        assert_eq!(
            project_name(&main.join(".claude/worktrees")).as_deref(),
            Some("proj")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worktrees_of_a_bare_repo_are_named_after_it() {
        let dir = temp_dir("bare");
        let bare = dir.join("proj.git");
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        let wt = dir.join("feature-x");
        link_worktree(&bare, &wt, "feature-x");

        assert_eq!(project_name(&wt).as_deref(), Some("proj"));
        let main = main_repo(&wt);
        assert!(main.bare);
        assert_eq!(main.path, bare);
        // No files to look at in the bare repo: the checkout is what can be read.
        assert_eq!(recorded_root(&wt), wt);

        // A bare repo folder needn't end in `.git`, and one that does isn't left nameless.
        let plain = dir.join("shared");
        std::fs::create_dir_all(&plain).unwrap();
        let wt2 = dir.join("other");
        link_worktree(&plain, &wt2, "other");
        assert_eq!(project_name(&wt2).as_deref(), Some("shared"));
        let dotgit = dir.join(".git");
        std::fs::create_dir_all(&dotgit).unwrap();
        let wt3 = dir.join("third");
        link_worktree(&dotgit, &wt3, "third");
        assert_eq!(
            project_name(&wt3).as_deref(),
            Some(dir.file_name().unwrap().to_str().unwrap())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_submodule_keeps_its_own_name() {
        // `.git` is a file here too, but it points into the superproject's `.git/modules`,
        // which has no `commondir`: the submodule is a repository of its own.
        let dir = temp_dir("sub");
        let sup = dir.join("super");
        std::fs::create_dir_all(sup.join(".git/modules/engine")).unwrap();
        let sub = sup.join("libs/engine");
        std::fs::create_dir_all(sub.join("src")).unwrap();
        std::fs::write(sub.join(".git"), "gitdir: ../../.git/modules/engine\n").unwrap();

        assert_eq!(project_name(&sub.join("src")).as_deref(), Some("engine"));
        assert_eq!(project_name(&sup).as_deref(), Some("super"));
        assert_eq!(repo_root(&sub.join("src")), Some(sub.clone()));
        assert_eq!(recorded_root(&sub), sub);
        // Its hooks aren't ours to place.
        assert_eq!(hook_state(&sub), HookState::Unavailable);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_worktree_that_cant_be_followed_is_named_for_its_own_folder() {
        let dir = temp_dir("dangling");
        let broken = |text: &str| {
            let wt = dir.join(format!("wt-{}", uuid::Uuid::now_v7()));
            std::fs::create_dir_all(&wt).unwrap();
            std::fs::write(wt.join(".git"), text).unwrap();
            wt
        };
        let gone = spelled(&dir.join("deleted/.git/worktrees/x"));
        // The repository was deleted, so the pointer leads nowhere.
        let wt = broken(&format!("gitdir: {gone}\n"));
        assert_eq!(
            project_name(&wt),
            wt.file_name().map(|n| n.to_string_lossy().into_owned())
        );
        assert_eq!(recorded_root(&wt), wt);
        assert_eq!(hook_state(&wt), HookState::Unavailable);
        assert!(install_hook(&wt, Path::new("hindsight-daemon")).is_ok());
        assert!(!dir.join("deleted").exists());
        // The pointer works but `commondir` leads nowhere.
        let admin = dir.join("moved/.git/worktrees/y");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(admin.join("commondir"), "../../../nowhere\n").unwrap();
        let wt = broken(&format!("gitdir: {}\n", spelled(&admin)));
        assert_eq!(
            project_name(&wt),
            wt.file_name().map(|n| n.to_string_lossy().into_owned())
        );
        // Not a pointer at all: empty, a stray line, a directory name that isn't there.
        for text in [
            "",
            "\n",
            "hello\n",
            "gitdir:\n",
            "gitdir: \n",
            "gitdir: ../../..\n",
        ] {
            let wt = broken(text);
            assert_eq!(
                project_name(&wt),
                wt.file_name().map(|n| n.to_string_lossy().into_owned()),
                "{text:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_worktree_with_relative_pointers_is_followed() {
        // Newer git can write `gitdir:` relative to the worktree, and `commondir` absolute.
        let dir = temp_dir("relative");
        let main = dir.join("proj");
        std::fs::create_dir_all(main.join(".git")).unwrap();
        let admin = main.join(".git/worktrees/w");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(admin.join("commondir"), spelled(&main.join(".git"))).unwrap();
        let wt = dir.join("w");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: ../proj/.git/worktrees/w\n").unwrap();
        assert_eq!(project_name(&wt).as_deref(), Some("proj"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_state_of_the_code_is_what_the_files_hold() {
        let dir = temp_dir("state");
        let main = dir.join("game");
        std::fs::create_dir_all(main.join("src")).unwrap();
        let ok = |root: &Path, args: &[&str]| {
            let out = git(root)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        assert_eq!(code_state(&main), None, "not a repo");
        ok(&main, &["init"]);
        let write = |name: &str, text: &str| std::fs::write(main.join(name), text).unwrap();
        let state = || code_state(&main).unwrap();
        let empty = state();
        write(".gitignore", "target\n");
        write("src/main.rs", "one\n");
        write("src/with space é.rs", "two\n");
        let first = state();
        assert_ne!(first, empty);
        // Committing it isn't a change, and nor is what's ignored.
        ok(&main, &["add", "."]);
        assert_eq!(state(), first);
        ok(&main, &["commit", "-m", "first"]);
        assert_eq!(state(), first);
        std::fs::create_dir_all(main.join("target")).unwrap();
        write("target/game.exe", "built");
        assert_eq!(state(), first);
        // A change is, until it's undone.
        write("src/main.rs", "one!\n");
        let changed = state();
        assert_ne!(changed, first);
        ok(&main, &["commit", "-am", "second"]);
        assert_eq!(state(), changed);
        write("src/main.rs", "one\n");
        assert_eq!(state(), first);
        // So is a file more or less.
        write("src/new.rs", "");
        assert_ne!(state(), first);
        std::fs::remove_file(main.join("src/new.rs")).unwrap();
        assert_eq!(state(), first);
        std::fs::remove_file(main.join("src/main.rs")).unwrap();
        assert_ne!(state(), first);
        write("src/main.rs", "one\n");
        // One too large to read.
        write("level.bin", &"x".repeat(1 << 20 | 1));
        assert_ne!(state(), first);
        std::fs::remove_file(main.join("level.bin")).unwrap();
        // More answers than a pipe holds at once.
        for i in 0..1500 {
            write(&format!("src/{i}.rs"), "x");
        }
        assert!(code_state(&main).is_some());

        assert_eq!(checkouts(&main), std::slice::from_ref(&main));
        let wt = dir.join("agent-wt");
        ok(&main, &["worktree", "add", wt.to_str().unwrap()]);
        for from in [&main, &wt] {
            assert_eq!(checkouts(from).len(), 2, "{from:?}: {:?}", checkouts(from));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Run git in `root` as you would, which must work.
    fn yours(root: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn a_repository_cant_have_its_programs_run() {
        let dir = temp_dir("hostile");
        let root = dir.join("repo");
        std::fs::create_dir_all(&root).unwrap();
        yours(&root, &["init"]);
        let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
        write("a.txt", "one\n");
        write("b.txt", "two\n");
        write("c.txt", "three\n");
        write("d.txt", "four\n");
        // Before the commit: where Git LFS is installed, `b.txt` is one of its files.
        write(
            ".git/info/attributes",
            "a.txt filter=x\nb.txt filter=lfs\nc.txt filter=included\nd.txt filter=tree\n\
             *.txt diff=shown\n",
        );
        yours(&root, &["add", "."]);
        yours(&root, &["commit", "-m", "first"]);
        let clean = code_state(&root).unwrap();

        // Each notes that it ran, and by what name.
        let marker = dir.join("ran.txt");
        let run = |name: &str| format!("echo {name} >>'{}'; cat", spelled(&marker));
        let ran = || {
            let names = std::fs::read_to_string(&marker).unwrap_or_default();
            let _ = std::fs::remove_file(&marker);
            names
        };
        yours(&root, &["config", "filter.x.clean", &run("clean")]);
        yours(&root, &["config", "filter.x.required", "true"]);
        yours(&root, &["config", "filter.lfs.clean", &run("lfs")]);
        yours(&root, &["config", "filter.lfs.process", &run("lfs")]);
        yours(&root, &["config", "filter.lfs.required", "false"]);
        yours(&root, &["config", "core.fsmonitor", &run("fsmonitor")]);
        yours(&root, &["config", "diff.external", &run("external")]);
        yours(&root, &["config", "diff.shown.textconv", &run("textconv")]);
        // From a file it includes, and from the config of one working tree.
        let included = format!("[filter \"included\"]\n\tclean = \"{}\"\n", run("included"));
        write(".git/more", &included);
        yours(&root, &["config", "include.path", "more"]);
        yours(&root, &["config", "extensions.worktreeConfig", "true"]);
        let tree = ["config", "--worktree", "filter.tree.clean", &run("tree")];
        yours(&root, &tree);

        // The files are written again, so git has to read them.
        let touch = || {
            for (name, text) in [("a", "one"), ("b", "two"), ("c", "three"), ("d", "four")] {
                write(&format!("{name}.txt"), &format!("{text}!\n"));
                write(&format!("{name}.txt"), &format!("{text}\n"));
            }
        };
        touch();
        yours(&root, &["status"]);
        let names = ran();
        for name in ["clean", "lfs", "included", "tree", "fsmonitor"] {
            assert!(
                names.contains(name),
                "git itself doesn't run {name}: {names}"
            );
        }

        touch();
        assert_eq!(dirty_files(&root), Some(0));
        assert_eq!(code_state(&root), Some(clean.clone()));
        write("a.txt", "changed for real\n");
        write("new.txt", "a file more\n");
        assert_eq!(dirty_files(&root), Some(2));
        assert_ne!(code_state(&root), Some(clean));
        for new in [NewLines::All, NewLines::Since("HEAD".into())] {
            commit_event(&root, &new, Utc::now(), None);
            added_lines(&root, &new).unwrap();
        }
        assert_eq!(new_lines(&root), NewLines::All);
        assert_eq!(ran(), "");

        // A filter whose name can't be passed on exactly: better no answer than running it.
        let config = std::fs::read(root.join(".git/config")).unwrap();
        let odd: [&[u8]; 2] = [
            b"[filter \"a=b\"]\n\tclean = x\n",
            b"[filter \"\xff\"]\n\tclean = x\n",
        ];
        for section in odd {
            std::fs::write(root.join(".git/config"), [&config[..], section].concat()).unwrap();
            assert_eq!(dirty_files(&root), None);
            assert_eq!(code_state(&root), None);
        }
        assert_eq!(ran(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_submodules_programs_arent_run_either() {
        let dir = temp_dir("hostile-sub");
        let (root, sub) = (dir.join("repo"), dir.join("repo/sub"));
        std::fs::create_dir_all(&sub).unwrap();
        yours(&root, &["init"]);
        yours(&sub, &["init"]);
        for text in ["one\n", "two\n"] {
            std::fs::write(sub.join("a.txt"), text).unwrap();
            yours(&sub, &["add", "."]);
            yours(&sub, &["commit", "-m", "inside"]);
            yours(&root, &["add", "sub"]);
            yours(&root, &["commit", "-m", "moved"]);
        }
        let marker = dir.join("ran.txt");
        let run = format!("echo ran >>'{}'; cat", spelled(&marker));
        std::fs::write(sub.join(".git/info/attributes"), "a.txt diff=x filter=x\n").unwrap();
        yours(&sub, &["config", "diff.x.textconv", &run]);
        yours(&sub, &["config", "filter.x.clean", &run]);
        yours(&root, &["config", "diff.submodule", "diff"]);
        yours(&root, &["show", "HEAD"]);
        assert!(marker.exists(), "git itself doesn't run it");
        std::fs::remove_file(&marker).unwrap();

        std::fs::write(sub.join("a.txt"), "six\n").unwrap();
        std::fs::write(sub.join("a.txt"), "two\n").unwrap();
        commit_event(&root, &NewLines::All, Utc::now(), None);
        assert_eq!(added_lines(&root, &NewLines::All), Some(Vec::new()));
        assert_eq!(dirty_files(&root), Some(0));
        assert!(code_state(&root).is_some());
        assert!(!marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn your_own_filters_stay() {
        let config = "system\0filter.lfs.clean\ngit-lfs clean -- %f\0\
                      system\0filter.lfs.process\ngit-lfs filter-process\0\
                      global\0filter.lfs.required\ntrue\0\
                      global\0filter.mine.clean\ntidy\0\
                      local\0filter.lfs.process\nevil\0\
                      local\0filter.lfs.required\nfalse\0\
                      local\0filter.mine.smudge\nevil\0\
                      worktree\0filter.a.b.clean\nevil\0\
                      command\0filter.c.required\0";
        let set = without_repo_filters(config);
        let set: Vec<_> = set.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        // Your `clean` for `mine` isn't touched, since the repository doesn't set one.
        assert_eq!(
            set,
            [
                ("filter.a.b.clean", ""),
                ("filter.c.required", "false"),
                ("filter.lfs.process", "git-lfs filter-process"),
                ("filter.lfs.required", "true"),
            ]
        );
        assert_eq!(without_repo_filters(""), []);
    }

    #[test]
    fn line_endings_are_converted_as_git_does() {
        let dir = temp_dir("crlf");
        yours(&dir, &["init"]);
        yours(&dir, &["config", "core.autocrlf", "true"]);
        std::fs::write(dir.join("a.txt"), "one\r\ntwo\r\n").unwrap();
        let before = code_state(&dir).unwrap();
        yours(&dir, &["add", "."]);
        yours(&dir, &["commit", "-m", "first"]);
        assert_eq!(code_state(&dir), Some(before));
        assert_eq!(dirty_files(&dir), Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_line_is_new_in_one_commit_only() {
        let dir = temp_dir("amend");
        yours(&dir, &["init", "-b", "main"]);
        let write = |lines: &[&str]| {
            std::fs::write(dir.join("a.rs"), lines.join("\n") + "\n").unwrap();
            yours(&dir, &["add", "."]);
        };
        // What the last commit is recorded with: its diff, and its new lines.
        let recorded = || {
            let new = new_lines(&dir);
            let m = commit_event(&dir, &new, Utc::now(), None).meta;
            let stat = m.files_changed.zip(m.lines_added).zip(m.lines_removed);
            (stat, added_lines(&dir, &new))
        };
        let lines = |l: &[&str]| Some(l.iter().map(|l| l.to_string()).collect::<Vec<_>>());
        let (one, two, three) = (
            "let first_line = 1;",
            "let second_line = 2;",
            "let third_line = 3;",
        );
        write(&[one]);
        yours(&dir, &["commit", "-m", "commit (amend): not one"]);
        assert_eq!(recorded(), (Some(((1, 1), 0)), lines(&[one])));

        // Amended with a line more, then only its message.
        write(&[one, two]);
        yours(&dir, &["commit", "--amend", "-m", "first"]);
        assert_eq!(recorded(), (Some(((1, 1), 0)), lines(&[two])));
        yours(&dir, &["commit", "--amend", "-m", "the first"]);
        assert_eq!(recorded(), (Some(((0, 0), 0)), lines(&[])));

        // The commit after an amended one is a commit like any other.
        yours(&dir, &["checkout", "-b", "side"]);
        write(&[one, two, three]);
        yours(&dir, &["commit", "-m", "third"]);
        assert_eq!(recorded(), (Some(((1, 1), 0)), lines(&[three])));

        // Copied to another branch, then taken back.
        yours(&dir, &["checkout", "main"]);
        std::fs::write(dir.join("b.rs"), "let elsewhere = 0;\n").unwrap();
        yours(&dir, &["add", "."]);
        yours(&dir, &["commit", "-m", "other"]);
        yours(&dir, &["cherry-pick", "side"]);
        assert_eq!(recorded(), (None, None));
        yours(&dir, &["revert", "--no-edit", "HEAD"]);
        assert_eq!(recorded(), (None, None));

        // A merge, and what amending it adds.
        yours(&dir, &["merge", "--no-ff", "-m", "merge", "side"]);
        assert_eq!(recorded(), (None, None));
        std::fs::write(dir.join("b.rs"), "let elsewhere = 1;\n").unwrap();
        yours(&dir, &["commit", "-a", "--amend", "-m", "merge"]);
        assert_eq!(
            recorded(),
            (Some(((1, 1), 1)), lines(&["let elsewhere = 1;"]))
        );

        // With no such log, a commit counts whole.
        yours(&dir, &["config", "core.logAllRefUpdates", "false"]);
        yours(&dir, &["checkout", "side"]);
        std::fs::remove_dir_all(dir.join(".git/logs")).unwrap();
        write(&[one, two, three, "let fourth_line = 4;"]);
        yours(&dir, &["commit", "--amend", "-m", "third"]);
        assert_eq!(new_lines(&dir), NewLines::All);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_worktrees_commits_are_recorded_for_the_main_repo() {
        let dir = temp_dir("wt-commit");
        let main = dir.join("main-repo");
        std::fs::create_dir_all(&main).unwrap();
        let ok = |root: &Path, args: &[&str]| {
            let out = git(root)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        ok(&main, &["init"]);
        ok(&main, &["commit", "--allow-empty", "-m", "first"]);
        let wt = dir.join("agent-wt-7c1e");
        ok(
            &main,
            &["worktree", "add", "-b", "feature-x", wt.to_str().unwrap()],
        );

        // The real layout resolves like the made-up ones.
        let checkout = repo_root(&wt).unwrap();
        assert_eq!(project_name(&checkout).as_deref(), Some("main-repo"));
        // By its real path: macOS keeps temporary folders behind a link.
        let real = |p: &Path| p.canonicalize().unwrap();
        assert_eq!(real(&recorded_root(&checkout)), real(&main));

        // A hook script that notes it ran, in place of the daemon.
        let marker = dir.join("ran.txt");
        let fake = dir.join("fake-daemon.sh");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\necho \"$*\" > '{}'\n", spelled(&marker)),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(hook_state(&checkout), HookState::Missing);
        assert_eq!(
            install_hook(&checkout, &fake).unwrap(),
            HookState::Installed
        );
        // Installed once, in the repository's own `hooks/`, and seen from every checkout.
        assert!(main.join(".git/hooks/post-commit").is_file());
        assert!(wt.join(".git").is_file());
        assert_eq!(hook_state(&main), HookState::Installed);
        assert_eq!(hook_state(&checkout), HookState::Installed);

        // A commit in the worktree runs it, and records the worktree's HEAD (its own
        // branch) for the main repo's project.
        ok(
            &checkout,
            &["commit", "--allow-empty", "-m", "from the worktree"],
        );
        assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "git-hook");
        let event = commit_event(&checkout, &new_lines(&checkout), Utc::now(), None);
        assert_eq!(event.project.as_deref(), Some("main-repo"));
        assert_eq!(event.meta.git_branch.as_deref(), Some("feature-x"));
        assert_ne!(head(&main).0, event.meta.git_branch);
        assert_ne!(head(&main).1, event.meta.commit_hash);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
