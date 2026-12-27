//! Daemon configuration, data directory layout and the per-device credentials file.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const DEFAULT_PORT: u16 = 5292;
/// Where a new sign-in goes. The installer build bakes in the hosted server
/// (`HINDSIGHT_DEFAULT_SERVER_URL` at compile time, set by `scripts/build-installer.mjs`); a
/// plain `cargo build` talks to a server on this computer. `HINDSIGHT_SERVER_URL` overrides
/// either at run time. A computer already signed in keeps the server it signed in with.
pub const DEFAULT_SERVER_URL: &str = match option_env!("HINDSIGHT_DEFAULT_SERVER_URL") {
    Some(url) => url,
    None => "http://localhost:8080",
};

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    /// Local API port (always bound to 127.0.0.1).
    pub port: u16,
    pub server_url: String,
}

impl Config {
    /// Load from environment variables:
    /// `HINDSIGHT_DATA_DIR`, `HINDSIGHT_PORT`, `HINDSIGHT_SERVER_URL`.
    ///
    /// There is no attention-window setting: the server decides how time is credited.
    pub fn load() -> Result<Self> {
        let data_dir = match std::env::var_os("HINDSIGHT_DATA_DIR") {
            Some(p) => PathBuf::from(p),
            // A stand-in home never shares the real one's database.
            None => match stand_in_home() {
                Some(home) => home.join(".hindsight"),
                None => ProjectDirs::from("org", "hackclub", "hindsight")
                    .context("could not determine a home directory")?
                    .data_local_dir()
                    .to_path_buf(),
            },
        };
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("creating data dir {}", data_dir.display()))?;

        let port = env_parse("HINDSIGHT_PORT").unwrap_or(DEFAULT_PORT);
        let server_url = std::env::var("HINDSIGHT_SERVER_URL")
            .unwrap_or_else(|_| DEFAULT_SERVER_URL.to_string())
            .trim_end_matches('/')
            .to_string();

        Ok(Config {
            data_dir,
            port,
            server_url,
        })
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("hindsight.db")
    }
    pub fn token_path(&self) -> PathBuf {
        self.data_dir.join("local-token")
    }
    pub fn device_path(&self) -> PathBuf {
        self.data_dir.join("device.json")
    }
    /// Where the history of the people who used this computer before you is kept.
    pub fn previous_dir(&self) -> PathBuf {
        self.data_dir.join("previous")
    }
}

/// Your home folder. `HINDSIGHT_HOME` stands in for it, so a test build can `connect` to a
/// folder of its own: on Windows nothing else can, since the real one comes from the system
/// and not from `USERPROFILE`.
pub fn home_dir() -> Option<PathBuf> {
    stand_in_home().or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()))
}

fn stand_in_home() -> Option<PathBuf> {
    set_dir("HINDSIGHT_HOME")
}

fn set_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The folder a tool's own variable names (`CODEX_HOME`, `XDG_CONFIG_HOME`). With a stand-in
/// home they're ignored, since they'd lead back to your real files.
pub fn env_dir(name: &str) -> Option<PathBuf> {
    env_dir_with(stand_in_home().is_some(), set_dir(name))
}

fn env_dir_with(stand_in: bool, dir: Option<PathBuf>) -> Option<PathBuf> {
    dir.filter(|_| !stand_in)
}

/// `%APPDATA%` (Windows), where most apps keep their settings.
pub fn app_data(home: &Path) -> PathBuf {
    windows_dir("APPDATA", home, "Roaming")
}

/// `%LOCALAPPDATA%` (Windows).
pub fn local_app_data(home: &Path) -> PathBuf {
    windows_dir("LOCALAPPDATA", home, "Local")
}

fn windows_dir(var: &str, home: &Path, name: &str) -> PathBuf {
    env_dir(var).unwrap_or_else(|| home.join("AppData").join(name))
}

fn env_parse<T: std::str::FromStr>(key: &str) -> Option<T> {
    std::env::var(key).ok().and_then(|v| v.trim().parse().ok())
}

/// Credentials issued by the server after `hindsight-daemon login`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub server_url: String,
    pub api_key: String,
    pub device_id: Uuid,
    pub username: String,
    /// Missing in device files written before Slack IDs were shared.
    #[serde(default)]
    pub slack_id: Option<String>,
}

impl Device {
    pub fn load(cfg: &Config) -> Option<Device> {
        let raw = std::fs::read_to_string(cfg.device_path()).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save(&self, cfg: &Config) -> Result<()> {
        write_private(&cfg.device_path(), &serde_json::to_string_pretty(self)?)
    }
}

/// Read the local API token, creating a random one on first use.
pub fn load_or_create_token(cfg: &Config) -> Result<String> {
    let path = cfg.token_path();
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let t = existing.trim();
        if t.len() >= 32 {
            return Ok(t.to_string());
        }
    }
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    let token = hex::encode(bytes);
    write_private(&path, &token)?;
    Ok(token)
}

/// Create a folder only the current user can open (0700 on Unix).
pub fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(path)
    }
}

/// Write a file readable only by the current user (0600 on Unix).
pub fn write_private(path: &Path, contents: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("writing {}", path.display()))?;
        f.write_all(contents.as_bytes())?;
    }
    #[cfg(not(unix))]
    {
        // On Windows the data dir lives under the user's profile and inherits its ACLs.
        std::fs::write(path, contents).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cfg(name: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("hindsight-test-{name}-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        Config {
            data_dir: dir,
            port: DEFAULT_PORT,
            server_url: DEFAULT_SERVER_URL.into(),
        }
    }

    #[test]
    fn a_stand_in_home_ignores_the_tools_own_variables() {
        let real = Some(PathBuf::from("/home/me/.codex"));
        assert_eq!(env_dir_with(false, real.clone()), real);
        assert_eq!(env_dir_with(true, real), None);
    }

    #[test]
    fn token_is_created_once_and_reused() {
        let cfg = temp_cfg("token");
        let a = load_or_create_token(&cfg).unwrap();
        let b = load_or_create_token(&cfg).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    #[test]
    fn device_roundtrip() {
        let cfg = temp_cfg("device");
        assert!(Device::load(&cfg).is_none());
        let d = Device {
            server_url: "http://x".into(),
            api_key: "k".into(),
            device_id: Uuid::now_v7(),
            username: "u".into(),
            slack_id: None,
        };
        d.save(&cfg).unwrap();
        assert_eq!(Device::load(&cfg).unwrap().api_key, "k");
        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }
}
