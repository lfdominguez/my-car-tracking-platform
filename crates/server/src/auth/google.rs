use axum::extract::{ConnectInfo, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_extra::extract::CookieJar;
use oauth2::basic::BasicClient;
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, HttpRequest, HttpResponse,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope, TokenResponse, TokenUrl,
};
use serde::Deserialize;
use std::net::SocketAddr;
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, actions};
use crate::auth::create_session;
use crate::auth::ensure_dev_user;
use crate::auth::session::{
    NewSessionMeta, clear_oauth_state_cookie, oauth_state_from_jar, set_oauth_state_cookie,
};
use crate::error::{AppError, AppResult};
use crate::http_client::outbound_client_no_redirect;
use crate::middleware::client_ip;
use crate::state::AppState;

pub fn google_auth_router() -> Router<AppState> {
    Router::new()
        .route("/auth/google", get(start_google))
        .route("/auth/google/callback", get(google_callback))
        .route("/auth/dev-login", post(dev_login))
}

async fn start_google(State(state): State<AppState>, jar: CookieJar) -> AppResult<Response> {
    if state.config.google_client_id.is_empty() {
        return Err(AppError::BadRequest(
            "GOOGLE_CLIENT_ID is not configured".into(),
        ));
    }
    let client = build_oauth_client(&state)?;
    // PKCE binds the authorization code to this browser: an intercepted code is
    // useless without the verifier, which never leaves our HttpOnly cookie.
    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
    let (auth_url, csrf) = client
        .authorize_url(CsrfToken::new_random)
        .add_scope(Scope::new("openid".into()))
        .add_scope(Scope::new("email".into()))
        .add_scope(Scope::new("profile".into()))
        .set_pkce_challenge(pkce_challenge)
        .url();
    let secure = state.config.public_base_url.starts_with("https");
    let cookie = encode_oauth_cookie(
        &state.config.session_secret,
        csrf.secret(),
        pkce_verifier.secret(),
    );
    let jar = set_oauth_state_cookie(jar, &cookie, secure);
    Ok((jar, Redirect::temporary(auth_url.as_str())).into_response())
}

#[derive(Debug, Deserialize)]
struct CallbackQuery {
    code: String,
    state: Option<String>,
}

async fn google_callback(
    State(state): State<AppState>,
    client: crate::audit::ClientMeta,
    connect_info: ConnectInfo<SocketAddr>,
    jar: CookieJar,
    headers: HeaderMap,
    query: Query<CallbackQuery>,
) -> AppResult<Response> {
    let result =
        google_callback_inner(State(state.clone()), connect_info, jar, headers, query).await;
    // Failed sign-ins (bad state, unverified email, token exchange errors) were
    // invisible; record them without a user so repeated attempts show up.
    if let Err(e) = &result {
        let reason: String = e.to_string().chars().take(200).collect();
        audit::record(
            &state.pool,
            AuditEvent {
                user_id: None,
                actor_session_id: None,
                action: actions::AUTH_LOGIN_FAILED,
                resource_type: None,
                resource_id: None,
                ip: Some(&client.ip),
                user_agent: client.user_agent.as_deref(),
                meta: serde_json::json!({ "method": "google", "reason": reason }),
            },
        )
        .await;
    }
    result
}

async fn google_callback_inner(
    State(state): State<AppState>,
    connect_info: ConnectInfo<SocketAddr>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> AppResult<Response> {
    let secure = state.config.public_base_url.starts_with("https");
    let cookie = oauth_state_from_jar(&jar, secure)
        .and_then(|c| decode_oauth_cookie(&state.config.session_secret, &c));
    let query_state = q.state.as_deref();
    let Some((cookie_state, pkce_verifier)) = cookie else {
        return Err(AppError::BadRequest(
            "invalid or missing OAuth state".into(),
        ));
    };
    if !oauth_state_matches(Some(&cookie_state), query_state) {
        return Err(AppError::BadRequest(
            "invalid or missing OAuth state".into(),
        ));
    }

    let client = build_oauth_client(&state)?;
    let http = outbound_client_no_redirect().map_err(|e| AppError::internal(e.to_string()))?;
    let adapter = |req: HttpRequest| reqwest_oauth2_adapter(http.clone(), req);
    let token = client
        .exchange_code(AuthorizationCode::new(q.code))
        .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier))
        .request_async(&adapter)
        .await
        .map_err(|e| AppError::internal(format!("token exchange failed: {e}")))?;

    let access_token = token.access_token().secret();
    let profile = fetch_google_profile(access_token).await?;
    if profile.email_verified != Some(true) {
        return Err(AppError::BadRequest(
            "Google account email is not verified".into(),
        ));
    }
    let user_id = upsert_google_user(&state, &profile).await?;
    let jar = clear_oauth_state_cookie(jar);

    let ip = client_ip(
        &headers,
        Some(connect_info.0),
        state.config.trust_forwarded_headers,
    );
    let ip_str = ip.to_string();
    let user_agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok());

    let meta = NewSessionMeta {
        ip: Some(&ip_str),
        user_agent,
    };

    crate::notifications::notify_if_new_sign_in(&state.pool, user_id, &ip_str, user_agent).await;
    let (jar, session_id) = create_session(&state, jar, user_id, meta).await?;
    audit::record(
        &state.pool,
        AuditEvent {
            user_id: Some(user_id),
            actor_session_id: Some(&session_id),
            action: actions::AUTH_LOGIN,
            resource_type: None,
            resource_id: None,
            ip: Some(&ip_str),
            user_agent,
            meta: serde_json::json!({ "method": "google" }),
        },
    )
    .await;
    Ok((jar, Redirect::temporary("/app")).into_response())
}

/// Constant-time compare of OAuth CSRF cookie vs query `state`.
/// MAC over the OAuth cookie so a planted cookie (e.g. from a sibling subdomain)
/// cannot pair an attacker-chosen state with an attacker-known PKCE verifier.
fn oauth_cookie_mac(secret: &str, payload: &str) -> String {
    let key = blake3::derive_key("ctp oauth cookie v1", secret.as_bytes());
    blake3::keyed_hash(&key, payload.as_bytes())
        .to_hex()
        .to_string()
}

/// `state.verifier.mac` — all three parts are URL-safe base64 or hex, so `.` is
/// an unambiguous separator.
pub fn encode_oauth_cookie(secret: &str, state: &str, verifier: &str) -> String {
    let payload = format!("{state}.{verifier}");
    let mac = oauth_cookie_mac(secret, &payload);
    format!("{payload}.{mac}")
}

/// Inverse of [`encode_oauth_cookie`]; `None` if malformed or the MAC is wrong.
pub fn decode_oauth_cookie(secret: &str, cookie: &str) -> Option<(String, String)> {
    let (payload, mac) = cookie.rsplit_once('.')?;
    let (state, verifier) = payload.split_once('.')?;
    let expected = oauth_cookie_mac(secret, payload);
    if state.is_empty()
        || verifier.is_empty()
        || !bool::from(expected.as_bytes().ct_eq(mac.as_bytes()))
    {
        return None;
    }
    Some((state.to_string(), verifier.to_string()))
}

pub fn oauth_state_matches(cookie_state: Option<&str>, query_state: Option<&str>) -> bool {
    match (cookie_state, query_state) {
        (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() && a.len() == b.len() => {
            bool::from(a.as_bytes().ct_eq(b.as_bytes()))
        }
        _ => false,
    }
}

#[derive(Debug, Deserialize)]
struct DevLoginRequest {
    email: String,
    name: Option<String>,
}

async fn dev_login(
    State(state): State<AppState>,
    connect_info: ConnectInfo<SocketAddr>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(body): Json<DevLoginRequest>,
) -> AppResult<Response> {
    if !state.config.allow_dev_login {
        return Err(AppError::Forbidden);
    }
    let name = body.name.unwrap_or_else(|| body.email.clone());
    let user_id = ensure_dev_user(&state.pool, &body.email, &name).await?;

    let ip = client_ip(
        &headers,
        Some(connect_info.0),
        state.config.trust_forwarded_headers,
    );
    let ip_str = ip.to_string();
    let user_agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok());

    let meta = NewSessionMeta {
        ip: Some(&ip_str),
        user_agent,
    };

    let (jar, session_id) = create_session(&state, jar, user_id, meta).await?;
    audit::record(
        &state.pool,
        AuditEvent {
            user_id: Some(user_id),
            actor_session_id: Some(&session_id),
            action: actions::AUTH_LOGIN,
            resource_type: None,
            resource_id: None,
            ip: Some(&ip_str),
            user_agent,
            meta: serde_json::json!({ "method": "dev" }),
        },
    )
    .await;
    Ok((
        jar,
        Json(serde_json::json!({ "ok": true, "user_id": user_id })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
struct GoogleProfile {
    sub: String,
    email: String,
    email_verified: Option<bool>,
    name: Option<String>,
    picture: Option<String>,
}

async fn fetch_google_profile(access_token: &str) -> AppResult<GoogleProfile> {
    let client = outbound_client_no_redirect().map_err(|e| AppError::internal(e.to_string()))?;
    let resp = client
        .get("https://openidconnect.googleapis.com/v1/userinfo")
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|e| AppError::internal(format!("userinfo request failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(AppError::internal(format!(
            "userinfo status {}",
            resp.status()
        )));
    }
    resp.json::<GoogleProfile>()
        .await
        .map_err(|e| AppError::internal(format!("userinfo parse failed: {e}")))
}

/// Bridge reqwest 0.13 to oauth2 5's `Fn(HttpRequest) -> Future` blanket impl.
/// oauth2 5 bundles reqwest 0.12 support only; we adapt manually to keep reqwest 0.13.
async fn reqwest_oauth2_adapter(
    client: reqwest::Client,
    req: HttpRequest,
) -> Result<HttpResponse, reqwest::Error> {
    let method = req.method().clone();
    let url = req.uri().to_string();
    let req_headers = req.headers().clone();
    let body = req.into_body();

    let mut rb = client.request(method, url);
    for (name, value) in &req_headers {
        rb = rb.header(name, value);
    }
    if !body.is_empty() {
        rb = rb.body(body);
    }

    let resp = rb.send().await?;
    let status = resp.status();
    let version = resp.version();
    let resp_headers = resp.headers().clone();
    let bytes = resp.bytes().await?.to_vec();

    let mut builder = axum::http::Response::builder()
        .status(status)
        .version(version);
    for (name, value) in &resp_headers {
        builder = builder.header(name, value);
    }
    Ok(builder
        .body(bytes)
        .expect("valid HTTP response from reqwest"))
}

async fn upsert_google_user(state: &AppState, profile: &GoogleProfile) -> AppResult<Uuid> {
    let id = Uuid::new_v4();
    let name = profile.name.clone().unwrap_or_default();
    let row = sqlx::query_scalar::<_, Uuid>(
        r#"
        INSERT INTO users (id, google_sub, email, name, avatar_url)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (google_sub) DO UPDATE
          SET email = EXCLUDED.email,
              name = EXCLUDED.name,
              avatar_url = EXCLUDED.avatar_url
        RETURNING id
        "#,
    )
    .bind(id)
    .bind(&profile.sub)
    .bind(&profile.email)
    .bind(&name)
    .bind(&profile.picture)
    .fetch_one(&state.pool)
    .await?;
    Ok(row)
}

type OAuthClient = oauth2::Client<
    oauth2::StandardErrorResponse<oauth2::basic::BasicErrorResponseType>,
    oauth2::StandardTokenResponse<oauth2::EmptyExtraTokenFields, oauth2::basic::BasicTokenType>,
    oauth2::StandardTokenIntrospectionResponse<
        oauth2::EmptyExtraTokenFields,
        oauth2::basic::BasicTokenType,
    >,
    oauth2::StandardRevocableToken,
    oauth2::StandardErrorResponse<oauth2::RevocationErrorResponseType>,
    oauth2::EndpointSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointSet,
>;

fn build_oauth_client(state: &AppState) -> AppResult<OAuthClient> {
    let client_id = ClientId::new(state.config.google_client_id.clone());
    let client_secret = ClientSecret::new(state.config.google_client_secret.clone());
    let auth_url = AuthUrl::new("https://accounts.google.com/o/oauth2/v2/auth".into())
        .map_err(|e| AppError::internal(e.to_string()))?;
    let token_url = TokenUrl::new("https://oauth2.googleapis.com/token".into())
        .map_err(|e| AppError::internal(e.to_string()))?;
    let redirect = RedirectUrl::new(state.config.google_redirect_url.clone())
        .map_err(|e| AppError::internal(e.to_string()))?;

    let client = BasicClient::new(client_id)
        .set_client_secret(client_secret)
        .set_auth_uri(auth_url)
        .set_token_uri(token_url)
        .set_redirect_uri(redirect);
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::{decode_oauth_cookie, encode_oauth_cookie, oauth_state_matches};

    #[test]
    fn oauth_cookie_round_trips_and_rejects_tampering() {
        let c = encode_oauth_cookie("secret", "st-ate_1", "verifier-XYZ_2");
        assert_eq!(
            decode_oauth_cookie("secret", &c),
            Some(("st-ate_1".into(), "verifier-XYZ_2".into()))
        );
        assert_eq!(decode_oauth_cookie("other-secret", &c), None);
        let forged = c.replacen("st-ate_1", "attacker", 1);
        assert_eq!(decode_oauth_cookie("secret", &forged), None);
        assert_eq!(decode_oauth_cookie("secret", "plain-state"), None);
    }

    #[test]
    fn oauth_state_requires_both_sides() {
        assert!(!oauth_state_matches(None, Some("abc")));
        assert!(!oauth_state_matches(Some("abc"), None));
        assert!(!oauth_state_matches(Some(""), Some("")));
    }

    #[test]
    fn oauth_state_accepts_equal() {
        assert!(oauth_state_matches(
            Some("csrf-token-1"),
            Some("csrf-token-1")
        ));
        assert!(!oauth_state_matches(
            Some("csrf-token-1"),
            Some("csrf-token-2")
        ));
    }
}
