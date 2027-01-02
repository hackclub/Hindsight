//! Tools hooked up with a file of ours, or with hooks in a file of a shape only they use:
//! Pi, Cline, Kilo Code, Amp, Qwen Code, Kimi Code, Neovim, Vim, Sublime Text and the JetBrains
//! IDEs.
//!
//! Most need one file ([`FilePlugin`]): `connect` writes this binary's path into it, and a
//! file of the same name that isn't ours is left alone.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Map, Value};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table};

use super::{
    add_hooks, back_up, is_link, on_path, parse_settings, read_optional, sh_word, strip_hooks,
    write_atomic, write_settings, Outcome,
};
use crate::config::{self, env_dir};

// ---- Plugins that are one file ------------------------------------------------------------

/// A plugin that is a single file of ours in a folder the tool loads everything from.
pub(super) struct FilePlugin {
    /// Its id in `/v1/connections`.
    conn: &'static str,
    pub(super) name: &'static str,
    /// An editor rather than an agent.
    editor: bool,
    installed: bool,
    /// The tool's own folders, which stay whatever happens (Vim can have two).
    dirs: Vec<PathBuf>,
    /// Where the file goes in each.
    file: &'static str,
    /// The file, with `hindsight-daemon` where this binary's path goes.
    template: &'static str,
}

/// The line of a template that names the daemon, before and after the name. The rest of the
/// line is a string, in quotes.
const DAEMON_LINES: [(&str, &str); 4] = [
    ("const DAEMON = ", ";"),
    ("local daemon = ", ""),
    ("DAEMON = ", ""),
    ("let s:daemon = ", ""),
];

/// `template` with this binary's path in it.
fn with_daemon(template: &str, exe: &Path) -> String {
    let exe = exe.to_string_lossy();
    let mut out = String::with_capacity(template.len() + exe.len());
    for line in template.lines() {
        let found = DAEMON_LINES.iter().find(|(before, after)| {
            line.strip_prefix(before)
                .and_then(|l| l.strip_suffix(after))
                .is_some_and(|name| name.trim_matches(['"', '\'']) == "hindsight-daemon")
        });
        match found {
            // Vim's quotes take everything as it is; a quote in it is doubled.
            Some((before, after)) if before.starts_with("let ") => {
                out.push_str(&format!("{before}'{}'{after}", exe.replace('\'', "''")));
            }
            // A JSON string is one in JavaScript, Lua and Python too.
            Some((before, after)) => {
                out.push_str(&format!("{before}{}{after}", Value::from(exe.as_ref())));
            }
            None => out.push_str(line),
        }
        out.push('\n');
    }
    out
}

fn is_ours(contents: &str) -> bool {
    contents.contains("Hindsight's ") && contents.contains("hindsight-daemon connect")
}

/// Every tool that takes a single file.
pub(super) fn file_plugins(home: &Path) -> Vec<FilePlugin> {
    let xdg_config = env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let pi = env_dir("PI_CODING_AGENT_DIR").unwrap_or_else(|| home.join(".pi").join("agent"));
    let cline = env_dir("CLINE_DIR").unwrap_or_else(|| home.join(".cline"));
    // Kilo Code follows XDG on every OS, Windows included.
    let kilo = xdg_config.join("kilo");
    // So does Amp. It makes the folder when it first runs.
    let amp = xdg_config.join("amp");
    let (neovim, neovim_installed) = neovim_site(home, &xdg_config);
    let (vim, vim_installed) = vim_dirs(home, &xdg_config);
    let sublime = sublime_dir(home, &xdg_config);
    vec![
        FilePlugin {
            conn: "pi",
            name: "Pi",
            editor: false,
            installed: pi.is_dir(),
            dirs: vec![pi],
            file: "extensions/hindsight.js",
            template: include_str!("../../../../adapters/pi/hindsight.js"),
        },
        FilePlugin {
            conn: "cline",
            name: "Cline",
            editor: false,
            installed: cline.is_dir(),
            dirs: vec![cline],
            file: "plugins/hindsight.js",
            template: include_str!("../../../../adapters/cline/hindsight.js"),
        },
        FilePlugin {
            conn: "kilo_code",
            name: "Kilo Code",
            editor: false,
            installed: kilo.is_dir(),
            dirs: vec![kilo],
            file: "plugin/hindsight.js",
            template: include_str!("../../../../adapters/kilo-code/hindsight.js"),
        },
        FilePlugin {
            conn: "amp",
            name: "Amp",
            editor: false,
            installed: amp.is_dir(),
            dirs: vec![amp],
            file: "plugins/hindsight.js",
            template: include_str!("../../../../adapters/amp/hindsight.js"),
        },
        FilePlugin {
            conn: "neovim_editor",
            name: "Neovim",
            editor: true,
            installed: neovim_installed,
            dirs: vec![neovim],
            file: "plugin/hindsight.lua",
            template: include_str!("../../../../adapters/neovim/hindsight.lua"),
        },
        FilePlugin {
            conn: "vim_editor",
            name: "Vim",
            editor: true,
            installed: vim_installed,
            dirs: vim,
            file: "pack/hindsight/start/hindsight/plugin/hindsight.vim",
            template: include_str!("../../../../adapters/vim/hindsight.vim"),
        },
        FilePlugin {
            conn: "sublime_editor",
            name: "Sublime Text",
            editor: true,
            installed: sublime.is_dir(),
            dirs: vec![sublime],
            file: "Packages/Hindsight/hindsight.py",
            template: include_str!("../../../../adapters/sublime/hindsight.py"),
        },
    ]
}

/// The `site` folder in Neovim's data folder, and whether Neovim is on this computer. `site`
/// is on its runtime path, also under lazy.nvim, which takes packages (`site/pack`) off it.
fn neovim_site(home: &Path, xdg_config: &Path) -> (PathBuf, bool) {
    let xdg_data = env_dir("XDG_DATA_HOME");
    let (config, data) = if cfg!(windows) {
        let local = config::local_app_data(home);
        (
            env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| local.clone()),
            xdg_data.unwrap_or(local).join("nvim-data"),
        )
    } else {
        (
            xdg_config.to_path_buf(),
            xdg_data
                .unwrap_or_else(|| home.join(".local").join("share"))
                .join("nvim"),
        )
    };
    let exe = if cfg!(windows) { "nvim.exe" } else { "nvim" };
    let installed = config.join("nvim").is_dir() || data.is_dir() || on_path(exe).is_some();
    (data.join("site"), installed)
}

/// Vim's folders, and whether you use Vim: having it says little, since macOS and Git bring
/// one, so it counts once it has a folder or a `vimrc` of yours.
fn vim_dirs(home: &Path, xdg_config: &Path) -> (Vec<PathBuf>, bool) {
    let default = home.join(if cfg!(windows) { "vimfiles" } else { ".vim" });
    // Git for Windows' Vim reads `~/.vim` there too.
    let mut dirs: Vec<PathBuf> = [default.clone(), home.join(".vim"), xdg_config.join("vim")]
        .into_iter()
        .filter(|d| d.is_dir())
        .collect();
    dirs.dedup();
    if !dirs.is_empty() {
        return (dirs, true);
    }
    let vimrc = [".vimrc", "_vimrc"].iter().any(|f| home.join(f).is_file());
    (vec![default], vimrc)
}

/// Sublime Text 4's data folder. It exists once the editor has run.
fn sublime_dir(home: &Path, xdg_config: &Path) -> PathBuf {
    if cfg!(windows) {
        config::app_data(home).join("Sublime Text")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Sublime Text")
    } else {
        xdg_config.join("sublime-text")
    }
}

/// `file` in `dir`, with the OS's own separators, since it's shown.
fn path_in(dir: &Path, file: &str) -> PathBuf {
    file.split('/')
        .fold(dir.to_path_buf(), |p, part| p.join(part))
}

pub(super) fn connect_file(plugin: &FilePlugin, exe: &Path) -> Result<Outcome> {
    if !plugin.installed {
        return Ok(Outcome::NotInstalled);
    }
    let wanted = with_daemon(plugin.template, exe);
    let mut written = Vec::new();
    for dir in &plugin.dirs {
        let path = path_in(dir, plugin.file);
        if is_link(&path) {
            return Ok(Outcome::Skipped(format!(
                "{} is a link you made; left it alone",
                path.display()
            )));
        }
        match read_optional(&path)? {
            Some(current) if current == wanted => continue,
            Some(current) if !is_ours(&current) => {
                return Ok(Outcome::Skipped(format!(
                    "{} already exists and isn't Hindsight's",
                    path.display()
                )));
            }
            _ => {}
        }
        let parent = path.parent().unwrap_or(dir);
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
        write_atomic(&path, &wanted)?;
        written.push(path.display().to_string());
    }
    Ok(if written.is_empty() {
        Outcome::AlreadyConnected
    } else {
        Outcome::Connected(format!("plugin written to {}", written.join(", ")))
    })
}

pub(super) fn disconnect_file(plugin: &FilePlugin) -> Result<Outcome> {
    let mut removed = Vec::new();
    for dir in &plugin.dirs {
        let path = path_in(dir, plugin.file);
        if is_link(&path) || !read_optional(&path)?.is_some_and(|c| is_ours(&c)) {
            continue;
        }
        std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        // The folders it was in go too, up to the tool's own, unless something else is there.
        let mut parent = path.parent();
        while let Some(p) = parent.filter(|p| p != dir) {
            // Windows would take a link of yours for an empty folder.
            if is_link(p) || std::fs::remove_dir(p).is_err() {
                break;
            }
            parent = p.parent();
        }
        removed.push(path.display().to_string());
    }
    Ok(if !removed.is_empty() {
        Outcome::Disconnected(format!("removed {}", removed.join(", ")))
    } else if plugin.installed {
        Outcome::NotConnected
    } else {
        Outcome::NotInstalled
    })
}

// ---- Qwen Code ----------------------------------------------------------------------------

const QWEN_HOOKS: &str = include_str!("../../../../adapters/qwen-code/hooks.json");

/// Qwen Code's folder: `$QWEN_HOME`, or `~/.qwen`.
pub(super) fn qwen_dir(home: &Path) -> PathBuf {
    env_dir("QWEN_HOME").unwrap_or_else(|| home.join(".qwen"))
}

/// A hook that runs the daemon. Ours has the program in `command` and the rest in `args`;
/// one written by hand can have it all in `command`.
fn is_qwen_hook(hook: &Value) -> bool {
    let command = hook.get("command").and_then(Value::as_str).unwrap_or("");
    let emits = command.contains(" emit")
        || hook
            .get("args")
            .and_then(Value::as_array)
            .is_some_and(|a| a.first().and_then(Value::as_str) == Some("emit"));
    command.contains("hindsight-daemon") && emits
}

/// Qwen Code's hooks, through `settings.json`, beside your own. It starts the program itself,
/// without a shell, so the path needs no quoting.
pub(super) fn connect_qwen(dir: &Path, exe: &Path) -> Result<Outcome> {
    if !dir.is_dir() {
        return Ok(Outcome::NotInstalled);
    }
    let path = dir.join("settings.json");
    let original = read_optional(&path)?;
    let mut settings = match &original {
        Some(raw) => parse_settings(raw, &path)?,
        None => Map::new(),
    };
    let before = settings.clone();
    strip_hooks(&mut settings, is_qwen_hook);
    add_hooks(
        &mut settings,
        QWEN_HOOKS,
        "settings.json",
        &[("command", &exe.to_string_lossy())],
    )?;
    if settings == before {
        return Ok(Outcome::AlreadyConnected);
    }
    if original.is_some() {
        back_up(&path)?;
    }
    write_settings(&path, &settings)?;
    Ok(Outcome::Connected(format!(
        "hooks added to {}",
        path.display()
    )))
}

pub(super) fn disconnect_qwen(dir: &Path) -> Result<Outcome> {
    let path = dir.join("settings.json");
    let Some(raw) = read_optional(&path)? else {
        return Ok(if dir.is_dir() {
            Outcome::NotConnected
        } else {
            Outcome::NotInstalled
        });
    };
    let mut settings = parse_settings(&raw, &path)?;
    if !strip_hooks(&mut settings, is_qwen_hook) {
        return Ok(Outcome::NotConnected);
    }
    // A file holding nothing but our hooks goes with them.
    if settings.is_empty() {
        std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    } else {
        write_settings(&path, &settings)?;
    }
    Ok(Outcome::Disconnected(format!(
        "hooks removed from {}",
        path.display()
    )))
}

// ---- Kimi Code ----------------------------------------------------------------------------

/// Kimi Code's hook command for this binary. It runs hooks through `cmd.exe` on Windows, which
/// keeps a quoted path as it is, and `sh` elsewhere.
fn kimi_command(exe: &Path, windows: bool) -> String {
    let program = if windows {
        format!("\"{}\"", exe.to_string_lossy())
    } else {
        sh_word(exe)
    };
    format!("{program} emit --source kimi-code")
}

fn is_kimi_hook(hook: &Table) -> bool {
    hook.get("command")
        .and_then(Item::as_str)
        .is_some_and(|c| c.contains("hindsight-daemon") && c.contains(" emit"))
}

/// One `[[hooks]]` entry. Kimi Code refuses its whole config over a key it doesn't know.
fn kimi_hook(event: &str, command: &str) -> Table {
    let mut hook = Table::new();
    hook["event"] = toml_edit::value(event);
    hook["command"] = toml_edit::value(command);
    hook["timeout"] = toml_edit::value(if event == "UserPromptSubmit" { 10 } else { 5 });
    hook
}

/// Kimi Code's hooks, through its `config.toml`: the rest of the file, comments included,
/// stays as you wrote it. One that can't be read, or that has its hooks in another shape, is
/// left alone.
pub(super) fn connect_kimi(dir: &Path, exe: &Path) -> Result<Outcome> {
    if !dir.is_dir() {
        return Ok(Outcome::NotInstalled);
    }
    let path = dir.join("config.toml");
    let original = read_optional(&path)?;
    let mut doc = parse_toml(original.as_deref().unwrap_or(""), &path)?;
    let hooks = doc
        .entry("hooks")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    let Some(hooks) = hooks.as_array_of_tables_mut() else {
        return Ok(Outcome::Skipped(format!(
            "`hooks` in {} isn't a list of [[hooks]]; left it alone",
            path.display()
        )));
    };
    let command = kimi_command(exe, cfg!(windows));
    let wanted: Vec<Table> = crate::kimi::EVENTS
        .iter()
        .map(|event| kimi_hook(event, &command))
        .collect();
    let same = |a: &Table, b: &Table| {
        a.len() == b.len()
            && a.get("event").and_then(Item::as_str) == b.get("event").and_then(Item::as_str)
            && a.get("command").and_then(Item::as_str) == b.get("command").and_then(Item::as_str)
            && a.get("timeout").and_then(Item::as_integer)
                == b.get("timeout").and_then(Item::as_integer)
    };
    let ours: Vec<&Table> = hooks.iter().filter(|h| is_kimi_hook(h)).collect();
    if ours.len() == wanted.len() && ours.iter().zip(&wanted).all(|(a, b)| same(a, b)) {
        return Ok(Outcome::AlreadyConnected);
    }
    hooks.retain(|h| !is_kimi_hook(h));
    for hook in wanted {
        hooks.push(hook);
    }
    if original.is_some() {
        back_up(&path)?;
    }
    write_atomic(&path, &as_written(original.as_deref().unwrap_or(""), &doc))?;
    Ok(Outcome::Connected(format!(
        "hooks added to {}",
        path.display()
    )))
}

pub(super) fn disconnect_kimi(dir: &Path) -> Result<Outcome> {
    let path = dir.join("config.toml");
    let Some(raw) = read_optional(&path)? else {
        return Ok(if dir.is_dir() {
            Outcome::NotConnected
        } else {
            Outcome::NotInstalled
        });
    };
    let mut doc = parse_toml(&raw, &path)?;
    let Some(hooks) = doc.get_mut("hooks").and_then(Item::as_array_of_tables_mut) else {
        return Ok(Outcome::NotConnected);
    };
    let before = hooks.len();
    hooks.retain(|h| !is_kimi_hook(h));
    if hooks.len() == before {
        return Ok(Outcome::NotConnected);
    }
    if hooks.is_empty() {
        doc.remove("hooks");
    }
    write_atomic(&path, &as_written(&raw, &doc))?;
    Ok(Outcome::Disconnected(format!(
        "hooks removed from {}",
        path.display()
    )))
}

/// `doc` as text, with the line endings and the byte order mark `raw` had: the parser drops
/// both.
fn as_written(raw: &str, doc: &DocumentMut) -> String {
    let mut text = doc.to_string();
    let lines = raw.matches('\n').count();
    if lines > 0 && raw.matches("\r\n").count() == lines {
        text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if raw.starts_with('\u{feff}') {
        text.insert(0, '\u{feff}');
    }
    text
}

fn parse_toml(raw: &str, path: &Path) -> Result<DocumentMut> {
    raw.trim_start_matches('\u{feff}')
        .parse()
        .map_err(|e: toml_edit::TomlError| {
            anyhow::anyhow!(
                "{} is not valid TOML ({}); left it alone",
                path.display(),
                e.message()
            )
        })
}

// ---- JetBrains IDEs -----------------------------------------------------------------------

/// What the IDEs' folders are called, before the version.
const JETBRAINS_PRODUCTS: [&str; 17] = [
    "IntelliJIdea",
    "IdeaIC",
    "PyCharm",
    "PyCharmCE",
    "WebStorm",
    "RustRover",
    "GoLand",
    "CLion",
    "PhpStorm",
    "RubyMine",
    "Rider",
    "DataGrip",
    "DataSpell",
    "Aqua",
    "AndroidStudio",
    "AndroidStudioPreview",
    "AndroidStudioCanary",
];

/// `since-build` in the plugin's `plugin.xml`, as a version.
const JETBRAINS_SINCE: (u32, u32) = (2023, 3);

/// Whether an IDE's folder (`PyCharm2026.3`) is of a version that runs the plugin.
fn jetbrains_supported(folder: &str) -> bool {
    let Some(at) = folder.find(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    let (product, version) = folder.split_at(at);
    let mut parts = version.split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(year)), Some(Ok(minor))) => {
            JETBRAINS_PRODUCTS.contains(&product) && (year, minor) >= JETBRAINS_SINCE
        }
        _ => false,
    }
}

/// The plugins folder of every JetBrains IDE that has run, Android Studio included.
pub(super) fn jetbrains_plugin_dirs(home: &Path) -> Vec<PathBuf> {
    let (settings, plugins) = if cfg!(windows) {
        (config::app_data(home), None)
    } else if cfg!(target_os = "macos") {
        (home.join("Library").join("Application Support"), None)
    } else {
        (
            env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            // Linux keeps them apart from the settings.
            Some(env_dir("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local").join("share"))),
        )
    };
    jetbrains_plugin_dirs_in(&settings, plugins.as_deref())
}

fn jetbrains_plugin_dirs_in(settings: &Path, plugins: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for vendor in ["JetBrains", "Google"] {
        let Ok(entries) = std::fs::read_dir(settings.join(vendor)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !jetbrains_supported(&name.to_string_lossy()) || !entry.path().is_dir() {
                continue;
            }
            out.push(match plugins {
                Some(data) => data.join(vendor).join(&name),
                None => entry.path().join("plugins"),
            });
        }
    }
    out.sort();
    out
}

/// The plugin, copied into each IDE's plugins folder with a `daemon-path` file naming this
/// binary. An IDE loads it the next time it starts.
pub(super) fn connect_jetbrains(
    dirs: &[PathBuf],
    jar: Option<&Path>,
    exe: &Path,
) -> Result<Outcome> {
    if dirs.is_empty() {
        return Ok(Outcome::NotInstalled);
    }
    let Some(jar) = jar else {
        return Ok(Outcome::Skipped(
            "pass --jetbrains-plugin <file.jar> to install the plugin".into(),
        ));
    };
    let wanted = std::fs::read(jar).with_context(|| format!("reading {}", jar.display()))?;
    let exe = exe.to_string_lossy();
    let (mut written, mut in_use, mut others) = (Vec::new(), Vec::new(), Vec::new());
    for dir in dirs {
        let plugin = dir.join("hindsight");
        if !jetbrains_folder_is_ours(&plugin) {
            others.push(plugin.display().to_string());
            continue;
        }
        let path = plugin.join("lib").join("hindsight.jar");
        let current = std::fs::read(&path).ok();
        let named = read_optional(&plugin.join("daemon-path"))?;
        if current.as_ref() == Some(&wanted) && named.as_deref() == Some(exe.as_ref()) {
            continue;
        }
        // `daemon-path` first: it's what says the folder is ours.
        std::fs::create_dir_all(&plugin)
            .with_context(|| format!("creating {}", plugin.display()))?;
        write_atomic(&plugin.join("daemon-path"), &exe)?;
        std::fs::create_dir_all(plugin.join("lib"))
            .with_context(|| format!("creating {}", plugin.display()))?;
        if current.as_ref() != Some(&wanted) {
            let tmp = path.with_extension("hindsight-tmp");
            std::fs::write(&tmp, &wanted).with_context(|| format!("writing {}", tmp.display()))?;
            if let Err(e) = std::fs::rename(&tmp, &path) {
                let _ = std::fs::remove_file(&tmp);
                // Windows doesn't let go of a jar while the IDE runs.
                if current.is_none() {
                    return Err(e).with_context(|| format!("writing {}", path.display()));
                }
                in_use.push(dir.display().to_string());
                continue;
            }
        }
        written.push(plugin.display().to_string());
    }
    Ok(match (written.is_empty(), in_use.is_empty()) {
        (true, true) if !others.is_empty() => Outcome::Skipped(format!(
            "{} already exists and isn't Hindsight's",
            others.join(", ")
        )),
        (true, true) => Outcome::AlreadyConnected,
        // The old plugin still counts, and the app tries again at its next start.
        (true, false) => Outcome::Skipped(format!(
            "close the IDE to update the plugin in {}",
            in_use.join(", ")
        )),
        (false, _) => Outcome::Connected(format!(
            "plugin added to {}; restart the IDE",
            written.join(", ")
        )),
    })
}

pub(super) fn disconnect_jetbrains(dirs: &[PathBuf]) -> Result<Outcome> {
    if dirs.is_empty() {
        return Ok(Outcome::NotInstalled);
    }
    let mut removed = Vec::new();
    for dir in dirs {
        let plugin = dir.join("hindsight");
        if is_link(&plugin) || !plugin.join("daemon-path").is_file() {
            continue;
        }
        // The jar first: Windows doesn't let go of it while the IDE runs, and `daemon-path`
        // has to stay for the next try.
        let jar = plugin.join("lib").join("hindsight.jar");
        let gone = match std::fs::remove_file(&jar) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => std::fs::remove_dir_all(&plugin),
        };
        gone.with_context(|| format!("removing {}; close the IDE first", plugin.display()))?;
        removed.push(plugin.display().to_string());
    }
    Ok(if removed.is_empty() {
        Outcome::NotConnected
    } else {
        Outcome::Disconnected(format!("removed {}", removed.join(", ")))
    })
}

fn has_jetbrains_plugin(dir: &Path) -> bool {
    dir.join("hindsight/lib/hindsight.jar").is_file() && dir.join("hindsight/daemon-path").is_file()
}

/// Whether we may write to a plugin's folder: it's missing, empty, or has our `daemon-path`.
fn jetbrains_folder_is_ours(plugin: &Path) -> bool {
    if is_link(plugin) {
        return false;
    }
    let empty = std::fs::read_dir(plugin).map_or(true, |mut entries| entries.next().is_none());
    empty || plugin.join("daemon-path").is_file()
}

// ---- What's connected ---------------------------------------------------------------------

/// A tool on this computer, for `/v1/connections`.
pub(crate) struct ToolState {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) editor: bool,
    pub(crate) connected: bool,
}

/// The tools of this module that are on this computer, and whether each has our hooks or
/// plugin. Reads files: call it off the async runtime.
pub(crate) fn tool_states(home: &Path) -> Vec<ToolState> {
    let mut out: Vec<ToolState> = file_plugins(home)
        .into_iter()
        .filter(|p| p.installed)
        .map(|p| ToolState {
            id: p.conn,
            name: p.name,
            editor: p.editor,
            connected: p.dirs.iter().any(|d| path_in(d, p.file).is_file()),
        })
        .collect();
    let has_hooks = |path: PathBuf, source: &str| {
        std::fs::read_to_string(path)
            .is_ok_and(|s| s.contains("hindsight-daemon") && s.contains(source))
    };
    let qwen = qwen_dir(home);
    if qwen.is_dir() {
        out.push(ToolState {
            id: "qwen_code",
            name: "Qwen Code",
            editor: false,
            connected: has_hooks(qwen.join("settings.json"), "qwen-code"),
        });
    }
    let kimi = crate::kimi::kimi_home(home);
    if kimi.is_dir() {
        out.push(ToolState {
            id: "kimi_code",
            name: "Kimi Code",
            editor: false,
            connected: has_hooks(kimi.join("config.toml"), "kimi-code"),
        });
    }
    let jetbrains = jetbrains_plugin_dirs(home);
    if !jetbrains.is_empty() {
        out.push(ToolState {
            id: "jetbrains_editor",
            name: "JetBrains IDEs",
            editor: true,
            connected: jetbrains.iter().all(|d| has_jetbrains_plugin(d)),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{exe, temp_dir};
    use super::*;

    /// A plugin for a tool whose own folder is `dir`.
    fn plugin(name: &str, dir: &Path) -> FilePlugin {
        let mut p = file_plugins(Path::new("/nowhere"))
            .into_iter()
            .find(|p| p.name == name)
            .unwrap();
        p.dirs = vec![dir.to_path_buf()];
        p.installed = true;
        p
    }

    #[test]
    fn every_template_gets_the_daemons_path_and_is_known_as_ours() {
        let path = Path::new(r"C:\Users\O'Neil\Hindsight\hindsight-daemon.exe");
        for p in file_plugins(Path::new("/nowhere")) {
            let out = with_daemon(p.template, path);
            let wanted = if p.name == "Vim" {
                r"'C:\Users\O''Neil\Hindsight\hindsight-daemon.exe'"
            } else {
                r#""C:\\Users\\O'Neil\\Hindsight\\hindsight-daemon.exe""#
            };
            assert_eq!(out.matches(wanted).count(), 1, "{}", p.name);
            assert!(is_ours(&out), "{}", p.name);
            // Nothing but that line changes.
            assert_eq!(out.lines().count(), p.template.lines().count());
            let changed = out
                .lines()
                .zip(p.template.lines())
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(changed, 1, "{}", p.name);
        }
    }

    #[test]
    fn a_file_plugin_is_written_once_and_removed() {
        for name in [
            "Pi",
            "Cline",
            "Kilo Code",
            "Amp",
            "Neovim",
            "Vim",
            "Sublime Text",
        ] {
            let dir = temp_dir("file-plugin");
            std::fs::write(dir.join("yours"), "x").unwrap();
            let p = plugin(name, &dir);
            assert!(matches!(
                connect_file(&p, &exe()).unwrap(),
                Outcome::Connected(_)
            ));
            assert_eq!(connect_file(&p, &exe()).unwrap(), Outcome::AlreadyConnected);
            // A new install location is picked up.
            let moved = PathBuf::from("/opt/hindsight/hindsight-daemon");
            assert!(matches!(
                connect_file(&p, &moved).unwrap(),
                Outcome::Connected(_)
            ));
            let text = std::fs::read_to_string(dir.join(p.file)).unwrap();
            assert!(text.contains("/opt/hindsight/hindsight-daemon"), "{name}");

            assert!(matches!(
                disconnect_file(&p).unwrap(),
                Outcome::Disconnected(_)
            ));
            assert_eq!(disconnect_file(&p).unwrap(), Outcome::NotConnected);
            let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
            assert_eq!(left.len(), 1, "{name}: only your own file stays");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_file_plugin_leaves_others_and_missing_tools_alone() {
        let dir = temp_dir("file-plugin-other");
        let mut p = plugin("Pi", &dir);
        let path = dir.join(p.file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "export default () => {}").unwrap();
        assert!(matches!(
            connect_file(&p, &exe()).unwrap(),
            Outcome::Skipped(_)
        ));
        assert_eq!(disconnect_file(&p).unwrap(), Outcome::NotConnected);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "export default () => {}"
        );
        std::fs::remove_file(&path).unwrap();
        p.installed = false;
        assert_eq!(connect_file(&p, &exe()).unwrap(), Outcome::NotInstalled);
        assert_eq!(disconnect_file(&p).unwrap(), Outcome::NotInstalled);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_you_linked_stays_linked() {
        let dir = temp_dir("file-plugin-link");
        let real = temp_dir("file-plugin-real");
        let p = plugin("Pi", &dir);
        let link = dir.join("extensions");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .unwrap();
        assert!(made.status.success());
        connect_file(&p, &exe()).unwrap();
        assert!(real.join("hindsight.js").is_file());
        disconnect_file(&p).unwrap();
        assert!(is_link(&link) && !real.join("hindsight.js").exists());
        std::fs::remove_dir(&link).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&real);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_or_private_config_stays_that_way() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = temp_dir("qwen-link");
        let dotfiles = temp_dir("qwen-dotfiles");
        let real = dotfiles.join("qwen.json");
        std::fs::write(&real, r#"{"env":{"KEY":"secret"}}"#).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        let path = dir.join("settings.json");
        symlink(&real, &path).unwrap();
        connect_qwen(&dir, &exe()).unwrap();
        assert!(is_link(&path));
        assert!(std::fs::read_to_string(&real)
            .unwrap()
            .contains("qwen-code"));
        for file in [real, dir.join("settings.json.before-hindsight")] {
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{}", file.display());
        }
        std::fs::remove_file(&path).unwrap();
        symlink(dotfiles.join("gone"), &path).unwrap();
        assert!(write_atomic(&path, "{}").is_err());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dotfiles);
    }

    #[test]
    fn qwen_hooks_sit_beside_yours() {
        let dir = temp_dir("qwen");
        assert_eq!(
            connect_qwen(&dir.join("nope"), &exe()).unwrap(),
            Outcome::NotInstalled
        );
        let path = dir.join("settings.json");
        let yours =
            r#"{"model":"m","hooks":{"Stop":[{"hooks":[{"type":"command","command":"notify"}]}]}}"#;
        std::fs::write(&path, yours).unwrap();
        assert!(matches!(
            connect_qwen(&dir, &exe()).unwrap(),
            Outcome::Connected(_)
        ));
        let read =
            || -> Value { serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap() };
        let v = read();
        assert_eq!(v["model"], "m");
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "notify");
        let ours = &v["hooks"]["Stop"][1]["hooks"][0];
        assert_eq!(ours["command"], exe().to_string_lossy().as_ref());
        assert_eq!(ours["args"][2], "qwen-code");
        assert_eq!(
            connect_qwen(&dir, &exe()).unwrap(),
            Outcome::AlreadyConnected
        );
        // An older install is replaced, not added to.
        connect_qwen(&dir, Path::new("/opt/hindsight-daemon")).unwrap();
        assert_eq!(read()["hooks"]["Stop"].as_array().unwrap().len(), 2);

        assert!(matches!(
            disconnect_qwen(&dir).unwrap(),
            Outcome::Disconnected(_)
        ));
        let original: Value = serde_json::from_str(yours).unwrap();
        assert_eq!(read(), original);
        assert_eq!(
            std::fs::read_to_string(dir.join("settings.json.before-hindsight")).unwrap(),
            yours
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    const KIMI_CONFIG: &str = r#"# My config
default_model = "m"  # the good one

[[hooks]]
event = "Stop"
command = "notify" # ding

# Where it is
[providers.mock]
type = "openai"
"#;

    #[test]
    fn kimi_hooks_leave_the_rest_of_the_config_as_written() {
        let dir = temp_dir("kimi");
        let path = dir.join("config.toml");
        std::fs::write(&path, KIMI_CONFIG).unwrap();
        assert!(matches!(
            connect_kimi(&dir, &exe()).unwrap(),
            Outcome::Connected(_)
        ));
        let text = std::fs::read_to_string(&path).unwrap();
        for line in KIMI_CONFIG.lines() {
            assert!(text.contains(line), "lost {line:?} from:\n{text}");
        }
        let doc: DocumentMut = text.parse().unwrap();
        let hooks = doc["hooks"].as_array_of_tables().unwrap();
        assert_eq!(hooks.len(), 1 + crate::kimi::EVENTS.len());
        assert_eq!(hooks.get(0).unwrap()["command"].as_str(), Some("notify"));
        assert_eq!(
            hooks.get(1).unwrap()["command"].as_str().unwrap(),
            kimi_command(&exe(), cfg!(windows))
        );
        assert_eq!(
            kimi_command(&exe(), true),
            format!("\"{}\" emit --source kimi-code", exe().display())
        );
        assert_eq!(
            kimi_command(Path::new("/opt/$x/hindsight-daemon"), false),
            "'/opt/$x/hindsight-daemon' emit --source kimi-code"
        );
        assert_eq!(doc["providers"]["mock"]["type"].as_str(), Some("openai"));
        assert_eq!(
            connect_kimi(&dir, &exe()).unwrap(),
            Outcome::AlreadyConnected
        );
        connect_kimi(&dir, Path::new("/opt/hindsight-daemon")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text.matches("emit --source kimi-code").count(),
            crate::kimi::EVENTS.len()
        );

        assert!(matches!(
            disconnect_kimi(&dir).unwrap(),
            Outcome::Disconnected(_)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), KIMI_CONFIG);
        assert_eq!(disconnect_kimi(&dir).unwrap(), Outcome::NotConnected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_kimi_config_from_windows_keeps_its_line_endings() {
        let dir = temp_dir("kimi-crlf");
        let path = dir.join("config.toml");
        let yours = format!("\u{feff}{}", KIMI_CONFIG.replace('\n', "\r\n"));
        std::fs::write(&path, &yours).unwrap();
        connect_kimi(&dir, &exe()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with('\u{feff}') && text.contains("kimi-code"));
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
        disconnect_kimi(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), yours);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kimi_configs_it_cant_edit_are_left_alone() {
        let dir = temp_dir("kimi-odd");
        let path = dir.join("config.toml");
        let inline = "hooks = [{ event = \"Stop\", command = \"notify\" }]\n";
        std::fs::write(&path, inline).unwrap();
        assert!(matches!(
            connect_kimi(&dir, &exe()).unwrap(),
            Outcome::Skipped(_)
        ));
        assert_eq!(disconnect_kimi(&dir).unwrap(), Outcome::NotConnected);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), inline);
        std::fs::write(&path, "not toml [").unwrap();
        assert!(connect_kimi(&dir, &exe()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not toml [");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jetbrains_folders_are_told_from_the_rest() {
        for yes in [
            "IntelliJIdea2026.3",
            "IdeaIC2023.3",
            "PyCharmCE2025.1",
            "AndroidStudio2026.2.1",
            "AndroidStudioPreview2024.1",
        ] {
            assert!(jetbrains_supported(yes), "{yes}");
        }
        for no in [
            "IntelliJIdea2023.2",
            "Toolbox",
            "consentOptions",
            "Fleet1.48",
            "PyCharm2026.3-backup",
        ] {
            assert!(!jetbrains_supported(no), "{no}");
        }
    }

    #[test]
    fn the_jetbrains_plugin_is_copied_once_and_removed() {
        let home = temp_dir("jetbrains");
        let ide = home.join("JetBrains").join("PyCharm2026.3");
        std::fs::create_dir_all(&ide).unwrap();
        std::fs::create_dir_all(home.join("Google/AndroidStudio2026.2.1")).unwrap();
        std::fs::create_dir_all(home.join("JetBrains/Toolbox")).unwrap();
        let dirs = jetbrains_plugin_dirs_in(&home, None);
        assert_eq!(dirs.len(), 2);
        assert_eq!(dirs[1], ide.join("plugins"));
        assert_eq!(
            jetbrains_plugin_dirs_in(&home, Some(Path::new("/data")))[1],
            Path::new("/data").join("JetBrains").join("PyCharm2026.3")
        );

        assert_eq!(
            connect_jetbrains(&[], None, &exe()).unwrap(),
            Outcome::NotInstalled
        );
        assert!(matches!(
            connect_jetbrains(&dirs, None, &exe()).unwrap(),
            Outcome::Skipped(_)
        ));
        let jar = home.join("hindsight-jetbrains.jar");
        std::fs::write(&jar, b"PK\x03\x04 one").unwrap();
        assert!(matches!(
            connect_jetbrains(&dirs, Some(&jar), &exe()).unwrap(),
            Outcome::Connected(_)
        ));
        let plugin = ide.join("plugins").join("hindsight");
        assert_eq!(
            std::fs::read_to_string(plugin.join("daemon-path")).unwrap(),
            exe().to_string_lossy()
        );
        assert_eq!(
            connect_jetbrains(&dirs, Some(&jar), &exe()).unwrap(),
            Outcome::AlreadyConnected
        );
        std::fs::write(&jar, b"PK\x03\x04 two").unwrap();
        assert!(matches!(
            connect_jetbrains(&dirs, Some(&jar), &exe()).unwrap(),
            Outcome::Connected(_)
        ));
        assert_eq!(
            std::fs::read(plugin.join("lib/hindsight.jar")).unwrap(),
            b"PK\x03\x04 two"
        );
        assert!(matches!(
            disconnect_jetbrains(&dirs).unwrap(),
            Outcome::Disconnected(_)
        ));
        assert!(!plugin.exists());
        assert_eq!(disconnect_jetbrains(&dirs).unwrap(), Outcome::NotConnected);

        // A plugin of someone else's with the same name.
        let theirs = plugin.join("lib").join("hindsight.jar");
        std::fs::create_dir_all(theirs.parent().unwrap()).unwrap();
        std::fs::write(&theirs, "theirs").unwrap();
        let only = [ide.join("plugins")];
        assert!(matches!(
            connect_jetbrains(&only, Some(&jar), &exe()).unwrap(),
            Outcome::Skipped(_)
        ));
        assert_eq!(disconnect_jetbrains(&only).unwrap(), Outcome::NotConnected);
        assert_eq!(std::fs::read(&theirs).unwrap(), b"theirs");
        let _ = std::fs::remove_dir_all(&home);
    }
}
