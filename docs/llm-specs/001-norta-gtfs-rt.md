# NORTA GTFS-RT service: spec (draft 1)

Status: draft, with open questions at the end. Modeled on `irvine-connect-realtime-gtfs`.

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
- Load `references/GTFS.zip` at startup (path configurable). Optionally reload on a timer from a configurable URL; no URL is known yet (see Q1).
- Use `gtfs-structures` for parsing. Ignore the `9999` TEST ROUTE.

### 3.2 Poller
- Split the 35 routes (the 28 bus routes, the 5 streetcar routes and the 2 ferry routes) into batches of at most 10, taken from `routes.txt`.
- Whether to query per route or per batch depends on Q3. With per-route queries the route is known exactly (35 req/cycle). With batches the route must be inferred.
- Default interval is 10 s per cycle, configurable. Use exponential backoff on HTTP or parse errors, with a cap.
- Send an honest `User-Agent` with no personal info. Time out each request at 10 s.
- Treat an all-empty cycle across every batch as "possibly broken". Keep serving the previous data until it ages out (see 3.4).

### 3.3 Matching, from the raw record to a GTFS-RT entity
1. **Route:** known from the query when per-route (Q3). Otherwise infer it from `des` against each route's headsigns, and resolve ties using vehicle ID continuity.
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
- Port defaults to 8080 (`--port`, `SERVER_PORT`). Bind address is configurable and defaults to 0.0.0.0 (see Q6).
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
- Validate output with the MobilityData GTFS-RT validator, if it can be run locally (see Q7).
- A snapshot-logging mode (`--record <dir>`) that writes raw responses to disk, to build replay fixtures and to answer the open questions in section 2.

## 8. Open questions
See the questions sent in chat. Answers will be folded into this file.
