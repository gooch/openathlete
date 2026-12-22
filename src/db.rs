use crate::model::{ParsedActivity, Sample, Sport};
use anyhow::Context;
use duckdb::Connection;
use std::path::Path;

pub const DEFAULT_DB_FILE: &str = "openathlete.duckdb";

pub fn default_db_path() -> std::path::PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("openathlete")
        .join(DEFAULT_DB_FILE)
}

pub fn open(path: &Path) -> anyhow::Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let conn = Connection::open(path)
        .with_context(|| format!("opening database at {}", path.display()))?;
    // Truncate TIMESTAMPTZ values (daily_loads) by UTC day, like the
    // reference app: the default follows the system timezone, which credits
    // every workout to a different day and shifts the fitness series.
    let _ = conn.execute_batch("SET TimeZone='UTC';");
    migrate(&conn)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        r#"
        CREATE SEQUENCE IF NOT EXISTS activity_seq;
        CREATE TABLE IF NOT EXISTS activities (
            activity_id BIGINT PRIMARY KEY DEFAULT nextval('activity_seq'),
            external_id VARCHAR UNIQUE,
            name VARCHAR NOT NULL,
            sport VARCHAR NOT NULL,
            start_time TIMESTAMPTZ NOT NULL,
            moving_time_s DOUBLE,
            elapsed_time_s DOUBLE,
            distance_m DOUBLE,
            elevation_gain_m DOUBLE,
            elevation_loss_m DOUBLE,
            avg_speed_ms DOUBLE,
            max_speed_ms DOUBLE,
            avg_heart_rate DOUBLE,
            max_heart_rate DOUBLE,
            avg_power DOUBLE,
            max_power DOUBLE,
            normalized_power DOUBLE,
            avg_cadence DOUBLE,
            average_gap_speed DOUBLE,
            kilojoules DOUBLE,
            training_load DOUBLE,
            device VARCHAR,
            source_file VARCHAR,
            file_format VARCHAR,
            created_at TIMESTAMPTZ DEFAULT now()
        );
        CREATE TABLE IF NOT EXISTS samples (
            activity_id BIGINT NOT NULL,
            time_s DOUBLE NOT NULL,
            lat DOUBLE,
            lon DOUBLE,
            elevation_m DOUBLE,
            distance_m DOUBLE,
            speed_ms DOUBLE,
            heart_rate DOUBLE,
            cadence DOUBLE,
            power DOUBLE,
            temperature_c DOUBLE
        );
        CREATE TABLE IF NOT EXISTS laps (
            activity_id BIGINT NOT NULL,
            lap_index INTEGER NOT NULL,
            start_s DOUBLE,
            end_s DOUBLE,
            distance_m DOUBLE,
            moving_time_s DOUBLE,
            avg_heart_rate DOUBLE,
            max_heart_rate DOUBLE,
            avg_power DOUBLE,
            avg_cadence DOUBLE,
            calories DOUBLE
        );
        CREATE TABLE IF NOT EXISTS athlete_profile (
            id INTEGER PRIMARY KEY DEFAULT 1,
            first_name VARCHAR,
            last_name VARCHAR,
            gender VARCHAR DEFAULT 'other',
            hr_max DOUBLE DEFAULT 190,
            hr_rest DOUBLE DEFAULT 60,
            weight_kg DOUBLE,
            height_cm DOUBLE,
            ftp_bike_w DOUBLE,
            ftp_run_w DOUBLE
        );
        INSERT INTO athlete_profile (id) SELECT 1 WHERE NOT EXISTS (
            SELECT 1 FROM athlete_profile WHERE id = 1
        );
        CREATE SEQUENCE IF NOT EXISTS metric_seq;
        CREATE TABLE IF NOT EXISTS athlete_metrics (
            metric_id BIGINT PRIMARY KEY DEFAULT nextval('metric_seq'),
            metric VARCHAR NOT NULL,
            date DATE NOT NULL,
            value DOUBLE NOT NULL,
            source VARCHAR,
            UNIQUE (metric, date)
        );
        CREATE SEQUENCE IF NOT EXISTS race_seq;
        CREATE TABLE IF NOT EXISTS planned_races (
            race_id BIGINT PRIMARY KEY DEFAULT nextval('race_seq'),
            event_name VARCHAR NOT NULL,
            race_date DATE NOT NULL,
            distance_km DOUBLE,
            sport VARCHAR DEFAULT 'run',
            UNIQUE (event_name, race_date)
        );
        "#,
    )
    .context("creating schema")?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ActivityRow {
    pub activity_id: i64,
    pub name: String,
    pub sport: String,
    pub start_time: chrono::DateTime<chrono::Utc>,
    pub moving_time_s: Option<f64>,
    pub elapsed_time_s: Option<f64>,
    pub distance_m: Option<f64>,
    pub elevation_gain_m: Option<f64>,
    pub avg_speed_ms: Option<f64>,
    pub max_speed_ms: Option<f64>,
    pub avg_heart_rate: Option<f64>,
    pub max_heart_rate: Option<f64>,
    pub avg_power: Option<f64>,
    pub max_power: Option<f64>,
    pub normalized_power: Option<f64>,
    pub avg_cadence: Option<f64>,
    pub average_gap_speed: Option<f64>,
    pub kilojoules: Option<f64>,
    pub training_load: Option<f64>,
    pub device: Option<String>,
    pub source_file: Option<String>,
    pub file_format: Option<String>,
}

const ACTIVITY_COLUMNS: &str = "activity_id, name, sport, start_time, moving_time_s, \
    elapsed_time_s, distance_m, elevation_gain_m, avg_speed_ms, max_speed_ms, \
    avg_heart_rate, max_heart_rate, avg_power, max_power, normalized_power, \
    avg_cadence, average_gap_speed, kilojoules, training_load, device, \
    source_file, file_format";

fn row_to_activity(row: &duckdb::Row<'_>) -> duckdb::Result<ActivityRow> {
    Ok(ActivityRow {
        activity_id: row.get(0)?,
        name: row.get(1)?,
        sport: row.get(2)?,
        start_time: row.get(3)?,
        moving_time_s: row.get(4)?,
        elapsed_time_s: row.get(5)?,
        distance_m: row.get(6)?,
        elevation_gain_m: row.get(7)?,
        avg_speed_ms: row.get(8)?,
        max_speed_ms: row.get(9)?,
        avg_heart_rate: row.get(10)?,
        max_heart_rate: row.get(11)?,
        avg_power: row.get(12)?,
        max_power: row.get(13)?,
        normalized_power: row.get(14)?,
        avg_cadence: row.get(15)?,
        average_gap_speed: row.get(16)?,
        kilojoules: row.get(17)?,
        training_load: row.get(18)?,
        device: row.get(19)?,
        source_file: row.get(20)?,
        file_format: row.get(21)?,
    })
}

pub fn external_id_exists(conn: &Connection, external_id: &str) -> anyhow::Result<bool> {
    let exists: i64 = conn
        .query_row(
            "SELECT count(*) FROM activities WHERE external_id = ?",
            [external_id],
            |r| r.get(0),
        )
        .context("checking external_id")?;
    Ok(exists > 0)
}

pub fn insert_activity(
    conn: &Connection,
    activity: &ParsedActivity,
    external_id: &str,
    training_load: Option<f64>,
    source_file: &str,
    file_format: &str,
) -> anyhow::Result<i64> {
    let start = activity.start_time.context("activity has no start time")?;
    let name = activity.name.clone().unwrap_or_else(|| {
        crate::model::default_activity_name(activity.sport.unwrap_or(Sport::Other), start)
    });
    conn.execute(
        "INSERT INTO activities (external_id, name, sport, start_time, moving_time_s, \
         elapsed_time_s, distance_m, elevation_gain_m, elevation_loss_m, avg_speed_ms, \
         max_speed_ms, avg_heart_rate, max_heart_rate, avg_power, max_power, \
         normalized_power, avg_cadence, average_gap_speed, kilojoules, training_load, \
         device, source_file, file_format) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        duckdb::params![
            external_id,
            name,
            activity.sport.unwrap_or(Sport::Other).as_str(),
            start,
            activity.moving_time_s,
            activity.elapsed_time_s,
            activity.distance_m,
            activity.elevation_gain_m,
            activity.elevation_loss_m,
            metrics_avg_speed(activity),
            activity.max_speed_ms,
            activity.avg_heart_rate,
            activity.max_heart_rate,
            activity.avg_power,
            activity.max_power,
            activity.normalized_power,
            activity.avg_cadence,
            activity_average_gap_speed(activity),
            activity.kilojoules,
            training_load,
            activity.device,
            source_file,
            file_format,
        ],
    )
    .context("inserting activity")?;
    let id: i64 = conn.query_row(
        "SELECT activity_id FROM activities WHERE external_id = ?",
        [external_id],
        |r| r.get(0),
    )?;
    Ok(id)
}

fn metrics_avg_speed(activity: &ParsedActivity) -> Option<f64> {
    crate::metrics::avg_speed(
        activity.distance_m,
        activity.moving_time_s,
        activity.elapsed_time_s,
    )
}

fn activity_average_gap_speed(activity: &ParsedActivity) -> Option<f64> {
    if activity.sport.is_some_and(|s| s.is_running()) {
        crate::metrics::average_gap_speed(&activity.samples)
    } else {
        None
    }
}

pub fn insert_samples(
    conn: &Connection,
    activity_id: i64,
    samples: &[Sample],
) -> anyhow::Result<()> {
    let mut app = conn.appender("samples")?;
    for s in samples {
        app.append_row(duckdb::params![
            activity_id,
            s.time_s,
            s.lat,
            s.lon,
            s.elevation_m,
            s.distance_m,
            s.speed_ms,
            s.heart_rate,
            s.cadence,
            s.power,
            s.temperature_c,
        ])?;
    }
    app.flush()?;
    Ok(())
}

pub fn insert_laps(
    conn: &Connection,
    activity_id: i64,
    laps: &[crate::model::Lap],
) -> anyhow::Result<()> {
    if laps.is_empty() {
        return Ok(());
    }
    let mut app = conn.appender("laps")?;
    for (i, lap) in laps.iter().enumerate() {
        app.append_row(duckdb::params![
            activity_id,
            i as i32,
            lap.start_s,
            lap.end_s,
            lap.distance_m,
            lap.moving_time_s,
            lap.avg_heart_rate,
            lap.max_heart_rate,
            lap.avg_power,
            lap.avg_cadence,
            lap.calories,
        ])?;
    }
    app.flush()?;
    Ok(())
}

pub fn list_activities(conn: &Connection, limit: usize) -> anyhow::Result<Vec<ActivityRow>> {
    let sql = format!("SELECT {ACTIVITY_COLUMNS} FROM activities ORDER BY start_time DESC LIMIT ?");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([limit as i64], row_to_activity)?
        .collect::<duckdb::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn get_activity(conn: &Connection, id: i64) -> anyhow::Result<ActivityRow> {
    let sql = format!("SELECT {ACTIVITY_COLUMNS} FROM activities WHERE activity_id = ?");
    Ok(conn.query_row(&sql, [id], row_to_activity)?)
}

#[derive(Debug, Clone, Default)]
pub struct SampleRow {
    pub time_s: f64,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub elevation_m: Option<f64>,
    pub distance_m: Option<f64>,
    pub speed_ms: Option<f64>,
    pub heart_rate: Option<f64>,
    pub cadence: Option<f64>,
    pub power: Option<f64>,
    pub temperature_c: Option<f64>,
}

pub fn get_samples(conn: &Connection, activity_id: i64) -> anyhow::Result<Vec<SampleRow>> {
    let mut stmt = conn.prepare(
        "SELECT time_s, lat, lon, elevation_m, distance_m, speed_ms, heart_rate, \
         cadence, power, temperature_c FROM samples WHERE activity_id = ? ORDER BY time_s",
    )?;
    let rows = stmt
        .query_map([activity_id], |r| {
            Ok(SampleRow {
                time_s: r.get(0)?,
                lat: r.get(1)?,
                lon: r.get(2)?,
                elevation_m: r.get(3)?,
                distance_m: r.get(4)?,
                speed_ms: r.get(5)?,
                heart_rate: r.get(6)?,
                cadence: r.get(7)?,
                power: r.get(8)?,
                temperature_c: r.get(9)?,
            })
        })?
        .collect::<duckdb::Result<Vec<_>>>()?;
    Ok(rows)
}

#[derive(Debug, Clone, Default)]
pub struct LapRow {
    pub lap_index: i32,
    pub start_s: Option<f64>,
    pub end_s: Option<f64>,
    pub distance_m: Option<f64>,
    pub moving_time_s: Option<f64>,
    pub avg_heart_rate: Option<f64>,
    pub max_heart_rate: Option<f64>,
    pub avg_power: Option<f64>,
    pub avg_cadence: Option<f64>,
    pub calories: Option<f64>,
}

pub fn get_laps(conn: &Connection, activity_id: i64) -> anyhow::Result<Vec<LapRow>> {
    let mut stmt = conn.prepare(
        "SELECT lap_index, start_s, end_s, distance_m, moving_time_s, avg_heart_rate, \
         max_heart_rate, avg_power, avg_cadence, calories FROM laps \
         WHERE activity_id = ? ORDER BY lap_index",
    )?;
    let rows = stmt
        .query_map([activity_id], |r| {
            Ok(LapRow {
                lap_index: r.get(0)?,
                start_s: r.get(1)?,
                end_s: r.get(2)?,
                distance_m: r.get(3)?,
                moving_time_s: r.get(4)?,
                avg_heart_rate: r.get(5)?,
                max_heart_rate: r.get(6)?,
                avg_power: r.get(7)?,
                avg_cadence: r.get(8)?,
                calories: r.get(9)?,
            })
        })?
        .collect::<duckdb::Result<Vec<_>>>()?;
    Ok(rows)
}

#[derive(Debug, Clone, Default)]
pub struct AthleteProfile {
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub gender: String,
    pub hr_max: f64,
    pub hr_rest: f64,
    pub weight_kg: Option<f64>,
    pub height_cm: Option<f64>,
    pub ftp_bike_w: Option<f64>,
    pub ftp_run_w: Option<f64>,
}

pub fn get_profile(conn: &Connection) -> anyhow::Result<AthleteProfile> {
    Ok(conn.query_row(
        "SELECT first_name, last_name, gender, hr_max, hr_rest, weight_kg, height_cm, \
         ftp_bike_w, ftp_run_w FROM athlete_profile WHERE id = 1",
        [],
        |r| {
            Ok(AthleteProfile {
                first_name: r.get(0)?,
                last_name: r.get(1)?,
                gender: r
                    .get::<_, Option<String>>(2)?
                    .unwrap_or_else(|| "other".into()),
                hr_max: r.get::<_, Option<f64>>(3)?.unwrap_or(190.0),
                hr_rest: r.get::<_, Option<f64>>(4)?.unwrap_or(60.0),
                weight_kg: r.get(5)?,
                height_cm: r.get(6)?,
                ftp_bike_w: r.get(7)?,
                ftp_run_w: r.get(8)?,
            })
        },
    )?)
}

/// Apply KEY=VALUE updates to the single profile row, with validation.
pub fn apply_profile_updates(
    conn: &Connection,
    updates: &[(String, String)],
) -> anyhow::Result<AthleteProfile> {
    let mut p = get_profile(conn)?;
    for (key, value) in updates {
        match key.as_str() {
            "first-name" | "first_name" => p.first_name = Some(value.clone()),
            "last-name" | "last_name" => p.last_name = Some(value.clone()),
            "gender" => {
                let g = value.to_ascii_lowercase();
                if !matches!(g.as_str(), "male" | "female" | "other") {
                    anyhow::bail!("gender must be male, female or other (got '{value}')");
                }
                p.gender = g;
            }
            "hr-max" => {
                p.hr_max = parse_positive(value, "hr-max")?;
            }
            "hr-rest" => {
                p.hr_rest = parse_positive(value, "hr-rest")?;
            }
            "weight" => p.weight_kg = Some(parse_positive(value, "weight")?),
            "height" => p.height_cm = Some(parse_positive(value, "height")?),
            "ftp-bike" => p.ftp_bike_w = Some(parse_positive(value, "ftp-bike")?),
            "ftp-run" => p.ftp_run_w = Some(parse_positive(value, "ftp-run")?),
            _ => anyhow::bail!(
                "unknown profile field '{key}' (known: first-name, last-name, gender, \
                 hr-max, hr-rest, weight, height, ftp-bike, ftp-run)"
            ),
        }
    }
    if p.hr_rest >= p.hr_max {
        anyhow::bail!(
            "hr-rest ({}) must be lower than hr-max ({})",
            p.hr_rest,
            p.hr_max
        );
    }
    update_profile(conn, &p)?;
    Ok(p)
}

fn parse_positive(value: &str, field: &str) -> anyhow::Result<f64> {
    let v: f64 = value
        .parse()
        .with_context(|| format!("{field} expects a number, got '{value}'"))?;
    if v <= 0.0 {
        anyhow::bail!("{field} must be positive (got {v})");
    }
    Ok(v)
}

pub fn update_profile(conn: &Connection, p: &AthleteProfile) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE athlete_profile SET first_name = ?, last_name = ?, gender = ?, hr_max = ?, \
         hr_rest = ?, weight_kg = ?, height_cm = ?, ftp_bike_w = ?, ftp_run_w = ? WHERE id = 1",
        duckdb::params![
            p.first_name,
            p.last_name,
            p.gender,
            p.hr_max,
            p.hr_rest,
            p.weight_kg,
            p.height_cm,
            p.ftp_bike_w,
            p.ftp_run_w,
        ],
    )?;
    Ok(())
}

/// Per-day training load sums keyed by UTC day (db::open pins the session
/// timezone), for ATL/CTL/TSB.
pub fn daily_loads(conn: &Connection, days: i64) -> anyhow::Result<Vec<(chrono::NaiveDate, f64)>> {
    let _ = days;
    let mut stmt = conn.prepare(
        "SELECT date_trunc('day', start_time), COALESCE(sum(training_load), 0) \
         FROM activities GROUP BY 1 ORDER BY 1",
    )?;
    let rows = stmt
        .query_map([], |r| {
            let ts: chrono::DateTime<chrono::Utc> = r.get(0)?;
            Ok((ts.date_naive(), r.get::<_, f64>(1)?))
        })?
        .collect::<duckdb::Result<Vec<_>>>()?;
    Ok(rows)
}

#[derive(Debug, Clone)]
pub struct PlannedRace {
    pub race_id: i64,
    pub event_name: String,
    pub race_date: chrono::NaiveDate,
    pub distance_km: Option<f64>,
    pub sport: String,
}

pub fn add_race(
    conn: &Connection,
    event_name: &str,
    race_date: chrono::NaiveDate,
    distance_km: Option<f64>,
    sport: &str,
) -> anyhow::Result<i64> {
    let exists: i64 = conn.query_row(
        "SELECT count(*) FROM planned_races WHERE event_name = ? AND race_date = ?",
        duckdb::params![event_name, race_date],
        |r| r.get(0),
    )?;
    if exists > 0 {
        anyhow::bail!("race '{event_name}' on {race_date} already exists");
    }
    conn.execute(
        "INSERT INTO planned_races (event_name, race_date, distance_km, sport) \
         VALUES (?, ?, ?, ?)",
        duckdb::params![event_name, race_date, distance_km, sport],
    )?;
    conn.query_row(
        "SELECT race_id FROM planned_races WHERE event_name = ? AND race_date = ?",
        duckdb::params![event_name, race_date],
        |r| r.get(0),
    )
    .context("reading back race id")
}

pub fn list_races(conn: &Connection) -> anyhow::Result<Vec<PlannedRace>> {
    let mut stmt = conn.prepare(
        "SELECT race_id, event_name, race_date, distance_km, sport \
         FROM planned_races ORDER BY race_date, event_name",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(PlannedRace {
                race_id: r.get(0)?,
                event_name: r.get(1)?,
                race_date: r.get(2)?,
                distance_km: r.get(3)?,
                sport: r.get(4)?,
            })
        })?
        .collect::<duckdb::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Delete races matching a name or a YYYY-MM-DD date; returns how many rows
/// were removed.
pub fn remove_race(conn: &Connection, name_or_date: &str) -> anyhow::Result<usize> {
    let n = match chrono::NaiveDate::parse_from_str(name_or_date, "%Y-%m-%d") {
        Ok(date) => conn.execute("DELETE FROM planned_races WHERE race_date = ?", [date])?,
        Err(_) => conn.execute(
            "DELETE FROM planned_races WHERE event_name = ?",
            [name_or_date],
        )?,
    };
    Ok(n)
}

/// Full sample stream of every activity, grouped per activity, so the load
/// of stored activities can be recomputed with the current profile.
pub fn per_activity_samples(conn: &Connection) -> anyhow::Result<Vec<(i64, Vec<Sample>)>> {
    let mut stmt = conn.prepare(
        "SELECT activity_id, time_s, heart_rate FROM samples ORDER BY activity_id, time_s",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, f64>(1)?,
                r.get::<_, Option<f64>>(2)?,
            ))
        })?
        .collect::<duckdb::Result<Vec<_>>>()?;
    let mut out: Vec<(i64, Vec<Sample>)> = Vec::new();
    for (activity_id, time_s, heart_rate) in rows {
        let sample = Sample {
            time_s,
            heart_rate,
            ..Default::default()
        };
        match out.last_mut() {
            Some((last_id, series)) if *last_id == activity_id => series.push(sample),
            _ => out.push((activity_id, vec![sample])),
        }
    }
    Ok(out)
}

/// Average HR and durations of every activity, for the no-stream fallback.
pub fn load_fallback_inputs(
    conn: &Connection,
) -> anyhow::Result<Vec<(i64, Option<f64>, Option<f64>, Option<f64>)>> {
    let mut stmt = conn.prepare(
        "SELECT activity_id, avg_heart_rate, moving_time_s, elapsed_time_s \
         FROM activities ORDER BY activity_id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<f64>>(1)?,
                r.get::<_, Option<f64>>(2)?,
                r.get::<_, Option<f64>>(3)?,
            ))
        })?
        .collect::<duckdb::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn rename_activity(conn: &Connection, activity_id: i64, name: &str) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE activities SET name = ? WHERE activity_id = ?",
        duckdb::params![name, activity_id],
    )
    .context("renaming activity")?;
    Ok(())
}

pub fn set_training_load(conn: &Connection, activity_id: i64, load: f64) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE activities SET training_load = ? WHERE activity_id = ?",
        duckdb::params![load, activity_id],
    )
    .context("updating training load")?;
    Ok(())
}

pub struct Totals {
    pub activities: i64,
    pub distance_m: f64,
    pub moving_time_s: f64,
    pub training_load: f64,
}

pub fn totals(conn: &Connection) -> anyhow::Result<Totals> {
    Ok(conn.query_row(
        "SELECT count(*), COALESCE(sum(distance_m), 0), COALESCE(sum(moving_time_s), 0), \
         COALESCE(sum(training_load), 0) FROM activities",
        [],
        |r| {
            Ok(Totals {
                activities: r.get(0)?,
                distance_m: r.get(1)?,
                moving_time_s: r.get(2)?,
                training_load: r.get(3)?,
            })
        },
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        migrate(&c).unwrap();
        c
    }

    #[test]
    fn planned_races_round_trip() {
        let conn = conn();
        add_race(&conn, "Spring HM", d(2027, 2, 21), Some(21.1), "run").unwrap();
        add_race(&conn, "10K", d(2026, 12, 5), None, "run").unwrap();
        let races = list_races(&conn).unwrap();
        assert_eq!(races.len(), 2);
        // ordered by date
        assert_eq!(races[0].event_name, "10K");
        assert_eq!(races[0].race_date, d(2026, 12, 5));
        assert_eq!(races[0].distance_km, None);
        assert_eq!(races[1].event_name, "Spring HM");
        assert_eq!(races[1].distance_km, Some(21.1));
        assert_eq!(races[1].sport, "run");
    }

    #[test]
    fn duplicate_race_is_rejected() {
        let conn = conn();
        add_race(&conn, "Spring HM", d(2027, 2, 21), Some(21.1), "run").unwrap();
        let err = add_race(&conn, "Spring HM", d(2027, 2, 21), None, "run");
        assert!(err.is_err());
        // same name on another day is fine
        add_race(&conn, "Spring HM", d(2027, 3, 7), Some(21.1), "run").unwrap();
        assert_eq!(list_races(&conn).unwrap().len(), 2);
    }

    #[test]
    fn remove_race_by_name_or_date() {
        let conn = conn();
        add_race(&conn, "Spring HM", d(2027, 2, 21), Some(21.1), "run").unwrap();
        add_race(&conn, "Fall 50k", d(2027, 10, 2), Some(50.0), "run").unwrap();
        assert_eq!(remove_race(&conn, "Spring HM").unwrap(), 1);
        assert_eq!(remove_race(&conn, "2027-10-02").unwrap(), 1);
        assert!(list_races(&conn).unwrap().is_empty());
        assert_eq!(remove_race(&conn, "nope").unwrap(), 0);
    }

    #[test]
    fn rename_activity_updates_name() {
        let conn = conn();
        conn.execute(
            "INSERT INTO activities (name, sport, start_time) VALUES ('Morning Run', 'run', '2026-12-01 08:00:00Z')",
            [],
        )
        .unwrap();
        let id: i64 = conn
            .query_row(
                "SELECT activity_id FROM activities WHERE name = 'Morning Run'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        rename_activity(&conn, id, "Evening Run").unwrap();
        let activities = list_activities(&conn, 10).unwrap();
        assert_eq!(activities.len(), 1);
        assert_eq!(activities[0].name, "Evening Run");
        assert_eq!(get_activity(&conn, id).unwrap().name, "Evening Run");
    }
}
