//! The right sidebar's ports panel: what listens from inside the open workspace.

use crate::Desktop;
use crate::controls::{self, RowFill};
use crate::icons::Icon;
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, Align, Frame, Layout, Margin, Ui, pos2};
use ruca_workspace::ports::{Listener, list};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often the list is read again while the panel is open.
const EVERY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Ports {
    /// The workspace the list was read for, and when.
    read: Option<(PathBuf, Instant)>,
    job: Option<Job<BTreeSet<Listener>>>,
    listed: Vec<Listener>,
    error: Option<String>,
}

impl Ports {
    /// What was last read listening from inside `workspace`; nothing for another workspace.
    pub(crate) fn live(&self, workspace: &std::path::Path) -> &[Listener] {
        match &self.read {
            Some((root, _)) if root == workspace => &self.listed,
            _ => &[],
        }
    }
}

impl Desktop {
    pub(crate) fn ports_panel(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let ports = &mut self.ports;
        let refresh = controls::bar(ui, 28.0, 12.0, p.sidebar, |ui| {
            controls::category(ui, "Ports");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                controls::small_icon_button(ui, Icon::Refresh, "Refresh ports").clicked()
            })
            .inner
        });
        if let Some(job) = &ports.job
            && let Some(result) = job.poll()
        {
            ports.job = None;
            match result {
                Ok(listeners) => {
                    ports.listed = listeners.into_iter().collect();
                    ports.error = None;
                }
                Err(e) => ports.error = Some(e.to_string()),
            }
        }
        // Another workspace's listeners are not this one's.
        let current = ports
            .read
            .as_ref()
            .is_some_and(|(root, _)| root == &workspace);
        if !current {
            ports.listed.clear();
        }
        let due = !current
            || ports
                .read
                .as_ref()
                .is_some_and(|(_, at)| at.elapsed() >= EVERY);
        if ports.job.is_none() && (refresh || due) {
            ports.read = Some((workspace.clone(), Instant::now()));
            let store = self.store.clone();
            ports.job = Some(Job::start(ui.ctx(), move || {
                list(
                    &store,
                    &workspace,
                    Some(Instant::now() + Duration::from_secs(3)),
                )
            }));
        }
        ui.ctx().request_repaint_after(EVERY);
        if let Some(error) = &ports.error {
            Frame::new()
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| ui.colored_label(p.destructive, error));
        }
        if ports.listed.is_empty() && ports.error.is_none() {
            controls::empty_state(ui, "Nothing in this workspace is listening.");
            return;
        }
        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        let mut open = None;
        egui::ScrollArea::vertical()
            .id_salt("ports")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for listener in &ports.listed {
                            let url = format!("http://localhost:{}", listener.port);
                            let label = format!("Port {}", listener.port);
                            let (rect, response) =
                                controls::row(ui, 26.0, false, true, fill, &label);
                            let middle = rect.center().y;
                            let used = controls::text(
                                ui,
                                pos2(rect.left() + 8.0, middle),
                                rect.width() - 16.0,
                                &listener.port.to_string(),
                                theme::mono(13.0),
                                p.foreground,
                            );
                            controls::text(
                                ui,
                                pos2(rect.left() + 20.0 + used, middle),
                                rect.width() - used - 28.0,
                                &format!("{} · pid {}", listener.address, listener.pid),
                                theme::sans(12.0),
                                p.muted_foreground,
                            );
                            response.context_menu(|ui| {
                                if ui.button("Copy address").clicked() {
                                    crate::toast::copy(ui.ctx(), url.clone(), "address");
                                    ui.close();
                                }
                            });
                            if response.on_hover_text(format!("Open {url}")).clicked() {
                                open = Some(url);
                            }
                        }
                    });
            });
        if let Some(url) = open
            && let Err(e) = self.browser.open(&url, ui.ctx())
        {
            self.error = Some(e.to_string());
        }
    }
}
