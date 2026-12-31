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
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::api::{ApiError, AppState, PROJECT_LOOKBACK_MIN};
use crate::testing::{Subject, What};

/// The extension's ids in Chromium browsers: the one the `key` in
/// `adapters/browser/manifest.json` fixes, for a folder loaded by hand, and the one the Chrome
/// Web Store gave its copy.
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
    "firefox",
    "firefox-esr",
    "firefox-beta",
    "firefox developer edition",
    "firefox-developer-edition",
    "firefox nightly",
    "firefox-nightly",
    "zen",
    "zen browser",
    "zen-browser",
    "zen-beta",
    "zen twilight",
    "zen-twilight",
    "librewolf",
    "librewolf-community",
    "waterfox",
    "floorp",
];

/// The page open now, shared between the local API and presence, and the browser that named
/// it. Only that one can say it's gone: when you go from one browser to another, the one you
/// left may say "none" after the other named its page.
#[derive(Clone, Default)]
pub struct Open(Arc<Mutex<Option<(Sender, String, Instant)>>>);

/// Which browser says it: the extension's `Origin` there, and the `User-Agent`, since
/// Chromium browsers share the first.
type Sender = (HeaderValue, Option<HeaderValue>);

impl Open {
    fn set(&self, from: Sender, page: Option<String>) {
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match page {
            Some(page) => *open = Some((from, page, Instant::now())),
            None if open.as_ref().is_some_and(|(whose, ..)| *whose == from) => *open = None,
            None => {}
        }
    }

    /// Its port and path, if one is open.
    pub fn page(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|(.., at)| at.elapsed() < Duration::from_secs(FRESH_SECS))
            .map(|(_, page, _)| page.clone())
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

/// Firefox, and the browsers made from it, give an extension another id on every computer, so
/// there it can be any extension. It has to be one you allowed to reach 127.0.0.1: for others
/// the browser asks us first (CORS), and we don't answer.
fn extension(headers: &HeaderMap) -> Option<Sender> {
    let origin = headers.get(header::ORIGIN)?;
    let name = origin.to_str().ok()?;
    let ours = match name.strip_prefix("moz-extension://") {
        Some(id) => uuid::Uuid::try_parse(id).is_ok(),
        None => name
            .strip_prefix("chrome-extension://")
            .is_some_and(|id| EXTENSIONS.contains(&id)),
    };
    ours.then(|| (origin.clone(), headers.get(header::USER_AGENT).cloned()))
}

async fn post_site(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SiteRequest>,
) -> Result<Json<SiteResponse>, ApiError> {
    let Some(from) = extension(&headers) else {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "only Hindsight's browser extension may say this".into(),
        ));
    };
    let now = Utc::now();
    let seen = s.db.kv_get_ms(SEEN_KEY)?;
    if seen.is_none_or(|t| (now - t).num_minutes().abs() >= SEEN_EVERY_MIN) {
        s.db.kv_set_ms(SEEN_KEY, now)?;
    }
    s.site.set(
        from,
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
        post_as(state, origin, "Browser/1.0", body).await
    }

    async fn post_as(
        state: &AppState,
        origin: Option<&str>,
        agent: &str,
        body: &str,
    ) -> (StatusCode, String) {
        let mut req = Request::builder()
            .method("POST")
            .uri("/v1/site")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::USER_AGENT, agent);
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
    async fn firefoxs_copy_is_answered_whatever_its_id() {
        let state = crate::api::project_attribution_tests::state();
        let page = r#"{"page":{"port":5173,"path":"/about"}}"#;
        let firefox = "moz-extension://d907d539-8e51-4226-9d0a-f32f1229200c";
        assert_eq!(post(&state, Some(firefox), page).await.0, StatusCode::OK);
        assert_eq!(state.site.page().as_deref(), Some("5173/about"));
    }

    #[tokio::test]
    async fn the_browser_you_left_doesnt_take_the_others_page_away() {
        let state = crate::api::project_attribution_tests::state();
        let none = r#"{"page":null}"#;
        let page = |path: &str| format!(r#"{{"page":{{"port":5173,"path":"{path}"}}}}"#);
        let firefox = "moz-extension://d907d539-8e51-4226-9d0a-f32f1229200c";
        let zen = "moz-extension://8340163a-dd7e-4060-bd7f-3ba27210f71d";
        let store = format!("chrome-extension://{}", EXTENSIONS[1]);
        for ((left, left_agent), (now, now_agent)) in [
            ((firefox, "Firefox"), (zen, "Firefox")),
            ((store.as_str(), "Chrome"), (store.as_str(), "Chrome Edg")),
        ] {
            post_as(&state, Some(left), left_agent, &page("/left")).await;
            post_as(&state, Some(now), now_agent, &page("/now")).await;
            assert_eq!(state.site.page().as_deref(), Some("5173/now"));
            post_as(&state, Some(left), left_agent, none).await;
            assert_eq!(state.site.page().as_deref(), Some("5173/now"));
            // Another site there: the page left open in the first one isn't in front either.
            post_as(&state, Some(left), left_agent, &page("/left")).await;
            post_as(&state, Some(now), now_agent, &page("/now")).await;
            post_as(&state, Some(now), now_agent, none).await;
            assert_eq!(state.site.page(), None);
        }
    }

    /// What keeps out a Firefox extension that may not reach 127.0.0.1: the browser asks first,
    /// and gets no permission.
    #[tokio::test]
    async fn no_other_origin_is_given_permission() {
        let state = crate::api::project_attribution_tests::state();
        let req = Request::builder()
            .method("OPTIONS")
            .uri("/v1/site")
            .header(
                header::ORIGIN,
                "moz-extension://d907d539-8e51-4226-9d0a-f32f1229200c",
            )
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "content-type")
            .body(Body::empty())
            .unwrap();
        let res = crate::api::router(state).oneshot(req).await.unwrap();
        assert!(!res.status().is_success(), "{}", res.status());
        assert!(!res
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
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
            Some("moz-extension://"),
            Some("https://d907d539-8e51-4226-9d0a-f32f1229200c"),
            Some("null"),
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
