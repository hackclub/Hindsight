//! The folders T3 Code runs agents from instead of their usual ones. An agent started there
//! never reads the hooks in your home, so `connect` puts them in these too.
//!
//! Seen in T3 Code's source (December 2026), under `~/.t3/userdata` (`dev` for a
//! development build, `$T3CODE_HOME` instead of `~/.t3`):
//!
//! * **Antigravity** always gets a folder of its own, `providers/antigravity/<hash>`, passed
//!   as `--gemini-dir`. T3 Code links your rules and MCP servers into it, but not your hooks.
//! * **Codex** and **Claude Code** use your own folder, unless an account in T3 Code's
//!   `settings.json` names another.
//! * **A second Codex account** gets a shadow of the shared folder, with links to everything
//!   but its sign-in. See [`Homes::codex_shadows`].

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::Value;

use super::{parse_settings, read_optional};
use crate::config;

/// Folders that are there, without duplicates.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Homes {
    /// Each stands in for `~/.gemini`.
    pub(crate) antigravity: Vec<PathBuf>,
    /// Each stands in for `~/.codex`.
    pub(crate) codex: Vec<PathBuf>,
    /// Stand-ins for `~/.codex` that T3 Code fills with links to the shared one, `hooks.json`
    /// included. On macOS and Linux a file of ours where it wants a link makes it refuse the
    /// account, so these are only for Windows, where it can't always link files and accepts
    /// one that's there.
    pub(crate) codex_shadows: Vec<PathBuf>,
    /// Each stands in for `~/.claude`.
    pub(crate) claude: Vec<PathBuf>,
    /// The tool (as `connect` names it) and why, for a list of its folders that's there but
    /// couldn't be read, so some may be missing above.
    pub(crate) unreadable: Vec<(&'static str, String)>,
    /// The same for a `settings.json`, which can name folders of [`IN_SETTINGS`].
    pub(crate) unreadable_settings: Vec<String>,
}

/// The tools whose folders T3 Code's settings can name.
const IN_SETTINGS: [&str; 2] = ["Claude Code", "Codex"];

impl Homes {
    /// Every folder that needs Codex's hooks on this system.
    pub(crate) fn codex_dirs(&self) -> impl Iterator<Item = &PathBuf> {
        let shadows = self.codex_shadows.iter().filter(|_| cfg!(windows));
        self.codex.iter().chain(shadows)
    }

    /// Why some of `tool`'s folders may have been missed, if they may. Unreadable settings
    /// don't matter for a tool that isn't `installed`.
    pub(crate) fn trouble(&self, tool: &str, installed: bool) -> Option<String> {
        let settings = self.unreadable_settings.iter();
        let settings = settings.filter(|_| installed && IN_SETTINGS.contains(&tool));
        let lists = self.unreadable.iter().filter(|(name, _)| *name == tool);
        let why: Vec<&str> = lists
            .map(|(_, why)| why)
            .chain(settings)
            .map(String::as_str)
            .collect();
        (!why.is_empty()).then(|| format!("T3 Code's folders: {}", why.join("; ")))
    }
}

pub(crate) fn homes(home: &Path) -> Homes {
    let base = config::env_dir("T3CODE_HOME")
        .and_then(|dir| absolute(&dir.to_string_lossy(), home))
        .unwrap_or_else(|| home.join(".t3"));
    homes_in(&base, home)
}

fn homes_in(base: &Path, home: &Path) -> Homes {
    let mut found = Homes::default();
    for state in ["userdata", "dev"].map(|name| base.join(name)) {
        let providers = state.join("providers");
        match folders(&providers.join("antigravity")) {
            Ok(dirs) => dirs
                .into_iter()
                .for_each(|dir| add(&mut found.antigravity, dir)),
            Err(e) => found
                .unreadable
                .push(("Antigravity agent", format!("{e:#}"))),
        }
        match folders(&providers.join("codex")) {
            Ok(dirs) => dirs
                .into_iter()
                .for_each(|dir| add(&mut found.codex_shadows, dir.join("shadow"))),
            Err(e) => found.unreadable.push(("Codex", format!("{e:#}"))),
        }
        let settings = read_settings(&state.join("settings.json")).unwrap_or_else(|e| {
            found.unreadable_settings.push(format!("{e:#}"));
            Value::Null
        });
        let accounts = settings["providerInstances"].as_object();
        for account in accounts.into_iter().flat_map(|all| all.values()) {
            let named = |key: &str| absolute(account["config"][key].as_str()?, home);
            match account["driver"].as_str() {
                Some("codex") => {
                    let dir = named("homePath").or_else(|| variable(account, "CODEX_HOME", home));
                    dir.into_iter().for_each(|dir| add(&mut found.codex, dir));
                    named("shadowHomePath")
                        .into_iter()
                        .for_each(|dir| add(&mut found.codex_shadows, dir));
                }
                Some("claudeAgent") => {
                    let dir =
                        named("homePath").or_else(|| variable(account, "CLAUDE_CONFIG_DIR", home));
                    dir.into_iter().for_each(|dir| add(&mut found.claude, dir));
                }
                _ => {}
            }
        }
    }
    found
}

/// A folder an account's own environment names. Nothing else in there is looked at: it can
/// hold API keys.
fn variable(account: &Value, name: &str, home: &Path) -> Option<PathBuf> {
    let set = account["environment"].as_array()?;
    let var = set.iter().find(|var| var["name"] == name)?;
    absolute(var["value"].as_str()?, home)
}

/// `path` with a leading `~` as T3 Code reads it; none if it's empty or relative.
fn absolute(path: &str, home: &Path) -> Option<PathBuf> {
    let path = path.trim();
    let path = if path == "~" {
        home.to_path_buf()
    } else if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        home.join(rest)
    } else {
        PathBuf::from(path)
    };
    path.is_absolute().then_some(path)
}

/// T3 Code's settings; null if it has none yet.
fn read_settings(path: &Path) -> Result<Value> {
    Ok(match read_optional(path)? {
        Some(raw) => Value::Object(parse_settings(&raw, path)?),
        None => Value::Null,
    })
}

/// The folders in `dir`, none if it isn't there.
fn folders(dir: &Path) -> Result<Vec<PathBuf>> {
    let listed = std::fs::read_dir(dir).and_then(|all| {
        all.map(|e| e.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()
    });
    let mut dirs = match listed {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        listed => listed.with_context(|| format!("reading {}", dir.display()))?,
    };
    dirs.retain(|path| path.is_dir());
    dirs.sort();
    Ok(dirs)
}

fn add(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if dir.is_dir() && !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::temp_dir;
    use super::*;

    #[test]
    fn finds_the_folders_t3_code_runs_agents_from() {
        let home = temp_dir("t3-homes");
        let base = home.join(".t3");
        assert_eq!(homes_in(&base, &home), Homes::default());

        let state = base.join("userdata");
        let agy = state.join("providers/antigravity/ac0a3d");
        let dev_agy = base.join("dev/providers/antigravity/ac0a3d");
        let shadow = state.join("providers/codex/codex_work/shadow");
        let (work, by_env) = (home.join("codex-work"), home.join("codex-env"));
        let own_shadow = home.join("codex-shadow");
        let claude = home.join("claude-work");
        for dir in [
            &agy,
            &dev_agy,
            &shadow,
            &work,
            &by_env,
            &own_shadow,
            &claude,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let settings = serde_json::json!({ "providerInstances": {
            "codex": { "driver": "codex", "config": { "homePath": "", "shadowHomePath": "" } },
            "codex_work": { "driver": "codex", "config": {
                "homePath": "~/codex-work", "shadowHomePath": "~/codex-shadow"
            } },
            "codex_env": { "driver": "codex", "environment": [
                { "name": "OPENAI_API_KEY", "sensitive": true },
                { "name": "CODEX_HOME", "value": by_env }
            ] },
            "claude_work": { "driver": "claudeAgent", "config": { "homePath": claude } },
            "claude_same": { "driver": "claudeAgent", "environment": [
                { "name": "CLAUDE_CONFIG_DIR", "value": "~/claude-work" }
            ] },
            "gone": { "driver": "claudeAgent", "config": { "homePath": "~/not-there" } },
            "relative": { "driver": "claudeAgent", "config": { "homePath": "claude-work" } },
            "cursor": { "driver": "cursor", "config": { "homePath": "~/codex-work" } }
        } });
        std::fs::write(state.join("settings.json"), settings.to_string()).unwrap();

        let found = homes_in(&base, &home);
        assert_eq!(found.antigravity, [agy.clone(), dev_agy.clone()]);
        assert_eq!(found.codex, [by_env, work]);
        assert_eq!(found.codex_shadows, [shadow.clone(), own_shadow]);
        assert_eq!(found.claude, [claude]);
        assert_eq!(found.trouble("Codex", true), None);

        // Settings that can't be read leave the folders T3 Code makes itself, and are told.
        std::fs::write(state.join("settings.json"), "{ nope").unwrap();
        let found = homes_in(&base, &home);
        assert_eq!(found.antigravity, [agy, dev_agy]);
        assert_eq!(found.codex_shadows, [shadow]);
        assert!(found.codex.is_empty() && found.claude.is_empty());
        for tool in IN_SETTINGS {
            assert!(found.trouble(tool, true).unwrap().contains("settings.json"));
            assert_eq!(found.trouble(tool, false), None);
        }
        assert_eq!(found.trouble("Antigravity agent", true), None);

        // So is a folder that can't be listed (here because it's a file).
        std::fs::remove_dir_all(state.join("providers/antigravity")).unwrap();
        std::fs::write(state.join("providers/antigravity"), "").unwrap();
        let found = homes_in(&base, &home);
        assert!(found.trouble("Antigravity agent", false).is_some());
        assert_eq!(found.trouble("Codex", false), None);
        let _ = std::fs::remove_dir_all(&home);
    }
}
