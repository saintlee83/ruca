//! Local workspace capacity is checked off the frame thread. An expired
//! request still owns its slot until the OS returns.
use crate::{Desktop, controls, job::Job, toast};
use eframe::egui;
use ruca_workspace::{
    ProjectKind,
    diagnostics::{self, DiskSpace},
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
mod tests;

const GIB: u64 = 1024 * 1024 * 1024;
const DAY: u64 = 24 * 60 * 60;
const RECHECK: Duration = Duration::from_secs(10 * 60);
const QUIET: Duration = Duration::from_secs(5);
const DEADLINE: Duration = Duration::from_secs(15);
const NOTICE: &str = "disk-almost-full";
const REVIEW: &str = "review-workspace-storage";
const SNOOZE: &str = "dismiss-workspace-storage";

struct Reading {
    at: PathBuf,
    disk: DiskSpace,
}

struct Check {
    started: Instant,
    roots: BTreeSet<PathBuf>,
    job: Job<Option<Reading>>,
}

#[derive(Default)]
pub(super) struct Monitor {
    typed: Option<Instant>,
    read: Option<Instant>,
    check: Option<Check>,
    warning: Option<Reading>,
    reviewing: bool,
}

fn low(disk: DiskSpace) -> bool {
    disk.total > 0
        && disk.available < 10 * GIB
        && u128::from(disk.available) * 20 < u128::from(disk.total)
}

fn eligible(shown: u64, now: u64) -> bool {
    shown == 0 || shown > now || now - shown >= DAY
}

fn amount(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else if bytes < 1024 * 1024 {
        "Less than 1 MiB".into()
    } else {
        format!("{} MiB", bytes / (1024 * 1024))
    }
}

fn local(root: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        root.is_absolute()
            && matches!(root.components().next(),
            Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    {
        root.is_absolute()
    }
}

fn first_low(
    roots: &BTreeSet<PathBuf>,
    started: Instant,
    mut read: impl FnMut(&Path) -> Option<DiskSpace>,
) -> Option<Reading> {
    for root in roots {
        if started.elapsed() >= DEADLINE {
            break;
        }
        if let Some(disk) = read(root).filter(|d| low(*d))
            && started.elapsed() < DEADLINE
        {
            return Some(Reading {
                at: root.clone(),
                disk,
            });
        }
    }
    None
}

impl Desktop {
    fn disk_roots(&self) -> BTreeSet<PathBuf> {
        let mut roots = BTreeSet::new();
        for project in self
            .projects
            .iter()
            .filter(|p| p.kind == ProjectKind::Git && local(&p.path))
        {
            // The primary checkout can be on another volume, even before
            // the background listing for an inactive project has arrived.
            roots.insert(project.path.clone());
            let dir = self.settings.workspace_directory.trim();
            let root = if dir.is_empty() {
                self.store.profile_dir().to_owned()
            } else {
                project.path.join(crate::provision::expand_home(dir))
            };
            if local(&root) {
                roots.insert(root);
            }
            let workspaces = if self.project.as_ref() == Some(project) {
                Some(&self.workspaces)
            } else {
                self.listings.get(&project.path).map(|l| &l.workspaces)
            };
            for w in workspaces.into_iter().flatten().filter(|w| local(&w.path)) {
                roots.insert(w.path.clone());
            }
        }
        roots
    }

    pub(super) fn storage_notice(&mut self, ctx: &egui::Context, blocked: bool) {
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        if !self.settings.disk_space_notices {
            if self.storage_notice.warning.take().is_some() {
                toast::dismiss(ctx, NOTICE);
            }
            self.storage_notice.reviewing = false;
            // A disabled preference must not deliver a previously requested warning.
            if let Some(check) = &mut self.storage_notice.check {
                check.roots.clear();
                if check.job.poll().is_some() {
                    self.storage_notice.check = None;
                }
            }
            return;
        }
        if toast::acted(ctx, SNOOZE) {
            self.settings.disk_notice_at = epoch;
            self.storage_notice.warning = None;
        }
        if toast::acted(ctx, REVIEW) {
            self.storage_notice.reviewing = true;
        }
        if self.storage_notice.reviewing {
            self.storage_dialog(ctx);
            return;
        }
        if !eligible(self.settings.disk_notice_at, epoch) || toast::showing(ctx, NOTICE) {
            return;
        }
        let now = Instant::now();
        let focused = ctx.input(|i| i.focused && !i.viewport().minimized.unwrap_or(false));
        if !focused {
            return;
        }
        if ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Text(_)
                        | egui::Event::Paste(_)
                        | egui::Event::Key { pressed: true, .. }
                        | egui::Event::Ime(_)
                )
            })
        }) {
            self.storage_notice.typed = Some(now);
        }
        let typed = self.storage_notice.typed.get_or_insert(now);
        if blocked
            || ctx.memory(|m| m.top_modal_layer().is_some())
            || now.duration_since(*typed) < QUIET
        {
            ctx.request_repaint_after(QUIET);
            return;
        }
        if let Some(check) = &self.storage_notice.check {
            let Some(result) = check.job.poll() else {
                return;
            };
            let fresh = check.started.elapsed() < DEADLINE && check.roots == self.disk_roots();
            self.storage_notice.check = None;
            if !fresh {
                self.storage_notice.read = None;
                ctx.request_repaint_after(DEADLINE);
                return;
            }
            if let Ok(Some(reading)) = result {
                self.show_disk_warning(ctx, reading, epoch);
                return;
            }
        }
        if let Some(last) = self.storage_notice.read
            && last.elapsed() < RECHECK
        {
            ctx.request_repaint_after(RECHECK.saturating_sub(last.elapsed()));
            return;
        }
        let roots = self.disk_roots();
        if roots.is_empty() {
            return;
        }
        let mut requested = roots.clone();
        let (store, projects) = (self.store.clone(), self.projects.clone());
        self.storage_notice.read = Some(now);
        self.storage_notice.check = Some(Check {
            started: now,
            roots,
            job: Job::start(ctx, move || {
                // A project's own folder for new worktrees can be on a disk of its own.
                requested.extend(projects.iter().filter_map(|p| {
                    let folder = store.repo_settings(&p.path).ok()?.worktree_folder?;
                    ruca_workspace::worktree_place(&p.path, &folder)
                        .ok()
                        .filter(|place| local(place))
                }));
                Ok(first_low(&requested, now, diagnostics::disk_space_at))
            }),
        });
    }

    fn show_disk_warning(&mut self, ctx: &egui::Context, reading: Reading, now: u64) {
        toast::card(
            ctx,
            NOTICE,
            "Your disk is almost full",
            format!(
                "{} available on the workspace volume.",
                amount(reading.disk.available)
            ),
            Some(("Review storage".into(), REVIEW)),
            toast::Card {
                dismissible: true,
                closed: Some(SNOOZE),
                ..Default::default()
            },
            f64::INFINITY,
        );
        self.settings.disk_notice_at = now;
        self.storage_notice.warning = Some(reading);
    }

    fn storage_dialog(&mut self, ctx: &egui::Context) {
        let Some(reading) = &self.storage_notice.warning else {
            self.storage_notice.reviewing = false;
            return;
        };
        let (mut settings, mut cleanup) = (false, false);
        let available = amount(reading.disk.available);
        let total = amount(reading.disk.total);
        let modal = egui::Modal::new(egui::Id::new(REVIEW)).show(ctx, |ui| {
            controls::dialog_width(ui, 386.0);
            ui.strong("Workspace storage");
            controls::dialog_body(ui, 90.0, |ui| {
                ui.label(format!(
                    "{available} available out of {total} at the last check."
                ));
                ui.monospace(reading.at.display().to_string());
                ui.label("Changing the workspace directory affects only new workspaces.");
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Show folder").clicked() {
                    crate::sidebar::reveal(ui.ctx(), &reading.at);
                }
                if ui.button("Copy path").clicked() {
                    toast::copy(ctx, reading.at.display().to_string(), "path");
                }
                settings = ui.button("Workspace settings").clicked();
                cleanup = ui.button("Review workspaces").clicked();
                if controls::primary_button(ui, true, "Done").clicked() {
                    ui.close();
                }
            });
        });
        if settings || cleanup || modal.should_close() {
            self.storage_notice.reviewing = false;
            self.storage_notice.warning = None;
            if settings {
                self.open_settings(ctx, Some(crate::settings::Pane::General));
            }
            if cleanup {
                self.open_cleanup(ctx);
            }
        }
    }
}
