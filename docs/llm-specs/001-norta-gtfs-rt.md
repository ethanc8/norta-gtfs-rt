# NORTA GTFS-RT service: spec (draft 1)

Status: draft 2. Decisions from the first round of questions are folded in (section 9). Modeled on `irvine-connect-realtime-gtfs`.

## 1. Goal

A single long-running Rust process that polls NORTA's undocumented realtime endpoint
and serves GTFS-Realtime over HTTP GET: VehiclePositions, and TripUpdates if feasible.

Constraints:
- Rust only. Python, GNU Make or Bash are allowed if needed, with dependencies installed through pixi. Ask before using any other language.
- No sandbox bypass, and no side effects outside this machine. Polling norta.com is the only outbound traffic. It is read-only, and its rate must be conservative (see 3.2).

## 2. Upstream API (as observed 2026-12-26)

`GET https://www.norta.com/rtarealtime?routeID=<id>[,<id>...]` returns JSON, with no auth.

```json
[{"vid":"2012","lat":"29.9622","lon":"-90.0824","hdg":"217","des":"Canal Street Ferry Terminal","dly":false,"pdist":12268,"wheelchair_boarding":0}]
```

- Route IDs equal `route_id` and `route_short_name` in the static GTFS (`3`, `53-O`, `114A`, ...).
- At most 10 routes per request. 11 or more returns `200 []`.
- Errors are silent: an unknown route, no vehicles, or too many routes all return `200 []`. `HEAD` returns 404.
- Fields: `vid` (string), `lat`/`lon`/`hdg` (strings), `des` (headsign text), `dly` (bool), `pdist` (int, units unknown), `wheelchair_boarding` (always 0 so far).
- **The response has no route, trip, timestamp, speed or next stop.**
- Position updates can be sparse. In one test, 3 of 3 vehicles didn't move in 8 s.

## 3. Architecture

Single binary with one tokio runtime and two tasks, as in the Irvine example.

### 3.1 Static GTFS
- At startup, download `https://www.norta.com/RTA/media/GTFS/GTFS.zip` (URL configurable via `--gtfs-url` / `GTFS_URL`). No periodic reload; a restart picks up a new feed. If the download fails, fall back to a local file (`--gtfs-path`, default `references/GTFS.zip`) rather than failing to start.
- Use `gtfs-structures` for parsing. Ignore the `9999` TEST ROUTE.
- (The Irvine project does the same: a hardcoded URL fetched once with `reqwest` at startup, with no reload and no local fallback.)

### 3.2 Poller
- Query **6 batches of at most 10 routes** (`--batches`, default 6) per cycle, spread evenly across the interval. The route for each vehicle is inferred (3.3).
- The batches are fixed and chosen so that routes whose shapes overlap heavily are in different batches (62/62-O, 114A/114B, 47/48, 31/32, 51/53-O, 52/53-O, ...). Computed from `shapes.txt` overlap, by local search. Proposed partition:
  - A: 114A, 12, 45, 48, 53-O, 57, 67, 8, 9
  - B: 114B, 27, 31, 46, 49, 62, 68, 84
  - C: 103, 202, 32, 4, 47, 52, 61, 66, 80, 86
  - D: 1, 105, 11, 3, 51, 55, 62-O, 91
  Better still, the service computes this partition at startup from the downloaded GTFS, so it follows route changes. The list above is the fallback and the test fixture. Any route not in the partition is added to the smallest batch.
- Default interval is 10 s per cycle, configurable. Outside 04:00–01:00 local, poll more slowly (60 s), as the Irvine service sleeps overnight. This waits on the overnight recording (see 7). Use exponential backoff on HTTP or parse errors, with a cap.
- Send an honest `User-Agent` with no personal info. Time out each request at 10 s.
- Treat an all-empty cycle across every batch as "possibly broken". Keep serving the previous data until it ages out (see 3.4).

### 3.3 Matching, from the raw record to a GTFS-RT entity
1. **Route:** a batch contains at most 10 routes. Candidates are the batch's routes. Score each by (a) distance from the vehicle to the route's shapes, taking the closest point, (b) `des` matching one of the route's headsigns, and (c) heading agreement with the shape's local direction. Keep the previous assignment per `vid` unless another candidate is clearly better (hysteresis). A vehicle's identity is stable, so a route changes rarely. If no candidate is within 100 m of a shape (detours, deadheads), fall back to the one candidate in the batch whose headsigns match `des`, if exactly one does. Otherwise emit no `route_id`.
2. **Direction:** normalise `des` and match it against that route's `trip_headsign` values (case-folded, with punctuation and abbreviations normalised, e.g. "St." and "Street"). Known mismatches include "Canal St. Ferry Terminal" and "Canal Street Ferry Terminal". If unmatched, omit `direction_id`.
3. **Trip (best effort):** among trips on the matched route and direction that are active now (calendar plus `calendar_dates`, in `America/Chicago`), pick the one whose scheduled position (interpolated along `shapes.txt` or the stop sequence) is closest to the vehicle. Use hysteresis and the previous assignment per `vid` to stay stable. If confidence is low, emit no `trip_id`, only `route_id` and `direction_id`. The HMM/MCMF approach in the Irvine project is more than we likely need at first. Start simple, and leave room for a Viterbi step later.
4. **Timestamp:** there is no upstream timestamp, so use the fetch time. Only update a vehicle's timestamp when its position or `pdist` changes. A vehicle that is unchanged for more than N minutes is dropped from the feed. It is not shown with a fresh timestamp.

### 3.4 Staleness
- Feed `header.timestamp` is the time of the last successful poll.
- Vehicles are dropped when not seen in the last 2 successful polls of their route or batch, or when they are unchanged longer than a configurable timeout (default 10 min).
- If no poll has succeeded for 5 min, the endpoints return 503 instead of a stale feed.

### 3.5 Output entities
- **VehiclePosition:** `vehicle.id` = `vid`, `vehicle.label` = `vid`, position (lat, lon, bearing = `hdg`), `trip` descriptor (route, direction, trip_id if matched, `schedule_relationship` SCHEDULED), timestamp, and `wheelchair_accessible` only if the field turns out to be meaningful. `current_stop_sequence`, `stop_id` and `current_status` are filled only if the matcher supports them.
- **TripUpdate (stretch):** only for vehicles with a confident trip match. Emit `StopTimeUpdate`s for remaining stops using a delay estimate (schedule position compared with observed position), propagated forward and decayed. `dly` can be used as a hint but not as a source of truth. If the matcher confidence is too low in practice, ship without TripUpdates and say so.
- No Alerts.

## 4. HTTP interface (axum)

| Path | Description |
|---|---|
| `/gtfs-rt/vehicle-positions` | protobuf `FeedMessage` |
| `/gtfs-rt/trip-updates` | protobuf, if implemented |
| `/gtfs-rt/vehicle-positions.json` | JSON/debug form (`?format=json`-style, to be decided) |
| `/health` | JSON: last successful poll, vehicles per route, error counts |

- CORS is enabled and responses are served from an in-memory snapshot, so client load does not affect upstream load.
- Port defaults to 8080 (`--port`, `SERVER_PORT`). Bind address is configurable and defaults to 0.0.0.0 .
- Content-Type is `application/x-protobuf`. `Cache-Control: max-age` is set to a few seconds.

## 5. Crates

`tokio`, `axum`, `reqwest`, `serde`/`serde_json`, `gtfs-structures`, `gtfs-realtime` + `prost`, `jiff` (time zones, using `America/Chicago`), `clap`, `tower-http` (cors), `tracing`. The Irvine project also uses `tikv-jemallocator`, which is optional. No non-Rust dependencies are expected. If a Python or Bash helper is used (for example to log snapshots), install it through pixi.

## 6. Layout

```
Cargo.toml
src/main.rs
src/config.rs         # clap/env config
src/gtfs/             # load + index static GTFS
src/upstream/         # norta client, batching, backoff, DTOs
src/matcher/          # route/direction/trip inference, delay
src/feed/             # build FeedMessages
src/api/              # axum server
tests/fixtures/       # captured API JSON
docs/llm-specs/
```

## 7. Testing
- Unit tests for the headsign normaliser, batching, and the DTO parsing quirks (string lat/lon, empty array).
- Fixture-based tests of the full pipeline using captured JSON and `references/GTFS.zip`.
- Validate output with the MobilityData GTFS-RT validator, if it can be run locally .
- A snapshot-logging mode (`--record <dir>`) that writes raw responses to disk, to build replay fixtures and to answer the open questions in section 2.

## 8. Phases
1. **VehiclePositions** end to end: startup GTFS download, poller, route and direction inference, protobuf endpoint, `/health`, `--record`.
2. Validate with the MobilityData validator (Java, installed via pixi, which you approved), and tune the route inference on recorded data.
3. **TripUpdates**, once VehiclePositions look right.

## 9. Decisions so far
- GTFS downloaded from the NORTA URL at startup. VehiclePositions first, TripUpdates as soon as positions look fine.
- Four batches with an overlap-minimising partition, plus shape-proximity route inference.
- Default 10 s cycle. Dropping vehicles from the feed when stale is acceptable.
- Deployment is just `cargo run`. Validator allowed (Java via pixi). Ferries and streetcars are included. Crate name `norta-gtfs-rt`, port 8080.

## 10. Status (phases 1 and 3 implemented)
- `pdist` is the distance along the trip's pattern in **feet**: `pdist * 0.3048` is approximately `shape_dist_traveled` (meters) in the static GTFS. This gives a position along every candidate trip without geometry or loop ambiguity.
- Trip matching (`src/schedule.rs`): for the inferred route and direction, take every trip whose service runs today (or yesterday, for times past 24:00), interpolate the scheduled time at the vehicle's `pdist`, and pick the trip with the smallest schedule offset (limit 30 min), with a 5 min hysteresis for the previous match. A greedy pass per batch then ensures at most one vehicle per trip, with the most confident vehicle choosing first.
- TripUpdate: each matched vehicle gets all remaining stops, with its current delay applied to all of them (no decay yet). A negative delay at the first stop is clamped to 0.
- Validation with the MobilityData batch validator (`validators/*.jar`, run with `pixi run java -jar ... -gtfs references/GTFS.zip -gtfsRealtimePath <dir>`): the trip-updates feed gave no errors or warnings over 20 snapshots. The vehicle-positions feed gave only E029 (vehicle more than 200 m from its trip shape, 2 vehicles that are detouring) and W006 (a vehicle with no trip match).
