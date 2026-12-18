//! Trip detail carries battery figures for hybrid / electric trips only.

mod common;

use common::{create_car, login, seed_trip, start_server};
use serde_json::Value;
use uuid::Uuid;

#[tokio::test]
async fn hybrid_trip_detail_has_energy_and_gasoline_has_none() {
    let Some(base) = start_server().await else {
        eprintln!("skipping: DATABASE_URL not set or DB unavailable");
        return;
    };
    let user = login(&base).await;
    let car_id = create_car(&base, &user).await;
    let pool = common::pool().await;

    // 10 samples, 1 s apart, all moving; engine off for the first 5, battery
    // discharging at 10 kW, SoC 80 % → 71 %.
    let track_id = Uuid::new_v4();
    let t0 = chrono::Utc::now() - chrono::Duration::hours(1);
    sqlx::query(
        "INSERT INTO tracks (id, car_id, legacy_key, started_at, finished, finished_at,
                             fuel_class_snapshot, battery_capacity_kwh_snapshot)
         VALUES ($1, $2::uuid, $3, $3, true, $3 + interval '10 seconds', 'HYBRID', 10)",
    )
    .bind(track_id)
    .bind(&car_id)
    .bind(t0)
    .execute(&pool)
    .await
    .unwrap();
    for i in 0..10_i64 {
        sqlx::query(
            "INSERT INTO track_points (track_id, recorded_at, gps, gps_acc_m, vehicle_speed_kph,
                                       vehicle_engine_rpm, battery_soc_pct, battery_power_kw)
             VALUES ($1, $2, ST_SetSRID(ST_MakePoint(-3.7, 40.4), 4326)::geography, 5, 30,
                     $3, $4, 10)",
        )
        .bind(track_id)
        .bind(t0 + chrono::Duration::seconds(i))
        .bind(if i < 5 { 0.0 } else { 1500.0 })
        .bind(80.0 - i as f64)
        .execute(&pool)
        .await
        .unwrap();
    }

    let t: Value = user
        .client
        .get(format!("{base}/api/trips/{track_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let e = &t["energy"];
    assert_eq!(e["soc_start_pct"], 80.0, "{t}");
    assert_eq!(e["soc_end_pct"], 71.0, "{t}");
    // 9 one-second intervals (the last sample has no successor) at 10 kW.
    let used = e["used_kwh"].as_f64().unwrap();
    assert!((used - 0.025).abs() < 1e-9, "{used}");
    // Engine off for 5 of the 9 counted moving seconds.
    let share = e["ev_share"].as_f64().unwrap();
    assert!((share - 5.0 / 9.0).abs() < 1e-9, "{share}");

    let gasoline = seed_trip(&pool, &car_id).await;
    let g: Value = user
        .client
        .get(format!("{base}/api/trips/{gasoline}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(g["energy"].is_null(), "{g}");
}
