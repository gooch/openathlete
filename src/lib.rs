//! openathlete: a local training log with DuckDB storage, file ingestion
//! (FIT/GPX/TCX) and a terminal UI. Port of the openathlete web app's
//! athlete-facing functionality.

pub mod db;
pub mod fitness;
pub mod format;
pub mod ingest;
pub mod metrics;
pub mod model;
pub mod race_plan;
pub mod tui;
