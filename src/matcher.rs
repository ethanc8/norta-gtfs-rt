use crate::gtfs::{Pt, RouteIndex, project};
use crate::upstream::RawVehicle;

#[derive(Debug, Clone, PartialEq)]
pub struct Assignment {
    pub route_id: String,
    pub direction_id: Option<u32>,
}

const HEADING_WEIGHT_M: f64 = 40.0;
const DES_MISMATCH_M: f64 = 30.0;
const HYSTERESIS_M: f64 = 40.0;
const NO_SHAPE_COST_M: f64 = 60.0;

fn bearing(a: Pt, b: Pt) -> f64 {
    let d = (b.0 - a.0).atan2(b.1 - a.1).to_degrees();
    (d + 360.0) % 360.0
}

fn angle_diff(a: f64, b: f64) -> f64 {
    let d = (a - b).abs() % 360.0;
    if d > 180.0 { 360.0 - d } else { d }
}

/// Distance in meters from point `p` to segment `a`-`b`.
fn seg_dist(p: Pt, a: Pt, b: Pt) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0) };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

/// Chooses which of `candidates` a vehicle is on, from shape proximity, heading,
/// destination headsign, and the previous assignment (hysteresis).
pub fn infer(
    idx: &RouteIndex,
    candidates: &[String],
    v: &RawVehicle,
    prev: Option<&Assignment>,
    max_dist_m: f64,
) -> Option<Assignment> {
    let p = project(v.lat, v.lon);
    let mut best: Option<(f64, Assignment)> = None;
    for rid in candidates {
        let Some(route) = idx.routes.get(rid) else { continue };
        let des_dirs = route.match_des(&v.des);
        let mut rbest: Option<(f64, f64, Option<u32>)> = None; // cost, dist, shape dir
        for sh in &route.shapes {
            for w in sh.pts.windows(2) {
                let d = seg_dist(p, w[0], w[1]);
                if d > max_dist_m {
                    continue;
                }
                let mut cost = d;
                if let Some(h) = v.hdg {
                    if w[0] != w[1] {
                        cost += HEADING_WEIGHT_M * angle_diff(h, bearing(w[0], w[1])) / 180.0;
                    }
                }
                if rbest.is_none_or(|b| cost < b.0) {
                    rbest = Some((cost, d, sh.direction));
                }
            }
        }
        let (mut cost, shape_dir) = match rbest {
            Some((c, _, d)) => (c, d),
            None if route.shapes.is_empty() => (NO_SHAPE_COST_M, None),
            None => continue,
        };
        if des_dirs.is_none() && !v.des.is_empty() && !route.headsigns.is_empty() {
            cost += DES_MISMATCH_M;
        }
        if prev.is_some_and(|a| &a.route_id == rid) {
            cost -= HYSTERESIS_M;
        }
        let direction_id = match &des_dirs {
            Some(s) if s.len() == 1 => s.iter().next().copied(),
            _ => shape_dir,
        };
        if best.as_ref().is_none_or(|(c, _)| cost < *c) {
            best = Some((cost, Assignment { route_id: rid.clone(), direction_id }));
        }
    }
    best.map(|b| b.1).or_else(|| infer_by_headsign(idx, candidates, v))
}

/// Fallback for vehicles far from every shape (detours, deadheads): the vehicle was
/// returned by a query for `candidates`, so if exactly one of them has a headsign
/// matching `des`, use it.
fn infer_by_headsign(idx: &RouteIndex, candidates: &[String], v: &RawVehicle) -> Option<Assignment> {
    let mut hits = candidates.iter().filter_map(|rid| {
        let dirs = idx.routes.get(rid)?.match_des(&v.des)?;
        Some(Assignment { route_id: rid.clone(), direction_id: (dirs.len() == 1).then(|| *dirs.iter().next().unwrap()) })
    });
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gtfs::RouteIndex;

    fn idx() -> RouteIndex {
        RouteIndex::build(&gtfs_structures::Gtfs::from_path("references/GTFS.zip").unwrap())
    }

    fn veh(lat: f64, lon: f64, hdg: f64, des: &str) -> RawVehicle {
        RawVehicle { vid: "t".into(), lat, lon, hdg: Some(hdg), des: des.into(), dly: false, pdist: 0, wheelchair_boarding: 0 }
    }

    #[test]
    fn partition_respects_limits() {
        let idx = idx();
        for k in [4, 6, 8] {
            let p = idx.partition(k);
            assert!(p.iter().all(|b| b.len() <= 10), "k={k}");
            assert_eq!(p.iter().map(Vec::len).sum::<usize>(), idx.routes.len());
            // the heaviest overlaps must be separated
            let batch_of = |r: &str| p.iter().position(|b| b.iter().any(|x| x == r)).unwrap();
            assert_ne!(batch_of("62"), batch_of("62-O"));
            assert_ne!(batch_of("114A"), batch_of("114B"));
        }
    }

    #[test]
    fn headsign_aliases_match() {
        let idx = idx();
        // static GTFS says "Canal St. Ferry Terminal" for route 48, API says "Canal Street ..."
        let r = &idx.routes["48"];
        assert_eq!(r.match_des("Canal St. Ferry Terminal").unwrap().len(), 1);
        assert!(r.match_des("Canal Street Ferry Terminal").is_some());
    }

    #[test]
    fn infers_streetcar_from_position() {
        let idx = idx();
        // vehicle 2012 on route 47 from the recorded API sample
        let c: Vec<String> = ["47", "8", "9"].map(String::from).to_vec();
        let a = infer(&idx, &c, &veh(29.96221, -90.08249, 217.0, "Canal Street Ferry Terminal"), None, 100.0).unwrap();
        assert_eq!(a.route_id, "47");
        assert_eq!(a.direction_id, Some(1));
    }

    #[test]
    fn far_vehicle_falls_back_to_unique_headsign() {
        let idx = idx();
        let c: Vec<String> = ["49", "61"].map(String::from).to_vec();
        let a = infer(&idx, &c, &veh(29.9406, -90.0621, 174.0, "Julia Station"), None, 100.0).unwrap();
        assert_eq!(a.route_id, "49");
        assert!(infer(&idx, &c, &veh(30.5, -90.0, 0.0, "Nowhere"), None, 100.0).is_none());
    }
}
