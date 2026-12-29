//! The cards follow what agents and terminals do in Git. Where something may have changed, a look
//! at the project's files tells whether it did, and only then Git lists its worktrees again.
use super::*;
use std::collections::BTreeSet;

/// How long changes are gathered before a look.
const GATHER: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 1_000 });
/// The pause between two looks at a project. It doubles with each look that found something, up to
/// [`LONGEST`]: an agent that commits every second does not keep Git busy.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 5_000 });
const LONGEST: Duration = PAUSE.saturating_mul(12);
/// And it is at least this many times as long as the last look took.
const WORTH: u32 = 20;
/// How often the window in front looks at projects that nothing was told of.
const EVERY: Duration = Duration::from_secs(300);
/// How old GitHub's last answer is before it is asked about a branch that is new here or on the
/// remote. For a commit that is only here, it is [`PULLS_FRESH`].
const NEWS: Duration = Duration::from_secs(60);
/// How many seconds a press counts. The system can keep its end for itself, as after the window was
/// moved by its title bar, and then the button is down for egui until the next click.
const PRESS: f64 = 60.0;

#[derive(Default)]
pub(super) struct Looks {
    /// The projects in which something may have changed, and since when.
    noticed: BTreeMap<PathBuf, Instant>,
    /// Those that wait for a look only, not to be read whatever it says.
    waiting: BTreeSet<PathBuf>,
    ended: BTreeMap<PathBuf, Ended>,
    /// When all projects were noticed the last time.
    round: Option<Instant>,
    /// The project and the workspace that stays in the list while it is open, though it is gone.
    kept: Option<(PathBuf, PathBuf)>,
}

/// How the last reading of a project ended.
struct Ended {
    at: Instant,
    took: Duration,
    /// How many looks in a row found something.
    changed: u32,
}

impl Ended {
    fn rested(&self) -> Instant {
        let pause = (PAUSE * (1 << self.changed.min(6))).min(LONGEST);
        self.at + pause.max(self.took * WORTH)
    }
}

/// What the window knew of a project when a look began.
#[derive(PartialEq)]
pub(super) struct Known {
    workspaces: Vec<Workspace>,
    archived: Vec<Workspace>,
    metadata: BTreeMap<PathBuf, super::super::Metadata>,
}

/// And what it had read of it.
pub(super) struct Before {
    marks: Marks,
    details: BTreeMap<PathBuf, ruca_workspace::lineage::WorkspaceDetails>,
}

/// A branch that GitHub is asked about: its name, its commit and what it is at on the remote.
pub(in crate::sidebar) type Asked = (String, Option<String>, Option<Vec<u8>>);

impl Looks {
    pub(super) fn notice(&mut self, project: &Path) {
        if !self.noticed.contains_key(project) {
            self.noticed.insert(project.to_owned(), Instant::now());
        }
    }

    /// The project is read anyway.
    pub(super) fn skip(&mut self, project: &Path) {
        self.waiting.remove(project);
    }

    /// Whether what waits for the project is only a look.
    pub(super) fn begins(&mut self, project: &Path) -> bool {
        self.waiting.remove(project)
    }

    pub(super) fn ended(&mut self, project: &Path, took: Duration, changed: bool) {
        let before = self.ended.get(project).map_or(0, |last| last.changed);
        let ended = Ended {
            at: Instant::now(),
            took,
            changed: if changed { before + 1 } else { 0 },
        };
        self.ended.insert(project.to_owned(), ended);
    }
}

/// What [`read`] gives if anything is not as in `known`, else a listing that is `unchanged`.
pub(super) fn look(
    store: &ruca_workspace::Store,
    project: &Project,
    known: &Known,
    before: Option<Before>,
) -> io::Result<Listing> {
    let unchanged = || Listing {
        unchanged: true,
        ..Default::default()
    };
    let Ok(now) = Marks::read(&project.path) else {
        // The disk of one of its worktrees does not answer. Git would wait for it without end.
        return Ok(unchanged());
    };
    let shown = store.workspace_details(project, &known.workspaces);
    let metadata = store.project_metadata(project);
    let same = before.is_some_and(|before| {
        now == Some(before.marks)
            && metadata.is_ok_and(|now| now == known.metadata)
            && shown.is_ok_and(|now| now == before.details)
    });
    if same {
        return Ok(unchanged());
    }
    read(store, project)
}

impl Desktop {
    /// An agent's turn or a command ended in this folder.
    pub(crate) fn ended_in(&mut self, folder: &Path) {
        let of = |project: &&Project| {
            let (workspaces, _) = self.listed(project);
            workspaces.iter().any(|w| folder.starts_with(&w.path))
        };
        let projects = self.projects.iter().filter(of);
        let projects: Vec<_> = projects.map(|project| project.path.clone()).collect();
        for path in projects {
            let looks = &mut self.readings.looks;
            looks.notice(&path);
            // Whoever changed so much is done with it.
            if let Some(last) = looks.ended.get_mut(&path) {
                last.changed = 0;
            }
        }
    }

    /// Something changed on the disk of the open workspace.
    pub(crate) fn notice_open_project(&mut self) {
        if let Some(project) = &self.project {
            self.readings.looks.notice(&project.path);
        }
    }

    /// Looks at every project, as soon as each has rested from the last look.
    pub(crate) fn notice_projects(&mut self) {
        self.readings.looks.round = Some(Instant::now());
        for project in &self.projects {
            self.readings.looks.notice(&project.path);
        }
    }

    pub(super) fn known_of(&self, project: &Project) -> Known {
        let (workspaces, metadata) = self.listed(project);
        let archived = match self.listings.get(&project.path) {
            _ if self.project.as_ref() == Some(project) => &self.archived[..],
            Some(listing) => &listing.archived,
            None => &[],
        };
        Known {
            workspaces: workspaces.to_vec(),
            archived: archived.to_vec(),
            metadata: metadata.clone(),
        }
    }

    /// Whether the list may not change under the user: a press on a card or an open menu would be
    /// for another one, and a name that is typed would be gone.
    pub(super) fn hands_on(&self, ctx: &egui::Context) -> bool {
        self.asking()
            || self.renaming.is_some()
            || self.ordering.is_some()
            || egui::Popup::is_any_open(ctx)
            || ctx.input(|i| {
                let began = i.pointer.press_start_time();
                let lately = began.is_none_or(|at| i.time - at < PRESS);
                i.pointer.any_down() && lately || i.pointer.any_released()
            })
    }

    /// Whether Ruca itself is changing the project, and shows what comes of it at the end.
    fn changing(&self, project: &Project) -> bool {
        let creations = self.creations_aside.iter().map(|(creation, _)| creation);
        let open = self
            .project
            .as_ref()
            .is_some_and(|p| p.path == project.path);
        (creations.chain(&self.creation)).any(|creation| creation.project.path == project.path)
            || open && (self.rows_stale || self.rows_job.is_some())
            || (self.listed(project).0.iter()).any(|workspace| self.deletes(&workspace.path))
    }

    /// Has the projects looked at whose time has come.
    pub(super) fn begin_looks(&mut self, ctx: &egui::Context) {
        if !self.follows_disk {
            self.readings.looks.noticed.clear();
            return;
        }
        let now = Instant::now();
        let gone = |(_, path): &mut (PathBuf, PathBuf)| self.workspace.as_ref() != Some(path);
        if let Some((project, _)) = self.readings.looks.kept.take_if(gone) {
            if let Some(row) = self.listings.get_mut(&project) {
                row.marks = None;
            }
            self.readings.looks.notice(&project);
        }
        if ctx.input(|i| i.focused && i.viewport().minimized != Some(true)) {
            let round = *self.readings.looks.round.get_or_insert(now);
            let mut wait = EVERY.saturating_sub(now - round);
            if wait.is_zero() {
                self.notice_projects();
                wait = EVERY;
            }
            ctx.request_repaint_after(wait);
        }
        let hands = self.hands_on(ctx);
        if hands && !(self.readings.looks.noticed.is_empty() && self.readings.running.is_empty()) {
            // Not all that ends this brings a frame.
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        let saves = self.saving.is_some() || !self.saves.is_empty() || self.deleting_worktree();
        let mut next: Option<Duration> = None;
        for (path, since) in std::mem::take(&mut self.readings.looks.noticed) {
            let mut projects = self.projects.iter();
            let project = projects.find(|p| p.path == path && p.kind == ProjectKind::Git);
            let Some(project) = project.filter(|p| {
                // These are read anyway, once they can be.
                self.listings.contains_key(&p.path)
                    && !self.readings.away.contains_key(&p.path)
                    && !self.readings.waiting.contains(&p.path)
            }) else {
                continue;
            };
            let looks = &self.readings.looks;
            let rested = looks.ended.get(&path).map_or(now, Ended::rested);
            let wait = (since + GATHER).max(rested).saturating_duration_since(now);
            if !wait.is_zero() {
                next = Some(next.map_or(wait, |next| next.min(wait)));
            } else if !hands
                && !saves
                && !self.hides(&path)
                && !self.readings.running.contains_key(&path)
                && !self.changing(project)
            {
                self.readings.looks.waiting.insert(path.clone());
                self.readings.waiting.push_back(path);
                continue;
            }
            self.readings.looks.noticed.insert(path, since);
        }
        if let Some(wait) = next {
            ctx.request_repaint_after(wait);
        }
    }

    fn hides(&self, project: &Path) -> bool {
        let mut hidden = self.settings.hidden_projects.iter();
        hidden.any(|hidden| Path::new(hidden) == project)
    }

    /// Takes in what a look read, if the window still shows what it did when that began. Else it is
    /// older than something that was done here.
    pub(super) fn follows(&mut self, project: &Path, known: &Known, row: &mut Listing) -> bool {
        let open = self.project.as_ref().is_some_and(|p| p.path == project);
        let listed = self.projects.iter().find(|p| p.path == project);
        // What Ruca is making or deleting itself is there in part only.
        let same = listed
            .is_some_and(|project| self.known_of(project) == *known && !self.changing(project));
        if !same || self.listings_stale {
            self.readings.looks.notice(project);
            return false;
        }
        if open {
            if let Some(path) =
                self.keep_open_workspace(project, &mut row.workspaces, &mut row.archived)
            {
                row.left_out.missing.retain(|r| r.workspace.path != path);
                row.details.insert(path, Default::default());
            }
            self.workspaces.clone_from(&row.workspaces);
            self.archived.clone_from(&row.archived);
            self.metadata.clone_from(&row.metadata);
        }
        true
    }

    /// A background read must not move the next keystroke to a different terminal.
    /// An explicit deletion already removed the old row in let_go.
    pub(super) fn keep_open_workspace(
        &mut self,
        project: &Path,
        workspaces: &mut Vec<Workspace>,
        archived: &mut Vec<Workspace>,
    ) -> Option<PathBuf> {
        let open = self.workspace.as_ref()?;
        let is_open = |w: &Workspace| w.path == *open;
        let kept = &mut self.readings.looks.kept;
        if workspaces.iter().any(is_open) {
            kept.take_if(|(_, path)| path == open);
            return None;
        }
        let at = self.workspaces.iter().position(is_open)?;
        let archived_elsewhere = archived.iter().any(is_open);
        archived.retain(|w| !is_open(w));
        if !matches!(kept, Some((_, path)) if path == open) {
            let change = if archived_elsewhere {
                "archived"
            } else {
                "removed"
            };
            self.error = Some(format!(
                "The workspace {} was {change}. Its tabs and terminals stay until you open \
                 another one.",
                open.display()
            ));
        }
        *kept = Some((project.to_owned(), open.clone()));
        workspaces.insert(at.min(workspaces.len()), self.workspaces[at].clone());
        Some(open.clone())
    }
}

impl Listing {
    /// None if this is not what the window shows: then only Git can tell.
    pub(super) fn marks_of(&self, known: &Known) -> Option<Before> {
        let same = self.failed.is_none()
            && (&self.workspaces, &self.archived) == (&known.workspaces, &known.archived);
        Some(Before {
            marks: self.marks.clone().filter(|_| same)?,
            details: self.details.clone(),
        })
    }

    /// The branches of its worktrees as GitHub would be asked about them now.
    pub(super) fn branches(&self) -> Vec<Asked> {
        let remote = |branch: &str| self.marks.as_ref()?.remote(branch).cloned();
        let of = |w: &Workspace| {
            let branch = w.branch.clone()?;
            let remote = remote(&branch);
            Some((branch, w.head.clone(), remote))
        };
        self.workspaces.iter().filter_map(of).collect()
    }

    /// Finds out whether GitHub is to be asked about what changed since it was asked.
    pub(super) fn find_news(&mut self) {
        let news = |(branch, head, remote): Asked| {
            let Some(asked) = self.asked.iter().find(|asked| asked.0 == branch) else {
                return Some(NEWS);
            };
            if remote.is_some() && asked.2 != remote {
                return Some(NEWS);
            }
            (asked.1 != head).then_some(PULLS_FRESH)
        };
        self.news = self.branches().into_iter().filter_map(news).min();
    }
}

#[cfg(test)]
mod tests;
