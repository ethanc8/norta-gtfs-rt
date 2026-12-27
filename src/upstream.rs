use serde::{Deserialize, Deserializer};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct RawVehicle {
    pub vid: String,
    pub lat: f64,
    pub lon: f64,
    pub hdg: Option<f64>,
    pub des: String,
    pub dly: bool,
    pub pdist: i64,
    pub wheelchair_boarding: i64,
}

fn num<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum V {
        S(String),
        F(f64),
        N(()),
    }
    Ok(match V::deserialize(d)? {
        V::S(s) => s.trim().parse().ok(),
        V::F(f) => Some(f),
        V::N(()) => None,
    })
}

#[derive(Deserialize)]
struct Dto {
    #[serde(default, deserialize_with = "sid")]
    vid: String,
    #[serde(default, deserialize_with = "num")]
    lat: Option<f64>,
    #[serde(default, deserialize_with = "num")]
    lon: Option<f64>,
    #[serde(default, deserialize_with = "num")]
    hdg: Option<f64>,
    #[serde(default)]
    des: Option<String>,
    #[serde(default)]
    dly: bool,
    #[serde(default)]
    pdist: Option<f64>,
    #[serde(default)]
    wheelchair_boarding: Option<i64>,
}

fn sid<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum V {
        S(String),
        I(i64),
    }
    Ok(match V::deserialize(d)? {
        V::S(s) => s,
        V::I(i) => i.to_string(),
    })
}

/// Parses an upstream body. Vehicles without a usable id or position are skipped.
pub fn parse(body: &[u8]) -> Result<Vec<RawVehicle>, serde_json::Error> {
    let dtos: Vec<Dto> = serde_json::from_slice(body)?;
    Ok(dtos
        .into_iter()
        .filter_map(|d| {
            let (lat, lon) = (d.lat?, d.lon?);
            if d.vid.is_empty() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) || (lat == 0.0 && lon == 0.0) {
                return None;
            }
            Some(RawVehicle {
                vid: d.vid,
                lat,
                lon,
                hdg: d.hdg.filter(|h| (0.0..=360.0).contains(h)),
                des: d.des.unwrap_or_default(),
                dly: d.dly,
                pdist: d.pdist.unwrap_or(0.0) as i64,
                wheelchair_boarding: d.wheelchair_boarding.unwrap_or(0),
            })
        })
        .collect())
}

pub struct Client {
    http: reqwest::Client,
    url: String,
}

impl Client {
    pub fn new(url: String) -> reqwest::Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent("norta-gtfs-rt/0.1 (GTFS-RT converter)")
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self { http, url })
    }

    /// Returns the raw body and the parsed vehicles for up to 10 routes.
    pub async fn fetch(&self, routes: &[String]) -> Result<(Vec<u8>, Vec<RawVehicle>), String> {
        let resp = self
            .http
            .get(&self.url)
            .query(&[("routeID", routes.join(","))])
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let body = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
        let v = parse(&body).map_err(|e| format!("bad JSON: {e}"))?;
        Ok((body, v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_strings_and_skips_junk() {
        let b = br#"[{"vid":"2012","lat":"29.96","lon":"-90.08","hdg":"217","des":"X","dly":false,"pdist":12268,"wheelchair_boarding":0},
                     {"vid":"1","lat":"0","lon":"0","hdg":"0","des":"","dly":false,"pdist":0},
                     {"vid":"2","lat":"bad","lon":"-90"}]"#;
        let v = parse(b).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].vid, "2012");
        assert_eq!(v[0].pdist, 12268);
        assert_eq!(v[0].hdg, Some(217.0));
    }
    #[test]
    fn empty_array_is_ok() {
        assert!(parse(b"[]").unwrap().is_empty());
        assert!(parse(b"<html>").is_err());
    }
}
