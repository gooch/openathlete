# openathlete TUI (Rust Slop Port)

A local, terminal-first port of the [openathlete](./reference) training
platform's athlete-facing functionality: ingest activity files, then explore
them in a TUI. Everything is stored in a single DuckDB file — no server.


```bash
cargo build            # debug build (bundled DuckDB, statically linked)
cargo build --release  # recommended for daily use
cargo test             # unit + integration tests (uses reference/e2e/fixtures)
```

## Usage

```bash
# Ingest activity files (FIT, GPX, TCX; format is detected by extension,
# then by content sniffing). Files are deduplicated by content hash.
openathlete --ingest ~/Downloads/activity.fit
openathlete --ingest *.gpx export/*.tcx

# Open the TUI (default when no arguments are given)
openathlete

# Configure the athlete profile (feeds TRIMP and the Athlete view)
openathlete --set-profile hr-max=185 hr-rest=55 gender=male weight=68.5
openathlete --show-profile

# Plan races: a ramp/taper load plan is generated per race, and ATL/CTL/TSB
# are projected from today through race day in the Athlete view (race-day
# TRIMP is estimated from your recent running history)
openathlete --add-race name="Spring HM" date=2027-02-21 distance=21.1
openathlete --list-races
openathlete --show-plan
openathlete --remove-race "Spring HM"    # or --remove-race 2027-02-21

# Use a specific database file
openathlete --db ~/training.duckdb --ingest run.gpx
```

The database defaults to `~/.local/share/openathlete/openathlete.duckdb` and
is created on first run.

## TUI

| View            | Keys                                                                                 |
|-----------------|--------------------------------------------------------------------------------------|
| Activities      | `↑/↓` or `j/k` move · `Enter` open · `Tab` athlete · `q` quit                        |
| Activity detail | `h` next chart (HR → power → altitude → pace → speed) · `Esc` back                   |
| Athlete         | profile, braille ATL/CTL/TSB line chart (last 90 days + race projection), Form (TSB) |

## What gets computed at ingest

Mirroring the reference implementation's formulas:

- distance: device series when monotonic, else GPS haversine (R = 6 371 km,
  steps implying > 50 m/s dropped)
- moving time: intervals with ≥ 0.3 m/s
- elevation gain/loss: 2 m hysteresis threshold
- max speed: best average over any ≥ 10 s window
- normalized power: 30 s rolling mean → quartic root mean square
- TRIMP (Banister): per-interval, k/y by gender, from profile HRmax/HRrest
  (defaults 190/60; set them with `--set-profile hr-max=... hr-rest=...`)
- grade-adjusted pace for runs (Minetti et al. 2002)
- ATL (7-day) / CTL (42-day) / TSB daily EWMA for the Athlete view

## Schema

`activities` (one row per file, keyed by SHA-256 of its bytes), `samples`
(aligned per-second stream channels), `laps`, `athlete_profile` (single row),
`athlete_metrics` (typed daily wellness entries for future use), and
`planned_races` (future races driving the load plan and TSB projection).
