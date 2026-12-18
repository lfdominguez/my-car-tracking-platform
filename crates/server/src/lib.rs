pub mod account;
pub mod alerts;
pub mod analysis;
pub mod analytics;
pub mod audit;
pub mod auth;
pub mod cars;
pub mod chat;
pub mod config;
pub mod crypto;
pub mod db;
pub mod devices;
pub mod digest;
pub mod driving;
pub mod email;
pub mod error;
pub mod fuel_ticket;
pub mod garage;
pub mod geofences;
pub mod health;
pub mod http_client;
pub mod ingest;
pub mod jobs;
pub mod live;
pub mod maintenance;
pub mod mcp;
pub mod middleware;
pub mod notifications;
pub mod route_opt;
pub mod shares;
pub mod state;
pub mod traffic;
pub mod trips;
pub mod units;
pub mod web;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware as axum_mw;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;

use crate::middleware::{
    csrf_middleware, inline_script_csp_hashes_from_dist, rate_limit_middleware,
    security_headers_layer,
};
use crate::state::AppState;

/// Default JSON body limit (2 MiB). Photo multipart route layers a higher limit.
const DEFAULT_BODY_LIMIT: usize = 2 * 1024 * 1024;
const PHOTO_BODY_LIMIT: usize = 8 * 1024 * 1024;

pub fn build_router(state: AppState, _upload_dir: std::path::PathBuf) -> Router {
    let enable_hsts = state.config.public_base_url.starts_with("https");
    // Trunk embeds an inline module bootstrap in dist/index.html; hash it so CSP
    // can allow that exact script without script-src 'unsafe-inline'.
    let dist = std::env::var("WEB_DIST").unwrap_or_else(|_| "crates/web/dist".into());
    let script_hashes = inline_script_csp_hashes_from_dist(std::path::Path::new(&dist));
    let extra_hosts = std::env::var("CSP_EXTRA_HOSTS")
        .map(|v| crate::middleware::parse_extra_hosts(&v))
        .unwrap_or_default();
    let (nosniff, referrer, frame, csp, permissions, hsts) = security_headers_layer(
        enable_hsts,
        &script_hashes,
        state.config.csp_cloudflare_analytics,
        &extra_hosts,
    );

    let photo_routes = Router::new()
        .merge(cars::photo_router())
        .merge(fuel_ticket::ticket_router())
        .layer(DefaultBodyLimit::max(PHOTO_BODY_LIMIT));

    let mut app = Router::new()
        .merge(ingest::router())
        .merge(fuel_ticket::router())
        .merge(account::router())
        .merge(auth::router())
        .merge(mcp::settings_router())
        .merge(mcp::router(state.clone()))
        .merge(live::router())
        .merge(notifications::router())
        .merge(cars::router())
        .merge(garage::router())
        .merge(maintenance::router())
        .merge(alerts::router())
        .merge(geofences::router())
        .merge(driving::router())
        .merge(health::router())
        .merge(photo_routes)
        .merge(devices::router())
        .merge(shares::router())
        .merge(trips::router())
        .merge(analytics::router())
        .merge(analysis::router())
        .merge(chat::router())
        .merge(route_opt::router())
        .merge(web::spa_router())
        .layer(DefaultBodyLimit::max(DEFAULT_BODY_LIMIT))
        // gzip for API JSON (trip points are ~0.7 KB per sample raw). Skips SSE
        // (live map, chat, MCP streams), images, tiny bodies and responses that are
        // already encoded, such as the precompressed SPA assets.
        .layer(CompressionLayer::new())
        .layer(axum_mw::from_fn_with_state(state.clone(), csrf_middleware))
        .layer(axum_mw::from_fn_with_state(
            state.clone(),
            rate_limit_middleware,
        ))
        // A handler panic would otherwise kill the connection: the browser sees a
        // transport failure ("Can't reach the server") for every request on it.
        // This logs the panic and answers 500 instead.
        .layer(CatchPanicLayer::new())
        .layer(TraceLayer::new_for_http())
        .layer(nosniff)
        .layer(referrer)
        .layer(frame)
        .layer(csp)
        .layer(permissions);

    if let Some(hsts) = hsts {
        app = app.layer(hsts);
    }

    app.with_state(state)
}
