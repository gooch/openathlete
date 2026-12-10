use crate::db::{self, ActivityRow};
use crate::format as fmt;
use crate::metrics::{ATL_DAYS, CTL_DAYS};
use crate::model::Sport;
use anyhow::Context;
use chrono::{Duration as ChronoDuration, NaiveDate};
use crossterm::event::{self, Event as CEvent, KeyCode, KeyEventKind, KeyModifiers};
use duckdb::Connection;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Chart, Dataset, GraphType, Paragraph, Row, Table, TableState, Tabs,
};
use ratatui::Frame;

#[derive(Clone, Copy, PartialEq)]
enum View {
    Activities,
    Detail,
    Athlete,
}

#[derive(Clone, Copy, PartialEq)]
enum ChartChannel {
    HeartRate,
    Power,
    Elevation,
    Pace,
    Speed,
}

impl ChartChannel {
    fn next(self) -> Self {
        match self {
            ChartChannel::HeartRate => ChartChannel::Power,
            ChartChannel::Power => ChartChannel::Elevation,
            ChartChannel::Elevation => ChartChannel::Pace,
            ChartChannel::Pace => ChartChannel::Speed,
            ChartChannel::Speed => ChartChannel::HeartRate,
        }
    }

    fn label(self) -> &'static str {
        match self {
            ChartChannel::HeartRate => "Heart Rate",
            ChartChannel::Power => "Power",
            ChartChannel::Elevation => "Altitude",
            ChartChannel::Pace => "Pace",
            ChartChannel::Speed => "Speed",
        }
    }

    fn color(self) -> Color {
        match self {
            ChartChannel::HeartRate => Color::LightRed,
            ChartChannel::Power => Color::LightYellow,
            ChartChannel::Elevation => Color::LightGreen,
            ChartChannel::Pace => Color::LightBlue,
            ChartChannel::Speed => Color::LightBlue,
        }
    }
}

struct App {
    view: View,
    should_quit: bool,
    activities: Vec<ActivityRow>,
    list_state: TableState,
    detail: Option<(ActivityRow, Vec<db::SampleRow>, Vec<db::LapRow>)>,
    channel: ChartChannel,
    profile: db::AthleteProfile,
    fitness_points: Vec<FitnessPoint>,
}

impl App {
    fn new(conn: &Connection) -> anyhow::Result<Self> {
        let activities = db::list_activities(conn, 1000)?;
        let profile = db::get_profile(conn)?;
        let loads = db::daily_loads(conn, 180)?;
        let fitness_points = fitness_series(&loads);
        let mut list_state = TableState::default();
        if !activities.is_empty() {
            list_state.select(Some(0));
        }
        Ok(App {
            view: View::Activities,
            should_quit: false,
            activities,
            list_state,
            detail: None,
            channel: ChartChannel::HeartRate,
            profile,
            fitness_points,
        })
    }

    fn selected_activity(&self) -> Option<&ActivityRow> {
        let idx = self.list_state.selected()?;
        self.activities.get(idx)
    }

    fn open_detail(&mut self, conn: &Connection) {
        if let Some(a) = self.selected_activity().cloned() {
            let id = a.activity_id;
            let samples = db::get_samples(conn, id).unwrap_or_default();
            let laps = db::get_laps(conn, id).unwrap_or_default();
            // pick the first channel that has data
            self.channel = if samples.iter().any(|s| s.heart_rate.is_some()) {
                ChartChannel::HeartRate
            } else if samples.iter().any(|s| s.power.is_some()) {
                ChartChannel::Power
            } else if samples.iter().any(|s| s.elevation_m.is_some()) {
                ChartChannel::Elevation
            } else {
                ChartChannel::Speed
            };
            self.detail = Some((a, samples, laps));
            self.view = View::Detail;
        }
    }

    fn move_selection(&mut self, delta: i32) {
        if self.activities.is_empty() {
            return;
        }
        let current = self.list_state.selected().unwrap_or(0) as i32;
        let next = (current + delta).clamp(0, self.activities.len() as i32 - 1);
        self.list_state.select(Some(next as usize));
    }
}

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

pub fn fitness_series_until(
    loads: &[(NaiveDate, f64)],
    today: NaiveDate,
) -> Vec<FitnessPoint> {
    let Some(first) = loads.first().map(|(d, _)| *d) else {
        return Vec::new();
    };
    let last = loads.last().map(|(d, _)| *d).unwrap_or(first).max(today);
    let alpha_atl: f64 = 1.0 - (-1.0 / ATL_DAYS as f64).exp();
    let alpha_ctl: f64 = 1.0 - (-1.0 / CTL_DAYS as f64).exp();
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

pub fn run(conn: Connection) -> anyhow::Result<()> {
    let mut terminal = ratatui::init();
    let result = run_app(&mut terminal, conn);
    ratatui::restore();
    result
}

fn run_app(terminal: &mut ratatui::DefaultTerminal, conn: Connection) -> anyhow::Result<()> {
    let mut app = App::new(&conn)?;
    while !app.should_quit {
        terminal.draw(|f| draw(f, &app))?;
        if let CEvent::Key(key) =
            event::read().context("terminal event")?
        {
            if key.kind == KeyEventKind::Press {
                handle_key(&mut app, &conn, key.code, key.modifiers);
            }
        }
    }
    Ok(())
}

fn handle_key(app: &mut App, conn: &Connection, code: KeyCode, mods: KeyModifiers) {
    if code == KeyCode::Char('c') && mods.contains(KeyModifiers::CONTROL) {
        app.should_quit = true;
        return;
    }
    match app.view {
        View::Activities => match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => app.should_quit = true,
            KeyCode::Down | KeyCode::Char('j') => app.move_selection(1),
            KeyCode::Up | KeyCode::Char('k') => app.move_selection(-1),
            KeyCode::Enter => app.open_detail(conn),
            KeyCode::Tab | KeyCode::Right => app.view = View::Athlete,
            _ => {}
        },
        View::Detail => match code {
            KeyCode::Esc | KeyCode::Char('b') | KeyCode::Left => {
                app.detail = None;
                app.view = View::Activities;
            }
            KeyCode::Char('q') | KeyCode::Char('Q') => app.should_quit = true,
            KeyCode::Char('h') | KeyCode::Right => app.channel = app.channel.next(),
            _ => {}
        },
        View::Athlete => match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => app.should_quit = true,
            KeyCode::Esc | KeyCode::Tab | KeyCode::Left => app.view = View::Activities,
            KeyCode::Down | KeyCode::Char('j') => app.move_selection(1),
            KeyCode::Up | KeyCode::Char('k') => app.move_selection(-1),
            KeyCode::Enter => app.open_detail(conn),
            _ => {}
        },
    }
}

fn draw(f: &mut Frame, app: &App) {
    let titles = vec![" Activities ", " Athlete "];
    let tab_index = match app.view {
        View::Detail => 0,
        View::Activities => 0,
        View::Athlete => 1,
    };
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .split(f.area());

    f.render_widget(
        Tabs::new(titles)
            .select(tab_index)
            .style(Style::default().fg(Color::Cyan))
            .highlight_style(Style::default().bold().underlined()),
        chunks[0],
    );

    match app.view {
        View::Activities => draw_activities(f, app, chunks[1]),
        View::Detail => draw_detail(f, app, chunks[1]),
        View::Athlete => draw_athlete(f, app, chunks[1]),
    }

    let hint = match app.view {
        View::Activities => "↑/↓ move · Enter open · Tab athlete · q quit",
        View::Detail => "h next chart · Esc back · q quit",
        View::Athlete => "↑/↓ move · Enter open · Tab activities · q quit",
    };
    f.render_widget(
        Paragraph::new(Span::styled(hint, Style::default().fg(Color::DarkGray))),
        chunks[2],
    );
}

fn draw_activities(f: &mut Frame, app: &App, area: Rect) {
    if app.activities.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from("No activities yet."),
                Line::from(""),
                Line::from(Span::styled(
                    "Import one with: openathlete --ingest activity.fit",
                    Style::default().fg(Color::Cyan),
                )),
            ])
            .block(Block::default().borders(Borders::ALL).title(" Activities ")),
            area,
        );
        return;
    }
    let totals = app
        .activities
        .iter()
        .fold((0.0f64, 0.0f64, 0.0f64), |acc, a| {
            (
                acc.0 + a.distance_m.unwrap_or(0.0),
                acc.1 + a.moving_time_s.unwrap_or(0.0),
                acc.2 + a.training_load.unwrap_or(0.0),
            )
        });
    let header = Row::new([
        "Date",
        "Sport",
        "Name",
        "Duration",
        "Distance",
        "Load",
    ])
    .style(Style::default().bold().underlined());
    let rows = app.activities.iter().map(|a| {
        Row::new(vec![
            a.start_time.format("%Y-%m-%d %H:%M").to_string(),
            fmt::sport_icon(&a.sport).to_string(),
            a.name.clone(),
            fmt::format_compact_duration(a.moving_time_s.unwrap_or(a.elapsed_time_s.unwrap_or(0.0))),
            a.distance_m
                .map(fmt::format_compact_km)
                .unwrap_or_default(),
            a.training_load
                .map(|t| format!("{} TRIMP", t.round() as i64))
                .unwrap_or_default(),
        ])
    });
    let widths = [
        Constraint::Length(17),
        Constraint::Length(8),
        Constraint::Min(20),
        Constraint::Length(8),
        Constraint::Length(10),
        Constraint::Length(11),
    ];
    let table = Table::new(rows, widths)
        .header(header)
        .block(Block::default().borders(Borders::ALL).title(format!(
            " {} activities · {} km · {} · {} TRIMP ",
            app.activities.len(),
            (totals.0 / 1000.0).round() as i64,
            fmt::format_duration(totals.1),
            totals.2.round() as i64
        )))
        .row_highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD));
    f.render_stateful_widget(table, area, &mut list_state_clone(&app.list_state));
}

fn list_state_clone(state: &TableState) -> TableState {
    let mut s = TableState::default();
    s.select(state.selected());
    s
}

fn draw_detail(f: &mut Frame, app: &App, area: Rect) {
    let Some((activity, samples, laps)) = &app.detail else {
        return;
    };
    let cols = Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)])
        .split(area);
    draw_stats(f, activity, laps, cols[0]);
    draw_chart(f, app, samples, cols[1]);
}

fn draw_stats(f: &mut Frame, a: &ActivityRow, laps: &[db::LapRow], area: Rect) {
    let sport = Sport::from_str(&a.sport).unwrap_or(Sport::Other);
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(
        a.name.clone(),
        Style::default().bold(),
    )));
    lines.push(Line::from(format!(
        "{} · {}",
        fmt::sport_icon(&a.sport),
        a.start_time.format("%Y-%m-%d %H:%M UTC")
    )));
    lines.push(Line::from(""));
    let mut stat = |label: &str, value: String| {
        lines.push(Line::from(vec![
            Span::styled(format!("{label:<20}"), Style::default().fg(Color::DarkGray)),
            Span::raw(value),
        ]));
    };
    if let Some(d) = a.distance_m {
        stat("Distance", format!("{} km", fmt::format_distance_km(d)));
    }
    if let Some(v) = a.avg_speed_ms {
        stat(
            if sport.uses_pace() { "Pace" } else { "Average Speed" },
            fmt::format_speed(v, sport),
        );
    }
    if let Some(v) = a.max_speed_ms {
        if !sport.uses_pace() {
            stat("Max Speed", fmt::format_speed(v, sport));
        }
    }
    if let Some(v) = a.average_gap_speed {
        stat("GAP", fmt::format_speed(v, sport));
    }
    if let Some(v) = a.moving_time_s {
        stat("Moving Time", fmt::format_duration(v));
    }
    if let Some(v) = a.elapsed_time_s {
        stat("Elapsed Time", fmt::format_duration(v));
    }
    if let Some(v) = a.elevation_gain_m {
        stat("Elevation Gain", fmt::format_elevation(v));
    }
    if let Some(v) = a.avg_heart_rate {
        stat("Average Heart Rate", format!("{} bpm", v.round() as i64));
    }
    if let Some(v) = a.max_heart_rate {
        stat("Max Heart Rate", format!("{} bpm", v.round() as i64));
    }
    if let Some(v) = a.avg_power {
        stat("Average Power", format!("{} watts", v.round() as i64));
    }
    if let Some(v) = a.normalized_power {
        stat("Normalized Power", format!("{} watts", v.round() as i64));
    }
    if let Some(v) = a.max_power {
        stat("Max Power", format!("{} watts", v.round() as i64));
    }
    if let Some(v) = a.avg_cadence {
        stat("Average Cadence", format!("{} rpm", v.round() as i64));
    }
    if let Some(v) = a.training_load {
        stat("Training Load", format!("{} TRIMP", v.round() as i64));
    }
    if let Some(v) = a.kilojoules {
        stat("Energy", format!("{} kJ", v.round() as i64));
    }
    if let Some(d) = &a.device {
        stat("Device", d.clone());
    }

    if !laps.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("Laps", Style::default().bold())));
        for lap in laps {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("Lap {}  ", lap.lap_index + 1),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::raw(
                    lap.distance_m
                        .map(fmt::format_compact_km)
                        .unwrap_or_else(|| "--".into()),
                ),
                Span::raw("  "),
                Span::raw(
                    lap.moving_time_s
                        .map(fmt::format_duration)
                        .unwrap_or_else(|| "--".into()),
                ),
                Span::raw("  "),
                Span::raw(
                    lap.avg_heart_rate
                        .map(|v| format!("{} bpm", v.round() as i64))
                        .unwrap_or_default(),
                ),
            ]));
        }
    }

    f.render_widget(
        Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(" Summary ")),
        area,
    );
}

fn draw_chart(f: &mut Frame, app: &App, samples: &[db::SampleRow], area: Rect) {
    let channel = app.channel;
    let data: Vec<(f64, f64)> = samples
        .iter()
        .filter_map(|s| {
            let v = match channel {
                ChartChannel::HeartRate => s.heart_rate,
                ChartChannel::Power => s.power,
                ChartChannel::Elevation => s.elevation_m,
                ChartChannel::Speed => s.speed_ms.map(|v| v * crate::format::MS_TO_KMH),
                ChartChannel::Pace => s.speed_ms,
            }?;
            Some((s.time_s / 60.0, v))
        })
        .collect();

    let (chart_data, chart_name): (Vec<(f64, f64)>, &str) = if channel == ChartChannel::Pace {
        let pace: Vec<(f64, f64)> = data
            .iter()
            .map(|(t, v)| (*t, (1000.0 / v.max(0.05)).min(15.0)))
            .collect();
        (pace, "Pace (min/km)")
    } else {
        let name = match channel {
            ChartChannel::HeartRate => "Heart Rate (bpm)",
            ChartChannel::Power => "Power (watts)",
            ChartChannel::Elevation => "Altitude (m)",
            ChartChannel::Speed => "Speed (km/h)",
            _ => "",
        };
        (data, name)
    };
    let mut y_max = chart_data.iter().fold(0.0f64, |m, (_, v)| m.max(*v));
    if y_max <= 0.0 {
        y_max = 1.0;
    }
    let datasets = vec![Dataset::default()
        .name(chart_name)
        .marker(symbols::Marker::Dot)
        .style(Style::default().fg(channel.color()))
        .graph_type(GraphType::Line)
        .data(&chart_data)];

    let x_max = samples
        .last()
        .map(|s| (s.time_s / 60.0).ceil().max(1.0))
        .unwrap_or(1.0);

    let unit = match channel {
        ChartChannel::HeartRate => "bpm",
        ChartChannel::Power => "watts",
        ChartChannel::Elevation => "m",
        ChartChannel::Pace => "min/km",
        ChartChannel::Speed => "km/h",
    };

    let chart = Chart::new(datasets)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" Charts · {} ({unit}) [h: next] ", channel.label())),
        )
        .x_axis(
            ratatui::widgets::Axis::default()
                .title("min")
                .bounds([0.0, x_max])
                .labels(vec![Line::from("0"), Line::from(format!("{x_max:.0}"))]),
        )
        .y_axis(
            ratatui::widgets::Axis::default()
                .title(unit)
                .bounds([0.0, y_max * 1.1])
                .labels(vec![Line::from("0"), Line::from(format!("{:.0}", y_max * 1.1))]),
        );
    f.render_widget(chart, area);
}

fn draw_athlete(f: &mut Frame, app: &App, area: Rect) {
    let chunks = Layout::vertical([
        Constraint::Length(12),
        Constraint::Min(8),
        Constraint::Length(3),
    ])
    .split(area);

    let p = &app.profile;
    let mut lines: Vec<Line> = Vec::new();
    let name = match (&p.first_name, &p.last_name) {
        (Some(f), Some(l)) => format!("{f} {l}"),
        (Some(f), None) => f.clone(),
        _ => "Athlete".to_string(),
    };
    lines.push(Line::from(Span::styled(name, Style::default().bold())));
    lines.push(Line::from(""));
    let mut row = |label: &str, value: String| {
        lines.push(Line::from(vec![
            Span::styled(format!("{label:<14}"), Style::default().fg(Color::DarkGray)),
            Span::raw(value),
        ]));
    };
    row("Gender", p.gender.clone());
    row("Max HR", format!("{} bpm", p.hr_max.round() as i64));
    row("Resting HR", format!("{} bpm", p.hr_rest.round() as i64));
    if let Some(w) = p.weight_kg {
        row("Weight", format!("{w:.1} kg"));
    }
    if let Some(h) = p.height_cm {
        row("Height", format!("{} cm", h.round() as i64));
    }
    if let Some(ftp) = p.ftp_bike_w {
        row("FTP (bike)", format!("{ftp} W"));
    }
    if let Some(ftp) = p.ftp_run_w {
        row("FTP (run)", format!("{ftp} W"));
    }
    f.render_widget(
        Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(" Profile ")),
        chunks[0],
    );

    const WINDOW_DAYS: usize = 90;
    let window: Vec<FitnessPoint> = app
        .fitness_points
        .iter()
        .rev()
        .take(WINDOW_DAYS)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .copied()
        .collect();

    let n = window.len() as f64;
    let ctl: Vec<(f64, f64)> = window
        .iter()
        .enumerate()
        .map(|(i, p)| (i as f64, p.ctl))
        .collect();
    let atl: Vec<(f64, f64)> = window
        .iter()
        .enumerate()
        .map(|(i, p)| (i as f64, p.atl))
        .collect();
    let tsb: Vec<(f64, f64)> = window
        .iter()
        .enumerate()
        .map(|(i, p)| (i as f64, p.tsb))
        .collect();
    let zero: Vec<(f64, f64)> = vec![(0.0, 0.0), ((n - 1.0).max(0.0), 0.0)];

    let mut y_min = tsb.iter().fold(0.0f64, |m, (_, v)| m.min(*v));
    let mut y_max = ctl
        .iter()
        .chain(atl.iter())
        .fold(1.0f64, |m, (_, v)| m.max(*v));
    let span = (y_max - y_min).max(1.0);
    y_min -= span * 0.1;
    y_max += span * 0.1;

    // Datasets draw in order, last on top: the zero line goes first so the
    // data lines stay visible where they cross it.
    let datasets = vec![
        Dataset::default()
            .marker(symbols::Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::default().fg(Color::DarkGray))
            .data(&zero),
        Dataset::default()
            .name("Fitness (CTL)")
            .marker(symbols::Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::default().fg(Color::LightGreen))
            .data(&ctl),
        Dataset::default()
            .name("Fatigue (ATL)")
            .marker(symbols::Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::default().fg(Color::LightRed))
            .data(&atl),
        Dataset::default()
            .name("TSB")
            .marker(symbols::Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::default().fg(Color::LightBlue))
            .data(&tsb),
    ];
    let first_label = window
        .first()
        .map(|p| p.date.format("%b %d").to_string())
        .unwrap_or_default();
    let last_label = window
        .last()
        .map(|p| p.date.format("%b %d").to_string())
        .unwrap_or_else(|| "today".to_string());
    let chart = Chart::new(datasets)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Load and form · last 90 days "),
        )
        .legend_position(Some(ratatui::widgets::LegendPosition::TopLeft))
        .hidden_legend_constraints(
            (ratatui::layout::Constraint::Ratio(1, 2), ratatui::layout::Constraint::Ratio(1, 2)).into(),
        )
        .x_axis(
            ratatui::widgets::Axis::default()
                .bounds([0.0, (n - 1.0).max(1.0)])
                .labels(vec![Line::from(first_label), Line::from(last_label)]),
        )
        .y_axis(
            ratatui::widgets::Axis::default()
                .bounds([y_min, y_max])
                .labels(vec![
                    Line::from(format!("{:.0}", y_min)),
                    Line::from("0"),
                    Line::from(format!("{:.0}", y_max)),
                ]),
        );
    f.render_widget(chart, chunks[1]);

    if let Some(p) = app.fitness_points.last() {
        let (label, color) = fmt::form_status(p.tsb);
        let form_line = Line::from(vec![
            Span::raw("  Form (TSB) "),
            Span::styled(
                fmt::format_form(p.tsb),
                Style::default().fg(color).bold(),
            ),
            Span::raw(format!(
                "  {label}   Fitness (CTL) {:.1}   Fatigue (ATL) {:.1}",
                p.ctl, p.atl
            )),
        ]);
        f.render_widget(Paragraph::new(form_line), chunks[2]);
    }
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
}
