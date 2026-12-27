use crate::matcher::Assignment;
use crate::upstream::RawVehicle;
use gtfs_realtime::{
    FeedEntity, FeedHeader, FeedMessage, Position, TripDescriptor, VehicleDescriptor, VehiclePosition,
    feed_header::Incrementality,
};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct Tracked {
    pub raw: RawVehicle,
    pub assign: Option<Assignment>,
    pub batch: usize,
    /// Unix seconds when this vehicle's position last changed
    pub ts: u64,
}

pub fn build_vehicle_positions<'a>(vehicles: impl Iterator<Item = &'a Tracked>, now: u64) -> FeedMessage {
    let mut entity: Vec<FeedEntity> = vehicles
        .map(|t| FeedEntity {
            id: t.raw.vid.clone(),
            vehicle: Some(VehiclePosition {
                trip: t.assign.as_ref().map(|a| TripDescriptor {
                    route_id: Some(a.route_id.clone()),
                    direction_id: a.direction_id,
                    ..Default::default()
                }),
                vehicle: Some(VehicleDescriptor {
                    id: Some(t.raw.vid.clone()),
                    label: Some(t.raw.vid.clone()),
                    ..Default::default()
                }),
                position: Some(Position {
                    latitude: t.raw.lat as f32,
                    longitude: t.raw.lon as f32,
                    bearing: t.raw.hdg.map(|h| h as f32),
                    ..Default::default()
                }),
                timestamp: Some(t.ts),
                ..Default::default()
            }),
            ..Default::default()
        })
        .collect();
    entity.sort_by(|a, b| a.id.cmp(&b.id));
    FeedMessage {
        header: FeedHeader {
            gtfs_realtime_version: "2.0".into(),
            incrementality: Some(Incrementality::FullDataset as i32),
            timestamp: Some(now),
            ..Default::default()
        },
        entity,
    }
}

#[derive(Serialize)]
pub struct DebugVehicle {
    pub vid: String,
    pub route_id: Option<String>,
    pub direction_id: Option<u32>,
    pub lat: f64,
    pub lon: f64,
    pub heading: Option<f64>,
    pub destination: String,
    pub delayed: bool,
    pub pdist: i64,
    pub wheelchair_boarding: i64,
    pub batch: usize,
    pub timestamp: u64,
}

pub fn debug_vehicles<'a>(vehicles: impl Iterator<Item = &'a Tracked>) -> Vec<DebugVehicle> {
    let mut v: Vec<_> = vehicles
        .map(|t| DebugVehicle {
            vid: t.raw.vid.clone(),
            route_id: t.assign.as_ref().map(|a| a.route_id.clone()),
            direction_id: t.assign.as_ref().and_then(|a| a.direction_id),
            lat: t.raw.lat,
            lon: t.raw.lon,
            heading: t.raw.hdg,
            destination: t.raw.des.clone(),
            delayed: t.raw.dly,
            pdist: t.raw.pdist,
            wheelchair_boarding: t.raw.wheelchair_boarding,
            batch: t.batch,
            timestamp: t.ts,
        })
        .collect();
    v.sort_by(|a, b| a.vid.cmp(&b.vid));
    v
}
