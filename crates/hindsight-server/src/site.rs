//! The Hindsight website (`website/` in the repository), built into the server and served at `/`.
//!
//! Release builds carry the files inside the binary; debug builds read them from `website/` on
//! every request, so edits show up on reload.

use axum::http::{header, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::Embed;

#[derive(Embed)]
#[folder = "../../website/"]
#[exclude = ".*"]
#[exclude = ".*/**"]
#[exclude = "shots/**"]
struct Site;

/// `/{path}?v=…`, the address of a site file with a hash of its contents in it, so a cache in
/// between (Cloudflare keeps CSS and scripts for hours whatever we say) never pairs a new page
/// with an old stylesheet.
pub fn versioned(path: &str) -> String {
    match Site::get(path) {
        Some(file) => format!(
            "/{path}?v={}",
            hex::encode(&file.metadata.sha256_hash()[..6])
        ),
        None => format!("/{path}"),
    }
}

/// Serves a site file for any GET or HEAD the API routes don't match; `/` and paths ending
/// in `/` get that folder's `index.html`, and so does a folder named without its `/` (the
/// docs link their pages as `/docs/getting-started`, built as `docs/getting-started/index.html`).
pub async fn serve(method: Method, uri: Uri) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() || path.ends_with('/') {
        format!("{path}index.html")
    } else {
        path.to_string()
    };
    let file = Site::get(&path).or_else(|| Site::get(&format!("{path}/index.html")));
    match file {
        Some(file) => (
            [
                (header::CONTENT_TYPE, file.metadata.mimetype().to_string()),
                (header::CACHE_CONTROL, "no-cache".to_string()),
            ],
            file.data,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The landing page. Signed in, `<html>` carries `data-in`, which turns its "Sign in" links into
/// "Open dashboard" ones.
pub async fn front_page(signed_in: bool) -> Response {
    let page = match Site::get("index.html") {
        Some(file) if signed_in => String::from_utf8_lossy(&file.data).replacen(
            "<html lang=\"en\">",
            "<html lang=\"en\" data-in>",
            1,
        ),
        _ => return serve(Method::GET, Uri::from_static("/")).await,
    };
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        page,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn get(path: &str) -> Response {
        serve(Method::GET, path.parse().unwrap_or_else(|_| unreachable!())).await
    }

    fn content_type(res: &Response) -> &str {
        res.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn root_is_the_front_page() {
        let res = get("/").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(content_type(&res).starts_with("text/html"));
    }

    #[tokio::test]
    async fn assets_get_their_types() {
        let css = get("/assets/system.css").await;
        assert_eq!(css.status(), StatusCode::OK);
        assert_eq!(content_type(&css), "text/css");
        let png = get("/img/byte-wave.png").await;
        assert_eq!(png.status(), StatusCode::OK);
        assert_eq!(content_type(&png), "image/png");
    }

    #[tokio::test]
    async fn missing_and_hidden_files_are_not_found() {
        // `/assets` is a folder with no index.html of its own
        for path in [
            "/nope",
            "/assets",
            "/.gitignore",
            "/../Cargo.toml",
            "/api/v1/nope",
        ] {
            assert_eq!(get(path).await.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[test]
    fn dev_folders_are_left_out() {
        let leaked: Vec<_> = Site::iter()
            .filter(|p| p.starts_with('.') || p.starts_with("shots/"))
            .collect();
        assert!(leaked.is_empty(), "{leaked:?}");
    }

    #[test]
    fn versioned_addresses_follow_the_contents() {
        let a = versioned("assets/dashboard.css");
        assert!(a.starts_with("/assets/dashboard.css?v="), "{a}");
        assert_eq!(a.len(), "/assets/dashboard.css?v=".len() + 12);
        assert_ne!(a, versioned("assets/dashboard.js").replace(".js", ".css"));
        assert_eq!(versioned("nope.css"), "/nope.css");
    }

    #[tokio::test]
    async fn only_reads_are_served() {
        let res = serve(Method::POST, Uri::from_static("/")).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}
