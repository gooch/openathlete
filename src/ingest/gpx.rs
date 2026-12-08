use crate::metrics::{self, Channel};
use crate::model::{ParsedActivity, Sample};
use anyhow::Context;
use chrono::{DateTime, TimeZone, Utc};
use quick_xml::escape::unescape;
use quick_xml::events::Event;
use quick_xml::Reader;
use quick_xml::XmlVersion;

/// Parse a GPX track. Sensors are read from any namespace by local name,
/// mirroring the reference importer (manual-gpx-import.ts).
pub fn parse(bytes: &[u8]) -> anyhow::Result<ParsedActivity> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(true);

    let mut samples: Vec<Sample> = Vec::new();
    let mut track_name: Option<String> = None;
    let mut track_type: Option<String> = None;
    let mut creator: Option<String> = None;

    let mut in_trk = false;
    let mut in_trkpt = false;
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
                    "gpx" => {
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()) == "creator" {
                                creator = Some(
                                    attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                        .unwrap_or_default()
                                        .trim()
                                        .to_string(),
                                );
                            }
                        }
                    }
                    "trk" => in_trk = true,
                    "name" if in_trk && !in_trkpt => text = Some(String::new()),
                    "type" if in_trk && !in_trkpt => text = Some(String::new()),
                    "trkpt" => {
                        in_trkpt = true;
                        cur = Sample::default();
                        cur_time = None;
                        for attr in e.attributes().flatten() {
                            match local_name(attr.key.as_ref()).as_str() {
                                "lat" => {
                                    cur.lat = attr.value.parse().ok();
                                }
                                "lon" => {
                                    cur.lon = attr.value.parse().ok();
                                }
                                _ => {}
                            }
                        }
                    }
                    "ele" if in_trkpt => text = Some(String::new()),
                    "time" if in_trkpt => text = Some(String::new()),
                    _ if in_trkpt && is_sensor_local(&local) => text = Some(String::new()),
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
                match local.as_str() {
                    "name" if in_trk && !in_trkpt => {
                        if track_name.is_none() {
                            track_name = text.take().map(|s| s.trim().to_string());
                        }
                        text = None;
                    }
                    "type" if in_trk && !in_trkpt => {
                        if track_type.is_none() {
                            track_type = text.take().map(|s| s.trim().to_string());
                        }
                        text = None;
                    }
                    "trkpt" => {
                        if let Some(t) = cur_time {
                            cur.time_s = t.timestamp_millis() as f64 / 1000.0;
                            samples.push(cur);
                        }
                        cur_time = None;
                        in_trkpt = false;
                    }
                    "time" if in_trkpt => {
                        if let Some(t) = text.take() {
                            cur_time = parse_rfc3339(&t).ok();
                        }
                        text = None;
                    }
                    "ele" if in_trkpt => {
                        cur.elevation_m = text.take().and_then(|s| s.trim().parse().ok());
                        text = None;
                    }
                    _ if in_trkpt => {
                        if let Some((channel, value)) = sensor_value(&local, text.as_deref()) {
                            channel.set(&mut cur, Some(value));
                        }
                        text = None;
                    }
                    _ => {
                        text = None;
                    }
                }
                if local == "trk" {
                    in_trk = false;
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => anyhow::bail!("GPX parse: {e}"),
            _ => {}
        }
        buf.clear();
    }

    let mut activity = ParsedActivity::default();
    finalize_xml_track(&mut activity, samples, track_name, track_type, creator)?;
    Ok(activity)
}

fn is_sensor_local(local: &str) -> bool {
    matches!(
        local,
        "hr" | "heartrate" | "cad" | "cadence" | "power" | "watts" | "atemp" | "speed"
    )
}

fn sensor_value(local: &str, text: Option<&str>) -> Option<(Channel, f64)> {
    let value: f64 = text?.trim().parse().ok()?;
    let channel = match local {
        "hr" | "heartrate" => Channel::HeartRate,
        "cad" | "cadence" => Channel::Cadence,
        "power" | "watts" => Channel::Power,
        "atemp" => Channel::Temperature,
        "speed" => Channel::Speed,
        _ => return None,
    };
    Some((channel, value))
}

pub fn parse_f64(v: &str) -> Option<f64> {
    v.trim().parse().ok()
}

pub fn parse_rfc3339(s: &str) -> anyhow::Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(s.trim())
        .context("bad timestamp")?
        .with_timezone(&Utc))
}

pub fn local_name(name: &str) -> String {
    match name.rsplit_once(':') {
        Some((_, local)) => local.to_ascii_lowercase(),
        None => name.to_ascii_lowercase(),
    }
}

/// Shared GPX/TCX post-processing: ordering, time base, sport, channel coverage.
pub(crate) fn finalize_xml_track(
    activity: &mut ParsedActivity,
    mut samples: Vec<Sample>,
    name: Option<String>,
    sport_hint: Option<String>,
    device: Option<String>,
) -> anyhow::Result<()> {
    if samples.len() < 2 {
        anyhow::bail!("needs at least 2 timed track points (a route or plan is not an activity)");
    }
    samples.sort_by(|a, b| a.time_s.partial_cmp(&b.time_s).unwrap_or(std::cmp::Ordering::Equal));
    let t0 = samples[0].time_s;
    let start = Utc
        .timestamp_millis_opt((t0 * 1000.0) as i64)
        .single()
        .context("track has no valid timestamps")?;
    for s in samples.iter_mut() {
        s.time_s -= t0;
    }

    for channel in [
        Channel::HeartRate,
        Channel::Cadence,
        Channel::Power,
        Channel::Speed,
        Channel::Temperature,
    ] {
        metrics::enforce_channel_coverage(&mut samples, channel);
    }

    activity.name = name;
    activity.sport = sport_hint.as_deref().and_then(Sport::from_str);
    activity.device = device;
    activity.start_time = Some(start);
    activity.samples = samples;
    Ok(())
}

use crate::model::Sport;

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/reference/e2e/fixtures/synthetic-run.gpx"
    );

    #[test]
    fn parses_synthetic_gpx() {
        let bytes = std::fs::read(FIXTURE).unwrap();
        let activity = parse(&bytes).unwrap();
        let start = activity.start_time.unwrap();
        assert_eq!(
            start.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "2024-05-02T07:00:00Z"
        );
        assert_eq!(activity.name.as_deref(), Some("Synthetic run"));
        assert_eq!(activity.sport, Some(Sport::Running));
        assert!(activity.samples.len() >= 60);
        let s = activity.samples.first().unwrap();
        assert!((s.lat.unwrap() - 43.36).abs() < 1e-6);
        assert_eq!(s.elevation_m, Some(20.0));
        assert_eq!(s.heart_rate, Some(140.0));
        assert_eq!(s.distance_m, None);
        let last = activity.samples.last().unwrap();
        assert!(last.time_s > 0.0);
        println!("gpx samples={} last_t={}", activity.samples.len(), last.time_s);
    }
}
