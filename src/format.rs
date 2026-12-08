use crate::model::Sport;

pub const METERS_PER_MILE: f64 = 1609.344;
pub const MS_TO_KMH: f64 = 3.6;

/// h:mm:ss above an hour, m:ss below (reference formatDuration).
pub fn format_duration(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as i64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Compact calendar-card duration: 45min, 1h05 (reference formatCompactDuration).
pub fn format_compact_duration(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as i64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    if total < 3600 {
        format!("{m}min")
    } else if m == 0 {
        format!("{h}h")
    } else {
        format!("{h}h{m:02}")
    }
}

/// Distance in km with 2 decimals (reference formatDistance).
pub fn format_distance_km(meters: f64) -> String {
    format!("{:.2}", meters / 1000.0)
}

/// Calendar-card distance: >= 10 km without decimals, else 1 (reference formatCompactKilometers).
pub fn format_compact_km(meters: f64) -> String {
    let km = meters / 1000.0;
    if km >= 10.0 {
        format!("{} km", km.round() as i64)
    } else {
        format!("{km:.1} km")
    }
}

pub fn format_elevation(meters: f64) -> String {
    format!("{} m", meters.round() as i64)
}

/// Speed or pace per sport: runs show min/km pace, cycling km/h, swimming min/100m.
pub fn format_speed(speed_ms: f64, sport: Sport) -> String {
    if speed_ms <= 0.0 {
        return match sport {
            Sport::Swimming => "-- /100m".to_string(),
            _ if sport.uses_pace() => "--:-- /km".to_string(),
            _ => "-- km/h".to_string(),
        };
    }
    match sport {
        Sport::Swimming => format_duration(100.0 / speed_ms) + " /100m",
        Sport::Rowing => format_duration(500.0 / speed_ms) + " /500m",
        _ if sport.uses_pace() => format_duration(1000.0 / speed_ms) + " /km",
        _ => format!("{:.2} km/h", speed_ms * MS_TO_KMH),
    }
}

pub fn speed_unit_label(sport: Sport) -> &'static str {
    match sport {
        Sport::Swimming => "min/100 m",
        Sport::Rowing => "min/500 m",
        _ if sport.uses_pace() => "min/km",
        _ => "km/h",
    }
}

/// Signed form value: +12, -4 (reference formatForm).
pub fn format_form(tsb: f64) -> String {
    let rounded = tsb.round() as i64;
    if rounded > 0 {
        format!("+{rounded}")
    } else {
        format!("{rounded}")
    }
}

/// TSB status label per the reference bands.
pub fn form_status(tsb: f64) -> (&'static str, ratatui::style::Color) {
    use ratatui::style::Color;
    if tsb < -20.0 {
        ("High fatigue", Color::Red)
    } else if tsb > 25.0 {
        ("Very fresh", Color::Blue)
    } else {
        ("Balanced", Color::Green)
    }
}

/// Sport icon approximating the web app icons in ASCII.
pub fn sport_icon(sport: &str) -> &'static str {
    match sport {
        "running" | "trail_running" => ".Run",
        "cycling" | "mountain_bike_ride" | "gravel_ride" | "e_bike_ride" | "virtual_ride" => {
            "Bike"
        }
        "swimming" => "Swim",
        "hiking" | "walk" => "Hike",
        "rowing" | "kayaking" => "Row",
        "nordic_ski" | "alpine_ski" | "snowboard" | "snowshoe" => "Ski",
        "strength" | "workout" => "Gym",
        "rock_climbing" => "Climb",
        _ => "Other",
    }
}
