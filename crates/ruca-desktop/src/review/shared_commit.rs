//! One message for one commit in each repository of a folder workspace that has something
//! staged. A worker makes them one after the other, each like the Commit of its own section.
use super::{recovery::Files, *};
use ruca_workspace::index::staged_changes;
use std::sync::atomic::Ordering::Relaxed;

/// Where one repository's commit stands.
#[derive(Clone, PartialEq)]
enum State {
    Waiting,
    Running,
    Done,
    Failed(String),
    /// By the user, and nothing was committed there.
    Stopped(String),
}

struct Step {
    title: String,
    path: PathBuf,
    /// What was shown as staged when it began.
    staged: Files,
}

struct Run {
    message: String,
    steps: Vec<Step>,
    states: Arc<Mutex<Vec<State>>>,
    stop: Arc<AtomicBool>,
    /// The Git of each step.
    online: Vec<Arc<Online>>,
    job: Job<()>,
}

impl Run {
    fn states(&self) -> Vec<State> {
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The commit all repositories of one folder share.
#[derive(Default)]
pub(super) struct Shared {
    unfolded: bool,
    message: String,
    run: Option<Run>,
    /// What the last run did, by repository.
    done: Vec<(String, State)>,
}

impl Shared {
    pub fn written(&self) -> bool {
        !self.message.trim().is_empty()
    }

    /// Whether it is committing in this checkout, or about to.
    fn holds(&self, worktree: &Path) -> bool {
        let steps = self.run.iter().flat_map(|run| &run.steps);
        steps.into_iter().any(|step| step.path == worktree)
    }

    /// Lets no further commit begin.
    pub(super) fn stop(&self) {
        if let Some(run) = &self.run {
            run.stop.store(true, Relaxed);
        }
    }
}

/// How a repository stands to the shared commit.
enum Part {
    /// It takes part, with this many files.
    Staged(String),
    Nothing,
    /// Its status is not known yet.
    Reading,
    Out(String),
}

impl Review {
    pub(super) fn shares_commit(&self, worktree: &Path) -> bool {
        self.shared.values().any(|shared| shared.holds(worktree))
    }

    /// Takes in the shared commits that ended: a failed one is also kept in its repository's own
    /// section, with what repairs a failed commit there.
    pub(super) fn settle_shared(&mut self) {
        let mut ended = vec![];
        for shared in self.shared.values_mut() {
            let Some(result) = shared.run.as_ref().and_then(|run| run.job.poll()) else {
                continue;
            };
            let Some(run) = shared.run.take() else {
                continue;
            };
            let mut states = run.states();
            if let Err(error) = result {
                let cut = states.iter_mut().filter(|state| **state == State::Running);
                cut.for_each(|state| *state = State::Failed(error.to_string()));
            }
            // What was typed stays until every repository has it.
            if states.iter().all(|state| *state == State::Done) {
                shared.message.clear();
            }
            let titles = run.steps.iter().map(|step| step.title.clone());
            shared.done = titles.zip(states.iter().cloned()).collect();
            ended.extend(
                run.steps
                    .into_iter()
                    .zip(states)
                    .map(|(step, state)| (step, state, run.message.clone())),
            );
        }
        for (step, state, message) in ended {
            let section = if self.worktree.as_ref() == Some(&step.path) {
                Some(&mut *self)
            } else {
                self.sections
                    .get_mut(&step.path)
                    .map(|section| &mut **section)
            };
            match (state, section) {
                (State::Failed(error), Some(section)) => {
                    section.unfolded = Some(true);
                    section.actions.commit_failed(message, step.staged, &error);
                }
                (State::Failed(error), None) => {
                    let actions = self.parked.entry(step.path.clone()).or_default();
                    actions.commit_failed(message, step.staged, &error);
                }
                // Until its status is read again, another try must not take it in once more.
                (State::Done, Some(section)) => {
                    if let Some((_, status)) = &mut section.parsed {
                        status.staged.clear();
                        section.listed.forget();
                    }
                }
                _ => {}
            }
            self.invalidate_worktree(&step.path);
        }
    }

    fn part(&self) -> Part {
        let (data, status) = match (&self.status.result, &self.parsed) {
            (Some(Ok(data)), Some((_, status))) => (data, status),
            (Some(Err(_)), _) => return Part::Out("it could not be read".into()),
            _ => return Part::Reading,
        };
        let mut entries = status.staged.iter().chain(&status.unstaged);
        if entries.any(|entry| entry.conflict.is_some()) {
            return Part::Out("resolve its conflicts first".into());
        }
        if status.staged.is_empty() {
            return if data.truncated {
                Part::Out("it has too many changes to list what is staged".into())
            } else {
                Part::Nothing
            };
        }
        if let Some(stopped) = &self.stopped {
            let name = paused::name(stopped.kind).to_lowercase();
            return Part::Out(format!("finish or abort its {name} first"));
        }
        if self.actions.busy() {
            return Part::Out("it is busy with another change".into());
        }
        match status.staged.len() {
            n if data.truncated => Part::Staged(format!("{n}+ files")),
            1 => Part::Staged("1 file".into()),
            n => Part::Staged(format!("{n} files")),
        }
    }

    /// The card above the sections of `folder`: which repositories take part, the message, and
    /// afterwards what happened in each.
    pub(crate) fn shared_commit(
        &mut self,
        ui: &mut Ui,
        folder: &FolderRegistration,
        items: &[AttachedWorktree],
        missing: impl Iterator<Item = String>,
        store: &Store,
    ) {
        self.settle_shared();
        let (mut parts, mut nothing) = (vec![], vec![]);
        let mut out: Vec<_> = missing
            .map(|name| format!("{name}: its checkout is missing"))
            .collect();
        let mut reading = false;
        for item in items {
            let path = &item.workspace.path;
            let part = match self.sections.get(path) {
                // It can have been moved here from another folder meanwhile.
                _ if self.shares_commit(path) => Part::Out("it is being committed".into()),
                Some(section) => section.part(),
                None => Part::Reading,
            };
            match part {
                Part::Staged(files) => parts.push((item, files)),
                Part::Nothing => nothing.push(sections::title(item)),
                Part::Out(why) => out.push(format!("{}: {why}", sections::title(item))),
                Part::Reading => reading = true,
            }
        }
        let shared = self
            .shared
            .entry(folder.folder_workspace_id.clone())
            .or_default();
        let failed = |(_, state): &(String, State)| *state != State::Done;
        let state = match &shared.run {
            Some(_) => "Committing…".to_owned(),
            None if shared.done.iter().any(failed) => "Not all done".to_owned(),
            None if reading => "Reading…".to_owned(),
            None => match parts.len() {
                0 => "None staged".to_owned(),
                n => format!("{n} staged"),
            },
        };
        let title = "Commit in each repository";
        let (toggled, _) = sections::header(ui, title, &state, Some(shared.unfolded), false);
        shared.unfolded ^= toggled;
        if !shared.unfolded {
            return;
        }
        let mut start = false;
        let weak = |ui: &mut Ui, text: String| {
            let text = egui::RichText::new(text).size(12.0).weak();
            ui.add(egui::Label::new(text).wrap());
        };
        egui::Frame::new().inner_margin(8).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if let Some(run) = &shared.run {
                let stopping = run.stop.load(Relaxed);
                let states = run.states();
                for (step, state) in run.steps.iter().zip(&states) {
                    outcome(ui, &step.title, state, !stopping);
                }
                for (index, online) in run.online.iter().enumerate() {
                    ui.push_id(index, |ui| recovery::way_out(ui, online));
                }
                if states.iter().filter(|s| **s == State::Waiting).count() > 0 && !stopping {
                    let stop = controls::ghost_button(ui, true, "Stop after this one");
                    if stop.clicked() {
                        shared.stop();
                    }
                }
                return;
            }
            let field = ui.add(
                egui::TextEdit::multiline(&mut shared.message)
                    .id_salt(("shared-message", &folder.folder_workspace_id))
                    .hint_text("Message for every repository")
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            let enter = field.has_focus()
                && ui.memory(|memory| memory.top_modal_layer().is_none())
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
            for (item, files) in &parts {
                ui.add(egui::Label::new(format!("{} · {files}", sections::title(item))).wrap());
            }
            if !nothing.is_empty() {
                weak(ui, format!("Nothing staged in {}.", nothing.join(", ")));
            }
            for out in out {
                weak(ui, format!("Left out: {out}."));
            }
            let blocked = if reading {
                Some("Wait until every repository is read".to_owned())
            } else if parts.is_empty() {
                Some("Stage at least one file to commit".to_owned())
            } else if shared.message.trim().is_empty() {
                Some("Enter a commit message".to_owned())
            } else {
                let checked = ruca_workspace::index::validate_commit_message(&shared.message);
                checked.err().map(|error| error.to_string())
            };
            let label = match parts.len() {
                1 => "Commit in 1 repository".to_owned(),
                n => format!("Commit in {n} repositories"),
            };
            let commit = controls::primary_button(ui, blocked.is_none(), &label);
            start = blocked.is_none() && (commit.clicked() || enter);
            if let Some(why) = blocked {
                commit.on_disabled_hover_text(why);
            }
            if !shared.done.is_empty() && !start {
                ui.separator();
                for (title, state) in &shared.done {
                    outcome(ui, title, state, false);
                }
                if shared.done.iter().any(failed) {
                    weak(ui, "The message is kept for what is left.".into());
                }
                if controls::ghost_button(ui, true, "Dismiss").clicked() {
                    shared.done.clear();
                }
            }
        });
        if start {
            let items: Vec<_> = parts.into_iter().map(|(item, _)| item.clone()).collect();
            self.commit_in_each(ui.ctx(), folder, items, store);
        }
    }

    fn commit_in_each(
        &mut self,
        ctx: &egui::Context,
        folder: &FolderRegistration,
        items: Vec<AttachedWorktree>,
        store: &Store,
    ) {
        let mut steps = vec![];
        for item in &items {
            let Some(section) = self.sections.get_mut(&item.workspace.path) else {
                return;
            };
            section.actions.forget_failure();
            let staged = section.parsed.as_ref();
            steps.push(Step {
                title: sections::title(item),
                path: item.workspace.path.clone(),
                staged: staged.map_or(vec![], |(_, status)| recovery::files(&status.staged)),
            });
        }
        let shared = self
            .shared
            .entry(folder.folder_workspace_id.clone())
            .or_default();
        let message = shared.message.clone();
        let states = Arc::new(Mutex::new(vec![State::Waiting; items.len()]));
        let stop = Arc::new(AtomicBool::new(false));
        let (told, stopped, said) = (states.clone(), stop.clone(), message.clone());
        let (store, folder, shown) = (store.clone(), folder.clone(), ctx.clone());
        let online: Vec<_> = items
            .iter()
            .map(|item| recovery::at_work(ctx, &item.workspace.path))
            .collect();
        let working = online.clone();
        let files: Vec<_> = steps.iter().map(|step| step.staged.clone()).collect();
        let job = Job::start(ctx, move || {
            // All of them before the first commit, which can take long: an agent may stage
            // something meanwhile.
            let look = |(item, files)| still_shown(&store, &folder, item, files);
            let looks: Vec<_> = items.iter().zip(&files).map(look).collect();
            for (index, (item, seen)) in items.iter().zip(looks).enumerate() {
                if stopped.load(Relaxed) {
                    break;
                }
                let tell = |state| {
                    told.lock().unwrap_or_else(PoisonError::into_inner)[index] = state;
                    shown.request_repaint();
                };
                tell(State::Running);
                let online = &working[index];
                let done =
                    seen.and_then(|seen| commit(&store, &folder, item, &seen, &said, online));
                let ended = matches!(&done, Err(e) if e.kind() == io::ErrorKind::Interrupted);
                // Also where the commit ended by itself just then.
                let last = ended || online.stopped();
                tell(match done {
                    Ok(()) => State::Done,
                    Err(error) if stopping::made(&error) => State::Done,
                    Err(error) if ended => State::Stopped(error.to_string()),
                    Err(error) => State::Failed(error.to_string()),
                });
                if last {
                    break;
                }
            }
            Ok(())
        });
        shared.done.clear();
        shared.run = Some(Run {
            message,
            steps,
            states,
            stop,
            online,
            job,
        });
    }
}

pub(super) fn changed() -> io::Error {
    io::Error::other(
        "What is staged changed since it was shown, so it was not committed. Look at it and commit again.",
    )
}

/// What is staged, while these are still its files.
fn still_shown(
    store: &Store,
    folder: &FolderRegistration,
    item: &AttachedWorktree,
    files: &Files,
) -> io::Result<Vec<u8>> {
    store.verify_attachment(folder, item)?;
    let path = &item.workspace.path;
    let staged = staged_changes(path)?;
    let status = parse_status(complete(&comparison::file::status(path)?.text));
    if recovery::files(&status.staged) != *files {
        return Err(changed());
    }
    Ok(staged)
}

fn commit(
    store: &Store,
    folder: &FolderRegistration,
    item: &AttachedWorktree,
    seen: &[u8],
    message: &str,
    online: &Online,
) -> io::Result<()> {
    store.verify_attachment(folder, item)?;
    let path = &item.workspace.path;
    // One that began since would take this commit for its own.
    let under_way = ruca_workspace::index::activity::conflict_operation(path)?;
    if under_way != "unknown" {
        return Err(io::Error::other(format!(
            "Finish or abort the {under_way} before committing."
        )));
    }
    if staged_changes(path)? != seen {
        return Err(changed());
    }
    commit_staged_online(path, message, Some(online)).map(drop)
}

fn outcome(ui: &mut Ui, title: &str, state: &State, going_on: bool) {
    let p = theme::palette(ui.ctx());
    let (said, ink, tip) = match state {
        State::Waiting if going_on => ("waiting".to_owned(), p.muted_foreground, None),
        State::Waiting => ("not started".to_owned(), p.muted_foreground, None),
        State::Running => ("committing…".to_owned(), p.foreground, None),
        State::Done => ("committed".to_owned(), p.git_added, None),
        State::Stopped(how) => (how.clone(), p.muted_foreground, None),
        State::Failed(error) => {
            let error = clean(error);
            let first = error.lines().next().unwrap_or_default().to_owned();
            let said = format!("not committed. {first}");
            (said, p.destructive, Some(error))
        }
    };
    let text = egui::RichText::new(format!("{title}: {said}")).size(12.5);
    let shown = ui.add(egui::Label::new(text.color(ink)).wrap());
    if let Some(tip) = tip {
        shown.on_hover_text(tip);
    }
}
