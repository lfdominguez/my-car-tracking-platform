//! Integration tests for Android wire-compatible ingest.
//! Requires DATABASE_URL pointing at Postgres+PostGIS.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::json;
use server::build_router;
use server::config::Config;
use server::db;
use server::devices::{hash_token, issue_plaintext_token};
use server::state::AppState;
use uuid::Uuid;

fn test_config(database_url: String) -> Config {
    Config {
        database_url,
        listen_addr: "127.0.0.1:0".parse().unwrap(),
        public_base_url: "http://127.0.0.1:8080".into(),
        session_secret: "test-secret".into(),
        session_idle_hours: 168,
        session_absolute_days: 14,
        secrets_key: "test-secrets-key".into(),
        secrets_key_previous: None,
        secrets_key_version: 2,
        google_client_id: String::new(),
        google_client_secret: String::new(),
        google_redirect_url: "http://127.0.0.1:8080/auth/google/callback".into(),
        upload_dir: std::env::temp_dir().join("ctp-test-uploads"),
        device_token_pepper: "pepper".into(),
        allow_dev_login: true,
        is_local_dev: true,
        trust_forwarded_headers: false,
        overpass_url: "http://127.0.0.1:9/overpass".into(),
        csp_cloudflare_analytics: false,
        trip_stale_finish_after_secs: 7200,
        ocr_url: None,
        ocr_allowed_users: Vec::new(),
    }
}

async fn setup() -> Option<(String, reqwest::Client, String, Uuid, sqlx::PgPool)> {
    let database_url = std::env::var("DATABASE_URL").ok()?;
    let config = test_config(database_url.clone());
    let _ = std::fs::create_dir_all(&config.upload_dir);
    let pool = db::connect(&config.database_url).await.ok()?;
    let _ = db::ensure_postgis(&pool).await;
    db::migrate(&pool).await.ok()?;

    // seed user, car, device
    let user_id = Uuid::new_v4();
    let car_id = Uuid::new_v4();
    let device_id = Uuid::new_v4();
    let token = issue_plaintext_token();
    let token_hash = hash_token(&token, &config.device_token_pepper);

    sqlx::query(
        "INSERT INTO users (id, google_sub, email, name) VALUES ($1,$2,$3,$4)
         ON CONFLICT DO NOTHING",
    )
    .bind(user_id)
    .bind(format!("test-{}", user_id))
    .bind(format!("u-{}@example.com", user_id))
    .bind("Tester")
    .execute(&pool)
    .await
    .ok()?;

    sqlx::query(
        "INSERT INTO cars (id, owner_user_id, name, fuel_type, stoich_afr, density_gl, displacement_l, ve)
         VALUES ($1,$2,'Test Car','E10',14.08,745.0,1.0,0.85)",
    )
    .bind(car_id)
    .bind(user_id)
    .execute(&pool)
    .await
    .ok()?;

    sqlx::query(
        "INSERT INTO devices (id, car_id, name, token_hash, token_prefix)
         VALUES ($1,$2,'phone',$3,$4)",
    )
    .bind(device_id)
    .bind(car_id)
    .bind(&token_hash)
    .bind(token.chars().take(8).collect::<String>())
    .execute(&pool)
    .await
    .ok()?;

    let pool_for_tests = pool.clone();
    let state = AppState::new(pool, config);
    let app = build_router(state, std::env::temp_dir().join("ctp-test-uploads"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.ok()?;
    let addr = listener.local_addr().ok()?;
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    tokio::time::sleep(Duration::from_millis(100)).await;

    let base = format!("http://{}", addr);
    let client = reqwest::Client::new();
    Some((base, client, token, car_id, pool_for_tests))
}

async fn track_count(pool: &sqlx::PgPool, car_id: Uuid, started_at: DateTime<Utc>) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*)::bigint FROM tracks
        WHERE car_id = $1 AND legacy_key = $2
        "#,
    )
    .bind(car_id)
    .bind(started_at)
    .fetch_one(pool)
    .await
    .unwrap_or(-1)
}

async fn track_id_for(pool: &sqlx::PgPool, car_id: Uuid, started_at: DateTime<Utc>) -> Uuid {
    sqlx::query_scalar("SELECT id FROM tracks WHERE car_id = $1 AND legacy_key = $2")
        .bind(car_id)
        .bind(started_at)
        .fetch_one(pool)
        .await
        .expect("track row")
}

fn job_ctx(pool: &sqlx::PgPool) -> server::jobs::JobCtx {
    let keyring = server::crypto::KeyRing::from_config("test-secrets-key".into(), None, 2);
    server::jobs::JobCtx::new(pool, &keyring, "http://127.0.0.1:9/overpass")
}

/// Wait until the `finalize` job kicked by /stop has finished its first pass, so a
/// test can rewrite the row without racing the background worker.
async fn wait_finalize_idle(pool: &sqlx::PgPool, track_id: Uuid) -> Option<String> {
    for _ in 0..100 {
        let status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM track_jobs WHERE track_id = $1 AND kind = 'finalize'",
        )
        .bind(track_id)
        .fetch_optional(pool)
        .await
        .unwrap();
        if status.as_deref() != Some("running") {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("finalize job never left 'running'");
}

/// Pretend the late-sample grace window has passed and run the due jobs.
async fn expire_grace_and_finalize(pool: &sqlx::PgPool, track_id: Uuid) {
    wait_finalize_idle(pool, track_id).await;
    sqlx::query("UPDATE tracks SET finished_at = finished_at - interval '49 hours' WHERE id = $1")
        .bind(track_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE track_jobs SET status = 'queued', run_after = NOW()
         WHERE track_id = $1 AND kind = 'finalize'",
    )
    .bind(track_id)
    .execute(pool)
    .await
    .unwrap();
    server::jobs::run_due_for(&job_ctx(pool), &[track_id])
        .await
        .unwrap();
}

#[tokio::test]
async fn health_is_public() {
    let Some((base, client, _, _, _)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let resp = client.get(format!("{base}/health")).send().await.unwrap();
    assert!(resp.status().is_success());
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");
}

#[tokio::test]
async fn ingest_happy_path_and_duplicate() {
    let Some((base, client, token, car_id, pool)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };

    let start = Utc::now();
    let tracking_id = start.to_rfc3339();

    let resp = client
        .post(format!("{base}/api/track/start"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "timestamp_start": start }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "start: {}", resp.status());

    let sample = json!({
        "tracking_id": tracking_id,
        "recorded_at": start.timestamp_millis(),
        "lat": -23.5,
        "lon": -46.6,
        "acc": 5.0,
        "vehicle_speed_kph": 40.0,
        "vehicle_engine_rpm": 2000.0
    });
    let sample2 = json!({
        "tracking_id": tracking_id,
        "recorded_at": start.timestamp_millis() + 1000,
        "lat": -23.501,
        "lon": -46.6,
        "acc": 5.0,
        "vehicle_speed_kph": 42.0,
        "vehicle_engine_rpm": 2100.0
    });

    let resp = client
        .post(format!("{base}/api/track/samples"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "samples": [sample.clone(), sample] }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["accepted"], 1);
    assert_eq!(body["rejected"][0]["reason"], "duplicate");

    // Second distinct point so the trip is not auto-purged as empty (≤1 point).
    let resp = client
        .post(format!("{base}/api/track/sample"))
        .header("Authorization", format!("Basic {token}"))
        .json(&sample2)
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());

    let resp = client
        .post(format!("{base}/api/track/stop"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "id": tracking_id }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());

    assert_eq!(
        track_count(&pool, car_id, start).await,
        1,
        "multi-point trip must remain after stop"
    );
}

#[tokio::test]
async fn bad_token_rejected() {
    let Some((base, client, _, _, _)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let resp = client
        .post(format!("{base}/api/track/start"))
        .header("Authorization", "Basic not-a-real-token")
        .json(&json!({ "timestamp_start": Utc::now() }))
        .send()
        .await
        .unwrap();
    assert!(
        resp.status() == reqwest::StatusCode::FORBIDDEN
            || resp.status() == reqwest::StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn unknown_tracking_id_rejected_in_batch() {
    let Some((base, client, token, _, _)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let sample = json!({
        "tracking_id": "1999-01-01T00:00:00Z",
        "recorded_at": 0,
        "lat": 1.0,
        "lon": 2.0,
        "acc": 1.0
    });
    let resp = client
        .post(format!("{base}/api/track/samples"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "samples": [sample] }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["accepted"], 0);
    assert_eq!(body["rejected"][0]["reason"], "unknown_tracking_id");
}

#[tokio::test]
async fn batch_over_max_rejected() {
    let Some((base, client, token, _, _)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let n = server::ingest::MAX_BATCH_SAMPLES + 1;
    let samples: Vec<serde_json::Value> = (0..n)
        .map(|i| {
            json!({
                "tracking_id": "1999-01-01T00:00:00Z",
                "recorded_at": i as i64,
                "lat": 1.0,
                "lon": 2.0,
                "acc": 1.0
            })
        })
        .collect();
    let resp = client
        .post(format!("{base}/api/track/samples"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "samples": samples }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::BAD_REQUEST);
    let body: serde_json::Value = resp.json().await.unwrap();
    let err = body["error"].as_str().unwrap_or_default();
    assert!(err.contains("batch too large"), "unexpected error: {err}");
}

#[tokio::test]
async fn finished_track_late_samples_accepted_within_window() {
    let Some((base, client, token, _, _)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };

    let started_at = Utc::now();
    let tracking_id = started_at.to_rfc3339();

    let start = client
        .post(format!("{base}/api/track/start"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "timestamp_start": started_at }))
        .send()
        .await
        .unwrap();
    assert!(start.status().is_success(), "start: {}", start.status());

    // Need ≥2 points so auto-remove does not purge the finished track.
    for i in 0..2 {
        let sample = json!({
            "tracking_id": tracking_id,
            "recorded_at": started_at.timestamp_millis() + i * 1000,
            "lat": 48.1 + (i as f64) * 0.001,
            "lon": 11.5,
            "acc": 3.0
        });
        let resp = client
            .post(format!("{base}/api/track/sample"))
            .header("Authorization", format!("Basic {token}"))
            .json(&sample)
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "sample {i}: {}", resp.status());
    }

    let stop = client
        .post(format!("{base}/api/track/stop"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "id": tracking_id }))
        .send()
        .await
        .unwrap();
    assert!(stop.status().is_success(), "stop failed: {}", stop.status());

    // Late queue drain: point recorded during the trip after /stop.
    let sample = json!({
        "tracking_id": tracking_id,
        "recorded_at": started_at.timestamp_millis() + 5000,
        "lat": 48.105,
        "lon": 11.51,
        "acc": 3.0
    });
    let resp = client
        .post(format!("{base}/api/track/samples"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "samples": [sample] }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["accepted"], 1,
        "late in-window sample must be accepted: {body}"
    );
    assert!(
        body["rejected"]
            .as_array()
            .map(|a| a.is_empty())
            .unwrap_or(false)
    );
}

#[tokio::test]
async fn late_samples_after_stop_extend_finished_at() {
    let Some((base, client, token, car_id, pool)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let auth = format!("Basic {token}");
    // Drove 10 minutes ago; /stop reaches the server while most samples are queued.
    // Whole seconds, so the millisecond sample clock lines up with started_at exactly.
    let started_at =
        chrono::SubsecRound::trunc_subsecs(Utc::now() - chrono::Duration::minutes(10), 0);
    let tracking_id = started_at.to_rfc3339();
    let post = |path: &str, body: serde_json::Value| {
        client
            .post(format!("{base}{path}"))
            .header("Authorization", &auth)
            .json(&body)
            .send()
    };
    let sample = |secs: i64| {
        json!({
            "tracking_id": tracking_id,
            "recorded_at": started_at.timestamp_millis() + secs * 1000,
            "lat": 48.1 + secs as f64 * 0.0001,
            "lon": 11.5,
            "acc": 3.0
        })
    };

    assert!(
        post("/api/track/start", json!({ "timestamp_start": started_at }))
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let resp = post(
        "/api/track/samples",
        json!({ "samples": [sample(0), sample(1)] }),
    )
    .await
    .unwrap();
    assert!(resp.status().is_success());
    assert!(
        post("/api/track/stop", json!({ "id": tracking_id }))
            .await
            .unwrap()
            .status()
            .is_success()
    );

    // The queue drains: the rest of the drive, up to 5 minutes in.
    let resp = post(
        "/api/track/samples",
        json!({ "samples": [sample(120), sample(300)] }),
    )
    .await
    .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["accepted"], 2, "{body}");

    let (started, finished): (DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "SELECT started_at, finished_at FROM tracks WHERE car_id = $1 AND legacy_key = $2",
    )
    .bind(car_id)
    .bind(started_at)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (finished - started).num_seconds(),
        300,
        "finished_at follows the newest point, not the one before /stop"
    );
}

#[tokio::test]
async fn finished_track_samples_far_outside_window_rejected() {
    let Some((base, client, token, _, _)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };

    let started_at = Utc::now() - chrono::Duration::hours(72);
    let tracking_id = started_at.to_rfc3339();

    let start = client
        .post(format!("{base}/api/track/start"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "timestamp_start": started_at }))
        .send()
        .await
        .unwrap();
    assert!(start.status().is_success(), "start: {}", start.status());

    for i in 0..2 {
        let sample = json!({
            "tracking_id": tracking_id,
            "recorded_at": started_at.timestamp_millis() + i * 1000,
            "lat": 48.2 + (i as f64) * 0.001,
            "lon": 11.6,
            "acc": 3.0
        });
        let resp = client
            .post(format!("{base}/api/track/sample"))
            .header("Authorization", format!("Basic {token}"))
            .json(&sample)
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "sample {i}: {}", resp.status());
    }

    let stop = client
        .post(format!("{base}/api/track/stop"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "id": tracking_id }))
        .send()
        .await
        .unwrap();
    assert!(stop.status().is_success(), "stop failed: {}", stop.status());

    // Far after finished_at + 48h grace (finished_at is set at stop ≈ now).
    let sample = json!({
        "tracking_id": tracking_id,
        "recorded_at": (Utc::now() + chrono::Duration::hours(49)).timestamp_millis(),
        "lat": 48.2,
        "lon": 11.6,
        "acc": 3.0
    });
    let resp = client
        .post(format!("{base}/api/track/samples"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "samples": [sample] }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["accepted"], 0,
        "out-of-window late sample must be rejected: {body}"
    );
    assert_eq!(body["rejected"][0]["reason"], "track_finished");
}

#[tokio::test]
async fn empty_trip_is_purged_after_grace_not_on_stop() {
    let Some((base, client, token, car_id, pool)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let start = Utc::now();
    let tracking_id = start.to_rfc3339();

    let resp = client
        .post(format!("{base}/api/track/start"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "timestamp_start": start }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());

    assert_eq!(track_count(&pool, car_id, start).await, 1);

    let resp = client
        .post(format!("{base}/api/track/stop"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "id": tracking_id }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());

    // The phone may still be holding queued samples, so /stop alone must not
    // delete the trip ...
    assert_eq!(
        track_count(&pool, car_id, start).await,
        1,
        "an empty trip must survive /stop while late samples may still arrive"
    );
    // ... but once the grace window passes with nothing arriving, it goes.
    let track_id = track_id_for(&pool, car_id, start).await;
    expire_grace_and_finalize(&pool, track_id).await;
    assert_eq!(
        track_count(&pool, car_id, start).await,
        0,
        "empty trip must be purged after the grace window"
    );
}

#[tokio::test]
async fn stop_with_one_point_purges_track() {
    let Some((base, client, token, car_id, pool)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let start = Utc::now();
    let tracking_id = start.to_rfc3339();

    assert!(
        client
            .post(format!("{base}/api/track/start"))
            .header("Authorization", format!("Basic {token}"))
            .json(&json!({ "timestamp_start": start }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );

    let sample = json!({
        "tracking_id": tracking_id,
        "recorded_at": start.timestamp_millis(),
        "lat": -23.5,
        "lon": -46.6,
        "acc": 5.0,
        "vehicle_speed_kph": 10.0
    });
    assert!(
        client
            .post(format!("{base}/api/track/sample"))
            .header("Authorization", format!("Basic {token}"))
            .json(&sample)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );

    assert!(
        client
            .post(format!("{base}/api/track/stop"))
            .header("Authorization", format!("Basic {token}"))
            .json(&json!({ "id": tracking_id }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );

    assert_eq!(track_count(&pool, car_id, start).await, 1);
    let track_id = track_id_for(&pool, car_id, start).await;
    expire_grace_and_finalize(&pool, track_id).await;
    assert_eq!(
        track_count(&pool, car_id, start).await,
        0,
        "single-point trip must be purged after the grace window"
    );
}

/// Regression for the offline drive: the phone calls /stop before uploading its
/// queue. The trip must survive, take the late batch, and not be purged later.
#[tokio::test]
async fn stop_before_queue_drain_keeps_the_trip() {
    let Some((base, client, token, car_id, pool)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let start = Utc::now();
    let tracking_id = start.to_rfc3339();

    let ok = |r: reqwest::Response| r.status().is_success();
    assert!(ok(client
        .post(format!("{base}/api/track/start"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "timestamp_start": start }))
        .send()
        .await
        .unwrap()));
    assert!(ok(client
        .post(format!("{base}/api/track/stop"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "id": tracking_id }))
        .send()
        .await
        .unwrap()));

    let samples: Vec<_> = (0..5)
        .map(|i| {
            json!({
                "tracking_id": tracking_id,
                "recorded_at": start.timestamp_millis() + i * 1000,
                "lat": -23.5 + (i as f64) * 0.001,
                "lon": -46.6,
                "acc": 5.0,
                "vehicle_speed_kph": 40.0
            })
        })
        .collect();
    let resp = client
        .post(format!("{base}/api/track/samples"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "samples": samples }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["accepted"], 5, "late batch must land: {body}");

    let track_id = track_id_for(&pool, car_id, start).await;
    expire_grace_and_finalize(&pool, track_id).await;
    assert_eq!(
        track_count(&pool, car_id, start).await,
        1,
        "a trip that filled up after /stop must never be purged"
    );
    let queued: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM track_jobs
         WHERE track_id = $1 AND kind IN ('route_opt', 'traffic')",
    )
    .bind(track_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        queued, 2,
        "post-finish analysis must be queued for the filled trip"
    );
}

#[tokio::test]
async fn stop_with_two_points_keeps_finished_track() {
    let Some((base, client, token, car_id, pool)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let start = Utc::now();
    let tracking_id = start.to_rfc3339();

    assert!(
        client
            .post(format!("{base}/api/track/start"))
            .header("Authorization", format!("Basic {token}"))
            .json(&json!({ "timestamp_start": start }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );

    for i in 0..2 {
        let sample = json!({
            "tracking_id": tracking_id,
            "recorded_at": start.timestamp_millis() + i * 1000,
            "lat": -23.5 + (i as f64) * 0.001,
            "lon": -46.6,
            "acc": 5.0,
            "vehicle_speed_kph": 40.0
        });
        assert!(
            client
                .post(format!("{base}/api/track/sample"))
                .header("Authorization", format!("Basic {token}"))
                .json(&sample)
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
    }

    assert!(
        client
            .post(format!("{base}/api/track/stop"))
            .header("Authorization", format!("Basic {token}"))
            .json(&json!({ "id": tracking_id }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );

    let row: Option<(bool, i64)> = sqlx::query_as(
        r#"
        SELECT t.finished, (SELECT COUNT(*)::bigint FROM track_points p WHERE p.track_id = t.id)
        FROM tracks t
        WHERE t.car_id = $1 AND t.legacy_key = $2
        "#,
    )
    .bind(car_id)
    .bind(start)
    .fetch_optional(&pool)
    .await
    .unwrap();
    let (finished, pts) = row.expect("track must remain");
    assert!(finished);
    assert_eq!(pts, 2);
}

// silence unused warnings in skip path
#[allow(dead_code)]
fn _types(_: SocketAddr, _: Arc<()>) {}

#[tokio::test]
async fn batch_accepts_samples_without_gps() {
    let Some((base, client, token, car_id, pool)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };

    let start = Utc::now();
    let tracking_id = start.to_rfc3339();

    let resp = client
        .post(format!("{base}/api/track/start"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "timestamp_start": start }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "start: {}", resp.status());

    // The client omits lat/lon/acc entirely (kotlinx `explicitNulls = false`)
    // whenever it has no fresh, accurate fix. A mixed batch must be fully
    // accepted — before GPS became optional this failed deserialization and
    // took the GPS-bearing samples down with it.
    let with_fix = json!({
        "tracking_id": tracking_id,
        "recorded_at": start.timestamp_millis(),
        "lat": -23.5,
        "lon": -46.6,
        "acc": 5.0,
        "vehicle_speed_kph": 40.0,
        "vehicle_engine_rpm": 2000.0
    });
    let no_fix = json!({
        "tracking_id": tracking_id,
        "recorded_at": start.timestamp_millis() + 1000,
        "vehicle_speed_kph": 0.0,
        "vehicle_engine_rpm": 820.0,
        "engine_coolant_temp_c": 71.0
    });

    let resp = client
        .post(format!("{base}/api/track/samples"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "samples": [with_fix, no_fix] }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "samples: {}", resp.status());
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["accepted"], 2, "rejected: {}", body["rejected"]);

    let track_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tracks WHERE car_id = $1 AND legacy_key = $2")
            .bind(car_id)
            .bind(start)
            .fetch_one(&pool)
            .await
            .unwrap();

    // The fixless row is stored with NULL geography and the "unknown accuracy"
    // sentinel, while its engine telemetry survives intact.
    let (acc, rpm): (f64, Option<f64>) = sqlx::query_as(
        "SELECT gps_acc_m, vehicle_engine_rpm FROM track_points \
         WHERE track_id = $1 AND gps IS NULL",
    )
    .bind(track_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(acc, -1.0);
    assert_eq!(rpm, Some(820.0));

    let with_gps: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM track_points WHERE track_id = $1 AND gps IS NOT NULL",
    )
    .bind(track_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(with_gps, 1);

    // Half a coordinate pair is still a client bug.
    let half_fix = json!({
        "tracking_id": tracking_id,
        "recorded_at": start.timestamp_millis() + 2000,
        "lat": -23.5
    });
    let resp = client
        .post(format!("{base}/api/track/samples"))
        .header("Authorization", format!("Basic {token}"))
        .json(&json!({ "samples": [half_fix] }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["accepted"], 0);
    assert_eq!(body["rejected"][0]["reason"], "invalid_coords");
}

/// The batch insert reports duplicates per sample: a timestamp repeated inside one
/// batch, and a whole batch resent after a lost response.
#[tokio::test]
async fn batch_reports_in_batch_and_resent_duplicates() {
    let Some((base, client, token, _car_id, _pool)) = setup().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let start = Utc::now();
    let tracking_id = start.to_rfc3339();
    assert!(
        client
            .post(format!("{base}/api/track/start"))
            .header("Authorization", format!("Basic {token}"))
            .json(&json!({ "timestamp_start": start }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );

    let at = |i: i64| start.timestamp_millis() + i * 1000;
    let sample = |ms: i64| json!({ "tracking_id": tracking_id, "recorded_at": ms, "vehicle_speed_kph": 30.0 });
    let batch = json!({ "samples": [sample(at(0)), sample(at(1)), sample(at(1)), sample(at(2))] });
    let post = || {
        client
            .post(format!("{base}/api/track/samples"))
            .header("Authorization", format!("Basic {token}"))
            .json(&batch)
            .send()
    };

    let body: serde_json::Value = post().await.unwrap().json().await.unwrap();
    assert_eq!(body["accepted"], 3, "{body}");
    assert_eq!(body["rejected"][0]["reason"], "duplicate");
    assert_eq!(body["rejected"][0]["recorded_at"], at(1));

    let body: serde_json::Value = post().await.unwrap().json().await.unwrap();
    assert_eq!(body["accepted"], 0, "{body}");
    assert_eq!(body["rejected"].as_array().unwrap().len(), 4);
}
