//! Orca's MCP configs of a project: the config files its agents can read and the servers each
//! defines. Nothing here starts a server or writes to a file that exists.
use super::{RichText, Ui, controls, group_with, quiet, theme};
use crate::{icons::Icon, job::Job, toast};
use eframe::egui;
use files::{Config, Server};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

mod files;
#[cfg(test)]
mod tests;

const TITLE: &str = "MCP configs";
/// How long a click on Add MCP config waits for the second one, in seconds.
const CONFIRM: f64 = 3.0;

/// What was read of one workspace's configs.
#[derive(Default)]
pub(crate) struct Configs {
    root: PathBuf,
    reading: Option<Job<Vec<Config>>>,
    shown: Option<io::Result<Vec<Config>>>,
    creating: Option<Job<PathBuf>>,
    confirm_until: f64,
    error: Option<String>,
}

impl Configs {
    /// Returns a config to open.
    pub(super) fn show(&mut self, ui: &mut Ui, root: &Path) -> Option<PathBuf> {
        if self.root != root {
            *self = Self {
                root: root.to_owned(),
                ..Self::default()
            };
        }
        if let Some(read) = self.reading.as_ref().and_then(Job::poll) {
            (self.reading, self.shown) = (None, Some(read));
        }
        if let Some(created) = self.creating.as_ref().and_then(Job::poll) {
            *self = Self::default();
            match created {
                Ok(path) => {
                    toast::info(ui.ctx(), "MCP config created");
                    return Some(path);
                }
                Err(e) => {
                    self.root = root.to_owned();
                    self.error = Some(e.to_string());
                }
            }
        }
        if self.shown.is_none() && self.reading.is_none() {
            self.read(ui.ctx());
        }
        let (mut open, mut refresh, mut create) = (None, false, false);
        let now = ui.input(|i| i.time);
        let confirm = now < self.confirm_until;
        if confirm {
            let left = Duration::from_secs_f64(self.confirm_until - now);
            ui.ctx().request_repaint_after(left);
        }
        let none = matches!(&self.shown, Some(Ok(found)) if found.iter().all(|c| !c.exists));
        let beside = |ui: &mut Ui| {
            refresh = controls::small_icon_button(ui, Icon::Refresh, "Refresh MCP configs")
                .clicked()
                && self.reading.is_none();
            if none && self.creating.is_none() {
                create = if confirm {
                    controls::primary_button(ui, true, "Create empty config")
                } else {
                    controls::ghost_button(ui, true, "Add MCP config")
                }
                .clicked();
            }
            if self.reading.is_some() || self.creating.is_some() {
                crate::motion::spinner(ui);
            }
        };
        group_with(ui, TITLE, beside, |ui| {
            quiet(
                ui,
                "Inspect MCP server definitions that agents can use while working in this project.",
            );
            let failed = theme::palette(ui.ctx()).destructive;
            if let Some(error) = &self.error {
                ui.colored_label(failed, error);
            }
            match &self.shown {
                None => {}
                Some(Err(error)) => {
                    ui.colored_label(failed, error.to_string());
                }
                Some(Ok(found)) => open = list(ui, found),
            }
        });
        if refresh {
            self.error = None;
            self.read(ui.ctx());
        }
        if create && confirm {
            self.error = None;
            let root = root.to_owned();
            self.creating = Some(Job::start(ui.ctx(), move || files::create(&root)));
        } else if create {
            self.confirm_until = now + CONFIRM;
        }
        let open = open.map(|path| root.join(path));
        if open.is_some() {
            // It may be changed there.
            *self = Self::default();
        }
        open
    }

    fn read(&mut self, ctx: &egui::Context) {
        let root = self.root.clone();
        self.reading = Some(Job::start(ctx, move || files::inspect(&root)));
    }
}

fn list(ui: &mut Ui, found: &[Config]) -> Option<&'static str> {
    let mut open = None;
    let detected = found.iter().filter(|config| config.exists).count();
    let count = found.iter().map(|config| config.servers.len()).sum();
    quiet(ui, &format!("{detected} detected · {}", servers(count)));
    if detected == 0 {
        controls::rule(ui);
        quiet(
            ui,
            "No MCP config found. Add an empty workspace config when you want this repo to define its own MCP servers.",
        );
    }
    for config in found.iter().filter(|config| config.exists) {
        controls::rule(ui);
        if row(ui, config) {
            open = Some(config.path);
        }
    }
    let missing: Vec<_> = found.iter().filter(|c| !c.exists).map(|c| c.path).collect();
    if !missing.is_empty() {
        controls::rule(ui);
        quiet(ui, &format!("Checked: {}", missing.join(", ")));
    }
    open
}

fn servers(count: usize) -> String {
    format!("{count} server{}", if count == 1 { "" } else { "s" })
}

/// A config that exists. True when it is to be opened.
fn row(ui: &mut Ui, config: &Config) -> bool {
    let p = theme::palette(ui.ctx());
    let open = ui
        .horizontal_wrapped(|ui| {
            ui.set_row_height(32.0);
            ui.label(RichText::new(config.label).size(14.0));
            ui.label(RichText::new(config.path).font(theme::mono(11.0)).weak());
            if config.error.is_some() {
                ui.colored_label(p.destructive, "Not readable");
            } else if config.servers.is_empty() {
                quiet(ui, "No servers");
            } else {
                quiet(ui, &servers(config.servers.len()));
            }
            let open = controls::ghost_button(ui, true, "Open");
            open.widget_info(|| {
                let label = format!("Open {}", config.path);
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
            });
            open.clicked()
        })
        .inner;
    if let Some(error) = &config.error {
        ui.colored_label(p.destructive, error);
    }
    for server in &config.servers {
        definition(ui, server);
    }
    open
}

fn definition(ui: &mut Ui, server: &Server) {
    let faint = theme::palette(ui.ctx()).muted_foreground;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(server.transport.to_uppercase())
                .size(9.5)
                .color(faint),
        );
        ui.label(RichText::new(server.status).size(11.5).color(faint));
        ui.add(egui::Label::new(RichText::new(&server.name).size(13.0).strong()).truncate());
    });
    let line = |ui: &mut Ui, text: String| {
        let text = RichText::new(text).font(theme::mono(11.0)).color(faint);
        ui.add(egui::Label::new(text).truncate());
    };
    line(ui, server.detail.clone());
    if !server.env.is_empty() {
        line(ui, format!("env: {}", server.env));
    }
    if !server.headers.is_empty() {
        line(ui, format!("headers: {}", server.headers));
    }
    ui.add_space(4.0);
}
