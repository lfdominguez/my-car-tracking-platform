use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use time::Duration as TimeDuration;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::units::UnitSystem;

pub const SESSION_COOKIE: &str = "ctp_session";
pub const OAUTH_STATE_COOKIE: &str = "ctp_oauth_state";
const OAUTH_STATE_MAX_AGE_SECS: i64 = 600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionUser {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub avatar_url: Option<String>,
    pub session_id: String,
    pub unit_system: UnitSystem,
}

pub struct NewSessionMeta<'a> {
    pub ip: Option<&'a str>,
    pub user_agent: Option<&'a str>,
}

/// Session cookie name. Over https it carries the `__Host-` prefix, which browsers
/// only accept with Secure, Path=/ and no Domain: a sibling subdomain cannot plant
/// one (cookie tossing, e.g. signing a victim into the attacker's account). Only
/// that name is read when secure, so a tossed unprefixed cookie is ignored. Plain
/// http (local dev, tests) keeps the bare name, as browsers reject `__Host-` there.
pub fn session_cookie_name(secure: bool) -> &'static str {
    if secure {
        "__Host-ctp_session"
    } else {
        SESSION_COOKIE
    }
}

/// OAuth state cookie name; same rule as [`session_cookie_name`].
fn oauth_state_cookie_name(secure: bool) -> &'static str {
    if secure {
        "__Host-ctp_oauth_state"
    } else {
        OAUTH_STATE_COOKIE
    }
}

/// Removal cookies for both spellings of a name, so clearing also removes a
/// cookie set before the prefix existed.
fn clear_cookies(jar: CookieJar, names: [&'static str; 2]) -> CookieJar {
    names.into_iter().fold(jar, |jar, name| {
        let mut cookie = Cookie::new(name, "");
        cookie.set_path("/");
        cookie.make_removal();
        jar.add(cookie)
    })
}

pub fn session_is_idle(
    last_seen: chrono::DateTime<Utc>,
    idle_hours: i64,
    now: chrono::DateTime<Utc>,
) -> bool {
    now > last_seen + Duration::hours(idle_hours)
}

pub fn session_absolutely_expired(
    expires_at: chrono::DateTime<Utc>,
    now: chrono::DateTime<Utc>,
) -> bool {
    now > expires_at
}

pub fn should_touch_last_seen(
    last_seen: chrono::DateTime<Utc>,
    now: chrono::DateTime<Utc>,
) -> bool {
    now >= last_seen + Duration::seconds(60)
}

/// Public id of a session: the SHA-256 of its cookie token.
///
/// `sessions.id` stores this, never the token itself. It is what the sessions list,
/// the revoke URL and the audit log carry, so none of them hands out a working
/// cookie, and neither does a leaked database backup or log file.
pub fn session_public_id(token: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Create a session and set its cookie. Returns the session's public id (see
/// [`session_public_id`]); the token only ever travels in the cookie.
pub async fn create_session(
    state: &AppState,
    jar: CookieJar,
    user_id: Uuid,
    meta: NewSessionMeta<'_>,
) -> AppResult<(CookieJar, String)> {
    let secure = state.config.public_base_url.starts_with("https");
    // Signing in again from a browser that still holds a session replaces it,
    // rather than leaving the old row to linger until it expires.
    if let Some(old) = jar
        .get(session_cookie_name(secure))
        .map(|c| c.value())
        .filter(|v| !v.is_empty())
    {
        sqlx::query("DELETE FROM sessions WHERE id = $1")
            .bind(session_public_id(old))
            .execute(&state.pool)
            .await?;
    }

    let token = generate_session_id();
    let session_id = session_public_id(&token);
    let now = Utc::now();
    let expires_at = now + Duration::days(state.config.session_absolute_days);

    sqlx::query(
        r#"
        INSERT INTO sessions (id, user_id, expires_at, last_seen_at, ip, user_agent)
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
    )
    .bind(&session_id)
    .bind(user_id)
    .bind(expires_at)
    .bind(now)
    .bind(meta.ip)
    .bind(meta.user_agent)
    .execute(&state.pool)
    .await?;

    let cookie = build_session_cookie(
        &token,
        secure,
        TimeDuration::days(state.config.session_absolute_days),
    );
    Ok((jar.add(cookie), session_id))
}

/// Delete a session by its public id and clear the cookie.
pub async fn destroy_session(
    state: &AppState,
    jar: &CookieJar,
    session_id: String,
) -> AppResult<CookieJar> {
    sqlx::query("DELETE FROM sessions WHERE id = $1")
        .bind(&session_id)
        .execute(&state.pool)
        .await?;

    Ok(clear_session_cookie(jar.clone()))
}

/// Clear the session cookie without touching the database.
pub fn clear_session_cookie(jar: CookieJar) -> CookieJar {
    clear_cookies(jar, [SESSION_COOKIE, session_cookie_name(true)])
}

/// Delete one session owned by `user_id`. Returns whether a row was deleted.
pub async fn revoke_session_for_user(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    session_id: &str,
) -> AppResult<bool> {
    let res = sqlx::query("DELETE FROM sessions WHERE id = $1 AND user_id = $2")
        .bind(session_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

/// Delete all sessions for `user_id` except `keep_session_id`.
pub async fn revoke_other_sessions(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    keep_session_id: &str,
) -> AppResult<u64> {
    let res = sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND id <> $2")
        .bind(user_id)
        .bind(keep_session_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

/// Delete every session for `user_id`.
pub async fn revoke_all_sessions(pool: &sqlx::PgPool, user_id: Uuid) -> AppResult<u64> {
    let res = sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

/// Resolve the session cookie `token` to its user, expiring it if it is idle or
/// past its absolute lifetime.
pub async fn load_session_user(state: &AppState, token: &str) -> AppResult<Option<SessionUser>> {
    let public_id = session_public_id(token);
    let session_id = public_id.as_str();
    let row = sqlx::query_as::<_, SessionRow>(
        r#"
        SELECT s.id AS session_id, u.id, u.email, u.name, u.avatar_url, u.unit_system, s.expires_at, s.last_seen_at
        FROM sessions s
        JOIN users u ON u.id = s.user_id
        WHERE s.id = $1
        "#,
    )
    .bind(session_id)
    .fetch_optional(&state.pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let now = Utc::now();
    if session_absolutely_expired(row.expires_at, now)
        || session_is_idle(row.last_seen_at, state.config.session_idle_hours, now)
    {
        sqlx::query("DELETE FROM sessions WHERE id = $1")
            .bind(session_id)
            .execute(&state.pool)
            .await?;
        return Ok(None);
    }

    if should_touch_last_seen(row.last_seen_at, now) {
        sqlx::query("UPDATE sessions SET last_seen_at = $1 WHERE id = $2")
            .bind(now)
            .bind(session_id)
            .execute(&state.pool)
            .await?;
    }

    let unit_system = UnitSystem::parse(&row.unit_system).unwrap_or_default();

    Ok(Some(SessionUser {
        id: row.id,
        email: row.email,
        name: row.name,
        avatar_url: row.avatar_url,
        session_id: row.session_id,
        unit_system,
    }))
}

fn build_session_cookie(session_id: &str, secure: bool, max_age: TimeDuration) -> Cookie<'static> {
    let mut cookie = Cookie::new(session_cookie_name(secure), session_id.to_string());
    cookie.set_http_only(true);
    cookie.set_path("/");
    cookie.set_same_site(SameSite::Lax);
    cookie.set_secure(secure);
    cookie.set_max_age(max_age);
    cookie
}

pub fn set_oauth_state_cookie(jar: CookieJar, state: &str, secure: bool) -> CookieJar {
    let mut cookie = Cookie::new(oauth_state_cookie_name(secure), state.to_string());
    cookie.set_http_only(true);
    cookie.set_path("/");
    cookie.set_same_site(SameSite::Lax);
    cookie.set_secure(secure);
    cookie.set_max_age(TimeDuration::seconds(OAUTH_STATE_MAX_AGE_SECS));
    jar.add(cookie)
}

pub fn clear_oauth_state_cookie(jar: CookieJar) -> CookieJar {
    clear_cookies(jar, [OAUTH_STATE_COOKIE, oauth_state_cookie_name(true)])
}

pub fn oauth_state_from_jar(jar: &CookieJar, secure: bool) -> Option<String> {
    jar.get(oauth_state_cookie_name(secure))
        .map(|c| c.value().to_string())
        .filter(|v| !v.is_empty())
}

fn generate_session_id() -> String {
    use rand::Rng;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[derive(Debug, sqlx::FromRow)]
struct SessionRow {
    session_id: String,
    id: Uuid,
    email: String,
    name: String,
    avatar_url: Option<String>,
    unit_system: String,
    expires_at: chrono::DateTime<Utc>,
    last_seen_at: chrono::DateTime<Utc>,
}

// silence unused import warning in some builds
#[allow(dead_code)]
fn _use_app_error() -> AppError {
    AppError::Unauthorized
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn secure_cookies_use_the_host_prefix_with_its_required_attributes() {
        let c = build_session_cookie("t", true, TimeDuration::days(1));
        assert_eq!(c.name(), "__Host-ctp_session");
        // Browsers drop a __Host- cookie unless it is Secure, Path=/ and has no Domain.
        assert_eq!(c.secure(), Some(true));
        assert_eq!(c.path(), Some("/"));
        assert_eq!(c.domain(), None);
        assert_eq!(
            build_session_cookie("t", false, TimeDuration::days(1)).name(),
            "ctp_session"
        );
        let jar = set_oauth_state_cookie(CookieJar::new(), "s", true);
        assert_eq!(oauth_state_from_jar(&jar, true).as_deref(), Some("s"));
        assert_eq!(oauth_state_from_jar(&jar, false), None);
    }

    #[test]
    fn test_session_is_idle() {
        let now = Utc.with_ymd_and_hms(2023, 1, 1, 12, 0, 0).unwrap();
        let idle_hours = 2;

        // Last seen 1 hour ago -> not idle
        let last_seen = now - Duration::hours(1);
        assert!(!session_is_idle(last_seen, idle_hours, now));

        // Last seen 2 hours ago -> not idle (exactly on the boundary)
        let last_seen = now - Duration::hours(2);
        assert!(!session_is_idle(last_seen, idle_hours, now));

        // Last seen 2 hours and 1 second ago -> idle
        let last_seen = now - Duration::hours(2) - Duration::seconds(1);
        assert!(session_is_idle(last_seen, idle_hours, now));
    }

    #[test]
    fn test_session_absolutely_expired() {
        let now = Utc.with_ymd_and_hms(2023, 1, 1, 12, 0, 0).unwrap();

        // Expires in 1 hour -> not expired
        let expires_at = now + Duration::hours(1);
        assert!(!session_absolutely_expired(expires_at, now));

        // Expires now -> not expired (exactly on the boundary)
        let expires_at = now;
        assert!(!session_absolutely_expired(expires_at, now));

        // Expired 1 second ago -> expired
        let expires_at = now - Duration::seconds(1);
        assert!(session_absolutely_expired(expires_at, now));
    }

    #[test]
    fn test_should_touch_last_seen() {
        let now = Utc.with_ymd_and_hms(2023, 1, 1, 12, 0, 0).unwrap();

        // Last seen 59 seconds ago -> false
        let last_seen = now - Duration::seconds(59);
        assert!(!should_touch_last_seen(last_seen, now));

        // Last seen 60 seconds ago -> true
        let last_seen = now - Duration::seconds(60);
        assert!(should_touch_last_seen(last_seen, now));

        // Last seen 61 seconds ago -> true
        let last_seen = now - Duration::seconds(61);
        assert!(should_touch_last_seen(last_seen, now));
    }
}
