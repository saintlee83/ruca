//! The editor owns the reviewed schedule and bot snapshots. Nothing is
//! written while typing, changing targets, or previewing a template.
use super::{
    PRESETS, Preset, Row, Schedule, TEMPLATES, WEEKDAYS, controls, grace_words, place, setup, theme,
};
use crate::{
    Desktop,
    chat::attachments::{Copies, Draft},
    job::Job,
    settings::worktree_base,
    sidebar,
};
use eframe::egui::{self, RichText, Ui};
use ruca_sessions::agent_report;
use ruca_sessions::chat::{
    Chats, Provider,
    copies::{Changes, Saved},
    schedule::{
        Options, Precheck, Setup, check_extra_args,
        local::{BotTarget, Save, Target, Timing, check_place},
    },
};
use ruca_workspace::{Project, ProjectKind, Store, simplified_path};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Clone)]
pub(super) struct Place {
    project: Project,
    workspace: PathBuf,
    label: String,
    /// A bare repository: new runs get worktrees of it, and nothing runs in its own folder.
    bare: bool,
}

impl Place {
    /// New run makes its worktrees from a Git project's main checkout or bare repository.
    fn new_run_project(&self) -> bool {
        self.project.kind == ProjectKind::Git && self.workspace == self.project.path
    }
}

const MODE_HELP: &str = "Worktree runs in the selected workspace. New run creates a fresh workspace from the selected branch each time.";

const SESSION_HELP: &str = "Reuse sends future runs to the conversation of the last run. If it is gone, or the agent or workspace changed, Ruca starts a new one. A run waits while you use that conversation.";

const TERMINAL_SESSION_HELP: &str = "Reuse sends future runs to the previous live automation session. If that session is gone, Ruca starts a fresh one. A run is skipped while its agent is busy or waits for an answer.";

const PLACE_HELP: &str = "Chat keeps each run as a conversation. Terminal starts the agent in a terminal of the workspace, where it can ask you for permission.";

const GRACE: [u32; 7] = [0, 30, 60, 180, 720, 1440, 2880];
const GRACE_HELP: &str = "If Ruca was not running or this computer was asleep at the scheduled time, Ruca runs one missed occurrence when it becomes available within this window. Older missed runs are skipped.";
const TIMEOUTS: [(u32, &str); 5] = [
    (30, "30 sec"),
    (60, "1 min"),
    (120, "2 min"),
    (300, "5 min"),
    (600, "10 min"),
];

impl Desktop {
    pub(super) fn automation_places(&self) -> Vec<Place> {
        let mut places = Vec::new();
        for project in &self.projects {
            let (workspaces, metadata) = self.listed(project);
            if (self.listings.get(&project.path)).is_some_and(|l| l.bare) {
                places.push(Place {
                    project: project.clone(),
                    workspace: project.path.clone(),
                    label: project.name.clone(),
                    bare: true,
                });
            }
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
                    bare: false,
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
    files: Draft,
    kept: Vec<Saved>,
    previews: Copies,
    previous_target: Option<egui::Id>,
    approved_target: Option<egui::Id>,
    pub(super) provider: Provider,
    pub(super) workspace: PathBuf,
    /// Orca's New run: `workspace` is then a Git project and each run gets a worktree of it.
    new_run: bool,
    base: String,
    pub(super) base_picker: worktree_base::Picker,
    pub(super) setup: setup::Setup,
    pub(super) preset: Preset,
    hour: u8,
    minute: u8,
    weekday: u8,
    cron: String,
    pub(super) seconds: u64,
    timezone: String,
    start_paused: bool,
    grace: Option<u32>,
    precheck: String,
    precheck_seconds: u32,
    extra_args: String,
    reuse_session: bool,
    terminal: bool,
    rendered: Option<String>,
    pub(super) error: Option<String>,
    /// Until the disk of the target has answered and it is written.
    saving: Option<Job<Schedule>>,
    /// Goes with the editor: nothing is written after that.
    open: Arc<()>,
}

impl Editor {
    pub(super) fn unsent(&self, places: &mut Vec<String>) {
        let options = self.original.as_ref().map(|original| &original.options);
        let check = options.and_then(|options| options.precheck.as_ref());
        let check = check.map_or("", |check| check.command.as_str());
        let prompt = match &self.original {
            Some(original) => self.prompt != original.prompt,
            None => TEMPLATES
                .iter()
                .all(|(_, _, text, ..)| *text != self.prompt),
        };
        if !self.files.is_empty()
            || self.original.as_ref().is_some_and(|s| s.files != self.kept)
            || prompt && !self.prompt.trim().is_empty()
            || self.precheck != check && !self.precheck.trim().is_empty()
        {
            places.push(crate::unsent::titled("Automation", &self.name));
        }
    }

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
            files: Draft::default(),
            kept: vec![],
            previews: Copies::default(),
            previous_target: None,
            approved_target: None,
            provider,
            workspace: workspace.to_owned(),
            new_run: false,
            base: String::new(),
            base_picker: Default::default(),
            setup: Default::default(),
            preset: Preset::Daily,
            hour: 9,
            minute: 0,
            weekday: 1,
            cron: "0 9 * * *".into(),
            seconds: 3600,
            timezone: String::new(),
            start_paused: false,
            grace: Options::default().grace_minutes,
            precheck: String::new(),
            precheck_seconds: 60,
            extra_args: String::new(),
            reuse_session: false,
            terminal: false,
            rendered: None,
            error: None,
            saving: None,
            open: Default::default(),
        };
        if let Some((name, _, prompt, preset, (hour, minute), grace)) =
            template.and_then(|i| TEMPLATES.get(i))
        {
            (editor.name, editor.prompt) = ((*name).to_owned(), (*prompt).to_owned());
            (editor.preset, editor.hour, editor.minute) = (*preset, *hour, *minute);
            editor.grace = Some(*grace);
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

    /// What is saved of it, for a worker.
    fn copy(&self) -> Self {
        Self {
            original: self.original.clone(),
            bot: self.bot.clone(),
            name: self.name.clone(),
            prompt: self.prompt.clone(),
            files: Draft::default(),
            kept: self.kept.clone(),
            previews: Copies::default(),
            previous_target: self.previous_target,
            approved_target: self.approved_target,
            provider: self.provider,
            workspace: self.workspace.clone(),
            new_run: self.new_run,
            base: self.base.clone(),
            base_picker: Default::default(),
            setup: setup::Setup::allowing(self.setup.allowed.clone()),
            preset: self.preset,
            hour: self.hour,
            minute: self.minute,
            weekday: self.weekday,
            cron: self.cron.clone(),
            seconds: self.seconds,
            timezone: self.timezone.clone(),
            start_paused: self.start_paused,
            grace: self.grace,
            precheck: self.precheck.clone(),
            precheck_seconds: self.precheck_seconds,
            extra_args: self.extra_args.clone(),
            reuse_session: self.reuse_session,
            terminal: self.terminal,
            rendered: self.rendered.clone(),
            error: None,
            saving: None,
            open: Default::default(),
        }
    }

    /// Checks the target and saves, beside the window's thread: the target can be on a disk that
    /// does not answer.
    pub(super) fn start_save(
        &mut self,
        ctx: &egui::Context,
        sessions: &ruca_sessions::Store,
        store: &Store,
        places: &[Place],
        providers: &[Provider],
    ) {
        let (draft, open) = (self.copy(), Arc::downgrade(&self.open));
        let selected = self.files.selected();
        let (sessions, store) = (sessions.clone(), store.clone());
        let (places, providers) = (places.to_vec(), providers.to_vec());
        self.error = None;
        self.saving = Some(Job::start(ctx, move || {
            draft.check(&store, &places, &providers)?;
            let uploads = selected?.read()?;
            if open.strong_count() == 0 {
                return Err(io::Error::other("The editor was closed."));
            }
            draft.write(&sessions.chats()?, &uploads)
        }));
    }

    /// What came of that, once it ended.
    pub(super) fn saved(&mut self, limit: Duration) -> Option<io::Result<Schedule>> {
        let saved = self.saving.as_ref()?.settle(limit)?;
        self.saving = None;
        Some(saved)
    }

    #[cfg(test)]
    pub(super) fn save(
        &self,
        chats: &Chats,
        store: &Store,
        places: &[Place],
        providers: &[Provider],
    ) -> io::Result<Schedule> {
        self.check(store, places, providers)?;
        self.write(chats, &self.files.selected()?.read()?)
    }

    /// Whether the target is still what was chosen. It runs Git.
    fn check(&self, store: &Store, places: &[Place], providers: &[Provider]) -> io::Result<()> {
        let (path, provider) = self.destination();
        if !providers.contains(&provider) {
            return Err(io::Error::other("Choose an installed agent."));
        }
        let chosen = selected(places, path).ok_or_else(|| {
            io::Error::other(
                "Choose an active workspace. The selected folder is no longer registered here.",
            )
        })?;
        let new_run = self.new_run && self.bot.is_none();
        let terminal = self.in_terminal();
        check_place(store, &chosen.project, path, provider, new_run, terminal)
    }

    fn file_target(&self) -> egui::Id {
        let (path, provider) = self.destination();
        egui::Id::new((
            path,
            std::mem::discriminant(&provider),
            self.bot.as_ref().map(|bot| bot.id),
            self.new_run,
        ))
    }

    fn transfer(&self) -> bool {
        !self.kept.is_empty()
            && (self
                .original
                .as_ref()
                .is_some_and(|job| job.files_need_review)
                || self
                    .previous_target
                    .is_some_and(|old| old != self.file_target()))
    }

    fn write(
        &self,
        chats: &Chats,
        uploads: &[ruca_sessions::chat::copies::Upload],
    ) -> io::Result<Schedule> {
        if self.transfer() && self.approved_target != Some(self.file_target()) {
            return Err(io::Error::other(
                "Review the files for the new destination first.",
            ));
        }
        let (path, provider) = self.destination();
        let target = match &self.bot {
            Some(bot) => Target::Bot(bot),
            None if self.new_run => Target::NewRun {
                project: path,
                provider,
                base: Some(self.base.as_str()).filter(|base| !base.is_empty()),
            },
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
        let filled = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let options = Options {
            grace_minutes: self.grace,
            precheck: filled(&self.precheck).map(|command| Precheck {
                command,
                timeout_seconds: self.precheck_seconds,
            }),
            extra_args: filled(&self.extra_args),
            reuse_session: self.reuse_session && !self.new_run,
            terminal: self.in_terminal(),
            setup: self
                .setup
                .allowed
                .clone()
                .filter(|_| self.new_run && self.bot.is_none())
                .map(|script| Setup {
                    project: path.to_owned(),
                    script,
                }),
        };
        chats.save_schedule_with_files(
            action,
            target,
            (&self.name, &self.prompt),
            timing,
            Some(options),
            Some(Changes {
                keep: &self.kept,
                attach: uploads,
            }),
        )
    }

    fn in_terminal(&self) -> bool {
        self.terminal
    }

    fn place_controls(&mut self, ui: &mut Ui, store: &Store) {
        let p = theme::palette(ui.ctx());
        let (_, provider) = self.destination();
        let why = agent_report::unavailable(store.profile_dir(), provider);
        let terminal = self.in_terminal();
        ui.label("Open in").on_hover_text(PLACE_HELP);
        ui.vertical(|ui| {
            let choices = [(false, "Chat"), (true, "Terminal")];
            let choices = &choices[..if why.is_none() || terminal { 2 } else { 1 }];
            let place = ui.horizontal(|ui| controls::segmented(ui, terminal, choices));
            place.response.on_hover_text(PLACE_HELP);
            if let Some(terminal) = place.inner {
                self.terminal = terminal;
            }
            if let Some(why) = why {
                let ink = if terminal {
                    p.destructive
                } else {
                    p.muted_foreground
                };
                let text = RichText::new(format!("Terminal is not available. {why}"));
                ui.add(egui::Label::new(text.size(12.).color(ink)).wrap());
            }
        });
        ui.end_row();
    }

    fn option_controls(&mut self, ui: &mut Ui, store: &Store) {
        self.place_controls(ui, store);
        let p = theme::palette(ui.ctx());
        let help = if self.in_terminal() {
            TERMINAL_SESSION_HELP
        } else {
            SESSION_HELP
        };
        ui.label("Session").on_hover_text(help);
        ui.vertical(|ui| {
            let reuse = self.reuse_session && !self.new_run;
            let choices = [(false, "Fresh"), (true, "Reuse")];
            let session = ui.horizontal(|ui| controls::segmented(ui, reuse, &choices));
            session.response.on_hover_text(help);
            if let Some(reuse) = session.inner {
                self.reuse_session = reuse;
                if reuse {
                    // Orca's Reuse goes back to the selected workspace.
                    self.set_new_run(false, &[]);
                }
            }
            if reuse && !self.extra_args.trim().is_empty() {
                ui.colored_label(
                    p.destructive,
                    "Extra arguments require a fresh session for every run.",
                );
            }
        });
        ui.end_row();
        let caption = ui.label("Grace").on_hover_text(GRACE_HELP);
        let combo = egui::ComboBox::from_id_salt("automation-grace")
            .selected_text(grace_words(self.grace))
            .show_ui(ui, |ui| {
                for minutes in GRACE {
                    let words = grace_words(Some(minutes));
                    ui.selectable_value(&mut self.grace, Some(minutes), words);
                }
            })
            .response
            .on_hover_text(GRACE_HELP);
        controls::label_combo(&combo, caption.id);
        ui.end_row();
        let caption = ui.label("Precheck");
        ui.add(
            egui::TextEdit::multiline(&mut self.precheck)
                .hint_text("gh pr list --json number -q '.[0].number'")
                .desired_rows(1)
                .desired_width(300.),
        )
        .labelled_by(caption.id)
        .on_hover_text(
            "Runs in the workspace, or in the project for New run, before each scheduled run. The agent starts only if it exits with 0. Run now skips it.",
        );
        ui.end_row();
        if !self.precheck.trim().is_empty() {
            let caption = ui.label("Timeout");
            let shown = TIMEOUTS
                .iter()
                .find(|(seconds, _)| *seconds == self.precheck_seconds)
                .map_or_else(
                    || format!("{} sec", self.precheck_seconds),
                    |(_, label)| (*label).to_owned(),
                );
            let combo = egui::ComboBox::from_id_salt("automation-precheck-timeout")
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for (seconds, label) in TIMEOUTS {
                        ui.selectable_value(&mut self.precheck_seconds, seconds, label);
                    }
                });
            controls::label_combo(&combo.response, caption.id);
            ui.end_row();
        }
        let (_, provider) = self.destination();
        let caption = ui.label("Extra agent arguments");
        ui.vertical(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.extra_args)
                    .hint_text(match provider {
                        Provider::Claude => "--model opus --effort high --add-dir docs",
                        Provider::Codex => "-m model-id -c model_reasoning_effort=high",
                        _ => "",
                    })
                    .desired_width(300.),
            )
            .labelled_by(caption.id)
            .on_hover_text("Added to the agent's command for each run of this automation.");
            if let Err(error) = check_extra_args(provider, &self.extra_args) {
                ui.colored_label(p.destructive, error.to_string());
            }
        });
        ui.end_row();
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
                // Terminal exposes a personal bot's role in process arguments.
                self.terminal = false;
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
                                self.terminal &= chosen;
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
            let caption = ui.label("Agent");
            let combo = egui::ComboBox::from_id_salt("automation-agent")
                .selected_text(format!("{:?}", self.provider))
                .show_ui(ui, |ui| {
                    for provider in providers {
                        ui.selectable_value(&mut self.provider, *provider, format!("{provider:?}"));
                    }
                });
            controls::label_combo(&combo.response, caption.id);
            ui.end_row();
            let caption = ui.label("Workspace");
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
            let combo = egui::ComboBox::from_id_salt("automation-workspace")
                .selected_text(&title)
                .width(300.)
                .truncate()
                .show_ui(ui, |ui| {
                    for choice in places.iter().filter(|p| !p.bare) {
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
            controls::label_combo(&combo, caption.id);
            ui.end_row();
        }
    }

    fn set_new_run(&mut self, new_run: bool, places: &[Place]) {
        self.new_run = new_run;
        self.reuse_session &= !new_run;
        if !new_run {
            // Another workspace may be chosen next, and its project has other branches.
            self.base.clear();
            self.base_picker = Default::default();
            self.setup = Default::default();
            if let Some(bare) = selected(places, &self.workspace).filter(|p| p.bare) {
                let worktrees = || places.iter().filter(|p| !p.bare);
                let own = worktrees().find(|p| p.project.path == bare.project.path);
                if let Some(place) = own.or_else(|| worktrees().next()) {
                    self.workspace.clone_from(&place.workspace);
                }
            }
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
        let caption = ui.label("Project");
        let current = selected(places, &self.workspace).filter(|p| p.new_run_project());
        let title = current.map_or("Choose a Git project", |p| p.project.name.as_str());
        let combo = egui::ComboBox::from_id_salt("automation-project")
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
                        // A branch of one project means nothing in another, nor does its script.
                        self.base.clear();
                        self.base_picker = Default::default();
                        self.setup = Default::default();
                    }
                }
            });
        controls::label_combo(&combo.response, caption.id);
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
        self.setup.show(ui, store, project, &self.base);
    }

    fn timing_controls(&mut self, ui: &mut Ui) {
        let caption = ui.label("Schedule");
        let combo = egui::ComboBox::from_id_salt("automation-preset")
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
        controls::label_combo(&combo.response, caption.id);
        ui.end_row();
        match self.preset {
            Preset::Interval => {
                let caption = ui.label("Every");
                ui.add(
                    egui::DragValue::new(&mut self.seconds)
                        .range(1..=366 * 24 * 3600)
                        .suffix(" seconds"),
                )
                .labelled_by(caption.id);
                ui.end_row();
            }
            Preset::Custom => {
                let caption = ui.label("Cron or RRULE");
                ui.add(
                    egui::TextEdit::singleline(&mut self.cron)
                        .hint_text("0 9 * * 1-5")
                        .desired_width(300.),
                )
                .labelled_by(caption.id);
                ui.end_row();
            }
            Preset::Hourly => {
                let caption = ui.label("Minute");
                ui.add(egui::DragValue::new(&mut self.minute).range(0..=59))
                    .labelled_by(caption.id);
                ui.end_row();
            }
            _ => {
                if self.preset == Preset::Weekly {
                    let caption = ui.label("Day");
                    let combo = egui::ComboBox::from_id_salt("automation-weekday")
                        .selected_text(WEEKDAYS[usize::from(self.weekday)])
                        .show_ui(ui, |ui| {
                            for (index, day) in WEEKDAYS.iter().enumerate() {
                                ui.selectable_value(&mut self.weekday, index as u8, *day);
                            }
                        });
                    controls::label_combo(&combo.response, caption.id);
                    ui.end_row();
                }
                ui.label("Time");
                ui.horizontal(|ui| {
                    let hour = ui.add(egui::DragValue::new(&mut self.hour).range(0..=23));
                    controls::name(&hour, "Hour");
                    ui.label(":");
                    let minute = ui.add(egui::DragValue::new(&mut self.minute).range(0..=59));
                    controls::name(&minute, "Minute");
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
            .on_hover_text("Leave it empty to follow this computer, or use an IANA zone such as Asia/Seoul or UTC.");
            ui.end_row();
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        store: &Store,
        sessions: &ruca_sessions::Store,
        places: &[Place],
        providers: &[Provider],
        bots: &[BotTarget],
    ) -> (bool, bool) {
        let p = theme::palette(ctx);
        let mut save = false;
        let editing = self.original.is_some();
        let saving = self.saving.is_some();
        // Undo stays with the fields of this automation.
        let original = self.original.as_ref().map(|schedule| schedule.id);
        let modal = egui::Modal::new(egui::Id::new(("automation-editor", original)))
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
                let mut can_send = true;
                egui::ScrollArea::vertical()
                    .max_height((ctx.screen_rect().height() - 160.).clamp(160., 620.))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if saving {
                            ui.disable();
                        }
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
                        let field = ui.add(
                            egui::TextEdit::multiline(&mut self.prompt)
                                .hint_text("Prompt")
                                .desired_rows(5)
                                .desired_width(f32::INFINITY),
                        );
                        self.previews.edit(ui, sessions, &mut self.kept);
                        if !self.in_terminal() || !self.files.is_empty() {
                            self.files.show(
                                ui, sessions, &field, "this automation",
                                "Saving keeps a copy of each file. Every Chat run receives that saved version, even if the original changes.",
                            );
                        }
                        egui::Grid::new("automation-editor-fields")
                            .num_columns(2)
                            .spacing([12., 8.])
                            .show(ui, |ui| {
                                self.target_controls(ui, store, places, providers, bots);
                                self.timing_controls(ui);
                                self.option_controls(ui, store);
                            });
                        if let Some(bot) = &self.bot {
                            if self.in_terminal() {
                                can_send = super::bot_terminal_preview(ui, bot, &self.prompt);
                            } else {
                                ui.weak(
                                    "Runs use this bot’s workspace, agent, role and saved memory.",
                                );
                            }
                        }
                        if self.in_terminal() && (!self.files.is_empty() || !self.kept.is_empty()) {
                            can_send = false;
                            ui.colored_label(
                                p.status_warning,
                                "Choose Chat to send these files, or remove them before saving.",
                            );
                        }
                        if self.transfer() {
                            let current = self.file_target();
                            let mut allowed = self.approved_target == Some(current);
                            let destination = self.bot.as_ref().map_or_else(
                                || self.workspace.display().to_string(), |bot| bot.name.clone(),
                            );
                            let label = format!("Send the saved files to {destination} on future runs");
                            if ui.checkbox(&mut allowed, label).changed() {
                                self.approved_target = allowed.then_some(current);
                            }
                            can_send &= allowed;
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
                let available = selected(places, folder).is_some_and(|p| {
                    match self.new_run && self.bot.is_none() {
                        true => p.new_run_project(),
                        false => !p.bare,
                    }
                }) && providers.contains(&provider)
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
                let ready = !saving
                    && !self.previews.confirming()
                    && self.files.ready()
                    && can_send
                    && available
                    && (!self.in_terminal()
                        || agent_report::unavailable(store.profile_dir(), provider).is_none())
                    && !self.name.trim().is_empty()
                    && !self.prompt.trim().is_empty()
                    && (self.preset == Preset::Interval || !self.expression().is_empty());
                ui.horizontal(|ui| {
                    save = controls::primary_button(
                        ui,
                        ready,
                        match editing {
                            _ if saving => "Saving…",
                            true => "Save Changes",
                            false => "Create",
                        },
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

/// Keep interval and named timezone schedules intact when editing a label. The field is empty for
/// one that follows this computer.
pub(super) fn editor_for(row: &Row) -> Editor {
    let mut editor = Editor::new(&row.workspace, row.provider, None, row.bot.clone());
    editor.original = Some(row.schedule.clone());
    editor.kept = row.schedule.files.clone();
    editor.name = row.schedule.name.clone();
    editor.prompt = row.schedule.prompt.clone();
    editor.timezone = row.schedule.timezone.clone().unwrap_or_default();
    let options = &row.schedule.options;
    editor.grace = options.grace_minutes;
    if let Some(precheck) = &options.precheck {
        editor.precheck = precheck.command.clone();
        editor.precheck_seconds = precheck.timeout_seconds;
    }
    editor.extra_args = options.extra_args.clone().unwrap_or_default();
    editor.reuse_session = options.reuse_session;
    editor.terminal = options.terminal;
    if let Some(new_run) = &row.schedule.new_run {
        editor.new_run = true;
        editor.base = new_run.base.clone().unwrap_or_default();
        // Allowed for one project only, which an earlier Ruca may have changed.
        let setup = options.setup.as_ref();
        editor.setup.allowed = setup
            .filter(|setup| setup.project == row.workspace)
            .map(|setup| setup.script.clone());
    }
    editor.previous_target = Some(editor.file_target());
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
    use crate::{automations::settled, tests::window};
    use egui_kittest::kittest::Queryable;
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
    fn every_control_has_a_name() {
        let mut silent = vec![];
        for (preset, new_run) in [
            (Preset::Weekly, false),
            (Preset::Hourly, true),
            (Preset::Interval, false),
            (Preset::Custom, false),
        ] {
            let mut editor = Editor::new(Path::new("/w"), Provider::Codex, None, None);
            (editor.preset, editor.new_run) = (preset, new_run);
            editor.precheck = "true".into();
            let places = [Place {
                project: Project {
                    name: "app".into(),
                    path: "/w".into(),
                    kind: ProjectKind::Git,
                },
                workspace: "/w".into(),
                label: "app".into(),
                bare: false,
            }];
            let root = tempfile::tempdir().unwrap();
            let sessions = ruca_sessions::Store::at(root.path()).unwrap();
            let mut h = egui_kittest::Harness::builder()
                .with_size(egui::vec2(900., 1200.))
                .build_state(
                    move |ctx, editor: &mut Editor| {
                        let store = Store::new("unused".into());
                        editor.show(ctx, &store, &sessions, &places, &[Provider::Codex], &[]);
                    },
                    editor,
                );
            h.run_steps(4);
            silent.extend(crate::focus::tests::nameless(&h));
        }
        assert!(silent.is_empty(), "{silent:#?}");
    }

    #[test]
    fn what_is_pressed_in_the_list_is_a_button() -> io::Result<()> {
        use egui::accesskit::Role;
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let app = h.state_mut();
        let cwd = app.workspace.clone().unwrap();
        let provider = Provider::Codex;
        app.sessions.chats()?.save_local_schedule(
            Save::Create { enabled: false },
            Target::Workspace {
                cwd: &cwd,
                provider,
            },
            "Nightly audit",
            "Review the workspace",
            Timing::Interval(3600),
        )?;
        app.page = crate::Page::Automations;
        settled(&mut h);
        h.get_by_role_and_label(Role::Button, "Last run");
        h.get_by_role_and_label(Role::Button, "Nightly audit")
            .click();
        h.run_steps(3);
        h.get_by_label("Edit");
        Ok(())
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
            let (rows, ..) = super::super::read(&chats)?;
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

    #[cfg(unix)]
    #[test]
    fn a_target_on_a_silent_disk_is_saved_later_and_not_after_the_editor_closed() -> io::Result<()>
    {
        use crate::reach::tests::{Away, profile};
        let root = tempfile::tempdir()?;
        let store = profile(root.path(), &["alpha"], "alpha")?;
        let sessions = ruca_sessions::Store::at(&root.path().join("sessions"))?;
        let project = store.list()?.remove(0);
        let path = project.path.clone();
        let places = [Place {
            project,
            workspace: path.clone(),
            label: "alpha".into(),
            bare: false,
        }];
        let (ctx, providers) = (egui::Context::default(), [Provider::Codex]);
        let started = |name: &str| {
            let mut editor = Editor::new(&path, Provider::Codex, None, None);
            (editor.name, editor.prompt) = (name.into(), "Look".into());
            editor.start_save(&ctx, &sessions, &store, &places, &providers);
            assert!(editor.saved(Duration::from_millis(50)).is_none());
            editor
        };
        let away = Away::new(&path)?;
        let (mut kept, mut closed) = (started("Kept"), started("Closed"));
        let ended = closed.saving.take().unwrap();
        drop(closed);
        // It says that it waits, and nothing can be changed or sent twice meanwhile.
        let (shown, offered) = (store.clone(), places.clone());
        let local = sessions.clone();
        let mut h = egui_kittest::Harness::builder().build_state(
            move |ctx, editor: &mut Editor| {
                let (save, _) = editor.show(ctx, &shown, &local, &offered, &providers, &[]);
                assert!(!save);
            },
            std::mem::replace(&mut kept, Editor::new(&path, Provider::Codex, None, None)),
        );
        h.run_steps(3);
        h.get_by_label("Saving…").click();
        h.run_steps(2);
        std::mem::swap(h.state_mut(), &mut kept);
        away.end()?;
        let limit = Duration::from_secs(60);
        assert_eq!(kept.saved(limit).unwrap()?.name, "Kept");
        let why = ended.settle(limit).unwrap().unwrap_err();
        assert!(why.to_string().contains("closed"), "{why}");
        assert_eq!(sessions.chats()?.schedules(None)?.len(), 1);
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
        let (rows, bots, _) = super::super::read(&chats)?;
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
        let (rows, ..) = super::super::read(&chats)?;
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
        let (rows, ..) = super::super::read(&chats)?;
        let mut edited = editor_for(&rows[0]);
        assert!(edited.preset == Preset::Weekdays);
        edited.name = "Meeting".into();
        let saved = edited.save(&chats, &app.store, &places, &providers)?;
        assert_eq!(saved.id, before.id);
        assert_eq!(saved.timezone.as_deref(), Some("Asia/Seoul"));
        assert_eq!(saved.schedule.as_deref(), Some("05  09 * * 1-5"));
        assert_eq!(saved.next_ms, before.next_ms);
        let (rows, ..) = super::super::read(&chats)?;
        let mut follow = editor_for(&rows[0]);
        follow.timezone.clear();
        let saved = follow.save(&chats, &app.store, &places, &providers)?;
        assert_eq!(saved.timezone, None);
        let (rows, ..) = super::super::read(&chats)?;
        let mut stale = editor_for(&rows[0]);
        assert!(stale.timezone.is_empty());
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
        use std::fs;
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let bin = root.path().join("bin");
        fs::create_dir(&bin)?;
        let launcher = bin.join("codex");
        fs::write(&launcher, "#!/bin/sh\nexit 7\n")?;
        crate::program::executable(&launcher)?;
        let app = h.state_mut();
        app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        let chats = app.sessions.chats()?;
        let bot = chats.register_bot(
            app.workspace.as_deref().unwrap(),
            Provider::Codex,
            role("Inspector"),
        )?;
        app.page = crate::Page::Automations;
        settled(&mut h);
        h.get_by_label("Weekday repo audit").click();
        h.run_steps(3);
        let asked = crate::unsent::tests::asked;
        assert!(asked(&h).is_empty(), "a template");
        let template = h.state().automations.editor.as_ref().unwrap();
        let template = template.prompt.clone();
        let mut change = |prompt: &str, precheck: &str| {
            let editor = h.state_mut().automations.editor.as_mut().unwrap();
            (editor.prompt, editor.precheck) = (prompt.into(), precheck.into());
            asked(&h)
        };
        let own = ["Automation: Weekday repo audit"];
        assert_eq!(change(&(template.clone() + "!"), ""), own);
        assert_eq!(change(&template, "make"), own);
        assert!(change(" ", "").is_empty());
        assert!(change(&template, "").is_empty());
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
        h.get_by_label("Create paused").scroll_to_me();
        h.run_steps(3);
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
        settled(&mut h);
        h.get_by_label("Inspector · Codex");
        h.state_mut().automation_for_bot(bot);
        settled(&mut h);
        h.get_by_label("Bot target · Inspector");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert_eq!(stored, chats.schedules(None)?);
        Ok(())
    }

    #[test]
    fn run_options_round_trip_and_arguments_the_agent_cannot_take_are_refused() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let h = window(root.path())?;
        let app = h.state();
        let cwd = app.workspace.as_deref().unwrap();
        let places = app.automation_places();
        let providers = [Provider::Codex, Provider::Claude];
        let chats = app.sessions.chats()?;
        let mut editor = Editor::new(cwd, Provider::Claude, Some(3), None);
        assert_eq!(editor.grace, Some(30));
        editor.start_paused = true;
        editor.precheck = " test -e ready\n".into();
        editor.precheck_seconds = 120;
        editor.extra_args = "--model opus".into();
        let saved = editor.save(&chats, &app.store, &places, &providers)?;
        let expected = Options {
            grace_minutes: Some(30),
            precheck: Some(Precheck {
                command: "test -e ready".into(),
                timeout_seconds: 120,
            }),
            extra_args: Some("--model opus".into()),
            reuse_session: false,
            terminal: false,
            setup: None,
        };
        assert_eq!(saved.options, expected);
        let reopen = || {
            let (rows, ..) = super::super::read(&chats).unwrap();
            editor_for(rows.iter().find(|r| r.schedule.id == saved.id).unwrap())
        };
        let mut edit = reopen();
        edit.name = "Renamed".into();
        edit.extra_args = "--dangerously-skip-permissions".into();
        let error = edit.save(&chats, &app.store, &places, &providers);
        assert!(error.unwrap_err().to_string().contains("isn't allowed"));
        edit.extra_args = "--model opus".into();
        let renamed = edit.save(&chats, &app.store, &places, &providers)?;
        assert_eq!(renamed.options, expected);
        let mut edit = reopen();
        edit.precheck = " ".into();
        edit.extra_args.clear();
        edit.grace = Some(0);
        edit.reuse_session = true;
        let cleared = edit.save(&chats, &app.store, &places, &providers)?;
        assert_eq!(
            cleared.options,
            Options {
                grace_minutes: Some(0),
                precheck: None,
                extra_args: None,
                reuse_session: true,
                terminal: false,
                setup: None,
            }
        );
        assert!(reopen().reuse_session);
        Ok(())
    }

    #[test]
    fn the_editor_and_the_details_show_the_run_options() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let app = h.state();
        let cwd = app.workspace.clone().unwrap();
        let chats = app.sessions.chats()?;
        let saved = chats.save_schedule(
            Save::Create { enabled: false },
            Target::Workspace {
                cwd: &cwd,
                provider: Provider::Claude,
            },
            "Audit",
            "Audit",
            Timing::Interval(3600),
            Some(Options {
                precheck: Some(Precheck {
                    command: "test -e ready".into(),
                    timeout_seconds: 60,
                }),
                extra_args: Some("--model opus".into()),
                ..Default::default()
            }),
        )?;
        h.state_mut().page = crate::Page::Automations;
        h.state_mut().automations.read_at = None;
        h.state_mut().automations.selected = Some(saved.id);
        settled(&mut h);
        for text in ["12 hours", "Enabled, 60s", "--model opus", "Fresh each run"] {
            h.get_by_label(text);
        }
        h.get_by_label("Edit").click();
        h.run_steps(4);
        for text in ["Grace", "Timeout"] {
            h.get_by_label(text);
        }
        let field = h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Precheck");
        assert_eq!(field.value().as_deref(), Some("test -e ready"));
        h.get_by_label("Reuse").scroll_to_me();
        h.run_steps(3);
        let pos = h.get_by_label("Reuse").rect().center();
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
        h.run_steps(3);
        assert!(h.state().automations.editor.as_ref().unwrap().reuse_session);
        h.get_by_label("Extra arguments require a fresh session for every run.");
        let page = &mut h.state_mut().automations;
        page.editor.as_mut().unwrap().extra_args = "--print".into();
        h.run_steps(3);
        h.get_by_label(
            "\"--print\" isn't allowed in extra arguments for Claude. Allowed: --model, --effort, --add-dir.",
        );
        Ok(())
    }

    #[test]
    fn a_bare_repository_is_offered_for_new_runs_only() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = crate::provision::adding::tests::bare(root.path())?;
        let mut h = window(root.path())?;
        let store = h.state().store.clone();
        let project = store.add(&folder)?;
        let worktree = store.create_worktree(&project, "feature", None)?;
        h.state_mut().projects = store.list()?;
        h.state_mut().listings_stale = true;
        crate::provision::tests::until(&mut h, |app| {
            app.listings.contains_key(&project.path) && app.readings.idle()
        });
        let app = h.state();
        let places = app.automation_places();
        let chats = app.sessions.chats()?;
        let provider = Provider::Codex;
        let mut editor = Editor::new(&worktree.path, provider, None, None);
        editor.name = "Audit".into();
        editor.prompt = "Audit".into();
        editor.start_paused = true;
        // New run changes to the repository and leaves it again.
        editor.set_new_run(true, &places);
        assert_eq!(editor.workspace, project.path);
        editor.base = "main".into();
        editor.set_new_run(false, &places);
        assert_eq!(editor.workspace, worktree.path);
        // Without that nothing is to run in its own folder.
        editor.workspace.clone_from(&project.path);
        assert!(editor.save(&chats, &store, &places, &[provider]).is_err());
        assert!(chats.schedules(None)?.is_empty());
        editor.set_new_run(true, &places);
        let saved = editor.save(&chats, &store, &places, &[provider])?;
        assert!(saved.new_run.is_some());
        assert_eq!(chats.bot(saved.bot)?.cwd, project.path.canonicalize()?);
        let (rows, ..) = super::super::read(&chats)?;
        assert!(editor_for(&rows[0]).new_run);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn terminal_is_offered_only_where_ruca_hears_that_the_agent_is_done() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let app = h.state();
        let cwd = app.workspace.clone().unwrap();
        let profile = app.store.profile_dir().to_owned();
        let places = app.automation_places();
        let providers = [Provider::Claude, Provider::Gemini];
        let chats = app.sessions.chats()?;
        let mut editor = Editor::new(&cwd, Provider::Claude, Some(0), None);
        editor.start_paused = true;
        assert!(!editor.terminal, "Chat is the default");
        let store = app.store.clone();
        let app = h.state_mut();
        app.page = crate::Page::Automations;
        app.automations.editor = Some(editor);
        h.run_steps(4);
        // Without the hooks nobody would hear it.
        assert!(h.query_by_label("Terminal").is_none());
        let why = "Terminal is not available. Turn on Agent status hooks in Settings: they tell Ruca when this agent is done in a terminal.";
        h.get_by_label(why);
        agent_report::set_script(&profile, true)?;
        h.run_steps(3);
        assert!(h.query_by_label(why).is_none());
        let pos = h.get_by_label("Terminal").rect().center();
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
        h.run_steps(3);
        h.get_by_label("Reuse");
        let mut editor = h.state_mut().automations.editor.take().unwrap();
        assert!(editor.terminal);
        editor.reuse_session = true;
        let saved = editor.save(&chats, &store, &places, &providers)?;
        assert!(saved.options.terminal && saved.options.reuse_session);
        let (rows, ..) = super::super::read(&chats)?;
        let mut edit = editor_for(&rows[0]);
        assert!(edit.terminal && edit.reuse_session);
        h.state_mut().automations.read_at = None;
        h.state_mut().automations.selected = Some(saved.id);
        settled(&mut h);
        h.get_by_label("Terminal");
        // Once the hooks are installed Gemini can report the end too.
        edit.provider = Provider::Gemini;
        assert!(
            edit.save(&chats, &store, &places, &providers)?
                .options
                .terminal
        );
        edit = editor_for(&super::super::read(&chats)?.0[0]);
        edit.provider = Provider::Claude;
        agent_report::set_script(&profile, false)?;
        assert!(edit.save(&chats, &store, &places, &providers).is_err());
        edit.terminal = false;
        let chat = edit.save(&chats, &store, &places, &providers)?;
        assert!(!chat.options.terminal);
        Ok(())
    }
}
