//! Read-only inspections and locally confirmed browser proposals to a paired host.
//! No connection or reply is retained after the window closes.
mod artifacts;
mod chats;
mod cloning;
mod form;
mod inspect;
mod panes;
mod summary;
mod workers;

use eframe::egui::{self, RichText};
use form::{Edit, Form};
use inspect::{Action, Display, Pending, Reply};
use ruca_remote::{Query, Report};
use ruca_sessions::Uuid;
use std::{path::PathBuf, sync::atomic::Ordering};
use tokio::sync::oneshot;

// A worker or chat response can sit in the channel through suspension.
// Start its lifetime before I/O and expire on either clock.
fn current_snapshot(
    checked: (std::time::Instant, std::time::SystemTime),
    ctx: &egui::Context,
) -> bool {
    const EXPIRE: std::time::Duration = std::time::Duration::from_secs(50);
    let Ok(wall) = checked.1.elapsed() else {
        return false;
    };
    let Some(since) = std::time::Instant::now().checked_duration_since(checked.0) else {
        return false;
    };
    let age = wall.max(since);
    if age >= EXPIRE {
        return false;
    }
    ctx.request_repaint_after(EXPIRE - age);
    true
}

enum RowChoice {
    Tab(Form),
    Read(Action),
}

#[derive(Default)]
pub struct Remote {
    pub open: bool,
    file: Option<PathBuf>,
    ssh: String,
    host_key: Option<String>,
    selected: Option<String>,
    environments: Vec<(String, ruca_workspace::Environment)>,
    pending: Option<Pending>,
    reply: Option<Reply>,
    artifacts: Option<artifacts::Reader>,
    panes: Option<panes::Reader>,
    workers: Option<workers::Reader>,
    chats: Option<chats::Reader>,
    cloning: Option<cloning::Dialog>,
    form: Form,
    fields: Uuid,
    route_field: Uuid,
    editing_connection: bool,
    return_to_top: bool,
}

impl Remote {
    /// A picked destination can outlive an individual status request. Its
    /// presence does not establish a connection or change the local profile.
    pub(crate) fn has_destination(&self) -> bool {
        self.file.is_some()
    }

    fn choose(&mut self, form: Form) {
        self.form = form;
        self.artifacts = None;
        self.panes = None;
        self.workers = None;
        self.chats = None;
        self.cloning = None;
        self.return_to_top = true;
        self.editing_connection = false;
        // A different host or action must not inherit text, focus or undo history.
        self.fields = Uuid::new_v4();
        self.pending = None;
        self.reply = None;
    }

    fn destination(&mut self, file: PathBuf, env: Option<(String, String, Option<String>)>) {
        self.choose(Form::None);
        let changing = self.file.replace(file).is_some();
        self.route_field = Uuid::new_v4();
        if let Some((name, key, ssh)) = env {
            self.selected = Some(name);
            self.host_key = Some(key);
            self.ssh = ssh.unwrap_or_default();
        } else {
            if changing {
                self.ssh.clear();
            }
            self.selected = None;
            self.host_key = None;
        }
    }

    fn request(&mut self, action: Action, ctx: &egui::Context) {
        if self.pending.is_some() {
            return;
        }
        if !matches!(
            action,
            Action::Panel { .. } | Action::Tidy(_) | Action::Clone(_)
        ) {
            self.choose(Form::None);
        }
        match &action {
            Action::Artifacts(request) => self.artifacts = Some(artifacts::Reader::new(request)),
            Action::Panes(request) => self.panes = Some(panes::Reader::new(request)),
            Action::Workers(request) => self.workers = Some(workers::Reader::new(request)),
            Action::Chats(request) => self.chats = Some(chats::Reader::new(request)),
            _ => (),
        }
        if let Some(path) = self.file.as_deref() {
            self.reply = None;
            self.pending = Some(inspect::start(
                ctx,
                path,
                &self.ssh,
                self.host_key.clone(),
                action,
            ));
        }
    }

    pub fn open(&mut self, store: &ruca_workspace::Store) {
        match store.environments() {
            Ok(envs) => self.environments = envs.into_iter().collect(),
            Err(_) => self.reply = Some(Err("Could not read saved environments.")),
        }
        if self.route_field.is_nil() {
            self.route_field = Uuid::new_v4();
        }
        self.open = true;
    }

    fn poll(&mut self) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        // A worker or connection can disappear after publication. Only a
        // confirmed refusal or cancellation makes the outcome certain.
        let missing = |reason| {
            if self.cloning.as_ref().is_some_and(cloning::Dialog::running) {
                Ok(Display::Clone(cloning::Receipt::Finished(
                    ruca_remote::repo_clone::Outcome::Unconfirmed,
                )))
            } else {
                Err(reason)
            }
        };
        let value = match pending.receiver.try_recv() {
            Ok(Ok((key, _))) if self.host_key.as_ref().is_some_and(|pin| *pin != key) => {
                missing("The selected host changed. Check the connection again.")
            }
            Ok(Ok((key, display))) => {
                self.host_key = Some(key);
                Ok(display)
            }
            Ok(Err(error)) => Err(error),
            Err(oneshot::error::TryRecvError::Closed) => {
                missing("The request stopped unexpectedly.")
            }
            Err(oneshot::error::TryRecvError::Empty) => return,
        };
        self.return_to_top = true;
        if let Some(reader) = &mut self.artifacts
            && let Ok(Display::Artifacts(_, checked)) = &value
        {
            reader.received(*checked);
        }
        if let Some(reader) = &mut self.workers
            && let Ok(Display::Workers(view)) = &value
        {
            reader.received(view);
        }
        if let Some(reader) = &mut self.chats
            && let Ok(Display::Chats(view)) = &value
        {
            reader.received(view);
        }
        if let Some(dialog) = &mut self.cloning {
            dialog.receive(value);
            self.reply = None;
        } else {
            self.reply = Some(value);
        }
        self.pending = None;
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        self.poll();
        if match &self.reply {
            Some(Ok(Display::Workers(view))) => !view.current(ctx),
            Some(Ok(Display::Chats(view))) => !view.current(ctx),
            _ => false,
        } {
            self.reply = Some(Err("This snapshot expired. Refresh to check access again."));
            self.return_to_top = true;
        }
        if let Some(reader) = &mut self.artifacts
            && let Some(Ok(Display::Artifacts(content, _))) = &self.reply
            && let (Some(path), Some(key)) = (self.file.as_deref(), self.host_key.as_deref())
            && let Err(error) = reader.check(ctx, path, &self.ssh, key, content)
        {
            reader.stop_checking();
            self.reply = Some(Err(error));
            self.return_to_top = true;
        }
        let mut open = true;
        // The toolkit sizes the contents separately from the title and window frame.
        let room = (ctx.screen_rect().size() - egui::vec2(54., 108.)).max(egui::vec2(210., 88.));
        egui::Window::new("Remote runtime")
            .open(&mut open)
            .default_size(egui::vec2(580., 470.).min(room))
            .min_size(egui::vec2(210., 88.))
            .max_size(room)
            .vscroll(true)
            .show(ctx, |ui| self.body(ui));
        if !open {
            *self = Self::default();
        }
    }

    fn source(&mut self, ui: &mut egui::Ui) {
        if !self.environments.is_empty() {
            let mut selection = None;
            ui.menu_button("Saved environments", |ui| {
                for (name, env) in &self.environments {
                    if ui.button(name).clicked() {
                        selection = Some((
                            env.pairing_file.clone(),
                            (name.clone(), env.host_key.clone(), env.ssh.clone()),
                        ));
                        ui.close();
                    }
                }
            });
            if let Some((file, env)) = selection {
                self.destination(file, Some(env));
            }
        }
        let label = if self.file.is_some() {
            "Change access-link file…"
        } else {
            "Choose access-link file…"
        };
        let choose = ui.button(label).clicked();
        if let Some(path) = crate::picker::file(ui.ctx(), "remote-runtime-link", choose, None) {
            self.destination(path, None);
        }
        let label = ui.label("SSH host (optional)");
        let route = ui
            .add(egui::TextEdit::singleline(&mut self.ssh).id_salt(self.route_field))
            .labelled_by(label.id);
        if route.changed() {
            // Retain the pinned key. Changing a route is not permission to switch hosts.
            self.choose(Form::None);
            self.editing_connection = true;
            self.return_to_top = false;
            route.scroll_to_me(None);
            self.selected = None;
        }
    }

    /// A short reference helps distinguish two picked links without showing a link or
    /// a filename. Each request still checks the entire public key on the worker.
    fn host_label(&self) -> Option<String> {
        let key = self.host_key.as_deref()?;
        let short = &crate::document::kept::digest(key.as_bytes())[..12];
        let name = self
            .selected
            .as_deref()
            .filter(|name| ruca_workspace::redact::shown(name) == *name)
            .unwrap_or("Selected host");
        let route = if self.ssh.trim().is_empty() {
            "Direct"
        } else {
            "SSH"
        };
        Some(format!("{name} · {route} · {short}"))
    }

    fn actions(&mut self, ui: &mut egui::Ui, busy: bool) {
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (query, label) in [
                    (Query::Status, "Status"),
                    (Query::Repositories, "Projects"),
                    (Query::Worktrees, "Worktrees"),
                    (Query::Activity, "Activity"),
                ] {
                    if ui.button(label).clicked() {
                        self.request(Action::Catalog(query), ui.ctx());
                    }
                }
                if self.host_key.is_some() && ui.button("Chats").clicked() {
                    self.request(Action::Chats(Box::new(chats::Request::list())), ui.ctx());
                }
                if ui.button("Accounts").clicked() {
                    self.request(Action::Accounts, ui.ctx());
                }
            });
            if self.host_key.is_some() {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Clone project…").clicked() {
                        self.choose(Form::None);
                        self.cloning = Some(cloning::Dialog::default());
                    }
                    if ui.button("Bot memory…").clicked() {
                        self.choose(Form::Bot(String::new()));
                    }
                    if ui.button("Plugin panel…").clicked() {
                        self.choose(Form::Plugin {
                            plugin: String::new(),
                            panel: String::new(),
                        });
                    }
                    if ui.button("Request tab…").clicked() {
                        self.choose(Form::Browser(Default::default()));
                    }
                    if ui
                        .button("Clear")
                        .on_hover_text("Clear the current form and results")
                        .clicked()
                    {
                        self.choose(Form::None);
                    }
                });
            } else {
                ui.weak("Read Status before entering a bot ID, plugin panel or address.");
            }
        });
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        if std::mem::take(&mut self.return_to_top) {
            ui.scroll_to_cursor(Some(egui::Align::Min));
        }
        let busy = self.pending.is_some();
        let short = ui.available_width() < 480. || ui.clip_rect().height() < 380.;
        let detail = short
            && (busy
                || self.reply.is_some()
                || self.artifacts.is_some()
                || self.panes.is_some()
                || self.workers.is_some()
                || self.chats.is_some()
                || self.cloning.is_some()
                || !matches!(self.form, Form::None));
        let has_form = !matches!(self.form, Form::None);
        if self.host_key.is_some() || detail {
            ui.horizontal_wrapped(|ui| {
                if detail && !busy && !self.editing_connection && ui.button("All views").clicked() {
                    self.choose(Form::None);
                }
                if self.host_key.is_some() && !busy {
                    let label = if self.editing_connection {
                        "Hide connection"
                    } else {
                        "Connection…"
                    };
                    if ui.button(label).clicked() {
                        // Opening connection settings alone keeps the draft. An
                        // actual link, environment or route change retires it.
                        self.editing_connection = !self.editing_connection;
                        self.return_to_top = true;
                    }
                }
                if detail
                    && has_form
                    && !self.editing_connection
                    && self.reply.is_some()
                    && ui.button("Edit details").clicked()
                {
                    self.reply = None;
                    self.return_to_top = true;
                }
                if !short && let Some(reference) = self.host_label() {
                    ui.weak(reference);
                }
            });
            if short && let Some(reference) = self.host_label() {
                ui.add(egui::Label::new(RichText::new(reference).weak()).wrap());
            }
        }
        if !busy && ((self.host_key.is_none() && !detail) || self.editing_connection) {
            self.source(ui);
            if self.editing_connection && self.host_key.is_some() {
                return;
            }
        }
        if self.has_destination() && !detail {
            self.actions(ui, busy);
        }
        if self.cloning.is_some() {
            let Some(label) = self.host_label() else {
                self.choose(Form::None);
                return;
            };
            if let Some(dialog) = &mut self.cloning {
                let change = ui.push_id(self.fields, |ui| dialog.show(ui, &label)).inner;
                match change {
                    cloning::Change::Back => self.choose(Form::None),
                    cloning::Change::Request(action) => self.request(action, ui.ctx()),
                    cloning::Change::StopReview => self.pending = None,
                    cloning::Change::Stay => (),
                }
                return;
            }
        }
        let show_result = detail && (busy || self.reply.is_some());
        if !matches!(self.form, Form::None) && !show_result {
            let host = self.host_label();
            ui.separator();
            let change = ui
                .push_id(self.fields, |ui| self.form.show(ui, busy, host.as_deref()))
                .inner;
            match change {
                Edit::None => (),
                Edit::Changed => {
                    self.reply = None;
                    self.pending = None;
                }
                Edit::Request(action) => self.request(action, ui.ctx()),
            }
        }
        if let Some(pending) = &self.pending {
            let tab = pending.submitted.is_some();
            let skipping = self.chats.as_ref().is_some_and(chats::Reader::skipping);
            let message = match &pending.submitted {
                Some(sent) if sent.load(Ordering::Acquire) => {
                    "Waiting for local approval on the host…"
                }
                Some(_) => "Sending the browser request…",
                None => self
                    .chats
                    .as_ref()
                    .and_then(chats::Reader::waiting)
                    .unwrap_or("Reading from host…"),
            };
            let cancel = ui
                .horizontal_wrapped(|ui| {
                    crate::motion::spinner(ui);
                    ui.label(message);
                    ui.button(if tab || skipping {
                        "Stop waiting"
                    } else {
                        "Cancel request"
                    })
                    .clicked()
                })
                .inner;
            if cancel {
                self.pending = None;
                if skipping {
                    self.reply = Some(Err(
                        "Stopped waiting. The host may have saved this skip. Refresh to check the current card.",
                    ));
                } else if tab {
                    self.reply = Some(Err(
                        "Stopped waiting. A tab the host already opened will stay open.",
                    ));
                }
            }
        }
        if self.pending.is_some() {
            return;
        }
        let action = if let Some(reader) = &mut self.artifacts {
            reader.show(ui, self.reply.as_ref())
        } else if let Some(reader) = &mut self.panes {
            reader.show(ui, self.reply.as_ref())
        } else if let Some(reader) = &mut self.workers {
            reader.show(ui, self.reply.as_ref())
        } else if let Some(reader) = &mut self.chats {
            reader.show(ui, self.reply.as_ref())
        } else {
            self.show_reply(ui, busy);
            return;
        };
        if let Some(action) = action {
            self.request(action, ui.ctx());
        }
    }

    fn show_reply(&mut self, ui: &mut egui::Ui, busy: bool) {
        match &self.reply {
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, *error);
            }
            Some(Ok(Display::Accounts(accounts))) => accounts.show(ui),
            Some(Ok(Display::Tidy(status))) => status.show(ui),
            Some(Ok(Display::Panel(panel))) => {
                ui.separator();
                ui.weak("Read-only preview from the paired host");
                crate::plugins::panels::shared(ui, panel);
            }
            Some(Ok(Display::Decision(status))) => {
                ui.separator();
                ui.label(*status);
            }
            Some(Ok(Display::Catalog(kind, report, runtime))) => {
                let worktrees =
                    matches!(kind, Query::Worktrees) && self.host_key.is_some() && !busy;
                match Self::report(ui, report, worktrees, runtime.as_deref()) {
                    Some(RowChoice::Tab(form)) => self.choose(form),
                    Some(RowChoice::Read(action)) => self.request(action, ui.ctx()),
                    None => (),
                }
            }
            Some(Ok(
                Display::Artifacts(..)
                | Display::Panes(_)
                | Display::Workers(_)
                | Display::Chats(_)
                | Display::Clone(_),
            ))
            | None => (),
        }
    }

    fn row_actions(ui: &mut egui::Ui, path: &str, runtime: Option<&str>) -> Option<RowChoice> {
        if let Some(runtime) = runtime {
            if ui.button("Workers…").clicked() {
                return Some(RowChoice::Read(Action::Workers(Box::new(
                    workers::Request::first(path, runtime),
                ))));
            }
            if ui.button("Terminals…").clicked() {
                return Some(RowChoice::Read(Action::Panes(Box::new(
                    panes::Request::first(path, runtime),
                ))));
            }
            if ui.button("Artifacts…").clicked() {
                return Some(RowChoice::Read(Action::Artifacts(
                    artifacts::Request::first(path, runtime),
                )));
            }
        }
        ui.button("Request tab here…")
            .clicked()
            .then(|| RowChoice::Tab(Form::for_worktree(path)))
    }

    fn report(
        ui: &mut egui::Ui,
        report: &Report,
        worktrees: bool,
        runtime: Option<&str>,
    ) -> Option<RowChoice> {
        ui.separator();
        let mut selected = None;
        match report {
            Report::Status(fields) => {
                ui.heading("Runtime status");
                for (name, value) in fields {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(*name);
                        ui.add(egui::Label::new(value).wrap());
                    });
                }
            }
            Report::Rows {
                title,
                rows,
                total,
                partial,
            } => {
                ui.heading(*title);
                if *total > rows.len() {
                    ui.weak(format!(
                        "Showing {} of {total} reported entries.",
                        rows.len()
                    ));
                } else if *partial {
                    ui.weak("The host returned a partial list.");
                }
                if rows.is_empty() {
                    ui.weak("No entries returned by this host.");
                }
                for (name, detail, path) in rows {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(name);
                        if !detail.is_empty() {
                            ui.weak(detail);
                        }
                    });
                    if path.is_empty() {
                        ui.weak("Full path unavailable");
                    } else {
                        ui.add(egui::Label::new(RichText::new(path).monospace()).wrap());
                        if worktrees && ui.available_width() < 480. {
                            ui.push_id(path, |ui| {
                                ui.menu_button("Actions…", |ui| {
                                    if let Some(choice) = Self::row_actions(ui, path, runtime) {
                                        selected = Some(choice);
                                        ui.close();
                                    }
                                });
                            });
                        } else if worktrees
                            && let Some(choice) = ui
                                .horizontal_wrapped(|ui| Self::row_actions(ui, path, runtime))
                                .inner
                        {
                            selected = Some(choice);
                        }
                    }
                    ui.separator();
                }
            }
        }
        selected
    }
}

#[cfg(test)]
mod tests;
