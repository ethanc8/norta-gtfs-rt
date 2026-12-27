use crate::config::Config;
use crate::poller::{Shared, unix_now};
use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use std::sync::Arc;
use tower_http::cors::CorsLayer;

#[derive(Clone)]
struct App {
    shared: Arc<Shared>,
    stale_after: u64,
}

impl App {
    fn stale(&self) -> bool {
        match *self.shared.last_success.read().unwrap() {
            Some(t) => unix_now().saturating_sub(t) > self.stale_after,
            None => true,
        }
    }
}

async fn vehicle_positions(State(app): State<App>) -> Response {
    if app.stale() {
        return (StatusCode::SERVICE_UNAVAILABLE, "no recent data from NORTA").into_response();
    }
    let snap = app.shared.snapshot.read().unwrap().clone();
    ([(header::CONTENT_TYPE, "application/x-protobuf"), (header::CACHE_CONTROL, "public, max-age=5")], snap.pb.clone()).into_response()
}

async fn trip_updates(State(app): State<App>) -> Response {
    if app.stale() {
        return (StatusCode::SERVICE_UNAVAILABLE, "no recent data from NORTA").into_response();
    }
    let snap = app.shared.snapshot.read().unwrap().clone();
    ([(header::CONTENT_TYPE, "application/x-protobuf"), (header::CACHE_CONTROL, "public, max-age=5")], snap.pb_trip_updates.clone()).into_response()
}

async fn vehicles_json(State(app): State<App>) -> Response {
    if app.stale() {
        return (StatusCode::SERVICE_UNAVAILABLE, "no recent data from NORTA").into_response();
    }
    let snap = app.shared.snapshot.read().unwrap().clone();
    ([(header::CONTENT_TYPE, "application/json")], snap.vehicles_json.clone()).into_response()
}

async fn health(State(app): State<App>) -> Response {
    let snap = app.shared.snapshot.read().unwrap().clone();
    let last = *app.shared.last_success.read().unwrap();
    let batches = app.shared.health.read().unwrap().clone();
    let stale = app.stale();
    let body = json!({
        "ok": !stale,
        "last_success_unix": last,
        "age_secs": last.map(|t| unix_now().saturating_sub(t)),
        "vehicles": snap.vehicle_count,
        "vehicles_without_route": snap.unrouted_count,
        "vehicles_with_trip": snap.with_trip_count,
        "batches": batches,
    });
    ((if stale { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::OK }), Json(body)).into_response()
}

pub async fn serve(cfg: &Config, shared: Arc<Shared>) -> std::io::Result<()> {
    let app = Router::new()
        .route("/gtfs-rt/vehicle-positions", get(vehicle_positions))
        .route("/gtfs-rt/trip-updates", get(trip_updates))
        .route("/vehicles.json", get(vehicles_json))
        .route("/health", get(health))
        .layer(CorsLayer::permissive())
        .with_state(App { shared, stale_after: cfg.stale_after_secs });
    let listener = tokio::net::TcpListener::bind((cfg.bind.as_str(), cfg.port)).await?;
    eprintln!("Serving on http://{}", listener.local_addr()?);
    axum::serve(listener, app).await
}
