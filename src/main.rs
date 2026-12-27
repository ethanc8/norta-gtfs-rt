mod api;
mod config;
mod feed;
mod gtfs;
mod matcher;
mod poller;
mod schedule;
mod upstream;

use clap::Parser;
use std::sync::Arc;

#[tokio::main]
async fn main() {
    let cfg = config::Config::parse();
    let g = match gtfs::load(&cfg).await {
        Ok(g) => g,
        Err(e) => {
            eprintln!("Failed to load GTFS: {e}");
            std::process::exit(1);
        }
    };
    let idx = Arc::new(gtfs::RouteIndex::build(&g));
    let sched = Arc::new(schedule::Schedule::build(&g));
    eprintln!("Indexed {} schedulable trips", sched.trips.len());
    drop(g);
    let batches = idx.partition(cfg.batches);
    eprintln!("Loaded {} routes; polling in {} batches:", idx.routes.len(), batches.len());
    for (i, b) in batches.iter().enumerate() {
        eprintln!("  batch {i}: {}", b.join(", "));
    }
    let shared = Arc::new(poller::Shared::new(&batches));
    tokio::spawn(poller::run(cfg.clone(), idx, sched, batches, shared.clone()));
    if let Err(e) = api::serve(&cfg, shared).await {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}
