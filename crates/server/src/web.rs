//! Static SPA hosting + fallback to index.html for client routes.

use std::path::PathBuf;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::state::AppState;

/// SPA assets from `WEB_DIST` or `crates/web/dist`.
pub fn spa_router() -> Router<AppState> {
    let dist = std::env::var("WEB_DIST").unwrap_or_else(|_| "crates/web/dist".into());
    let dist_path = PathBuf::from(&dist);
    let index = dist_path.join("index.html");

    Router::new().fallback(move |state: State<AppState>, req: Request<Body>| {
        let dist_path = dist_path.clone();
        let index = index.clone();
        async move {
            let _ = state;
            spa_fallback(dist_path, index, req).await
        }
    })
}

async fn spa_fallback(dist: PathBuf, index: PathBuf, req: Request<Body>) -> Response {
    let path = req.uri().path().to_string();

    // Never swallow API/auth routes if they somehow reach fallback.
    if path.starts_with("/api") || path.starts_with("/auth") || path == "/health" {
        return StatusCode::NOT_FOUND.into_response();
    }

    // Use fallback (not not_found_service): missing paths must still serve
    // index.html with HTTP 200 so client routes (/app/trips, /app/trips/:id)
    // load the SPA. not_found_service forces 404 and breaks deep links / CF.
    // `*.gz` siblings come from the Trunk post_build hook; absent ones fall back to
    // the plain file (and the router's CompressionLayer).
    let svc = ServeDir::new(&dist)
        .precompressed_gzip()
        .fallback(ServeFile::new(&index).precompressed_gzip());
    match svc.oneshot(req).await {
        Ok(res) => {
            let mut res = res.map(Body::new);
            // A missing asset (say an old hashed bundle after a deploy) falls back to
            // index.html: never let that be cached as if it were the asset.
            let is_html = res
                .headers()
                .get(header::CONTENT_TYPE)
                .is_some_and(|v| v.as_bytes().starts_with(b"text/html"));
            let policy = if is_html {
                "no-cache"
            } else {
                cache_policy(&path)
            };
            res.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static(policy),
            );
            res
        }
        Err(_) => {
            // Dev fallback when SPA not built yet.
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                PLACEHOLDER_HTML,
            )
                .into_response()
        }
    }
}

/// `Cache-Control` for a static file that exists. Trunk names its outputs with a
/// content hash (`web-<hash>_bg.wasm`, `style-<hash>.css`), so those never change
/// under the same URL. wasm-bindgen snippets do: `snippets/web-<hash>/inline0.js`
/// hashes the crate, not the file, so the path survives edits to the inline JS
/// and an immutable copy would outlive the deploy that changed it. Snippets, the
/// service worker and the manifest are revalidated; other files (vendor
/// libraries, icons, fonts) are unhashed but rarely change.
fn cache_policy(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    if path == "/"
        || !name.contains('.')
        || name == "sw.js"
        || name.ends_with(".webmanifest")
        || path.starts_with("/snippets/")
    {
        return "no-cache";
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches("_bg");
    let hashed = stem.rsplit_once('-').is_some_and(|(_, h)| {
        (15..=16).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_hexdigit())
    });
    if hashed {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=86400"
    }
}

#[cfg(test)]
mod tests {
    use super::cache_policy;

    #[test]
    fn hashed_bundles_are_immutable_and_the_shell_is_revalidated() {
        let immutable = "public, max-age=31536000, immutable";
        for p in [
            "/web-115e82113aa8ed0d_bg.wasm",
            "/web-115e82113aa8ed0d.js",
            "/style-55fbc87e467f7620.css",
            "/tokens-bb9f095336dee15.css",
        ] {
            assert_eq!(cache_policy(p), immutable, "{p}");
        }
        for p in [
            "/",
            "/app/trips",
            "/sw.js",
            "/manifest.webmanifest",
            // Same path across builds: the hash is the crate's, not the file's.
            "/snippets/web-67aca56aae793faf/inline0.js",
        ] {
            assert_eq!(cache_policy(p), "no-cache", "{p}");
        }
        for p in [
            "/vendor/echarts.min.js",
            "/icons/icon-192.png",
            "/pwa-register.js",
        ] {
            assert_eq!(cache_policy(p), "public, max-age=86400", "{p}");
        }
    }
}

const PLACEHOLDER_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8"/>
  <meta name="viewport" content="width=device-width, initial-scale=1"/>
  <title>Car Tracking Platform</title>
  <style>
    body { font-family: system-ui, sans-serif; margin: 2rem; background: #0f1419; color: #e7ecf3; }
    a { color: #6cb6ff; }
    code { background: #1c2430; padding: 0.15rem 0.35rem; border-radius: 4px; }
  </style>
</head>
<body>
  <h1>Car Tracking Platform</h1>
  <p>API is running. Build the Leptos SPA with <code>cd crates/web && trunk build --release</code> and restart the server, or set <code>WEB_DIST</code>.</p>
  <p>Health: <a href="/health">/health</a> · Login: <a href="/auth/google">/auth/google</a></p>
</body>
</html>
"#;
