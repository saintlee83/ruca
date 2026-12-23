//! The second half of the review: what each chosen worktree would lose, read again for the
//! confirmation, and the deletions, one after another.
use super::scan::Reads;
use super::*;

/// What was confirmed, checked again right before the deletion.
#[derive(Clone)]
pub(super) enum Approval {
    /// Holds nothing local: the ordinary deletion, for this commit.
    Ordinary(String),
    /// Everything a forced deletion was shown to lose, by its digest.
    Forced([u8; 32]),
}

pub(super) struct Plan {
    pub approval: Approval,
    /// What goes for good.
    pub lost: Vec<String>,
    pub stays: Vec<String>,
    pub rescue: Option<String>,
    children: Vec<PathBuf>,
}

/// One worktree on its way through the confirmation and the run.
pub(super) struct Chosen<S> {
    pub project: Project,
    pub path: PathBuf,
    pub title: String,
    /// The sessions of its terminal tabs, which the confirmation names.
    pub terminals: Vec<Uuid>,
    pub state: S,
}

impl<S> Chosen<S> {
    fn with<T>(self, state: T) -> Chosen<T> {
        Chosen {
            project: self.project,
            path: self.path,
            title: self.title,
            terminals: self.terminals,
            state,
        }
    }
}

pub(super) type Planned = Option<Result<Plan, String>>;

pub(super) struct Confirm {
    pub items: Vec<Chosen<Planned>>,
    /// Back took the keyboard once.
    pub focused: std::cell::Cell<bool>,
    reads: Option<Reads<(usize, io::Result<Plan>)>>,
}

pub(super) fn plan(
    store: &crate::Store,
    sessions: &ruca_sessions::Store,
    project: &Project,
    path: &Path,
    terminals: &[Uuid],
) -> io::Result<Plan> {
    force_delete::check_runs(sessions, path, terminals)?;
    let plan = store.preview_force_removal(project, path)?;
    let held = Held {
        unsaved: vec![],
        terminals: terminals.to_vec(),
    };
    let ordinary = plan.lost.is_empty()
        && plan.unfinished.is_none()
        && plan.children.is_empty()
        && plan.branch.is_some();
    let rescue = force_delete::rescue(&plan);
    let mut lost = force_delete::summary(&plan, &held);
    lost.extend(rescue.iter().map(|_| force_delete::loose(&plan)));
    Ok(Plan {
        approval: if ordinary {
            Approval::Ordinary(plan.head.clone())
        } else {
            Approval::Forced(plan.digest())
        },
        lost,
        stays: force_delete::stays(&plan),
        rescue,
        children: plan.children,
    })
}

impl Confirm {
    pub fn start(ctx: &egui::Context, app: &Desktop, chosen: Vec<Chosen<()>>) -> Self {
        let (store, sessions) = (app.store.clone(), app.sessions.clone());
        let todo: Vec<_> = chosen
            .iter()
            .enumerate()
            .map(|(at, c)| (at, c.project.clone(), c.path.clone(), c.terminals.clone()))
            .collect();
        Self {
            focused: Default::default(),
            reads: Some(Reads::start(ctx, move |out| {
                out.each(&todo, |(at, project, path, terminals)| {
                    (*at, plan(&store, &sessions, project, path, terminals))
                });
            })),
            items: chosen.into_iter().map(|c| c.with(None)).collect(),
        }
    }

    pub fn poll(&mut self) {
        let Some(reads) = &self.reads else {
            return;
        };
        let (found, ended) = reads.take();
        for (at, plan) in found {
            self.items[at].state = Some(plan.map_err(|e| e.to_string()));
        }
        if ended {
            self.reads = None;
            for item in &mut self.items {
                item.state
                    .get_or_insert_with(|| Err("It could not be checked".into()));
            }
        }
    }

    pub fn ready(&self) -> bool {
        self.reads.is_none()
    }

    /// How many can go.
    pub fn count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| matches!(item.state, Some(Ok(_))))
            .count()
    }
}

pub(super) enum State {
    Waiting(Plan),
    /// The way back to its commits, for when it is gone.
    Deleting(Job<Outcome>, Option<String>),
    Deleted(Option<String>),
    Kept(String),
    Partly(String),
}

#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    Deleted,
    Kept(String),
    Partly(String),
}

pub(super) struct Run {
    pub items: Vec<Chosen<State>>,
}

pub(super) struct Counts {
    pub deleted: usize,
    pub kept: usize,
    pub partly: usize,
    /// Gone, with commits only a command brings back.
    pub loose: usize,
}

/// Deletes one worktree as it was confirmed, or says why it was kept.
pub(super) fn delete(
    store: &crate::Store,
    sessions: &ruca_sessions::Store,
    project: &Project,
    path: &Path,
    terminals: &[Uuid],
    approval: &Approval,
) -> Outcome {
    const CHANGED: &str = "It was changed since it was confirmed. Review it again.";
    let mut begun = false;
    // No session can start in the worktree between this look and the deletion.
    let result = sessions.with_starts_paused(|| {
        force_delete::check_runs(sessions, path, terminals)?;
        match approval {
            Approval::Ordinary(head) => {
                begun = true;
                store
                    .remove_linked_worktree(project, path, head)
                    .map(drop)
                    // Its own checks refused.
                    .map_err(|e| match e.kind() {
                        io::ErrorKind::InvalidInput => io::Error::new(e.kind(), CHANGED),
                        _ => e,
                    })
            }
            Approval::Forced(digest) => {
                let now = store.preview_force_removal(project, path)?;
                if now.digest() != *digest {
                    return Err(io::Error::other(CHANGED));
                }
                begun = true;
                store.force_remove_worktree(project, &now)
            }
        }
    });
    let Err(e) = result else {
        return Outcome::Deleted;
    };
    let why = e.to_string();
    let refused = why.strip_prefix("Nothing was deleted: ");
    let partly = begun
        && match approval {
            // Git says this only once it has started to delete.
            Approval::Ordinary(_) => why.contains("failed to delete"),
            Approval::Forced(_) => refused.is_none(),
        };
    if partly {
        Outcome::Partly(why)
    } else {
        Outcome::Kept(refused.unwrap_or(&why).to_owned())
    }
}

impl Run {
    /// Parents before their children: a child that went first would change what was confirmed
    /// of its parent.
    pub fn new(confirm: Confirm) -> Self {
        let mut items: Vec<_> = confirm
            .items
            .into_iter()
            .map(|mut item| {
                let state = match item.state.take() {
                    Some(Ok(plan)) => State::Waiting(plan),
                    Some(Err(why)) => State::Kept(why),
                    None => State::Kept("It was not checked".into()),
                };
                item.with(state)
            })
            .collect();
        let mut parents = BTreeMap::new();
        for item in &items {
            if let State::Waiting(plan) = &item.state {
                for child in &plan.children {
                    parents.insert(child.clone(), item.path.clone());
                }
            }
        }
        items.sort_by_key(|item| {
            let up = std::iter::successors(parents.get(&item.path), |path| parents.get(*path));
            // As many steps as there are links, should they ever form a circle.
            up.take(parents.len()).count()
        });
        Self { items }
    }

    pub fn deleting(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item.state, State::Deleting(..)))
    }

    pub fn finished(&self) -> bool {
        !self
            .items
            .iter()
            .any(|item| matches!(item.state, State::Waiting(_) | State::Deleting(..)))
    }

    /// Keeps what has not begun.
    pub fn stop(&mut self) {
        for item in &mut self.items {
            if matches!(item.state, State::Waiting(_)) {
                item.state = State::Kept("You stopped before it".into());
            }
        }
    }

    pub fn counts(&self) -> Counts {
        let count =
            |of: fn(&State) -> bool| self.items.iter().filter(|item| of(&item.state)).count();
        Counts {
            deleted: count(|s| matches!(s, State::Deleted(_))),
            kept: count(|s| matches!(s, State::Kept(_))),
            partly: count(|s| matches!(s, State::Partly(_))),
            loose: count(|s| matches!(s, State::Deleted(Some(_)))),
        }
    }
}

impl Desktop {
    /// Takes in the deletion that ended and starts the next. True when a row changed.
    pub(super) fn step_cleanup(&mut self, ctx: &egui::Context) -> bool {
        let Some(run) = &mut self.cleanup.run else {
            return false;
        };
        let mut changed = false;
        if let Some(item) = run
            .items
            .iter_mut()
            .find(|item| matches!(item.state, State::Deleting(..)))
            && let State::Deleting(job, rescue) = &mut item.state
        {
            let Some(result) = job.poll() else {
                return false;
            };
            let gone = matches!(result, Ok(Outcome::Deleted));
            item.state = match result {
                Ok(Outcome::Deleted) => State::Deleted(rescue.take()),
                Ok(Outcome::Kept(why)) => State::Kept(why),
                Ok(Outcome::Partly(why)) => State::Partly(why),
                Err(e) => State::Partly(format!("{e} Look at its folder.")),
            };
            let (project, path) = (item.project.clone(), item.path.clone());
            changed = true;
            if gone {
                self.cleaned(&project, &path);
            }
        }
        // What waits for the deletions goes first: opening another workspace, or closing.
        if self.next.is_some() || ctx.input(|i| i.viewport().close_requested()) {
            return changed;
        }
        let open = self.workspace.clone();
        let Some(run) = &mut self.cleanup.run else {
            return changed;
        };
        for item in &mut run.items {
            let State::Waiting(plan) = &mut item.state else {
                continue;
            };
            changed = true;
            // Its editor may hold edits by now, and it would vanish under the user.
            if open.as_ref() == Some(&item.path) {
                item.state = State::Kept("It is open now. Open another workspace first".into());
                continue;
            }
            let (store, sessions) = (self.store.clone(), self.sessions.clone());
            let (project, path) = (item.project.clone(), item.path.clone());
            let (terminals, approval) = (item.terminals.clone(), plan.approval.clone());
            let rescue = plan.rescue.take();
            let job = Job::start(ctx, move || {
                Ok(delete(
                    &store, &sessions, &project, &path, &terminals, &approval,
                ))
            });
            item.state = State::Deleting(job, rescue);
            break;
        }
        changed
    }

    /// Lets go of a deleted worktree without opening the workspace in front again, which may
    /// hold unsaved edits.
    fn cleaned(&mut self, project: &Project, path: &Path) {
        self.let_go(path);
        self.card_notices.remove(path);
        if self.project.as_ref() == Some(project) {
            self.workspaces.retain(|w| w.path != path);
            self.archived.retain(|w| w.path != path);
        }
        if let Some(listing) = self.listings.get_mut(&project.path) {
            listing.workspaces.retain(|w| w.path != path);
        }
        // Its children are on their own now.
        self.reload_metadata(project);
        self.listings_stale = true;
    }
}
