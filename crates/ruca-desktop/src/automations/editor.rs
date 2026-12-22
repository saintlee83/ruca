//! The editor owns the reviewed schedule and bot snapshots. Nothing is
//! written while typing, changing targets, or previewing a template.
use super::{PRESETS, Preset, Row, Schedule, TEMPLATES, WEEKDAYS, controls, place, theme};
use crate::{Desktop, settings::worktree_base, sidebar};
use eframe::egui::{self, RichText, Ui};
use ruca_sessions::chat::{
    Chats, Provider,
    schedule::local::{BotTarget, Save, Target, Timing},
};
use ruca_workspace::{Project, ProjectKind, Store, simplified_path};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) struct Place {
    project: Project,
    workspace: PathBuf,
    label: String,
}

impl Place {
    /// New run makes its worktrees from a Git project's main checkout.
    fn new_run_project(&self) -> bool {
        self.project.kind == ProjectKind::Git && self.workspace == self.project.path
    }
}

const MODE_HELP: &str = "Worktree runs in the selected workspace. New run creates a fresh workspace from the selected branch each time.";

impl Desktop {
    pub(super) fn automation_places(&self) -> Vec<Place> {
        let mut places = Vec::new();
        for project in &self.projects {
            let (workspaces, metadata) = self.listed(project);
            for workspace in workspaces {
                let title = sidebar::card_title(workspace, metadata.get(&workspace.path));
                let label = if title == project.name {
                    title.to_owned()
                } else {
                    format!("{} · {title}", project.name)
                };
                places.push(Place {
                    project: project.clone(),
                    workspace: workspace.path.clone(),
                    label,
                });
            }
        }
        places
    }
}

fn selected<'a>(places: &'a [Place], folder: &Path) -> Option<&'a Place> {
    places
        .iter()
        .find(|p| simplified_path(&p.workspace) == simplified_path(folder))
}

pub(super) struct Editor {
    pub(super) original: Option<Schedule>,
    pub(super) bot: Option<BotTarget>,
    pub(super) name: String,
    pub(super) prompt: String,
    pub(super) provider: Provider,
    pub(super) workspace: PathBuf,
    /// Orca's New run: `workspace` is then a Git project and each run gets a worktree of it.
    new_run: bool,
    base: String,
    pub(super) base_picker: worktree_base::Picker,
    pub(super) preset: Preset,
    hour: u8,
    minute: u8,
    weekday: u8,
    cron: String,
    pub(super) seconds: u64,
    timezone: String,
    start_paused: bool,
    rendered: Option<String>,
    pub(super) error: Option<String>,
}

impl Editor {
    pub(super) fn new(
        workspace: &Path,
        provider: Provider,
        template: Option<usize>,
        bot: Option<BotTarget>,
    ) -> Self {
        let mut editor = Self {
            original: None,
            bot,
            name: String::new(),
            prompt: String::new(),
            provider,
            workspace: workspace.to_owned(),
            new_run: false,
            base: String::new(),
            base_picker: Default::default(),
            preset: Preset::Daily,
            hour: 9,
            minute: 0,
            weekday: 1,
            cron: "0 9 * * *".into(),
            seconds: 3600,
            timezone: String::new(),
            start_paused: false,
            rendered: None,
            error: None,
        };
        if let Some((name, _, prompt, preset, (hour, minute))) =
            template.and_then(|i| TEMPLATES.get(i))
        {
            (editor.name, editor.prompt) = ((*name).to_owned(), (*prompt).to_owned());
            (editor.preset, editor.hour, editor.minute) = (*preset, *hour, *minute);
        }
        editor
    }

    pub(super) fn expression(&self) -> String {
        let (m, h) = (self.minute, self.hour);
        match self.preset {
            Preset::Hourly => format!("{m} * * * *"),
            Preset::Daily => format!("{m} {h} * * *"),
            Preset::Weekdays => format!("{m} {h} * * 1-5"),
            Preset::Weekly => format!("{m} {h} * * {}", self.weekday),
            Preset::Custom => self.cron.trim().to_owned(),
            Preset::Interval => String::new(),
        }
    }

    fn destination(&self) -> (&Path, Provider) {
        self.bot
            .as_ref()
            .map_or((&self.workspace, self.provider), |bot| {
                (&bot.cwd, bot.provider)
            })
    }

    pub(super) fn save(
        &self,
        chats: &Chats,
        store: &Store,
        places: &[Place],
        providers: &[Provider],
    ) -> io::Result<Schedule> {
        let (path, provider) = self.destination();
        if !providers.contains(&provider) {
            return Err(io::Error::other("Choose an installed agent."));
        }
        let gone = || {
            io::Error::other(
                "Choose an active workspace. The selected folder is no longer registered here.",
            )
        };
        let chosen = selected(places, path).ok_or_else(gone)?;
        let owner = store.get(&chosen.project.path)?;
        if owner.kind != chosen.project.kind
            || owner.path != chosen.project.path
            || !store
                .workspaces(&owner, false)?
                .iter()
                .any(|w| w.path == chosen.workspace)
            || ruca_workspace::canonical_path(path)? != simplified_path(path)
        {
            return Err(gone());
        }
        let target = match &self.bot {
            Some(bot) => Target::Bot(bot),
            None if self.new_run => {
                if owner.kind != ProjectKind::Git || owner.path != chosen.workspace {
                    return Err(io::Error::other("Choose a Git project for New run."));
                }
                Target::NewRun {
                    project: path,
                    provider,
                    base: Some(self.base.as_str()).filter(|base| !base.is_empty()),
                }
            }
            None => Target::Workspace {
                cwd: path,
                provider,
            },
        };
        let action = self.original.as_ref().map_or(
            Save::Create {
                enabled: !self.start_paused,
            },
            Save::Edit,
        );
        let expression = self.expression();
        // Preserve user-written spacing and leading zeros when only another
        // field changed. A rule edit deliberately chooses a new next slot.
        let expression = if self.rendered.as_ref() == Some(&expression) {
            self.original
                .as_ref()
                .and_then(|s| s.schedule.as_deref())
                .unwrap_or(&expression)
        } else {
            &expression
        };
        let timing = if self.preset == Preset::Interval {
            Timing::Interval(self.seconds)
        } else {
            let zone = self.timezone.trim();
            Timing::Calendar {
                expression,
                timezone: (!zone.is_empty()).then_some(zone),
            }
        };
        chats.save_local_schedule(action, target, &self.name, &self.prompt, timing)
    }

    fn target_controls(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        places: &[Place],
        providers: &[Provider],
        bots: &[BotTarget],
    ) {
        let available = |bot: &&BotTarget| {
            !bot.is_workspace_helper()
                && providers.contains(&bot.provider)
                && selected(places, &bot.cwd).is_some()
        };
        ui.label("Target");
        ui.horizontal(|ui| {
            if ui
                .selectable_label(self.bot.is_none(), "Workspace")
                .clicked()
            {
                self.bot = None;
            }
            let first = bots.iter().find(available);
            if ui
                .add_enabled(
                    first.is_some(),
                    egui::Button::selectable(self.bot.is_some(), "Bot"),
                )
                .on_disabled_hover_text(
                    "Create a bot in an active workspace with an installed agent.",
                )
                .clicked()
                && self.bot.is_none()
            {
                self.bot = first.cloned();
            }
        });
        ui.end_row();
        if self.bot.is_some() {
            ui.label("Bot");
            let title = self
                .bot
                .as_ref()
                .map(|bot| bot.name.clone())
                .unwrap_or_default();
            let response = egui::ComboBox::from_id_salt("automation-bot")
                .width(300.)
                .truncate()
                .selected_text(&title)
                .show_ui(ui, |ui| {
                    for bot in bots.iter().filter(available) {
                        let label =
                            format!("{} · {:?} · {}", bot.name, bot.provider, place(&bot.cwd));
                        let chosen = self.bot.as_ref() == Some(bot);
                        ui.push_id(bot.id, |ui| {
                            if ui
                                .selectable_label(chosen, label)
                                .on_hover_text(format!("{}\n{}", bot.cwd.display(), bot.id))
                                .clicked()
                            {
                                self.bot = Some(bot.clone());
                                ui.close();
                            }
                        });
                    }
                })
                .response;
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::ComboBox,
                    true,
                    format!("Bot target · {title}"),
                )
            });
            ui.end_row();
            if let Some(bot) = &self.bot {
                ui.label("Agent");
                ui.label(format!("{:?}", bot.provider));
                ui.end_row();
                ui.label("Workspace");
                let text =
                    selected(places, &bot.cwd).map_or_else(|| place(&bot.cwd), |p| p.label.clone());
                ui.add(egui::Label::new(text).truncate())
                    .on_hover_text(bot.cwd.display().to_string());
                ui.end_row();
            }
        } else {
            ui.label("Agent");
            egui::ComboBox::from_id_salt("automation-agent")
                .selected_text(format!("{:?}", self.provider))
                .show_ui(ui, |ui| {
                    for provider in providers {
                        ui.selectable_value(&mut self.provider, *provider, format!("{provider:?}"));
                    }
                });
            ui.end_row();
            ui.label("Workspace");
            let options = [(false, "Worktree"), (true, "New run")];
            let mode = ui.horizontal(|ui| controls::segmented(ui, self.new_run, &options));
            mode.response.on_hover_text(MODE_HELP);
            ui.end_row();
            if let Some(new_run) = mode.inner {
                self.set_new_run(new_run, places);
            }
            if self.new_run {
                self.new_run_controls(ui, store, places);
                return;
            }
            ui.label("");
            let title = selected(places, &self.workspace)
                .map_or_else(|| place(&self.workspace), |p| p.label.clone());
            egui::ComboBox::from_id_salt("automation-workspace")
                .selected_text(&title)
                .width(300.)
                .truncate()
                .show_ui(ui, |ui| {
                    for choice in places {
                        ui.selectable_value(
                            &mut self.workspace,
                            choice.workspace.clone(),
                            &choice.label,
                        )
                        .on_hover_text(choice.workspace.display().to_string());
                    }
                })
                .response
                .on_hover_text(self.workspace.display().to_string());
            ui.end_row();
        }
    }

    fn set_new_run(&mut self, new_run: bool, places: &[Place]) {
        self.new_run = new_run;
        if !new_run {
            // Another workspace may be chosen next, and its project has other branches.
            self.base.clear();
            self.base_picker = Default::default();
            return;
        }
        let projects = || places.iter().filter(|p| p.new_run_project());
        let current = selected(places, &self.workspace).map(|p| &p.project.path);
        if let Some(project) = projects()
            .find(|p| Some(&p.project.path) == current)
            .or_else(|| projects().next())
        {
            self.workspace.clone_from(&project.workspace);
        }
    }

    fn new_run_controls(&mut self, ui: &mut Ui, store: &Store, places: &[Place]) {
        ui.label("Project");
        let current = selected(places, &self.workspace).filter(|p| p.new_run_project());
        let title = current.map_or("Choose a Git project", |p| p.project.name.as_str());
        egui::ComboBox::from_id_salt("automation-project")
            .selected_text(title)
            .width(300.)
            .truncate()
            .show_ui(ui, |ui| {
                for choice in places.iter().filter(|p| p.new_run_project()) {
                    let on = simplified_path(&choice.workspace) == simplified_path(&self.workspace);
                    if ui
                        .selectable_label(on, &choice.project.name)
                        .on_hover_text(choice.workspace.display().to_string())
                        .clicked()
                        && !on
                    {
                        self.workspace.clone_from(&choice.workspace);
                        // A branch of one project means nothing in another.
                        self.base.clear();
                        self.base_picker = Default::default();
                    }
                }
            });
        ui.end_row();
        let Some(project) = current.map(|p| &p.project) else {
            return;
        };
        ui.label("Create from");
        ui.vertical(|ui| {
            ui.horizontal_wrapped(|ui| {
                if self.base.is_empty() {
                    ui.label("Project default");
                } else {
                    ui.label(worktree_base::short(&self.base))
                        .on_hover_text(&self.base);
                    if ui.small_button("Use project default").clicked() {
                        self.base.clear();
                    }
                }
            });
            if let Some(base) = self.base_picker.search(ui, store, project, &self.base) {
                self.base = base;
                self.base_picker = Default::default();
            }
        });
        ui.end_row();
    }

    fn timing_controls(&mut self, ui: &mut Ui) {
        ui.label("Schedule");
        egui::ComboBox::from_id_salt("automation-preset")
            .selected_text(
                PRESETS
                    .iter()
                    .find(|(p, _)| *p == self.preset)
                    .map_or("", |(_, l)| l),
            )
            .show_ui(ui, |ui| {
                for (preset, label) in PRESETS {
                    ui.selectable_value(&mut self.preset, preset, label);
                }
            });
        ui.end_row();
        match self.preset {
            Preset::Interval => {
                ui.label("Every");
                ui.add(
                    egui::DragValue::new(&mut self.seconds)
                        .range(1..=366 * 24 * 3600)
                        .suffix(" seconds"),
                );
                ui.end_row();
            }
            Preset::Custom => {
                ui.label("Cron or RRULE");
                ui.add(
                    egui::TextEdit::singleline(&mut self.cron)
                        .hint_text("0 9 * * 1-5")
                        .desired_width(300.),
                );
                ui.end_row();
            }
            Preset::Hourly => {
                ui.label("Minute");
                ui.add(egui::DragValue::new(&mut self.minute).range(0..=59));
                ui.end_row();
            }
            _ => {
                if self.preset == Preset::Weekly {
                    ui.label("Day");
                    egui::ComboBox::from_id_salt("automation-weekday")
                        .selected_text(WEEKDAYS[usize::from(self.weekday)])
                        .show_ui(ui, |ui| {
                            for (index, day) in WEEKDAYS.iter().enumerate() {
                                ui.selectable_value(&mut self.weekday, index as u8, *day);
                            }
                        });
                    ui.end_row();
                }
                ui.label("Time");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut self.hour).range(0..=23));
                    ui.label(":");
                    ui.add(egui::DragValue::new(&mut self.minute).range(0..=59));
                });
                ui.end_row();
            }
        }
        if self.preset != Preset::Interval {
            let caption = ui.label("Time zone");
            ui.add(
                egui::TextEdit::singleline(&mut self.timezone)
                    .hint_text("System time zone")
                    .desired_width(240.),
            )
            .labelled_by(caption.id)
            .on_hover_text("Use an IANA zone such as Asia/Seoul or UTC.");
            ui.end_row();
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        store: &Store,
        places: &[Place],
        providers: &[Provider],
        bots: &[BotTarget],
    ) -> (bool, bool) {
        let p = theme::palette(ctx);
        let mut save = false;
        let editing = self.original.is_some();
        let modal = egui::Modal::new(egui::Id::new("automation-editor"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 64.).clamp(310., 520.));
                ui.label(
                    RichText::new(if editing {
                        "Edit automation"
                    } else {
                        "New automation"
                    })
                    .size(16.)
                    .strong(),
                );
                ui.add_space(6.);
                egui::ScrollArea::vertical()
                    .max_height((ctx.screen_rect().height() - 160.).clamp(160., 620.))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::TextEdit::singleline(&mut self.name)
                                .hint_text("Name")
                                .desired_width(f32::INFINITY),
                        );
                        ui.label(
                            RichText::new("What should it do?")
                                .size(12.)
                                .color(p.muted_foreground),
                        );
                        ui.add(
                            egui::TextEdit::multiline(&mut self.prompt)
                                .hint_text("Prompt")
                                .desired_rows(5)
                                .desired_width(f32::INFINITY),
                        );
                        egui::Grid::new("automation-editor-fields")
                            .num_columns(2)
                            .spacing([12., 8.])
                            .show(ui, |ui| {
                                self.target_controls(ui, store, places, providers, bots);
                                self.timing_controls(ui);
                            });
                        if self.bot.is_some() {
                            ui.weak("Runs use this bot’s workspace, agent, role and saved memory.");
                        }
                        if self.original.is_none() {
                            ui.checkbox(&mut self.start_paused, "Create paused");
                        }
                        if let Some(error) = &self.error {
                            ui.colored_label(p.destructive, error);
                        }
                    });
                ui.add_space(8.);
                let (folder, provider) = self.destination();
                let available = selected(places, folder)
                    .is_some_and(|p| self.bot.is_some() || !self.new_run || p.new_run_project())
                    && providers.contains(&provider)
                    && self
                        .bot
                        .as_ref()
                        .is_none_or(|selected| bots.contains(selected));
                if !available {
                    ui.colored_label(
                        p.status_warning,
                        "Choose a current workspace or bot with an installed agent.",
                    );
                }
                if let Some(previous) = &self.original
                    && (self.bot.as_ref().is_some_and(|b| b.id != previous.bot)
                        || (self.bot.is_none()
                            && bots
                                .iter()
                                .any(|b| b.id == previous.bot && !b.is_workspace_helper())))
                {
                    ui.weak(
                        "Past chats stay with their original bot. Future runs use the new target.",
                    );
                }
                let ready = available
                    && !self.name.trim().is_empty()
                    && !self.prompt.trim().is_empty()
                    && (self.preset == Preset::Interval || !self.expression().is_empty());
                ui.horizontal(|ui| {
                    save = controls::primary_button(
                        ui,
                        ready,
                        if editing { "Save Changes" } else { "Create" },
                    )
                    .clicked();
                    if controls::ghost_button(ui, true, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        (save, modal.should_close())
    }
}

/// Keep interval and named timezone schedules intact when editing a label.
pub(super) fn editor_for(row: &Row) -> Editor {
    let mut editor = Editor::new(&row.workspace, row.provider, None, row.bot.clone());
    editor.original = Some(row.schedule.clone());
    editor.name = row.schedule.name.clone();
    editor.prompt = row.schedule.prompt.clone();
    editor.timezone = row.schedule.timezone.clone().unwrap_or_default();
    if let Some(new_run) = &row.schedule.new_run {
        editor.new_run = true;
        editor.base = new_run.base.clone().unwrap_or_default();
    }
    if let Some(seconds) = row.schedule.every_seconds {
        editor.preset = Preset::Interval;
        editor.seconds = seconds;
        return editor;
    }
    editor.preset = Preset::Custom;
    editor.cron = row.schedule.schedule.clone().unwrap_or_default();
    let fields: Vec<_> = editor.cron.split_whitespace().collect();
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
    editor.rendered = Some(editor.expression());
    editor
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::window;
    use ruca_sessions::chat::bots::Role;

    fn role(name: &str) -> Role {
        Role {
            name: name.into(),
            purpose: "Review changes".into(),
            watches: None,
            does: None,
            reports: None,
        }
    }

    #[test]
    fn editing_a_personal_bot_named_automations_preserves_its_role_and_memory() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let h = window(root.path())?;
        let app = h.state();
        let cwd = app.workspace.as_deref().unwrap();
        let places = app.automation_places();
        let chats = app.sessions.chats()?;
        let provider = Provider::Claude;
        let helper = chats.save_local_schedule(
            Save::Create { enabled: false },
            Target::Workspace { cwd, provider },
            "Workspace task",
            "Review the workspace",
            Timing::Interval(3600),
        )?;
        let mut customized = chats.bot(helper.bot)?.role;
        customized.watches = Some("Track release notes".into());
        for personal in [role("Automations"), customized] {
            let bot = chats.register_bot(cwd, provider, personal)?;
            let target = BotTarget::capture(&chats.bot(bot)?)?;
            chats.edit_memory(bot, None, Some("Keep the original role"), None)?;
            let original = chats.save_local_schedule(
                Save::Create { enabled: false },
                Target::Bot(&target),
                "Review",
                "First prompt",
                Timing::Interval(3600),
            )?;
            let (rows, _) = super::super::read(&chats)?;
            let workspace = rows.iter().find(|r| r.schedule.id == helper.id).unwrap();
            assert!(workspace.bot.is_none());
            let row = rows.iter().find(|r| r.schedule.id == original.id).unwrap();
            let mut edit = editor_for(row);
            assert_eq!(edit.bot.as_ref(), Some(&target));
            edit.prompt = "Updated prompt".into();
            let saved = edit.save(&chats, &app.store, &places, &[provider])?;
            assert_eq!(saved.id, original.id);
            assert_eq!(saved.bot, bot);
            assert_eq!(BotTarget::capture(&chats.bot(saved.bot)?)?, target);
            assert_eq!(
                chats.memory_facts(saved.bot, None, 1)?[0].text,
                "Keep the original role"
            );
            assert_eq!(chats.schedule_by_id(helper.id)?, helper);
        }
        Ok(())
    }

    #[test]
    fn editor_retargets_without_overwriting_saved_prompts_or_sibling_schedules() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let h = window(root.path())?;
        let app = h.state();
        let cwd = app.workspace.as_deref().unwrap();
        let places = app.automation_places();
        let providers = [Provider::Codex, Provider::Claude];
        let chats = app.sessions.chats()?;
        let bot = chats.register_bot(cwd, Provider::Claude, role("Developer"))?;
        chats.save_prompt(bot, "Audit", "Independent personal prompt")?;
        let mut editor = Editor::new(cwd, Provider::Codex, None, None);
        editor.name = "Audit".into();
        editor.prompt = "First schedule".into();
        editor.preset = Preset::Interval;
        editor.seconds = 73;
        editor.start_paused = true;
        let before = editor.save(&chats, &app.store, &places, &providers)?;
        editor.prompt = "Second schedule".into();
        let sibling = editor.save(&chats, &app.store, &places, &providers)?;
        assert_eq!(sibling.bot, before.bot);
        assert_ne!(sibling.id, before.id);
        let (rows, bots) = super::super::read(&chats)?;
        let mut edit = editor_for(
            rows.iter()
                .find(|row| row.schedule.id == before.id)
                .unwrap(),
        );
        assert!(edit.preset == Preset::Interval);
        assert_eq!(edit.seconds, 73);
        edit.bot = Some(bots.into_iter().find(|b| b.id == bot).unwrap());
        edit.prompt = "Only the chosen schedule".into();
        let after = edit.save(&chats, &app.store, &places, &providers)?;
        assert_eq!(after.id, before.id);
        assert_eq!(after.next_ms, before.next_ms);
        assert_eq!(after.bot, bot);
        assert!(!after.enabled);
        assert_eq!(chats.schedule_by_id(sibling.id)?, sibling);
        assert_eq!(
            chats.prompts(bot)?,
            [("Audit".into(), "Independent personal prompt".into())]
        );
        assert_eq!(chats.bots()?.len(), 2);
        assert_eq!(chats.bot(bot)?.role.name, "Developer");
        assert_eq!(chats.bot(bot)?.provider, Provider::Claude);
        assert!(edit.save(&chats, &app.store, &places, &providers).is_err());
        let (rows, _) = super::super::read(&chats)?;
        let row = rows.iter().find(|row| row.schedule.id == after.id).unwrap();
        assert_eq!(row.bot.as_ref().unwrap().id, bot);
        let edit = editor_for(row);
        assert!(
            edit.save(&chats, &app.store, &places, &[Provider::Codex])
                .is_err()
        );
        assert!(edit.save(&chats, &app.store, &[], &providers).is_err());
        assert_eq!(chats.schedule_by_id(after.id)?, after);
        Ok(())
    }

    #[test]
    fn calendar_round_trip_keeps_timezone_and_raw_cron_and_rejects_a_stale_workspace()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let h = window(root.path())?;
        let app = h.state();
        let cwd = app.workspace.as_deref().unwrap();
        let chats = app.sessions.chats()?;
        let places = app.automation_places();
        let providers = [Provider::Codex];
        let mut editor = Editor::new(cwd, Provider::Codex, None, None);
        editor.name = "Morning".into();
        editor.prompt = "A small review".into();
        editor.preset = Preset::Custom;
        editor.cron = "05  09 * * 1-5".into();
        editor.timezone = "Asia/Seoul".into();
        editor.start_paused = true;
        let before = editor.save(&chats, &app.store, &places, &providers)?;
        let (rows, _) = super::super::read(&chats)?;
        let mut edited = editor_for(&rows[0]);
        assert!(edited.preset == Preset::Weekdays);
        edited.name = "Meeting".into();
        let saved = edited.save(&chats, &app.store, &places, &providers)?;
        assert_eq!(saved.id, before.id);
        assert_eq!(saved.timezone.as_deref(), Some("Asia/Seoul"));
        assert_eq!(saved.schedule.as_deref(), Some("05  09 * * 1-5"));
        assert_eq!(saved.next_ms, before.next_ms);
        let (rows, _) = super::super::read(&chats)?;
        let mut stale = editor_for(&rows[0]);
        stale.minute = 30;
        app.store
            .set_archived(app.project.as_ref().unwrap(), cwd, true)?;
        assert!(stale.save(&chats, &app.store, &places, &providers).is_err());
        assert_eq!(chats.schedule_by_id(saved.id)?, saved);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn template_and_the_bot_shortcut_choose_an_existing_bot_without_starting_a_run()
    -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        use std::{fs, os::unix::fs::PermissionsExt};
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let bin = root.path().join("bin");
        fs::create_dir(&bin)?;
        let launcher = bin.join("codex");
        fs::write(&launcher, "#!/bin/sh\nexit 7\n")?;
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755))?;
        let app = h.state_mut();
        app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        let chats = app.sessions.chats()?;
        let bot = chats.register_bot(
            app.workspace.as_deref().unwrap(),
            Provider::Codex,
            role("Inspector"),
        )?;
        app.page = crate::Page::Automations;
        h.run_steps(4);
        h.get_by_label("Weekday repo audit").click();
        h.run_steps(3);
        // A Modal's row takes one pointer event in each pass, not a whole click.
        let pos = h.get_by_label("Bot").rect().center();
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            h.run_steps(1);
        }
        h.run_steps(4);
        h.get_by_label("Bot target · Inspector");
        h.get_by_label("Create paused").click();
        h.run_steps(3);
        h.get_by_label("Create").click();
        h.run_steps(5);
        assert!(
            h.state().automations.editor.is_none(),
            "{:?}",
            h.state()
                .automations
                .editor
                .as_ref()
                .and_then(|e| e.error.clone())
        );
        let stored = chats.schedules(None)?;
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].bot, bot);
        assert!(!stored[0].enabled);
        assert!(chats.prompts(bot)?.is_empty());
        assert!(chats.list()?.is_empty());
        h.get_by_label("Inspector · Codex");
        h.state_mut().automation_for_bot(bot);
        h.run_steps(4);
        h.get_by_label("Bot target · Inspector");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert_eq!(stored, chats.schedules(None)?);
        Ok(())
    }
}
