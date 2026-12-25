//! The website's dashboard, drawn on the server: the desktop app's pages for whoever is signed
//! in with Hack Club, each at its own address.
//!
//! - `/dashboard` Home
//! - `/today`, `/projects`, `/projects/{name}`, `/usage`, `/leaderboard`, `/recaps`,
//!   `/snapshots`, `/settings`
//!
//! Signed out, every page sends you to sign in and back. `/` is the landing page for everyone; it
//! links here when you're signed in. Days are the viewer's own:
//! the page keeps their browser's time zone in the `hs_tz` cookie (a line of script in the page
//! head sets it, and reloads once when it changes), and UTC stands in until it has.

mod leaderboard;
mod model;
mod settings;
mod text;
mod usage;
mod views;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use chrono::Utc;
use chrono_tz::Tz;
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::OptionalSession;
use crate::error::AppResult;
use crate::leaderboard as board;
use crate::profile::Profile;
use crate::state::AppState;
use model::{Model, Range, Unit, SPAN_DAYS};
use text::{add_days, midnight};
pub use text::{esc, url_part};
use views::{Sort, Viewer};

/// The cookie holding the viewer's IANA time zone.
const TZ_COOKIE: &str = "hs_tz";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Home,
    Today,
    Projects,
    Usage,
    Leaderboard,
    Recaps,
    Snapshots,
    Settings,
}

impl Tab {
    /// Each tab's path, name and icon, as the desktop app's sidebar draws them.
    const NAV: [(Tab, &'static str, &'static str, &'static str); 7] = [
        (Tab::Home, "/dashboard", "Home", ICON_HOME),
        (Tab::Today, "/today", "Today", ICON_TODAY),
        (Tab::Projects, "/projects", "Projects", ICON_PROJECTS),
        (Tab::Usage, "/usage", "Usage", ICON_USAGE),
        (
            Tab::Leaderboard,
            "/leaderboard",
            "Leaderboard",
            ICON_LEADERBOARD,
        ),
        (Tab::Recaps, "/recaps", "Recaps", ICON_RECAPS),
        (Tab::Snapshots, "/snapshots", "Snapshots", ICON_SNAPSHOTS),
    ];

    fn title(self) -> &'static str {
        match self {
            Tab::Home => "Home",
            Tab::Today => "Today",
            Tab::Projects => "Projects",
            Tab::Usage => "Usage",
            Tab::Leaderboard => "Leaderboard",
            Tab::Recaps => "Recaps",
            Tab::Snapshots => "Snapshots",
            Tab::Settings => "Settings",
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct PageQuery {
    range: Option<String>,
    sort: Option<String>,
    q: Option<String>,
    unit: Option<String>,
    back: Option<i64>,
    view: Option<String>,
    project: Option<String>,
    /// Settings → OAuth apps: `new`, or an app's id for its own page.
    app: Option<String>,
    /// `rows`: only the project table, for the live search.
    part: Option<String>,
    /// Usage: `off` leaves cache reads and writes out of the token counts.
    cache: Option<String>,
    /// Leaderboard: `tokens` ranks by tokens; else by time.
    by: Option<String>,
    /// Leaderboard: which page of the list, from 1.
    page: Option<String>,
    /// The Settings tab: `appearance`, `setup`, `connections` or `privacy`; else Profile.
    tab: Option<String>,
}

/// The viewer's zone from the cookie, if it names one both we and Postgres know.
async fn zone(pool: &sqlx::PgPool, headers: &HeaderMap) -> Tz {
    let named = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == TZ_COOKIE)
        .map(|(_, v)| v.replace("%2F", "/").replace("%2f", "/"));
    let Some(name) = named else { return Tz::UTC };
    let Ok(tz) = name.parse::<Tz>() else {
        return Tz::UTC;
    };
    let known: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)")
            .bind(tz.name())
            .fetch_one(pool)
            .await
            .unwrap_or(false);
    if known {
        tz
    } else {
        Tz::UTC
    }
}

/// The signed-in user, if their account still exists.
async fn signed_in(s: &AppState, session: Option<Uuid>) -> AppResult<Option<Uuid>> {
    let Some(id) = session else { return Ok(None) };
    let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE id = $1)")
        .bind(id)
        .fetch_one(&s.pool)
        .await?;
    Ok(exists.then_some(id))
}

/// How many days of rollups a page needs: Today only its own (and yesterday's, for Byte), the
/// leaderboard hardly any: it draws other numbers.
fn rollup_days(tab: Tab) -> Option<i64> {
    match tab {
        Tab::Settings => None,
        Tab::Leaderboard => Some(1),
        Tab::Today => Some(2),
        _ => Some(SPAN_DAYS),
    }
}

/// The zone to draw days in: the one chosen in Settings, else the browser's.
async fn day_zone(s: &AppState, profile: &Profile, headers: &HeaderMap) -> Tz {
    match profile
        .timezone
        .as_deref()
        .and_then(|z| z.parse::<Tz>().ok())
    {
        Some(tz) => tz,
        None => zone(&s.pool, headers).await,
    }
}

async fn load(
    s: &AppState,
    user_id: Uuid,
    profile: Profile,
    tz: Tz,
    tab: Tab,
) -> AppResult<(Viewer, Option<Model>)> {
    let now = Utc::now().with_timezone(&tz);
    let today = now.date_naive();
    let range = |days: i64| {
        (
            midnight(tz, add_days(today, 1 - days)).with_timezone(&Utc),
            midnight(tz, add_days(today, 1)).with_timezone(&Utc),
        )
    };
    let (start, end) = range(SPAN_DAYS);
    // The model, and the streak for the flame beside the name.
    let data = async {
        if tab == Tab::Settings {
            // Settings draws no dashboard, but the flame still needs the days. Without them it
            // leaves the flame out; Settings never fails over it.
            let streak = crate::history::load(&s.pool, user_id, tz.name(), start, end)
                .await
                .inspect_err(|e| tracing::warn!("sidebar streak failed: {e:?}"))
                .ok()
                .map(|h| model::streaks(&model::build(tz, today, &h, None, Vec::new())).current);
            return Ok((None, streak));
        }
        let history = crate::history::load(&s.pool, user_id, tz.name(), start, end);
        let rollups = async {
            let (rs, re) = range(rollup_days(tab).unwrap_or(1));
            crate::rollups::load(s, user_id, None, tz.name(), rs, re).await
        };
        let pictures = async {
            if tab == Tab::Snapshots {
                crate::snapshots::pictures(&s.pool, user_id).await
            } else {
                Ok(Vec::new())
            }
        };
        let (history, rollups, pictures) = tokio::join!(history, rollups, pictures);
        let rollups = rollups
            .inspect_err(|e| tracing::warn!("dashboard rollups failed: {e:?}"))
            .ok();
        let m = model::build(
            tz,
            today,
            &history?,
            rollups.as_ref(),
            pictures.unwrap_or_default(),
        );
        let streak = model::streaks(&m).current;
        AppResult::Ok((Some(m), Some(streak)))
    };
    let data = data.await;
    let mut viewer = Viewer::new(profile, now, admin_url(s, user_id).await?);
    let (m, streak) = data?;
    viewer.streak = streak;
    Ok((viewer, m))
}

/// The admin panel's address when `user_id` is an admin. Only the link: the panel checks its
/// own list on every request.
async fn admin_url(s: &AppState, user_id: Uuid) -> AppResult<Option<String>> {
    if s.cfg.admin_hca_ids.is_empty() {
        return Ok(None);
    }
    let hca_id: String = sqlx::query_scalar("SELECT hca_id FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&s.pool)
        .await?;
    Ok(s.cfg
        .admin_hca_ids
        .contains(&hca_id)
        .then(|| s.cfg.admin_url.clone()))
}

/// Whether the review panel suspended the account. Only these pages tell its owner; the app
/// isn't told (`GET /api/v1/me` leaves it out).
async fn is_held(s: &AppState, user_id: Uuid) -> AppResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT held_at IS NOT NULL FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&s.pool)
            .await?,
    )
}

/// Above every page of a suspended account.
fn held_banner() -> String {
    format!(
        r#"<div class="ds-oauth-warn" role="note">{}<p><strong>Your account has been suspended for fraud.</strong> Your profile is hidden and you’re off the leaderboard.</p></div>"#,
        crate::oauth::ICON_WARN
    )
}

fn html(status: StatusCode, body: String) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            // Someone's own hours: never kept by a shared cache, never shown from a stale copy.
            (header::CACHE_CONTROL, "private, no-store"),
            (header::VARY, "Cookie"),
        ],
        body,
    )
        .into_response()
}

/// Sends a signed-out visitor to sign in, and back to `uri` after.
fn sign_in(uri: &Uri) -> Response {
    let back = uri.path_and_query().map_or("/", |p| p.as_str());
    Redirect::to(&format!("/auth/login?return_to={}", text::url_part(back))).into_response()
}

/// Draws `tab` for the signed-in user; `None` when nobody is signed in.
async fn page(
    s: &AppState,
    session: Option<Uuid>,
    headers: &HeaderMap,
    tab: Tab,
    title: Option<&str>,
    open: settings::Open,
    draw: impl FnOnce(&Model, &Viewer) -> String,
) -> AppResult<Option<Response>> {
    let Some(user_id) = signed_in(s, session).await? else {
        return Ok(None);
    };
    let profile = crate::profile::load(s, user_id).await?;
    let held = is_held(s, user_id).await?;
    let tz = day_zone(s, &profile, headers).await;
    let mut data = settings::SettingsData::default();
    if tab == Tab::Settings {
        data.devices = crate::profile::device_list(&s.pool, user_id, None).await?;
        if open.tab == settings::SettingsTab::Keys {
            data.keys = crate::apikeys::list_for(&s.pool, user_id).await?;
        }
        if open.tab == settings::SettingsTab::Apps {
            data.apps = crate::oauth::apps_of(&s.pool, user_id).await?;
        }
        if open.tab == settings::SettingsTab::Connections {
            data.grants = crate::oauth::grants_of(&s.pool, user_id).await?;
        }
    }
    let (status, mut viewer, body) = match load(s, user_id, profile.clone(), tz, tab).await {
        Ok((viewer, Some(m))) => {
            // The leaderboard is about everyone, so it's worth a look before your first hour.
            let body = if m.is_empty() && !matches!(tab, Tab::Settings | Tab::Leaderboard) {
                views::start(&m, &viewer)
            } else {
                draw(&m, &viewer)
            };
            (StatusCode::OK, viewer, body)
        }
        Ok((viewer, None)) => {
            let body = settings::page(&viewer, &data, open);
            (StatusCode::OK, viewer, body)
        }
        Err(e) => {
            tracing::warn!("dashboard page failed: {e:?}");
            let viewer = Viewer::new(
                profile,
                Utc::now().with_timezone(&tz),
                admin_url(s, user_id).await.ok().flatten(),
            );
            (StatusCode::SERVICE_UNAVAILABLE, viewer, views::trouble())
        }
    };
    viewer.held = held;
    Ok(Some(html(
        status,
        shell(tab, title.unwrap_or(tab.title()), &viewer, &body),
    )))
}

/// The document around a page: the head, the sidebar with the app's tabs, the page itself.
fn shell(tab: Tab, title: &str, v: &Viewer, body: &str) -> String {
    let mut nav = String::new();
    for (t, href, label, icon) in Tab::NAV {
        nav.push_str(&format!(
            r#"<a href="{href}"{}>{icon}{label}</a>"#,
            if t == tab {
                r#" aria-current="page""#
            } else {
                ""
            }
        ));
    }
    if let Some(href) = &v.admin_url {
        nav.push_str(&format!(
            r#"<span class="ds-nav__rule" aria-hidden="true"></span><a href="{}">{ICON_ADMIN}Admin</a>"#,
            esc(href)
        ));
    }
    let same = v.name == v.username;
    let held = if v.held { held_banner() } else { String::new() };
    let system_css = crate::site::versioned("assets/system.css");
    let dashboard_css = crate::site::versioned("assets/dashboard.css");
    let dashboard_js = crate::site::versioned("assets/dashboard.js");
    format!(
        r##"<!doctype html>
<html lang="en" data-type="software" data-radius="soft" data-buttons="solid">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>{} · Hindsight</title>
<meta name="robots" content="noindex">
<link rel="icon" href="/img/byte-wave.png" type="image/png">
<meta name="theme-color" content="#ffffff">
<script>{TZ_SCRIPT}</script>
<script>{THEME_SCRIPT}</script>
<link rel="preconnect" href="https://fonts.googleapis.com">
<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
<link href="https://fonts.googleapis.com/css2?family=Geist:wght@400..700&family=Geist+Mono:wght@400..500&display=swap" rel="stylesheet">
<link rel="stylesheet" href="{system_css}">
<style>
:root {{
  --p-bg: #ffffff; --p-surface: #f4f4f4; --p-ink: #111111; --p-muted: #6b6b6b;
  --p-accent: #1a4be0; --p-accent-ink: #ffffff; --p-action: #1a4be0; --p-action-ink: #ffffff;
  --font-display: "Geist", system-ui, sans-serif;
  --font-text: "Geist", system-ui, sans-serif;
  --font-mono: "Geist Mono", ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace;
  --display-weight: 500;
}}
</style>
<link rel="stylesheet" href="{dashboard_css}">
<script type="module" src="{dashboard_js}"></script>
</head>
<body>
<div class="dash">
  <aside class="ds-side-col">
    <div class="ds-side">
      <a class="ds-brand" href="/dashboard"><img src="/img/byte-wave.png" alt="" width="38" height="36"><span>Hindsight</span></a>
      <nav class="ds-nav" aria-label="Dashboard">{nav}</nav>
      <div class="ds-profile">
        {}
        <span class="ds-who"><span class="ds-who__row"><span class="ds-who__name">{}</span>{}</span>{}</span>
        <a class="ds-gear" href="/settings" aria-label="Settings"{}>{ICON_SETTINGS}</a>
      </div>
    </div>
  </aside>
  <main class="ds-main" aria-label="Your hours">
    <div class="ds-content">{held}{body}</div>
  </main>
</div>
</body>
</html>
"##,
        esc(title),
        views::avatar(v, false),
        esc(&v.name),
        v.streak.map(streak_chip).unwrap_or_default(),
        if same {
            String::new()
        } else {
            format!(r#"<span class="ds-who__sub">@{}</span>"#, esc(&v.username))
        },
        if tab == Tab::Settings {
            r#" aria-current="page""#
        } else {
            ""
        },
    )
}

/// The streak's flames, Ember, Flame, Fire, Blaze and Inferno: each keeps the one before and
/// adds a tongue or a hot core. One path each, drawn on a 64 box, filled with the text colour;
/// the last two's cores are holes. The same five as the desktop app
/// (apps/desktop/src/lib/components/StreakFlame.svelte).
///
/// Each comes with its own bounds on that box (x, y, width, height), and the svg is cut to
/// them, so a flame centres on the name beside it. A small flame drawn in the full box would
/// sit low in it, under a band of empty space.
const FLAMES: [(&str, [f64; 4]); 5] = [
    ("M28.35 21.83C38.22 25.23 45.46 41.27 45.02 49.63A13.04 13.04 0 1 1 19.03 47.59C20.05 37.83 31.9 31.08 28.35 21.83Z", [18.95, 21.83, 26.09, 40.19]),
    ("M26.78 6.17C37.31 9.19 41.36 21.19 38.78 29.13C41.13 26.33 45.27 27.03 45.57 22.87C49 29.32 51.05 38.57 50.76 44.2A18.78 18.78 0 1 1 13.32 41.26C14.76 27.53 31.06 17.94 26.78 6.17Z", [13.23, 6.17, 37.56, 55.64]),
    ("M27.83 4.09C37.71 7.1 42.39 19.89 40.35 28.09C42.66 25.12 46.17 24.47 46.61 20.26C49.91 27.01 51.96 39.67 50.38 47.12A18.78 18.78 0 0 1 13.62 47.12C11.51 37.13 18.43 29.69 16.87 22.35C20.47 25.36 21.29 26.15 23.65 29.65C22.77 21.24 31.36 13.79 27.83 4.09Z", [13.21, 4.09, 37.72, 57.96]),
    ("M27.83 3.04C38.25 6.24 43.03 18.9 40.87 27.57C43.31 24.45 46.66 23.13 47.13 18.7C50.61 25.82 52.13 40.13 50.23 47.76A18.78 18.78 0 0 1 13.77 47.76C11.32 37.91 17.47 28.54 15.83 20.78C19.62 23.97 20.64 25.44 23.13 29.13C22.2 20.26 31.55 13.29 27.83 3.04ZM29.88 31.92C35.6 33.89 39.81 43.2 39.55 48.05A7.57 7.57 0 1 1 24.48 46.86C25.07 41.2 31.94 37.28 29.88 31.92Z", [13.18, 3.04, 37.88, 58.99]),
    ("M27.83 2C38.8 5.36 44.19 17.93 41.91 27.04C44.48 23.76 48.21 21.81 48.7 17.13C52.36 24.63 52.7 40.53 50.55 48.02A19.3 19.3 0 0 1 13.45 48.02C10.54 37.87 16.51 27.39 14.78 19.22C18.78 22.57 19.98 24.72 22.61 28.61C21.63 19.27 31.75 12.79 27.83 2ZM29.55 29.51C34.49 30.93 36.4 36.56 35.18 40.3C36.29 38.97 38.24 39.3 38.38 37.35C39.98 40.38 40.95 44.73 40.82 47.37A8.83 8.83 0 1 1 23.22 45.99C23.9 39.53 31.56 35.03 29.55 29.51Z", [12.63, 2.0, 39.26, 60.0]),
];

/// Which flame a run of `days` gets: the Ember from 3 days, the Flame from 7, Fire from 14,
/// Blaze from 30 and the Inferno from 90. Under 3 it's the Ember, unlit (`flame_lit`).
fn flame_tier(days: u64) -> usize {
    match days {
        90.. => 4,
        30.. => 3,
        14.. => 2,
        7.. => 1,
        _ => 0,
    }
}

/// The flame lights at 3 days in a row. Under that it's the Ember in grey: there, but not lit.
fn flame_lit(days: u64) -> bool {
    days >= 3
}

/// The flame for a run of `days`, cut to its own outline. `size` is the whole 64 box in px, so
/// every flame keeps the same scale at one size. Hidden from screen readers: whatever holds it
/// says the count.
fn flame_svg(days: u64, size: f64) -> String {
    let (d, [x, y, w, h]) = FLAMES[flame_tier(days)];
    // To a hundredth of a pixel, so the page doesn't carry float noise like 19.567500000000003.
    let px = |v: f64| (v * size / 64.0 * 100.0).round() / 100.0;
    format!(
        r#"<svg viewBox="{x} {y} {w} {h}" width="{}" height="{}" fill="currentColor" aria-hidden="true"><path fill-rule="evenodd" d="{d}"/></svg>"#,
        px(w),
        px(h),
    )
}

/// Habits' flame, before the streak's number: 48px for the whole box, so the Inferno stands
/// about as tall as the 64px number's digits. Unlit under 3 days, as beside the name.
fn habits_flame(days: u64) -> String {
    format!(
        r#"<span class="ds-streak__flame{}">{}</span>"#,
        if !flame_lit(days) {
            " ds-streak__flame--out"
        } else {
            ""
        },
        flame_svg(days, 48.0),
    )
}

/// The flame beside your name. The flame alone: with the count too, even a short name gets cut
/// off there; the count is on hover and in Habits. Under 3 days the Ember stays, unlit.
fn streak_chip(days: u64) -> String {
    let label = format!("{days} day{} in a row", if days == 1 { "" } else { "s" });
    // 16px for the whole 64 box, as the app draws it.
    format!(
        r#"<span class="ds-who__streak{}" role="img" aria-label="{label}" title="{label}">{}</span>"#,
        if !flame_lit(days) {
            " ds-who__streak--out"
        } else {
            ""
        },
        flame_svg(days, 16.0),
    )
}

/// The admin link's mark: a person with a star (Lucide's `user-star`), for the review panel.
// The tabs' icons, left of their names: Lucide's house, calendar-days, folder-git-2,
// chart-column-big, trophy, scroll-text and camera (lucide.dev, v1.82.0, ISC licence), the same as the desktop app's sidebar.
const ICON_HOME: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8"/><path d="M3 10a2 2 0 0 1 .709-1.528l7-6a2 2 0 0 1 2.582 0l7 6A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>"#;
pub const ICON_TODAY: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2v3"/><path d="M16 2v3"/><rect x="3" y="3" width="18" height="18" rx="2"/><path d="M3 9h18"/><path d="M8 13h.01"/><path d="M12 13h.01"/><path d="M16 13h.01"/><path d="M8 17h.01"/><path d="M12 17h.01"/><path d="M16 17h.01"/></svg>"#;
pub const ICON_PROJECTS: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 19a5 5 0 0 1-5-5v8"/><path d="M9 20H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v5"/><circle cx="13" cy="12" r="2"/><circle cx="20" cy="19" r="2"/></svg>"#;
const ICON_USAGE: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 13H7"/><path d="M19 9h-4"/><path d="M3 3v16a2 2 0 0 0 2 2h16"/><rect x="15" y="5" width="4" height="12" rx="1"/><rect x="7" y="8" width="4" height="9" rx="1"/></svg>"#;
const ICON_LEADERBOARD: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M10 14.66V17a1 1 0 0 1-1 1 2 2 0 0 0-2 2v2"/><path d="M14 14.66V17a1 1 0 0 0 1 1 2 2 0 0 1 2 2v2"/><path d="M17.916 10H19.5A2.5 2.5 0 0 0 22 7.5V5a1 1 0 0 0-1-1h-3"/><path d="M4 22h16"/><path d="M6 9a6 6 0 0 0 12 0V3a1 1 0 0 0-1-1H7a1 1 0 0 0-1 1z"/><path d="M6.084 10H4.5A2.5 2.5 0 0 1 2 7.5V5a1 1 0 0 1 1-1h3"/></svg>"#;
const ICON_RECAPS: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 12h-5"/><path d="M15 8h-5"/><path d="M19 17V5a2 2 0 0 0-2-2H4"/><path d="M8 21h12a2 2 0 0 0 2-2v-1a1 1 0 0 0-1-1H11a1 1 0 0 0-1 1v1a2 2 0 1 1-4 0V5a2 2 0 1 0-4 0v2a1 1 0 0 0 1 1h3"/></svg>"#;
const ICON_SNAPSHOTS: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M13.997 4a2 2 0 0 1 1.76 1.05l.486.9A2 2 0 0 0 18.003 7H20a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2h1.997a2 2 0 0 0 1.759-1.048l.489-.904A2 2 0 0 1 10.004 4z"/><circle cx="12" cy="13" r="3"/></svg>"#;
/// The gear beside your name, to Settings; the admin panel draws the same one.
pub const ICON_SETTINGS: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915"/><circle cx="12" cy="12" r="3"/></svg>"#;
const ICON_ADMIN: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M16.051 12.616a1 1 0 0 1 1.909.024l.737 1.452a1 1 0 0 0 .737.535l1.634.256a1 1 0 0 1 .588 1.806l-1.172 1.168a1 1 0 0 0-.282.866l.259 1.613a1 1 0 0 1-1.541 1.134l-1.465-.75a1 1 0 0 0-.912 0l-1.465.75a1 1 0 0 1-1.539-1.133l.258-1.613a1 1 0 0 0-.282-.866l-1.156-1.153a1 1 0 0 1 .572-1.822l1.633-.256a1 1 0 0 0 .737-.535z"/><path d="M8 15H7a4 4 0 0 0-4 4v2"/><circle cx="10" cy="7" r="4"/></svg>"#;

/// Keeps the `hs_tz` cookie on the browser's zone; when it was missing or wrong, the page was
/// drawn in the wrong days, so it reloads once (only if the cookie took, so never in a loop).
const TZ_SCRIPT: &str = "try{var z=Intl.DateTimeFormat().resolvedOptions().timeZone,m=document.cookie.match(/(?:^|; )hs_tz=([^;]*)/),c=m&&decodeURIComponent(m[1]);if(z&&c!==z){document.cookie='hs_tz='+encodeURIComponent(z)+';path=/;max-age=31536000;samesite=lax';var n=document.cookie.match(/(?:^|; )hs_tz=([^;]*)/);if(n&&decodeURIComponent(n[1])===z)location.reload()}}catch(e){}";

/// Settings > Appearance, kept in this browser under the same key as the app: html[data-theme]
/// is `light` or `dark` before the first paint, "System" resolved from the browser. The admin
/// panel (Hindsight-Secrets) runs this same script, so it follows the choice made here.
/// A page of its own outside the dashboard (the OAuth consent page): the dashboard's head,
/// fonts and theme, the brand in the corner and one centred column.
pub fn solo_page(title: &str, body: &str) -> String {
    let system_css = crate::site::versioned("assets/system.css");
    let dashboard_css = crate::site::versioned("assets/dashboard.css");
    format!(
        r##"<!doctype html>
<html lang="en" data-type="software" data-radius="soft" data-buttons="solid">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>{title} · Hindsight</title>
<meta name="robots" content="noindex">
<meta name="referrer" content="same-origin">
<link rel="icon" href="/img/byte-wave.png" type="image/png">
<script>{THEME_SCRIPT}</script>
<link rel="preconnect" href="https://fonts.googleapis.com">
<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
<link href="https://fonts.googleapis.com/css2?family=Geist:wght@400..700&family=Geist+Mono:wght@400..500&display=swap" rel="stylesheet">
<link rel="stylesheet" href="{system_css}">
<style>
:root {{
  --p-bg: #ffffff; --p-surface: #f4f4f4; --p-ink: #111111; --p-muted: #6b6b6b;
  --p-accent: #1a4be0; --p-accent-ink: #ffffff; --p-action: #1a4be0; --p-action-ink: #ffffff;
  --font-display: "Geist", system-ui, sans-serif;
  --font-text: "Geist", system-ui, sans-serif;
  --font-mono: "Geist Mono", ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace;
  --display-weight: 500;
}}
</style>
<link rel="stylesheet" href="{dashboard_css}">
</head>
<body>
<div class="dash dash--solo">
  <header class="ds-solo-top"><a class="ds-brand" href="/"><img src="/img/byte-wave.png" alt="" width="38" height="36"><span>Hindsight</span></a></header>
  <main class="ds-solo">{body}</main>
</div>
</body>
</html>
"##,
        title = esc(title),
    )
}

pub const THEME_SCRIPT: &str = "try{var t=localStorage.getItem('hs-theme');if(t!=='light'&&t!=='dark')t=matchMedia('(prefers-color-scheme: dark)').matches?'dark':'light';document.documentElement.dataset.theme=t}catch(e){}";

// ---- routes -----------------------------------------------------------------------------------

/// `GET /`: the landing page, which offers the dashboard instead of signing in when you're signed
/// in. Home used to be here, so its old addresses (`/?range=all`) go on to it.
pub async fn front(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    Query(q): Query<PageQuery>,
) -> Response {
    // The page needs no database, so it's shown even when that can't be reached.
    let user = signed_in(&s, session)
        .await
        .inspect_err(|e| tracing::warn!("landing page session check failed: {e:?}"))
        .unwrap_or_default();
    if let (Some(_), Some(range)) = (user, Range::parse(q.range.as_deref())) {
        return Redirect::to(&views::home_url(range)).into_response();
    }
    let mut res = crate::site::front_page(user.is_some()).await;
    res.headers_mut()
        .insert(header::VARY, header::HeaderValue::from_static("Cookie"));
    res
}

/// `GET /dashboard`: Home.
pub async fn home(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<PageQuery>,
) -> AppResult<Response> {
    let range = Range::parse(q.range.as_deref()).unwrap_or(Range::Week);
    let page = page(
        &s,
        session,
        &headers,
        Tab::Home,
        None,
        settings::SettingsTab::Profile.into(),
        |m, v| views::home(m, v, range),
    )
    .await?;
    Ok(page.unwrap_or_else(|| sign_in(&uri)))
}

pub async fn today(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    headers: HeaderMap,
    uri: Uri,
) -> AppResult<Response> {
    let page = page(
        &s,
        session,
        &headers,
        Tab::Today,
        None,
        settings::SettingsTab::Profile.into(),
        views::today,
    )
    .await?;
    Ok(page.unwrap_or_else(|| sign_in(&uri)))
}

pub async fn projects(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<PageQuery>,
) -> AppResult<Response> {
    let sort = Sort::parse(q.sort.as_deref());
    let query = q.q.unwrap_or_default();
    if q.part.as_deref() == Some("rows") {
        // Just the table, for the live search: no sidebar, no page around it.
        let Some(user_id) = signed_in(&s, session).await? else {
            return Ok(StatusCode::UNAUTHORIZED.into_response());
        };
        let profile = crate::profile::load(&s, user_id).await?;
        let tz = day_zone(&s, &profile, &headers).await;
        let (_, m) = load(&s, user_id, profile, tz, Tab::Projects).await?;
        let rows = m.map_or_else(String::new, |m| {
            let all = model::project_list(&m);
            views::project_rows(&m, all, sort, &query)
        });
        return Ok(html(StatusCode::OK, rows));
    }
    let page = page(
        &s,
        session,
        &headers,
        Tab::Projects,
        None,
        settings::SettingsTab::Profile.into(),
        |m, _| views::projects(m, sort, &query),
    )
    .await?;
    Ok(page.unwrap_or_else(|| sign_in(&uri)))
}

pub async fn project(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    headers: HeaderMap,
    uri: Uri,
    Path(name): Path<String>,
    Query(q): Query<PageQuery>,
) -> AppResult<Response> {
    let range = Range::parse(q.range.as_deref()).unwrap_or(Range::Month);
    let shipped = match signed_in(&s, session).await? {
        Some(user) => crate::claims::shipped(&s.pool, user, &name).await?,
        None => Vec::new(),
    };
    let page = page(
        &s,
        session,
        &headers,
        Tab::Projects,
        Some(&name),
        settings::SettingsTab::Profile.into(),
        |m, _| {
            format!(
                "{}{}",
                views::project(m, &name, range),
                shipped_html(&shipped)
            )
        },
    )
    .await?;
    Ok(page.unwrap_or_else(|| sign_in(&uri)))
}

/// "Shipped to Summer of Making with 12h 30m", for each claim on this project.
fn shipped_html(ships: &[crate::claims::Shipped]) -> String {
    if ships.is_empty() {
        return String::new();
    }
    let rows: String = ships
        .iter()
        .map(|c| {
            format!(
                r#"<li class="ds-st-access"><span class="ds-st-access__what">Shipped to {} with {}</span><span class="ds-sub">{}</span></li>"#,
                esc(&c.program),
                text::dur(c.effort_s.max(0) as f64),
                c.created_at.format("%-d %B %Y"),
            )
        })
        .collect();
    format!(
        r#"<section class="ds-section" aria-labelledby="ships"><h2 id="ships" class="ds-st-group__title">Ships</h2><div class="ds-card ds-card--rows"><ul class="ds-st-accesslist">{rows}</ul></div></section>"#
    )
}

/// `GET /usage`: agent tokens and what they'd cost, by model, agent, project and day.
pub async fn usage(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<PageQuery>,
) -> AppResult<Response> {
    let choice = usage::Choice {
        range: usage::UsageRange::parse(q.range.as_deref()),
        cache: q.cache.as_deref() != Some("off"),
        sort: usage::Sort::parse(q.sort.as_deref()),
    };
    let page = page(
        &s,
        session,
        &headers,
        Tab::Usage,
        None,
        settings::SettingsTab::Profile.into(),
        |m, _| usage::page(m, choice),
    )
    .await?;
    Ok(page.unwrap_or_else(|| sign_in(&uri)))
}

/// `GET /leaderboard`: everyone who is on it, by time or by tokens.
pub async fn leaderboard(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<PageQuery>,
) -> AppResult<Response> {
    let choice = leaderboard::Choice {
        range: (q.range.as_deref().and_then(board::Range::parse)).unwrap_or(board::Range::Week),
        by: (q.by.as_deref().and_then(board::By::parse)).unwrap_or(board::By::Time),
        page: q.page.as_deref().and_then(|p| p.parse().ok()).unwrap_or(1),
    };
    let Some(user_id) = signed_in(&s, session).await? else {
        return Ok(sign_in(&uri));
    };
    let board = board::load(&s, user_id, choice.range, choice.by, choice.page)
        .await
        .inspect_err(|e| tracing::warn!("leaderboard failed: {e:?}"))
        .ok();
    let page = page(
        &s,
        session,
        &headers,
        Tab::Leaderboard,
        None,
        settings::SettingsTab::Profile.into(),
        |_, v| leaderboard::page(board.as_ref(), choice, v.now),
    )
    .await?;
    Ok(page.unwrap_or_else(|| sign_in(&uri)))
}

pub async fn recaps(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<PageQuery>,
) -> AppResult<Response> {
    let unit = if q.unit.as_deref() == Some("month") {
        Unit::Month
    } else {
        Unit::Week
    };
    // No further back than the year the dashboard holds.
    let back = q
        .back
        .unwrap_or(0)
        .clamp(0, if unit == Unit::Week { 53 } else { 12 });
    let page = page(
        &s,
        session,
        &headers,
        Tab::Recaps,
        None,
        settings::SettingsTab::Profile.into(),
        |m, _| views::recaps_page(m, unit, back),
    )
    .await?;
    Ok(page.unwrap_or_else(|| sign_in(&uri)))
}

pub async fn snapshots(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<PageQuery>,
) -> AppResult<Response> {
    let by_project = q.view.as_deref() == Some("projects");
    let project = q.project.filter(|p| !p.is_empty());
    let page = page(
        &s,
        session,
        &headers,
        Tab::Snapshots,
        None,
        settings::SettingsTab::Profile.into(),
        |m, _| views::snapshots_page(m, by_project, project.as_deref()),
    )
    .await?;
    Ok(page.unwrap_or_else(|| sign_in(&uri)))
}

pub async fn settings(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<PageQuery>,
) -> AppResult<Response> {
    let open = settings::Open {
        tab: settings::SettingsTab::parse(q.tab.as_deref()),
        app: settings::AppView::parse(q.app.as_deref()),
    };
    let page = page(&s, session, &headers, Tab::Settings, None, open, |_, _| {
        String::new()
    })
    .await?;
    Ok(page.unwrap_or_else(|| sign_in(&uri)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_consent_page_lets_its_own_form_say_where_it_came_from() {
        // Under no-referrer a browser posts the Allow form with `Origin: null`, and
        // oauth::decide refuses anything that isn't from this site's own page.
        let page = solo_page("Connect an app", "");
        assert!(page.contains(r#"<meta name="referrer" content="same-origin">"#));
        assert!(!page.contains("no-referrer"));
    }

    #[test]
    fn signing_in_comes_back_to_the_page() {
        let res = sign_in(&Uri::from_static("/projects/my%20app?range=7d"));
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            res.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/auth/login?return_to=%2Fprojects%2Fmy%2520app%3Frange%3D7d")
        );
    }

    #[test]
    fn only_an_admin_sees_the_admin_link_in_the_sidebar() {
        let mut v = Viewer::sample("orpheus");
        let page = shell(Tab::Home, "Home", &v, "");
        assert!(!page.contains(">Admin</a>"), "{page}");

        v.admin_url = Some("http://localhost:8090/admin".into());
        let page = shell(Tab::Home, "Home", &v, "");
        assert!(
            page.contains(r#"href="http://localhost:8090/admin">"#),
            "{page}"
        );
        assert!(page.contains(">Admin</a></nav>"));
    }

    #[test]
    fn a_suspended_account_is_told_so_on_every_page() {
        let mut v = Viewer::sample("orpheus");
        let said = "Your account has been suspended for fraud.";
        for tab in [Tab::Home, Tab::Settings] {
            v.held = false;
            assert!(!shell(tab, "Page", &v, "<p>body</p>").contains(said));
            v.held = true;
            let page = shell(tab, "Page", &v, "<p>body</p>");
            assert!(page.find(said) < page.find("<p>body</p>"), "{page}");
            assert!(page.contains(said));
        }
    }

    #[test]
    fn the_flame_beside_the_name_grows_with_the_streak() {
        assert_eq!(
            [0, 1, 2, 3, 6, 7, 13, 14, 29, 30, 89, 90, 400].map(flame_tier),
            [0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4]
        );
        assert_eq!(
            [0, 1, 2, 3, 400].map(flame_lit),
            [false, false, false, true, true]
        );

        // Days that couldn't be loaded: no flame at all.
        let mut v = Viewer::sample("orpheus");
        assert!(!shell(Tab::Home, "Home", &v, "").contains("ds-who__streak"));

        v.streak = Some(20);
        let page = shell(Tab::Home, "Home", &v, "");
        assert!(page.contains(r#"aria-label="20 days in a row""#), "{page}");
        assert!(page.contains(FLAMES[2].0));
        assert!(!page.contains("ds-who__streak--out"));

        // Lit from 3 days, the Ember.
        v.streak = Some(3);
        let page = shell(Tab::Home, "Home", &v, "");
        assert!(page.contains(FLAMES[0].0));
        assert!(!page.contains("ds-who__streak--out"));

        // Under 3 days: the Ember, unlit.
        v.streak = Some(1);
        let page = shell(Tab::Home, "Home", &v, "");
        assert!(page.contains(r#"aria-label="1 day in a row""#), "{page}");
        assert!(page.contains("ds-who__streak ds-who__streak--out"));

        v.streak = Some(0);
        let page = shell(Tab::Home, "Home", &v, "");
        assert!(
            page.contains("ds-who__streak ds-who__streak--out"),
            "{page}"
        );
        assert!(page.contains(FLAMES[0].0));
        // Cut to its own outline at the 16px scale, so it centres on the name.
        assert!(
            page.contains(r#"viewBox="18.95 21.83 26.09 40.19" width="6.52" height="10.05""#),
            "{page}"
        );
    }

    #[test]
    fn habits_draws_the_same_flame_bigger() {
        // The Inferno at 48px for the whole box: 45px of its 60.
        let flame = habits_flame(90);
        assert!(flame.contains(FLAMES[4].0));
        assert!(flame.contains(r#"height="45""#), "{flame}");
        assert!(!flame.contains("--out"));

        assert!(habits_flame(30).contains(FLAMES[3].0));
        assert!(!habits_flame(3).contains("--out"));

        // Under 3 days: the Ember, unlit, as beside the name.
        let flame = habits_flame(2);
        assert!(flame.contains(FLAMES[0].0));
        assert!(
            flame.contains("ds-streak__flame ds-streak__flame--out"),
            "{flame}"
        );
    }
}
