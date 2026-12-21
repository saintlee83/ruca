//! The right sidebar's ports panel, as Orca's: what listens, the open workspace's first,
//! then other workspaces', then the rest, each with its process.

use crate::Desktop;
use crate::controls::{self, RowFill};
use crate::icons::Icon;
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, Align, Frame, Layout, Margin, RichText, Ui, pos2};
use ruca_workspace::ports::{Listener, StopTarget, list};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What a scan finds: every listener, and its process's name by id.
type Scan = (Vec<Listener>, BTreeMap<u32, String>);

/// How often the list is read again while the panel is open.
const EVERY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Ports {
    /// Windows permits a scan only under one local worktree.
    root: PathBuf,
    /// When the list was last read.
    read: Option<Instant>,
    job: Option<Job<Scan>>,
    listed: Vec<Listener>,
    /// The name of each listener's process, by its id.
    names: BTreeMap<u32, String>,
    error: Option<String>,
    /// The listener Show Details is open for, and the one Stop Process asks about.
    details: Option<Listener>,
    stopping: Option<Listener>,
}

mod popover;

impl Ports {
    fn refresh(
        &mut self,
        ctx: &egui::Context,
        store: &ruca_workspace::Store,
        refresh: bool,
        watch: bool,
    ) {
        if let Some(job) = &self.job
            && let Some(result) = job.poll()
        {
            self.job = None;
            match result {
                Ok((listeners, names)) => {
                    self.listed = listeners;
                    self.names = names;
                    self.error = None;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if !watch && !refresh {
            return;
        }
        let due = self.read.is_none_or(|at| at.elapsed() >= EVERY);
        if self.job.is_none() && (refresh || due) {
            self.read = Some(Instant::now());
            let store = store.clone();
            let root = self.root.clone();
            self.job = Some(Job::start(ctx, move || {
                let deadline = Some(Instant::now() + Duration::from_secs(3));
                let listeners: Vec<Listener> = list(&store, &root, deadline)?.into_iter().collect();
                let mut pids: Vec<u32> = listeners.iter().map(|l| l.pid).collect();
                pids.dedup();
                Ok((listeners, process_names(&pids)))
            }));
        }
        ctx.request_repaint_after(EVERY);
    }

    fn select_root(&mut self, workspace: &Path) {
        let root = if cfg!(windows) {
            workspace
        } else {
            Path::new("/")
        };
        if self.root != root {
            // Discard old jobs and dialogs as well as rows on a change of scan scope.
            *self = Self {
                root: root.to_owned(),
                ..Self::default()
            };
        }
    }

    /// Share the bounded Ports scan between the browser landing page and
    /// the panel. Only a completed, successful scan may trigger a reconnect.
    #[cfg(target_os = "macos")]
    pub(crate) fn watch_browser(
        &mut self,
        ctx: &egui::Context,
        store: &ruca_workspace::Store,
        workspace: &Path,
    ) -> Option<Instant> {
        self.select_root(workspace);
        self.refresh(ctx, store, false, true);
        if self.job.is_none() && self.error.is_none() {
            self.read
        } else {
            None
        }
    }

    /// What was last read listening from inside `workspace`.
    pub(crate) fn live(&self, workspace: &Path) -> Vec<&Listener> {
        self.listed
            .iter()
            .filter(|l| l.cwd.starts_with(workspace))
            .collect()
    }
}

/// Query only the listener PIDs returned by the workspace scan.
#[cfg(windows)]
fn process_names(pids: &[u32]) -> BTreeMap<u32, String> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    if pids.is_empty() {
        return BTreeMap::new();
    }
    let Ok(mut system) = System::new() else {
        return BTreeMap::new();
    };
    let ids: Vec<_> = pids.iter().copied().map(Pid::from_u32).collect();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&ids),
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    ids.into_iter()
        .filter_map(|id| {
            let name = system.process(id)?.name();
            (!name.is_empty()).then(|| (id.as_u32(), name.to_string_lossy().into_owned()))
        })
        .collect()
}

#[cfg(unix)]
fn process_names(pids: &[u32]) -> BTreeMap<u32, String> {
    if pids.is_empty() {
        return BTreeMap::new();
    }
    let list: Vec<String> = pids.iter().map(u32::to_string).collect();
    let out = std::process::Command::new("ps")
        .args(["-o", "pid=,comm=", "-p", &list.join(",")])
        .stderr(std::process::Stdio::null())
        .output();
    let Ok(out) = out else { return BTreeMap::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, name) = line.trim().split_once(char::is_whitespace)?;
            let name = Path::new(name.trim())
                .file_name()?
                .to_string_lossy()
                .into_owned();
            Some((pid.parse().ok()?, name))
        })
        .collect()
}

/// Orca's sections: the open workspace's listeners, those of other workspaces it knows, and
/// the rest, External.
pub(crate) fn sections<'a>(
    listed: &'a [Listener],
    open: &Path,
    others: &[PathBuf],
) -> [(&'static str, Vec<&'a Listener>); 3] {
    let mut sections = [
        ("Active Workspace", vec![]),
        ("Other Workspaces", vec![]),
        ("External", vec![]),
    ];
    for listener in listed {
        let at = if listener.cwd.starts_with(open) {
            0
        } else if others.iter().any(|w| listener.cwd.starts_with(w)) {
            1
        } else {
            2
        };
        sections[at].1.push(listener);
    }
    sections
}

impl Desktop {
    pub(crate) fn ports_panel(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let Some(workspace) = self.workspace.clone() else {
            controls::empty_state(ui, "No workspace selected");
            return;
        };
        // The workspaces the sidebar knows, the open project's and the others'.
        let others: Vec<PathBuf> = self
            .workspaces
            .iter()
            .map(|w| w.path.clone())
            .chain(
                self.listings
                    .values()
                    .flat_map(|l| l.workspaces.iter().map(|w| w.path.clone())),
            )
            .filter(|w| *w != workspace)
            .collect();
        let ports = &mut self.ports;
        ports.select_root(&workspace);
        let refresh = controls::bar(ui, 28.0, 12.0, p.sidebar, |ui| {
            controls::category(ui, "Ports");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                controls::small_icon_button(ui, Icon::Refresh, "Refresh Ports").clicked()
            })
            .inner
        });
        ports.refresh(ui.ctx(), &self.store, refresh, true);
        if let Some(error) = &ports.error {
            Frame::new()
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.colored_label(p.destructive, format!("Port scan unavailable: {error}"))
                });
        }
        if ports.listed.is_empty() && ports.error.is_none() {
            let said = if ports.job.is_some() {
                "Scanning..."
            } else {
                "No ports detected"
            };
            controls::empty_state(ui, said);
            return;
        }
        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        let mut open = None;
        let (mut details, mut stopping) = (None, None);
        let name_of = |l: &Listener| {
            ports
                .names
                .get(&l.pid)
                .cloned()
                .unwrap_or_else(|| "Unknown process".to_owned())
        };
        egui::ScrollArea::vertical()
            .id_salt("ports")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for (title, listeners) in sections(&ports.listed, &workspace, &others) {
                            ui.add_space(6.0);
                            ui.label(RichText::new(title).size(11.0).weak());
                            if listeners.is_empty() {
                                ui.label(RichText::new("No ports detected").size(12.0).weak());
                            }
                            for listener in listeners {
                                let url = format!("http://localhost:{}", listener.port);
                                let process = name_of(listener);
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
                                    &format!("{process} · {}", listener.address),
                                    theme::sans(12.0),
                                    p.muted_foreground,
                                );
                                // Orca's port menu.
                                response.context_menu(|ui| {
                                    if ui.button("Open in Browser").clicked() {
                                        open = Some(url.clone());
                                        ui.close();
                                    }
                                    if ui.button(format!("Copy {url}")).clicked() {
                                        crate::toast::copy(ui.ctx(), url.clone(), "address");
                                        ui.close();
                                    }
                                    if ui.button("Copy Details").clicked() {
                                        let text = format!(
                                            "Port {}\nAddress {}\nProcess {process}\nPID {}\nWorkspace {}",
                                            listener.port, listener.address, listener.pid, listener.cwd.display()
                                        );
                                        crate::toast::copy(ui.ctx(), text, "details");
                                        ui.close();
                                    }
                                    if ui.button("Show Details").clicked() {
                                        details = Some(listener.clone());
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.button("Stop Process").clicked() {
                                        stopping = Some(listener.clone());
                                        ui.close();
                                    }
                                });
                                if response.on_hover_text(format!("Open {url}")).clicked() {
                                    open = Some(url);
                                }
                            }
                        }
                    });
            });
        if details.is_some() {
            ports.details = details;
        }
        if stopping.is_some() {
            ports.stopping = stopping;
        }
        self.port_dialogs(ui.ctx());
        if let Some(url) = open
            && let Err(e) = self.browser.open(&url, ui.ctx())
        {
            self.error = Some(e.to_string());
        }
    }

    /// Orca's port details, and Stop Process asked first.
    fn port_dialogs(&mut self, ctx: &egui::Context) {
        let ports = &mut self.ports;
        if let Some(listener) = ports.details.clone() {
            let name = ports
                .names
                .get(&listener.pid)
                .cloned()
                .unwrap_or_else(|| "Unknown".to_owned());
            let mut close = false;
            let modal = egui::Modal::new("port-details".into())
                .frame(controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    ui.set_width(360.0);
                    ui.label(
                        RichText::new(format!("Port :{}", listener.port))
                            .size(16.0)
                            .strong(),
                    );
                    egui::Grid::new("port-detail-rows")
                        .num_columns(2)
                        .spacing([24.0, 6.0])
                        .show(ui, |ui| {
                            for (key, value) in [
                                ("Port", listener.port.to_string()),
                                ("Address", listener.address.clone()),
                                ("Protocol", "TCP".to_owned()),
                                ("Process", name.clone()),
                                ("PID", listener.pid.to_string()),
                                ("Workspace", listener.cwd.display().to_string()),
                            ] {
                                ui.label(RichText::new(key).weak());
                                ui.label(value);
                                ui.end_row();
                            }
                        });
                    close = controls::ghost_button(ui, true, "Close").clicked();
                });
            if close || modal.should_close() {
                ports.details = None;
            }
        }
        if let Some(listener) = ports.stopping.clone() {
            let name = ports
                .names
                .get(&listener.pid)
                .cloned()
                .unwrap_or_else(|| "the process".to_owned());
            let body = format!(
                "{name} (pid {}) listens on port {}; it is asked to quit.",
                listener.pid, listener.port
            );
            match controls::confirm(ctx, "stop-process", "Stop Process?", &body, "Stop Process") {
                Some(controls::Answer::Confirm { .. }) => {
                    ports.stopping = None;
                    // The process the listener had, checked again before it is signalled.
                    let stopped = StopTarget::open(listener.pid).and_then(|target| {
                        if target.active() {
                            target.terminate()
                        } else {
                            Err(std::io::Error::other("The process already stopped."))
                        }
                    });
                    match stopped {
                        Ok(()) => ports.read = None,
                        Err(e) => self.error = Some(e.to_string()),
                    }
                }
                Some(controls::Answer::Cancel) => ports.stopping = None,
                None => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listeners_are_sorted_into_orca_s_sections() {
        let at = |port: u16, cwd: &str| Listener {
            pid: u32::from(port),
            port,
            address: "127.0.0.1".into(),
            cwd: cwd.into(),
        };
        let listed = [
            at(3000, "/w/app/src"),
            at(4000, "/w/other"),
            at(5000, "/Applications"),
        ];
        let [(_, open), (_, others), (_, external)] =
            sections(&listed, Path::new("/w/app"), &["/w/other".into()]);
        assert_eq!(open.iter().map(|l| l.port).collect::<Vec<_>>(), [3000]);
        assert_eq!(others.iter().map(|l| l.port).collect::<Vec<_>>(), [4000]);
        assert_eq!(external.iter().map(|l| l.port).collect::<Vec<_>>(), [5000]);
        assert!(process_names(&[]).is_empty());
        let pid = std::process::id();
        let names = process_names(&[pid]);
        assert_eq!(names.len(), 1);
        assert!(!names[&pid].is_empty());

        let mut ports = Ports::default();
        ports.select_root(Path::new("/w/app"));
        ports.listed = listed.to_vec();
        ports.select_root(Path::new("/w/app"));
        assert_eq!(ports.listed.len(), 3);
        ports.select_root(Path::new("/w/other"));
        if cfg!(windows) {
            assert_eq!(ports.root, Path::new("/w/other"));
            assert!(ports.listed.is_empty());
        } else {
            assert_eq!(ports.root, Path::new("/"));
            assert_eq!(ports.listed.len(), 3);
        }
    }
}
