use anyhow::Context;
use clap::Parser;
use openathlete::{db, ingest, tui};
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
    out.push_str(&format!(
        "Resting HR: {} bpm\n",
        p.hr_rest.round() as i64
    ));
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
