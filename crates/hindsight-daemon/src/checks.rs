//! Tests, builds and lints in the shell commands an agent runs: which tool from a short list
//! ([`CheckTool`]) and whether it passed. Context for you and reviewers, never credited.
//!
//! What each agent says about how a command ended (see [`Exit`]):
//!
//! | Agent       | Result                                                                      |
//! | ----------- | --------------------------------------------------------------------------- |
//! | Claude Code | passed or failed: a command that fails fires `PostToolUseFailure`           |
//! | OpenCode    | passed or failed, from the exit code its plugin passes on                   |
//! | Antigravity | passed or failed, from the line it opens a command's result with            |
//! | Cursor      | failed only: its "exit code 0" is also what a command sent to the background or rejected gets |
//! | Codex       | never: its hook runs either way and has only the output                     |
//! | Zed         | never: a call is saved before its result, and the exit code is in the output |
//!
//! **Read and drop.** The command is read here to find the tool, and only a name from the
//! list, a keyed hash of what it ran on and the result come out. It is never stored, logged
//! or put in an error. Recognising too little is fine (a check goes unrecorded); taking text
//! that only mentions a tool for a run of it is not, so [`split`] gives up at anything it
//! can't follow.

use std::path::{Path, PathBuf};

use hindsight_core::event::MAX_CHECKS;
use hindsight_core::privacy::Hasher;
use hindsight_core::{Check, CheckResult, CheckTool};

/// How a whole shell command ended, as far as the agent says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Ok,
    Failed,
    Unknown,
}

/// The tools that run a shell command, by the agents' names for them: Claude Code's `Bash`
/// (also Codex's) and `PowerShell`, Cursor's `Shell`, OpenCode's `shell` (`bash` before 2.0),
/// Antigravity's `run_command` and Zed's `terminal`.
pub fn is_shell(tool: &str) -> bool {
    matches!(
        tool.to_ascii_lowercase().as_str(),
        "bash" | "powershell" | "shell" | "run_command" | "terminal"
    )
}

/// Which shell reads a command, where that changes what it says: a backslash escapes a quote in
/// bash, and is a plain character in PowerShell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Pwsh,
    /// Either, on Windows: the agent doesn't say.
    Unknown,
}

impl Shell {
    /// The shell behind an agent's tool (see [`is_shell`]).
    pub fn of(tool: &str) -> Shell {
        match tool.to_ascii_lowercase().as_str() {
            "powershell" => Shell::Pwsh,
            "bash" => Shell::Bash,
            _ if cfg!(windows) => Shell::Unknown,
            _ => Shell::Bash,
        }
    }
}

/// The checks `command` ran in `shell`. `cwd` is where the agent works and `dir` the folder it gave the
/// command, if any.
pub fn find(
    command: &str,
    shell: Shell,
    cwd: Option<&Path>,
    dir: Option<&str>,
    exit: Exit,
    hasher: &Hasher,
) -> Vec<Check> {
    let script = split(command, shell);
    let mut place = Place::new(cwd);
    if let Some(dir) = dir.filter(|d| !d.is_empty()) {
        place.enter(dir);
    }
    let mut found = Vec::new();
    // Commands that could have failed instead of the check.
    let mut others = 0;
    for words in &script.commands {
        if let Some(dir) = cd_target(words) {
            // Going to a folder that's there doesn't fail.
            if !place.enter(dir) {
                others += 1;
            }
        } else if let Some(run) = recognise(words) {
            let target = place.target(&run, hasher);
            let apart = target.is_some() && place.is_apart(&run);
            found.push((run, target, apart));
        } else {
            others += 1;
        }
    }
    let alone = found.len() == 1 && others == 0;
    found
        .into_iter()
        .take(MAX_CHECKS)
        .map(|(run, target, apart)| Check {
            tool: run.tool,
            target,
            apart,
            result: match exit {
                _ if !script.status_is_shared => CheckResult::Unknown,
                // `a && b` works only if both did.
                Exit::Ok if !run.unsure => CheckResult::Passed,
                // `a && b` fails if either did.
                Exit::Failed if alone && !run.unsure && !run.timed => CheckResult::Failed,
                _ => CheckResult::Unknown,
            },
        })
        .collect()
}

// ---- the shell command --------------------------------------------------------------------

/// A command line taken apart, as far as [`split`] could follow it.
#[derive(Debug, Default, PartialEq)]
struct Script {
    /// Each command's words, unquoted, without redirections.
    commands: Vec<Vec<String>>,
    /// The commands are joined by nothing but `&&`, so success is everyone's. Not so with a
    /// pipe, `||`, `;`, a new line, a background run, or anything `split` gave up on.
    status_is_shared: bool,
}

/// What [`split`] has read so far.
struct Reader {
    script: Script,
    words: Vec<String>,
    /// The word being read. `Some("")` is an empty quoted one.
    word: Option<String>,
    /// The next word is a redirection's file, not an argument.
    redirected: bool,
    /// `;` or a new line came before the command being read.
    chained: bool,
}

impl Reader {
    fn word(&mut self) -> &mut String {
        self.word.get_or_insert_default()
    }

    fn end_word(&mut self) {
        if let Some(w) = self.word.take() {
            if !std::mem::take(&mut self.redirected) {
                self.words.push(w);
            }
        }
    }

    fn end_command(&mut self) {
        self.end_word();
        self.redirected = false;
        if !self.words.is_empty() {
            self.script.commands.push(std::mem::take(&mut self.words));
            self.script.status_is_shared &= !std::mem::take(&mut self.chained);
        }
    }

    /// Leave out the command being read and everything after it.
    fn give_up(mut self) -> Script {
        self.script.status_is_shared = false;
        self.script
    }
}

/// Take a command line apart the way bash and PowerShell both would. It stops where they
/// need real parsing (heredocs, here-strings, subshells, blocks, substitutions other than a
/// plain `$(nproc)`), dropping the command it's in: what follows may be text, such as a
/// commit message that says "cargo test".
fn split(line: &str, shell: Shell) -> Script {
    let c: Vec<char> = line.chars().collect();
    let at = |i: usize| c.get(i).copied().unwrap_or('\0');
    let carries_on = |ch: char| ch == '`' || shell != Shell::Pwsh;
    let mut r = Reader {
        script: Script {
            commands: Vec::new(),
            status_is_shared: true,
        },
        words: Vec::new(),
        word: None,
        redirected: false,
        chained: false,
    };
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        i += 1;
        match ch {
            '\'' | '"' => {
                // PowerShell's here-string: `@'`, lines of text, `'@`.
                if r.word.as_deref() == Some("@") && matches!(at(i), '\n' | '\r') {
                    return r.give_up();
                }
                // Bash's `$'it\'s'`, where a backslash means something else.
                if r.word.as_deref().is_some_and(|w| w.ends_with('$')) {
                    return r.give_up();
                }
                r.word();
                loop {
                    let Some(&q) = c.get(i) else {
                        return r.give_up();
                    };
                    i += 1;
                    if q == ch {
                        break;
                    }
                    if ch == '"' {
                        match q {
                            '\\' if shell == Shell::Pwsh => {}
                            // The end of the text, or a quote in it?
                            '\\' if shell == Shell::Unknown && at(i) == '"' => {
                                return r.give_up();
                            }
                            '\\' if matches!(at(i), '"' | '\\' | '$' | '`') => {
                                r.word().push(at(i));
                                i += 1;
                                continue;
                            }
                            '`' => return r.give_up(),
                            '$' if at(i) == '(' => match plain_substitution(&c, i) {
                                Some(end) => {
                                    r.word().extend(&c[i - 1..end]);
                                    i = end;
                                    continue;
                                }
                                None => return r.give_up(),
                            },
                            _ => {}
                        }
                    }
                    r.word().push(q);
                }
            }
            // A line carried on, bash's way and PowerShell's.
            '\\' | '`' if carries_on(ch) && at(i) == '\n' => i += 1,
            '\\' | '`' if carries_on(ch) && at(i) == '\r' && at(i + 1) == '\n' => i += 2,
            '`' => return r.give_up(),
            '\\' if shell == Shell::Pwsh => r.word().push('\\'),
            '\\' => {
                // Bash escapes these. Before anything else it's part of a Windows path.
                let escaped = matches!(at(i), ' ' | '"' | '\'' | '\\' | '$' | '&' | '|' | ';')
                    || matches!(at(i), '(' | ')' | '<' | '>' | '#' | '*');
                let w = r.word();
                if escaped {
                    w.push(at(i));
                    i += 1;
                } else {
                    w.push('\\');
                }
            }
            '$' if at(i) == '(' => match plain_substitution(&c, i) {
                Some(end) => {
                    r.word().extend(&c[i - 1..end]);
                    i = end;
                }
                None => return r.give_up(),
            },
            '(' | ')' => return r.give_up(),
            '{' | '}' if r.word.is_none() => return r.give_up(),
            '#' if r.word.is_none() => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            '\n' | ';' => {
                // A new line after `&&` carries on.
                if !r.words.is_empty() || r.word.is_some() {
                    r.end_command();
                    r.chained = true;
                } else if ch == ';' {
                    r.chained = true;
                }
            }
            '&' if at(i) == '>' => r.end_word(),
            '&' if at(i) == '&' => {
                i += 1;
                r.end_command();
            }
            // PowerShell's call operator: `& "C:\tools\cargo.exe" test`.
            '&' if r.words.is_empty() && r.word.is_none() => {}
            '&' => {
                r.end_command();
                r.script.status_is_shared = false;
            }
            '|' => {
                if matches!(at(i), '|' | '&') {
                    i += 1;
                }
                r.end_command();
                r.script.status_is_shared = false;
            }
            '<' if at(i) == '<' && at(i + 1) != '<' => return r.give_up(),
            '<' | '>' => {
                // `2>` and PowerShell's `*>` say which stream.
                if r.word
                    .as_deref()
                    .is_some_and(|w| w == "*" || w.bytes().all(|b| b.is_ascii_digit()))
                {
                    r.word = None;
                }
                r.end_word();
                while matches!(at(i), '<' | '>' | '&' | '|') {
                    i += 1;
                }
                r.redirected = true;
            }
            ch if ch.is_whitespace() => r.end_word(),
            ch => r.word().push(ch),
        }
    }
    r.end_command();
    r.script
}

/// Where a `$(...)` whose `(` is at `open` ends, if it's as plain as `$(nproc)`: nothing
/// quoted, nested or over several lines.
fn plain_substitution(c: &[char], open: usize) -> Option<usize> {
    let len = c[open + 1..]
        .iter()
        .position(|ch| !(ch.is_ascii_alphanumeric() || " _-./|".contains(*ch)))?;
    let end = open + 1 + len;
    (c[end] == ')').then_some(end + 1)
}

/// The folder a `cd` goes to.
fn cd_target(words: &[String]) -> Option<&str> {
    let (first, rest) = words.split_first()?;
    let cd = matches!(
        first.to_ascii_lowercase().as_str(),
        "cd" | "pushd" | "set-location" | "push-location" | "sl" | "chdir"
    );
    let mut dirs = rest.iter().map(String::as_str).filter(|w| {
        !matches!(
            w.to_ascii_lowercase().as_str(),
            "/d" | "-path" | "-literalpath"
        )
    });
    match (cd, dirs.next(), dirs.next()) {
        (true, Some(dir), None) => Some(dir),
        _ => None,
    }
}

// ---- where it ran -------------------------------------------------------------------------

/// The folder a command runs in, followed through its `cd`s.
struct Place {
    /// The project's folder, which targets are told apart within.
    root: Option<PathBuf>,
    dir: PathBuf,
}

impl Place {
    fn new(cwd: Option<&Path>) -> Place {
        Place {
            root: cwd.map(crate::git::project_root),
            dir: cwd.map(crate::git::tidy).unwrap_or_default(),
        }
    }

    /// Go to `to`. Whether that's sure to have worked: the folder is there.
    fn enter(&mut self, to: &str) -> bool {
        let to = native(to);
        let there = crate::git::tidy(&self.dir.join(&to));
        // Claude Code's shell stays where a command left it, so the folder it reports
        // afterwards can already be the one the command went to.
        if !there.is_dir() && to.is_relative() && self.dir.is_dir() {
            let up = to.starts_with("..");
            if !up && self.dir.ends_with(crate::git::tidy(&to)) {
                return true;
            }
        }
        self.dir = there;
        self.dir.is_dir()
    }

    /// Keyed hash of what `run` ran on: the folder inside the project and the arguments that
    /// pick something. `None` for a tool's whole suite, run from the project's own folder.
    fn target(&self, run: &Run, hasher: &Hasher) -> Option<String> {
        let folder = match &self.root {
            Some(root) => {
                inside(root, &self.dir).unwrap_or_else(|| self.dir.to_string_lossy().into_owned())
            }
            None => self.dir.to_string_lossy().into_owned(),
        };
        let whole = run.whole && run.picks.is_empty() && folder.is_empty() && self.root.is_some();
        if whole && !(run.package_only && self.root_is_a_package_of_many()) {
            return None;
        }
        let picks = run.picks.join("\0");
        Some(hasher.hash(&format!("check\0{:?}\0{folder}\0{picks}", run.tool)))
    }

    /// Whether `run` does something the tool's whole suite, run from the project's own folder,
    /// leaves out: a stricter lint, ignored tests, another folder's own script.
    fn is_apart(&self, run: &Run) -> bool {
        let elsewhere = self
            .root
            .as_ref()
            .is_none_or(|r| inside(r, &self.dir).is_none_or(|folder| !folder.is_empty()));
        run.apart || (run.own_folder_only && elsewhere)
    }

    /// The root `Cargo.toml` is both a package and a workspace: there a plain `cargo test`
    /// leaves the other members out.
    fn root_is_a_package_of_many(&self) -> bool {
        let has = |text: &str, table: &str| text.lines().any(|l| l.trim() == table);
        self.root
            .as_ref()
            .and_then(|r| std::fs::read_to_string(r.join("Cargo.toml")).ok())
            .is_some_and(|t| has(&t, "[package]") && has(&t, "[workspace]"))
    }
}

/// `dir` from `root`, with `/` between folders; empty for `root` itself.
fn inside(root: &Path, dir: &Path) -> Option<String> {
    let names = |p: &Path| -> Vec<String> {
        crate::git::tidy(p)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .map(|n| if cfg!(windows) { n.to_lowercase() } else { n })
            .collect()
    };
    let (root, dir) = (names(root), names(dir));
    dir.strip_prefix(root.as_slice()).map(|d| d.join("/"))
}

/// A path as this platform writes it, with `~` as your home folder: Git Bash on Windows spells `C:\x` as `/c/x`.
fn native(path: &str) -> PathBuf {
    let b = path.as_bytes();
    if let Some(rest) = path.strip_prefix('~') {
        let home = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf());
        match (home, rest.strip_prefix(['/', '\\'])) {
            (Some(home), _) if rest.is_empty() => return home,
            (Some(home), Some(rest)) => return home.join(rest),
            _ => {}
        }
    }
    let git_bash = cfg!(windows)
        && b.len() >= 2
        && b[0] == b'/'
        && b[1].is_ascii_alphabetic()
        && (b.len() == 2 || b[2] == b'/');
    if git_bash {
        PathBuf::from(format!("{}:/{}", &path[1..2], path.get(3..).unwrap_or("")))
    } else {
        PathBuf::from(path)
    }
}

// ---- the tool -----------------------------------------------------------------------------

/// A check found in a command.
#[derive(Debug, PartialEq)]
struct Run {
    tool: CheckTool,
    /// The arguments that pick what it runs on, or change what it checks.
    picks: Vec<String>,
    /// With no `picks` it runs everything it could. Never so for `make`, Gradle and Maven,
    /// whose default says nothing about their other goals.
    whole: bool,
    /// Its `picks` ask for more than, or something other than, a part of everything.
    apart: bool,
    /// It covers its own folder only: the project's root script needn't run `web`'s.
    own_folder_only: bool,
    /// Cargo without `--workspace`: see [`Place::root_is_a_package_of_many`].
    package_only: bool,
    /// Its status doesn't say whether it passed: `! cargo test`, `ruff check --exit-zero`.
    unsure: bool,
    /// Run under `timeout`, whose failure may be the time running out.
    timed: bool,
}

/// Arguments that don't change what a tool runs on.
struct Args {
    /// Only change what it prints, or how fast it goes.
    noise: &'static [&'static str],
    /// The same, with a value in the next word (or after `=`).
    noise_with_value: &'static [&'static str],
    /// With one of these it checks nothing (`--version`, `--no-run`).
    not_a_check: &'static [&'static str],
    /// Pick a part of what it would run on anyway, as a name or a path does (`-p core`). Any
    /// other argument may ask for more, such as a stricter lint.
    part: &'static [&'static str],
}

const CARGO: Args = Args {
    noise: &[
        "-q",
        "--quiet",
        "-v",
        "-vv",
        "--verbose",
        "--no-fail-fast",
        "--nocapture",
        "--show-output",
        "--locked",
        "--offline",
        "--frozen",
        "--workspace",
        "--all",
    ],
    noise_with_value: &[
        "-j",
        "--jobs",
        "--color",
        "--message-format",
        "--test-threads",
    ],
    not_a_check: &[
        "-h",
        "--help",
        "-V",
        "--version",
        "--no-run",
        "--list",
        "--build-plan",
    ],
    part: &[
        "-p",
        "--package",
        "--exclude",
        "--lib",
        "--bin",
        "--bins",
        "--test",
        "--tests",
        "--doc",
        "--exact",
        "--skip",
    ],
};
const PYTEST: Args = Args {
    noise: &[
        "-q",
        "-qq",
        "--quiet",
        "-v",
        "-vv",
        "-vvv",
        "--verbose",
        "-s",
        "-x",
        "--exitfirst",
        "-ra",
        "-rA",
        "-rf",
        "--no-header",
        "--no-summary",
        ".",
    ],
    noise_with_value: &[
        "--tb",
        "--color",
        "-n",
        "--maxfail",
        "--durations",
        "--cov-report",
    ],
    not_a_check: &[
        "-h",
        "--help",
        "-V",
        "--version",
        "--collect-only",
        "--co",
        "--fixtures",
        "--markers",
    ],
    part: &[
        "-k",
        "-m",
        "--lf",
        "--last-failed",
        "--ff",
        "--failed-first",
        "--ignore",
        "--deselect",
    ],
};
const GO: Args = Args {
    noise: &["-v", "-x", "-cover"],
    noise_with_value: &["-count", "-timeout", "-o", "-p", "-parallel"],
    not_a_check: &["-h", "-help", "--help", "-list", "-n", "-c"],
    part: &["-run", "-skip", "-short"],
};
const JS_TESTS: Args = Args {
    noise: &[
        "--coverage",
        "--silent",
        "--verbose",
        "--ci",
        "--runInBand",
        "-i",
        "--no-cache",
        "--colors",
        "--no-color",
        "--no-watch",
        "--watch=false",
        "--watchAll=false",
        "--run",
    ],
    noise_with_value: &["--reporter", "--reporters", "--maxWorkers"],
    not_a_check: &[
        "-h",
        "--help",
        "-v",
        "--version",
        "--init",
        "--listTests",
        "--showConfig",
        "--clearCache",
    ],
    part: &[
        "-t",
        "--testNamePattern",
        "-o",
        "--onlyChanged",
        "--changed",
        "--changedSince",
        "--testPathPattern",
        "--testPathPatterns",
        "--project",
    ],
};
const TSC: Args = Args {
    noise: &["--noEmit", "--pretty", "true", "false"],
    noise_with_value: &[],
    not_a_check: &[
        "-h",
        "--help",
        "-v",
        "--version",
        "--init",
        "--showConfig",
        "--listFilesOnly",
    ],
    part: &[],
};
const ESLINT: Args = Args {
    noise: &["--fix", "--quiet", "--cache", "--color", "--no-color", "."],
    noise_with_value: &["-f", "--format"],
    not_a_check: &[
        "-h",
        "--help",
        "-v",
        "--version",
        "--init",
        "--print-config",
        "--inspect-config",
    ],
    part: &[],
};
const RUFF: Args = Args {
    noise: &[
        "--fix",
        "-q",
        "--quiet",
        "-v",
        "--verbose",
        "-n",
        "--no-cache",
        ".",
    ],
    noise_with_value: &["--output-format"],
    not_a_check: &[
        "-h",
        "--help",
        "-V",
        "--version",
        "--show-files",
        "--show-settings",
    ],
    part: &[],
};
const SCRIPT: Args = Args {
    noise: &["-s", "--silent"],
    noise_with_value: &["--loglevel", "--reporter"],
    not_a_check: &["-h", "--help", "-v", "--version"],
    part: &[
        "-t",
        "--testNamePattern",
        "--testPathPattern",
        "--testPathPatterns",
    ],
};
const MAKE: Args = Args {
    noise: &[
        "-j",
        "-s",
        "--silent",
        "--quiet",
        "-k",
        "--keep-going",
        "-B",
    ],
    noise_with_value: &["--jobs"],
    not_a_check: &[
        "-h",
        "--help",
        "-v",
        "--version",
        "-n",
        "--dry-run",
        "--just-print",
        "-p",
        "-q",
    ],
    part: &[],
};
const GRADLE: Args = Args {
    noise: &[
        "-q",
        "--quiet",
        "-i",
        "--info",
        "-s",
        "--stacktrace",
        "--no-daemon",
        "--daemon",
        "--parallel",
        "--continue",
        "--build-cache",
        "--no-build-cache",
    ],
    noise_with_value: &["--console", "--warning-mode", "--max-workers"],
    not_a_check: &[
        "-h",
        "--help",
        "-?",
        "-v",
        "--version",
        "-m",
        "--dry-run",
        "--status",
        "--stop",
    ],
    part: &[],
};
const MAVEN: Args = Args {
    noise: &[
        "-q",
        "--quiet",
        "-B",
        "--batch-mode",
        "-e",
        "-X",
        "-U",
        "-ntp",
        "--no-transfer-progress",
    ],
    noise_with_value: &["-T", "--threads"],
    not_a_check: &["-h", "--help", "-v", "--version"],
    part: &[],
};

/// Arguments that make a tool succeed whatever it finds.
const FORGIVING: [&str; 5] = [
    "--exit-zero",
    "--if-present",
    "--ignore-errors",
    "-fn",
    "--fail-never",
];

/// Words in the name of a `make` goal that tests, builds or lints.
const CHECK_GOALS: [&str; 16] = [
    "all",
    "build",
    "builds",
    "check",
    "checks",
    "ci",
    "clippy",
    "compile",
    "lint",
    "test",
    "tests",
    "typecheck",
    "unittest",
    "unittests",
    "verify",
    "vet",
];
/// Words that make it something else, whatever the rest says: `clean-build`, `watch-tests`.
const OTHER_GOALS: [&str; 6] = ["clean", "deploy", "install", "publish", "push", "watch"];
/// Maven's `install` is a build: it tests and packages on the way.
const MAVEN_GOALS: [&str; 7] = [
    "compile",
    "test-compile",
    "test",
    "package",
    "integration-test",
    "verify",
    "install",
];

/// The arguments of `args` that pick something, or `None` if it checks nothing.
fn picks(args: &[String], kind: &Args) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut words = args.iter();
    while let Some(w) = words.next() {
        let w = w.as_str();
        if kind.not_a_check.contains(&w) {
            return None;
        }
        // `-j4` is `-j 4`.
        let jobs = kind.noise_with_value.contains(&"-j")
            && w.strip_prefix("-j")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if w == "--" || jobs || kind.noise.contains(&w) {
            continue;
        }
        if kind.noise_with_value.contains(&w) {
            words.next();
            continue;
        }
        let flag = w.split_once('=').map_or(w, |(f, _)| f);
        if kind.noise_with_value.contains(&flag) {
            continue;
        }
        // The same file or folder, however it's spelled.
        let w = w.replace('\\', "/");
        let short = w.strip_prefix("./").unwrap_or(&w).trim_end_matches('/');
        out.push(if short.is_empty() || short == "..." {
            w
        } else {
            short.to_string()
        });
    }
    Some(out)
}

/// A program's name without its folder or Windows extension: `./gradlew.bat` is `gradlew`.
fn program(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_ascii_lowercase();
    [".exe", ".cmd", ".bat", ".ps1"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .unwrap_or(&name)
        .to_string()
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

/// The check one command runs, if it runs one from the list.
fn recognise(words: &[String]) -> Option<Run> {
    let (mut unsure, mut timed) = (false, false);
    let mut w = words;
    // Tools run through a package manager or Python: which of them it may be.
    let mut through: &[&str] = &[];
    loop {
        let (first, rest) = w.split_first()?;
        if is_assignment(first) {
            w = rest;
            continue;
        }
        let name = program(first);
        let second = rest.first().map_or("", String::as_str);
        match name.as_str() {
            _ if !through.is_empty() => break,
            "!" => unsure = true,
            "env" | "time" | "command" | "exec" => {}
            "sudo" if !second.starts_with('-') => {}
            "timeout" => {
                timed = true;
                let flags = rest.iter().take_while(|a| a.starts_with('-')).count();
                w = rest.get(flags + 1..)?;
                continue;
            }
            "npx" | "bunx" | "pnpx" => {
                let flags = rest.iter().take_while(|a| a.starts_with('-')).count();
                through = &["jest", "vitest", "tsc", "eslint"];
                w = &rest[flags..];
                continue;
            }
            "npm" | "pnpm" | "yarn" | "bun" if matches!(second, "exec" | "dlx" | "x") => {
                let flags = rest[1..].iter().take_while(|a| a.starts_with('-')).count();
                through = &["jest", "vitest", "tsc", "eslint"];
                w = &rest[1 + flags..];
                continue;
            }
            "pnpm" | "yarn" if matches!(second, "jest" | "vitest" | "tsc" | "eslint") => {}
            "uv" | "poetry" | "pipenv" if second == "run" => {
                through = &["pytest", "ruff", "python", "python3"];
                w = &rest[1..];
                continue;
            }
            _ => break,
        }
        w = rest;
    }
    let (mut first, mut rest) = w.split_first()?;
    let mut name = program(first);
    if !through.is_empty() && !through.contains(&name.as_str()) {
        return None;
    }
    if matches!(name.as_str(), "python" | "python3" | "py") {
        if rest.first().map(String::as_str) != Some("-m") {
            return None;
        }
        (first, rest) = rest[1..].split_first()?;
        name = program(first);
        if !matches!(name.as_str(), "pytest" | "ruff") {
            return None;
        }
    }
    let Found {
        tool,
        picks,
        whole,
        apart,
    } = tool(&name, rest)?;
    unsure |= rest.iter().any(|a| FORGIVING.contains(&a.as_str()))
        || (tool == CheckTool::Maven && rest.iter().any(|a| ignores_failures(a)))
        || (tool == CheckTool::Make && rest.iter().any(|a| a == "-i"));
    let cargo = matches!(
        tool,
        CheckTool::CargoTest | CheckTool::CargoBuild | CheckTool::CargoClippy
    );
    Some(Run {
        tool,
        picks,
        whole,
        apart,
        own_folder_only: matches!(
            tool,
            CheckTool::NpmTest
                | CheckTool::NpmBuild
                | CheckTool::PnpmTest
                | CheckTool::PnpmBuild
                | CheckTool::YarnTest
                | CheckTool::YarnBuild
                | CheckTool::BunTest
                | CheckTool::BunBuild
                | CheckTool::Tsc
        ),
        package_only: cargo && !rest.iter().any(|a| a == "--workspace" || a == "--all"),
        unsure,
        timed,
    })
}

/// What [`tool`] makes of a command: the fields of [`Run`] with the same names.
struct Found {
    tool: CheckTool,
    picks: Vec<String>,
    whole: bool,
    apart: bool,
}

/// The check `name args...` is.
fn tool(name: &str, args: &[String]) -> Option<Found> {
    use CheckTool::*;
    let whole = |tool, args: &[String], kind: &Args| {
        let picks = picks(args, kind)?;
        Some(Found {
            tool,
            apart: asks_for_more(&picks, kind),
            picks,
            whole: true,
        })
    };
    match name {
        "cargo" => {
            let toolchain = args.first().is_some_and(|a| a.starts_with('+'));
            let (sub, rest) = args[usize::from(toolchain)..].split_first()?;
            let tool = match sub.as_str() {
                "test" | "t" => CargoTest,
                "build" | "b" => CargoBuild,
                "clippy" => CargoClippy,
                _ => return None,
            };
            let mut found = whole(tool, rest, &CARGO)?;
            // Only `cargo test` runs these anyway.
            found.apart |= tool != CargoTest
                && found
                    .picks
                    .iter()
                    .any(|p| matches!(p.as_str(), "--test" | "--tests"));
            Some(found)
        }
        "pytest" | "py.test" => whole(Pytest, args, &PYTEST),
        "go" => {
            let (sub, rest) = args.split_first()?;
            let tool = match sub.as_str() {
                "test" => GoTest,
                "build" => GoBuild,
                _ => return None,
            };
            let picks = picks(rest, &GO)?;
            // Without `./...` it's only the package in this folder.
            let all = matches!(picks.as_slice(), [all] if all == "./...");
            Some(Found {
                tool,
                apart: asks_for_more(&picks, &GO),
                picks: if all { Vec::new() } else { picks },
                whole: all,
            })
        }
        "jest" => whole(Jest, args, &JS_TESTS),
        "vitest" => match args.first().map(String::as_str) {
            Some("run") => whole(Vitest, &args[1..], &JS_TESTS),
            Some("list" | "init" | "bench" | "dev" | "watch") => None,
            _ => whole(Vitest, args, &JS_TESTS),
        },
        "tsc" => whole(Tsc, args, &TSC),
        "eslint" => whole(Eslint, args, &ESLINT),
        "ruff" => {
            let (sub, rest) = args.split_first()?;
            let dry = rest.iter().any(|a| a == "--check" || a == "--diff");
            match sub.as_str() {
                "check" => whole(Ruff, rest, &RUFF),
                // Without `--check` it rewrites files and checks nothing.
                "format" if dry => Some(Found {
                    tool: Ruff,
                    picks: picks(args, &RUFF)?,
                    whole: false,
                    apart: true,
                }),
                _ => None,
            }
        }
        "npm" | "pnpm" | "yarn" | "bun" => script(name, args),
        "make" | "gmake" | "mingw32-make" => goals(Make, args, &MAKE, is_make_check),
        "gradle" | "gradlew" => goals(Gradle, args, &GRADLE, |g| {
            // `:app:testDebug` is a task of the `app` project, and `testDebug` one kind of `test`.
            let task = g.rsplit(':').next().unwrap_or(g);
            task != "buildEnvironment"
                && ["test", "build", "check", "assemble", "compile", "lint"]
                    .iter()
                    .filter_map(|t| task.strip_prefix(t))
                    .any(|kind| !kind.starts_with(|c: char| c.is_ascii_lowercase()))
        }),
        "mvn" | "mvnw" => goals(Maven, args, &MAVEN, |g| MAVEN_GOALS.contains(&g)),
        _ => None,
    }
}

/// A package manager's `test` or `build`: `npm test`, `pnpm --filter web run build`.
fn script(manager: &str, args: &[String]) -> Option<Found> {
    use CheckTool::*;
    let mut at = 0;
    // Another package's script, which the project's own needn't run.
    let mut elsewhere = false;
    while let Some(a) = args.get(at) {
        // Which package it's for.
        let takes_value = matches!(
            a.as_str(),
            "--prefix" | "-C" | "--dir" | "--cwd" | "--filter" | "-F" | "-w" | "--workspace"
        ) || (manager == "yarn" && a == "workspace");
        if takes_value {
            elsewhere = true;
            at += 2;
        } else if a.starts_with('-') {
            at += 1;
        } else {
            break;
        }
    }
    let (options, rest) = args.split_at(at.min(args.len()));
    let (mut name, mut rest) = rest.split_first()?;
    if matches!(name.as_str(), "run" | "run-script") {
        (name, rest) = rest.split_first()?;
    }
    let tool = match (manager, name.as_str()) {
        ("npm", "test" | "t" | "tst") => NpmTest,
        // `npm build` was never the script: that's `npm run build`.
        ("npm", "build") if args[at] != "build" => NpmBuild,
        ("pnpm", "test" | "t") => PnpmTest,
        ("pnpm", "build") => PnpmBuild,
        ("yarn", "test") => YarnTest,
        ("yarn", "build") => YarnBuild,
        ("bun", "test") => BunTest,
        ("bun", "build") => BunBuild,
        _ => return None,
    };
    let all: Vec<String> = options.iter().chain(rest).cloned().collect();
    let picks = picks(&all, &SCRIPT)?;
    Some(Found {
        tool,
        apart: elsewhere || asks_for_more(&picks, &SCRIPT),
        picks,
        whole: true,
    })
}

/// `make`, Gradle and Maven: a check if one of its goals `is_check` (`make` alone builds).
fn goals(
    tool: CheckTool,
    args: &[String],
    kind: &Args,
    is_check: impl Fn(&str) -> bool,
) -> Option<Found> {
    let mut picks = picks(args, kind)?;
    // `clean test` checks what `test` does.
    picks.retain(|p| !p.eq_ignore_ascii_case("clean") && !is_parallel(p));
    let cleaned = args.iter().any(|a| a.eq_ignore_ascii_case("clean"));
    // The words that are goals, not an option's value (`-C dir`, `-x test`).
    let named: Vec<&String> = picks
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            let before = i.checked_sub(1).map_or("", |b| picks[b].as_str());
            let value = matches!(before, "-C" | "-f" | "-p" | "-pl" | "-x" | "--tests");
            !value && !p.starts_with('-') && !is_assignment(p)
        })
        .map(|(_, p)| p)
        .collect();
    let checks = if named.is_empty() {
        tool == CheckTool::Make && !cleaned
    } else {
        named.iter().any(|g| is_check(g))
    };
    checks.then_some(Found {
        tool,
        picks,
        whole: false,
        apart: false,
    })
}

/// Whether a `make` goal tests, builds or lints, by the words in its name: `unit-tests` and
/// `build/linux` do, `migrate` and `docker-push` don't.
fn is_make_check(goal: &str) -> bool {
    let goal = goal.to_ascii_lowercase();
    let mut words = goal.split(|c: char| !c.is_ascii_alphanumeric());
    let is = |list: &[&str]| words.clone().any(|w| list.contains(&w));
    let other = is(&OTHER_GOALS);
    !other && words.any(|w| CHECK_GOALS.contains(&w))
}

/// `-Dmaven.test.failure.ignore`: failed tests don't fail the build.
fn ignores_failures(arg: &str) -> bool {
    arg.strip_prefix("-Dmaven.test.failure.ignore")
        .is_some_and(|value| value.is_empty() || value == "=true")
}

/// Whether any of `picks` may ask a tool for more than a part of what it runs on anyway.
fn asks_for_more(picks: &[String], kind: &Args) -> bool {
    picks.iter().any(|p| {
        let flag = p.split_once('=').map_or(p.as_str(), |(f, _)| f);
        flag.starts_with('-') && !kind.part.contains(&flag)
    })
}

/// `-j8`, `-j$(nproc)`, or what follows a `-j` on its own.
fn is_parallel(arg: &str) -> bool {
    arg.starts_with("-j") || arg.starts_with("$(") || arg.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use CheckResult::*;

    fn hasher() -> Hasher {
        Hasher::new([7; 32])
    }

    fn run(command: &str, exit: Exit) -> Vec<Check> {
        find(command, Shell::Bash, None, None, exit, &hasher())
    }

    fn tools(command: &str) -> Vec<CheckTool> {
        run(command, Exit::Ok).into_iter().map(|c| c.tool).collect()
    }

    /// The one check in `command`, by result.
    fn result(command: &str, exit: Exit) -> CheckResult {
        let found = run(command, exit);
        assert_eq!(found.len(), 1, "{command}");
        found[0].result
    }

    #[test]
    fn every_tool_on_the_list_is_recognised() {
        use CheckTool::*;
        for (command, tool) in [
            ("cargo test", CargoTest),
            ("cargo +nightly test -p core -- --nocapture", CargoTest),
            ("RUST_LOG=debug cargo t some_test", CargoTest),
            (
                r"& 'C:\Program Files\cargo.exe' build --release",
                CargoBuild,
            ),
            ("cargo clippy --workspace -- -D warnings", CargoClippy),
            ("pytest -x tests/test_a.py", Pytest),
            ("python -m pytest", Pytest),
            ("uv run pytest", Pytest),
            ("go test ./...", GoTest),
            ("go build", GoBuild),
            ("npx jest", Jest),
            ("node_modules/.bin/vitest run", Vitest),
            ("pnpm exec vitest run src", Vitest),
            ("npm test", NpmTest),
            ("npm run test", NpmTest),
            ("npm --prefix web run build", NpmBuild),
            ("pnpm --filter web test", PnpmTest),
            ("pnpm build", PnpmBuild),
            ("yarn test", YarnTest),
            ("yarn workspace web build", YarnBuild),
            ("bun test", BunTest),
            ("bun run build", BunBuild),
            ("npx tsc --noEmit", Tsc),
            ("yarn eslint src", Eslint),
            ("ruff check .", Ruff),
            ("ruff format --check", Ruff),
            ("make", Make),
            ("make -j8 test", Make),
            ("make -C sub", Make),
            ("make run-tests", Make),
            ("make build/linux", Make),
            ("sudo make test", Make),
            ("./gradlew :app:testDebug", Gradle),
            ("gradlew.bat clean build", Gradle),
            ("mvn -q clean verify", Maven),
            ("timeout 60 cargo test", CargoTest),
            ("time cargo test > out.txt 2>&1", CargoTest),
        ] {
            assert_eq!(tools(command), [tool], "{command}");
        }
    }

    #[test]
    fn a_command_that_only_mentions_a_tool_is_no_check() {
        for command in [
            "echo cargo test",
            "echo 'run; cargo test'",
            "echo \"a && cargo test\"",
            "echo it\\'s fine '; cargo test'",
            "echo $'it\\'s; cargo test'",
            "git commit -m \"Fix cargo test && npm test\"",
            "git commit -m 'Fix\n\ncargo test\n'",
            "git commit -m \"$(cat <<'EOF'\nFix it\n\ncargo test\nEOF\n)\"",
            "git commit -m @'\nFix it's\ncargo test\n'@",
            "git commit -F - <<EOF\ncargo test\nEOF",
            "cat > run.sh <<'EOF'\ncargo test\nnpm test\nEOF\nls",
            "python -c \"\"\"\nimport os\ncargo test\n\"\"\"",
            "ls # cargo test",
            "grep -rn 'pytest' .",
            "which cargo",
            "command -v cargo test",
            "cat < pytest",
            "ls > pytest",
            "man make",
            "npm install jest vitest",
            "npm run test:unit",
            "npm build",
            "cargo run -- test",
            "cargo test --help",
            "cargo test --no-run",
            "cargo --version",
            "tsc --version",
            "make clean",
            "make install",
            "make migrate",
            "make docker-push",
            "make watch-tests",
            "./gradlew buildEnvironment",
            "make -n test",
            "./gradlew tasks",
            "./gradlew bootRun -x test",
            "mvn clean",
            "go vet ./...",
            "go run ./cmd test",
            "ruff format",
            "python pytest",
            "bash -c 'cargo test'",
            "'unclosed cargo test",
            "",
        ] {
            assert_eq!(tools(command), [], "{command}");
        }
    }

    #[test]
    fn a_result_is_the_checks_own_or_unknown() {
        for (command, ok, failed) in [
            ("cargo test", Passed, Failed),
            ("cargo test;", Passed, Failed),
            ("cargo test 2>&1", Passed, Failed),
            ("cargo test &> out.txt", Passed, Failed),
            ("cargo test \\\n  -p core", Passed, Failed),
            // Success needs both; a failure could be either's.
            ("cargo test && git push", Passed, Unknown),
            ("npm ci &&\n npm test", Passed, Unknown),
            // The clock may have run out.
            ("timeout 60 cargo test", Passed, Unknown),
            ("cargo test | tail -5", Unknown, Unknown),
            ("cargo test 2>&1 | tee out.txt", Unknown, Unknown),
            ("cargo test |& tail", Unknown, Unknown),
            ("cargo test || true", Unknown, Unknown),
            ("cargo test; echo done", Unknown, Unknown),
            ("cargo test\necho done", Unknown, Unknown),
            ("echo go; cargo test", Unknown, Unknown),
            ("cargo test &", Unknown, Unknown),
            ("cargo test & wait", Unknown, Unknown),
            ("! cargo test", Unknown, Unknown),
            ("ruff check --exit-zero", Unknown, Unknown),
            ("npm test --if-present", Unknown, Unknown),
            ("make -i test", Unknown, Unknown),
            ("mvn -fn test", Unknown, Unknown),
            (
                "mvn test -Dmaven.test.failure.ignore=true",
                Unknown,
                Unknown,
            ),
            ("cargo test && echo `date`", Unknown, Unknown),
        ] {
            assert_eq!(result(command, Exit::Ok), ok, "{command:?} worked");
            assert_eq!(result(command, Exit::Failed), failed, "{command:?} failed");
            assert_eq!(result(command, Exit::Unknown), Unknown, "{command:?}");
        }
    }

    #[test]
    fn several_checks_in_one_command() {
        let both = "cargo clippy && cargo test";
        let results = |exit| run(both, exit).iter().map(|c| c.result).collect::<Vec<_>>();
        assert_eq!(results(Exit::Ok), [Passed, Passed]);
        assert_eq!(results(Exit::Failed), [Unknown, Unknown], "either's");
        let many = ["cargo test"; MAX_CHECKS + 3].join(" && ");
        assert_eq!(run(&many, Exit::Ok).len(), MAX_CHECKS);
    }

    #[test]
    fn a_target_is_the_folder_and_what_was_picked() {
        let root = std::env::temp_dir().join(format!("hindsight-checks-{}", std::process::id()));
        let root = root.as_path();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("web")).unwrap();
        let h = hasher();
        let target = |command: &str, dir: Option<&str>| {
            let found = find(command, Shell::Bash, Some(root), dir, Exit::Failed, &h);
            assert_eq!(found.len(), 1, "{command}");
            (found[0].target.clone(), found[0].result)
        };
        let of = |command: &str| target(command, None).0;

        // The whole suite, however it's put.
        for command in [
            "cargo test",
            "cargo test -q -- --nocapture",
            "cargo test -j4",
            "go test ./...",
        ] {
            assert_eq!(of(command), None, "{command}");
        }
        // Part of it.
        let one = of("cargo test -p core");
        assert!(one.is_some());
        assert_eq!(one, of("cargo test -p core --quiet"));
        assert_ne!(one, of("cargo test -p server"));
        assert_ne!(one, of("cargo build -p core"));
        assert_eq!(of("pytest tests/a.py"), of("pytest ./tests/a.py -v"));
        assert!(of("go test").is_some(), "only the package here");
        assert!(of("make").is_some(), "says nothing about `make test`");

        // Whether the whole suite passing would say it passes too.
        let apart = |command: &str| {
            let found = find(command, Shell::Bash, Some(root), None, Exit::Failed, &h);
            assert_eq!(found.len(), 1, "{command}");
            found[0].apart
        };
        for command in [
            "cargo test",
            "cargo test -p core some_test",
            "cargo test --lib",
            "cd web && cargo clippy",
            "cd web && pytest -k slow",
            "go test ./...",
            "go test -run One ./web",
            "eslint src",
            "npm test -- a.test.js",
        ] {
            assert!(!apart(command), "{command}");
        }
        for command in [
            "cargo clippy -- -D warnings",
            "cargo clippy --all-targets",
            "cargo clippy --tests",
            "cargo test -- --ignored",
            "cargo test --features x",
            "go test -race ./...",
            "eslint . --max-warnings 0",
            "ruff check --select ALL",
            "ruff format --check .",
            "tsc -p web",
            "npm --prefix web test",
            "yarn workspace web test",
            "cd web && npm test",
        ] {
            assert!(apart(command), "{command}");
            assert!(of(command).is_some(), "{command}");
        }

        // Another folder of the project, by whichever way there.
        let web = target("cd web && npm test", None);
        assert_eq!(web.1, Failed, "the cd worked");
        assert!(web.0.is_some());
        assert_eq!(target("npm test", Some("web")), web);
        let full = root.join("web");
        assert_eq!(target("npm test", full.to_str()), web);
        assert_eq!(target("cd nowhere && npm test", None).1, Unknown);

        // A root package leaves out the workspace's other members.
        std::fs::write(root.join("Cargo.toml"), "[package]\n[workspace]\n").unwrap();
        assert!(of("cargo test").is_some());
        assert_eq!(of("cargo test --workspace"), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_backslash_ends_a_powershell_folder_and_escapes_a_quote_in_bash() {
        let line = r#"cd "C:\proj\"; git commit -m "fix; cargo test; more""#;
        let checks = |line: &str, shell| find(line, shell, None, None, Exit::Ok, &hasher()).len();
        assert_eq!(checks(line, Shell::Pwsh), 0);
        assert_eq!(checks(line, Shell::Unknown), 0);
        assert_eq!(checks(r"cd C:\proj\ ; cargo test", Shell::Pwsh), 1);
        let bash = r#"echo "a \"; cargo test; \"" && npm test"#;
        assert_eq!(checks(bash, Shell::Bash), 1);
        assert_eq!(checks(bash, Shell::Unknown), 0);
    }

    #[test]
    fn a_tilde_is_your_home_folder() {
        let home = directories::BaseDirs::new().unwrap().home_dir().to_owned();
        assert_eq!(native("~"), home);
        assert_eq!(native("~/proj"), home.join("proj"));
        assert_eq!(native("~someone/proj"), PathBuf::from("~someone/proj"));
    }

    #[test]
    fn nothing_of_the_command_comes_out() {
        let found = run("TOKEN=hunter2 cargo test secret_name -p private", Exit::Ok);
        let json = serde_json::to_string(&found).unwrap();
        for text in ["hunter2", "TOKEN", "secret_name", "private", "-p"] {
            assert!(!json.contains(text), "{json}");
        }
        assert!(hindsight_core::evidence::is_hash(
            found[0].target.as_deref().unwrap()
        ));
    }
}
