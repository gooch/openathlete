//! The fitness model (ATL/CTL/TSB daily EWMA) and its projection through
//! planned training days. Ports `performance-model.R` and
//! `race-projection.R` from the reference scripts.

use crate::metrics::{ATL_DAYS, CTL_DAYS, ema_alpha};
use chrono::{Duration as ChronoDuration, NaiveDate};
use std::collections::BTreeMap;

/// One day of the fitness model.
#[derive(Debug, Clone, Copy)]
pub struct FitnessPoint {
    pub date: NaiveDate,
    pub ctl: f64,
    pub atl: f64,
    pub tsb: f64,
}

/// CTL (42-day) and ATL (7-day) EWMA per day; TSB = CTL - ATL.
/// Missing days count as zero load, and the series always runs through
/// today so rest days keep decaying fatigue (reference advanceFitness).
pub fn fitness_series(loads: &[(NaiveDate, f64)]) -> Vec<FitnessPoint> {
    fitness_series_until(loads, chrono::Utc::now().date_naive())
}

pub fn fitness_series_until(loads: &[(NaiveDate, f64)], today: NaiveDate) -> Vec<FitnessPoint> {
    let Some(first) = loads.first().map(|(d, _)| *d) else {
        return Vec::new();
    };
    let last = loads.last().map(|(d, _)| *d).unwrap_or(first).max(today);
    let alpha_atl: f64 = ema_alpha(ATL_DAYS as f64);
    let alpha_ctl: f64 = ema_alpha(CTL_DAYS as f64);
    let mut atl = 0.0f64;
    let mut ctl = 0.0f64;
    let mut out = Vec::new();
    let mut idx = 0usize;
    let mut day = first;
    while day <= last {
        let load = if idx < loads.len() && loads[idx].0 == day {
            let v = loads[idx].1;
            idx += 1;
            v
        } else {
            0.0
        };
        atl = alpha_atl * load + (1.0 - alpha_atl) * atl;
        ctl = alpha_ctl * load + (1.0 - alpha_ctl) * ctl;
        out.push(FitnessPoint {
            date: day,
            ctl,
            atl,
            tsb: ctl - atl,
        });
        day += ChronoDuration::days(1);
    }
    out
}

/// Final CTL/ATL/TSB after the last known day.
pub fn compute_fitness(loads: &[(NaiveDate, f64)]) -> Option<(f64, f64, f64)> {
    let p = fitness_series(loads).last().copied()?;
    Some((p.ctl, p.atl, p.tsb))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Build,
    Taper,
    Race,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Build => "build",
            Phase::Taper => "taper",
            Phase::Race => "race",
        }
    }
}

/// One planned training day between today and a race (the plan generator's
/// output, the projection's input).
#[derive(Debug, Clone)]
pub struct PlannedDay {
    pub date: NaiveDate,
    pub load: f64,
    pub phase: Phase,
    pub event_name: String,
    pub race_date: NaiveDate,
}

/// One projected day: the planned day annotated with the model state that
/// results from applying its load.
#[derive(Debug, Clone)]
pub struct ProjectionPoint {
    pub date: NaiveDate,
    pub load: f64,
    pub phase: Phase,
    pub event_name: Option<String>,
    pub race_date: Option<NaiveDate>,
    pub ctl: f64,
    pub atl: f64,
    pub tsb: f64,
}

/// Roll ATL/CTL forward from the state at `seed_date` through the planned
/// days after it (port of `project_tsb`): the same EWMA recursion as the
/// fitness series, non-finite loads dropped, duplicate dates summed, days
/// without a planned entry decaying as zero load. TSB keeps the series'
/// same-day convention (`ctl - atl`), so actual and projected segments are
/// continuous on one chart.
pub fn project_fitness(
    seed_date: NaiveDate,
    seed_ctl: f64,
    seed_atl: f64,
    planned: &[PlannedDay],
) -> Vec<ProjectionPoint> {
    let mut days: BTreeMap<NaiveDate, (f64, Phase, Option<String>, Option<NaiveDate>)> =
        BTreeMap::new();
    for day in planned {
        if !day.load.is_finite() || day.date <= seed_date {
            continue;
        }
        let entry = days.entry(day.date).or_insert_with(|| {
            (
                0.0,
                day.phase,
                Some(day.event_name.clone()),
                Some(day.race_date),
            )
        });
        entry.0 += day.load;
        if day.phase == Phase::Race {
            entry.1 = day.phase;
            entry.2 = Some(day.event_name.clone());
            entry.3 = Some(day.race_date);
        }
    }
    let Some(&last_date) = days.keys().next_back() else {
        return Vec::new();
    };
    let alpha_atl = ema_alpha(ATL_DAYS as f64);
    let alpha_ctl = ema_alpha(CTL_DAYS as f64);
    let (mut atl, mut ctl) = (seed_atl, seed_ctl);
    let mut out = Vec::with_capacity(days.len());
    let mut phase = Phase::Build;
    let mut day = seed_date + ChronoDuration::days(1);
    while day <= last_date {
        let (load, event_name, race_date) = match days.remove(&day) {
            Some((load, ph, event_name, race_date)) => {
                phase = ph;
                (load, event_name, race_date)
            }
            None => (0.0, None, None),
        };
        atl = alpha_atl * load + (1.0 - alpha_atl) * atl;
        ctl = alpha_ctl * load + (1.0 - alpha_ctl) * ctl;
        out.push(ProjectionPoint {
            date: day,
            load,
            phase,
            event_name,
            race_date,
            ctl,
            atl,
            tsb: ctl - atl,
        });
        day += ChronoDuration::days(1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitness_ewma_matches_reference_alphas() {
        // one load of 100 on day one: CTL should decay slowly, ATL quickly
        let d0 = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let d1 = NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();
        let series = fitness_series_until(&[(d0, 100.0), (d1, 0.0)], d1);
        assert_eq!(series.len(), 2);
        let p = series.last().unwrap();
        let (ctl, atl, tsb) = (p.ctl, p.atl, p.tsb);
        let a_atl: f64 = 1.0 - (-1.0f64 / 7.0).exp();
        let a_ctl: f64 = 1.0 - (-1.0f64 / 42.0).exp();
        // after two days: day1 load, day2 zero
        let atl2 = a_atl * 0.0 + (1.0 - a_atl) * (a_atl * 100.0);
        assert!((atl - atl2).abs() < 1e-9);
        let ctl2 = a_ctl * 0.0 + (1.0 - a_ctl) * (a_ctl * 100.0);
        assert!((ctl - ctl2).abs() < 1e-9);
        assert!((tsb - (ctl - atl)).abs() < 1e-9);
        assert!(atl > ctl);
    }

    #[test]
    fn rest_days_extend_the_series_and_decay_fatigue() {
        let d0 = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let d3 = NaiveDate::from_ymd_opt(2024, 1, 4).unwrap();
        // last activity on d0; three rest days follow
        let series = fitness_series_until(&[(d0, 100.0)], d3);
        assert_eq!(series.len(), 4);
        let day1 = &series[0];
        let day4 = series.last().unwrap();
        assert!((day1.date - d0).num_days() == 0);
        assert!((day4.date - d3).num_days() == 0);
        // ATL decays each rest day, so form (TSB) recovers toward CTL
        assert!(day4.atl < day1.atl);
        assert!(day4.tsb > day1.tsb);
        assert!((day4.tsb - (day4.ctl - day4.atl)).abs() < 1e-9);
    }

    /// Golden values from `project_tsb` in race-projection.R, seeded with the
    /// same rounded state the R pipeline seeds from (ATL 48, CTL 11 after the
    /// fixture loads 100/120/80/0/150/60 ending 2026-11-06).
    #[test]
    fn projection_matches_reference_projection() {
        let seed_date = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        let planned: Vec<PlannedDay> = [
            (
                NaiveDate::from_ymd_opt(2026, 11, 7).unwrap(),
                50.0,
                Phase::Build,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 8).unwrap(),
                60.0,
                Phase::Taper,
            ),
            (
                NaiveDate::from_ymd_opt(2026, 11, 9).unwrap(),
                70.0,
                Phase::Race,
            ),
        ]
        .into_iter()
        .map(|(date, load, phase)| PlannedDay {
            date,
            load,
            phase,
            event_name: "Test 10K".into(),
            race_date: NaiveDate::from_ymd_opt(2026, 11, 9).unwrap(),
        })
        .collect();
        let out = project_fitness(seed_date, 11.0, 48.0, &planned);
        assert_eq!(out.len(), 3);
        // R rounds its outputs to integers; the Rust series stays f64, so
        // compare against the rounded reference with rounding tolerance.
        let r: [(f64, f64); 3] = [(48.0, 12.0), (50.0, 13.0), (53.0, 14.0)];
        for (p, (atl, ctl)) in out.iter().zip(r) {
            assert!((p.atl - atl).abs() < 0.500001, "atl {} vs {atl}", p.atl);
            assert!((p.ctl - ctl).abs() < 0.500001, "ctl {} vs {ctl}", p.ctl);
            assert!((p.tsb - (p.ctl - p.atl)).abs() < 1e-9);
        }
        assert_eq!(out[2].phase, Phase::Race);
        assert_eq!(out[2].event_name.as_deref(), Some("Test 10K"));
        assert_eq!(out[0].phase, Phase::Build);
        assert_eq!(out[1].phase, Phase::Taper);
    }

    /// Continuing the series with the planned loads appended must give the
    /// same states as seeding the projection from its midpoint.
    #[test]
    fn projection_continues_the_series_exactly() {
        let to = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 11, 9).unwrap();
        let loads: Vec<(NaiveDate, f64)> = [
            (NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(), 100.0),
            (NaiveDate::from_ymd_opt(2026, 11, 2).unwrap(), 120.0),
            (NaiveDate::from_ymd_opt(2026, 11, 3).unwrap(), 80.0),
            (NaiveDate::from_ymd_opt(2026, 11, 5).unwrap(), 150.0),
            (NaiveDate::from_ymd_opt(2026, 11, 6).unwrap(), 60.0),
        ]
        .into();
        let planned: Vec<PlannedDay> = [
            (NaiveDate::from_ymd_opt(2026, 11, 7).unwrap(), 50.0),
            (NaiveDate::from_ymd_opt(2026, 11, 8).unwrap(), 60.0),
            (NaiveDate::from_ymd_opt(2026, 11, 9).unwrap(), 70.0),
        ]
        .into_iter()
        .map(|(date, load)| PlannedDay {
            date,
            load,
            phase: Phase::Build,
            event_name: "Test 10K".into(),
            race_date: end,
        })
        .collect();
        let seed = fitness_series_until(&loads, to).last().copied().unwrap();
        let projection = project_fitness(seed.date, seed.ctl, seed.atl, &planned);
        let combined: Vec<(NaiveDate, f64)> = loads
            .iter()
            .cloned()
            .chain(planned.iter().map(|p| (p.date, p.load)))
            .collect();
        let series = fitness_series_until(&combined, end);
        assert_eq!(projection.len(), 3);
        // the seed day (11-06) is series index 5, so projection day one is 6
        for (p, s) in projection.iter().zip(series.iter().skip(6)) {
            assert_eq!(p.date, s.date);
            assert!((p.ctl - s.ctl).abs() < 1e-9);
            assert!((p.atl - s.atl).abs() < 1e-9);
            assert!((p.tsb - s.tsb).abs() < 1e-9);
        }
    }

    #[test]
    fn projection_empty_guards() {
        let seed_date = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        let race = NaiveDate::from_ymd_opt(2026, 11, 9).unwrap();
        assert!(project_fitness(seed_date, 10.0, 10.0, &[]).is_empty());
        let past = PlannedDay {
            date: seed_date,
            load: 50.0,
            phase: Phase::Build,
            event_name: "x".into(),
            race_date: race,
        };
        assert!(project_fitness(seed_date, 10.0, 10.0, &[past]).is_empty());
    }

    #[test]
    fn projection_sums_duplicate_dates() {
        let seed_date = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        let race = NaiveDate::from_ymd_opt(2026, 11, 9).unwrap();
        let mk = |date, load, phase| PlannedDay {
            date,
            load,
            phase,
            event_name: "x".into(),
            race_date: race,
        };
        let out = project_fitness(
            seed_date,
            10.0,
            10.0,
            &[
                mk(
                    NaiveDate::from_ymd_opt(2026, 11, 7).unwrap(),
                    30.0,
                    Phase::Build,
                ),
                mk(
                    NaiveDate::from_ymd_opt(2026, 11, 7).unwrap(),
                    20.0,
                    Phase::Build,
                ),
            ],
        );
        assert_eq!(out.len(), 1);
        assert!((out[0].load - 50.0).abs() < 1e-9);
    }

    /// A gap between planned days decays the state like a zero-load day.
    #[test]
    fn projection_zero_fills_gap_days() {
        let seed_date = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        let race = NaiveDate::from_ymd_opt(2026, 11, 10).unwrap();
        let planned = vec![PlannedDay {
            date: NaiveDate::from_ymd_opt(2026, 11, 9).unwrap(),
            load: 70.0,
            phase: Phase::Race,
            event_name: "x".into(),
            race_date: race,
        }];
        let out = project_fitness(seed_date, 11.0, 48.0, &planned);
        assert_eq!(out.len(), 3);
        assert!(out[0].load == 0.0 && out[1].load == 0.0);
        assert!((out[2].load - 70.0).abs() < 1e-9);
        // ATL must decay across the two zero-load days before the race load:
        // two rest days, then alpha * 70 applied to the decayed state.
        let alpha = ema_alpha(ATL_DAYS as f64);
        let expected = alpha * 70.0 + (1.0 - alpha) * (1.0 - alpha) * (1.0 - alpha) * 48.0;
        assert!((out[2].atl - expected).abs() < 1e-9);
    }
}
