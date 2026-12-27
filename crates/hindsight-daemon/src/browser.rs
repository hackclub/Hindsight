//! The browser extension's folder, for loading it by hand.
//!
//! The extension (`adapters/browser`) isn't in the Chrome Web Store, so you add it with the
//! browser's own "Load unpacked", which needs a folder that stays. This binary carries the
//! extension's files, and `POST /v1/browser-extension` writes them to the data directory and
//! says where they are. The browser reads them from there every time it starts, so a newer
//! daemon brings the folder up to date when it starts.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use serde::Serialize;

use crate::api::{ApiError, AppState};

const FOLDER: &str = "browser-extension";

macro_rules! files {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../../../adapters/browser/", $name)))),*]
    };
}

/// What the browser loads: everything in `adapters/browser` but its tests and README.
const FILES: &[(&str, &[u8])] = files![
    "manifest.json",
    "byte/dumb.png",
    "byte/happy.png",
    "byte/nerd.png",
    "byte/wave.png",
    "fonts/GEIST-LICENSE.txt",
    "fonts/geist-latin-wght-normal.woff2",
    "icons/32.png",
    "icons/128.png",
    "src/background.js",
    "src/page.js",
    "src/popup.css",
    "src/popup.html",
    "src/popup.js",
    "src/words.js",
];

pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join(FOLDER)
}

/// Write the files that are missing or from another version.
fn write(dir: &Path) -> Result<()> {
    for (name, contents) in FILES {
        let path = dir.join(name);
        if std::fs::read(&path).is_ok_and(|now| now == *contents) {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        // In one step, so the browser never loads half a file.
        let tmp = path.with_extension("hindsight-tmp");
        std::fs::write(&tmp, contents).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("replacing {}", path.display()))?;
    }
    Ok(())
}

/// Bring the folder up to date, if you ever asked for it.
pub fn refresh(data_dir: &Path) {
    let dir = folder(data_dir);
    if !dir.is_dir() {
        return;
    }
    if let Err(e) = write(&dir) {
        tracing::warn!("couldn't update the browser extension: {e:#}");
    }
}

/// Delete the folder; the browser drops the extension with it. False if there was none.
pub fn remove(dir: &Path) -> Result<bool> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("removing {}", dir.display())),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/browser-extension", post(post_folder))
}

#[derive(Serialize)]
struct Folder {
    path: String,
}

async fn post_folder(State(s): State<AppState>) -> Result<Json<Folder>, ApiError> {
    let dir = folder(&s.cfg.data_dir);
    write(&dir)?;
    Ok(Json(Folder {
        path: dir.to_string_lossy().into_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hindsight-browser-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn list(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                list(root, &path, out);
            } else {
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                out.push(name.replace('\\', "/"));
            }
        }
    }

    #[test]
    fn it_carries_every_file_of_the_extension() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters/browser");
        let mut there = Vec::new();
        list(&root, &root, &mut there);
        there.retain(|f| {
            !f.starts_with("test/")
                && !f.starts_with("node_modules/")
                && !matches!(f.as_str(), "README.md" | "package.json")
        });
        there.sort();
        let mut carried: Vec<_> = FILES.iter().map(|(name, _)| name.to_string()).collect();
        carried.sort();
        assert_eq!(carried, there);
    }

    #[test]
    fn the_folder_is_written_updated_and_removed() {
        let data = temp_dir();
        let dir = folder(&data);

        // Nobody asked for it: a start leaves the disk alone.
        refresh(&data);
        assert!(!dir.exists());

        write(&dir).unwrap();
        let mut there = Vec::new();
        list(&dir, &dir, &mut there);
        assert_eq!(there.len(), FILES.len(), "{there:?}");

        // One from an older version, and one gone missing.
        std::fs::write(dir.join("src/page.js"), "old").unwrap();
        std::fs::remove_file(dir.join("icons/32.png")).unwrap();
        refresh(&data);
        for (name, contents) in FILES {
            assert_eq!(std::fs::read(dir.join(name)).unwrap(), *contents, "{name}");
        }

        assert!(remove(&dir).unwrap());
        assert!(!dir.exists());
        assert!(!remove(&dir).unwrap());
        std::fs::remove_dir_all(&data).unwrap();
    }
}
