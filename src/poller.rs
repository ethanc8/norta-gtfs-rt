use crate::config::Config;
use crate::feed::{self, Tracked};
use crate::gtfs::RouteIndex;
use crate::matcher;
use crate::schedule::{self, Schedule};
use crate::upstream::Client;
use prost::Message;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Default, Serialize, Clone)]
pub struct BatchHealth {
    pub routes: Vec<String>,
    pub last_ok_unix: Option<u64>,
    pub last_vehicles: usize,
    pub errors: u64,
    pub last_error: Option<String>,
}

#[derive(Default)]
pub struct Snapshot {
    pub pb: Vec<u8>,
    pub pb_trip_updates: Vec<u8>,
    pub with_trip_count: usize,
    pub vehicles_json: String,
    pub vehicle_count: usize,
    pub unrouted_count: usize,
    pub timestamp: u64,
}

pub struct Shared {
    pub snapshot: RwLock<Arc<Snapshot>>,
    pub health: RwLock<Vec<BatchHealth>>,
    /// Unix seconds of last successful upstream response (any batch)
    pub last_success: RwLock<Option<u64>>,
}

impl Shared {
    pub fn new(batches: &[Vec<String>]) -> Self {
        Shared {
            snapshot: RwLock::new(Arc::new(Snapshot::default())),
            health: RwLock::new(batches.iter().map(|b| BatchHealth { routes: b.clone(), ..Default::default() }).collect()),
            last_success: RwLock::new(None),
        }
    }
}

struct Seen {
    t: Tracked,
    last_seen: Instant,
    last_change: Instant,
}

pub async fn run(cfg: Config, idx: Arc<RouteIndex>, sched: Arc<Schedule>, batches: Vec<Vec<String>>, shared: Arc<Shared>) {
    let client = match Client::new(cfg.upstream_url.clone()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cannot build HTTP client: {e}");
            return;
        }
    };
    if let Some(dir) = &cfg.record {
        if let Err(e) = tokio::fs::create_dir_all(dir).await {
            eprintln!("cannot create record dir: {e}");
        }
    }
    let tz = jiff::tz::TimeZone::get("America/Chicago").expect("tz");
    let interval = Duration::from_secs(cfg.interval_secs.max(1));
    let expire = (interval * 3).max(Duration::from_secs(45));
    let unchanged_timeout = Duration::from_secs(cfg.unchanged_timeout_secs);
    let mut vehicles: HashMap<String, Seen> = HashMap::new();
    let mut fail_cycles = 0u32;

    loop {
        let cycle_start = tokio::time::Instant::now();
        let mut ok_in_cycle = 0;
        for (i, routes) in batches.iter().enumerate() {
            tokio::time::sleep_until(cycle_start + interval * i as u32 / batches.len() as u32).await;
            match client.fetch(routes).await {
                Ok((body, list)) => {
                    ok_in_cycle += 1;
                    let now = Instant::now();
                    let unix = unix_now();
                    if let Some(dir) = &cfg.record {
                        let path = dir.join(format!("{}_b{}.json", unix_ms(), i));
                        if let Err(e) = tokio::fs::write(&path, &body).await {
                            eprintln!("record failed: {e}");
                        }
                    }
                    // 1. route/direction + candidate trips for each vehicle in this batch
                    struct Pending<'a> {
                        v: &'a crate::upstream::RawVehicle,
                        assign: Option<matcher::Assignment>,
                        cands: Vec<crate::schedule::TripMatch>,
                        changed: bool,
                    }
                    let local = schedule::local_now(&tz);
                    let mut pend: Vec<Pending> = list
                        .iter()
                        .map(|v| {
                            let prev = vehicles.get(&v.vid);
                            let assign = matcher::infer(&idx, routes, v, prev.and_then(|s| s.t.assign.as_ref()), cfg.max_shape_dist_m);
                            let changed = prev.is_none_or(|s| {
                                (s.t.raw.lat, s.t.raw.lon, s.t.raw.pdist, s.t.raw.hdg) != (v.lat, v.lon, v.pdist, v.hdg)
                            });
                            let cands = assign
                                .as_ref()
                                .map(|a| sched.candidates(&a.route_id, a.direction_id, v.pdist, local, prev.and_then(|s| s.t.trip.as_ref())))
                                .unwrap_or_default();
                            Pending { v, assign, cands, changed }
                        })
                        .collect();
                    // 2. one vehicle per trip: most confident vehicles choose first
                    let in_batch: std::collections::HashSet<&str> = list.iter().map(|v| v.vid.as_str()).collect();
                    let mut taken: std::collections::HashSet<(String, String)> = vehicles
                        .iter()
                        .filter(|(k, _)| !in_batch.contains(k.as_str()))
                        .filter_map(|(_, s)| s.t.trip.as_ref().map(|m| (m.trip_id.clone(), m.start_date.clone())))
                        .collect();
                    let mut order: Vec<usize> = (0..pend.len()).collect();
                    order.sort_by_key(|&i| pend[i].cands.first().map_or(i32::MAX, |c| c.delay.abs()));
                    let mut chosen: Vec<Option<crate::schedule::TripMatch>> = vec![None; pend.len()];
                    for i in order {
                        if let Some(c) = pend[i].cands.iter().find(|c| !taken.contains(&(c.trip_id.clone(), c.start_date.clone()))) {
                            taken.insert((c.trip_id.clone(), c.start_date.clone()));
                            chosen[i] = Some(c.clone());
                        }
                    }
                    for (p, trip) in pend.drain(..).zip(chosen) {
                        let v = p.v;
                        let prev = vehicles.get(&v.vid);
                        let (last_change, ts) = if p.changed {
                            (now, unix)
                        } else {
                            let s = prev.unwrap();
                            (s.last_change, s.t.ts)
                        };
                        vehicles.insert(v.vid.clone(), Seen {
                            t: Tracked { raw: v.clone(), assign: p.assign, trip, batch: i, ts },
                            last_seen: now,
                            last_change,
                        });
                    }
                    {
                        let mut h = shared.health.write().unwrap();
                        h[i].last_ok_unix = Some(unix);
                        h[i].last_vehicles = list.len();
                    }
                    *shared.last_success.write().unwrap() = Some(unix);
                }
                Err(e) => {
                    eprintln!("batch {i} failed: {e}");
                    let mut h = shared.health.write().unwrap();
                    h[i].errors += 1;
                    h[i].last_error = Some(e);
                }
            }
            let now = Instant::now();
            vehicles.retain(|_, s| now.duration_since(s.last_seen) <= expire && now.duration_since(s.last_change) <= unchanged_timeout);
            publish(&vehicles, &shared);
        }
        fail_cycles = if ok_in_cycle == 0 { (fail_cycles + 1).min(6) } else { 0 };
        let cycle = (interval * (1u32 << fail_cycles)).min(Duration::from_secs(60).max(interval));
        tokio::time::sleep_until(cycle_start + cycle).await;
    }
}

fn unix_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn publish(vehicles: &HashMap<String, Seen>, shared: &Shared) {
    let now = unix_now();
    let msg = feed::build_vehicle_positions(vehicles.values().map(|s| &s.t), now);
    let json = serde_json::to_string(&feed::debug_vehicles(vehicles.values().map(|s| &s.t))).unwrap_or_else(|_| "[]".into());
    let snap = Snapshot {
        pb: msg.encode_to_vec(),
        pb_trip_updates: feed::build_trip_updates(vehicles.values().map(|s| &s.t), now).encode_to_vec(),
        with_trip_count: vehicles.values().filter(|s| s.t.trip.is_some()).count(),
        vehicles_json: json,
        vehicle_count: vehicles.len(),
        unrouted_count: vehicles.values().filter(|s| s.t.assign.is_none()).count(),
        timestamp: now,
    };
    *shared.snapshot.write().unwrap() = Arc::new(snap);
}
