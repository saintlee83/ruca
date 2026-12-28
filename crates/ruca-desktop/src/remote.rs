use eframe::egui::{self, RichText};
use ruca_remote::{Offer, Query, Report, display_reply, inspect};
use std::path::{Path, PathBuf};
use tokio::sync::oneshot;

type Reply = Result<Report, &'static str>;
fn read_link(path: &Path) -> Result<Offer, &'static str> {
    Offer::read_file(path)
        .map_err(|_| "Select a regular file containing a valid direct runtime link.")
}

#[derive(Default)]
pub struct Remote {
    pub open: bool,
    file: Option<PathBuf>,
    ssh: String,
    host_key: Option<String>,
    environments: Vec<(String, ruca_workspace::Environment)>,
    pending: Option<oneshot::Receiver<Reply>>,
    reply: Option<Reply>,
}

impl Remote {
    /// A picked destination can outlive an individual status request. Its
    /// presence does not establish a connection or change the local profile.
    pub(crate) fn has_destination(&self) -> bool {
        self.file.is_some()
    }

    fn request(&mut self, query: Query, ctx: &egui::Context) {
        let Some(path) = self.file.clone() else {
            return;
        };
        let ssh = self.ssh.trim().to_owned();
        let pinned = self.host_key.clone();
        let (mut tx, receiver) = oneshot::channel();
        self.pending = Some(receiver);
        self.reply = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut run = || -> Reply {
                let offer = read_link(&path)?;
                if pinned
                    .as_ref()
                    .is_some_and(|k| k != &offer.pinned_host_key())
                {
                    return Err("The access link no longer matches the saved host key.");
                }
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| "Could not initialize the connection.")?;
                runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = tx.closed() => Err("Request cancelled."),
                        response = async {
                            if ssh.is_empty() {inspect(offer,query).await}
                            else {ruca_remote::ssh::inspect_via_ssh(&ssh,offer,query).await}
                        } => {
                            let response = response.map_err(|_| "The authenticated request failed. Check host availability and the access link.")?;
                            display_reply(query, &response)
                        }
                    }
                })
            };
            // Only display fields leave the worker. The access link and raw response stay local to the request.
            let reply = run();
            if tx.send(reply).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub fn open(&mut self, store: &ruca_workspace::Store) {
        match store.environments() {
            Ok(envs) => self.environments = envs.into_iter().collect(),
            Err(_) => self.reply = Some(Err("Could not read saved environments.")),
        }
        self.open = true;
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        if let Some(pending) = &mut self.pending {
            match pending.try_recv() {
                Ok(reply) => {
                    self.reply = Some(reply);
                    self.pending = None;
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.reply = Some(Err("The request stopped unexpectedly."));
                    self.pending = None;
                }
                Err(oneshot::error::TryRecvError::Empty) => (),
            }
        }
        let mut open = true;
        egui::Window::new("Remote runtime")
            .open(&mut open)
            .default_size([580.0, 380.0])
            .show(ctx, |ui| {
                if !self.environments.is_empty() {
                    ui.menu_button("Saved environments", |ui| {
                        for (name, env) in &self.environments {
                            if ui.button(name).clicked() {
                                self.file = Some(env.pairing_file.clone());
                                self.ssh = env.ssh.clone().unwrap_or_default();
                                self.host_key = Some(env.host_key.clone());
                                self.pending = None;
                                self.reply = None;
                                ui.close();
                            }
                        }
                    });
                }
                let label = if self.file.is_some() {
                    "Change access-link file…"
                } else {
                    "Choose access-link file…"
                };
                let choose = ui.button(label).clicked();
                if let Some(path) = crate::picker::file(ctx, "remote-runtime-link", choose, None) {
                    self.file = Some(path);
                    self.host_key = None;
                    self.pending = None;
                    self.reply = None;
                }
                let label = ui.label("SSH host (optional)");
                if ui
                    .text_edit_singleline(&mut self.ssh)
                    .labelled_by(label.id)
                    .changed()
                {
                    self.pending = None;
                    self.reply = None;
                }
                if self.file.is_none() {
                    return;
                }
                ui.add_enabled_ui(self.pending.is_none(), |ui| {
                    ui.horizontal(|ui| {
                        for (query, label) in [
                            (Query::Status, "Status"),
                            (Query::Repositories, "Projects"),
                            (Query::Worktrees, "Worktrees"),
                            (Query::Activity, "Activity"),
                        ] {
                            if ui.button(label).clicked() {
                                self.request(query, ctx);
                            }
                        }
                    });
                });
                if self.pending.is_some() {
                    ui.horizontal(|ui| {
                        crate::motion::spinner(ui);
                        ui.label("Reading from host…");
                    });
                }
                match &self.reply {
                    Some(Err(error)) => {
                        ui.colored_label(ui.visuals().error_fg_color, *error);
                    }
                    Some(Ok(Report::Status(fields))) => {
                        ui.separator();
                        ui.heading("Runtime status");
                        egui::Grid::new("remote-status").show(ui, |ui| {
                            for (name, value) in fields {
                                ui.label(*name);
                                ui.label(value);
                                ui.end_row();
                            }
                        });
                    }
                    Some(Ok(Report::Rows {
                        title,
                        rows,
                        total,
                        partial,
                    })) => {
                        ui.separator();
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
                        egui::ScrollArea::vertical().id_salt(title).show(ui, |ui| {
                            for (name, detail, path) in rows {
                                ui.horizontal_wrapped(|ui| {
                                    ui.strong(name);
                                    if !detail.is_empty() {
                                        ui.weak(detail);
                                    }
                                });
                                ui.label(RichText::new(path).monospace());
                                ui.separator();
                            }
                        });
                    }
                    None => (),
                }
            });
        if !open {
            *self = Self::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn plugin_settings_explain_local_scope_without_opening_the_selected_link() -> std::io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let ctx = h.ctx.clone();
        h.state_mut()
            .open_settings(&ctx, Some(crate::settings::Pane::Plugins));
        h.run_steps(3);
        assert!(h.query_by_label("Local only").is_none());
        let private = temp.path().join("private-link-name");
        h.state_mut().remote.file = Some(private.clone());
        h.run_steps(4);
        h.get_by_label("Local only");
        h.get_by_label_contains("This page manages plugins on this computer.");
        assert!(h.query_by_label_contains("private-link-name").is_none());
        assert!(h.state().remote.pending.is_none() && h.state().remote.reply.is_none());
        assert!(!private.exists());
        h.state_mut().remote = Remote::default();
        h.run_steps(2);
        assert!(h.query_by_label("Local only").is_none());
        Ok(())
    }
}
