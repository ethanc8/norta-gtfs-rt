use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug, Clone)]
#[command(name = "norta-gtfs-rt", about = "GTFS-RT service for NORTA (New Orleans)")]
pub struct Config {
    /// Port to serve HTTP on
    #[arg(short, long, env = "SERVER_PORT", default_value_t = 8080)]
    pub port: u16,
    /// Address to bind
    #[arg(long, env = "BIND_ADDR", default_value = "0.0.0.0")]
    pub bind: String,
    /// Static GTFS zip URL, downloaded once at startup
    #[arg(long, env = "GTFS_URL", default_value = "https://www.norta.com/RTA/media/GTFS/GTFS.zip")]
    pub gtfs_url: String,
    /// Local GTFS zip used if the download fails
    #[arg(long, env = "GTFS_PATH", default_value = "references/GTFS.zip")]
    pub gtfs_path: PathBuf,
    /// NORTA realtime endpoint
    #[arg(long, env = "UPSTREAM_URL", default_value = "https://www.norta.com/rtarealtime")]
    pub upstream_url: String,
    /// Seconds per polling cycle (all batches are polled once per cycle)
    #[arg(long, env = "POLL_INTERVAL_SECS", default_value_t = 10)]
    pub interval_secs: u64,
    /// Number of route batches (upstream allows at most 10 routes per request)
    #[arg(long, env = "BATCHES", default_value_t = 6)]
    pub batches: usize,
    /// Drop a vehicle whose position has not changed for this many seconds
    #[arg(long, env = "UNCHANGED_TIMEOUT_SECS", default_value_t = 600)]
    pub unchanged_timeout_secs: u64,
    /// Return 503 if no poll has succeeded for this many seconds
    #[arg(long, env = "STALE_AFTER_SECS", default_value_t = 300)]
    pub stale_after_secs: u64,
    /// Max distance (m) between a vehicle and a route shape for route inference
    #[arg(long, env = "MAX_SHAPE_DIST_M", default_value_t = 100.0)]
    pub max_shape_dist_m: f64,
    /// Write raw upstream responses into this directory
    #[arg(long)]
    pub record: Option<PathBuf>,
}
