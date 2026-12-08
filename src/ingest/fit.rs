use crate::metrics;
use crate::model::{Lap, ParsedActivity, Sample, Sport};
use chrono::{DateTime, Utc};
use fitparser::profile::MesgNum;
use fitparser::{FitDataField, Value};

pub fn parse(bytes: &[u8]) -> anyhow::Result<ParsedActivity> {
    let records = fitparser::from_bytes(bytes).map_err(|e| anyhow::anyhow!("FIT decode: {e}"))?;
    let mut activity = ParsedActivity::default();

    let mut samples: Vec<Sample> = Vec::new();
    let mut sample_times: Vec<DateTime<Utc>> = Vec::new();
    let mut laps: Vec<Lap> = Vec::new();
    let mut lap_starts: Vec<Option<DateTime<Utc>>> = Vec::new();
    let mut session_start: Option<DateTime<Utc>> = None;
    let mut first_record_time: Option<DateTime<Utc>> = None;
    let mut session_sport: Option<String> = None;
    let mut session_sub_sport: Option<String> = None;

    for rec in records {
        match rec.kind() {
            MesgNum::Record => {
                let mut s = Sample::default();
                let mut t: Option<DateTime<Utc>> = None;
                for field in rec.fields() {
                    match field.name() {
                        "timestamp" => t = timestamp(field),
                        "position_lat" => s.lat = num(field).map(semicircle_to_deg),
                        "position_long" => s.lon = num(field).map(semicircle_to_deg),
                        "altitude" | "enhanced_altitude" => {
                            if s.elevation_m.is_none() {
                                s.elevation_m = num(field);
                            }
                        }
                        "heart_rate" => s.heart_rate = num(field),
                        "cadence" => s.cadence = num(field),
                        "power" => s.power = num(field),
                        "distance" => s.distance_m = num(field),
                        "speed" | "enhanced_speed" => {
                            if s.speed_ms.is_none() {
                                s.speed_ms = num(field);
                            }
                        }
                        "temperature" => s.temperature_c = num(field),
                        _ => {}
                    }
                }
                if let Some(t) = t {
                    if first_record_time.is_none() {
                        first_record_time = Some(t);
                    }
                    sample_times.push(t);
                    samples.push(s);
                }
            }
            MesgNum::Session => {
                for field in rec.fields() {
                    match field.name() {
                        "start_time" => session_start = timestamp(field),
                        "total_timer_time" => activity.moving_time_s = num(field),
                        "total_elapsed_time" => activity.elapsed_time_s = num(field),
                        "total_distance" => activity.distance_m = num(field),
                        "total_ascent" => {
                            activity.elevation_gain_m = num(field).filter(|v| *v > 0.0)
                        }
                        "total_descent" => {
                            activity.elevation_loss_m = num(field).filter(|v| *v > 0.0)
                        }
                        "max_speed" | "enhanced_max_speed" => {
                            activity.max_speed_ms = num(field)
                        }
                        "avg_heart_rate" => activity.avg_heart_rate = num(field),
                        "max_heart_rate" => activity.max_heart_rate = num(field),
                        "avg_power" => activity.avg_power = num(field),
                        "max_power" => activity.max_power = num(field),
                        "normalized_power" => activity.normalized_power = num(field),
                        "avg_cadence" => activity.avg_cadence = num(field),
                        "total_calories" => {
                            if activity.kilojoules.is_none() {
                                activity.kilojoules =
                                    num(field).map(|kcal| kcal * 4.184 / 1000.0);
                            }
                        }
                        "total_work" => {
                            activity.kilojoules = num(field).map(|j| j / 1000.0);
                        }
                        "sport" => session_sport = Some(field.value().to_string()),
                        "sub_sport" => session_sub_sport = Some(field.value().to_string()),
                        _ => {}
                    }
                }
            }
            MesgNum::Lap => {
                let mut lap = Lap::default();
                let mut start: Option<DateTime<Utc>> = None;
                for field in rec.fields() {
                    match field.name() {
                        "start_time" => start = timestamp(field),
                        "total_timer_time" => lap.moving_time_s = num(field),
                        "total_distance" => lap.distance_m = num(field),
                        "avg_heart_rate" => lap.avg_heart_rate = num(field),
                        "max_heart_rate" => lap.max_heart_rate = num(field),
                        "avg_power" => lap.avg_power = num(field),
                        "avg_cadence" => lap.avg_cadence = num(field),
                        "total_calories" => lap.calories = num(field),
                        _ => {}
                    }
                }
                lap_starts.push(start);
                laps.push(lap);
            }
            MesgNum::FileId => {
                let mut manufacturer: Option<String> = None;
                let mut product: Option<String> = None;
                for field in rec.fields() {
                    match field.name() {
                        "manufacturer" => manufacturer = Some(field.value().to_string()),
                        "product" => product = Some(field.value().to_string()),
                        _ => {}
                    }
                }
                if let Some(m) = manufacturer {
                    activity.device = Some(match product {
                        Some(p) => format!("{m} {p}"),
                        None => m,
                    });
                }
            }
            _ => {}
        }
    }

    let base = session_start.or(first_record_time);
    let Some(base) = base else {
        anyhow::bail!("FIT file has no session or record timestamps");
    };

    for (s, t) in samples.iter_mut().zip(sample_times.iter()) {
        s.time_s = (*t - base).num_milliseconds() as f64 / 1000.0;
    }
    for (lap, start) in laps.iter_mut().zip(lap_starts.iter()) {
        if let Some(start) = start {
            lap.start_s = (*start - base).num_milliseconds() as f64 / 1000.0;
        }
    }
    for i in 0..laps.len() {
        let next_start = laps.get(i + 1).and_then(|l| {
            (l.start_s > laps[i].start_s).then_some(l.start_s)
        });
        let lap = &mut laps[i];
        lap.end_s = next_start.unwrap_or_else(|| {
            elapsed_end(&samples, lap.start_s, lap.moving_time_s)
        });
    }

    samples.retain(|s| s.time_s >= 0.0);
    samples.sort_by(|a, b| a.time_s.partial_cmp(&b.time_s).unwrap_or(std::cmp::Ordering::Equal));

    for channel in [
        metrics::Channel::HeartRate,
        metrics::Channel::Cadence,
        metrics::Channel::Power,
        metrics::Channel::Speed,
    ] {
        if metrics::channel_available(&samples, channel) {
            metrics::fill_sensor_gaps(&mut samples, channel);
        }
    }

    activity.sport = session_sport
        .as_deref()
        .and_then(Sport::from_str)
        .or_else(|| {
            session_sub_sport
                .as_deref()
                .and_then(|s| Sport::from_str(s).filter(|sp| *sp != Sport::Other))
        });
    activity.start_time = Some(base);
    activity.samples = samples;
    activity.laps = laps;
    Ok(activity)
}

fn elapsed_end(samples: &[Sample], start_s: f64, moving_time: Option<f64>) -> f64 {
    let last = samples.last().map(|s| s.time_s).unwrap_or(start_s);
    start_s + moving_time.unwrap_or(last - start_s)
}

fn timestamp(field: &FitDataField) -> Option<DateTime<Utc>> {
    match field.value() {
        Value::Timestamp(t) => Some(t.with_timezone(&Utc)),
        _ => None,
    }
}

fn num(field: &FitDataField) -> Option<f64> {
    match field.value() {
        Value::Array(vals) => vals.first().and_then(scalar_to_f64),
        v => scalar_to_f64(v),
    }
}

fn scalar_to_f64(v: &Value) -> Option<f64> {
    use Value::*;
    match v {
        Float32(x) => Some(*x as f64),
        Float64(x) => Some(*x),
        SInt8(x) => Some(*x as f64),
        UInt8(x) => Some(*x as f64),
        SInt16(x) => Some(*x as f64),
        UInt16(x) => Some(*x as f64),
        SInt32(x) => Some(*x as f64),
        UInt32(x) => Some(*x as f64),
        SInt64(x) => Some(*x as f64),
        UInt64(x) => Some(*x as f64),
        UInt8z(x) => Some(*x as f64),
        UInt16z(x) => Some(*x as f64),
        UInt32z(x) => Some(*x as f64),
        UInt64z(x) => Some(*x as f64),
        _ => None,
    }
}

fn semicircle_to_deg(v: f64) -> f64 {
    v * 180.0 / 2147483648.0
}

/// Sport mapping from the reference (manual-fit-import.ts fitSport()).
pub fn fit_sport(sport: u8, sub_sport: Option<u8>) -> Sport {
    match (sport, sub_sport) {
        (1, Some(3)) => Sport::TrailRunning,
        (1, _) => Sport::Running,
        (2, Some(8)) => Sport::MountainBiking,
        (2, Some(46)) => Sport::GravelCycling,
        (2, Some(58)) => Sport::VirtualRide,
        (2, _) => Sport::Cycling,
        (5, _) => Sport::Swimming,
        (11, _) => Sport::Walking,
        (12, _) => Sport::NordicSki,
        (13, _) => Sport::AlpineSki,
        (14, _) => Sport::Snowboard,
        (15, _) => Sport::Rowing,
        (17, _) => Sport::Hiking,
        (21, _) => Sport::EBikeRide,
        (31, _) => Sport::RockClimbing,
        (35, _) => Sport::Snowshoe,
        (41, _) => Sport::Kayaking,
        (10, Some(20)) | (4, Some(20)) => Sport::Strength,
        (10, _) | (4, _) => Sport::Workout,
        _ => Sport::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/reference/e2e/fixtures/synthetic-run.fit"
    );

    #[test]
    fn parses_synthetic_fit() {
        let bytes = std::fs::read(FIXTURE).unwrap();
        let activity = parse(&bytes).unwrap();
        let start = activity.start_time.unwrap();
        assert_eq!(start.format("%Y-%m-%dT%H:%M:%SZ").to_string(), "2024-05-01T07:00:00Z");
        assert!(!activity.samples.is_empty());
        println!("sport={:?}", activity.sport);
        println!("moving={:?} elapsed={:?}", activity.moving_time_s, activity.elapsed_time_s);
        println!("distance={:?} gain={:?} max_speed={:?}", activity.distance_m, activity.elevation_gain_m, activity.max_speed_ms);
        println!("hr avg/max={:?}/{:?}", activity.avg_heart_rate, activity.max_heart_rate);
        println!("laps={}", activity.laps.len());
        println!("device={:?}", activity.device);
        println!("first sample: {:?}", activity.samples.first().unwrap());
        for f in ["distance", "speed", "altitude"] {
            let present = activity.samples.iter().filter(|s| match f {
                "distance" => s.distance_m.is_some(),
                "speed" => s.speed_ms.is_some(),
                "altitude" => s.elevation_m.is_some(),
                _ => false,
            }).count();
            println!("channel {f}: {present}/{}", activity.samples.len());
        }
        let last = activity.samples.last().unwrap();
        println!("last sample t={} dist={:?} lat={:?} lon={:?}", last.time_s, last.distance_m, last.lat, last.lon);
    }
}
