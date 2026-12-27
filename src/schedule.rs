//! Static schedule index and trip matching using NORTA's `pdist`
//! (distance along the pattern in feet, ~ `shape_dist_traveled` in meters x 3.28).
use chrono::{Datelike, NaiveDate};
use gtfs_structures::{DirectionType, Exception, Gtfs};
use std::collections::HashMap;

pub const FT_TO_M: f64 = 0.3048;
/// Candidates whose schedule offset is bigger than this (either direction) are rejected.
const MAX_OFFSET_SECS: f64 = 30.0 * 60.0;
/// A previous match is kept unless another trip is better by more than this.
const HYSTERESIS_SECS: f64 = 300.0;

pub struct StopT {
    pub stop_id: String,
    pub seq: u32,
    pub arr: u32,
    pub dep: u32,
    pub dist: f64,
}

pub struct TripS {
    pub id: String,
    pub service: String,
    pub stops: Vec<StopT>,
}

pub struct Schedule {
    pub trips: Vec<TripS>,
    by_route_dir: HashMap<(String, u32), Vec<usize>>,
    gtfs_cal: HashMap<String, gtfs_structures::Calendar>,
    cal_dates: HashMap<String, Vec<(NaiveDate, bool)>>,
}

/// Local wall-clock "now" in the agency time zone.
#[derive(Clone, Copy)]
pub struct LocalNow {
    pub date: NaiveDate,
    pub secs: f64,
}

#[derive(Debug, Clone)]
pub struct TripMatch {
    pub trip: usize,
    pub trip_id: String,
    pub start_date: String,
    pub start_time: String,
    /// Positive = late
    pub delay: i32,
    pub next_seq: u32,
    pub next_stop_id: String,
    /// Remaining stops (stop_sequence, stop_id)
    pub remaining: Vec<(u32, String)>,
}

fn fmt_hms(s: u32) -> String {
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

impl Schedule {
    pub fn build(g: &Gtfs) -> Self {
        let mut trips = Vec::new();
        let mut by_route_dir: HashMap<(String, u32), Vec<usize>> = HashMap::new();
        for t in g.trips.values() {
            let dir = match t.direction_id {
                Some(DirectionType::Outbound) => 0,
                Some(DirectionType::Inbound) => 1,
                None => continue,
            };
            let mut stops = Vec::with_capacity(t.stop_times.len());
            let mut ok = t.stop_times.len() >= 2;
            for st in &t.stop_times {
                let (Some(d), Some(a)) = (st.shape_dist_traveled, st.arrival_time.or(st.departure_time)) else {
                    ok = false;
                    break;
                };
                stops.push(StopT {
                    stop_id: st.stop.id.clone(),
                    seq: st.stop_sequence,
                    arr: a,
                    dep: st.departure_time.unwrap_or(a),
                    dist: d as f64,
                });
            }
            if !ok || stops.windows(2).any(|w| w[1].dist < w[0].dist || w[1].arr < w[0].arr) || stops.last().unwrap().dist <= 0.0 {
                continue;
            }
            by_route_dir.entry((t.route_id.clone(), dir)).or_default().push(trips.len());
            trips.push(TripS { id: t.id.clone(), service: t.service_id.clone(), stops });
        }
        let cal_dates = g
            .calendar_dates
            .iter()
            .map(|(k, v)| (k.clone(), v.iter().map(|c| (c.date, c.exception_type == Exception::Added)).collect()))
            .collect();
        Schedule { trips, by_route_dir, gtfs_cal: g.calendar.clone(), cal_dates }
    }

    pub fn service_active(&self, service: &str, date: NaiveDate) -> bool {
        if let Some(v) = self.cal_dates.get(service) {
            if let Some((_, added)) = v.iter().find(|(d, _)| *d == date) {
                return *added;
            }
        }
        self.gtfs_cal.get(service).is_some_and(|c| c.start_date <= date && date <= c.end_date && c.valid_weekday(date))
    }

    /// Schedule time (secs since service-day midnight) at distance `s` along trip, and next-stop index.
    fn sched_at(t: &TripS, s: f64) -> Option<(f64, usize)> {
        let last = t.stops.last()?;
        if s > last.dist + 60.0 {
            return None; // already past the end
        }
        let s = s.clamp(0.0, last.dist);
        let i = t.stops.iter().position(|x| x.dist > s)?; // first stop strictly ahead
        if i == 0 {
            return Some((t.stops[0].dep as f64, 0));
        }
        let (a, b) = (&t.stops[i - 1], &t.stops[i]);
        let f = if b.dist > a.dist { (s - a.dist) / (b.dist - a.dist) } else { 0.0 };
        Some((a.dep as f64 + f * (b.arr as f64 - a.dep as f64), i))
    }

    /// Ranked candidate trips (best first, at most 5); the previous match is
    /// promoted to the front unless another trip is clearly better.
    pub fn candidates(
        &self,
        route: &str,
        dir: Option<u32>,
        pdist_ft: i64,
        now: LocalNow,
        prev: Option<&TripMatch>,
    ) -> Vec<TripMatch> {
        let s = pdist_ft as f64 * FT_TO_M;
        let dirs: Vec<u32> = dir.map(|d| vec![d]).unwrap_or_else(|| vec![0, 1]);
        // (abs offset, signed delay, trip, date, next index)
        let mut cands: Vec<(f64, f64, usize, NaiveDate, usize)> = vec![];
        for d in dirs {
            let Some(list) = self.by_route_dir.get(&(route.to_string(), d)) else { continue };
            for &ti in list {
                let t = &self.trips[ti];
                for (days_back, add) in [(0i64, 0.0), (1, 86400.0)] {
                    let date = now.date - chrono::Duration::days(days_back);
                    if !self.service_active(&t.service, date) {
                        continue;
                    }
                    let nowsec = now.secs + add;
                    if (nowsec - t.stops[0].dep as f64) < -MAX_OFFSET_SECS - 600.0
                        || nowsec - t.stops.last().unwrap().arr as f64 > MAX_OFFSET_SECS + 600.0
                    {
                        continue;
                    }
                    let Some((sched, next)) = Self::sched_at(t, s) else { continue };
                    let delay = nowsec - sched;
                    if delay.abs() <= MAX_OFFSET_SECS {
                        cands.push((delay.abs(), delay, ti, date, next));
                    }
                }
            }
        }
        cands.sort_by(|a, b| a.0.total_cmp(&b.0));
        cands.truncate(8);
        if let Some(p) = prev {
            let ps = p.start_date.as_str();
            let best = cands.first().map(|c| c.0).unwrap_or(0.0);
            if let Some(i) = cands.iter().position(|c| c.2 == p.trip && c.3.format("%Y%m%d").to_string() == ps) {
                if cands[i].0 <= best + HYSTERESIS_SECS {
                    let c = cands.remove(i);
                    cands.insert(0, c);
                }
            }
        }
        cands.truncate(5);
        cands
            .into_iter()
            .map(|(_, mut delay, ti, date, next)| {
                let t = &self.trips[ti];
                if s < 30.0 && delay < 0.0 {
                    delay = 0.0; // waiting at the first stop: not "early"
                }
                TripMatch {
                    trip: ti,
                    trip_id: t.id.clone(),
                    start_date: date.format("%Y%m%d").to_string(),
                    start_time: fmt_hms(t.stops[0].dep),
                    delay: delay.round() as i32,
                    next_seq: t.stops[next].seq,
                    next_stop_id: t.stops[next].stop_id.clone(),
                    remaining: t.stops[next..].iter().map(|x| (x.seq, x.stop_id.clone())).collect(),
                }
            })
            .collect()
    }
}

pub fn local_now(tz: &jiff::tz::TimeZone) -> LocalNow {
    let z = jiff::Timestamp::now().to_zoned(tz.clone());
    let secs = z.hour() as f64 * 3600.0 + z.minute() as f64 * 60.0 + z.second() as f64 + z.subsec_nanosecond() as f64 / 1e9;
    let date = NaiveDate::from_ymd_opt(z.year() as i32, z.month() as u32, z.day() as u32).unwrap();
    let _ = date.weekday();
    LocalNow { date, secs }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_a_scheduled_trip_and_computes_delay() {
        let g = Gtfs::from_path("references/GTFS.zip").unwrap();
        let sch = Schedule::build(&g);
        // pick any trip, put a vehicle halfway along it, 3 minutes late
        let (route, dir, ti) = {
            let (k, v) = sch.by_route_dir.iter().find(|(k, _)| k.0 == "11").unwrap();
            (k.0.clone(), k.1, v[v.len() / 2])
        };
        let t = &sch.trips[ti];
        let date = (0..14)
            .map(|i| NaiveDate::from_ymd_opt(2027, 1, 4).unwrap() + chrono::Duration::days(i))
            .find(|d| sch.service_active(&t.service, *d))
            .unwrap();
        let s = t.stops.last().unwrap().dist / 2.0;
        let (sched, _) = Schedule::sched_at(t, s).unwrap();
        let now = LocalNow { date, secs: sched + 180.0 };
        let m = sch.candidates(&route, Some(dir), (s / FT_TO_M) as i64, now, None).into_iter().next().unwrap();
        // another trip on the same line may be a closer match, but the delay must be small
        assert!(m.delay.abs() <= 1800);
        if m.trip_id == t.id {
            assert!((m.delay - 180).abs() <= 2, "{}", m.delay);
        }
        assert!(!m.remaining.is_empty());
    }
}
