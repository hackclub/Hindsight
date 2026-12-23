//! `/api/v1/my/*`: your own projects and time, for your scripts (an API key with `self:read`)
//! and for apps you connected (an OAuth token with `projects:read` or `time:read`). The same
//! shapes as the Review API (`crate::review`), without `user_id` and `held`.

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::Json;
use chrono::Utc;

use crate::auth::ApiAuth;
use crate::error::{AppError, AppResult};
use crate::review::{
    cached_json, granularity, Days, Projects, Spans, WindowQuery, DETAIL_DEFAULT_DAYS,
    TIME_DEFAULT_DAYS,
};
use crate::state::AppState;
use crate::timedata;

fn bad(e: String) -> AppError {
    AppError::bad_request(e)
}

/// `GET /api/v1/my/projects` (`projects:read` or `self:read`).
pub async fn projects(State(s): State<AppState>, auth: ApiAuth) -> AppResult<Json<Projects>> {
    auth.require_any(&["projects:read", "self:read"])?;
    Ok(Json(Projects {
        projects: timedata::projects(&s.pool, auth.user_id).await?,
    }))
}

/// `GET /api/v1/my/time` (`time:read` or `self:read`).
pub async fn time(
    State(s): State<AppState>,
    auth: ApiAuth,
    Query(q): Query<WindowQuery>,
    headers: HeaderMap,
) -> AppResult<Response> {
    auth.require_any(&["time:read", "self:read"])?;
    let w = timedata::window(
        q.start.as_deref(),
        q.end.as_deref(),
        TIME_DEFAULT_DAYS,
        Utc::now(),
    )
    .map_err(bad)?;
    let wanted = timedata::project_list(q.projects.as_deref()).map_err(bad)?;
    let report = timedata::time_report(&s, auth.user_id, &w, &wanted).await?;
    Ok(cached_json(&headers, report.is_final, &report))
}

/// `GET /api/v1/my/spans` (`time:read` or `self:read`).
pub async fn spans(
    State(s): State<AppState>,
    auth: ApiAuth,
    Query(q): Query<WindowQuery>,
) -> AppResult<Json<Spans>> {
    auth.require_any(&["time:read", "self:read"])?;
    let w = timedata::window(
        q.start.as_deref(),
        q.end.as_deref(),
        DETAIL_DEFAULT_DAYS,
        Utc::now(),
    )
    .map_err(bad)?;
    let project = timedata::one_project(q.project.as_deref()).map_err(bad)?;
    Ok(Json(Spans {
        start: w.start,
        end: w.end,
        spans: timedata::spans(&s.pool, auth.user_id, &w, project.as_deref()).await?,
    }))
}

/// `GET /api/v1/my/days` (`time:read` or `self:read`).
pub async fn days(
    State(s): State<AppState>,
    auth: ApiAuth,
    Query(q): Query<WindowQuery>,
) -> AppResult<Json<Days>> {
    auth.require_any(&["time:read", "self:read"])?;
    let hourly = granularity(q.granularity.as_deref())?;
    let w = timedata::window(
        q.start.as_deref(),
        q.end.as_deref(),
        DETAIL_DEFAULT_DAYS,
        Utc::now(),
    )
    .map_err(bad)?;
    let wanted = timedata::project_list(q.projects.as_deref()).map_err(bad)?;
    let tz = timedata::zone(&s.pool, q.tz.as_deref()).await?;
    let mut buckets = timedata::buckets(&s.pool, auth.user_id, &w, hourly, &tz, &wanted).await?;
    if !hourly {
        timedata::add_day_work(&s, auth.user_id, &w, &tz, &mut buckets).await?;
    }
    Ok(Json(Days {
        start: w.start,
        end: w.end,
        granularity: if hourly { "hour" } else { "day" },
        tz,
        buckets,
    }))
}
