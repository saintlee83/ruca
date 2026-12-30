//! SSH forwarding is per window, independent of the selected workspace.
//! No SSH host is contacted while reviewing the address or opening a port.
use super::*;
use ruca_remote::ssh::port::{Forward, Status};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

const LIMIT: usize = 16;
const ADD: &str = "Forward an SSH port";

struct Draft {
    destination: String,
    local: String,
    remote: String,
    saved: Option<Job<Vec<(String, String)>>>,
    hosts: Vec<(String, String)>,
    error: Option<String>,
    review: Option<Forward>,
}

impl Draft {
    fn new(ctx: &egui::Context, store: &ruca_workspace::Store) -> Self {
        let profile = store.profile_dir().to_owned();
        let store = store.clone();
        let saved = Job::on(ctx, &profile, move || {
            let hosts = store
                .environments()?
                .into_iter()
                .filter_map(|(name, env)| Some((name, env.ssh?)))
                .filter(|(_, ssh)| ruca_remote::ssh::valid_alias(ssh));
            Ok(hosts.collect())
        });
        Self {
            destination: String::new(),
            local: "3000".into(),
            remote: "3000".into(),
            saved: Some(saved),
            hosts: vec![],
            error: None,
            review: None,
        }
    }

    fn check(&self, active: &BTreeMap<u16, Running>) -> io::Result<Forward> {
        let port = |text: &str| text.trim().parse::<u16>().unwrap_or_default();
        let f = Forward::new(&self.destination, port(&self.local), port(&self.remote))?;
        if active.contains_key(&f.local()) {
            return Err(io::Error::other(
                "This port is already forwarded. Stop it or choose another port.",
            ));
        }
        Ok(f)
    }

    fn show(&mut self, ctx: &egui::Context, active: &BTreeMap<u16, Running>) -> bool {
        if let Some(found) = self.saved.as_ref().and_then(Job::poll) {
            self.saved = None;
            self.hosts = found.unwrap_or_default();
        }
        if let Some(choice) = &self.review {
            let body = format!(
                "{} → {}\n\nAny app on this computer can reach the service through this address. OpenSSH will use your SSH configuration and agent. Closing Ruca ends the forward.",
                choice.address(),
                choice.target()
            );
            match controls::confirm_always(
                ctx,
                "forward-ssh",
                "Start SSH port forwarding?",
                &body,
                "Start forwarding",
            ) {
                Some(controls::Answer::Confirm { .. }) => return true,
                Some(controls::Answer::Cancel) => self.review = None,
                None => (),
            }
            return false;
        }
        let mut read = false;
        let modal = egui::Modal::new("new-ssh-forward".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 420.);
                ui.heading(ADD);
                controls::dialog_body(ui, 140., |ui| self.fields(ui));
                ui.horizontal_wrapped(|ui| {
                    read = controls::primary_button(ui, true, "Review forwarding…").clicked();
                    if controls::ghost_button(ui, true, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        if read {
            match self.check(active) {
                Ok(choice) => self.review = Some(choice),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        modal.should_close()
    }

    fn fields(&mut self, ui: &mut Ui) {
        ui.label("SSH host");
        if !self.hosts.is_empty() {
            ui.menu_button("Saved SSH hosts", |ui| {
                for (name, host) in &self.hosts {
                    if ui.button(format!("{name} · {host}")).clicked() {
                        self.destination = host.clone();
                        ui.close();
                    }
                }
            });
        }
        let host = egui::TextEdit::singleline(&mut self.destination)
            .char_limit(512)
            .hint_text("Alias, user@host or ssh://user@host:port");
        controls::name(&ui.add(host), "SSH host address");
        for (name, port) in [
            ("Local port", &mut self.local),
            ("Remote port", &mut self.remote),
        ] {
            ui.label(name);
            let field = egui::TextEdit::singleline(port)
                .char_limit(5)
                .desired_width(90.);
            controls::name(&ui.add(field), name);
        }
        ui.weak("Both ends use 127.0.0.1. Use a known host that already accepts your SSH login without a password prompt.");
        if let Some(why) = &self.error {
            controls::dialog_error(ui, why);
        }
    }
}

struct Running {
    choice: Forward,
    status: Arc<Mutex<Status>>,
    end: Option<oneshot::Sender<()>>,
    job: Job<()>,
}

impl Running {
    fn start(ctx: &egui::Context, choice: Forward) -> Self {
        let (end, rx) = oneshot::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let (info, task, wake) = (status.clone(), choice.clone(), ctx.clone());
        let job = Job::start(ctx, move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(task.run(rx, move |status| {
                *info.lock().unwrap() = status;
                wake.request_repaint();
            }))
        });
        Self {
            choice,
            status,
            end: Some(end),
            job,
        }
    }

    fn row(&self, ui: &mut Ui, port: u16, open: &mut Option<String>) -> bool {
        let status = *self.status.lock().unwrap();
        let active = status.listening && self.end.is_some();
        let stop = ui
            .horizontal_wrapped(|ui| {
                let url = self.choice.address();
                if ui
                    .add_enabled(active, egui::Button::new(format!(":{port}")))
                    .on_hover_text(&url)
                    .clicked()
                {
                    *open = Some(url.clone());
                }
                if ui.add_enabled(active, egui::Button::new("Copy")).clicked() {
                    crate::toast::copy(ui.ctx(), url, "address");
                }
                ui.add_enabled(self.end.is_some(), egui::Button::new("Stop"))
                    .clicked()
            })
            .inner;
        ui.label(self.choice.target());
        if self.end.is_none() {
            ui.weak("Stopping…");
        } else if status.failed {
            ui.colored_label(
                theme::palette(ui.ctx()).status_warning,
                "Connection failed. Check the host key, login and remote service.",
            );
        } else if status.listening {
            ui.weak(format!(
                "Listening locally · {} connected",
                status.connections
            ));
        } else {
            ui.weak("Opening local port…");
        }
        stop
    }

    fn stop(&mut self) {
        if let Some(end) = self.end.take() {
            let _ = end.send(());
        }
    }
}

#[derive(Default)]
pub(super) struct Forwards {
    running: BTreeMap<u16, Running>,
    new: Option<Draft>,
    stopping: Option<u16>,
    error: Option<String>,
}

impl Forwards {
    pub(super) fn open(&mut self, ctx: &egui::Context, store: &ruca_workspace::Store) {
        if self.running.len() >= LIMIT {
            self.error = Some(format!(
                "Stop a forward before adding another. The limit is {LIMIT}."
            ));
        } else {
            self.new = Some(Draft::new(ctx, store));
            self.error = None;
        }
    }
    pub(super) fn rows(&mut self, ui: &mut Ui) -> Option<String> {
        let mut open = None;
        if self.running.is_empty() && self.error.is_none() {
            return None;
        }
        Frame::new()
            .inner_margin(Margin::symmetric(12, 4))
            .show(ui, |ui| {
                controls::category(ui, "SSH forwards");
                if let Some(why) = &self.error {
                    ui.colored_label(theme::palette(ui.ctx()).destructive, why);
                }
                egui::ScrollArea::vertical()
                    .id_salt("ssh-forwards")
                    .max_height((ui.available_height() * 0.4).max(80.))
                    .show(ui, |ui| {
                        for (&port, running) in &self.running {
                            ui.push_id(port, |ui| {
                                if running.row(ui, port, &mut open) {
                                    self.stopping = Some(port);
                                }
                            });
                        }
                    });
            });
        open
    }
    /// A window owns its forwards even after the last project is removed. Keep Stop
    /// available when there is no workspace and therefore no Ports panel to reach.
    fn detached(&mut self, ctx: &egui::Context) -> Option<String> {
        if self.running.is_empty() {
            return None;
        }
        egui::Window::new("Active SSH forwards")
            .id(egui::Id::new("window-port-forwards"))
            .default_width(340.)
            .resizable(false)
            .show(ctx, |ui| self.rows(ui))
            .and_then(|content| content.inner.flatten())
    }

    fn follow(&mut self, ctx: &egui::Context) {
        self.running.retain(|&port, item| {
            let Some(done) = item.job.poll() else {
                return true;
            };
            if let Err(e) = done {
                self.error = Some(format!("Could not forward port {port}. {e}"));
            }
            if self.stopping == Some(port) {
                self.stopping = None;
            }
            false
        });
        if let Some(draft) = &mut self.new
            && draft.show(ctx, &self.running)
        {
            let choice = draft.review.take();
            self.new = None;
            if let Some(choice) = choice
                && self.running.len() < LIMIT
                && !self.running.contains_key(&choice.local())
            {
                self.running
                    .insert(choice.local(), Running::start(ctx, choice));
            }
        }
        if let Some(port) = self.stopping
            && let Some(item) = self.running.get_mut(&port)
        {
            let message = format!(
                "{} → {}\n\nOpen connections through this port will close.",
                item.choice.address(),
                item.choice.target()
            );
            if let Some(answer) = controls::confirm_always(
                ctx,
                "stop-forward",
                "Stop SSH forwarding?",
                &message,
                "Stop forwarding",
            ) {
                self.stopping = None;
                if matches!(answer, controls::Answer::Confirm { .. }) {
                    item.stop();
                }
            }
        }
    }
}

impl Desktop {
    pub(crate) fn port_forwards(&mut self, ctx: &egui::Context) {
        if self.workspace.is_none()
            && let Some(url) = self.ports.forwards.detached(ctx)
        {
            self.open_port(url, ctx);
        }
        self.ports.forwards.follow(ctx);
    }
    pub(crate) fn finish_forwards(&mut self) {
        let running = &mut self.ports.forwards.running;
        for item in running.values_mut() {
            item.stop();
        }
        let end = Instant::now() + Duration::from_secs(3);
        for item in running.values() {
            item.job
                .settle(end.saturating_duration_since(Instant::now()));
        }
        running.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    #[test]
    fn the_last_workspace_can_close_without_hiding_stop() -> io::Result<()> {
        let mut h = Harness::builder().build_state(
            |ctx, forwards: &mut Forwards| {
                forwards.detached(ctx);
                forwards.follow(ctx);
            },
            Forwards::default(),
        );
        let (end, rx) = oneshot::channel();
        let job = Job::start(&h.ctx, move || {
            let _ = rx.blocking_recv();
            Ok(())
        });
        let choice = Forward::new("demo", 4343, 3000)?;
        let info = Arc::new(Mutex::new(Status {
            listening: true,
            ..Default::default()
        }));
        h.state_mut().running.insert(
            4343,
            Running {
                choice,
                status: info,
                end: Some(end),
                job,
            },
        );
        h.run_steps(5);
        h.get_by_label("Stop").click();
        h.run_steps(3);
        h.get_by_label("Stop SSH forwarding?");
        h.get_by_label_contains("http://127.0.0.1:4343 → demo · 127.0.0.1:3000");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        let item = h.state_mut().running.get_mut(&4343).unwrap();
        assert!(item.end.is_some());
        item.stop();
        crate::job::calm::settle(&mut h);
        assert!(h.state().running.is_empty());
        Ok(())
    }

    #[test]
    fn reviewing_a_destination_and_pressing_enter_never_starts_it() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = ruca_workspace::Store::new(root.path().join("profile"));
        let mut h = Harness::builder()
            .build_state(|ctx, f: &mut Forwards| f.follow(ctx), Forwards::default());
        let ctx = h.ctx.clone();
        h.state_mut().open(&ctx, &store);
        let form = h.state_mut().new.as_mut().unwrap();
        form.destination = "demo".into();
        form.review = Some(form.check(&BTreeMap::new())?);
        h.run_steps(4);
        h.get_by_label("Start SSH port forwarding?");
        h.get_by_label_contains("demo · 127.0.0.1:3000");
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
        assert!(h.state().running.is_empty());
        assert!(h.state().new.as_ref().unwrap().review.is_none());
        Ok(())
    }
}
