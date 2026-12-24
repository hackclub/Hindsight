//! `POST /v1/preview`: the Hindsight editor extension saying that the tab you're in is a
//! preview of a site (Live Preview, a local page in VS Code's browser), or no longer is, for
//! [`crate::testing`].
//!
//! Like [`crate::site`] for a browser: kept in memory, until the next one or for
//! [`FRESH_SECS`], and no activity by itself. Presence asks for it when an editor is the app
//! in front, and the time comes from the input the system saw there. It says nothing about
//! the page.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use hindsight_core::app;
use serde::Deserialize;

use crate::api::{AppState, PROJECT_LOOKBACK_MIN};
use crate::db::Db;
use crate::git;
use crate::testing::{Subject, What};

/// A preview not named again for this long is no longer open: the editor was closed. The
/// extension repeats it every 30 seconds.
const FRESH_SECS: u64 = 90;

/// A preview tab in front in an editor window.
#[derive(Debug, Clone)]
struct Tab {
    /// Tells the editor's windows apart, so one that lost the focus doesn't close the
    /// preview in the one that got it, whichever says so first.
    window: String,
    app: &'static str,
    project: Option<String>,
    at: Instant,
}

/// The preview open now, shared between the local API and presence.
#[derive(Clone, Default)]
pub struct Open(Arc<Mutex<Option<Tab>>>);

impl Open {
    fn tab(&self) -> std::sync::MutexGuard<'_, Option<Tab>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub fn in_front(app: &'static str, project: &str) -> Self {
        Open(Arc::new(Mutex::new(Some(Tab {
            window: String::new(),
            app,
            project: Some(project.into()),
            at: Instant::now(),
        }))))
    }

    /// The open preview as something to test, if it's in `app`, the one in front. In the
    /// project of its window, or the one you're working on.
    pub fn subject(
        &self,
        db: &Db,
        app: &str,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<Subject>> {
        let fresh = Duration::from_secs(FRESH_SECS);
        let tab = self.tab().clone();
        let Some(tab) = tab.filter(|t| t.app == app && t.at.elapsed() < fresh) else {
            return Ok(None);
        };
        let project = match tab.project {
            Some(p) => Some(p),
            None => db.recent_project(now - chrono::Duration::minutes(PROJECT_LOOKBACK_MIN))?,
        };
        Ok(project.map(|project| Subject {
            project,
            what: What::Preview,
        }))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    /// Whether the tab you're in is a preview.
    open: bool,
    /// Any name for the editor's window, the same each time.
    window: String,
    /// The editor, by its own name (VS Code's `env.appName`).
    app: String,
    /// The window's folder, to name the project. Never stored.
    workspace: Option<String>,
}

fn project(folder: &Path) -> Option<String> {
    match git::repo_root(folder) {
        Some(root) => git::main_repo(&root).name,
        None => Some(folder.file_name()?.to_string_lossy().into_owned()),
    }
}

pub async fn post(State(s): State<AppState>, Json(r): Json<Report>) -> StatusCode {
    // An editor presence doesn't know by name isn't in front as far as it can tell.
    let tab = app::from_name(&r.app).filter(|_| r.open).map(|app| Tab {
        app,
        project: r.workspace.as_deref().map(Path::new).and_then(project),
        window: r.window.clone(),
        at: Instant::now(),
    });
    let mut open = s.preview.tab();
    if tab.is_some() || open.as_ref().is_some_and(|t| t.window == r.window) {
        *open = tab;
    }
    StatusCode::NO_CONTENT
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{header, Request};
    use tower::ServiceExt;

    async fn say(state: &AppState, window: &str, open: bool, workspace: Option<&str>) {
        let body = serde_json::json!({
            "open": open, "window": window, "app": "Visual Studio Code", "workspace": workspace,
        });
        assert_eq!(post(state, true, &body).await, StatusCode::NO_CONTENT);
    }

    async fn post(state: &AppState, signed: bool, body: &serde_json::Value) -> StatusCode {
        let mut req = Request::builder()
            .method("POST")
            .uri("/v1/preview")
            .header(header::CONTENT_TYPE, "application/json");
        if signed {
            req = req.header(header::AUTHORIZATION, format!("Bearer {}", state.token));
        }
        crate::api::router(state.clone())
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap()
            .status()
    }

    fn project_in(state: &AppState, app: &str) -> Option<String> {
        let subject = state.preview.subject(&state.db, app, Utc::now()).unwrap();
        subject.map(|s| {
            assert_eq!(s.what, What::Preview);
            s.project
        })
    }

    #[tokio::test]
    async fn the_extension_says_a_preview_is_open() {
        let state = crate::api::project_attribution_tests::state();
        assert_eq!(project_in(&state, "VS Code"), None);
        say(&state, "a", true, Some("/nowhere/shop")).await;
        assert_eq!(project_in(&state, "VS Code").as_deref(), Some("shop"));
        // Another editor in front has nothing to do with it.
        assert_eq!(project_in(&state, "Cursor"), None);
        say(&state, "a", false, None).await;
        assert_eq!(project_in(&state, "VS Code"), None);
        // Nothing is an event by itself.
        assert_eq!(state.db.event_count().unwrap(), 0);
    }

    #[tokio::test]
    async fn a_window_only_closes_its_own_preview() {
        let state = crate::api::project_attribution_tests::state();
        say(&state, "a", true, Some("/nowhere/shop")).await;
        say(&state, "b", true, Some("/nowhere/game")).await;
        // The window you left says so after the one you came to.
        say(&state, "a", false, None).await;
        assert_eq!(project_in(&state, "VS Code").as_deref(), Some("game"));
    }

    #[tokio::test]
    async fn it_needs_the_token() {
        let state = crate::api::project_attribution_tests::state();
        let body = serde_json::json!({"open": true, "window": "a", "app": "Visual Studio Code"});
        assert_eq!(post(&state, false, &body).await, StatusCode::UNAUTHORIZED);
        assert_eq!(project_in(&state, "VS Code"), None);
    }
}
