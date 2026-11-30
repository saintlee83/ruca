//! The Automations page: prompts an agent runs in the workspace on a schedule, as Orca's.
//!
//! An automation is a schedule of the session store: a saved prompt of a bot that belongs to
//! the workspace. The page keeps one such bot per workspace and agent, named Automations.

use crate::Desktop;
use crate::controls;
use crate::icons::{self, Icon};
use crate::theme;
use eframe::egui::{self, Margin, RichText, Ui};
use ruca_sessions::Uuid;
use ruca_sessions::chat::bots::Role;
use ruca_sessions::chat::schedule::Schedule;
use ruca_sessions::chat::{Chats, Provider};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// The confirmation a Don't ask again skips, as kept in the settings.
pub(crate) const DELETE_KEY: &str = "delete-automation";

/// Orca's units for how often an automation runs.
const UNITS: [(&str, u64); 4] = [
    ("Minute", 60),
    ("Hour", 3600),
    ("Day", 86_400),
    ("Week", 604_800),
];

#[derive(Default)]
pub(crate) struct Automations {
    /// The workspace's schedules as last read, and when.
    listed: Option<(Instant, Vec<Schedule>)>,
    /// The new automation being written.
    draft: Option<Draft>,
    error: Option<String>,
    /// The automation whose deletion waits for a confirmation, by id and name.
    deleting: Option<(Uuid, String)>,
}

struct Draft {
    name: String,
    prompt: String,
    provider: Provider,
    every: u64,
    unit: usize,
}

/// "Every hour", "Every 3 days".
fn cadence(schedule: &Schedule) -> String {
    let Some(seconds) = schedule.every_seconds else {
        return schedule.schedule.clone().unwrap_or_default();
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

/// The workspace's Automations bot for `provider`, made the first time it is needed.
fn bot_for(chats: &Chats, workspace: &Path, provider: Provider) -> io::Result<Uuid> {
    let here = workspace.canonicalize()?;
    if let Some(bot) = chats
        .bots()?
        .into_iter()
        .find(|b| b.cwd == here && b.provider == provider && b.role.name == "Automations")
    {
        return Ok(bot.id);
    }
    let role = Role {
        name: "Automations".to_owned(),
        purpose: "Runs this workspace's automations.".to_owned(),
        watches: None,
        does: None,
        reports: None,
    };
    chats.register_bot(&here, provider, role)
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
        let page = &mut self.automations;
        if page
            .listed
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(3))
        {
            let here = workspace
                .canonicalize()
                .unwrap_or_else(|_| workspace.to_owned());
            let mine: Vec<Uuid> = chats
                .bots()
                .unwrap_or_default()
                .into_iter()
                .filter(|b| b.cwd == here)
                .map(|b| b.id)
                .collect();
            match chats.schedules(None) {
                Ok(all) => {
                    let list = all.into_iter().filter(|s| mine.contains(&s.bot)).collect();
                    page.listed = Some((Instant::now(), list));
                }
                Err(e) => page.error = Some(e.to_string()),
            }
            ui.ctx().request_repaint_after(Duration::from_secs(3));
        }
        let mut toggle = None;
        let mut delete = None;
        let mut open_chat = None;
        controls::toolbar(ui, p.card, |ui| {
            ui.label(RichText::new("Automations").size(14.0).color(p.foreground));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if page.draft.is_none()
                    && controls::primary_button(ui, true, "New automation").clicked()
                {
                    page.draft = Some(Draft {
                        name: String::new(),
                        prompt: String::new(),
                        provider: Provider::Claude,
                        every: 1,
                        unit: 2,
                    });
                }
            });
        });
        if let Some(error) = &page.error {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 8))
                .show(ui, |ui| ui.colored_label(p.destructive, error));
        }
        let mut created = None;
        let mut cancel = false;
        let mut asked = None;
        egui::ScrollArea::vertical()
            .id_salt("automations")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(24, 16))
                    .show(ui, |ui| {
                        controls::column(ui, 820.0, |ui| {
                            if let Some(draft) = &mut page.draft {
                                egui::Frame::new()
                                    .stroke((1.0, p.border))
                                    .corner_radius(10)
                                    .inner_margin(16)
                                    .show(ui, |ui| {
                                        ui.label(RichText::new("New automation").size(15.0));
                                        ui.add(
                                            egui::TextEdit::singleline(&mut draft.name)
                                                .hint_text("Name")
                                                .desired_width(f32::INFINITY),
                                        );
                                        ui.add(
                                            egui::TextEdit::multiline(&mut draft.prompt)
                                                .hint_text("Prompt")
                                                .desired_rows(4)
                                                .desired_width(f32::INFINITY),
                                        );
                                        ui.horizontal(|ui| {
                                            ui.label("Agent");
                                            egui::ComboBox::from_id_salt("automation-agent")
                                                .selected_text(format!("{:?}", draft.provider))
                                                .show_ui(ui, |ui| {
                                                    for provider in [
                                                        Provider::Claude,
                                                        Provider::Codex,
                                                        Provider::Gemini,
                                                        Provider::OpenCode,
                                                    ] {
                                                        ui.selectable_value(
                                                            &mut draft.provider,
                                                            provider,
                                                            format!("{provider:?}"),
                                                        );
                                                    }
                                                });
                                            ui.label("Every");
                                            ui.add(
                                                egui::DragValue::new(&mut draft.every)
                                                    .range(1..=366),
                                            );
                                            egui::ComboBox::from_id_salt("automation-unit")
                                                .selected_text(UNITS[draft.unit].0)
                                                .show_ui(ui, |ui| {
                                                    for (index, (name, _)) in
                                                        UNITS.iter().enumerate()
                                                    {
                                                        ui.selectable_value(
                                                            &mut draft.unit,
                                                            index,
                                                            *name,
                                                        );
                                                    }
                                                });
                                        });
                                        ui.horizontal(|ui| {
                                            let ready = !draft.name.trim().is_empty()
                                                && !draft.prompt.trim().is_empty();
                                            if controls::primary_button(ui, ready, "Create")
                                                .clicked()
                                            {
                                                created = Some((
                                                    draft.name.trim().to_owned(),
                                                    draft.prompt.clone(),
                                                    draft.provider,
                                                    draft.every * UNITS[draft.unit].1,
                                                ));
                                            }
                                            if controls::ghost_button(ui, true, "Cancel").clicked()
                                            {
                                                cancel = true;
                                            }
                                        });
                                    });
                                ui.add_space(16.0);
                            }
                            let list = page.listed.as_ref().map_or(&[][..], |(_, l)| &l[..]);
                            if list.is_empty() && page.draft.is_none() {
                                controls::empty_state(
                                    ui,
                                    "Automations run a prompt in this workspace on a schedule.",
                                );
                            }
                            let now = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |d| d.as_millis() as u64);
                            for schedule in list {
                                ui.horizontal(|ui| {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(16.0, 16.0),
                                        egui::Sense::hover(),
                                    );
                                    icons::paint(
                                        ui.painter(),
                                        rect,
                                        Icon::Automations,
                                        p.muted_foreground,
                                    );
                                    ui.vertical(|ui| {
                                        ui.label(RichText::new(&schedule.name).size(13.5));
                                        let when = if schedule.enabled {
                                            let left = schedule.next_ms.saturating_sub(now);
                                            format!(
                                                "{} · next in {}",
                                                cadence(schedule),
                                                crate::chat::ago(0, left)
                                            )
                                        } else {
                                            format!("{} · Paused", cadence(schedule))
                                        };
                                        ui.label(
                                            RichText::new(when)
                                                .size(12.0)
                                                .color(p.muted_foreground),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if controls::ghost_button(ui, true, "Delete").clicked()
                                            {
                                                asked = Some((schedule.id, schedule.name.clone()));
                                            }
                                            let label =
                                                if schedule.enabled { "Pause" } else { "Resume" };
                                            if controls::ghost_button(ui, true, label).clicked() {
                                                toggle = Some((schedule.id, !schedule.enabled));
                                            }
                                            if let Some(chat) = schedule.last_chat
                                                && controls::ghost_button(ui, true, "Last run")
                                                    .clicked()
                                            {
                                                open_chat = Some(chat);
                                            }
                                        },
                                    );
                                });
                                ui.separator();
                            }
                        });
                    });
            });
        if cancel {
            page.draft = None;
        }
        // Orca asks before an automation goes, unless told not to.
        if let Some((id, name)) = asked {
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
        let changed = created.is_some() || toggle.is_some() || delete.is_some();
        let result = (|| -> io::Result<()> {
            if let Some((name, prompt, provider, seconds)) = created {
                let bot = bot_for(&chats, workspace, provider)?;
                chats.save_prompt(bot, &name, &prompt)?;
                chats.schedule(bot, &name, seconds, false, true)?;
                page.draft = None;
            }
            if let Some((id, enabled)) = toggle {
                chats.set_schedule_enabled(id, enabled)?;
            }
            if let Some(id) = delete {
                chats.delete_schedule(id)?;
            }
            Ok(())
        })();
        if changed {
            page.listed = None;
            page.error = result.err().map(|e| e.to_string());
        }
        if let Some(chat) = open_chat {
            self.chat_panes
                .entry(workspace.to_owned())
                .or_default()
                .open(chat);
            self.show_tab(crate::tabs::Tab::Chat);
        }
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

    #[test]
    fn a_cadence_reads_as_orca_writes_it() {
        let every = |seconds| Schedule {
            id: Uuid::new_v4(),
            bot: Uuid::new_v4(),
            name: String::new(),
            prompt: String::new(),
            every_seconds: Some(seconds),
            schedule: None,
            timezone: None,
            next_ms: 0,
            enabled: true,
            last_chat: None,
        };
        assert_eq!(cadence(&every(3600)), "Every hour");
        assert_eq!(cadence(&every(3 * 86_400)), "Every 3 days");
        assert_eq!(cadence(&every(90)), "Every 90 seconds");
        assert_eq!(cadence(&every(1_209_600)), "Every 2 weeks");
    }
}
