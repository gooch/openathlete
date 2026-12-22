use crate::db::{self, ActivityRow};
use crate::fitness::{self, FitnessPoint, Phase, ProjectionPoint};
use crate::format as fmt;
use crate::model::Sport;
use crate::race_plan;
use anyhow::Context;
use chrono::NaiveDate;
use crossterm::event::{self, Event as CEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use duckdb::Connection;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Chart, Clear, Dataset, GraphType, Paragraph, Row, Table, TableState, Tabs,
};
use tui_input::Input;
use tui_input::backend::crossterm::to_input_request;

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Activities,
    Detail,
    Athlete,
}

#[derive(Clone, Copy, PartialEq, Debug)]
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

    fn prev(self) -> Self {
        match self {
            ChartChannel::HeartRate => ChartChannel::Speed,
            ChartChannel::Power => ChartChannel::HeartRate,
            ChartChannel::Elevation => ChartChannel::Power,
            ChartChannel::Pace => ChartChannel::Elevation,
            ChartChannel::Speed => ChartChannel::Pace,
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

    fn has_data(self, samples: &[db::SampleRow]) -> bool {
        samples.iter().any(|s| match self {
            ChartChannel::HeartRate => s.heart_rate.is_some(),
            ChartChannel::Power => s.power.is_some(),
            ChartChannel::Elevation => s.elevation_m.is_some(),
            ChartChannel::Speed | ChartChannel::Pace => s.speed_ms.is_some(),
        })
    }
}

#[derive(Debug)]
struct App {
    view: View,
    should_quit: bool,
    activities: Vec<ActivityRow>,
    list_state: TableState,
    detail: Option<(ActivityRow, Vec<db::SampleRow>, Vec<db::LapRow>)>,
    channel: ChartChannel,
    profile: db::AthleteProfile,
    fitness_points: Vec<FitnessPoint>,
    projection: Vec<ProjectionPoint>,
    rename: Option<Input>,
}

impl App {
    fn new(conn: &Connection) -> anyhow::Result<Self> {
        let activities = db::list_activities(conn, 1000)?;
        let profile = db::get_profile(conn)?;
        let loads = db::daily_loads(conn, 180)?;
        let fitness_points = fitness::fitness_series(&loads);
        let projection = build_projection(conn, &activities, &loads, &fitness_points)?;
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
            projection,
            rename: None,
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
            self.channel = [
                ChartChannel::HeartRate,
                ChartChannel::Power,
                ChartChannel::Elevation,
                ChartChannel::Speed,
            ]
            .into_iter()
            .find(|ch| ch.has_data(&samples))
            .unwrap_or(ChartChannel::Speed);
            self.detail = Some((a, samples, laps));
            self.view = View::Detail;
        }
    }

    fn start_rename(&mut self) {
        let Some(a) = self.selected_activity() else {
            return;
        };
        self.rename = Some(Input::new(a.name.clone()));
    }

    fn commit_rename(&mut self, conn: &Connection) {
        let name = match self.rename.as_ref() {
            Some(input) => input.value().trim().to_string(),
            None => return,
        };
        let Some(a) = self.selected_activity() else {
            self.rename = None;
            return;
        };
        let id = a.activity_id;
        if name.is_empty() {
            self.rename = None;
            return;
        }
        if db::rename_activity(conn, id, &name).is_err() {
            return;
        }
        self.rename = None;
        if let Some(a) = self.activities.iter_mut().find(|a| a.activity_id == id) {
            a.name = name.clone();
        }
        if let Some((a, _, _)) = self.detail.as_mut()
            && a.activity_id == id
        {
            a.name = name;
        }
    }

    fn cycle_channel(&mut self, forward: bool) {
        let Some((_, samples, _)) = self.detail.as_ref() else {
            return;
        };
        let mut ch = if forward {
            self.channel.next()
        } else {
            self.channel.prev()
        };
        while !ch.has_data(samples) && ch != self.channel {
            ch = if forward { ch.next() } else { ch.prev() };
        }
        self.channel = ch;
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

/// Projection through the planned races: generate ramp/taper plans from the
/// athlete's history and roll the fitness model forward over them.
pub fn build_projection(
    conn: &Connection,
    activities: &[ActivityRow],
    loads: &[(NaiveDate, f64)],
    fitness_points: &[FitnessPoint],
) -> anyhow::Result<Vec<ProjectionPoint>> {
    let races = db::list_races(conn)?;
    let today = chrono::Utc::now().date_naive();
    Ok(projection_from_inputs(
        activities,
        loads,
        fitness_points,
        &races,
        today,
    ))
}

fn projection_from_inputs(
    activities: &[ActivityRow],
    loads: &[(NaiveDate, f64)],
    fitness_points: &[FitnessPoint],
    races: &[db::PlannedRace],
    today: NaiveDate,
) -> Vec<ProjectionPoint> {
    let Some(seed) = fitness_points.last() else {
        return Vec::new();
    };
    let races: Vec<race_plan::Race> = races
        .iter()
        .filter(|r| r.race_date > today && r.distance_km.is_some())
        .map(|r| race_plan::Race {
            event_name: r.event_name.clone(),
            race_date: r.race_date,
            distance_km: r.distance_km.unwrap_or_default(),
        })
        .collect();
    if races.is_empty() {
        return Vec::new();
    }
    let runs: Vec<race_plan::RunEffort> = activities
        .iter()
        .filter_map(|a| {
            if !Sport::from_str(&a.sport).is_some_and(|s| s.is_running()) {
                return None;
            }
            Some(race_plan::RunEffort {
                date: a.start_time.date_naive(),
                trimp: a.training_load?,
                distance_m: a.distance_m?,
            })
        })
        .collect();
    let trimp_per_km = race_plan::race_trimp_per_km(&runs, today);
    let planned = race_plan::generate_race_plans(loads, &races, trimp_per_km, today);
    fitness::project_fitness(seed.date, seed.ctl, seed.atl, &planned)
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
        if let CEvent::Key(key) = event::read().context("terminal event")? {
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
    if app.rename.is_some() {
        match code {
            KeyCode::Enter => app.commit_rename(conn),
            KeyCode::Esc => app.rename = None,
            _ => {
                let event = CEvent::Key(KeyEvent::new(code, mods));
                if let Some(req) = to_input_request(&event)
                    && let Some(input) = app.rename.as_mut()
                {
                    input.handle(req);
                }
            }
        }
        return;
    }
    match app.view {
        View::Activities => match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => app.should_quit = true,
            KeyCode::Down | KeyCode::Char('j') => app.move_selection(1),
            KeyCode::Up | KeyCode::Char('k') => app.move_selection(-1),
            KeyCode::Enter => app.open_detail(conn),
            KeyCode::Char('r') => app.start_rename(),
            KeyCode::Tab | KeyCode::Right => app.view = View::Athlete,
            _ => {}
        },
        View::Detail => match code {
            KeyCode::Esc | KeyCode::Char('b') => {
                app.detail = None;
                app.view = View::Activities;
            }
            KeyCode::Char('h') | KeyCode::Left => app.cycle_channel(false),
            KeyCode::Char('l') | KeyCode::Right => app.cycle_channel(true),
            KeyCode::Char('q') | KeyCode::Char('Q') => {
                app.detail = None;
                app.view = View::Activities;
            }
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

    let hint = if app.rename.is_some() {
        "Enter save · Esc cancel"
    } else {
        match app.view {
            View::Activities => "↑/↓ move · Enter open · r rename · Tab athlete · q quit",
            View::Detail => "h/l prev/next chart · Esc back · q back",
            View::Athlete => "↑/↓ move · Enter open · Tab activities · q quit",
        }
    };
    f.render_widget(
        Paragraph::new(Span::styled(hint, Style::default().fg(Color::DarkGray))),
        chunks[2],
    );
    if app.rename.is_some() {
        draw_rename_popup(f, app);
    }
}

fn draw_rename_popup(f: &mut Frame, app: &App) {
    let Some(input) = app.rename.as_ref() else {
        return;
    };
    let area = f.area();
    let width = (area.width / 2)
        .clamp(30, 60)
        .min(area.width.saturating_sub(2))
        .max(2);
    let x = area.x + (area.width - width) / 2;
    let y = area.y + (area.height / 4).max(1);
    let popup = Rect::new(x, y, width, 3);

    let inner_width = popup.width.saturating_sub(2) as usize;
    let scroll = input.visual_scroll(inner_width);
    let text: String = input.value().chars().skip(scroll).collect();
    let cursor_x = input.visual_cursor().saturating_sub(scroll) as u16;

    f.render_widget(Clear, popup);
    f.render_widget(
        Paragraph::new(text).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Rename Activity "),
        ),
        popup,
    );
    f.set_cursor_position(Position {
        x: popup.x + 1 + cursor_x.min(inner_width as u16),
        y: popup.y + 1,
    });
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
    let header = Row::new(["Date", "Sport", "Name", "Duration", "Distance", "Load"])
        .style(Style::default().bold().underlined());
    let rows = app.activities.iter().map(|a| {
        Row::new(vec![
            a.start_time.format("%Y-%m-%d %H:%M").to_string(),
            fmt::sport_icon(&a.sport).to_string(),
            a.name.clone(),
            fmt::format_compact_duration(
                a.moving_time_s.unwrap_or(a.elapsed_time_s.unwrap_or(0.0)),
            ),
            a.distance_m.map(fmt::format_compact_km).unwrap_or_default(),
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
        .row_highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );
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
    let cols =
        Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)]).split(area);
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
            if sport.uses_pace() {
                "Pace"
            } else {
                "Average Speed"
            },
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
        Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(" Summary ")),
        area,
    );
}

const PACE_MIN_SPEED_MS: f64 = 0.3;
const PACE_MAX_MIN_PER_KM: f64 = 20.0;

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
            .filter(|(_, v)| *v >= PACE_MIN_SPEED_MS)
            .map(|(t, v)| (*t, (1000.0 / *v / 60.0).min(PACE_MAX_MIN_PER_KM)))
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
    let datasets = vec![
        Dataset::default()
            .name(chart_name)
            .marker(symbols::Marker::Dot)
            .style(Style::default().fg(channel.color()))
            .graph_type(GraphType::Line)
            .data(&chart_data),
    ];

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
                .labels(vec![
                    Line::from("0"),
                    Line::from(if channel == ChartChannel::Pace {
                        format!("{:.1}", y_max * 1.1)
                    } else {
                        format!("{:.0}", y_max * 1.1)
                    }),
                ]),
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
        Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(" Profile ")),
        chunks[0],
    );

    const WINDOW_DAYS: usize = 90;
    const PROJECTION_DAYS: usize = 90;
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
    let projection: Vec<ProjectionPoint> = app
        .projection
        .iter()
        .take(PROJECTION_DAYS)
        .cloned()
        .collect();

    let n_actual = window.len();
    let n_total = n_actual + projection.len();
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
    let zero: Vec<(f64, f64)> = vec![(0.0, 0.0), ((n_total as f64 - 1.0).max(0.0), 0.0)];

    // planned segments bridge from the last actual day so the lines connect
    let bridge = window
        .last()
        .map(|p| (Some(p.ctl), Some(p.atl), Some(p.tsb)))
        .unwrap_or((None, None, None));
    let ctl_p = planned_series(&projection, n_actual, bridge.0, |p| p.ctl);
    let atl_p = planned_series(&projection, n_actual, bridge.1, |p| p.atl);
    let tsb_p = planned_series(&projection, n_actual, bridge.2, |p| p.tsb);

    let mut y_min = tsb
        .iter()
        .chain(tsb_p.iter())
        .fold(0.0f64, |m, (_, v)| m.min(*v));
    let mut y_max = ctl
        .iter()
        .chain(atl.iter())
        .chain(ctl_p.iter())
        .chain(atl_p.iter())
        .fold(1.0f64, |m, (_, v)| m.max(*v));
    let span = (y_max - y_min).max(1.0);
    y_min -= span * 0.1;
    y_max += span * 0.1;

    // dotted vertical marker at every projected race day
    let race_lines: Vec<Vec<(f64, f64)>> = projection
        .iter()
        .enumerate()
        .filter(|(_, p)| p.phase == Phase::Race)
        .map(|(j, _)| {
            let x = (n_actual + j) as f64;
            vec![(x, y_min), (x, y_max)]
        })
        .collect();

    // Datasets draw in order, last on top: the zero line goes first so the
    // data lines stay visible where they cross it; actual solid lines, then
    // the dimmer dotted planned lines, then race-day markers.
    let mut datasets = vec![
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
    if !projection.is_empty() {
        for (data, name, color) in [
            (&ctl_p, "CTL (planned)", Color::Green),
            (&atl_p, "ATL (planned)", Color::Red),
            (&tsb_p, "TSB (planned)", Color::Blue),
        ] {
            datasets.push(
                Dataset::default()
                    .name(name)
                    .marker(symbols::Marker::Dot)
                    .graph_type(GraphType::Line)
                    .style(Style::default().fg(color))
                    .data(data),
            );
        }
        for pts in &race_lines {
            datasets.push(
                Dataset::default()
                    .marker(symbols::Marker::Dot)
                    .graph_type(GraphType::Line)
                    .style(Style::default().fg(Color::LightRed))
                    .data(pts),
            );
        }
    }
    let first_label = window
        .first()
        .map(|p| p.date.format("%b %d").to_string())
        .unwrap_or_default();
    let last_label = projection
        .last()
        .map(|p| p.date.format("%b %d").to_string())
        .or_else(|| window.last().map(|p| p.date.format("%b %d").to_string()))
        .unwrap_or_else(|| "today".to_string());
    let title = if projection.is_empty() {
        " Load and form · last 90 days "
    } else {
        " Load and form · last 90 days + projection "
    };
    let chart = Chart::new(datasets)
        .block(Block::default().borders(Borders::ALL).title(title))
        .legend_position(Some(ratatui::widgets::LegendPosition::TopLeft))
        .hidden_legend_constraints(
            (
                ratatui::layout::Constraint::Ratio(1, 2),
                ratatui::layout::Constraint::Ratio(1, 2),
            )
                .into(),
        )
        .x_axis(
            ratatui::widgets::Axis::default()
                .bounds([0.0, (n_total as f64 - 1.0).max(1.0)])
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

    let mut lines: Vec<Line> = Vec::new();
    if let Some(p) = app.fitness_points.last() {
        let (label, color) = fmt::form_status(p.tsb);
        lines.push(Line::from(vec![
            Span::raw("  Form (TSB) "),
            Span::styled(fmt::format_form(p.tsb), Style::default().fg(color).bold()),
            Span::raw(format!(
                "  {label}   Fitness (CTL) {:.1}   Fatigue (ATL) {:.1}",
                p.ctl, p.atl
            )),
        ]));
    }
    if let Some(race) = app.projection.iter().find(|p| p.phase == Phase::Race) {
        let today = chrono::Utc::now().date_naive();
        let days = (race.date - today).num_days();
        let (label, color) = fmt::form_status(race.tsb);
        let name = race
            .event_name
            .clone()
            .unwrap_or_else(|| "race".to_string());
        lines.push(Line::from(vec![
            Span::raw("  Next race "),
            Span::styled(format!("{name} (in {days}d)"), Style::default().bold()),
            Span::raw("  projected form "),
            Span::styled(
                fmt::format_form(race.tsb),
                Style::default().fg(color).bold(),
            ),
            Span::styled(format!(" {label}"), Style::default().fg(color)),
        ]));
    }
    f.render_widget(Paragraph::new(lines), chunks[2]);
}

fn planned_series(
    projection: &[ProjectionPoint],
    offset: usize,
    bridge: Option<f64>,
    get: impl Fn(&ProjectionPoint) -> f64,
) -> Vec<(f64, f64)> {
    let mut out = Vec::with_capacity(projection.len() + 1);
    if let Some(v) = bridge {
        out.push((offset as f64 - 1.0, v));
    }
    out.extend(
        projection
            .iter()
            .enumerate()
            .map(|(j, p)| ((offset + j) as f64, get(p))),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    fn activity(days_ago: i64, distance_m: f64, trimp: f64) -> ActivityRow {
        ActivityRow {
            activity_id: 1,
            name: "run".into(),
            sport: "running".into(),
            start_time: chrono::Utc::now() - chrono::Duration::days(days_ago),
            moving_time_s: Some(3600.0),
            elapsed_time_s: Some(3600.0),
            distance_m: Some(distance_m),
            elevation_gain_m: None,
            avg_speed_ms: None,
            max_speed_ms: None,
            avg_heart_rate: None,
            max_heart_rate: None,
            avg_power: None,
            max_power: None,
            normalized_power: None,
            avg_cadence: None,
            average_gap_speed: None,
            kilojoules: None,
            training_load: Some(trimp),
            device: None,
            source_file: None,
            file_format: None,
        }
    }

    #[test]
    fn planned_series_bridges_from_the_last_actual_day() {
        let points = [ProjectionPoint {
            date: NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(),
            load: 0.0,
            phase: Phase::Build,
            event_name: None,
            race_date: None,
            ctl: 50.0,
            atl: 40.0,
            tsb: 10.0,
        }];
        let series = planned_series(&points, 5, Some(42.0), |p| p.ctl);
        assert_eq!(series, vec![(4.0, 42.0), (5.0, 50.0)]);
    }

    #[test]
    fn projection_from_inputs_builds_a_continuous_plan() {
        let today = chrono::Utc::now().date_naive();
        let loads = vec![(today - ChronoDuration::days(5), 100.0)];
        let fitness_points = fitness::fitness_series(&loads);
        let activities = vec![activity(5, 10_000.0, 120.0)];
        let races = vec![db::PlannedRace {
            race_id: 1,
            event_name: "Test 10K".into(),
            race_date: today + ChronoDuration::days(30),
            distance_km: Some(10.0),
            sport: "run".into(),
        }];
        let projection =
            projection_from_inputs(&activities, &loads, &fitness_points, &races, today);
        assert_eq!(projection.len(), 30);
        assert_eq!(projection[0].date, today + ChronoDuration::days(1));
        let race_day = projection.last().unwrap();
        assert_eq!(race_day.phase, Phase::Race);
        assert_eq!(race_day.date, races[0].race_date);
        assert_eq!(race_day.event_name.as_deref(), Some("Test 10K"));
        // every day from tomorrow to the race is covered, phases in order
        assert!(
            projection
                .windows(2)
                .all(|w| (w[1].date - w[0].date).num_days() == 1)
        );
        assert!(
            projection.iter().all(|p| p.phase != Phase::Taper
                || p.date >= races[0].race_date - ChronoDuration::days(7))
        );
    }

    #[test]
    fn projection_needs_a_future_race_and_a_trimp_estimate() {
        let today = chrono::Utc::now().date_naive();
        let loads = vec![(today - ChronoDuration::days(5), 100.0)];
        let fitness_points = fitness::fitness_series(&loads);
        let activities = vec![activity(5, 10_000.0, 120.0)];
        let empty: Vec<db::PlannedRace> = Vec::new();
        assert!(
            projection_from_inputs(&activities, &loads, &fitness_points, &empty, today).is_empty()
        );
        // runs without distance cannot seed a TRIMP/km estimate
        let no_distance = vec![activity(5, 500.0, 120.0)];
        let races = vec![db::PlannedRace {
            race_id: 1,
            event_name: "Test 10K".into(),
            race_date: today + ChronoDuration::days(30),
            distance_km: Some(10.0),
            sport: "run".into(),
        }];
        assert!(
            projection_from_inputs(&no_distance, &loads, &fitness_points, &races, today).is_empty()
        );
    }
}
