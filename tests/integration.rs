use openathlete::db;
use openathlete::ingest;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/reference/e2e/fixtures");

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(FIXTURES).join(name)
}

#[test]
fn ingest_fit_gpx_tcx_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.duckdb");
    let conn = db::open(&db_path).unwrap();

    let (imported, skipped) =
        ingest::ingest_paths(&conn, &[fixture("synthetic-run.fit")]).unwrap();
    assert_eq!((imported, skipped), (1, 0));

    let (imported, skipped) =
        ingest::ingest_paths(&conn, &[fixture("synthetic-run.gpx")]).unwrap();
    assert_eq!((imported, skipped), (1, 0));

    let (imported, skipped) =
        ingest::ingest_paths(&conn, &[fixture("synthetic-run.tcx")]).unwrap();
    assert_eq!((imported, skipped), (1, 0));

    let activities = db::list_activities(&conn, 100).unwrap();
    assert_eq!(activities.len(), 3);
    // newest first (tcx starts 2024-05-03, gpx 2024-05-02, fit 2024-05-01)
    assert_eq!(activities[0].sport, "running");
    assert_eq!(activities[0].name, "Synthetic run"); // TCX <Notes>
    assert_eq!(activities[1].name, "Synthetic run"); // GPX <name>

    // FIT device summaries: distance 1666 m, moving time 595 s
    let fit = activities
        .iter()
        .find(|a| a.file_format.as_deref() == Some("fit"))
        .unwrap();
    assert!((fit.distance_m.unwrap() - 1666.0).abs() < 0.01);
    assert!((fit.moving_time_s.unwrap() - 595.0).abs() < 0.01);
    assert_eq!(fit.avg_heart_rate, Some(140.0));
    assert_eq!(fit.max_heart_rate, Some(149.0));
    assert!((fit.elevation_gain_m.unwrap() - 20.0).abs() < 0.01);
    assert!(fit.training_load.unwrap() > 0.0, "TRIMP computed from HR stream");
    assert!(fit.avg_speed_ms.unwrap() > 0.0);
}

#[test]
fn ingest_is_idempotent_on_same_file() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&dir.path().join("t.duckdb")).unwrap();
    let paths = [
        fixture("synthetic-run.fit"),
        fixture("synthetic-run.gpx"),
        fixture("synthetic-run.tcx"),
    ];
    let (imported, _) = ingest::ingest_paths(&conn, &paths).unwrap();
    assert_eq!(imported, 3);
    let (imported2, skipped2) = ingest::ingest_paths(&conn, &paths).unwrap();
    assert_eq!((imported2, skipped2), (0, 3));
    assert_eq!(db::list_activities(&conn, 100).unwrap().len(), 3);
}

#[test]
fn samples_and_laps_are_stored() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&dir.path().join("t.duckdb")).unwrap();
    let (imported, _) = ingest::ingest_paths(&conn, &[fixture("synthetic-run.tcx")]).unwrap();
    assert_eq!(imported, 1);
    let activities = db::list_activities(&conn, 10).unwrap();
    let id = activities[0].activity_id;
    let samples = db::get_samples(&conn, id).unwrap();
    assert!(samples.len() >= 60);
    assert!(samples[0].heart_rate.is_some());
    let laps = db::get_laps(&conn, id).unwrap();
    assert_eq!(laps.len(), 2);
    assert!((laps[0].distance_m.unwrap() - 750.0).abs() < 0.01);
}

#[test]
fn recalculate_loads_uses_current_profile() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&dir.path().join("t.duckdb")).unwrap();

    let (imported, _) = ingest::ingest_paths(&conn, &[fixture("synthetic-run.fit")]).unwrap();
    assert_eq!(imported, 1);

    // The fixture was ingested with the default profile; setting the
    // athlete's real one must move the stored load on recalculation.
    let before = db::list_activities(&conn, 10).unwrap()[0]
        .training_load
        .unwrap();
    db::apply_profile_updates(
        &conn,
        &[
            ("gender".into(), "male".into()),
            ("hr-max".into(), "181".into()),
            ("hr-rest".into(), "50".into()),
        ],
    )
    .unwrap();

    let (updated, skipped) = ingest::recalculate_loads(&conn).unwrap();
    assert_eq!((updated, skipped), (1, 0));

    let after = db::list_activities(&conn, 10).unwrap()[0]
        .training_load
        .unwrap();
    assert!(
        after > before,
        "a higher reserve fraction raises TRIMP: {before} -> {after}"
    );
}

#[test]
fn profile_defaults_support_trimp() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&dir.path().join("t.duckdb")).unwrap();
    let p = db::get_profile(&conn).unwrap();
    assert_eq!(p.hr_max, 190.0);
    assert_eq!(p.hr_rest, 60.0);
    assert_eq!(p.gender, "other");
}

#[test]
fn profile_updates_validate_and_persist() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&dir.path().join("t.duckdb")).unwrap();

    let p = db::apply_profile_updates(
        &conn,
        &[
            ("first-name".into(), "Robin".into()),
            ("gender".into(), "male".into()),
            ("hr-max".into(), "185".into()),
            ("hr-rest".into(), "55".into()),
            ("weight".into(), "68.5".into()),
        ],
    )
    .unwrap();
    assert_eq!(p.first_name.as_deref(), Some("Robin"));
    assert_eq!(p.hr_max, 185.0);
    assert_eq!(p.hr_rest, 55.0);
    assert_eq!(p.weight_kg, Some(68.5));

    // persisted for the next session
    let reloaded = db::get_profile(&conn).unwrap();
    assert_eq!(reloaded.hr_max, 185.0);

    assert!(db::apply_profile_updates(&conn, &[("gender".into(), "alien".into())]).is_err());
    assert!(db::apply_profile_updates(&conn, &[("hr-rest".into(), "300".into())]).is_err());
    assert!(db::apply_profile_updates(&conn, &[("bogus".into(), "1".into())]).is_err());
    assert!(db::apply_profile_updates(&conn, &[("hr-max".into(), "abc".into())]).is_err());
}
