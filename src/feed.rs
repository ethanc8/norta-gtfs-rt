use crate::matcher::Assignment;
use crate::schedule::TripMatch;
use crate::upstream::RawVehicle;
use gtfs_realtime::{
    FeedEntity, FeedHeader, FeedMessage, Position, TripDescriptor, TripUpdate, VehicleDescriptor, VehiclePosition,
    feed_header::Incrementality,
    trip_descriptor::ScheduleRelationship,
    trip_update::{StopTimeEvent, StopTimeUpdate},
    vehicle_position::VehicleStopStatus,
};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct Tracked {
    pub raw: RawVehicle,
    pub assign: Option<Assignment>,
    pub trip: Option<TripMatch>,
    pub batch: usize,
    /// Unix seconds when this vehicle's position last changed
    pub ts: u64,
}

fn trip_descriptor(t: &Tracked) -> Option<TripDescriptor> {
    let a = t.assign.as_ref()?;
    Some(TripDescriptor {
        trip_id: t.trip.as_ref().map(|m| m.trip_id.clone()),
        route_id: Some(a.route_id.clone()),
        direction_id: a.direction_id,
        start_time: t.trip.as_ref().map(|m| m.start_time.clone()),
        start_date: t.trip.as_ref().map(|m| m.start_date.clone()),
        schedule_relationship: Some(ScheduleRelationship::Scheduled as i32),
        ..Default::default()
    })
}

pub fn build_trip_updates<'a>(vehicles: impl Iterator<Item = &'a Tracked>, now: u64) -> FeedMessage {
    let mut entity: Vec<FeedEntity> = vehicles
        .filter_map(|t| {
            let m = t.trip.as_ref()?;
            let ev = || Some(StopTimeEvent { delay: Some(m.delay), ..Default::default() });
            Some(FeedEntity {
                id: t.raw.vid.clone(),
                trip_update: Some(TripUpdate {
                    trip: trip_descriptor(t)?,
                    vehicle: Some(VehicleDescriptor { id: Some(t.raw.vid.clone()), label: Some(t.raw.vid.clone()), ..Default::default() }),
                    stop_time_update: m
                        .remaining
                        .iter()
                        .map(|(seq, stop)| StopTimeUpdate {
                            stop_sequence: Some(*seq),
                            stop_id: Some(stop.clone()),
                            arrival: ev(),
                            departure: ev(),
                            schedule_relationship: Some(0),
                            ..Default::default()
                        })
                        .collect(),
                    timestamp: Some(t.ts),
                    delay: Some(m.delay),
                    ..Default::default()
                }),
                ..Default::default()
            })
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

pub fn build_vehicle_positions<'a>(vehicles: impl Iterator<Item = &'a Tracked>, now: u64) -> FeedMessage {
    let mut entity: Vec<FeedEntity> = vehicles
        .map(|t| FeedEntity {
            id: t.raw.vid.clone(),
            vehicle: Some(VehiclePosition {
                trip: trip_descriptor(t),
                current_stop_sequence: t.trip.as_ref().map(|m| m.next_seq),
                stop_id: t.trip.as_ref().map(|m| m.next_stop_id.clone()),
                current_status: t.trip.as_ref().map(|_| VehicleStopStatus::InTransitTo as i32),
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
    pub trip_id: Option<String>,
    pub delay: Option<i32>,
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
            trip_id: t.trip.as_ref().map(|m| m.trip_id.clone()),
            delay: t.trip.as_ref().map(|m| m.delay),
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
