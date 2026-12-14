//! The Automations page: prompts an agent runs in a workspace on a schedule, as Orca's.
//!
//! An automation is a schedule of the session store: a saved prompt of a bot that belongs to
//! the workspace. The page keeps one such bot per workspace and agent, named Automations, and
//! lists every workspace's.

use crate::Desktop;
use crate::controls;
use crate::theme;
use eframe::egui::{self, Margin, RichText, Ui};
use ruca_sessions::Uuid;
use ruca_sessions::chat::bots::{Role, Task};
use ruca_sessions::chat::schedule::Schedule;
use ruca_sessions::chat::{Chats, Provider};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The confirmation a Don't ask again skips, as kept in the settings.
pub(crate) const DELETE_KEY: &str = "delete-automation";

/// The bots the page keeps go by this name.
const BOT: &str = "Automations";

/// Orca's units for how often an interval automation runs.
const UNITS: [(&str, u64); 4] = [
    ("Minute", 60),
    ("Hour", 3600),
    ("Day", 86_400),
    ("Week", 604_800),
];

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// Orca's cadences.
#[derive(Clone, Copy, PartialEq)]
enum Preset {
    Hourly,
    Daily,
    Weekdays,
    Weekly,
    Custom,
}

const PRESETS: [(Preset, &str); 5] = [
    (Preset::Hourly, "Hourly"),
    (Preset::Daily, "Daily"),
    (Preset::Weekdays, "Weekdays"),
    (Preset::Weekly, "Weekly"),
    (Preset::Custom, "Custom cron"),
];

/// Orca's templates: name, what it is for, the prompt, its cadence and time.
type Template = (&'static str, &'static str, &'static str, Preset, (u8, u8));

const TEMPLATES: [Template; 4] = [
    (
        "Weekday repo audit",
        "Check dependencies, failing tests, and risky open changes each weekday.",
        "Review the repository health. Check dependency updates, failing tests, lint/typecheck status, and risky open changes. Summarize findings and suggest the next action.",
        Preset::Weekdays,
        (9, 0),
    ),
    (
        "Release readiness review",
        "Prepare a weekly release risk summary from the current project state.",
        "Prepare a release readiness summary. Look for blockers, unmerged risky changes, missing validation, and documentation gaps. End with a concise release/no-release recommendation.",
        Preset::Weekly,
        (14, 0),
    ),
    (
        "Daily change review",
        "Scan recent work and call out correctness, UX, and test coverage risks.",
        "Review recent changes in this workspace. Focus on correctness risks, UX regressions, missing tests, and follow-up tasks. Keep the report short and actionable.",
        Preset::Daily,
        (16, 30),
    ),
    (
        "Hourly maintenance check",
        "Look for stuck work, stale generated files, and failed local validation.",
        "Check for stuck work, stale generated files, failing validation, and anything that needs human attention. Report only actionable issues.",
        Preset::Hourly,
        (0, 15),
    ),
];

/// One automation as the page lists it: its schedule, where it runs, with which agent, and
/// its runs, newest first.
struct Row {
    schedule: Schedule,
    workspace: PathBuf,
    provider: Provider,
    runs: Vec<Task>,
}

/// Orca's Automations and Runs tabs.
#[derive(Clone, Copy, PartialEq, Default)]
enum View {
    #[default]
    Automations,
    Runs,
}

/// Which automations the list shows.
#[derive(Clone, Copy, PartialEq, Default)]
enum Filter {
    #[default]
    All,
    Active,
    Paused,
}

/// The column the list is sorted by.
#[derive(Clone, Copy, PartialEq, Default)]
enum Sort {
    #[default]
    Name,
    Next,
    LastRun,
}

#[derive(Default)]
pub(crate) struct Automations {
    /// Every workspace's automations as last read, and when.
    listed: Option<(Instant, Vec<Row>)>,
    /// The create or edit dialog.
    editor: Option<Editor>,
    error: Option<String>,
    /// The automation whose deletion waits for a confirmation, by id and name.
    deleting: Option<(Uuid, String)>,
    view: View,
    filter: Filter,
    sort: Sort,
    search: String,
    /// The automation whose details show beside the list.
    selected: Option<Uuid>,
}

/// The automation being written or changed.
struct Editor {
    /// The schedule it replaces, when it edits one.
    replaces: Option<Uuid>,
    name: String,
    prompt: String,
    provider: Provider,
    workspace: PathBuf,
    preset: Preset,
    hour: u8,
    minute: u8,
    weekday: u8,
    cron: String,
}

impl Editor {
    /// The cron expression the cadence stands for.
    fn expression(&self) -> String {
        let (m, h) = (self.minute, self.hour);
        match self.preset {
            Preset::Hourly => format!("{m} * * * *"),
            Preset::Daily => format!("{m} {h} * * *"),
            Preset::Weekdays => format!("{m} {h} * * 1-5"),
            Preset::Weekly => format!("{m} {h} * * {}", self.weekday),
            Preset::Custom => self.cron.trim().to_owned(),
        }
    }
}

/// How often an automation runs, in Orca's words: "Every hour", "Daily at 09:00",
/// "Weekly on Monday at 14:00".
fn cadence(schedule: &Schedule) -> String {
    let Some(seconds) = schedule.every_seconds else {
        let expression = schedule.schedule.clone().unwrap_or_default();
        return calendar_words(&expression).unwrap_or(expression);
    };
    let (name, size) = UNITS
        .iter()
        .rev()
        .find(|(_, size)| seconds % size == 0)
        .copied()
        .unwrap_or(("Second", 1));
    match seconds / size {
        1 => format!("Every {}", name.to_lowercase()),
        n => format!("Every {n} {}s", name.to_lowercase()),
    }
}

/// The cron expressions the page writes, read back as Orca says them.
fn calendar_words(expression: &str) -> Option<String> {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    let [minute, hour, "*", "*", days] = fields[..] else {
        return None;
    };
    let minute: u8 = minute.parse().ok()?;
    if hour == "*" && days == "*" {
        return Some(format!("Hourly at :{minute:02}"));
    }
    let time = format!("{:02}:{minute:02}", hour.parse::<u8>().ok()?);
    match days {
        "*" => Some(format!("Daily at {time}")),
        "1-5" => Some(format!("Weekdays at {time}")),
        day => {
            let day = WEEKDAYS.get(day.parse::<usize>().ok()?)?;
            Some(format!("Weekly on {day} at {time}"))
        }
    }
}

/// The editor for a schedule written by the page; another expression opens as custom cron.
fn editor_for(row: &Row) -> Editor {
    let mut editor = Editor {
        replaces: Some(row.schedule.id),
        name: row.schedule.name.clone(),
        prompt: row.schedule.prompt.clone(),
        provider: row.provider,
        workspace: row.workspace.clone(),
        preset: Preset::Custom,
        hour: 9,
        minute: 0,
        weekday: 1,
        cron: row.schedule.schedule.clone().unwrap_or_default(),
    };
    if let Some(seconds) = row.schedule.every_seconds {
        // An interval of the old page: hourly ones stay hourly, the rest daily.
        editor.preset = if seconds <= 3600 {
            Preset::Hourly
        } else {
            Preset::Daily
        };
        return editor;
    }
    let fields: Vec<&str> = editor.cron.split_whitespace().collect();
    if let [minute, hour, "*", "*", days] = fields[..]
        && let Ok(minute) = minute.parse()
    {
        editor.minute = minute;
        match (hour.parse(), days) {
            (Err(_), "*") if hour == "*" => editor.preset = Preset::Hourly,
            (Ok(hour), "*") => (editor.hour, editor.preset) = (hour, Preset::Daily),
            (Ok(hour), "1-5") => (editor.hour, editor.preset) = (hour, Preset::Weekdays),
            (Ok(hour), day) => {
                if let Some(day) = day.parse::<u8>().ok().filter(|d| *d < 7) {
                    (editor.hour, editor.weekday, editor.preset) = (hour, day, Preset::Weekly);
                }
            }
            _ => {}
        }
    }
    editor
}

/// Orca's word for how a run went.
fn run_state(task: &Task) -> &'static str {
    match task.state.as_str() {
        "running" | "queued" => "Running",
        "completed" => "Succeeded",
        "failed" | "error" => "Failed",
        "canceled" | "cancelled" | "interrupted" | "stopped" => "Interrupted",
        _ if task.error.is_some() => "Failed",
        _ => "Done",
    }
}

/// The workspace's Automations bot for `provider`, made the first time it is needed.
fn bot_for(chats: &Chats, workspace: &Path, provider: Provider) -> io::Result<Uuid> {
    let here = workspace.canonicalize()?;
    if let Some(bot) = chats
        .bots()?
        .into_iter()
        .find(|b| b.cwd == here && b.provider == provider && b.role.name == BOT)
    {
        return Ok(bot.id);
    }
    let role = Role {
        name: BOT.to_owned(),
        purpose: "Runs this workspace's automations.".to_owned(),
        watches: None,
        does: None,
        reports: None,
    };
    chats.register_bot(&here, provider, role)
}

/// Every workspace's automations, with their runs.
fn read(chats: &Chats) -> io::Result<Vec<Row>> {
    let bots: Vec<_> = chats
        .bots()?
        .into_iter()
        .filter(|b| b.role.name == BOT)
        .collect();
    let mut rows = vec![];
    for schedule in chats.schedules(None)? {
        let Some(bot) = bots.iter().find(|b| b.id == schedule.bot) else {
            continue;
        };
        let runs = chats
            .work(bot.id, 50)?
            .into_iter()
            .filter(|task| task.schedule == Some(schedule.id))
            .collect();
        rows.push(Row {
            schedule,
            workspace: bot.cwd.clone(),
            provider: bot.provider,
            runs,
        });
    }
    Ok(rows)
}

fn place(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// What a row of the page asked for.
enum Ask {
    Toggle(Uuid, bool),
    Delete(Uuid, String),
    RunNow(Uuid, String),
    OpenRun(PathBuf, Uuid),
}

impl Desktop {
    pub(crate) fn automations_page(&mut self, ui: &mut Ui, workspace: &Path) {
        let p = theme::palette(ui.ctx());
        let chats = match self.sessions.chats() {
            Ok(chats) => chats,
            Err(e) => {
                controls::empty_state(ui, &e.to_string());
                return;
            }
        };
        // The agents a new automation may use: those installed.
        let mut providers: Vec<Provider> = vec![];
        for agent in &self.installed_agents {
            if let Some(provider) = crate::chat::provider_of(agent.id)
                && !providers.contains(&provider)
            {
                providers.push(provider);
            }
        }
        // The workspaces an automation may run in.
        let mut places: Vec<PathBuf> = self
            .listings
            .values()
            .flat_map(|l| l.workspaces.iter().map(|w| w.path.clone()))
            .collect();
        if !places.iter().any(|w| w == workspace) {
            places.insert(0, workspace.to_owned());
        }
        let page = &mut self.automations;
        let mut refresh = false;
        let mut asked = None;
        let mut new_from = None::<Option<usize>>;
        let mut edit = None;
        controls::toolbar(ui, p.card, |ui| {
            ui.label(RichText::new("Automations").size(14.0).color(p.foreground));
            let count = page.listed.as_ref().map_or(0, |(_, rows)| rows.len());
            ui.label(
                RichText::new(count.to_string())
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            ui.add_space(8.0);
            // Orca's tabs.
            for (view, label) in [(View::Automations, "Automations"), (View::Runs, "Runs")] {
                if ui.selectable_label(page.view == view, label).clicked() {
                    page.view = view;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if controls::primary_button(ui, true, "New automation").clicked() {
                    new_from = Some(None);
                }
                refresh = controls::small_icon_button(ui, crate::icons::Icon::Refresh, "Refresh")
                    .clicked();
            });
        });
        if refresh
            || page
                .listed
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(5))
        {
            match read(&chats) {
                Ok(rows) => page.listed = Some((Instant::now(), rows)),
                Err(e) => page.error = Some(e.to_string()),
            }
            ui.ctx().request_repaint_after(Duration::from_secs(5));
        }
        if let Some(error) = &page.error {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 8))
                .show(ui, |ui| ui.colored_label(p.destructive, error));
        }
        let rows = page.listed.as_ref().map_or(&[][..], |(_, rows)| &rows[..]);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        // Orca's detail pane, for the automation chosen.
        if let Some(row) = page
            .selected
            .and_then(|id| rows.iter().find(|r| r.schedule.id == id))
        {
            egui::SidePanel::right("automation-detail")
                .default_width(320.0)
                .frame(egui::Frame::new().fill(p.card).inner_margin(16))
                .show_inside(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&row.schedule.name).size(15.0).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if controls::small_icon_button(ui, crate::icons::Icon::Close, "Close")
                                .clicked()
                            {
                                page.selected = None;
                            }
                            if ui.small_button("Edit").clicked() {
                                edit = Some(row.schedule.id);
                            }
                        });
                    });
                    let detail = |ui: &mut Ui, title: &str, value: String| {
                        ui.label(RichText::new(title).size(11.5).color(p.muted_foreground));
                        ui.label(RichText::new(value).size(13.0));
                        ui.add_space(4.0);
                    };
                    detail(ui, "Schedule", cadence(&row.schedule));
                    detail(ui, "Workspace", place(&row.workspace));
                    detail(ui, "Agent", format!("{:?}", row.provider));
                    let next = if row.schedule.enabled {
                        format!(
                            "in {}",
                            crate::chat::ago(0, row.schedule.next_ms.saturating_sub(now))
                        )
                    } else {
                        "Paused".to_owned()
                    };
                    detail(ui, "Next run", next);
                    ui.label(RichText::new("Prompt").size(11.5).color(p.muted_foreground));
                    ui.label(RichText::new(&row.schedule.prompt).size(12.5));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Recent runs").size(12.0).strong());
                    if row.runs.is_empty() {
                        ui.label(RichText::new("No runs yet.").weak());
                    }
                    for task in row.runs.iter().take(10) {
                        let line = format!(
                            "{} · {}",
                            run_state(task),
                            crate::chat::ago(task.created_ms, now)
                        );
                        if ui.link(line).clicked() {
                            asked = Some(Ask::OpenRun(row.workspace.clone(), task.chat));
                        }
                    }
                });
        }
        egui::ScrollArea::vertical()
            .id_salt("automations")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(24, 16))
                    .show(ui, |ui| match page.view {
                        View::Automations => {
                            if rows.is_empty() {
                                // Orca's Start from a template.
                                ui.label(
                                    RichText::new("Start from a template").size(15.0).strong(),
                                );
                                ui.label(
                                    RichText::new(
                                        "Automations run a prompt in a workspace on a schedule.",
                                    )
                                    .color(p.muted_foreground),
                                );
                                ui.add_space(8.0);
                                for (index, (name, about, ..)) in TEMPLATES.iter().enumerate() {
                                    let card = egui::Frame::new()
                                        .stroke((1.0, p.border))
                                        .corner_radius(8)
                                        .inner_margin(12)
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width().min(520.0));
                                            ui.label(RichText::new(*name).size(13.5).strong());
                                            ui.label(
                                                RichText::new(*about)
                                                    .size(12.5)
                                                    .color(p.muted_foreground),
                                            );
                                        })
                                        .response
                                        .interact(egui::Sense::click());
                                    if card.on_hover_text("Create from this template").clicked() {
                                        new_from = Some(Some(index));
                                    }
                                    ui.add_space(6.0);
                                }
                                return;
                            }
                            // Orca's search and filters.
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut page.search)
                                        .hint_text("Search automations")
                                        .desired_width(240.0),
                                );
                                for (filter, label) in [
                                    (Filter::All, "All"),
                                    (Filter::Active, "Active"),
                                    (Filter::Paused, "Paused"),
                                ] {
                                    if ui.selectable_label(page.filter == filter, label).clicked() {
                                        page.filter = filter;
                                    }
                                }
                            });
                            ui.add_space(8.0);
                            let wanted = page.search.trim().to_lowercase();
                            let mut shown: Vec<&Row> = rows
                                .iter()
                                .filter(|r| match page.filter {
                                    Filter::All => true,
                                    Filter::Active => r.schedule.enabled,
                                    Filter::Paused => !r.schedule.enabled,
                                })
                                .filter(|r| {
                                    wanted.is_empty()
                                        || r.schedule.name.to_lowercase().contains(&wanted)
                                        || r.schedule.prompt.to_lowercase().contains(&wanted)
                                })
                                .collect();
                            match page.sort {
                                Sort::Name => shown.sort_by_key(|r| r.schedule.name.to_lowercase()),
                                Sort::Next => {
                                    shown.sort_by_key(|r| (!r.schedule.enabled, r.schedule.next_ms))
                                }
                                Sort::LastRun => shown.sort_by_key(|r| {
                                    std::cmp::Reverse(r.runs.first().map_or(0, |t| t.created_ms))
                                }),
                            }
                            // Grouped by workspace, as Orca groups by where they run.
                            shown.sort_by_key(|r| place(&r.workspace));
                            if shown.is_empty() {
                                controls::empty_state(ui, "No automations match.");
                            }
                            egui::Grid::new("automation-table")
                                .num_columns(5)
                                .spacing([24.0, 8.0])
                                .striped(true)
                                .show(ui, |ui| {
                                    for (sort, label) in [
                                        (Some(Sort::Name), "Name"),
                                        (None, "Schedule"),
                                        (None, "Agent"),
                                        (Some(Sort::LastRun), "Last run"),
                                        (Some(Sort::Next), "Next run"),
                                    ] {
                                        let text = RichText::new(label)
                                            .size(12.0)
                                            .color(p.muted_foreground);
                                        match sort {
                                            Some(sort) => {
                                                let arrow =
                                                    if page.sort == sort { " ↓" } else { "" };
                                                let text = RichText::new(format!("{label}{arrow}"))
                                                    .size(12.0)
                                                    .color(p.muted_foreground);
                                                if ui
                                                    .add(
                                                        egui::Label::new(text)
                                                            .sense(egui::Sense::click()),
                                                    )
                                                    .clicked()
                                                {
                                                    page.sort = sort;
                                                }
                                            }
                                            None => {
                                                ui.label(text);
                                            }
                                        }
                                    }
                                    ui.end_row();
                                    let mut group = None;
                                    for row in shown {
                                        let here = place(&row.workspace);
                                        if group.as_ref() != Some(&here) {
                                            ui.label(
                                                RichText::new(&here)
                                                    .size(11.5)
                                                    .strong()
                                                    .color(p.muted_foreground),
                                            );
                                            ui.end_row();
                                            group = Some(here);
                                        }
                                        let name = ui.add(
                                            egui::Label::new(
                                                RichText::new(&row.schedule.name).size(13.5),
                                            )
                                            .sense(egui::Sense::click()),
                                        );
                                        if name.clicked() {
                                            page.selected = Some(row.schedule.id);
                                        }
                                        // Orca's row menu.
                                        name.context_menu(|ui| {
                                            if ui.button("Run now").clicked() {
                                                asked = Some(Ask::RunNow(
                                                    row.schedule.bot,
                                                    row.schedule.name.clone(),
                                                ));
                                                ui.close();
                                            }
                                            if ui.button("Edit").clicked() {
                                                edit = Some(row.schedule.id);
                                                ui.close();
                                            }
                                            let toggle = if row.schedule.enabled {
                                                "Pause"
                                            } else {
                                                "Resume"
                                            };
                                            if ui.button(toggle).clicked() {
                                                asked = Some(Ask::Toggle(
                                                    row.schedule.id,
                                                    !row.schedule.enabled,
                                                ));
                                                ui.close();
                                            }
                                            if ui.button("Copy prompt").clicked() {
                                                crate::toast::copy(
                                                    ui.ctx(),
                                                    row.schedule.prompt.clone(),
                                                    "prompt",
                                                );
                                                ui.close();
                                            }
                                            ui.separator();
                                            if ui.button("Delete").clicked() {
                                                asked = Some(Ask::Delete(
                                                    row.schedule.id,
                                                    row.schedule.name.clone(),
                                                ));
                                                ui.close();
                                            }
                                        });
                                        ui.label(RichText::new(cadence(&row.schedule)).size(12.5));
                                        ui.label(
                                            RichText::new(format!("{:?}", row.provider)).size(12.5),
                                        );
                                        match row.runs.first() {
                                            Some(task) => {
                                                let last = format!(
                                                    "{} · {}",
                                                    run_state(task),
                                                    crate::chat::ago(task.created_ms, now)
                                                );
                                                if ui.link(last).clicked() {
                                                    asked = Some(Ask::OpenRun(
                                                        row.workspace.clone(),
                                                        task.chat,
                                                    ));
                                                }
                                            }
                                            None => {
                                                ui.label(
                                                    RichText::new("Never ran").size(12.5).weak(),
                                                );
                                            }
                                        }
                                        let next = if row.schedule.enabled {
                                            format!(
                                                "in {}",
                                                crate::chat::ago(
                                                    0,
                                                    row.schedule.next_ms.saturating_sub(now)
                                                )
                                            )
                                        } else {
                                            "Paused".to_owned()
                                        };
                                        ui.label(
                                            RichText::new(next)
                                                .size(12.5)
                                                .color(p.muted_foreground),
                                        );
                                        ui.end_row();
                                    }
                                });
                        }
                        View::Runs => {
                            // Orca's runs across automations, newest first.
                            let mut runs: Vec<(&Row, &Task)> = rows
                                .iter()
                                .flat_map(|row| row.runs.iter().map(move |task| (row, task)))
                                .collect();
                            runs.sort_by_key(|(_, task)| std::cmp::Reverse(task.created_ms));
                            if runs.is_empty() {
                                controls::empty_state(ui, "No runs yet.");
                            }
                            egui::Grid::new("automation-runs")
                                .num_columns(4)
                                .spacing([24.0, 8.0])
                                .striped(true)
                                .show(ui, |ui| {
                                    for label in ["Automation", "Status", "Started", "Workspace"] {
                                        ui.label(
                                            RichText::new(label)
                                                .size(12.0)
                                                .color(p.muted_foreground),
                                        );
                                    }
                                    ui.end_row();
                                    for (row, task) in runs.into_iter().take(200) {
                                        if ui.link(&row.schedule.name).clicked() {
                                            asked = Some(Ask::OpenRun(
                                                row.workspace.clone(),
                                                task.chat,
                                            ));
                                        }
                                        let state = run_state(task);
                                        let ink = match state {
                                            "Failed" => p.destructive,
                                            "Running" => p.status_warning,
                                            _ => p.foreground,
                                        };
                                        ui.label(RichText::new(state).size(12.5).color(ink))
                                            .on_hover_text(task.error.clone().unwrap_or_default());
                                        ui.label(
                                            RichText::new(crate::chat::ago(task.created_ms, now))
                                                .size(12.5),
                                        );
                                        ui.label(
                                            RichText::new(place(&row.workspace))
                                                .size(12.5)
                                                .color(p.muted_foreground),
                                        );
                                        ui.end_row();
                                    }
                                });
                        }
                    });
            });
        // The dialog, opened new, from a template, or on an automation to change.
        if let Some(template) = new_from {
            let provider = providers.first().copied().unwrap_or(Provider::Claude);
            let mut editor = Editor {
                replaces: None,
                name: String::new(),
                prompt: String::new(),
                provider,
                workspace: workspace.to_owned(),
                preset: Preset::Daily,
                hour: 9,
                minute: 0,
                weekday: 1,
                cron: "0 9 * * *".to_owned(),
            };
            if let Some((name, _, prompt, preset, (hour, minute))) =
                template.and_then(|i| TEMPLATES.get(i))
            {
                (editor.name, editor.prompt) = ((*name).to_owned(), (*prompt).to_owned());
                (editor.preset, editor.hour, editor.minute) = (*preset, *hour, *minute);
            }
            page.editor = Some(editor);
        }
        if let Some(id) = edit
            && let Some(row) = rows.iter().find(|r| r.schedule.id == id)
        {
            page.editor = Some(editor_for(row));
        }
        let mut saved = None;
        if let Some(editor) = &mut page.editor {
            let mut close = false;
            egui::Modal::new(egui::Id::new("automation-editor")).show(ui.ctx(), |ui| {
                ui.set_width(520.0);
                let title = if editor.replaces.is_some() {
                    "Edit automation"
                } else {
                    "New automation"
                };
                ui.label(RichText::new(title).size(16.0).strong());
                ui.add_space(6.0);
                ui.add(
                    egui::TextEdit::singleline(&mut editor.name)
                        .hint_text("Name")
                        .desired_width(f32::INFINITY),
                );
                ui.label(
                    RichText::new("What should it do?")
                        .size(12.0)
                        .color(p.muted_foreground),
                );
                ui.add(
                    egui::TextEdit::multiline(&mut editor.prompt)
                        .hint_text("Prompt")
                        .desired_rows(5)
                        .desired_width(f32::INFINITY),
                );
                egui::Grid::new("automation-editor-fields")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Agent");
                        egui::ComboBox::from_id_salt("automation-agent")
                            .selected_text(format!("{:?}", editor.provider))
                            .show_ui(ui, |ui| {
                                for provider in &providers {
                                    ui.selectable_value(
                                        &mut editor.provider,
                                        *provider,
                                        format!("{provider:?}"),
                                    );
                                }
                            });
                        ui.end_row();
                        ui.label("Workspace");
                        egui::ComboBox::from_id_salt("automation-workspace")
                            .selected_text(place(&editor.workspace))
                            .show_ui(ui, |ui| {
                                for path in &places {
                                    ui.selectable_value(
                                        &mut editor.workspace,
                                        path.clone(),
                                        place(path),
                                    )
                                    .on_hover_text(path.display().to_string());
                                }
                            });
                        ui.end_row();
                        ui.label("Schedule");
                        egui::ComboBox::from_id_salt("automation-preset")
                            .selected_text(
                                PRESETS
                                    .iter()
                                    .find(|(p, _)| *p == editor.preset)
                                    .map_or("", |(_, l)| l),
                            )
                            .show_ui(ui, |ui| {
                                for (preset, label) in PRESETS {
                                    ui.selectable_value(&mut editor.preset, preset, label);
                                }
                            });
                        ui.end_row();
                        match editor.preset {
                            Preset::Custom => {
                                ui.label("Cron");
                                ui.add(
                                    egui::TextEdit::singleline(&mut editor.cron)
                                        .hint_text("0 9 * * 1-5"),
                                );
                                ui.end_row();
                            }
                            Preset::Hourly => {
                                ui.label("Minute");
                                ui.add(egui::DragValue::new(&mut editor.minute).range(0..=59));
                                ui.end_row();
                            }
                            _ => {
                                if editor.preset == Preset::Weekly {
                                    ui.label("Day");
                                    egui::ComboBox::from_id_salt("automation-weekday")
                                        .selected_text(WEEKDAYS[usize::from(editor.weekday)])
                                        .show_ui(ui, |ui| {
                                            for (index, day) in WEEKDAYS.iter().enumerate() {
                                                ui.selectable_value(
                                                    &mut editor.weekday,
                                                    index as u8,
                                                    *day,
                                                );
                                            }
                                        });
                                    ui.end_row();
                                }
                                ui.label("Time");
                                ui.horizontal(|ui| {
                                    ui.add(egui::DragValue::new(&mut editor.hour).range(0..=23));
                                    ui.label(":");
                                    ui.add(egui::DragValue::new(&mut editor.minute).range(0..=59));
                                });
                                ui.end_row();
                            }
                        }
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let ready = !editor.name.trim().is_empty()
                        && !editor.prompt.trim().is_empty()
                        && !editor.expression().is_empty()
                        && !providers.is_empty();
                    let label = if editor.replaces.is_some() {
                        "Save Changes"
                    } else {
                        "Create"
                    };
                    if controls::primary_button(ui, ready, label).clicked() {
                        saved = Some((
                            editor.replaces,
                            editor.name.trim().to_owned(),
                            editor.prompt.clone(),
                            editor.provider,
                            editor.workspace.clone(),
                            editor.expression(),
                        ));
                    }
                    if controls::ghost_button(ui, true, "Cancel").clicked() {
                        close = true;
                    }
                });
            });
            if close {
                page.editor = None;
            }
        }
        // An edit keeps the automation as it was, paused or not.
        let enabled = saved
            .as_ref()
            .and_then(|s| s.0)
            .and_then(|id| rows.iter().find(|r| r.schedule.id == id))
            .is_none_or(|r| r.schedule.enabled);
        // Orca asks before an automation goes, unless told not to.
        let mut delete = None;
        let mut toggle = None;
        let mut run_now = None;
        let mut open_run = None;
        match asked {
            Some(Ask::Delete(id, name)) => {
                if self
                    .settings
                    .skipped_confirmations
                    .iter()
                    .any(|k| k == DELETE_KEY)
                {
                    delete = Some(id);
                } else {
                    page.deleting = Some((id, name));
                }
            }
            Some(Ask::Toggle(id, enabled)) => toggle = Some((id, enabled)),
            Some(Ask::RunNow(bot, name)) => run_now = Some((bot, name)),
            Some(Ask::OpenRun(place, chat)) => open_run = Some((place, chat)),
            None => {}
        }
        if let Some((id, name)) = page.deleting.clone() {
            let body = format!("“{name}” stops running. The chats it started stay.");
            match controls::confirm(ui.ctx(), DELETE_KEY, "Delete automation?", &body, "Delete") {
                Some(controls::Answer::Confirm { remember }) => {
                    if remember {
                        self.settings
                            .skipped_confirmations
                            .push(DELETE_KEY.to_owned());
                    }
                    delete = Some(id);
                    page.deleting = None;
                }
                Some(controls::Answer::Cancel) => page.deleting = None,
                None => {}
            }
        }
        let changed = saved.is_some() || toggle.is_some() || delete.is_some() || run_now.is_some();
        let result = (|| -> io::Result<()> {
            if let Some((replaces, name, prompt, provider, place, expression)) = saved {
                let bot = bot_for(&chats, &place, provider)?;
                chats.save_prompt(bot, &name, &prompt)?;
                // The new one is made before the old one goes: a refused cadence loses nothing.
                chats.schedule_calendar(bot, &name, &expression, None, enabled)?;
                if let Some(old) = replaces {
                    chats.delete_schedule(old)?;
                }
                page.editor = None;
            }
            if let Some((id, enabled)) = toggle {
                chats.set_schedule_enabled(id, enabled)?;
            }
            if let Some(id) = delete {
                chats.delete_schedule(id)?;
                if page.selected == Some(id) {
                    page.selected = None;
                }
            }
            // Orca's Run now: the saved prompt runs at once, as a scheduled run would.
            if let Some((bot, name)) = run_now {
                let worker = std::env::current_exe()?;
                chats.run_task(bot, &name, true, &worker)?;
            }
            Ok(())
        })();
        if changed {
            page.listed = None;
            page.error = result.err().map(|e| e.to_string());
        }
        if let Some((place, chat)) = open_run {
            self.chat_panes.entry(place.clone()).or_default().open(chat);
            self.benches
                .entry(place.clone())
                .or_default()
                .reveal(crate::tabs::Tab::Chat);
            self.page = crate::Page::Workbench;
            self.next = Some(crate::navigation::Navigation::Workspace(place));
        }
    }

    /// Reads the automations again on the next frame.
    #[cfg(all(test, unix))]
    pub(crate) fn automations_refresh(&mut self) {
        self.automations.listed = None;
    }

    /// What the page last failed with.
    #[cfg(all(test, unix))]
    pub(crate) fn automations_error(&self) -> Option<&str> {
        self.automations.error.as_deref()
    }

    /// Starts the automations that are due, about every half minute, while the app runs.
    pub(crate) fn dispatch_automations(&mut self, ctx: &egui::Context) {
        // A test's worker would be the test binary: nothing is ever dispatched there.
        if cfg!(test) {
            return;
        }
        if let Some(job) = &self.dispatching
            && let Some(result) = job.poll()
        {
            self.dispatching = None;
            if let Err(e) = result {
                self.error = Some(format!("Automations: {e}"));
            }
        }
        if self.dispatching.is_some()
            || self
                .dispatched_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(30))
        {
            return;
        }
        self.dispatched_at = Some(Instant::now());
        let sessions = self.sessions.clone();
        self.dispatching = Some(crate::job::Job::start(ctx, move || {
            let worker = std::env::current_exe()?;
            sessions.chats()?.dispatch_due(&worker).map(drop)
        }));
        ctx.request_repaint_after(Duration::from_secs(30));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule(every: Option<u64>, expression: Option<&str>) -> Schedule {
        Schedule {
            id: Uuid::new_v4(),
            bot: Uuid::new_v4(),
            name: String::new(),
            prompt: String::new(),
            every_seconds: every,
            schedule: expression.map(str::to_owned),
            timezone: None,
            next_ms: 0,
            enabled: true,
            last_chat: None,
        }
    }

    #[test]
    fn a_cadence_reads_as_orca_writes_it() {
        let every = |seconds| schedule(Some(seconds), None);
        assert_eq!(cadence(&every(3600)), "Every hour");
        assert_eq!(cadence(&every(3 * 86_400)), "Every 3 days");
        assert_eq!(cadence(&every(90)), "Every 90 seconds");
        assert_eq!(cadence(&every(1_209_600)), "Every 2 weeks");
        let at = |cron| cadence(&schedule(None, Some(cron)));
        assert_eq!(at("15 * * * *"), "Hourly at :15");
        assert_eq!(at("30 16 * * *"), "Daily at 16:30");
        assert_eq!(at("0 9 * * 1-5"), "Weekdays at 09:00");
        assert_eq!(at("0 14 * * 1"), "Weekly on Monday at 14:00");
        assert_eq!(at("*/5 * * * *"), "*/5 * * * *");
    }

    #[test]
    fn an_automation_opens_in_the_editor_with_its_cadence() {
        let row = |cron: &str| Row {
            schedule: schedule(None, Some(cron)),
            workspace: PathBuf::from("/w"),
            provider: Provider::Codex,
            runs: vec![],
        };
        for cron in [
            "15 * * * *",
            "30 16 * * *",
            "0 9 * * 1-5",
            "0 14 * * 5",
            "*/5 * * * *",
        ] {
            assert_eq!(editor_for(&row(cron)).expression(), cron);
        }
        assert!(editor_for(&row("0 14 * * 5")).preset == Preset::Weekly);
    }
}
