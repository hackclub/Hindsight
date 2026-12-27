//! `POST /v1/site`: the Hindsight browser extension saying which page of this computer's own
//! is open, for [`crate::testing`].
//!
//! The extension (`adapters/browser`) is only allowed to see pages on `localhost`, so it can
//! say nothing about the rest of your browsing: it sends such a page's port and path, or that
//! none is in front. Kept in memory, until the next one or for [`FRESH_SECS`]. It isn't
//! activity by itself. Presence asks for it when a browser is the app in front, and the time
//! comes from the input the system saw there.
//!
//! The extension can't read the token file, so this route goes without the token and takes
//! only requests from the extension itself: a browser puts the sender's own id in `Origin`,
//! and no page can put another there. All it can do is name a local page.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::api::{ApiError, AppState, PROJECT_LOOKBACK_MIN};
use crate::testing::{Subject, What};

/// The extension's ids: the one the `key` in `adapters/browser/manifest.json` fixes, for a
/// folder loaded by hand, and the one the Chrome Web Store gave its copy.
const EXTENSIONS: &[&str] = &[
    "jfebebnldikhpbiinmddcmffakfmfbgk",
    "nkdnjmhfkikhggffefagblfhabglcjpl",
];

/// A page not named again for this long is no longer open: the browser was closed. The
/// extension repeats it every 30 seconds.
const FRESH_SECS: u64 = 90;

/// When the extension last said something, in the key/value table.
pub const SEEN_KEY: &str = "browser_extension_seen";

/// How old that may get before it's written again.
const SEEN_EVERY_MIN: i64 = 10;

/// The browsers the extension runs in. While another app is in front, what it said doesn't
/// matter.
pub const BROWSERS: &[&str] = &[
    "chrome",
    "google chrome",
    "google-chrome",
    "google-chrome-stable",
    "google chrome for testing",
    "chromium",
    "chromium-browser",
    "msedge",
    "microsoft edge",
    "microsoft-edge",
    "brave",
    "brave browser",
    "brave-browser",
    "arc",
    "dia",
    "vivaldi",
    "vivaldi-stable",
    "opera",
    "opera_gx",
    "opera gx",
    "helium",
    "thorium",
];

/// The page open now, shared between the local API and presence.
#[derive(Clone, Default)]
pub struct Open(Arc<Mutex<Option<(String, Instant)>>>);

impl Open {
    fn set(&self, page: Option<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = page.map(|p| (p, Instant::now()));
    }

    /// Its port and path, if one is open.
    pub fn page(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(FRESH_SECS))
            .map(|(page, _)| page.clone())
    }
}

/// The open page as something to test: in the project you're working on, since a page
/// doesn't say which one it's from.
pub fn subject(
    db: &crate::db::Db,
    open: &Open,
    now: chrono::DateTime<Utc>,
) -> anyhow::Result<Option<Subject>> {
    let Some(page) = open.page() else {
        return Ok(None);
    };
    let project = db.recent_project(now - chrono::Duration::minutes(PROJECT_LOOKBACK_MIN))?;
    Ok(project.map(|project| Subject {
        project,
        what: What::Site(page),
    }))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/site", post(post_site))
}

/// A page on this computer, or nothing: another page, or no browser window in front.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SiteRequest {
    page: Option<Page>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    port: u16,
    path: String,
}

#[derive(Debug, Serialize)]
struct SiteResponse {
    /// The project testing the page counts for, if any.
    project: Option<String>,
}

fn from_extension(headers: &HeaderMap) -> bool {
    headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .and_then(|o| o.strip_prefix("chrome-extension://"))
        .is_some_and(|id| EXTENSIONS.contains(&id))
}

async fn post_site(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SiteRequest>,
) -> Result<Json<SiteResponse>, ApiError> {
    if !from_extension(&headers) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "only Hindsight's browser extension may say this".into(),
        ));
    }
    let now = Utc::now();
    let seen = s.db.kv_get_ms(SEEN_KEY)?;
    if seen.is_none_or(|t| (now - t).num_minutes().abs() >= SEEN_EVERY_MIN) {
        s.db.kv_set_ms(SEEN_KEY, now)?;
    }
    s.site.set(
        req.page
            .filter(|p| p.port != s.cfg.port)
            // What's after `?` can be anything, and says nothing about which page it is.
            .map(|p| {
                let path = p.path.split(['?', '#']).next().unwrap_or_default();
                format!("{}{path}", p.port)
            }),
    );
    let project = subject(&s.db, &s.site, now)?.map(|s| s.project);
    Ok(Json(SiteResponse { project }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use hindsight_core::{Event, EventKind, Source};
    use tower::ServiceExt;

    async fn post(state: &AppState, origin: Option<&str>, body: &str) -> (StatusCode, String) {
        let mut req = Request::builder()
            .method("POST")
            .uri("/v1/site")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(o) = origin {
            req = req.header(header::ORIGIN, o);
        }
        let res = crate::api::router(state.clone())
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let body = axum::body::to_bytes(res.into_body(), 10_000).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn the_extension_names_the_open_page() {
        let state = crate::api::project_attribution_tests::state();
        let us = format!("chrome-extension://{}", EXTENSIONS[0]);
        let page = r#"{"page":{"port":5173,"path":"/about?token=1"}}"#;

        // No project yet, so it wouldn't count for anything.
        let (status, body) = post(&state, Some(&us), page).await;
        assert_eq!(
            (status, body.as_str()),
            (StatusCode::OK, r#"{"project":null}"#)
        );
        assert_eq!(subject(&state.db, &state.site, Utc::now()).unwrap(), None);

        let prompt = Event::new(Utc::now(), Source::ClaudeCode, EventKind::PromptSubmitted)
            .with_project(Some("shop".into()));
        state.db.insert_event(&prompt).unwrap();
        let (_, body) = post(&state, Some(&us), page).await;
        assert_eq!(body, r#"{"project":"shop"}"#);
        assert_eq!(
            subject(&state.db, &state.site, Utc::now()).unwrap(),
            Some(Subject {
                project: "shop".into(),
                what: What::Site("5173/about".into())
            })
        );
        assert!(state.db.kv_get_ms(SEEN_KEY).unwrap().is_some());

        // Another page, or another app.
        post(&state, Some(&us), r#"{"page":null}"#).await;
        assert_eq!(state.site.page(), None);
        // Nothing is an event by itself.
        assert_eq!(state.db.event_count().unwrap(), 1);
    }

    #[tokio::test]
    async fn the_copy_from_the_store_is_answered_too() {
        let state = crate::api::project_attribution_tests::state();
        let store = "chrome-extension://nkdnjmhfkikhggffefagblfhabglcjpl";
        let page = r#"{"page":{"port":5173,"path":"/about"}}"#;
        assert_eq!(post(&state, Some(store), page).await.0, StatusCode::OK);
        assert_eq!(state.site.page().as_deref(), Some("5173/about"));
    }

    #[tokio::test]
    async fn nobody_else_does() {
        let state = crate::api::project_attribution_tests::state();
        let page = r#"{"page":{"port":5173,"path":"/"}}"#;
        for origin in [
            None,
            Some("http://localhost:5173"),
            Some("https://example.com"),
            Some("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ] {
            let (status, _) = post(&state, origin, page).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{origin:?}");
        }
        assert_eq!(state.site.page(), None);
    }

    #[tokio::test]
    async fn hindsights_own_port_is_not_a_site() {
        let state = crate::api::project_attribution_tests::state();
        let us = format!("chrome-extension://{}", EXTENSIONS[0]);
        let own = format!(r#"{{"page":{{"port":{},"path":"/"}}}}"#, state.cfg.port);
        assert_eq!(post(&state, Some(&us), &own).await.0, StatusCode::OK);
        assert_eq!(state.site.page(), None);
    }
}
