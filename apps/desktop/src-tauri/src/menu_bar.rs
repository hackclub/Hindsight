//! The macOS menu bar icon: Hindsight's own colors, or a one-color shape the system tints like
//! the icons around it. The shapes are drawn in `static/menu-bar/*.svg`, which Settings shows.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::image::Image;
use tauri::{include_image, AppHandle};

/// Mirrors `MenuBarIcon` in `src/lib/api.ts`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MenuBarIcon {
    #[default]
    Body,
    Solid,
    Outline,
    Color,
}

impl MenuBarIcon {
    /// The picture, and whether the system tints it.
    pub fn image(self, app: &AppHandle) -> Option<(Image<'static>, bool)> {
        match self {
            Self::Solid => Some((include_image!("icons/menu-bar/solid.png"), true)),
            Self::Outline => Some((include_image!("icons/menu-bar/outline.png"), true)),
            Self::Body => Some((include_image!("icons/menu-bar/body.png"), true)),
            Self::Color => app
                .default_window_icon()
                .map(|i| (i.clone().to_owned(), false)),
        }
    }
}

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("menu-bar-icon.json")
}

pub fn load(data_dir: &Path) -> MenuBarIcon {
    std::fs::read(file(data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save(data_dir: &Path, icon: MenuBarIcon) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    std::fs::write(file(data_dir), serde_json::to_vec(&icon)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_is_kept() {
        let dir = std::env::temp_dir().join(format!("hs-menu-bar-{}", std::process::id()));
        assert_eq!(load(&dir), MenuBarIcon::Body);
        save(&dir, MenuBarIcon::Outline).unwrap();
        assert_eq!(load(&dir), MenuBarIcon::Outline);
        std::fs::write(file(&dir), "\"unknown\"").unwrap();
        assert_eq!(load(&dir), MenuBarIcon::Body);
        let _ = std::fs::remove_dir_all(dir);
    }
}
