use chrono::{DateTime, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sport {
    Running,
    TrailRunning,
    Cycling,
    MountainBiking,
    GravelCycling,
    EBikeRide,
    VirtualRide,
    Swimming,
    Hiking,
    Walking,
    Rowing,
    Kayaking,
    NordicSki,
    AlpineSki,
    Snowboard,
    Snowshoe,
    RockClimbing,
    Strength,
    Workout,
    Other,
}

impl Sport {
    pub fn as_str(self) -> &'static str {
        match self {
            Sport::Running => "running",
            Sport::TrailRunning => "trail_running",
            Sport::Cycling => "cycling",
            Sport::MountainBiking => "mountain_bike_ride",
            Sport::GravelCycling => "gravel_ride",
            Sport::EBikeRide => "e_bike_ride",
            Sport::VirtualRide => "virtual_ride",
            Sport::Swimming => "swimming",
            Sport::Hiking => "hiking",
            Sport::Walking => "walk",
            Sport::Rowing => "rowing",
            Sport::Kayaking => "kayaking",
            Sport::NordicSki => "nordic_ski",
            Sport::AlpineSki => "alpine_ski",
            Sport::Snowboard => "snowboard",
            Sport::Snowshoe => "snowshoe",
            Sport::RockClimbing => "rock_climbing",
            Sport::Strength => "strength",
            Sport::Workout => "workout",
            Sport::Other => "other",
        }
    }

    pub fn from_str(s: &str) -> Option<Sport> {
        let s = s.trim().to_ascii_lowercase().replace('-', "_");
        Some(match s.as_str() {
            "running" | "run" | "trail_running" => {
                if s == "trail_running" {
                    Sport::TrailRunning
                } else {
                    Sport::Running
                }
            }
            "cycling" | "biking" | "ride" | "road_biking" | "virtual_ride" => {
                if s == "virtual_ride" {
                    Sport::VirtualRide
                } else {
                    Sport::Cycling
                }
            }
            "mountain_biking" | "mtb" | "mountain_bike_ride" => Sport::MountainBiking,
            "gravel_cycling" | "gravel_ride" => Sport::GravelCycling,
            "e_bike_ride" => Sport::EBikeRide,
            "swimming" | "open_water_swimming" => Sport::Swimming,
            "hiking" | "hike" => Sport::Hiking,
            "walking" | "walk" => Sport::Walking,
            "rowing" => Sport::Rowing,
            "kayaking" => Sport::Kayaking,
            "cross_country_skiing" | "nordic_ski" => Sport::NordicSki,
            "alpine_ski" | "resort_skiing" | "alpine_skiing" => Sport::AlpineSki,
            "backcountry_skiing" | "snowboard" => {
                if s == "backcountry_skiing" {
                    Sport::AlpineSki
                } else {
                    Sport::Snowboard
                }
            }
            "snowshoe" => Sport::Snowshoe,
            "rock_climbing" => Sport::RockClimbing,
            "strength" | "weight_training" => Sport::Strength,
            "workout" => Sport::Workout,
            _ => return None,
        })
    }

    pub fn title(self) -> &'static str {
        match self {
            Sport::Running => "Running",
            Sport::TrailRunning => "Trail Running",
            Sport::Cycling => "Cycling",
            Sport::MountainBiking => "MTB Ride",
            Sport::GravelCycling => "Gravel Ride",
            Sport::EBikeRide => "E-Bike Ride",
            Sport::VirtualRide => "Virtual Ride",
            Sport::Swimming => "Swimming",
            Sport::Hiking => "Hiking",
            Sport::Walking => "Walking",
            Sport::Rowing => "Rowing",
            Sport::Kayaking => "Kayaking",
            Sport::NordicSki => "Nordic Ski",
            Sport::AlpineSki => "Alpine Ski",
            Sport::Snowboard => "Snowboard",
            Sport::Snowshoe => "Snowshoe",
            Sport::RockClimbing => "Rock Climbing",
            Sport::Strength => "Strength",
            Sport::Workout => "Workout",
            Sport::Other => "Other",
        }
    }

    pub fn is_cycling(self) -> bool {
        matches!(
            self,
            Sport::Cycling
                | Sport::MountainBiking
                | Sport::GravelCycling
                | Sport::EBikeRide
                | Sport::VirtualRide
        )
    }

    pub fn is_running(self) -> bool {
        matches!(self, Sport::Running | Sport::TrailRunning)
    }

    pub fn uses_pace(self) -> bool {
        matches!(self, Sport::Running | Sport::TrailRunning | Sport::Hiking | Sport::Walking)
    }

    pub fn uses_distance(self) -> bool {
        matches!(
            self,
            Sport::Running
                | Sport::TrailRunning
                | Sport::Cycling
                | Sport::MountainBiking
                | Sport::GravelCycling
                | Sport::EBikeRide
                | Sport::VirtualRide
                | Sport::Swimming
                | Sport::Hiking
                | Sport::Walking
                | Sport::Rowing
                | Sport::Kayaking
                | Sport::NordicSki
                | Sport::Snowshoe
        )
    }
}

impl std::fmt::Display for Sport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.title())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Sample {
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

#[derive(Debug, Clone, Copy, Default)]
pub struct Lap {
    pub start_s: f64,
    pub end_s: f64,
    pub distance_m: Option<f64>,
    pub moving_time_s: Option<f64>,
    pub avg_heart_rate: Option<f64>,
    pub max_heart_rate: Option<f64>,
    pub avg_power: Option<f64>,
    pub avg_cadence: Option<f64>,
    pub calories: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedActivity {
    pub name: Option<String>,
    pub sport: Option<Sport>,
    pub start_time: Option<DateTime<Utc>>,
    pub moving_time_s: Option<f64>,
    pub elapsed_time_s: Option<f64>,
    pub distance_m: Option<f64>,
    pub elevation_gain_m: Option<f64>,
    pub elevation_loss_m: Option<f64>,
    pub max_speed_ms: Option<f64>,
    pub avg_heart_rate: Option<f64>,
    pub max_heart_rate: Option<f64>,
    pub avg_power: Option<f64>,
    pub max_power: Option<f64>,
    pub normalized_power: Option<f64>,
    pub avg_cadence: Option<f64>,
    pub kilojoules: Option<f64>,
    pub device: Option<String>,
    pub samples: Vec<Sample>,
    pub laps: Vec<Lap>,
}

pub fn default_activity_name(sport: Sport, start: DateTime<Utc>) -> String {
    format!("{} {}", sport.title(), start.format("%Y-%m-%d"))
}
