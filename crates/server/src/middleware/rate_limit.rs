//! In-process per-IP rate limiting via governor.

use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU32;
use std::sync::Arc;

use axum::Json;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use governor::clock::{Clock, MonotonicClock};
use governor::middleware::NoOpMiddleware;
use governor::state::keyed::DefaultKeyedStateStore;
use governor::{Quota, RateLimiter};
use serde_json::json;

use crate::state::AppState;

type IpLimiter<C> =
    RateLimiter<IpAddr, DefaultKeyedStateStore<IpAddr>, C, NoOpMiddleware<<C as Clock>::Instant>>;

/// Per-IP keyed rate limiters used by the app.
///
/// The clock is `std::time::Instant` ([`MonotonicClock`]), not governor's default
/// TSC-based `QuantaClock`: on hosts whose kernel distrusts the TSC, a quanta reading
/// that jumps ahead stores an arrival time in the future and the key never refills.
#[derive(Clone)]
pub struct RateLimited<C: Clock = MonotonicClock> {
    global: Arc<IpLimiter<C>>,
    auth: Arc<IpLimiter<C>>,
    ingest: Arc<IpLimiter<C>>,
}

impl RateLimited {
    pub fn new() -> Self {
        Self::with_clock(MonotonicClock)
    }
}

impl<C: Clock + Clone> RateLimited<C> {
    fn with_clock(clock: C) -> Self {
        let limiter = |n| {
            Arc::new(RateLimiter::new(
                per_minute(n),
                DefaultKeyedStateStore::default(),
                clock.clone(),
            ))
        };
        Self {
            global: limiter(300),
            auth: limiter(20),
            ingest: limiter(120),
        }
    }

    /// `Ok` when `path` is not rate limited or the key has capacity; otherwise the
    /// seconds to wait. Static SPA files (anything outside the API, auth, MCP and
    /// health routes) are not limited: one page load fetches ~20 of them, which would
    /// otherwise eat the API budget of a whole household behind one address.
    pub fn check(&self, path: &str, ip: IpAddr) -> Result<(), u64> {
        let limiter = if path.starts_with("/auth") {
            &self.auth
        } else if path.starts_with("/api/track") {
            &self.ingest
        } else if ["/api", "/mcp", "/health"]
            .iter()
            .any(|p| path.starts_with(p))
        {
            &self.global
        } else {
            return Ok(());
        };
        match limiter.check_key(&ip) {
            Ok(()) => Ok(()),
            Err(not_until) => {
                let wait = not_until.wait_time_from(limiter.clock().now());
                Err(wait.as_secs().max(1))
            }
        }
    }

    /// Drop per-IP state that has fully refilled. Keyed limiters otherwise keep one
    /// entry per address ever seen, so memory grows with every new client.
    pub fn prune(&self) {
        for limiter in [&self.global, &self.auth, &self.ingest] {
            limiter.retain_recent();
            limiter.shrink_to_fit();
        }
    }
}

/// Periodically prune the rate limiters; see [`RateLimited::prune`].
pub fn spawn_rate_limit_pruner(limits: Arc<RateLimited>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            limits.prune();
        }
    });
}

impl Default for RateLimited {
    fn default() -> Self {
        Self::new()
    }
}

fn per_minute(n: u32) -> Quota {
    let n = NonZeroU32::new(n.max(1)).expect("non-zero");
    Quota::per_minute(n).allow_burst(n)
}

/// Extract client IP: ConnectInfo, optionally X-Forwarded-For / X-Real-IP when trusted.
pub fn client_ip(
    headers: &HeaderMap,
    connect: Option<SocketAddr>,
    trust_forwarded: bool,
) -> IpAddr {
    // Only values the trusted proxy wrote count. `X-Real-IP` is set (overwritten)
    // by the proxy. Failing that, the *rightmost* `X-Forwarded-For` entry is the one
    // the proxy appended; everything to its left came from the client, so trusting
    // the leftmost entry would let any caller pick its own rate-limit key.
    if trust_forwarded {
        if let Some(real) = headers.get("x-real-ip").and_then(|v| v.to_str().ok())
            && let Ok(ip) = real.trim().parse::<IpAddr>()
        {
            return ip;
        }
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
            && let Some(last) = xff.rsplit(',').next()
            && let Ok(ip) = last.trim().parse::<IpAddr>()
        {
            return ip;
        }
    }
    connect
        .map(|a| a.ip())
        .unwrap_or_else(|| IpAddr::from([127, 0, 0, 1]))
}

pub async fn rate_limit_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let trust = state.config.trust_forwarded_headers;
    let connect = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0);
    let ip = client_ip(req.headers(), connect, trust);

    if let Err(retry) = state.rate_limits.check(&path, ip) {
        let retry_hdr = HeaderValue::from_str(&retry.to_string())
            .unwrap_or_else(|_| HeaderValue::from_static("1"));
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, retry_hdr)],
            Json(json!({ "error": "rate limit exceeded" })),
        )
            .into_response();
    }

    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use governor::clock::FakeRelativeClock;
    use std::time::Duration;

    #[test]
    fn drained_key_refills_at_the_quota_rate() {
        let clock = FakeRelativeClock::default();
        let limits = RateLimited::with_clock(clock.clone());
        let ip: IpAddr = "198.51.100.1".parse().unwrap();
        for _ in 0..300 {
            assert!(limits.check("/api/trips", ip).is_ok());
        }
        assert_eq!(limits.check("/api/trips", ip), Err(1));
        // 300/min = one cell per 200 ms: 30 s restores 150 requests, not one more.
        clock.advance(Duration::from_secs(30));
        for _ in 0..150 {
            assert!(limits.check("/api/trips", ip).is_ok());
        }
        assert!(limits.check("/api/trips", ip).is_err());
        clock.advance(Duration::from_secs(60));
        assert!(limits.check("/api/trips", ip).is_ok());
    }

    #[test]
    fn static_files_do_not_spend_the_api_budget() {
        let limits = RateLimited::with_clock(FakeRelativeClock::default());
        let ip: IpAddr = "198.51.100.2".parse().unwrap();
        for _ in 0..1000 {
            assert!(limits.check("/web-abc_bg.wasm", ip).is_ok());
            assert!(limits.check("/app/trips", ip).is_ok());
        }
        assert!(limits.check("/api/me", ip).is_ok());
        for _ in 0..299 {
            limits.check("/health", ip).unwrap();
        }
        assert!(limits.check("/mcp", ip).is_err());
    }

    #[test]
    fn client_ip_uses_connect_by_default() {
        let headers = HeaderMap::new();
        let addr: SocketAddr = "203.0.113.9:443".parse().unwrap();
        assert_eq!(
            client_ip(&headers, Some(addr), false),
            "203.0.113.9".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn client_ip_uses_the_proxy_appended_xff_entry() {
        // The client sent "1.2.3.4"; the proxy appended the address it saw.
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("1.2.3.4, 198.51.100.4"),
        );
        let addr: SocketAddr = "203.0.113.9:443".parse().unwrap();
        assert_eq!(
            client_ip(&headers, Some(addr), true),
            "198.51.100.4".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn client_ip_prefers_x_real_ip() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("1.2.3.4"));
        headers.insert("x-real-ip", HeaderValue::from_static("198.51.100.7"));
        let addr: SocketAddr = "203.0.113.9:443".parse().unwrap();
        assert_eq!(
            client_ip(&headers, Some(addr), true),
            "198.51.100.7".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn client_ip_ignores_forwarded_headers_unless_trusted() {
        let mut headers = HeaderMap::new();
        headers.insert("x-real-ip", HeaderValue::from_static("198.51.100.7"));
        let addr: SocketAddr = "203.0.113.9:443".parse().unwrap();
        assert_eq!(
            client_ip(&headers, Some(addr), false),
            "203.0.113.9".parse::<IpAddr>().unwrap()
        );
    }
}
