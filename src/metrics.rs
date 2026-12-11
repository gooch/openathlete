use crate::model::{Sample, Sport};

pub const ELEVATION_THRESHOLD_M: f64 = 2.0;
pub const MOVING_SPEED_MS: f64 = 0.3;
pub const MAX_SPEED_WINDOW_S: f64 = 10.0;
pub const MAX_PLAUSIBLE_SPEED_MS: f64 = 50.0;
pub const MIN_CHANNEL_COVERAGE: f64 = 0.9;
pub const MAX_SENSOR_GAP_S: f64 = 60.0;
pub const NP_WINDOW_S: f64 = 30.0;
pub const HR_MAX_DEFAULT: f64 = 190.0;
pub const HR_REST_DEFAULT: f64 = 60.0;
pub const ATL_DAYS: u32 = 7;
pub const CTL_DAYS: u32 = 42;

/// EWMA weight of a single day's load for a time constant of `days`
/// (1 - exp(-1/days), as in the reference implementation).
pub fn ema_alpha(days: f64) -> f64 {
    1.0 - (-1.0 / days).exp()
}

const EARTH_RADIUS_M: f64 = 6_371_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    HeartRate,
    Cadence,
    Power,
    Speed,
    Temperature,
}

impl Channel {
    pub fn get(self, s: &Sample) -> Option<f64> {
        match self {
            Channel::HeartRate => s.heart_rate,
            Channel::Cadence => s.cadence,
            Channel::Power => s.power,
            Channel::Speed => s.speed_ms,
            Channel::Temperature => s.temperature_c,
        }
    }

    pub fn set(self, s: &mut Sample, v: Option<f64>) {
        match self {
            Channel::HeartRate => s.heart_rate = v,
            Channel::Cadence => s.cadence = v,
            Channel::Power => s.power = v,
            Channel::Speed => s.speed_ms = v,
            Channel::Temperature => s.temperature_c = v,
        }
    }
}

pub fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (lat1, lat2) = (lat1.to_radians(), lat2.to_radians());
    let dlat = lat2 - lat1;
    let dlon = lon2.to_radians() - lon1.to_radians();
    let a = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * a.sqrt().asin()
}

pub fn is_valid_gps(lat: Option<f64>, lon: Option<f64>) -> bool {
    match (lat, lon) {
        (Some(lat), Some(lon)) => {
            lat.abs() <= 90.0 && lon.abs() <= 180.0 && !(lat == 0.0 && lon == 0.0)
        }
        _ => false,
    }
}

/// GPS track distance in meters, dropping steps that imply > 50 m/s.
pub fn track_distance(samples: &[Sample]) -> Vec<Option<f64>> {
    let mut out = Vec::with_capacity(samples.len());
    let mut prev: Option<(f64, f64, f64)> = None;
    let mut acc = 0.0;
    for s in samples {
        if is_valid_gps(s.lat, s.lon) {
            if let Some((pt, plat, plon)) = prev {
                let dt = s.time_s - pt;
                let step = haversine_m(plat, plon, s.lat.unwrap(), s.lon.unwrap());
                if dt > 0.0 && step / dt <= MAX_PLAUSIBLE_SPEED_MS {
                    acc += step;
                }
            }
            prev = Some((s.time_s, s.lat.unwrap(), s.lon.unwrap()));
            out.push(Some(acc));
        } else {
            out.push(None);
        }
    }
    out
}

/// Sum of positive rises using a 2 m hysteresis threshold.
pub fn elevation_gain(elevations: impl Iterator<Item = f64>) -> f64 {
    let mut iter = elevations;
    let Some(mut reference) = iter.next() else {
        return 0.0;
    };
    let mut gain = 0.0;
    for ele in iter {
        if ele >= reference + ELEVATION_THRESHOLD_M {
            gain += ele - reference;
            reference = ele;
        } else if ele < reference {
            reference = ele;
        }
    }
    gain
}

pub fn elevation_loss(elevations: impl Iterator<Item = f64>) -> f64 {
    let mut iter = elevations;
    let Some(mut reference) = iter.next() else {
        return 0.0;
    };
    let mut loss = 0.0;
    for ele in iter {
        if ele <= reference - ELEVATION_THRESHOLD_M {
            loss += reference - ele;
            reference = ele;
        } else if ele > reference {
            reference = ele;
        }
    }
    loss
}

/// Time spent moving: intervals where the distance step implies >= 0.3 m/s.
pub fn track_moving_time(samples: &[Sample]) -> Option<f64> {
    let distances: Vec<Option<f64>> = samples.iter().map(|s| s.distance_m).collect();
    if !distances.iter().any(|d| d.is_some()) {
        return None;
    }
    let mut moving = 0.0;
    for i in 1..samples.len() {
        let dt = samples[i].time_s - samples[i - 1].time_s;
        if dt <= 0.0 {
            continue;
        }
        if let (Some(d0), Some(d1)) = (distances[i - 1], distances[i]) {
            if (d1 - d0) / dt >= MOVING_SPEED_MS {
                moving += dt;
            }
        }
    }
    Some(moving)
}

/// Best average speed over any window of at least `window_s` seconds.
pub fn best_window_speed(samples: &[Sample], window_s: f64) -> Option<f64> {
    let mut best = 0.0f64;
    let mut found = false;
    let mut i = 0;
    for j in 1..samples.len() {
        while i < j && samples[j].time_s - samples[i].time_s >= window_s {
            if let (Some(d0), Some(d1)) = (samples[i].distance_m, samples[j].distance_m) {
                let dt = samples[j].time_s - samples[i].time_s;
                if dt > 0.0 {
                    let speed = (d1 - d0) / dt;
                    if speed > best {
                        best = speed;
                        found = true;
                    }
                }
            }
            i += 1;
        }
    }
    found.then_some(best)
}

pub fn mean_of(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (mut sum, mut n) = (0.0, 0u64);
    for v in values {
        sum += v;
        n += 1;
    }
    (n > 0).then(|| sum / n as f64)
}

pub fn max_of(values: impl Iterator<Item = f64>) -> Option<f64> {
    values.fold(None, |acc: Option<f64>, v| {
        Some(acc.map_or(v, |m| m.max(v)))
    })
}

/// Coggan normalized power: 30 s rolling mean, then the quartic root mean square.
pub fn normalized_power(samples: &[Sample]) -> Option<f64> {
    let n = samples.len();
    if n == 0 {
        return None;
    }
    if n == 1 {
        return samples[0].power;
    }
    let mut rolled = Vec::with_capacity(n);
    let mut i = 0;
    for j in 0..n {
        while i < j && samples[j].time_s - samples[i].time_s > NP_WINDOW_S {
            i += 1;
        }
        let (mut sum, mut cnt) = (0.0, 0u64);
        for k in i..=j {
            if let Some(p) = samples[k].power {
                sum += p;
                cnt += 1;
            }
        }
        rolled.push((cnt > 0).then(|| (sum / cnt as f64).powi(4)));
    }
    let mut weighted_sum = 0.0;
    let mut total_dt = 0.0;
    for j in 1..n {
        let dt = samples[j].time_s - samples[j - 1].time_s;
        if dt <= 0.0 {
            continue;
        }
        if let Some(v) = rolled[j] {
            weighted_sum += v * dt;
            total_dt += dt;
        }
    }
    if total_dt > 0.0 {
        Some((weighted_sum / total_dt).powf(0.25))
    } else {
        rolled.into_iter().flatten().next().map(|v| v.powf(0.25))
    }
}

/// Banister TRIMP, integrated over the stream intervals.
pub fn trimp(samples: &[Sample], hr_max: f64, hr_rest: f64, male: bool) -> Option<f64> {
    let (k, y) = if male { (1.92, 0.64) } else { (1.67, 0.86) };
    let reserve = hr_max - hr_rest;
    if reserve <= 0.0 {
        return None;
    }
    let mut total = 0.0;
    for i in 1..samples.len() {
        let dt = samples[i].time_s - samples[i - 1].time_s;
        if dt <= 0.0 {
            continue;
        }
        let Some(hr) = samples[i].heart_rate else {
            continue;
        };
        let hrr = (hr - hr_rest) / reserve;
        if hrr <= 0.0 {
            continue;
        }
        total += (dt / 60.0) * hrr * y * (k * hrr).exp();
    }
    (total > 0.0).then_some(total)
}

/// Minetti et al. 2002 energy cost of running at grade i (J/kg/m).
fn minetti_cost(grade: f64) -> f64 {
    let i = grade.clamp(-0.3, 0.3);
    155.4 * i.powi(5) - 30.4 * i.powi(4) - 43.3 * i.powi(3) + 46.3 * i.powi(2) + 19.5 * i + 3.6
}

/// Average grade-adjusted speed (m/s) for running, via the Minetti model.
pub fn average_gap_speed(samples: &[Sample]) -> Option<f64> {
    let dists: Vec<Option<f64>> = samples.iter().map(|s| s.distance_m).collect();
    let window_m = 10.0;
    let mut values = Vec::new();
    for j in 0..samples.len() {
        if j == 0 || dists[j].is_none() || dists[j - 1].is_none() {
            continue;
        }
        let dt = samples[j].time_s - samples[j - 1].time_s;
        if dt <= 0.0 {
            continue;
        }
        let speed = (dists[j].unwrap() - dists[j - 1].unwrap()) / dt;
        let mut lo = j;
        while lo > 0
            && dists[lo].is_some()
            && dists[j].unwrap() - dists[lo].unwrap() <= window_m / 2.0
        {
            lo -= 1;
        }
        let mut hi = j;
        while hi + 1 < samples.len()
            && dists[hi + 1].is_some()
            && dists[hi + 1].unwrap() - dists[j].unwrap() <= window_m / 2.0
        {
            hi += 1;
        }
        match (
            dists[lo],
            dists[hi],
            samples[lo].elevation_m,
            samples[hi].elevation_m,
        ) {
            (Some(dl), Some(dh), Some(el), Some(eh)) if dh - dl > 1.0 => {
                let grade = (eh - el) / (dh - dl);
                values.push(speed * minetti_cost(grade) / minetti_cost(0.0));
            }
            _ => {}
        }
    }
    mean_of(values.into_iter())
}

/// Drop a channel unless present on >= 90% of samples (reference rule for XML tracks).
pub fn enforce_channel_coverage(samples: &mut [Sample], channel: Channel) {
    if samples.is_empty() {
        return;
    }
    let covered = samples.iter().filter(|s| channel.get(s).is_some()).count();
    if covered as f64 / (samples.len() as f64) < MIN_CHANNEL_COVERAGE {
        for s in samples.iter_mut() {
            channel.set(s, None);
        }
    }
}

/// Fill sensor dropouts up to 60 s with the last known value.
pub fn fill_sensor_gaps(samples: &mut [Sample], channel: Channel) {
    let mut last: Option<(f64, f64)> = None;
    for s in samples.iter_mut() {
        if let Some(v) = channel.get(s) {
            last = Some((s.time_s, v));
        } else if let Some((t, v)) = last {
            if s.time_s - t <= MAX_SENSOR_GAP_S {
                channel.set(s, Some(v));
            }
        }
    }
}

pub fn channel_available(samples: &[Sample], channel: Channel) -> bool {
    samples.iter().any(|s| channel.get(s).is_some())
}

/// Device distance wins only when the series is monotonic.
fn device_distance_monotonic(samples: &[Sample]) -> bool {
    let mut prev: Option<f64> = None;
    for d in samples.iter().filter_map(|s| s.distance_m) {
        if let Some(p) = prev {
            if d < p - 0.001 {
                return false;
            }
        }
        prev = Some(d);
    }
    prev.is_some()
}

fn integrate_speed(samples: &[Sample]) -> Option<f64> {
    let mut acc = 0.0;
    for i in 1..samples.len() {
        let dt = samples[i].time_s - samples[i - 1].time_s;
        if dt > 0.0 {
            if let (Some(v0), Some(v1)) = (samples[i - 1].speed_ms, samples[i].speed_ms) {
                acc += (v0 + v1) / 2.0 * dt;
            }
        }
    }
    (acc > 0.0).then_some(acc)
}

pub fn avg_speed(
    distance_m: Option<f64>,
    moving_time_s: Option<f64>,
    elapsed_s: Option<f64>,
) -> Option<f64> {
    match (distance_m, moving_time_s) {
        (Some(d), Some(t)) if t > 0.0 => Some(d / t),
        (Some(d), _) => elapsed_s.filter(|e| *e > 0.0).map(|e| d / e),
        _ => None,
    }
}

/// Metrics derived from the sample stream, used when device summaries are absent.
#[derive(Debug, Clone, Default)]
pub struct DerivedMetrics {
    pub distance_m: Option<f64>,
    pub moving_time_s: Option<f64>,
    pub elapsed_time_s: Option<f64>,
    pub elevation_gain_m: Option<f64>,
    pub elevation_loss_m: Option<f64>,
    pub avg_speed_ms: Option<f64>,
    pub max_speed_ms: Option<f64>,
    pub avg_heart_rate: Option<f64>,
    pub max_heart_rate: Option<f64>,
    pub avg_power: Option<f64>,
    pub max_power: Option<f64>,
    pub normalized_power: Option<f64>,
    pub avg_cadence: Option<f64>,
    pub average_gap_speed: Option<f64>,
}

pub fn derive_metrics(samples: &[Sample], sport: Option<Sport>) -> DerivedMetrics {
    let device_monotonic = device_distance_monotonic(samples);
    let gps = track_distance(samples);

    let distance_m = if device_monotonic {
        samples.iter().filter_map(|s| s.distance_m).last()
    } else {
        let from_gps = gps.iter().flatten().last().copied().filter(|d| *d > 0.0);
        from_gps.or_else(|| integrate_speed(samples))
    };

    let elevations: Vec<f64> = samples.iter().filter_map(|s| s.elevation_m).collect();
    let elevation_gain_m = (elevations.len() >= 2)
        .then(|| elevation_gain(elevations.iter().copied()))
        .filter(|g| *g > 0.0);
    let elevation_loss_m = (elevations.len() >= 2)
        .then(|| elevation_loss(elevations.iter().copied()))
        .filter(|l| *l > 0.0);

    let moving_time_s = track_moving_time(samples);
    let elapsed_time_s = samples.last().map(|s| s.time_s);

    let mut speed_samples = Vec::with_capacity(samples.len());
    for (s, d) in samples.iter().zip(gps.iter()) {
        let mut s = *s;
        if !device_monotonic {
            s.distance_m = *d;
        }
        speed_samples.push(s);
    }
    let max_speed_ms = best_window_speed(&speed_samples, MAX_SPEED_WINDOW_S)
        .or_else(|| max_of(samples.iter().filter_map(|s| s.speed_ms)))
        .filter(|v| *v > 0.0);

    let gap = if sport.is_some_and(|sp| sp.is_running()) {
        average_gap_speed(&speed_samples)
    } else {
        None
    };

    DerivedMetrics {
        distance_m,
        moving_time_s,
        elapsed_time_s,
        elevation_gain_m,
        elevation_loss_m,
        avg_speed_ms: avg_speed(distance_m, moving_time_s, elapsed_time_s),
        max_speed_ms,
        avg_heart_rate: mean_of(samples.iter().filter_map(|s| s.heart_rate)),
        max_heart_rate: max_of(samples.iter().filter_map(|s| s.heart_rate)),
        avg_power: mean_of(samples.iter().filter_map(|s| s.power)),
        max_power: max_of(samples.iter().filter_map(|s| s.power)),
        normalized_power: normalized_power(samples),
        avg_cadence: mean_of(samples.iter().filter_map(|s| s.cadence)),
        average_gap_speed: gap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Sample;

    #[test]
    fn gpx_track_distance_is_reasonable() {
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/reference/e2e/fixtures/synthetic-run.gpx"
        ))
        .unwrap();
        let activity = crate::ingest::gpx::parse(&bytes).unwrap();
        let d = track_distance(&activity.samples);
        let total = d.iter().flatten().last().copied().unwrap_or(0.0);
        println!("track distance = {total}");
        assert!(
            (total - 1503.0).abs() < 50.0,
            "expected ~1503 m, got {total}"
        );
    }
}

#[cfg(test)]
mod haversine_tests {
    use super::haversine_m;

    #[test]
    fn one_degree_of_latitude() {
        let d = haversine_m(43.0, -8.41, 44.0, -8.41);
        println!("1 deg lat = {d}");
        assert!((d - 111_194.0).abs() < 500.0, "got {d}");
    }

    #[test]
    fn small_step() {
        let d = haversine_m(43.36, -8.41, 43.360225, -8.41);
        println!("step = {d}");
        assert!((d - 25.0).abs() < 2.0, "got {d}");
    }
}
