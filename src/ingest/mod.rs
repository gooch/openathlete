pub mod fit;
pub mod gpx;
pub mod tcx;

use crate::db;
use crate::metrics::{self, HR_MAX_DEFAULT};
use crate::model::{ParsedActivity, Sport};
use anyhow::Context;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Fit,
    Gpx,
    Tcx,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Fit => "fit",
            Format::Gpx => "gpx",
            Format::Tcx => "tcx",
        }
    }
}

/// Detect by extension first, then by content sniffing.
pub fn detect_format(path: &std::path::Path, bytes: &[u8]) -> anyhow::Result<Format> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "fit" => return Ok(Format::Fit),
        "gpx" => return Ok(Format::Gpx),
        "tcx" => return Ok(Format::Tcx),
        _ => {}
    }
    if bytes.len() >= 12 && &bytes[8..12] == b".FIT" {
        return Ok(Format::Fit);
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
    if head.contains("<TrainingCenterDatabase") {
        return Ok(Format::Tcx);
    }
    if head.contains("<gpx") {
        return Ok(Format::Gpx);
    }
    anyhow::bail!("unsupported file format (expected .fit, .gpx or .tcx)")
}

pub fn parse_file(format: Format, bytes: &[u8]) -> anyhow::Result<ParsedActivity> {
    match format {
        Format::Fit => fit::parse(bytes),
        Format::Gpx => gpx::parse(bytes),
        Format::Tcx => tcx::parse(bytes),
    }
}

/// Resolve the activity name like the reference does:
/// GPX <name> / TCX <Notes> -> filename stem -> sport label, max 100 chars.
pub fn activity_name(activity: &ParsedActivity, path: &std::path::Path) -> Option<String> {
    activity
        .name
        .clone()
        .or_else(|| {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string());
            let sport = activity.sport.unwrap_or(Sport::Other);
            Some(stem.unwrap_or_else(|| sport.title().to_string()))
        })
        .map(|n| n.chars().take(100).collect())
}

pub struct IngestOutcome {
    pub activity_id: Option<i64>,
    pub name: String,
    pub already_imported: bool,
}

pub fn ingest_file(
    conn: &duckdb::Connection,
    path: &std::path::Path,
) -> anyhow::Result<IngestOutcome> {
    let bytes =
        std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let format = detect_format(path, &bytes)?;

    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let external_id = format!("{:x}", hasher.finalize());

    if db::external_id_exists(conn, &external_id)? {
        return Ok(IngestOutcome {
            activity_id: None,
            name: String::new(),
            already_imported: true,
        });
    }

    let mut activity = parse_file(format, &bytes)?;
    compute_missing(&mut activity);
    activity.name = activity_name(&activity, path);

    let profile = db::get_profile(conn)?;
    let male = profile.gender != "female";
    let hr_max = profile.hr_max.max(HR_MAX_DEFAULT.min(profile.hr_max));
    let training_load = metrics::trimp(&activity.samples, hr_max, profile.hr_rest, male).or_else(|| {
        fallback_trimp(
            activity.avg_heart_rate,
            activity.moving_time_s.or(activity.elapsed_time_s),
            hr_max,
            profile.hr_rest,
            male,
        )
    });

    let activity_id = db::insert_activity(
        conn,
        &activity,
        &external_id,
        training_load,
        &path.display().to_string(),
        format.label(),
    )?;
    db::insert_samples(conn, activity_id, &activity.samples)?;
    db::insert_laps(conn, activity_id, &activity.laps)?;

    let name = activity.name.unwrap_or_default();
    Ok(IngestOutcome {
        activity_id: Some(activity_id),
        name,
        already_imported: false,
    })
}

/// Fill summary values the device did not provide. When no device distance
/// series exists, the GPS-computed distance is stored back on the samples.
fn compute_missing(activity: &mut ParsedActivity) {
    let has_distance_stream = activity.samples.iter().any(|s| s.distance_m.is_some());
    if !has_distance_stream {
        let gps = metrics::track_distance(&activity.samples);
        for (s, d) in activity.samples.iter_mut().zip(gps.iter()) {
            s.distance_m = *d;
        }
    }
    let derived = metrics::derive_metrics(&activity.samples, activity.sport);
    if activity.moving_time_s.is_none() {
        activity.moving_time_s = derived.moving_time_s;
    }
    if activity.elapsed_time_s.is_none() {
        activity.elapsed_time_s = derived.elapsed_time_s;
    }
    if activity.distance_m.is_none() {
        activity.distance_m = derived.distance_m;
    }
    if activity.elevation_gain_m.is_none() {
        activity.elevation_gain_m = derived.elevation_gain_m;
    }
    if activity.elevation_loss_m.is_none() {
        activity.elevation_loss_m = derived.elevation_loss_m;
    }
    if activity.max_speed_ms.is_none() {
        activity.max_speed_ms = derived.max_speed_ms;
    }
    if activity.avg_heart_rate.is_none() {
        activity.avg_heart_rate = derived.avg_heart_rate;
    }
    if activity.max_heart_rate.is_none() {
        activity.max_heart_rate = derived.max_heart_rate;
    }
    if activity.avg_power.is_none() {
        activity.avg_power = derived.avg_power;
    }
    if activity.max_power.is_none() {
        activity.max_power = derived.max_power;
    }
    if activity.normalized_power.is_none() {
        activity.normalized_power = derived.normalized_power;
    }
    if activity.avg_cadence.is_none() {
        activity.avg_cadence = derived.avg_cadence;
    }
    if activity.kilojoules.is_none() {
        activity.kilojoules = derived
            .avg_power
            .zip(activity.moving_time_s)
            .map(|(w, t)| w * t / 1000.0);
    }
}

/// TRIMP from averages when the file has no heart-rate stream.
fn fallback_trimp(
    avg_hr: Option<f64>,
    seconds: Option<f64>,
    hr_max: f64,
    hr_rest: f64,
    male: bool,
) -> Option<f64> {
    let (k, y) = if male { (1.92, 0.64) } else { (1.67, 0.86) };
    let hr = avg_hr?;
    let minutes = seconds? / 60.0;
    let hrr = (hr - hr_rest) / (hr_max - hr_rest);
    (hrr > 0.0).then(|| minutes * hrr * y * (k * hrr).exp())
}

/// Recompute the training load of every stored activity with the current
/// profile, like the reference app does after HR max or resting HR changed.
/// Returns (updated, skipped): skipped activities have no usable heart-rate
/// data and keep their stored load (or lack of it).
pub fn recalculate_loads(conn: &duckdb::Connection) -> anyhow::Result<(usize, usize)> {
    let profile = db::get_profile(conn)?;
    let male = profile.gender != "female";
    let hr_max = profile.hr_max.max(HR_MAX_DEFAULT.min(profile.hr_max));
    let hr_rest = profile.hr_rest;

    let mut streams = db::per_activity_samples(conn)?.into_iter().peekable();
    let mut updated = 0usize;
    let mut skipped = 0usize;
    for (activity_id, avg_hr, moving, elapsed) in db::load_fallback_inputs(conn)? {
        while matches!(streams.peek(), Some((stream_id, _)) if *stream_id < activity_id) {
            streams.next();
        }
        let load = streams
            .peek()
            .filter(|(stream_id, _)| *stream_id == activity_id)
            .and_then(|(_, series)| metrics::trimp(series, hr_max, hr_rest, male))
            .or_else(|| {
                fallback_trimp(avg_hr, moving.or(elapsed), hr_max, hr_rest, male)
            });
        match load {
            Some(value) => {
                db::set_training_load(conn, activity_id, value)?;
                updated += 1;
            }
            None => skipped += 1,
        }
    }
    Ok((updated, skipped))
}

pub fn ingest_paths(
    conn: &duckdb::Connection,
    paths: &[std::path::PathBuf],
) -> anyhow::Result<(usize, usize)> {
    let mut imported = 0;
    let mut skipped = 0;
    for p in paths {
        match ingest_file(conn, p) {
            Ok(outcome) => {
                if outcome.already_imported {
                    skipped += 1;
                    println!("skip   {} (already imported)", p.display());
                } else {
                    imported += 1;
                    println!("import {} -> {}", p.display(), outcome.name);
                }
            }
            Err(e) => {
                eprintln!("error  {}: {e:#}", p.display());
            }
        }
    }
    Ok((imported, skipped))
}
