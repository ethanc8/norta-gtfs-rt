use crate::config::Config;
use gtfs_structures::{DirectionType, Gtfs};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Cursor;

/// Local planar coordinates in meters (equirectangular, fine at city scale).
pub type Pt = (f64, f64);

const LAT0: f64 = 29.95;

pub fn project(lat: f64, lon: f64) -> Pt {
    let kx = 111_320.0 * LAT0.to_radians().cos();
    (lon * kx, lat * 110_540.0)
}

pub struct ShapePath {
    pub direction: Option<u32>,
    pub pts: Vec<Pt>,
}

pub struct Route {
    pub id: String,
    pub shapes: Vec<ShapePath>,
    /// normalised headsign -> direction ids it appears with
    pub headsigns: BTreeMap<String, BTreeSet<u32>>,
}

pub struct RouteIndex {
    pub routes: BTreeMap<String, Route>,
}

pub fn normalize(s: &str) -> String {
    s.to_lowercase()
        .replace('&', " and ")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| match t {
            "st" => "street",
            "ave" => "avenue",
            "blvd" => "boulevard",
            "hosp" => "hospital",
            "ctr" => "center",
            "tc" => "transit",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Route {
    /// Direction ids of headsigns matching `des`; None if nothing matches.
    pub fn match_des(&self, des: &str) -> Option<BTreeSet<u32>> {
        let d = normalize(des);
        if d.is_empty() {
            return None;
        }
        let mut out = BTreeSet::new();
        let mut hit = false;
        for (h, dirs) in &self.headsigns {
            if h == &d || h.starts_with(&d) || d.starts_with(h.as_str()) {
                hit = true;
                out.extend(dirs);
            }
        }
        hit.then_some(out)
    }
}

pub async fn load(cfg: &Config) -> Result<Gtfs, String> {
    eprintln!("Downloading GTFS from {}", cfg.gtfs_url);
    let dl = async {
        let bytes = reqwest::get(&cfg.gtfs_url)
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| e.to_string())?
            .bytes()
            .await
            .map_err(|e| e.to_string())?;
        Gtfs::from_reader(Cursor::new(bytes)).map_err(|e| e.to_string())
    };
    match dl.await {
        Ok(g) => Ok(g),
        Err(e) => {
            eprintln!("GTFS download failed ({e}); falling back to {}", cfg.gtfs_path.display());
            Gtfs::from_path(&cfg.gtfs_path).map_err(|e| format!("{}: {e}", cfg.gtfs_path.display()))
        }
    }
}

impl RouteIndex {
    pub fn build(g: &Gtfs) -> Self {
        let mut routes: BTreeMap<String, Route> = BTreeMap::new();
        for r in g.routes.values() {
            if r.id == "9999" || r.short_name.as_deref() == Some("9999") {
                continue;
            }
            routes.insert(r.id.clone(), Route { id: r.id.clone(), shapes: vec![], headsigns: BTreeMap::new() });
        }
        // shape_id -> (route, direction votes)
        let mut shape_use: HashMap<(String, String), [u32; 2]> = HashMap::new();
        for t in g.trips.values() {
            let Some(route) = routes.get_mut(&t.route_id) else { continue };
            let dir = t.direction_id.map(|d| match d {
                DirectionType::Outbound => 0u32,
                DirectionType::Inbound => 1,
            });
            if let (Some(h), Some(d)) = (&t.trip_headsign, dir) {
                let n = normalize(h);
                if n != "not in service" && !n.is_empty() {
                    route.headsigns.entry(n).or_default().insert(d);
                }
            }
            if let Some(s) = &t.shape_id {
                let e = shape_use.entry((t.route_id.clone(), s.clone())).or_default();
                if let Some(d) = dir {
                    e[d as usize] += 1;
                }
            }
        }
        for ((rid, sid), votes) in shape_use {
            let Some(pts) = g.shapes.get(&sid) else { continue };
            let mut pts: Vec<_> = pts.iter().collect();
            pts.sort_by_key(|p| p.sequence);
            let pts: Vec<Pt> = pts.iter().map(|p| project(p.latitude, p.longitude)).collect();
            if pts.len() < 2 {
                continue;
            }
            let direction = match (votes[0] > 0, votes[1] > 0) {
                (true, false) => Some(0),
                (false, true) => Some(1),
                _ => None,
            };
            routes.get_mut(&rid).unwrap().shapes.push(ShapePath { direction, pts });
        }
        RouteIndex { routes }
    }

    /// Splits routes into `k` batches (each at most 10 routes) so that routes whose
    /// shapes overlap heavily end up in different batches.
    pub fn partition(&self, k: usize) -> Vec<Vec<String>> {
        let ids: Vec<&String> = self.routes.keys().collect();
        let n = ids.len();
        let k = k.max(n.div_ceil(10)).clamp(1, n.max(1));
        // grid cells (~70 m) covered by each route
        let cells: Vec<HashSet<(i64, i64)>> = ids
            .iter()
            .map(|id| {
                let mut s = HashSet::new();
                for sh in &self.routes[*id].shapes {
                    for p in &sh.pts {
                        s.insert(((p.0 / 70.0).round() as i64, (p.1 / 70.0).round() as i64));
                    }
                }
                s
            })
            .collect();
        let near = |a: &HashSet<(i64, i64)>, b: &HashSet<(i64, i64)>| -> f64 {
            if a.is_empty() {
                return 0.0;
            }
            let c = a
                .iter()
                .filter(|&&(x, y)| (-1..=1).any(|dx| (-1..=1).any(|dy| b.contains(&(x + dx, y + dy)))))
                .count();
            c as f64 / a.len() as f64
        };
        let mut w = vec![vec![0.0f64; n]; n];
        for i in 0..n {
            for j in (i + 1)..n {
                w[i][j] = (near(&cells[i], &cells[j]) + near(&cells[j], &cells[i])) / 2.0;
                w[j][i] = w[i][j];
            }
        }
        let mut rng = 0x9E3779B97F4A7C15u64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let mut best: Option<(f64, Vec<usize>)> = None;
        for _ in 0..100 {
            let mut p: Vec<usize> = (0..n).map(|i| i % k).collect();
            for i in (1..n).rev() {
                p.swap(i, (next() % (i as u64 + 1)) as usize);
            }
            let mut improved = true;
            while improved {
                improved = false;
                for r in 0..n {
                    let cur = p[r];
                    let load = |b: usize, p: &[usize]| (0..n).filter(|&x| p[x] == b).map(|x| w[r][x]).sum::<f64>() - if p[r] == b { w[r][r] } else { 0.0 };
                    let cur_cost = load(cur, &p);
                    for b in 0..k {
                        if b == cur || p.iter().filter(|&&x| x == b).count() >= 10 {
                            continue;
                        }
                        if load(b, &p) < cur_cost - 1e-9 {
                            p[r] = b;
                            improved = true;
                            break;
                        }
                    }
                }
            }
            let cost: f64 = (0..n).flat_map(|i| ((i + 1)..n).map(move |j| (i, j))).filter(|&(i, j)| p[i] == p[j]).map(|(i, j)| w[i][j]).sum();
            if best.as_ref().is_none_or(|(c, _)| cost < *c) {
                best = Some((cost, p));
            }
        }
        let p = best.map(|b| b.1).unwrap_or_default();
        let mut out = vec![vec![]; k];
        for (i, id) in ids.iter().enumerate() {
            out[p[i]].push((*id).clone());
        }
        out.retain(|b| !b.is_empty());
        out
    }
}
