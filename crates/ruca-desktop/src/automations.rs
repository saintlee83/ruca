//! The Automations page: prompts an agent runs in a workspace on a schedule, as Orca's.
//!
//! Workspace targets use a private helper. A personal bot retains its own
//! workspace, provider and role. Runs always open in their original folder.

mod editor;
mod news;
#[cfg(test)]
mod proposed_tests;
mod runs;
mod setup;
use editor::{Editor, editor_for};

use crate::Desktop;
use crate::chat::hidden::reveal;
use crate::controls;
use crate::settings::worktree_base::short;
use crate::theme;
use eframe::egui::{self, Margin, RichText, Ui};
use regex::{Captures, Regex};
use ruca_sessions::Uuid;
use ruca_sessions::chat::schedule::{
    Pause, PauseReason, Proposed, Run, Schedule, Trouble, WaitingRun, local::BotTarget,
};
use ruca_sessions::chat::{Chats, Provider};
use ruca_workspace::simplified_path;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// How often due automations are looked for.
const PASS_EVERY: Duration = Duration::from_secs(30);

/// Old profiles can list this key. Deletion always requires a fresh confirmation.
pub(crate) const DELETE_KEY: &str = "delete-automation";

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
    Interval,
}

const PRESETS: [(Preset, &str); 6] = [
    (Preset::Hourly, "Hourly"),
    (Preset::Daily, "Daily"),
    (Preset::Weekdays, "Weekdays"),
    (Preset::Weekly, "Weekly"),
    (Preset::Custom, "Custom cron"),
    (Preset::Interval, "Fixed interval"),
];

/// Orca's templates: name, what it is for, the prompt, its cadence and time, and its grace.
type Template = (
    &'static str,
    &'static str,
    &'static str,
    Preset,
    (u8, u8),
    u32,
);

const TEMPLATES: [Template; 4] = [
    (
        "Weekday repo audit",
        "Check dependencies, failing tests, and risky open changes each weekday.",
        "Review the repository health. Check dependency updates, failing tests, lint/typecheck status, and risky open changes. Summarize findings and suggest the next action.",
        Preset::Weekdays,
        (9, 0),
        720,
    ),
    (
        "Release readiness review",
        "Prepare a weekly release risk summary from the current project state.",
        "Prepare a release readiness summary. Look for blockers, unmerged risky changes, missing validation, and documentation gaps. End with a concise release/no-release recommendation.",
        Preset::Weekly,
        (14, 0),
        1440,
    ),
    (
        "Daily change review",
        "Scan recent work and call out correctness, UX, and test coverage risks.",
        "Review recent changes in this workspace. Focus on correctness risks, UX regressions, missing tests, and follow-up tasks. Keep the report short and actionable.",
        Preset::Daily,
        (16, 30),
        180,
    ),
    (
        "Hourly maintenance check",
        "Look for stuck work, stale generated files, and failed local validation.",
        "Check for stuck work, stale generated files, failing validation, and anything that needs human attention. Report only actionable issues.",
        Preset::Hourly,
        (0, 15),
        30,
    ),
];

/// One automation as the page lists it: its schedule, where it runs, with which agent, and
/// its runs, newest first.
struct Row {
    schedule: Schedule,
    workspace: PathBuf,
    provider: Provider,
    bot: Option<BotTarget>,
    /// The bot, or the helper of the workspace, as it was when this was read.
    target: BotTarget,
    /// Its slots wait until the bot is resumed.
    bot_paused: bool,
    /// Its agent is not signed in, so nothing starts for now.
    signed_out: bool,
    runs: Vec<Run>,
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

impl Automations {
    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        if let Some(editor) = &self.editor {
            editor.unsent(places);
        }
    }
}

#[derive(Default)]
pub(crate) struct Automations {
    /// Every workspace's automations as last read.
    listed: Option<Vec<Row>>,
    /// The read under way, and when the last one began. None makes the page read again now, and
    /// leave out what one that began before that finds.
    reading: Option<crate::job::Job<Listing>>,
    read_at: Option<Instant>,
    /// The user asked for that read.
    refreshed: bool,
    /// Why the last read failed. The next one that does not takes it away.
    read_error: Option<String>,
    /// The create or edit dialog.
    editor: Option<Editor>,
    error: Option<String>,
    /// What the last pass said of one that is due and cannot be read.
    unread: Option<String>,
    /// Why the scheduler starts nothing by itself, for as long as nobody resumes it.
    paused: Option<PauseReason>,
    /// The confirmed operation is conditional on the exact reviewed row.
    deleting: Option<Schedule>,
    files: crate::chat::attachments::Copies,
    /// Runs started by hand. A new run creates its worktree first.
    starting: Vec<crate::job::Job<()>>,
    /// The terminals that already waited for the user at the last pass.
    waiting: Option<std::collections::HashSet<Uuid>>,
    news: news::News,
    bots: Vec<BotTarget>,
    requested_bot: Option<Uuid>,
    view: View,
    dashboard: runs::Dashboard,
    filter: Filter,
    sort: Sort,
    search: String,
    /// The automation whose details show beside the list.
    selected: Option<Uuid>,
    /// What the user began to read of one that waits to be switched on. The list is read again
    /// meanwhile, and only this text may be switched on.
    began: Option<(Schedule, BotTarget)>,
}

/// What one pass over the due automations did.
pub(crate) struct Pass {
    started: bool,
    /// A precheck or a setup script still decides whether its run goes on.
    checking: bool,
    waiting: Vec<WaitingRun>,
    paused: Option<Pause>,
    troubles: Vec<Trouble>,
    /// Why an automation that is due cannot be read.
    unread: Option<String>,
}

/// Agents of terminal runs get the folder trust any agent gets in Ruca's terminals, no more.
#[cfg(unix)]
fn trust_run_folders(chats: &mut Chats, trust: Option<(ruca_workspace::Store, egui::Context)>) {
    if let Some((store, ctx)) = trust {
        chats.before_terminal_runs(move |cwd, argv| {
            crate::agent_hooks::trust::before_start(&ctx, store.clone(), cwd, cwd, argv);
        });
    }
}

fn grace_words(minutes: Option<u32>) -> String {
    match minutes {
        None => "No limit".into(),
        Some(0) => "No grace".into(),
        Some(60) => "1 hour".into(),
        Some(minutes) if minutes < 60 => format!("{minutes} minutes"),
        Some(minutes) => format!("{} hours", minutes as f32 / 60.),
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

type Listing = (Vec<Row>, Vec<BotTarget>, Option<Pause>);

/// Read by schedule ID, including claims made before a change of target.
/// The bot's other manual chats cannot crowd a run out of its own history.
fn read(chats: &Chats) -> io::Result<Listing> {
    let all = chats.bots()?;
    let paused: Vec<_> = all.iter().filter(|b| b.paused).map(|b| b.id).collect();
    let bots = all
        .iter()
        .map(BotTarget::capture)
        .collect::<io::Result<Vec<_>>>()?;
    let signed_out = chats.signed_out_agents()?;
    let mut rows = Vec::new();
    for schedule in chats.schedules(None)? {
        let Some(bot) = bots.iter().find(|b| b.id == schedule.bot) else {
            continue;
        };
        let runs = chats.schedule_history(schedule.id, runs::PER_SCHEDULE)?;
        rows.push(Row {
            schedule,
            workspace: bot.cwd.clone(),
            provider: bot.provider,
            bot: (!bot.is_workspace_helper()).then(|| bot.clone()),
            target: bot.clone(),
            bot_paused: paused.contains(&bot.id),
            signed_out: signed_out.contains(&bot.provider),
            runs,
        });
    }
    Ok((rows, bots, chats.scheduler_status()?))
}

/// What the page says while no automation starts, for schedules of every workspace.
fn paused_notice(reason: PauseReason) -> &'static str {
    match reason {
        PauseReason::Operator => "Automations are paused, so none starts by itself.",
        PauseReason::UncleanHostDeath => {
            "Ruca ended unexpectedly while it started an automation, so none starts by itself now. Look at the last run, then resume."
        }
        PauseReason::Pressure => {
            "An automation’s agent started very many processes, so no automation starts by itself now. Look at the last run, then resume."
        }
    }
}

/// Exactly what a personal bot lends a terminal run. Review happens both
/// in the editor and after a command changed the schedule's options.
fn bot_terminal_preview(ui: &mut Ui, bot: &BotTarget, prompt: &str) -> bool {
    let p = theme::palette(ui.ctx());
    ui.colored_label(p.status_warning, "Other programs may see the role and prompt in process arguments. Terminal runs use the agent’s own tools. Choose Chat to include bot memory, tools and skills.");
    match bot.terminal_prompt(prompt) {
        Ok(message) => {
            ui.label("Terminal message");
            ui.add(egui::Label::new(RichText::new(whole(&message)).monospace()).wrap());
            true
        }
        Err(error) => {
            ui.colored_label(p.destructive, error.to_string());
            false
        }
    }
}

/// Why an automation is off that the command line made or changed.
fn proposal(proposed: Proposed) -> &'static str {
    match proposed {
        Proposed::Created => "Created from the command line, not switched on yet.",
        Proposed::Changed => "Changed from the command line, not switched on since.",
    }
}

/// `raw` as it has to be read before the switch: hidden characters as codes, and no gap that
/// moves the rest out of view.
fn whole(raw: &str) -> String {
    static GAP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\s\x{2800}]{4,}").expect("a valid pattern"));
    GAP.replace_all(&reveal(raw), |gap: &Captures| {
        let gap = &gap[0];
        let (lines, blanks) = (gap.matches('\n').count(), gap.chars().count());
        match gap.rsplit_once('\n') {
            Some((_, indent)) if lines > 3 && indent.chars().count() < 60 => {
                format!("\n⟨{} empty lines⟩\n{indent}", lines - 1)
            }
            _ if lines > 3 || blanks >= 60 => format!("\n⟨{blanks} blank characters⟩\n"),
            _ => gap.to_owned(),
        }
    })
    .into_owned()
}

fn place(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// What a row of the page asked for.
enum Ask {
    Toggle(Schedule),
    /// The user read what the command line wrote, for this bot.
    SwitchOn(Schedule, BotTarget),
    Delete(Schedule),
    RunNow(Schedule),
    Inspect(runs::Key),
    History(Uuid),
    Automation(Uuid),
    /// Ends the setup script of this run, whose agent then does not start.
    StopSetup(Uuid),
    /// The run's folder, its chat and the bot that ran it.
    /// Its folder, chat, bot and, when it works in one, its terminal.
    OpenRun(PathBuf, Uuid, Uuid, Option<Uuid>),
}

fn name_and_menu(
    ui: &mut Ui,
    row: &Row,
    selected: &mut Option<Uuid>,
    edit: &mut Option<Uuid>,
    asked: &mut Option<Ask>,
) {
    let shown = reveal(&row.schedule.name);
    let name = ui.add(
        egui::Label::new(RichText::new(&shown).size(13.5))
            .sense(egui::Sense::click())
            .truncate(),
    );
    let name = name.on_hover_text(&shown);
    controls::name_button(&name, &shown, "Show details");
    if name.clicked() {
        *selected = Some(row.schedule.id);
    }
    // Orca's row menu.
    name.context_menu(|ui| {
        if ui
            .add_enabled(
                row.schedule.enabled && !row.schedule.files_need_review,
                egui::Button::new("Run now"),
            )
            .on_disabled_hover_text(match row.schedule.proposed {
                _ if row.schedule.files_need_review => {
                    "Edit the automation and review its saved files first."
                }
                Some(_) => "Read what it runs and switch it on before running it.",
                None => "Resume the automation before running it.",
            })
            .clicked()
        {
            *asked = Some(Ask::RunNow(row.schedule.clone()));
            ui.close();
        }
        if ui.button("View runs").clicked() {
            *asked = Some(Ask::History(row.schedule.id));
            ui.close();
        }
        if ui.button("Edit").clicked() {
            *edit = Some(row.schedule.id);
            ui.close();
        }
        let toggle = match (row.schedule.proposed, row.schedule.enabled) {
            (Some(_), _) => "Read and switch on…",
            (None, true) => "Pause",
            (None, false) => "Resume",
        };
        if ui
            .add_enabled(
                row.schedule.enabled || !row.schedule.files_need_review,
                egui::Button::new(toggle),
            )
            .on_disabled_hover_text("Edit the automation and review its saved files first.")
            .clicked()
        {
            if row.schedule.proposed.is_some() {
                *selected = Some(row.schedule.id);
            } else {
                *asked = Some(Ask::Toggle(row.schedule.clone()));
            }
            ui.close();
        }
        if ui.button("Copy prompt").clicked() {
            crate::toast::copy(ui.ctx(), row.schedule.prompt.clone(), "prompt");
            ui.close();
        }
        ui.separator();
        if ui.button("Delete").clicked() {
            *asked = Some(Ask::Delete(row.schedule.clone()));
            ui.close();
        }
    });
}
fn target_label(row: &Row) -> String {
    row.bot.as_ref().map_or_else(
        || format!("{:?}", row.provider),
        |bot| format!("{} · {:?}", bot.name, row.provider),
    )
}
fn due(row: &Row, now: u64) -> bool {
    row.schedule.enabled && row.schedule.next_ms <= now
}

/// The next run is due and waits for the last one to end.
fn held(row: &Row, now: u64) -> bool {
    due(row, now) && row.runs.first().is_some_and(runs::works)
}

fn next_run(row: &Row, now: u64) -> String {
    if row.schedule.files_need_review {
        return "Review files".into();
    }
    if row.bot_paused && row.schedule.enabled {
        return "Bot paused".into();
    }
    if held(row, now) {
        return "After last run".into();
    }
    if row.signed_out && due(row, now) {
        return format!("{:?} is not signed in", row.provider);
    }
    next_run_of(&row.schedule, now)
}

/// The time itself, and what a run that is due waits for.
fn next_run_time(row: &Row, now: u64) -> String {
    let at = runs::stamp(row.schedule.next_ms);
    if row.schedule.files_need_review {
        "Edit this automation to review its saved files for the new destination.".into()
    } else if held(row, now) {
        format!("Due since {at}. It waits for the last run to end.")
    } else if row.signed_out && due(row, now) {
        format!(
            "Due since {at}. Sign in to {:?} in a terminal, then choose Run now. Ruca also tries again by itself after an hour.",
            row.provider
        )
    } else if row.schedule.enabled {
        at
    } else if row.schedule.proposed.is_some() {
        "Switch the automation on to plan its next run.".into()
    } else {
        "Resume the automation to plan its next run.".into()
    }
}

pub(crate) fn next_run_of(schedule: &Schedule, now: u64) -> String {
    if schedule.proposed.is_some() {
        "Not switched on".into()
    } else if !schedule.enabled {
        "Paused".into()
    } else if schedule.next_ms <= now {
        "Due".into()
    } else if schedule.next_ms - now < 60_000 {
        "In <1m".into()
    } else {
        format!("in {}", crate::chat::ago(0, schedule.next_ms - now))
    }
}

impl Desktop {
    pub(crate) fn automation_for_bot(&mut self, bot: Uuid) {
        if self.workspace.is_some() && self.automations.editor.is_none() {
            self.page = crate::Page::Automations;
            self.automations.view = View::Automations;
            self.automations.requested_bot = Some(bot);
            self.automations.read_at = None;
        }
    }

    /// Shows one automation's details. An open editor keeps its unsaved changes.
    pub(crate) fn open_automation(&mut self, id: Uuid) {
        self.page = crate::Page::Automations;
        if self.automations.editor.is_none() {
            self.automations.view = View::Automations;
            self.automations.dashboard.leave();
            self.automations.selected = Some(id);
            self.automations.read_at = None;
        }
    }

    pub(crate) fn automations_page(&mut self, ui: &mut Ui, workspace: &Path) {
        let p = theme::palette(ui.ctx());
        let providers = self.bot_providers();
        let places = self.automation_places();
        let page = &mut self.automations;
        let mut refresh = runs::Refresh::None;
        let mut asked = None;
        let mut new_from = None::<Option<usize>>;
        let mut edit = None;
        controls::toolbar(ui, p.card, |ui| {
            if ui.available_width() >= 520. {
                ui.label(RichText::new("Automations").size(14.0).color(p.foreground));
                let count = page.listed.as_ref().map_or(0, Vec::len);
                ui.label(
                    RichText::new(count.to_string())
                        .size(12.0)
                        .color(p.muted_foreground),
                );
                ui.add_space(8.0);
            }
            // Orca's tabs.
            for (view, label) in [(View::Automations, "Automations"), (View::Runs, "Runs")] {
                if ui.selectable_label(page.view == view, label).clicked() {
                    page.view = view;
                    page.dashboard.leave();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let new = if ui.available_width() >= 190. {
                    controls::primary_button(ui, true, "New automation")
                } else {
                    controls::small_icon_button(ui, crate::icons::Icon::Plus, "New automation")
                };
                if new.clicked() {
                    new_from = Some(None);
                }
                if controls::small_icon_button(ui, crate::icons::Icon::Refresh, "Refresh").clicked()
                {
                    page.refreshed = true;
                    page.read_at = None;
                }
            });
        });
        if let Some(found) = page.reading.as_ref().and_then(crate::job::Job::poll) {
            page.reading = None;
            match found {
                // Something changed since it began.
                _ if page.read_at.is_none() => {}
                Ok((rows, bots, paused)) => {
                    page.paused = paused.map(|pause| pause.reason);
                    page.listed = Some(rows);
                    page.bots = bots;
                    page.read_error = None;
                    refresh = if std::mem::take(&mut page.refreshed) {
                        page.error = None;
                        runs::Refresh::Manual
                    } else {
                        runs::Refresh::History
                    };
                }
                Err(e) => page.read_error = Some(e.to_string()),
            }
        }
        // The runs of every automation are gone through: not on the window's thread.
        if page.reading.is_none() {
            let every = Duration::from_secs(5);
            let wait = page
                .read_at
                .map_or(Duration::ZERO, |at| every.saturating_sub(at.elapsed()));
            if wait.is_zero() {
                let sessions = self.sessions.clone();
                page.read_at = Some(Instant::now());
                page.reading = Some(crate::job::Job::start(ui.ctx(), move || {
                    read(&sessions.chats()?)
                }));
            } else {
                ui.ctx().request_repaint_after(wait);
            }
        }
        for error in [&page.error, &page.read_error].into_iter().flatten() {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 8))
                .show(ui, |ui| ui.colored_label(p.destructive, error));
        }
        let mut resume = false;
        if let Some(reason) = page.paused {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 8))
                .show(ui, |ui| {
                    ui.colored_label(p.status_warning, paused_notice(reason));
                    resume = ui.button("Resume automations").clicked();
                });
        }
        let rows = page.listed.as_deref().unwrap_or_default();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        if page.listed.is_none() {
            if page.read_error.is_none() {
                ui.centered_and_justified(crate::motion::spinner);
            }
        } else if page.view == View::Runs {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    // Orca's run output is as large as the chat's text.
                    let size = self.settings.chat_appearance.size(ui.ctx());
                    ui.style_mut()
                        .text_styles
                        .insert(runs::output(), egui::FontId::proportional(size));
                    asked = page
                        .dashboard
                        .show(ui, rows, &page.bots, &self.sessions, now, refresh);
                });
        } else {
            let mut detail_only = false;
            let chosen = page
                .selected
                .and_then(|id| rows.iter().find(|r| r.schedule.id == id));
            let waits = chosen.filter(|row| row.schedule.proposed.is_some());
            (page.began).take_if(|(read, _)| waits.is_none_or(|row| row.schedule.id != read.id));
            if let Some(row) = waits
                && page.began.is_none()
            {
                page.began = Some((row.schedule.clone(), row.target.clone()));
            }
            if let Some(row) = chosen {
                let proposed = row.schedule.proposed;
                let changed = page.began.as_ref().is_some_and(|(read, target)| {
                    !read.same_definition(&row.schedule) || *target != row.target
                });
                const CHANGED: &str = "It changed while you read it. Read it again from the start.";
                let name = reveal(&row.schedule.name);
                let draw = |ui: &mut Ui| {
                    ui.horizontal(|ui| {
                        let room = (ui.available_width() - 91.).max(32.);
                        ui.add_sized(
                            [room, 24.],
                            egui::Label::new(RichText::new(&name).size(15.).strong()).truncate(),
                        )
                        .on_hover_text(&name);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if controls::small_icon_button(
                                ui,
                                crate::icons::Icon::Close,
                                "Close automation details",
                            )
                            .clicked()
                            {
                                page.selected = None;
                            }
                            if ui.small_button("Edit").clicked() {
                                edit = Some(row.schedule.id);
                            }
                        });
                    });
                    egui::ScrollArea::vertical()
                        .id_salt(("automation-details", row.schedule.id))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let words = |text: &str| match proposed {
                                Some(_) => whole(text),
                                None => reveal(text),
                            };
                            let detail = |ui: &mut Ui, title: &str, value: String| {
                                ui.label(RichText::new(title).size(11.5).color(p.muted_foreground));
                                let shown = ui.label(RichText::new(words(&value)).size(13.0));
                                ui.add_space(4.0);
                                shown
                            };
                            // All that would run is in view before the switch, not on hover only.
                            let command = |ui: &mut Ui, text: &str| {
                                if proposed.is_some() {
                                    let text = RichText::new(words(text)).font(theme::mono(12.));
                                    ui.add(egui::Label::new(text).wrap());
                                    ui.add_space(4.0);
                                }
                            };
                            if let Some(proposed) = proposed {
                                ui.colored_label(p.status_warning, proposal(proposed));
                                ui.weak(
                                    "Nothing runs before you switch it on. Read all of it first: the switch is at the end.",
                                );
                                if changed {
                                    ui.colored_label(p.status_warning, CHANGED);
                                }
                                ui.add_space(8.0);
                            }
                            detail(ui, "Schedule", cadence(&row.schedule));
                            if row.schedule.schedule.is_some() {
                                let zone = row.schedule.timezone.as_deref();
                                detail(ui, "Time zone", zone.unwrap_or("System time zone").into());
                            }
                            if let Some(bot) = &row.bot {
                                detail(ui, "Bot", bot.name.clone());
                                if proposed.is_some() && !row.schedule.options.terminal {
                                    ui.weak("Runs also use this bot’s role, memory and skills. Review them in Bots.");
                                }
                            }
                            let folder = match proposed {
                                Some(_) => row.workspace.display().to_string(),
                                None => place(&row.workspace),
                            };
                            detail(ui, "Workspace", folder);
                            if let Some(new_run) = &row.schedule.new_run {
                                // A local branch can be named as a remote one.
                                let named = |base| match proposed {
                                    Some(_) => base,
                                    None => short(base),
                                };
                                let base = new_run.base.as_deref().map_or("Project default", named);
                                detail(ui, "New run", format!("New worktree from {base}"));
                                match &row.schedule.options.setup {
                                    Some(setup) => {
                                        detail(ui, "Setup", "Runs before the agent".into())
                                            .on_hover_text(reveal(&setup.script));
                                        command(ui, &setup.script);
                                    }
                                    None => drop(detail(ui, "Setup", "None".into())),
                                }
                            }
                            detail(ui, "Agent", format!("{:?}", row.provider));
                            if proposed.is_some() {
                                let permissions = if row.target.asks {
                                    "Ask for approval"
                                } else {
                                    "The agent's own settings"
                                };
                                detail(ui, "Permissions", permissions.into());
                            }
                            detail(ui, "Next run", next_run(row, now));
                            ui.weak(RichText::new(next_run_time(row, now)).size(11.5));
                            let options = &row.schedule.options;
                            let session = if options.reuse_session {
                                "Reuse the last session"
                            } else {
                                "Fresh each run"
                            };
                            detail(ui, "Session", session.into());
                            let place = if options.terminal { "Terminal" } else { "Chat" };
                            detail(ui, "Open in", place.into());
                            detail(ui, "Missed-run grace", grace_words(options.grace_minutes));
                            match &options.precheck {
                                Some(precheck) => {
                                    let limit = format!("Enabled, {}s", precheck.timeout_seconds);
                                    detail(ui, "Precheck", limit)
                                        .on_hover_text(reveal(&precheck.command));
                                    command(ui, &precheck.command);
                                }
                                None => drop(detail(ui, "Precheck", "None".into())),
                            }
                            if let Some(args) = &options.extra_args {
                                detail(ui, "Extra agent arguments", args.clone());
                            }
                            if let Some(action) = runs::rail(ui, row, now) {
                                asked = Some(action);
                            }
                            ui.add_space(8.0);
                            let ready = if let Some(bot) = row.bot.as_ref().filter(|_| options.terminal) {
                                bot_terminal_preview(ui, bot, &row.schedule.prompt)
                            } else {
                                ui.label(RichText::new("Prompt").size(11.5).color(p.muted_foreground));
                                ui.label(RichText::new(words(&row.schedule.prompt)).size(12.5));
                                if row.schedule.files_need_review {
                                    ui.colored_label(p.status_warning, "The agent or workspace changed. Edit and review the saved files before running.");
                                }
                                for file in &row.schedule.files {
                                    page.files.button(ui, &self.sessions, file);
                                }
                                true
                            };
                            if changed {
                                ui.add_space(12.0);
                                ui.colored_label(p.status_warning, CHANGED);
                                if ui.button("Read it again").clicked() {
                                    page.began = None;
                                    let start = egui::Rect::from_min_size(
                                        ui.min_rect().min,
                                        egui::Vec2::ZERO,
                                    );
                                    ui.scroll_to_rect(start, Some(egui::Align::TOP));
                                }
                            } else if proposed.is_some() {
                                ui.add_space(12.0);
                                if controls::primary_button(ui, ready && !row.schedule.files_need_review, "Switch on").clicked() {
                                    let read = (row.schedule.clone(), row.target.clone());
                                    asked = Some(Ask::SwitchOn(read.0, read.1));
                                }
                            }
                        });
                };
                if ui.available_width() >= 760. {
                    egui::SidePanel::right("automation-detail")
                        .default_width(320.)
                        .width_range(245.0..=385.)
                        .frame(egui::Frame::new().fill(p.card).inner_margin(16))
                        .show_inside(ui, draw);
                } else {
                    detail_only = true;
                    egui::Frame::new()
                        .fill(p.card)
                        .inner_margin(16)
                        .show(ui, draw);
                }
            }
            if !detail_only {
                egui::ScrollArea::vertical()
                    .id_salt("automations")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(Margin::symmetric(24, 16))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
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
                                        let says = format!("Use template {name}");
                                        controls::name_button(&card, &says, about);
                                        if card.on_hover_text("Create from this template").clicked()
                                        {
                                            new_from = Some(Some(index));
                                        }
                                        ui.add_space(6.0);
                                    }
                                    return;
                                }
                                // Orca's search and filters.
                                ui.horizontal_wrapped(|ui| {
                                    let field = ui.add(
                                        egui::TextEdit::singleline(&mut page.search)
                                            .hint_text("Search automations")
                                            .desired_width(ui.available_width().min(240.)),
                                    );
                                    crate::find::page_field(&field, &page.search);
                                    for (filter, label) in [
                                        (Filter::All, "All"),
                                        (Filter::Active, "Active"),
                                        (Filter::Paused, "Paused"),
                                    ] {
                                        if ui
                                            .selectable_label(page.filter == filter, label)
                                            .clicked()
                                        {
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
                                            || r.bot.as_ref().is_some_and(|bot| {
                                                bot.name.to_lowercase().contains(&wanted)
                                            })
                                            || place(&r.workspace).to_lowercase().contains(&wanted)
                                    })
                                    .collect();
                                match page.sort {
                                    Sort::Name => {
                                        shown.sort_by_key(|r| r.schedule.name.to_lowercase())
                                    }
                                    Sort::Next => shown
                                        .sort_by_key(|r| (!r.schedule.enabled, r.schedule.next_ms)),
                                    Sort::LastRun => shown.sort_by_key(|r| {
                                        std::cmp::Reverse(
                                            r.runs.first().map_or(0, |t| t.created_ms),
                                        )
                                    }),
                                }
                                // Grouped by workspace, as Orca groups by where they run.
                                shown.sort_by_key(|r| (place(&r.workspace), r.workspace.clone()));
                                if shown.is_empty() {
                                    controls::empty_state(ui, "No automations match.");
                                }
                                if ui.available_width() < 695. {
                                    ui.horizontal_wrapped(|ui| {
                                        for (sort, label) in [
                                            (Sort::Name, "Name"),
                                            (Sort::Next, "Next run"),
                                            (Sort::LastRun, "Last run"),
                                        ] {
                                            ui.selectable_value(&mut page.sort, sort, label);
                                        }
                                    });
                                    for row in shown {
                                        ui.push_id(row.schedule.id, |ui| {
                                            ui.separator();
                                            name_and_menu(
                                                ui,
                                                row,
                                                &mut page.selected,
                                                &mut edit,
                                                &mut asked,
                                            );
                                            ui.horizontal_wrapped(|ui| {
                                                ui.weak(place(&row.workspace)).on_hover_text(
                                                    row.workspace.display().to_string(),
                                                );
                                                ui.weak(target_label(row));
                                            });
                                            ui.horizontal_wrapped(|ui| {
                                                ui.label(
                                                    RichText::new(cadence(&row.schedule))
                                                        .size(12.5),
                                                );
                                                ui.weak(next_run(row, now))
                                                    .on_hover_text(next_run_time(row, now));
                                            });
                                            if let Some(action) = runs::latest(ui, row, now) {
                                                asked = Some(action);
                                            }
                                        });
                                    }
                                    return;
                                }
                                egui::Grid::new("automation-table")
                                    .num_columns(5)
                                    .max_col_width((ui.available_width() - 96.) / 5.)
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
                                                    let label = format!("{label}{arrow}");
                                                    let head = ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&label)
                                                                .size(12.0)
                                                                .color(p.muted_foreground),
                                                        )
                                                        .sense(egui::Sense::click()),
                                                    );
                                                    controls::name_button(&head, &label, "Sort");
                                                    if head.clicked() {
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
                                            if group.as_ref() != Some(&row.workspace) {
                                                ui.label(
                                                    RichText::new(&here)
                                                        .size(11.5)
                                                        .strong()
                                                        .color(p.muted_foreground),
                                                )
                                                .on_hover_text(row.workspace.display().to_string());
                                                ui.end_row();
                                                group = Some(row.workspace.clone());
                                            }
                                            name_and_menu(
                                                ui,
                                                row,
                                                &mut page.selected,
                                                &mut edit,
                                                &mut asked,
                                            );
                                            ui.label(
                                                RichText::new(cadence(&row.schedule)).size(12.5),
                                            );
                                            let agent = target_label(row);
                                            ui.add(
                                                egui::Label::new(RichText::new(&agent).size(12.5))
                                                    .truncate(),
                                            )
                                            .on_hover_text(agent);
                                            if let Some(action) = runs::latest(ui, row, now) {
                                                asked = Some(action);
                                            }
                                            ui.label(
                                                RichText::new(next_run(row, now))
                                                    .size(12.5)
                                                    .color(p.muted_foreground),
                                            )
                                            .on_hover_text(next_run_time(row, now));
                                            ui.end_row();
                                        }
                                    });
                            });
                    });
            }
        }
        // The dialog, opened new, from a template, or on an automation to change.
        // A bot can be newer than the list, so it is looked for in what was just read.
        let read = refresh != runs::Refresh::None;
        let requested = page.requested_bot.take_if(|_| read);
        if let Some(id) = requested {
            match page
                .bots
                .iter()
                .find(|bot| bot.id == id && !bot.is_workspace_helper())
            {
                Some(bot) => {
                    page.editor = Some(Editor::new(
                        workspace,
                        bot.provider,
                        None,
                        Some(bot.clone()),
                    ))
                }
                None => {
                    page.error =
                        Some("The selected bot is no longer available. Refresh the list.".into())
                }
            }
        } else if let Some(template) = new_from {
            let provider = providers.first().copied().unwrap_or(Provider::Claude);
            page.editor = Some(Editor::new(workspace, provider, template, None));
        }
        if let Some(id) = edit
            && let Some(row) = rows.iter().find(|r| r.schedule.id == id)
        {
            page.editor = Some(editor_for(row));
        }
        let mut saved = false;
        if let Some(editor) = &mut page.editor {
            let (save, close) = editor.show(
                ui.ctx(),
                &self.store,
                &self.sessions,
                &places,
                &providers,
                &page.bots,
            );
            let mut limit = std::time::Duration::ZERO;
            if save && !close {
                editor.start_save(ui.ctx(), &self.sessions, &self.store, &places, &providers);
                limit = crate::reach::glance();
            }
            match editor.saved(limit) {
                Some(Ok(schedule)) => {
                    if editor.original.is_some() {
                        page.selected = Some(schedule.id);
                    }
                    page.editor = None;
                    page.error = None;
                    saved = true;
                }
                Some(Err(error)) if !close => editor.error = Some(error.to_string()),
                _ if close => page.editor = None,
                _ => {}
            }
        }
        page.files.preview(ui);
        // A stored preference cannot approve deleting this automation.
        let mut delete = None;
        let mut toggle = None;
        let mut switch_on = None;
        let mut run_now = None;
        let mut open_run = None;
        let mut stop_setup = None;
        match asked {
            Some(Ask::Delete(schedule)) => page.deleting = Some(schedule),
            Some(Ask::Toggle(schedule)) => toggle = Some(schedule),
            Some(Ask::SwitchOn(schedule, target)) => switch_on = Some((schedule, target)),
            Some(Ask::RunNow(schedule)) => run_now = Some(schedule),
            Some(Ask::Inspect(key)) => {
                page.dashboard.inspect(key);
                page.view = View::Runs;
            }
            Some(Ask::History(id)) => {
                page.dashboard.history(id);
                page.view = View::Runs;
            }
            Some(Ask::Automation(id)) => {
                page.selected = Some(id);
                page.view = View::Automations;
            }
            Some(Ask::StopSetup(run)) => stop_setup = Some(run),
            Some(Ask::OpenRun(place, chat, bot, terminal)) => {
                open_run = Some((place, chat, bot, terminal));
            }
            None => {}
        }
        if let Some(schedule) = page.deleting.as_ref() {
            let mut body = format!(
                "“{}” stops running. The chats it started stay.",
                reveal(&schedule.name)
            );
            if !schedule.files.is_empty() {
                body.push_str(
                    "\n\nIts saved copies will also be deleted. The original files stay.",
                );
                for file in &schedule.files {
                    body.push_str(&format!("\n• {}", reveal(file.name())));
                }
            }
            match controls::confirm_always(
                ui.ctx(),
                DELETE_KEY,
                "Delete automation?",
                &body,
                "Delete",
            ) {
                Some(controls::Answer::Confirm { .. }) => delete = page.deleting.take(),
                Some(controls::Answer::Cancel) => page.deleting = None,
                None => {}
            }
        }
        if run_now.is_some() {
            page.error = None;
        }
        let changed = saved
            || resume
            || toggle.is_some()
            || switch_on.is_some()
            || delete.is_some()
            || stop_setup.is_some();
        if changed {
            let result = (|| -> io::Result<()> {
                let chats = self.sessions.chats()?;
                if resume {
                    chats.resume_scheduler_state()?;
                    // What is due starts now, not at the next pass.
                    self.dispatched_at = None;
                }
                if let Some(run) = stop_setup {
                    chats.stop_setup(run)?;
                }
                if let Some(schedule) = toggle {
                    chats.set_reviewed_schedule_enabled(&schedule, !schedule.enabled)?;
                }
                if let Some((schedule, target)) = switch_on {
                    chats.switch_on_proposed(&schedule, &target)?;
                }
                if let Some(schedule) = delete {
                    chats.delete_reviewed_schedule(&schedule)?;
                    if page.selected == Some(schedule.id) {
                        page.selected = None;
                    }
                }
                Ok(())
            })();
            page.read_at = None;
            page.error = result.err().map(|error| error.to_string());
            ui.ctx().request_repaint();
        }
        // Run the selected snapshot, never the bot's same-named prompt.
        if let Some(schedule) = run_now {
            self.start_run(ui.ctx(), |_| Ok(schedule), |started| started);
        }
        if let Some((folder, chat, bot, terminal)) = open_run {
            self.open_automation_run(folder, chat, bot, terminal);
        }
    }

    /// Starts a run by hand, beside the window's thread. What `ended` leaves of an error shows on
    /// the page.
    pub(crate) fn start_run(
        &mut self,
        ctx: &egui::Context,
        find: impl FnOnce(&Chats) -> io::Result<Schedule> + Send + 'static,
        ended: impl FnOnce(io::Result<()>) -> io::Result<()> + Send + 'static,
    ) {
        let sessions = self.sessions.clone();
        #[cfg(unix)]
        let trust =
            (self.settings.agent_workspace_trust).then(|| (self.store.clone(), ctx.clone()));
        let run = move || {
            #[cfg_attr(not(unix), expect(unused_mut))]
            let mut chats = sessions.chats()?;
            let schedule = find(&chats)?;
            let worker = ruca_workspace::program::path()?;
            #[cfg(unix)]
            trust_run_folders(&mut chats, trust);
            chats
                .run_schedule_once(&schedule, Uuid::new_v4(), &worker)
                .map(drop)
        };
        self.automations
            .starting
            .push(crate::job::Job::start(ctx, move || ended(run())));
    }

    /// A run may have made a worktree since the lists were read.
    fn list_run_worktrees(&mut self, project: &Path) {
        self.listings_stale = true;
        let Some(project) = self
            .projects
            .iter()
            .find(|p| p.path == simplified_path(project))
        else {
            return;
        };
        if let Ok(workspaces) = self.store.workspaces(project, false) {
            if self.project.as_ref() == Some(project) {
                self.workspaces = workspaces;
                self.rows_stale |= self.rows_job.is_some();
            } else if let Some(listing) = self.listings.get_mut(&project.path) {
                listing.workspaces = workspaces;
            }
        }
    }

    /// Takes in the runs started by hand that finished starting.
    fn finish_run_now(&mut self) {
        let mut done = Vec::new();
        self.automations.starting.retain(|job| {
            let result = job.poll();
            let waiting = result.is_none();
            done.extend(result);
            waiting
        });
        if done.is_empty() {
            return;
        }
        self.automations.read_at = None;
        for result in done {
            if let Err(error) = result {
                self.automations.error = Some(error.to_string());
            }
        }
        // A run may have made a worktree since the lists were read.
        self.listings_stale = true;
        self.rows_stale = true;
    }

    fn open_automation_run(
        &mut self,
        folder: PathBuf,
        chat: Uuid,
        bot: Uuid,
        terminal: Option<Uuid>,
    ) {
        // The history may have refreshed while a different workspace was
        // selected. Never follow a chat ID into an unreviewed replacement.
        let original = self.sessions.chats().and_then(|chats| chats.info(chat));
        if !original.is_ok_and(|record| record.cwd == folder) {
            self.automations.error =
                Some("This run’s original chat is no longer available.".into());
            return;
        }
        let target = crate::workbench::agent_drop::SessionTarget::NewTab("Automation run".into());
        let owner = self.bot_owner(&folder);
        if let Err(e) = &owner
            && e.kind() == std::io::ErrorKind::TimedOut
        {
            self.automations.error = Some(e.to_string());
            return;
        }
        // Another process can have made this run's worktree. Its bot works in the project.
        if owner.is_err()
            && let Ok(bot) = self.sessions.chats().and_then(|chats| chats.bot(bot))
            && bot.cwd != folder
        {
            self.list_run_worktrees(&bot.cwd);
            if self.bot_owner(&folder).is_err() {
                self.automations.error = Some(format!(
                    "This run’s worktree is not available: {}. It was not created, or it was removed or archived.",
                    folder.display()
                ));
                return;
            }
        }
        let terminal = terminal.map(crate::activity::ThreadKey::Terminal);
        match (self.bot_owner(&folder), terminal) {
            (Ok((_, workspace)), Some(key)) if self.workspace.as_ref() == Some(&workspace) => {
                self.open_thread(workspace, key);
            }
            (Ok((_, workspace)), Some(key)) => {
                self.next = Some(crate::navigation::Navigation::Activity(
                    workspace,
                    Some(key),
                ));
            }
            (Ok((_, workspace)), None) if self.workspace.as_ref() == Some(&workspace) => {
                self.request_session(&workspace, chat, target);
                self.page = crate::Page::Workbench;
            }
            (Ok((_, workspace)), None) => {
                self.next = Some(crate::navigation::Navigation::ResumeConversation(
                    workspace, chat, target,
                ))
            }
            (Err(error), _) => self.automations.error = Some(error.to_string()),
        }
    }

    /// Reads the automations again on the next frame.
    #[cfg(all(test, unix))]
    pub(crate) fn automations_refresh(&mut self) {
        self.automations.read_at = None;
    }

    /// What the page last failed with.
    #[cfg(test)]
    pub(crate) fn automations_error(&self) -> Option<&str> {
        self.automations.error.as_deref()
    }

    /// Says once of each run that waits in a terminal this window does not show: an open one
    /// says it itself.
    fn waiting_news(&mut self, runs: Vec<WaitingRun>) -> Vec<crate::Quiet> {
        let now = runs.iter().map(|run| run.session).collect();
        let before = match (&self.automations.waiting, &self.unopened.at_start) {
            (Some(before), _) => before.clone(),
            // The next pass knows what waited at the start.
            (None, None) if self.unopened.on => return vec![],
            // One notification told of those. Others wait without a word of their agent, or since
            // then.
            (None, told) => told.clone().unwrap_or_default(),
        };
        self.automations.waiting = Some(now);
        runs.into_iter()
            .map(|run| WaitingRun {
                workspace: simplified_path(&run.workspace).to_owned(),
                ..run
            })
            .filter(|run| {
                let muted = |key| self.settings.muted_workspaces.iter().any(|m| m == key);
                !before.contains(&run.session)
                    && !self.shows_terminal(&run.workspace, run.session)
                    && !run.workspace.to_str().is_some_and(muted)
                    && self.settings.notify_needs_input
            })
            .map(|run| {
                let place = run
                    .workspace
                    .file_name()
                    .unwrap_or(run.workspace.as_os_str());
                (
                    format!("{} needs your input.", run.name),
                    place.to_owned(),
                    run.workspace.clone(),
                    crate::activity::ThreadKey::Terminal(run.session),
                    true,
                )
            })
            .collect()
    }

    /// Ruca is closing. A run cut off while it starts would look like a crash, and pause every
    /// automation until someone resumes them.
    pub(crate) fn finish_automation_starts(&self) {
        let settle = |seconds| {
            let end = Instant::now() + Duration::from_secs(seconds);
            let left = || end.saturating_duration_since(Instant::now());
            if let Some(job) = &self.dispatching {
                job.settle(left());
            }
            for job in &self.automations.starting {
                job.settle(left());
            }
        };
        settle(3);
        // One that waits for a terminal to end could go on for longer than anyone waits here.
        let closing = self.sessions.closing();
        closing.store(true, std::sync::atomic::Ordering::Relaxed);
        settle(2);
    }

    /// Starts the automations that are due, about every half minute, while the app runs.
    pub(crate) fn dispatch_automations(&mut self, ctx: &egui::Context) {
        self.finish_run_now();
        self.finish_nightly_tidy_up(ctx);
        self.follow_automation_notices(ctx);
        if let Some(job) = &self.dispatching
            && let Some(result) = job.poll()
        {
            self.dispatching = None;
            match result {
                Ok(pass) => {
                    if pass.checking {
                        // Look again soon: the agent starts once its precheck or setup ended well.
                        let soon = Duration::from_secs(3);
                        self.dispatched_at = Instant::now().checked_sub(PASS_EVERY - soon);
                    }
                    if pass.started {
                        self.listings_stale = true;
                        self.rows_stale = true;
                    }
                    let news = self.waiting_news(pass.waiting);
                    self.announce(ctx, &news);
                    self.automations_paused(ctx, pass.paused);
                    self.automation_troubles(ctx, pass.troubles);
                    self.automation_unread(pass.unread);
                }
                Err(e) => self.error = Some(format!("Automations: {e}")),
            }
        }
        if self.dispatching.is_some() {
            return;
        }
        let ago = self.dispatched_at.map_or(PASS_EVERY, |at| at.elapsed());
        let wait = PASS_EVERY.saturating_sub(ago);
        if !wait.is_zero() {
            // Every frame drops what was asked for before it, and nothing else may ask for one.
            ctx.request_repaint_after(wait);
            return;
        }
        // A test's worker would be the test binary: nothing is ever dispatched there.
        if cfg!(test) {
            return;
        }
        self.dispatched_at = Some(Instant::now());
        self.start_nightly_tidy_up(ctx);
        let (sessions, store) = (self.sessions.clone(), self.store.clone());
        let behavior = self.settings.chat_behavior;
        let open = self.idle_open_chats();
        let since = self.automations.news.since();
        #[cfg(unix)]
        let trust =
            (self.settings.agent_workspace_trust).then(|| (self.store.clone(), ctx.clone()));
        self.dispatching = Some(crate::job::Job::start(ctx, move || {
            let worker = ruca_workspace::program::path()?;
            #[cfg_attr(not(unix), expect(unused_mut))]
            let mut chats = sessions.chats()?;
            #[cfg(unix)]
            trust_run_folders(&mut chats, trust);
            let runs = chats.dispatch_due(&worker);
            let _ = chats.tidy_undos();
            let _ = chats.tidy_unsent_files();
            // A schedule that cannot start must not hold back a chat waiting for its usage limit.
            let archived = store.archived_paths()?;
            chats.continue_due_limits(&worker, &archived, behavior.continue_limits)?;
            if behavior.compact_idle {
                chats.compact_idle(&worker, &archived, &open)?;
            }
            let runs = runs?;
            Ok(Pass {
                started: runs.iter().any(|run| run.chat.is_some()),
                unread: runs.iter().find_map(|run| news::unread(&chats, run)),
                checking: chats.precheck_pending()?,
                waiting: chats.waiting_runs()?,
                paused: chats.scheduler_status()?,
                troubles: chats.schedule_troubles(since)?,
            })
        }));
    }
}

/// Lets the page read what it is to show. It does that beside the window's thread.
#[cfg(test)]
pub(crate) fn settled(h: &mut egui_kittest::Harness<'_, Desktop>) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(2);
        let app = h.state();
        let page = &app.automations;
        if app.page != crate::Page::Automations || page.read_at.is_some() && page.reading.is_none()
        {
            break;
        }
        assert!(Instant::now() < until, "the automations were never read");
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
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
            files: vec![],
            files_need_review: false,
            every_seconds: every,
            schedule: expression.map(str::to_owned),
            timezone: None,
            next_ms: 0,
            enabled: true,
            proposed: None,
            last_chat: None,
            new_run: None,
            options: Default::default(),
        }
    }

    fn target() -> BotTarget {
        BotTarget::capture(&ruca_sessions::chat::bots::Bot {
            id: Uuid::new_v4(),
            role: ruca_sessions::chat::bots::Role {
                name: "Automations".into(),
                purpose: "Test".into(),
                watches: None,
                does: None,
                reports: None,
            },
            provider: Provider::Codex,
            cwd: PathBuf::from("/w"),
            paused: false,
            settings: Default::default(),
        })
        .unwrap()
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
    fn a_paused_scheduler_says_so_and_can_be_resumed() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let chats = h.state().sessions.chats()?;
        chats.pause_scheduler()?;
        h.state_mut().page = crate::Page::Automations;
        settled(&mut h);
        h.get_by_label_contains("Automations are paused");
        h.get_by_label("Resume automations").click();
        h.run_steps(4);
        settled(&mut h);
        assert!(h.query_by_label("Resume automations").is_none());
        assert_eq!(chats.scheduler_status()?, None);
        Ok(())
    }

    #[test]
    fn a_read_that_fails_leaves_the_page_as_it_was_and_its_error_goes_with_the_next()
    -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        use ruca_sessions::chat::schedule::local::{Save, Target, Timing};
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let chats = h.state().sessions.chats()?;
        let target = Target::Workspace {
            cwd: h.state().workspace.as_deref().unwrap(),
            provider: Provider::Codex,
        };
        let new = Save::Create { enabled: false };
        chats.save_local_schedule(new, target, "Nightly", "Audit", Timing::Interval(3600))?;
        h.state_mut().page = crate::Page::Automations;
        settled(&mut h);
        h.get_by_label("Nightly");
        // The database can no longer be opened: a frame that did would have nothing to show.
        let file = h.state().store.profile_dir().join("sessions/chats.sqlite3");
        let db = rusqlite::Connection::open(file).unwrap();
        let version = |v: i64| db.pragma_update(None, "user_version", v).unwrap();
        let ours = db.pragma_query_value(None, "user_version", |r| r.get(0));
        version(99);
        h.state_mut().automations.read_at = None;
        settled(&mut h);
        // The notice about the chats does not name the file.
        let refused = "chats.sqlite3. A newer version of Ruca saved it";
        h.get_by_label_contains(refused);
        h.get_by_label("Nightly");
        version(ours.unwrap());
        h.state_mut().automations.read_at = None;
        settled(&mut h);
        assert!(h.query_by_label_contains(refused).is_none());
        // What an action failed with stays.
        h.state_mut().automations.error = Some("Not deleted.".into());
        h.state_mut().automations.read_at = None;
        settled(&mut h);
        h.get_by_label("Not deleted.");
        // A change while a read is under way: what that one finds is not shown any more.
        h.state_mut().automations.read_at = None;
        h.step();
        chats.pause_scheduler()?;
        h.state_mut().automations.read_at = None;
        settled(&mut h);
        assert_eq!(h.state().automations.paused, Some(PauseReason::Operator));
        Ok(())
    }

    #[test]
    fn a_bots_automation_opens_however_long_each_read_takes() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let role = ruca_sessions::chat::bots::Role {
            name: "Scout".into(),
            purpose: "Watch".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let cwd = h.state().workspace.clone().unwrap();
        let chats = h.state().sessions.chats()?;
        let bot = chats.register_bot(&cwd, Provider::Claude, role)?;
        h.state_mut().automation_for_bot(bot);
        let until = Instant::now() + Duration::from_secs(20);
        while h.state().automations.editor.is_none() {
            assert!(Instant::now() < until, "the dialog never opened");
            h.step();
            let page = &mut h.state_mut().automations;
            if page.reading.is_some() {
                page.read_at = Instant::now().checked_sub(Duration::from_secs(6));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(h.state().automations.error, None);
        Ok(())
    }

    #[test]
    fn a_run_that_is_due_says_what_it_waits_for() {
        const HOUR: u64 = 3_600_000;
        let now = 1_800_000_000_000;
        let run = |state: &str| Run {
            id: Uuid::new_v4(),
            chat: Uuid::new_v4(),
            bot: Uuid::new_v4(),
            workspace: PathBuf::from("/w"),
            slot_ms: now - 3 * HOUR,
            created_ms: now - 2 * HOUR,
            turn: None,
            state: state.into(),
            error: None,
            in_terminal: false,
            session: None,
        };
        let mut row = Row {
            schedule: schedule(Some(3600), None),
            workspace: PathBuf::from("/w"),
            provider: Provider::Codex,
            bot: None,
            target: target(),
            bot_paused: false,
            signed_out: false,
            runs: vec![run("running")],
        };
        row.schedule.next_ms = now - HOUR;
        assert_eq!(next_run(&row, now), "After last run");
        let since = runs::stamp(now - HOUR);
        assert!(next_run_time(&row, now).starts_with(&format!("Due since {since}.")));
        // A question in a chat holds nothing back, one in a terminal does.
        for (in_terminal, says) in [(false, "Due"), (true, "After last run")] {
            row.runs[0] = Run {
                in_terminal,
                ..run("waiting")
            };
            assert_eq!(next_run(&row, now), says);
        }
        row.runs[0] = run("completed");
        assert_eq!(next_run(&row, now), "Due");
        row.signed_out = true;
        assert_eq!(next_run(&row, now), "Codex is not signed in");
        assert!(next_run_time(&row, now).contains("choose Run now"));
        row.schedule.next_ms = now + 5 * HOUR;
        assert_eq!(next_run(&row, now), "in 5h");
        assert_eq!(next_run_time(&row, now), runs::stamp(now + 5 * HOUR));
        // And one that started late, for which time it was.
        let due = format!("\nDue {}", runs::stamp(now - 3 * HOUR));
        assert!(runs::started(&row.runs[0]).ends_with(&due));
    }

    #[test]
    fn closing_ruca_lets_a_starting_automation_finish() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ended = done.clone();
        let count = move || {
            std::thread::sleep(Duration::from_millis(200));
            ended.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        };
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let by_hand = count.clone();
        app.automations
            .starting
            .push(crate::job::Job::start(&ctx, move || {
                by_hand();
                Ok(())
            }));
        app.dispatching = Some(crate::job::Job::start(&ctx, move || {
            count();
            Err(io::Error::other("nothing ran"))
        }));
        // Such as one that waits for room under the terminal limit.
        let (closing, waited) = (app.sessions.clone().closing(), done.clone());
        app.automations
            .starting
            .push(crate::job::Job::start(&ctx, move || {
                while !closing.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                waited.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }));
        eframe::App::on_exit(app, None);
        assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 3);
        Ok(())
    }

    #[test]
    fn an_automation_opens_in_the_editor_with_its_cadence() {
        let row = |cron: &str| Row {
            schedule: schedule(None, Some(cron)),
            workspace: PathBuf::from("/w"),
            provider: Provider::Codex,
            bot: None,
            target: target(),
            bot_paused: false,
            signed_out: false,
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
