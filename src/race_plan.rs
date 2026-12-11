//! Race plan generation (port of `race-plan.R`): estimate a race-day TRIMP
//! from recent running history, calibrate the Busso performance model to the
//! athlete's own load, then grid-search a ramp/taper schedule that maximizes
//! predicted performance on the last day before each race.

use crate::fitness::{Phase, PlannedDay};
use crate::metrics::{ATL_DAYS, CTL_DAYS};
use chrono::{Duration as ChronoDuration, NaiveDate};
use std::collections::BTreeMap;

/// Busso "competition onset" time constant (days).
pub const R3_DAYS: f64 = 4.0;
pub const K1: f64 = 1.0;
const K3_HEADROOM: f64 = 1.2;
const BASE_DAYS: i64 = 28;
const TRIMP_PER_KM_DAYS: i64 = 90;
const TRIMP_PER_KM_QUANTILE: f64 = 0.75;
/// Ramp grid 0.00..=0.10 in weekly steps of 0.01 (reference `ramps`).
const RAMP_STEPS: usize = 10;
const TAPER_WEEKS: [i64; 4] = [1, 2, 3, 4];
/// Taper floors 0.3..=0.7 in steps of 0.1 (reference `taper_floors`).
const TAPER_FLOOR_STEPS: usize = 5;

/// A future race to plan for.
#[derive(Debug, Clone)]
pub struct Race {
    pub event_name: String,
    pub race_date: NaiveDate,
    pub distance_km: f64,
}

/// A past run with a known TRIMP and distance, for TRIMP/km estimation.
#[derive(Debug, Clone, Copy)]
pub struct RunEffort {
    pub date: NaiveDate,
    pub trimp: f64,
    pub distance_m: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct BussoPoint {
    pub date: NaiveDate,
    pub load: f64,
    pub k2: f64,
    pub fitness: f64,
    pub fatigue: f64,
    pub performance: f64,
}

fn daily_totals(daily_load: &[(NaiveDate, f64)]) -> BTreeMap<NaiveDate, f64> {
    let mut out = BTreeMap::new();
    for (date, load) in daily_load {
        if load.is_finite() {
            *out.entry(*date).or_insert(0.0) += load;
        }
    }
    out
}

/// Banister/Busso impulse-response model (port of `busso_model`): fitness
/// (r1-day), fatigue (r2-day) and onset (r3-day) filters, performance =
/// k1 * fitness - k3 * k2 * fatigue.
pub fn busso_series(
    daily_load: &[(NaiveDate, f64)],
    r1: f64,
    r2: f64,
    r3: f64,
    k1: f64,
    k3: f64,
    to: NaiveDate,
) -> Vec<BussoPoint> {
    let loads = daily_totals(daily_load);
    let Some(&first) = loads.keys().next() else {
        return Vec::new();
    };
    let last = to.max(first);
    let decay_r1 = (-1.0 / r1).exp();
    let decay_r2 = (-1.0 / r2).exp();
    let decay_r3 = (-1.0 / r3).exp();
    let mut out = Vec::new();
    let (mut k2, mut fitness, mut fatigue) = (0.0f64, 0.0f64, 0.0f64);
    let mut day = first;
    while day <= last {
        let load = loads.get(&day).copied().unwrap_or(0.0);
        k2 = load + decay_r3 * k2;
        fitness = load + decay_r1 * fitness;
        fatigue = load + decay_r2 * fatigue;
        out.push(BussoPoint {
            date: day,
            load,
            k2,
            fitness,
            fatigue,
            performance: k1 * fitness - k3 * k2 * fatigue,
        });
        day += ChronoDuration::days(1);
    }
    out
}

/// R's default quantile (type 7): linear interpolation on the order
/// statistics with h = (n - 1) * p.
fn quantile_type7(values: &mut [f64], p: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let h = (values.len() - 1) as f64 * p;
    let lo = h.floor() as usize;
    let hi = h.ceil() as usize;
    Some(values[lo] + (h - lo as f64) * (values[hi] - values[lo]))
}

/// TRIMP per km over the last 90 days of running (75th percentile), the
/// estimate of race-day effort per `race_trimp_per_km`. Falls back to the
/// full history when the recent window is empty.
pub fn race_trimp_per_km(runs: &[RunEffort], to: NaiveDate) -> Option<f64> {
    race_trimp_per_km_with(runs, TRIMP_PER_KM_DAYS, to, TRIMP_PER_KM_QUANTILE)
}

pub fn race_trimp_per_km_with(
    runs: &[RunEffort],
    days: i64,
    to: NaiveDate,
    effort_quantile: f64,
) -> Option<f64> {
    let per_km: Vec<(NaiveDate, f64)> = runs
        .iter()
        .filter(|r| r.trimp.is_finite() && r.distance_m > 1000.0)
        .map(|r| (r.date, r.trimp / (r.distance_m / 1000.0)))
        .collect();
    let mut recent: Vec<f64> = per_km
        .iter()
        .filter(|(date, _)| *date > to - ChronoDuration::days(days))
        .map(|(_, v)| *v)
        .collect();
    if recent.is_empty() {
        recent = per_km.iter().map(|(_, v)| *v).collect();
    }
    quantile_type7(&mut recent, effort_quantile)
}

/// Calibrate the k3 fatigue penalty to the athlete's own training load
/// (port of `calibrated_busso_k3`).
pub fn calibrated_busso_k3(daily_load: &[(NaiveDate, f64)], to: NaiveDate) -> f64 {
    calibrated_busso_k3_with(
        daily_load,
        ATL_DAYS as f64,
        CTL_DAYS as f64,
        R3_DAYS,
        K1,
        K3_HEADROOM,
        4,
        to,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn calibrated_busso_k3_with(
    daily_load: &[(NaiveDate, f64)],
    atl_days: f64,
    ctl_days: f64,
    r3: f64,
    k1: f64,
    headroom: f64,
    weeks: i64,
    to: NaiveDate,
) -> f64 {
    let loads = daily_totals(daily_load);
    let first_day = loads.keys().next().copied().unwrap_or(to);
    let window_start = to - ChronoDuration::days(weeks * 7);
    let start = window_start.max(first_day);
    let n_days = (to - start).num_days().max(1);
    let base_daily = loads
        .iter()
        .filter(|(d, _)| **d > window_start && **d <= to)
        .map(|(_, l)| *l)
        .sum::<f64>()
        / n_days as f64;
    let fitness_gain = k1 / (1.0 - (-1.0 / ctl_days).exp());
    let fatigue_cost = (1.0 / (1.0 - (-1.0 / r3).exp())) * (1.0 / (1.0 - (-1.0 / atl_days).exp()));
    let optimal_daily = (base_daily * headroom).max(1.0);
    fitness_gain / (2.0 * fatigue_cost * optimal_daily)
}

/// Roll the Busso model forward from `state` with candidate loads
/// (port of `simulate_plan_loads`).
#[allow(clippy::too_many_arguments)]
pub fn simulate_plan_loads_with(
    state: BussoPoint,
    dates: &[NaiveDate],
    loads: &[f64],
    r1: f64,
    r2: f64,
    r3: f64,
    k1: f64,
    k3: f64,
) -> Vec<BussoPoint> {
    let decay_r1 = (-1.0 / r1).exp();
    let decay_r2 = (-1.0 / r2).exp();
    let decay_r3 = (-1.0 / r3).exp();
    let (mut fitness, mut fatigue, mut k2) = (state.fitness, state.fatigue, state.k2);
    let mut out = Vec::with_capacity(loads.len());
    for (i, &load) in loads.iter().enumerate() {
        fitness = load + decay_r1 * fitness;
        fatigue = load + decay_r2 * fatigue;
        k2 = load + decay_r3 * k2;
        out.push(BussoPoint {
            date: dates[i],
            load,
            k2,
            fitness,
            fatigue,
            performance: k1 * fitness - k3 * k2 * fatigue,
        });
    }
    out
}

fn simulate_plan_loads(
    state: BussoPoint,
    dates: &[NaiveDate],
    loads: &[f64],
    k3: f64,
) -> Vec<BussoPoint> {
    simulate_plan_loads_with(
        state,
        dates,
        loads,
        CTL_DAYS as f64,
        ATL_DAYS as f64,
        R3_DAYS,
        K1,
        k3,
    )
}

/// Build the daily load plan for every future race (port of `race_plans`):
/// for each race, every candidate ramp/taper-weeks/taper-floor combination is
/// simulated from the athlete's current Busso state and the one maximizing
/// predicted performance on the last pre-race day wins. The race day itself
/// gets the estimated race TRIMP as load. Every day from tomorrow to each
/// race is covered so the projected chart stays continuous.
pub fn generate_race_plans(
    daily_load: &[(NaiveDate, f64)],
    races: &[Race],
    trimp_per_km: Option<f64>,
    to: NaiveDate,
) -> Vec<PlannedDay> {
    let Some(trimp_per_km) = trimp_per_km.filter(|v| v.is_finite()) else {
        return Vec::new();
    };
    let k3 = calibrated_busso_k3(daily_load, to);
    let seed = match busso_series(
        daily_load,
        CTL_DAYS as f64,
        ATL_DAYS as f64,
        R3_DAYS,
        K1,
        k3,
        to,
    )
    .last()
    .copied()
    {
        Some(s) => s,
        None => return Vec::new(),
    };
    let loads_by_day = daily_totals(daily_load);
    let window_start = to - ChronoDuration::days(BASE_DAYS);
    let base_daily = loads_by_day
        .iter()
        .filter(|(d, _)| **d > window_start && **d <= to)
        .map(|(_, l)| *l)
        .sum::<f64>()
        / BASE_DAYS as f64;
    let daily_cap = daily_load
        .iter()
        .filter(|(_, l)| l.is_finite())
        .map(|(_, l)| *l)
        .fold(f64::NEG_INFINITY, f64::max);

    let mut out = Vec::new();
    for race in races {
        if race.race_date <= to {
            continue;
        }
        let race_trimp = trimp_per_km * race.distance_km;
        let days: Vec<NaiveDate> = {
            let mut d = Vec::new();
            let mut day = to + ChronoDuration::days(1);
            while day < race.race_date {
                d.push(day);
                day += ChronoDuration::days(1);
            }
            d
        };
        let n = days.len();
        let mut best: Option<(f64, f64, i64, f64, Vec<BussoPoint>)> = None;
        for ramp_step in 0..=RAMP_STEPS {
            let ramp = ramp_step as f64 * 0.01;
            for &taper_weeks in &TAPER_WEEKS {
                for taper_floor_step in 0..TAPER_FLOOR_STEPS {
                    let taper_floor = 0.3 + taper_floor_step as f64 * 0.1;
                    let mut loads: Vec<f64> = (0..n)
                        .map(|j| base_daily * (1.0 + ramp).powf((j / 7) as f64))
                        .collect();
                    let taper_days = (taper_weeks * 7) as usize;
                    let taper_start = n.saturating_sub(taper_days);
                    let count = (n - taper_start).max(1) as f64;
                    for j in taper_start..n {
                        loads[j] *=
                            taper_floor + (1.0 - taper_floor) * ((n - 1 - j) as f64) / count;
                    }
                    for load in loads.iter_mut() {
                        *load = load.min(daily_cap);
                    }
                    let sim = simulate_plan_loads(seed, &days, &loads, k3);
                    let objective = sim
                        .last()
                        .map(|p| p.performance)
                        .unwrap_or(seed.performance);
                    if best.as_ref().is_none_or(|b| objective > b.0) {
                        best = Some((objective, ramp, taper_weeks, taper_floor, sim));
                    }
                }
            }
        }
        let Some((_, _, taper_weeks, _, sim)) = best else {
            continue;
        };
        let taper_start_date = race.race_date - ChronoDuration::days(taper_weeks * 7);
        for (j, point) in sim.iter().enumerate() {
            let phase = if point.date >= taper_start_date {
                Phase::Taper
            } else {
                Phase::Build
            };
            out.push(PlannedDay {
                date: point.date,
                load: sim[j].load,
                phase,
                event_name: race.event_name.clone(),
                race_date: race.race_date,
            });
        }
        out.push(PlannedDay {
            date: race.race_date,
            load: race_trimp,
            phase: Phase::Race,
            event_name: race.event_name.clone(),
            race_date: race.race_date,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_loads() -> Vec<(NaiveDate, f64)> {
        [
            (NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(), 100.0),
            (NaiveDate::from_ymd_opt(2026, 11, 2).unwrap(), 120.0),
            (NaiveDate::from_ymd_opt(2026, 11, 3).unwrap(), 80.0),
            (NaiveDate::from_ymd_opt(2026, 11, 5).unwrap(), 150.0),
            (NaiveDate::from_ymd_opt(2026, 11, 6).unwrap(), 60.0),
        ]
        .into()
    }

    fn fixture_runs() -> Vec<RunEffort> {
        [
            (NaiveDate::from_ymd_opt(2026, 9, 1).unwrap(), 60.0, 5000.0),
            (NaiveDate::from_ymd_opt(2026, 9, 15).unwrap(), 90.0, 10000.0),
            (NaiveDate::from_ymd_opt(2026, 10, 1).unwrap(), 120.0, 500.0),
            (
                NaiveDate::from_ymd_opt(2026, 10, 20).unwrap(),
                200.0,
                8000.0,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
                150.0,
                12000.0,
            ),
            (NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(), 80.0, 6000.0),
        ]
        .into_iter()
        .map(|(date, trimp, distance_m)| RunEffort {
            date,
            trimp,
            distance_m,
        })
        .collect()
    }

    fn to() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 6).unwrap()
    }

    /// Golden values from `busso_model(k3 = 0.05)` on the fixture.
    #[test]
    fn busso_matches_reference() {
        let golden: [(f64, f64, f64, f64); 6] = [
            (100.0, 100.0, 100.0, -400.0),
            (
                197.88007830714048,
                217.64716866522434,
                206.68778997501818,
                -1827.322634604096,
            ),
            (
                234.10915993983193,
                292.52629788161687,
                259.17307727755042,
                -2741.213272141807,
            ),
            (
                182.32439708532988,
                285.64364748259896,
                224.67141290215443,
                -1762.5103475021267,
            ),
            (
                291.99438322307668,
                428.92293423883223,
                344.76268255052548,
                -4604.5154082448717,
            ),
            (
                287.40545430658403,
                478.83110104002174,
                358.86715016163811,
                -4678.1877153557134,
            ),
        ];
        let series = busso_series(&fixture_loads(), 42.0, 7.0, 4.0, 1.0, 0.05, to());
        assert_eq!(series.len(), golden.len());
        for (p, (k2, fitness, fatigue, performance)) in series.iter().zip(golden) {
            assert!((p.k2 - k2).abs() < 1e-9);
            assert!((p.fitness - fitness).abs() < 1e-9);
            assert!((p.fatigue - fatigue).abs() < 1e-9);
            assert!((p.performance - performance).abs() < 1e-9);
        }
    }

    /// Golden value from `calibrated_busso_k3` on the fixture.
    #[test]
    fn k3_matches_reference() {
        let k3 = calibrated_busso_k3(&fixture_loads(), to());
        assert!((k3 - 0.0051124789996964378).abs() < 1e-15, "k3 = {k3}");
    }

    /// Golden value from `race_trimp_per_km`: the 0.5 km row is dropped by
    /// the distance filter, the May row by recency; type-7 quantile of
    /// [9, 12, 12.5, 25] at 0.75 is 15.625.
    #[test]
    fn trimp_per_km_matches_reference() {
        let tpk = race_trimp_per_km(&fixture_runs(), to());
        assert!((tpk.unwrap() - 15.625).abs() < 1e-12);
        assert_eq!(race_trimp_per_km(&[], to()), None);
        let short = vec![RunEffort {
            date: to(),
            trimp: 100.0,
            distance_m: 500.0,
        }];
        assert_eq!(race_trimp_per_km(&short, to()), None);
    }

    /// Golden plan from `race_plans` on the fixture: ramp 0.10, one taper
    /// week with floor 0.7, race TRIMP 15.625 * 10 km.
    #[test]
    fn race_plan_matches_reference() {
        let races = vec![Race {
            event_name: "Test 10K".into(),
            race_date: NaiveDate::from_ymd_opt(2026, 11, 20).unwrap(),
            distance_km: 10.0,
        }];
        let plan = generate_race_plans(&fixture_loads(), &races, Some(15.625), to());
        assert_eq!(plan.len(), 14);
        let golden: [(NaiveDate, &str, f64); 14] = [
            (
                NaiveDate::from_ymd_opt(2026, 11, 7).unwrap(),
                "build",
                18.214285714285715,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 8).unwrap(),
                "build",
                18.214285714285715,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 9).unwrap(),
                "build",
                18.214285714285715,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 10).unwrap(),
                "build",
                18.214285714285715,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 11).unwrap(),
                "build",
                18.214285714285715,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 12).unwrap(),
                "build",
                18.214285714285715,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 13).unwrap(),
                "taper",
                17.433673469387756,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 14).unwrap(),
                "taper",
                18.318367346938778,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 15).unwrap(),
                "taper",
                17.459693877551022,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 16).unwrap(),
                "taper",
                16.601020408163265,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 17).unwrap(),
                "taper",
                15.742346938775512,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 18).unwrap(),
                "taper",
                14.883673469387755,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 19).unwrap(),
                "taper",
                14.025,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 20).unwrap(),
                "race",
                156.25,
            ),
        ];
        for (p, (date, phase, load)) in plan.iter().zip(golden) {
            assert_eq!(p.date, date);
            assert_eq!(p.phase.as_str(), phase);
            assert!((p.load - load).abs() < 1e-9, "load {} vs {load}", p.load);
            assert_eq!(p.event_name, "Test 10K");
            assert_eq!(p.race_date, races[0].race_date);
        }
    }

    #[test]
    fn race_plan_guards() {
        let to = to();
        let races = vec![Race {
            event_name: "x".into(),
            race_date: NaiveDate::from_ymd_opt(2026, 11, 20).unwrap(),
            distance_km: 10.0,
        }];
        // no races -> nothing to plan
        assert!(generate_race_plans(&fixture_loads(), &[], Some(15.0), to).is_empty());
        // no TRIMP/km estimate -> no plan
        assert!(generate_race_plans(&fixture_loads(), &races, None, to).is_empty());
        // empty history -> no seed state -> no plan
        assert!(generate_race_plans(&[], &races, Some(15.0), to).is_empty());
        // past races are skipped
        let past = vec![Race {
            event_name: "past".into(),
            race_date: to,
            distance_km: 10.0,
        }];
        assert!(generate_race_plans(&fixture_loads(), &past, Some(15.0), to).is_empty());
    }

    /// A race tomorrow has no build days, only the race-day row.
    #[test]
    fn race_plan_day_before_race() {
        let races = vec![Race {
            event_name: "tomorrow".into(),
            race_date: to() + ChronoDuration::days(1),
            distance_km: 10.0,
        }];
        let plan = generate_race_plans(&fixture_loads(), &races, Some(15.625), to());
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].phase, Phase::Race);
        assert!((plan[0].load - 156.25).abs() < 1e-9);
    }
}
