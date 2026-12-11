use anyhow::Context;
use chrono::NaiveDate;
use clap::Parser;
use openathlete::model::Sport;
use openathlete::{db, fitness, ingest, tui};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "openathlete",
    version,
    about = "Local training log for endurance athletes: ingest activity files and explore them in a TUI"
)]
struct Cli {
    /// Ingest activity file(s): FIT, GPX or TCX
    #[arg(short, long, num_args = 1.., value_name = "FILE")]
    ingest: Vec<PathBuf>,

    /// Set athlete profile fields, e.g. --set-profile hr-max=190 hr-rest=55 gender=male.
    /// Fields: first-name last-name gender hr-max hr-rest weight height ftp-bike ftp-run
    #[arg(long, value_name = "KEY=VALUE", num_args = 1..)]
    set_profile: Vec<String>,

    /// Recompute the training load of every activity with the current profile
    #[arg(long)]
    recalculate_loads: bool,

    /// Add a planned race, e.g. --add-race name="Spring HM" date=2027-02-21 distance=21.1.
    /// Fields: name date distance sport
    #[arg(long, value_name = "KEY=VALUE", num_args = 1..)]
    add_race: Vec<String>,

    /// List planned races and exit
    #[arg(long)]
    list_races: bool,

    /// Remove a planned race by name or date (YYYY-MM-DD)
    #[arg(long, value_name = "NAME|DATE")]
    remove_race: Option<String>,

    /// Print the projected load/form plan for upcoming races
    #[arg(long)]
    show_plan: bool,

    /// Print the athlete profile and exit
    #[arg(long)]
    show_profile: bool,

    /// Database file (defaults to ~/.local/share/openathlete/openathlete.duckdb)
    #[arg(short, long, value_name = "PATH")]
    db: Option<PathBuf>,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let db_path = cli.db.unwrap_or_else(db::default_db_path);
    let conn = db::open(&db_path)?;

    let mut did_something = false;

    if cli.show_profile {
        println!("{}", format_profile(&db::get_profile(&conn)?));
        did_something = true;
    }

    if cli.recalculate_loads {
        let (updated, skipped) = ingest::recalculate_loads(&conn)?;
        println!(
            "done: {updated} activities recalculated, {skipped} without heart-rate data ({})",
            db_path.display()
        );
        did_something = true;
    }

    if !cli.add_race.is_empty() {
        let race = parse_race_args(&cli.add_race)?;
        let id = db::add_race(&conn, &race.name, race.date, race.distance, &race.sport)?;
        println!("Race added: {} on {} (id {id})", race.name, race.date);
        did_something = true;
    }

    if cli.list_races {
        let races = db::list_races(&conn)?;
        if races.is_empty() {
            println!("No planned races.");
        } else {
            println!("Planned races:");
            for r in races {
                let distance = r
                    .distance_km
                    .map(|d| format!("{d:.1} km"))
                    .unwrap_or_else(|| "-".to_string());
                println!(
                    "  {}  {:<20} {:>10}  {}",
                    r.race_date, r.event_name, distance, r.sport
                );
            }
        }
        did_something = true;
    }

    if let Some(key) = cli.remove_race {
        let removed = db::remove_race(&conn, &key)?;
        if removed == 0 {
            println!("No race matches '{key}'.");
        } else {
            println!("Removed {removed} race(s).");
        }
        did_something = true;
    }

    if cli.show_plan {
        show_plan(&conn)?;
        did_something = true;
    }

    if !cli.set_profile.is_empty() {
        let pairs = parse_profile_pairs(&cli.set_profile)?;
        let profile = db::apply_profile_updates(&conn, &pairs)?;
        println!("Profile updated:");
        println!("{}", format_profile(&profile));
        did_something = true;
    }

    if !cli.ingest.is_empty() {
        let (imported, skipped) = ingest::ingest_paths(&conn, &cli.ingest)?;
        if imported + skipped == 0 {
            anyhow::bail!("no files could be imported");
        }
        println!(
            "done: {imported} imported, {skipped} already present ({})",
            db_path.display()
        );
        did_something = true;
    }

    if !did_something {
        tui::run(conn)?;
    }
    Ok(())
}

fn parse_profile_pairs(args: &[String]) -> anyhow::Result<Vec<(String, String)>> {
    args.iter()
        .map(|arg| {
            let (key, value) = arg
                .split_once('=')
                .with_context(|| format!("expected KEY=VALUE, got '{arg}'"))?;
            Ok((key.trim().to_ascii_lowercase(), value.trim().to_string()))
        })
        .collect()
}

struct NewRace {
    name: String,
    date: NaiveDate,
    distance: Option<f64>,
    sport: String,
}

fn parse_race_args(args: &[String]) -> anyhow::Result<NewRace> {
    let mut name = None;
    let mut date = None;
    let mut distance = None;
    let mut sport: Option<String> = None;
    for arg in args {
        let (key, value) = arg
            .split_once('=')
            .with_context(|| format!("expected KEY=VALUE, got '{arg}'"))?;
        match key.trim().to_ascii_lowercase().as_str() {
            "name" | "event" => name = Some(value.trim().to_string()),
            "date" => {
                date = Some(
                    NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d")
                        .with_context(|| format!("invalid date '{value}' (expected YYYY-MM-DD)"))?,
                )
            }
            "distance" | "distance_km" | "km" => {
                let v: f64 = value
                    .trim()
                    .parse()
                    .with_context(|| format!("invalid distance '{value}'"))?;
                if !(v.is_finite() && v > 0.0) {
                    anyhow::bail!("distance must be a positive number of km, got '{value}'");
                }
                distance = Some(v);
            }
            "sport" => sport = Some(value.trim().to_ascii_lowercase()),
            other => anyhow::bail!("unknown race field '{other}' (name, date, distance, sport)"),
        }
    }
    let name = name
        .filter(|n| !n.is_empty())
        .context("race requires name=...")?;
    let date = date.context("race requires date=YYYY-MM-DD")?;
    let sport = sport.unwrap_or_else(|| "run".to_string());
    let sport = Sport::from_str(&sport)
        .with_context(|| format!("unknown sport '{sport}'"))?
        .as_str()
        .to_string();
    Ok(NewRace {
        name,
        date,
        distance,
        sport,
    })
}

fn show_plan(conn: &duckdb::Connection) -> anyhow::Result<()> {
    let loads = db::daily_loads(conn, 0)?;
    let activities = db::list_activities(conn, 1000)?;
    let fitness_points = fitness::fitness_series(&loads);
    let projection = tui::build_projection(conn, &activities, &loads, &fitness_points)?;
    if projection.is_empty() {
        println!("No upcoming race projection.");
        println!(
            "Needs a future race (--add-race name=... date=YYYY-MM-DD distance=KM) \
             and ingested runs to estimate a race TRIMP."
        );
        return Ok(());
    }
    let mut groups: BTreeMap<NaiveDate, Vec<&fitness::ProjectionPoint>> = BTreeMap::new();
    for p in &projection {
        if let Some(race_date) = p.race_date {
            groups.entry(race_date).or_default().push(p);
        }
    }
    for (race_date, points) in &groups {
        let name = points
            .iter()
            .rev()
            .find(|p| p.phase == fitness::Phase::Race)
            .and_then(|p| p.event_name.clone())
            .unwrap_or_else(|| "race".to_string());
        println!("\nRace: {name}  {race_date}");
        println!("  date        phase    load     ATL     CTL     TSB");
        for p in points {
            println!(
                "  {}  {:<5} {:>7.1} {:>7.1} {:>7.1} {:>7.1}",
                p.date,
                p.phase.as_str(),
                p.load,
                p.atl,
                p.ctl,
                p.tsb
            );
        }
    }
    Ok(())
}

fn format_profile(p: &db::AthleteProfile) -> String {
    let mut out = String::new();
    let name = match (&p.first_name, &p.last_name) {
        (Some(f), Some(l)) => format!("{f} {l}"),
        (Some(f), None) => f.clone(),
        _ => "-".to_string(),
    };
    out.push_str(&format!("Name:       {name}\n"));
    out.push_str(&format!("Gender:     {}\n", p.gender));
    out.push_str(&format!("Max HR:     {} bpm\n", p.hr_max.round() as i64));
    out.push_str(&format!("Resting HR: {} bpm\n", p.hr_rest.round() as i64));
    if let Some(w) = p.weight_kg {
        out.push_str(&format!("Weight:     {w:.1} kg\n"));
    }
    if let Some(h) = p.height_cm {
        out.push_str(&format!("Height:     {} cm\n", h.round() as i64));
    }
    if let Some(ftp) = p.ftp_bike_w {
        out.push_str(&format!("FTP (bike): {ftp} W\n"));
    }
    if let Some(ftp) = p.ftp_run_w {
        out.push_str(&format!("FTP (run):  {ftp} W\n"));
    }
    out
}
