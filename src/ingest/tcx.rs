use crate::metrics::{self, Channel};
use crate::model::{Lap, ParsedActivity, Sample, Sport};
use anyhow::Context;
use chrono::{DateTime, TimeZone, Utc};
use quick_xml::escape::unescape;
use quick_xml::events::Event;
use quick_xml::Reader;
use quick_xml::XmlVersion;

use super::gpx::{local_name, parse_rfc3339};

/// Parse a TCX activity file, mirroring the reference (manual-tcx-import.ts):
/// lap summaries win over stream-derived values; only Running/Biking are
/// recognized as sports, everything else is OTHER.
pub fn parse(bytes: &[u8]) -> anyhow::Result<ParsedActivity> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(true);

    let mut samples: Vec<Sample> = Vec::new();
    let mut laps: Vec<Lap> = Vec::new();
    let mut sport_attr: Option<String> = None;
    let mut activity_start: Option<DateTime<Utc>> = None;
    let mut notes: Option<String> = None;
    let mut creator: Option<String> = None;

    let mut in_trackpoint = false;
    let mut in_lap = false;
    let mut in_avg_hr_lap = false;
    let mut in_max_hr_lap = false;
    let mut in_creator = false;
    let mut cur = Sample::default();
    let mut cur_time: Option<DateTime<Utc>> = None;
    let mut text: Option<String> = None;

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let local = local_name(e.name().as_ref());
                text = None;
                match local.as_str() {
                    "activity" => {
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()) == "sport" {
                                sport_attr = Some(
                                    attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                        .unwrap_or_default()
                                        .trim()
                                        .to_string(),
                                );
                            }
                        }
                        in_lap = false;
                    }
                    "lap" => {
                        in_lap = true;
                        let mut lap = Lap::default();
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()) == "starttime" {
                                if let Ok(t) = parse_rfc3339(&attr.value) {
                                    lap.start_s = t.timestamp_millis() as f64 / 1000.0;
                                }
                            }
                        }
                        laps.push(lap);
                    }
                    "id" if !in_lap && !in_trackpoint => text = Some(String::new()),
                    "notes" if !in_trackpoint => text = Some(String::new()),
                    "creator" if !in_lap => in_creator = true,
                    "averageheartratebpm" if in_lap => in_avg_hr_lap = true,
                    "maximumheartratebpm" if in_lap => in_max_hr_lap = true,
                    "trackpoint" => {
                        in_trackpoint = true;
                        cur = Sample::default();
                        cur_time = None;
                    }
                    "time" if in_trackpoint => text = Some(String::new()),
                    "position" if in_trackpoint => {}
                    "latitudedegrees" if in_trackpoint => text = Some(String::new()),
                    "longitudedegrees" if in_trackpoint => text = Some(String::new()),
                    "altitudemeters" if in_trackpoint => text = Some(String::new()),
                    "distancemeters" if in_trackpoint => text = Some(String::new()),
                    "speed" if in_trackpoint => text = Some(String::new()),
                    "watts" if in_trackpoint => text = Some(String::new()),
                    "value" if in_trackpoint => text = Some(String::new()),
                    "cadence" | "runcadence" if in_trackpoint => text = Some(String::new()),
                    "totaltimeseconds" if in_lap => text = Some(String::new()),
                    "distancemeters" if in_lap && !in_trackpoint => text = Some(String::new()),
                    "calories" if in_lap => text = Some(String::new()),
                    "value" if in_lap && !in_trackpoint => text = Some(String::new()),
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(t_ref) = text.as_mut() {
                    let raw = t.xml_content(XmlVersion::Implicit1_0);
                    match unescape(&raw) {
                        Ok(s) => t_ref.push_str(&s),
                        Err(_) => t_ref.push_str(&raw),
                    }
                }
            }
            Ok(Event::End(e)) => {
                let local = local_name(e.name().as_ref());
                let value = text.take().map(|s| s.trim().to_string());
                match local.as_str() {
                    "id" if !in_lap && !in_trackpoint => {
                        if activity_start.is_none() {
                            if let Some(v) = value {
                                activity_start = parse_rfc3339(&v).ok();
                            }
                        }
                    }
                    "notes" if !in_trackpoint => {
                        if notes.is_none() {
                            notes = value;
                        }
                    }
                    "name" if in_creator => {
                        creator = value;
                        in_creator = false;
                    }
                    "trackpoint" => {
                        in_trackpoint = false;
                        if let Some(t) = cur_time {
                            cur.time_s = t.timestamp_millis() as f64 / 1000.0;
                            samples.push(cur);
                        }
                        cur_time = None;
                    }
                    "time" if in_trackpoint => {
                        if let Some(v) = value {
                            cur_time = parse_rfc3339(&v).ok();
                        }
                    }
                    "latitudedegrees" if in_trackpoint => {
                        cur.lat = value.and_then(|v| v.parse().ok());
                    }
                    "longitudedegrees" if in_trackpoint => {
                        cur.lon = value.and_then(|v| v.parse().ok());
                    }
                    "altitudemeters" if in_trackpoint => {
                        cur.elevation_m = value.and_then(|v| v.parse().ok());
                    }
                    "distancemeters" if in_trackpoint => {
                        cur.distance_m = value.and_then(|v| v.parse().ok());
                    }
                    "speed" | "runningspeed" if in_trackpoint => {
                        cur.speed_ms = value.and_then(|v| v.parse().ok());
                    }
                    "watts" if in_trackpoint => {
                        cur.power = value.and_then(|v| v.parse().ok());
                    }
                    "cadence" | "runcadence" if in_trackpoint => {
                        cur.cadence = value.and_then(|v| v.parse().ok());
                    }
                    "value" if in_trackpoint => {
                        // HeartRateBpm/Value (also inside Position there is no Value)
                        if cur.heart_rate.is_none() {
                            cur.heart_rate = value.and_then(|v| v.parse().ok());
                        }
                    }
                    "totaltimeseconds" if in_lap => {
                        if let Some(lap) = laps.last_mut() {
                            lap.moving_time_s = value.and_then(|v| v.parse().ok());
                        }
                    }
                    "distancemeters" if in_lap => {
                        if let Some(lap) = laps.last_mut() {
                            lap.distance_m = value.and_then(|v| v.parse().ok());
                        }
                    }
                    "maximumspeed" if in_lap => {}
                    "averageheartratebpm" if in_lap => in_avg_hr_lap = false,
                    "maximumheartratebpm" if in_lap => in_max_hr_lap = false,
                    "value" if in_lap && in_avg_hr_lap => {
                        if let Some(lap) = laps.last_mut() {
                            lap.avg_heart_rate = value.and_then(|v| v.parse().ok());
                        }
                    }
                    "value" if in_lap && in_max_hr_lap => {
                        if let Some(lap) = laps.last_mut() {
                            lap.max_heart_rate = value.and_then(|v| v.parse().ok());
                        }
                    }
                    "calories" if in_lap => {
                        if let Some(lap) = laps.last_mut() {
                            lap.calories = value.and_then(|v| v.parse().ok());
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => anyhow::bail!("TCX parse: {e}"),
            _ => {}
        }
        buf.clear();
    }

    let sport = sport_attr.as_deref().and_then(|s| match s {
        "Running" => Some(Sport::Running),
        "Biking" => Some(Sport::Cycling),
        _ => None,
    });

    let mut activity = ParsedActivity::default();
    finalize_tcx(&mut activity, samples, laps, notes, sport, creator, activity_start)?;
    Ok(activity)
}

/// Convert lap absolute start times to offsets, attach lap summaries,
/// and finalize the activity like other XML tracks.
fn finalize_tcx(
    activity: &mut ParsedActivity,
    mut samples: Vec<Sample>,
    mut laps: Vec<Lap>,
    notes: Option<String>,
    sport: Option<Sport>,
    creator: Option<String>,
    activity_start: Option<DateTime<Utc>>,
) -> anyhow::Result<()> {
    if samples.len() < 2 {
        anyhow::bail!("needs at least 2 timed track points");
    }
    samples.sort_by(|a, b| a.time_s.partial_cmp(&b.time_s).unwrap_or(std::cmp::Ordering::Equal));
    let t0 = samples[0].time_s;
    let start = activity_start
        .or_else(|| {
            Utc.timestamp_millis_opt((t0 * 1000.0) as i64).single()
        })
        .context("activity has no start time")?;
    for s in samples.iter_mut() {
        s.time_s -= t0;
    }

    for channel in [
        Channel::HeartRate,
        Channel::Cadence,
        Channel::Power,
        Channel::Speed,
    ] {
        metrics::enforce_channel_coverage(&mut samples, channel);
    }

    let base_millis = start.timestamp_millis() as f64 / 1000.0;
    for i in 0..laps.len() {
        laps[i].start_s = (laps[i].start_s - base_millis).max(0.0);
    }
    laps.sort_by(|a, b| a.start_s.partial_cmp(&b.start_s).unwrap_or(std::cmp::Ordering::Equal));
    for i in 0..laps.len() {
        let next_start = laps.get(i + 1).and_then(|l| {
            (l.start_s > laps[i].start_s).then_some(l.start_s)
        });
        let lap = &mut laps[i];
        lap.end_s = next_start.unwrap_or_else(|| {
            lap.start_s + lap.moving_time_s.unwrap_or_else(|| {
                samples.last().map(|s| s.time_s).unwrap_or(0.0) - lap.start_s
            })
        });
    }

    activity.name = notes;
    activity.sport = sport;
    activity.device = creator;
    activity.start_time = Some(start);
    activity.samples = samples;
    activity.laps = laps;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/reference/e2e/fixtures/synthetic-run.tcx"
    );

    #[test]
    fn parses_synthetic_tcx() {
        let bytes = std::fs::read(FIXTURE).unwrap();
        let activity = parse(&bytes).unwrap();
        let start = activity.start_time.unwrap();
        assert_eq!(
            start.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "2024-05-03T07:00:00Z"
        );
        assert_eq!(activity.sport, Some(Sport::Running));
        assert!(activity.samples.len() >= 50);
        let s = activity.samples.first().unwrap();
        assert!((s.lat.unwrap() - 43.36).abs() < 1e-6);
        assert_eq!(s.elevation_m, Some(20.0));
        assert_eq!(s.heart_rate, Some(140.0));
        assert_eq!(s.cadence, Some(85.0));
        assert_eq!(s.distance_m, Some(0.0));
        assert!(!activity.laps.is_empty());
        let lap = activity.laps.first().unwrap();
        assert_eq!(lap.distance_m, Some(750.0));
        assert_eq!(lap.avg_heart_rate, Some(144.0));
        assert_eq!(lap.max_heart_rate, Some(149.0));
        assert_eq!(lap.calories, Some(60.0));
        println!("tcx samples={} laps={}", activity.samples.len(), activity.laps.len());
    }
}
