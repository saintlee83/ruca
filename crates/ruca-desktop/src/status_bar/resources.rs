//! The open terminal inventory is separate from its delayed CPU samples.
//! UI actions always refer to a workspace and a session, never a PID.
use super::{Desktop, Label, RichText, Sense, Tab, egui, megabytes, theme};
use crate::{controls, job::Job};
use ruca_sessions::{Uuid, resources::Sampler};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

const EVERY: Duration = Duration::from_secs(5);

fn popup_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::new(("resource-manager", ctx.viewport_id()))
}

/// Whether the user can see this window and works in it.
pub(crate) fn foreground(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.focused && i.viewport().minimized != Some(true))
}

/// Whether any of this window can be seen, whoever has the keyboard.
pub(crate) fn in_sight(ctx: &egui::Context) -> bool {
    let (focused, minimized) = ctx.input(|i| (i.focused, i.viewport().minimized == Some(true)));
    !minimized && (focused || !egui_winit::occluded(ctx))
}

/// The next frame of something that moves by itself. Each one draws the whole window, also one
/// that nobody sees. It goes on by itself once the window is seen again, which is an event.
pub(crate) fn animate(ctx: &egui::Context, after: Duration) {
    if in_sight(ctx) {
        ctx.request_repaint_after(after);
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Request {
    workspace: PathBuf,
    cwd: PathBuf,
    id: Uuid,
}

pub(super) struct Pane {
    target: Request,
    project: PathBuf,
    project_name: String,
    workspace_name: String,
    name: String,
    status: &'static str,
}

#[derive(Clone, Copy)]
struct Sample {
    pid: u32,
    cpu: f64,
    bytes: u64,
}

type Samples = HashMap<Uuid, Sample>;
type Inventory = Vec<Request>;

#[derive(Default)]
pub(crate) struct Usage {
    scope: Inventory,
    asked: Option<Instant>,
    // Move the sampler into the sole worker and reclaim it on success.
    // Never retain a database connection or lock on the UI thread.
    sampler: Sampler,
    job: Option<(Inventory, Job<(Sampler, Samples)>)>,
    samples: Option<io::Result<Samples>>,
    ptys: bool,
    ending: Option<Ending>,
    /// Clean up was clicked.
    pub(super) cleanup: bool,
}

struct Ending {
    targets: Inventory,
    name: String,
    group: bool,
}

impl Ending {
    fn current(&self, rows: &[Pane]) -> bool {
        let Some(first) = self.targets.first() else {
            return false;
        };
        let candidates = rows
            .iter()
            .filter(|pane| {
                if self.group {
                    pane.target.workspace == first.workspace
                } else {
                    pane.target.id == first.id
                }
            })
            .map(|pane| &pane.target)
            .collect::<BTreeSet<_>>();
        candidates.len() == self.targets.len()
            && self.targets.iter().all(|entry| candidates.contains(entry))
    }
}

fn measure(profile: &Path, scope: &Inventory, sampler: &mut Sampler) -> io::Result<Samples> {
    let directories: BTreeMap<_, _> = scope
        .iter()
        .map(|request| request.cwd.as_path())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|path| path.is_dir())
        .filter_map(|path| {
            ruca_sessions::control::open_directory(path)
                .ok()
                .map(|file| (path, file))
        })
        .collect();
    let paths: Vec<_> = directories.iter().map(|(path, dir)| (*path, dir)).collect();
    // The session store binds a worker to the directory where it started.
    // A split may have started below its workspace, including in a sibling's OSC 7 cwd.
    let report = sampler.measure(profile, &paths, false)?;
    Ok(report
        .rows
        .iter()
        .filter_map(|row| {
            let path = paths.get(row.root.workspace)?.0;
            scope
                .iter()
                .any(|r| r.id == row.root.session && r.cwd == path)
                .then_some((
                    row.root.session,
                    Sample {
                        pid: row.root.pid,
                        cpu: row.cpu,
                        bytes: row.memory,
                    },
                ))
        })
        .collect())
}

fn pty_count(len: usize) -> String {
    if len == 1 {
        "1 PTY".into()
    } else {
        format!("{len} PTYs")
    }
}

fn figures(rows: impl Iterator<Item = Sample>) -> Option<String> {
    let mut found = false;
    let (mut cpu, mut memory) = (0., 0u64);
    for m in rows {
        found = true;
        cpu += m.cpu;
        memory = memory.saturating_add(m.bytes);
    }
    found.then(|| format!("CPU {cpu:.0}% · {}", megabytes(memory)))
}

impl Usage {
    pub(crate) fn hide(&mut self, ctx: &egui::Context) {
        egui::Popup::close_id(ctx, popup_id(ctx));
        self.suspend();
    }

    fn suspend(&mut self) {
        self.scope.clear();
        self.samples = None;
        self.asked = None;
        if let Some((request, job)) = &mut self.job {
            // Keep ownership until the worker finishes. Even reopening the
            // same panes must not accept a previous visit's measurement.
            request.clear();
            if job.poll().is_some() {
                self.job = None;
            }
        }
    }

    pub(super) fn follow(&mut self, ctx: &egui::Context, profile: &Path, inventory: &[Pane]) {
        // The closed status segment only needs the in-memory pane count.
        // Even a read-only session scan can dirty a WAL shared-memory page.
        if inventory.is_empty() {
            self.hide(ctx);
            return;
        }
        if !egui::Popup::is_id_open(ctx, popup_id(ctx)) || !foreground(ctx) {
            self.suspend();
            return;
        }
        let mut current: Vec<_> = inventory.iter().map(|p| p.target.clone()).collect();
        current.sort_unstable();
        if self.scope != current {
            self.suspend();
            self.scope = current;
        }
        if let Some((request, job)) = &self.job
            && let Some(result) = job.poll()
        {
            if *request == self.scope {
                self.samples = Some(result.map(|(sampler, samples)| {
                    self.sampler = sampler;
                    samples
                }));
            }
            self.job = None;
        }
        let delay = self
            .asked
            .map_or(Duration::ZERO, |time| EVERY.saturating_sub(time.elapsed()));
        if self.job.is_none() {
            if delay.is_zero() {
                let profile = profile.to_owned();
                let request = self.scope.clone();
                let mut sampler = std::mem::take(&mut self.sampler);
                self.asked = Some(Instant::now());
                self.job = Some((
                    self.scope.clone(),
                    Job::start(ctx, move || {
                        let samples = measure(&profile, &request, &mut sampler)?;
                        Ok((sampler, samples))
                    }),
                ));
            } else {
                ctx.request_repaint_after(delay);
            }
        }
    }

    pub(super) fn segment(&mut self, ui: &mut egui::Ui, rows: &[Pane]) -> Option<(PathBuf, Uuid)> {
        let p = theme::palette(ui.ctx());
        let samples = self
            .samples
            .as_ref()
            .and_then(|result| result.as_ref().ok());
        let label = pty_count(rows.len());
        let segment = ui
            .add(
                Label::new(RichText::new(&label).size(12.).color(p.muted_foreground))
                    .selectable(false)
                    .sense(Sense::click()),
            )
            .on_hover_text("Resource Manager");
        controls::name_button(&segment, &label, "Resource Manager");
        let mut open = None;
        egui::Popup::menu(&segment)
            .id(popup_id(ui.ctx()))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(414.0_f32.min((ui.ctx().screen_rect().width() - 32.).max(160.)));
                ui.horizontal(|ui| {
                    ui.strong("Resource Manager");
                    if let Some(total) = samples.and_then(|s| figures(s.values().copied())) {
                        ui.weak(total);
                    }
                    if controls::small_icon_button(
                        ui,
                        crate::icons::Icon::Refresh,
                        "Refresh resources",
                    )
                    .clicked()
                    {
                        self.asked = None;
                        ui.ctx().request_repaint();
                    }
                });
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.ptys, false, "Resources");
                    ui.selectable_value(&mut self.ptys, true, format!("PTYs ({})", rows.len()));
                });
                ui.separator();
                match &self.samples {
                    None if !foreground(ui.ctx()) => {
                        ui.weak("Resource measurements are paused in the background.");
                    }
                    None => {
                        ui.weak("Measuring terminal usage…");
                    }
                    Some(Err(_)) => {
                        ui.weak("Could not measure usage. Refresh to retry.");
                    }
                    Some(Ok(s)) if s.len() < rows.len() => {
                        ui.weak("Usage is unavailable for some terminals.");
                    }
                    _ => {}
                }
                egui::ScrollArea::vertical()
                    .id_salt(("usage", self.ptys))
                    .auto_shrink([false, true])
                    .max_height((ui.ctx().screen_rect().height() * 0.55).clamp(102., 460.))
                    .show(ui, |ui| {
                        let mut tree = Tree {
                            samples,
                            ending: &mut self.ending,
                            open: &mut open,
                        };
                        if self.ptys {
                            for group in workspaces(rows.iter()).values() {
                                tree.workspace(ui, group, true);
                            }
                        } else {
                            let mut projects: BTreeMap<_, Vec<_>> = BTreeMap::new();
                            for pane in rows {
                                projects
                                    .entry((&pane.project_name, &pane.project))
                                    .or_default()
                                    .push(pane);
                            }
                            for ((name, path), project) in projects {
                                let total = tree.summary(&project);
                                egui::CollapsingHeader::new(format!("{name}  ·  {total}"))
                                    .id_salt(("resource-project", path))
                                    .default_open(true)
                                    .show(ui, |ui| {
                                        for group in workspaces(project.into_iter()).values() {
                                            tree.workspace(ui, group, false);
                                        }
                                    });
                            }
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Workspaces");
                    ui.weak("Remove merged or stale worktrees");
                    self.cleanup = ui.small_button("Clean up").clicked();
                });
                if self.ending.is_some() || open.is_some() || self.cleanup {
                    ui.close();
                }
            });
        open
    }
}

fn workspaces<'a>(
    rows: impl Iterator<Item = &'a Pane>,
) -> BTreeMap<(&'a str, &'a Path), Vec<&'a Pane>> {
    let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for row in rows {
        groups
            .entry((row.workspace_name.as_str(), row.target.workspace.as_path()))
            .or_default()
            .push(row);
    }
    groups
}

struct Tree<'a> {
    samples: Option<&'a Samples>,
    ending: &'a mut Option<Ending>,
    open: &'a mut Option<(PathBuf, Uuid)>,
}

impl Tree<'_> {
    fn summary(&self, rows: &[&Pane]) -> String {
        figures(
            rows.iter()
                .filter_map(|pane| self.samples?.get(&pane.target.id).copied()),
        )
        .unwrap_or_else(|| pty_count(rows.len()))
    }

    fn workspace(&mut self, ui: &mut egui::Ui, group: &[&Pane], ptys: bool) {
        let first = group[0];
        let title = if ptys && first.project_name != first.workspace_name {
            format!("{} / {}", first.project_name, first.workspace_name)
        } else {
            first.workspace_name.clone()
        };
        let total = if ptys {
            pty_count(group.len())
        } else {
            self.summary(group)
        };
        let path = &first.target.workspace;
        egui::CollapsingHeader::new(format!("{title}  ·  {total}"))
            .id_salt(("resource-workspace", path, ptys))
            .default_open(!ptys)
            .show(ui, |ui| {
                if ptys
                    && group.len() > 1
                    && ui.small_button("End all in this workspace…").clicked()
                {
                    *self.ending = Some(Ending {
                        targets: group.iter().map(|r| r.target.clone()).collect(),
                        name: title,
                        group: true,
                    });
                }
                for row in group {
                    let id = row.target.id;
                    ui.push_id(id, |ui| {
                        let sample = self.samples.and_then(|map| map.get(&id));
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), 24.),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if ui
                                    .small_button("End")
                                    .on_hover_text(format!("End {}", row.name))
                                    .clicked()
                                {
                                    *self.ending = Some(Ending {
                                        targets: vec![row.target.clone()],
                                        name: row.name.clone(),
                                        group: false,
                                    });
                                }
                                let text = if ptys {
                                    let state = row.status;
                                    sample.map_or_else(
                                        || state.to_owned(),
                                        |s| format!("{state} · PID {}", s.pid),
                                    )
                                } else {
                                    sample.map_or_else(
                                        || "—".to_owned(),
                                        |s| format!("{:.0}% · {}", s.cpu, megabytes(s.bytes)),
                                    )
                                };
                                ui.weak(text);
                                let name = egui::Button::new(row.name.as_str())
                                    .truncate()
                                    .frame_when_inactive(false);
                                if ui
                                    .add_sized(egui::vec2(ui.available_width(), 22.), name)
                                    .on_hover_text(format!("{}\n{}", row.name, path.display()))
                                    .clicked()
                                {
                                    *self.open = Some((path.clone(), id));
                                }
                            },
                        );
                    });
                }
            })
            .header_response
            .on_hover_text(path.display().to_string());
    }
}

#[cfg(test)]
thread_local! {
    static SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Desktop {
    pub(super) fn resource_inventory(&self) -> Vec<Pane> {
        if self.settings.status_hidden.iter().any(|s| s == "resources") {
            return vec![];
        }
        let mut seen = HashSet::new();
        let mut rows = vec![];
        for (workspace, tabs) in &self.benches {
            // Finding the project goes through every workspace there is.
            let mut panes = tabs.terminals().flat_map(|split| split.leaves());
            if panes.all(|pane| pane.ended) {
                continue;
            }
            #[cfg(test)]
            SEARCHES.set(SEARCHES.get() + 1);
            let project = self.projects.iter().find(|project| {
                project.path == *workspace
                    || if self.project.as_ref() == Some(*project) {
                        self.workspaces.iter().any(|w| w.path == *workspace)
                    } else {
                        self.listings
                            .get(&project.path)
                            .is_some_and(|l| l.workspaces.iter().any(|w| w.path == *workspace))
                    }
            });
            let workspace_name = workspace
                .file_name()
                .unwrap_or(workspace.as_os_str())
                .to_string_lossy();
            for tab in &tabs.list {
                let Tab::Terminal(split) = tab else { continue };
                let panes = split.leaves();
                let title = tabs.titles.get(&tab.key());
                for pane in panes.iter().filter(|t| !t.ended && seen.insert(t.id())) {
                    let raw = title.map_or_else(
                        || pane.label().to_owned(),
                        |title| {
                            if panes.len() > 1 {
                                format!("{title} · {}", pane.label())
                            } else {
                                title.clone()
                            }
                        },
                    );
                    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
                    rows.push(Pane {
                        target: Request {
                            workspace: workspace.clone(),
                            cwd: pane.startup_cwd().to_owned(),
                            id: pane.id(),
                        },
                        project: project.map_or_else(|| workspace.clone(), |p| p.path.clone()),
                        project_name: project
                            .map_or_else(|| workspace_name.to_string(), |p| p.name.clone()),
                        workspace_name: workspace_name.to_string(),
                        name: if name.is_empty() {
                            format!("Terminal {}", &pane.id().to_string()[..8])
                        } else {
                            name
                        },
                        status: crate::activity::status(pane),
                    });
                }
            }
        }
        rows
    }

    pub(super) fn resource_confirmation(&mut self, ctx: &egui::Context, rows: &[Pane]) {
        let Some(plan) = self.usage.ending.as_ref() else {
            return;
        };
        let current = plan.current(rows);
        let mut confirmed = false;
        let title = if plan.group {
            format!("End {} PTYs in {}?", plan.targets.len(), plan.name)
        } else {
            format!("End {}?", plan.name)
        };
        let action = if plan.group { "End all" } else { "End session" };
        let dialog = egui::Modal::new(egui::Id::new("end-terminal-from-resource-manager")).show(ctx, |ui| {
            controls::dialog_width(ui, 350.0);
            ui.strong(title);
            if current {
                ui.label("Running commands will stop. Unsaved work in the terminal may be lost.");
            } else {
                ui.label("The selected terminals changed. Reopen Resource Manager to review the current list.");
            }
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
                confirmed = controls::destructive_button(ui, current, action).clicked();
            });
        });
        if dialog.should_close() {
            self.usage.ending = None;
            return;
        }
        if confirmed && current {
            let plan = self.usage.ending.take().unwrap();
            for target in plan.targets {
                let Some(found) = self
                    .benches
                    .get(&target.workspace)
                    .into_iter()
                    .flat_map(|tabs| tabs.terminals())
                    .flat_map(|split| split.leaves())
                    .find(|t| t.id() == target.id && t.startup_cwd() == target.cwd && !t.ended)
                else {
                    continue;
                };
                if let Err(error) = found.stop() {
                    self.error = Some(error.to_string());
                }
            }
            self.usage.asked = None;
        }
    }
}
