//! The links to notes that Ruca renamed or moved. The other notes are looked through off the UI
//! thread, then a dialog names the files with links that lead nowhere now, and only a yes changes
//! them. Undo of the explorer takes the links back with the move, and Redo does both again.
use super::{Desktop, Page, controls, egui, note_links::read, theme};
use crate::{
    document::Document,
    explorer::{
        self,
        copy::{self, Identity},
    },
    job::Job,
    markdown::notes::moved::{Anew, Moved, Renamed, take_back},
    search,
    sidebar::END_LIMIT,
    toast,
};
use cap_std::fs::Dir;
use egui::{Context, RichText, Ui};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// The keys of the notices.
const LOOKING: &str = "note-links-looking";
const FOUND: &str = "note-links-found";
const DONE: &str = "note-links-done";
/// A search that takes longer says so, and its question waits until it is asked for.
const SOON: Duration = Duration::from_secs(1);
/// As many as the explorer can undo.
const MOST: usize = 50;
/// The files a notice names, and the moves that the question does.
const NAMED: usize = 5;

struct Step {
    from: PathBuf,
    to: PathBuf,
    /// It was Undo or Redo of an earlier one.
    again: bool,
}

/// Links that were changed after a yes, for the moves they belong to.
#[derive(Clone)]
struct Update {
    moves: Vec<(PathBuf, PathBuf)>,
    /// By where each file is now.
    files: HashMap<PathBuf, Vec<Renamed>>,
}

// shortcut: both texts of every file with such a link stay in memory while the question is open,
// keep a hash of the old one when workspaces need it.
struct Change {
    path: PathBuf,
    /// It is one of unsaved edits, which stay unsaved.
    draft: bool,
    before: String,
    after: Anew,
}

/// The entry that a file was, and the one it is since it was written.
type Entries = (Identity, Identity);
/// What became of a change, or why it was not made.
type Done = (Change, Result<Option<Entries>, String>);

#[derive(Default)]
struct Found {
    /// To be asked about.
    asked: Vec<Change>,
    /// Links that a yes to the same move changed, on their way back or forth.
    sure: Vec<Change>,
    /// Files with such links that cannot be changed, and those that cannot be read, with why.
    refused: Vec<String>,
    unread: Vec<String>,
}

struct Looking {
    job: Job<Found>,
    stop: Arc<AtomicBool>,
    since: Instant,
    told: bool,
    /// The last update is to be taken back, which needs no question.
    back: bool,
}

impl Drop for Looking {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// What the dialog says.
struct Question {
    title: String,
    about: String,
    files: Vec<String>,
    drafts: bool,
    left: Vec<String>,
}

enum View {
    /// Waits for its place, as a notice if the user has gone on since.
    Due(bool),
    Notice,
    Dialog,
}

enum After {
    /// The dialog stays until the end.
    Yes(Question),
    /// There can be a question about other files.
    Sure(Found, bool),
    Back(Vec<String>),
}

struct Writing {
    job: Job<Vec<Done>>,
    stop: Arc<AtomicBool>,
    /// Unsaved edits, which were changed at once.
    drafts: Vec<Done>,
    /// How many steps it is for.
    steps: usize,
    after: After,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Looking(Looking),
    Asking(Question, Vec<Change>, View),
    Writing(Writing),
}

#[derive(Default)]
pub(crate) struct NoteMoves {
    /// The workspace, and the folder that was at its path.
    made_in: Option<(PathBuf, Identity)>,
    /// The moves whose links were not settled yet, in their order.
    steps: Vec<Step>,
    state: State,
    updates: Vec<Update>,
    /// Those of other workspaces that are to be settled when these are open again.
    waiting: Vec<NoteMoves>,
}

impl NoteMoves {
    /// What was at `from` is at `to` now. `again` tells that Undo or Redo moved it.
    pub fn moved(&mut self, workspace: &Path, root: Identity, from: &Path, to: &Path, again: bool) {
        self.go_on_in(Some((workspace.to_owned(), root)));
        for update in &mut self.updates {
            let files = std::mem::take(&mut update.files).into_iter();
            let now = |path: PathBuf| explorer::moved(&path, from, to).unwrap_or(path);
            update.files = files.map(|(path, names)| (now(path), names)).collect();
        }
        self.steps.push(Step {
            from: from.to_owned(),
            to: to.to_owned(),
            again,
        });
        // What was found is not right any more. Files that are being written are written first.
        if !matches!(self.state, State::Writing(_)) {
            self.state = State::Idle;
        }
    }

    fn go_on_in(&mut self, made_in: Option<(PathBuf, Identity)>) {
        if self.made_in == made_in {
            return;
        }
        let mut waiting = std::mem::take(&mut self.waiting);
        let at = waiting.iter().position(|own| own.made_in == made_in);
        let next = at.map(|at| waiting.swap_remove(at));
        let last = std::mem::replace(self, next.unwrap_or_default());
        if !last.steps.is_empty() {
            waiting.push(last);
        }
        (self.made_in, self.waiting) = (made_in, waiting);
    }

    /// Lets the files that a yes was for be written when no frame will come any more.
    pub fn finish(&self) {
        if let State::Writing(writing) = &self.state {
            writing.job.settle(END_LIMIT);
        }
        self.waiting.iter().for_each(Self::finish);
    }

    /// The links in each file that were changed with a move which Undo or Redo makes again.
    fn known(&self) -> HashMap<PathBuf, Vec<Renamed>> {
        let mut known = HashMap::<_, Vec<_>>::new();
        for update in &self.updates {
            let of = |step: &&Step| {
                let (from, to) = (&step.from, &step.to);
                let mut moves = update.moves.iter();
                moves.any(|(a, b)| (a, b) == (from, to) || (a, b) == (to, from))
            };
            if self
                .steps
                .iter()
                .filter(|step| step.again)
                .any(|step| of(&step))
            {
                for (path, names) in &update.files {
                    let names = names.iter().cloned();
                    known.entry(path.clone()).or_default().extend(names);
                }
            }
        }
        known
    }

    /// Remembers the way back of links that Undo or Redo changed.
    fn record(&mut self, change: &Change) {
        let updates = self.updates.iter_mut();
        for known in updates.filter_map(|update| update.files.get_mut(&change.path)) {
            for name in &change.after.names {
                let same = |old: &&mut Renamed| (&old.now, &old.was) == (&name.was, &name.now);
                if let Some(old) = known.iter_mut().find(same) {
                    old.clone_from(name);
                }
            }
        }
    }
}

/// Takes away the notices about another workspace, and a click on one that nobody saw yet.
fn hush(ctx: &Context) {
    for notice in [LOOKING, FOUND, DONE] {
        toast::dismiss(ctx, notice);
        toast::acted(ctx, notice);
    }
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn links_in(changes: &[Change]) -> String {
    let links = changes.iter().map(|change| change.after.names.len()).sum();
    format!(
        "{} in {}",
        count(links, "link"),
        count(changes.len(), "file")
    )
}

fn stays(path: &Path, why: impl std::fmt::Display) -> String {
    format!("{}: {why}", path.display())
}

/// The first of the lines, and how many more there are.
fn first(lines: &[String]) -> String {
    let more = lines.len().saturating_sub(NAMED);
    let mut text = lines[..lines.len() - more].join("\n");
    if more > 0 {
        text.push_str(&format!("\nand {more} more"));
    }
    text
}

/// Says which links are as they were, and why.
fn warn(ctx: &Context, files: &[String]) {
    if !files.is_empty() {
        let said = "Links to what you moved stay as they are in";
        toast::warning(ctx, format!("{said}\n{}", first(files)));
    }
}

/// Writes one file, unless it is another text by now than the one that was looked at.
fn write(root: &Dir, change: &Change) -> Result<Option<Entries>, String> {
    let entry = || copy::entry(root, &change.path);
    let was = entry();
    let mut doc = Document::open(root, change.path.clone()).map_err(|e| e.to_string())?;
    if doc.text != change.before {
        return Err("It changed meanwhile.".to_owned());
    }
    doc.text = change.after.text.as_str().into();
    doc.save(root).map_err(|e| match doc.stale {
        true => "It changed meanwhile.".to_owned(),
        false => e.to_string(),
    })?;
    Ok(was.ok().zip(entry().ok()))
}

/// Everything that a search reads.
struct Look {
    root: Arc<Dir>,
    workspace: PathBuf,
    /// Unsaved edits, which count instead of what is on the disk.
    drafts: HashMap<PathBuf, String>,
    stop: Arc<AtomicBool>,
}

impl Look {
    fn read(&self, path: &Path) -> io::Result<String> {
        match self.drafts.get(path) {
            Some(text) => Ok(text.clone()),
            None => read(&self.root, path),
        }
    }

    /// The change, or why there can be none.
    fn change(&self, path: PathBuf, before: String, after: Anew) -> Result<Change, String> {
        let draft = self.drafts.contains_key(&path);
        let locked = self.root.symlink_metadata(&path);
        if !draft && locked.is_ok_and(|meta| meta.permissions().readonly()) {
            return Err(stays(&path, "It is read-only."));
        }
        Ok(Change {
            path,
            draft,
            before,
            after,
        })
    }

    /// Whether the file is in a repository of its own, such as a submodule or another worktree,
    /// that no move has to do with: opened by itself, its links lead to its own notes.
    fn elsewhere(&self, path: &Path, moves: &[(PathBuf, PathBuf)]) -> bool {
        let folders = path.ancestors().skip(1);
        let mut folders = folders.filter(|folder| !folder.as_os_str().is_empty());
        folders.any(|folder| {
            let near =
                |(_, to): &(PathBuf, PathBuf)| to.starts_with(folder) || folder.starts_with(to);
            self.root.symlink_metadata(folder.join(".git")).is_ok() && !moves.iter().any(near)
        })
    }

    /// Whether there can be a note in what is at `path`.
    fn holds_notes(&self, path: &Path) -> bool {
        let meta = self.root.symlink_metadata(path);
        if meta.is_ok_and(|meta| meta.is_dir()) {
            let folder = self.workspace.join(path);
            search::notes(&folder, &self.stop).next().is_some()
        } else {
            search::is_note(path)
        }
    }

    /// Looks for the links that `moves` broke. Those that are `known` need no question.
    fn run(
        &self,
        moves: &[(PathBuf, PathBuf)],
        mut known: HashMap<PathBuf, Vec<Renamed>>,
    ) -> Found {
        let mut found = Found::default();
        if !moves.iter().any(|(_, to)| self.holds_notes(to)) {
            return found;
        }
        let mut paths: Vec<_> = search::notes(&self.workspace, &self.stop).collect();
        paths.sort();
        let Some(moved) = Moved::new(&paths, moves) else {
            return found;
        };
        for path in paths {
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            let mut text = match self.read(&path) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    found.unread.push(stays(&path, e));
                    continue;
                }
            };
            let known = known.remove(&path);
            for known in known.map(Some).into_iter().chain([None]) {
                let sure = known.is_some();
                let change = match moved.rewrite(&text, known) {
                    Ok(None) => continue,
                    Ok(Some(_)) if !sure && self.elsewhere(&path, moves) => {
                        Err(stays(&path, "It is in a Git repository of its own."))
                    }
                    Ok(Some(after)) => self.change(path.clone(), text, after),
                    Err(why) => Err(stays(&path, why)),
                };
                let change = match change {
                    Ok(change) => change,
                    Err(why) => {
                        found.refused.push(why);
                        break;
                    }
                };
                // The question is about the text that the known ones leave.
                text = change.after.text.clone();
                if sure {
                    found.sure.push(change);
                } else {
                    found.asked.push(change);
                }
            }
        }
        found
    }

    /// Looks for the links that `update` changed, to take that back.
    fn back(&self, update: Update) -> Found {
        let mut found = Found::default();
        for (path, names) in update.files {
            let anew = self.read(&path).map_err(|e| e.to_string());
            let anew = anew.and_then(|text| Ok((take_back(&text, &names)?, text)));
            let change = match anew {
                Ok((None, _)) => continue,
                Ok((Some(after), text)) => self.change(path, text, after),
                Err(why) => Err(stays(&path, why)),
            };
            match change {
                Ok(change) => found.sure.push(change),
                Err(why) => found.refused.push(why),
            }
        }
        found
    }
}

impl Question {
    fn new(steps: &[Step], changes: &[Change], left: Vec<String>) -> Self {
        let file = |change: &Change| {
            let draft = if change.draft {
                ", in your unsaved edits"
            } else {
                ""
            };
            let links = count(change.after.names.len(), "link");
            stays(&change.path, format!("{links}{draft}"))
        };
        let step = |step: &Step| format!("{} is {} now.", step.from.display(), step.to.display());
        Self {
            title: format!("Update {}?", links_in(changes)),
            about: first(&steps.iter().map(step).collect::<Vec<_>>()),
            files: changes.iter().map(file).collect(),
            drafts: changes.iter().any(|change| change.draft),
            left,
        }
    }

    /// Asks. While `busy` with a yes it waits for the end, and a no stops that.
    fn show(&self, ctx: &Context, busy: bool) -> Option<bool> {
        let mut answer = None;
        let quiet = theme::palette(ctx).muted_foreground;
        let modal = egui::Modal::new("note-links".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 460.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                let say = |ui: &mut Ui, text: &str| {
                    ui.label(RichText::new(text).size(13.0).color(quiet));
                };
                ui.heading(&self.title);
                let room = (ctx.screen_rect().height() - 150.0).max(100.0);
                let area = egui::ScrollArea::vertical().auto_shrink([false, true]);
                area.max_height(room).show(ui, |ui| {
                    say(ui, &self.about);
                    say(
                        ui,
                        "Links in these files lead nowhere now, or to another note:",
                    );
                    controls::line_list(ui, "changed", &self.files, String::clone);
                    if self.drafts {
                        say(
                            ui,
                            "Unsaved edits change in the editor. Save them to keep the links.",
                        );
                    }
                    if !self.left.is_empty() {
                        say(ui, "These files stay as they are:");
                        controls::line_list(ui, "left", &self.left, String::clone);
                    }
                });
                ui.add_space(8.0);
                let (yes, no) = if busy {
                    ("Updating…", "Stop")
                } else {
                    ("Update links", "Leave them")
                };
                let row = egui::Layout::right_to_left(egui::Align::Center);
                ui.horizontal(|ui| {
                    ui.with_layout(row, |ui| {
                        if controls::primary_button(ui, !busy, yes).clicked() {
                            answer = Some(true);
                        }
                        let no = controls::ghost_button(ui, true, no);
                        // So that Enter, still pressed for the new name, changes nothing.
                        if ui.memory(|memory| memory.focused().is_none()) {
                            no.request_focus();
                        }
                        if no.clicked() {
                            answer = Some(false);
                        }
                    });
                });
            });
        answer.or_else(|| (!busy && modal.should_close()).then_some(false))
    }
}

impl Desktop {
    pub(crate) fn note_moves_frame(&mut self, ctx: &Context) {
        let own = &mut self.note_moves;
        if own.made_in.is_none() {
            return;
        }
        let open = self.workspace.as_ref().zip(self.explorer.as_ref());
        let is_open = |own: &NoteMoves| {
            let made_in = own.made_in.as_ref();
            made_in.is_some_and(|(at, id)| open.is_some_and(|(w, tree)| w == at && tree.id == *id))
        };
        if let Some(back) = own.waiting.iter().find(|own| is_open(own)) {
            let made_in = back.made_in.clone();
            own.go_on_in(made_in);
            hush(ctx);
        }
        let here = is_open(own);
        let state = std::mem::take(&mut self.note_moves.state);
        self.note_moves.state = match state {
            State::Writing(writing) => self.note_links_written(ctx, writing),
            state if !here => {
                hush(ctx);
                match state {
                    // It is asked when the workspace is open again.
                    State::Asking(question, changes, _) => {
                        State::Asking(question, changes, View::Due(true))
                    }
                    state => state,
                }
            }
            State::Idle => self.look_for_note_links(ctx),
            State::Looking(looking) => self.found_note_links(ctx, looking),
            State::Asking(question, changes, view) => {
                self.ask_about_note_links(ctx, question, changes, view)
            }
        };
    }

    fn look_for_note_links(&mut self, ctx: &Context) -> State {
        let back = toast::acted(ctx, DONE);
        let own = &self.note_moves;
        let last = own.updates.last().filter(|_| back).cloned();
        let (Some(explorer), Some((workspace, _))) = (&self.explorer, &own.made_in) else {
            return State::Idle;
        };
        if own.steps.is_empty() && last.is_none() {
            return State::Idle;
        }
        for notice in [FOUND, DONE] {
            toast::dismiss(ctx, notice);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let drafts = explorer.documents.iter().filter(|doc| doc.dirty());
        let look = Look {
            root: explorer.root.clone(),
            workspace: workspace.clone(),
            drafts: drafts
                .map(|doc| (doc.path.clone(), doc.text.to_string()))
                .collect(),
            stop: stop.clone(),
        };
        let back = own.steps.is_empty();
        let job = match last.filter(|_| back) {
            Some(update) => Job::start(ctx, move || Ok(look.back(update))),
            None => {
                let moves = own.steps.iter();
                let moves: Vec<_> = moves
                    .map(|step| (step.from.clone(), step.to.clone()))
                    .collect();
                let known = own.known();
                Job::start(ctx, move || Ok(look.run(&moves, known)))
            }
        };
        State::Looking(Looking {
            job,
            stop,
            since: Instant::now(),
            told: false,
            back,
        })
    }

    fn found_note_links(&mut self, ctx: &Context, mut looking: Looking) -> State {
        if toast::acted(ctx, LOOKING) {
            self.note_moves.steps.clear();
            return State::Idle;
        }
        let Some(found) = looking.job.poll() else {
            let wait = SOON.saturating_sub(looking.since.elapsed());
            if !wait.is_zero() {
                ctx.request_repaint_after(wait);
            } else if !std::mem::replace(&mut looking.told, true) {
                let title = "Looking for links to what you moved";
                toast::action(ctx, title, "", "Stop", LOOKING, f64::INFINITY);
            }
            return State::Looking(looking);
        };
        toast::dismiss(ctx, LOOKING);
        let mut found = match found {
            Ok(found) => found,
            Err(e) => {
                self.note_moves.steps.clear();
                self.error = Some(format!("The links to what you moved stay as they are: {e}"));
                return State::Idle;
            }
        };
        let sure = std::mem::take(&mut found.sure);
        if looking.back {
            if sure.is_empty() && found.refused.is_empty() {
                toast::info(ctx, "Nothing to take back: the links were changed since.");
            }
            return self.write_note_links(ctx, sure, After::Back(found.refused));
        }
        if sure.is_empty() {
            return self.question_note_links(ctx, found, looking.told);
        }
        self.write_note_links(ctx, sure, After::Sure(found, looking.told))
    }

    fn question_note_links(&mut self, ctx: &Context, found: Found, told: bool) -> State {
        if found.asked.is_empty() {
            self.note_moves.steps.clear();
            warn(ctx, &found.refused);
            return State::Idle;
        }
        let left = [found.refused, found.unread].concat();
        let question = Question::new(&self.note_moves.steps, &found.asked, left);
        ctx.request_repaint();
        State::Asking(question, found.asked, View::Due(told))
    }

    fn ask_about_note_links(
        &mut self,
        ctx: &Context,
        question: Question,
        changes: Vec<Change>,
        view: View,
    ) -> State {
        let answer = match view {
            View::Due(true) => {
                let title = question.title.clone();
                toast::action(ctx, title, "", "Review…", FOUND, f64::INFINITY);
                return State::Asking(question, changes, View::Notice);
            }
            View::Due(false) => {
                let busy = self.prompt.is_some() || ctx.memory(|m| m.top_modal_layer().is_some());
                if busy {
                    // Nothing else may draw a frame once the other dialog is gone.
                    ctx.request_repaint_after(SOON / 4);
                }
                if busy || self.page != Page::Workbench {
                    return State::Asking(question, changes, View::Due(false));
                }
                ctx.memory_mut(|memory| {
                    let had = memory.focused();
                    had.inspect(|had| memory.surrender_focus(*had));
                });
                question.show(ctx, false)
            }
            View::Notice if toast::acted(ctx, FOUND) => {
                ctx.request_repaint();
                return State::Asking(question, changes, View::Due(false));
            }
            View::Notice if toast::showing(ctx, FOUND) => {
                return State::Asking(question, changes, View::Notice);
            }
            // It was closed.
            View::Notice => Some(false),
            View::Dialog => question.show(ctx, false),
        };
        match answer {
            None => State::Asking(question, changes, View::Dialog),
            Some(true) => self.write_note_links(ctx, changes, After::Yes(question)),
            Some(false) => {
                self.note_moves.steps.clear();
                State::Idle
            }
        }
    }

    /// Changes unsaved edits at once, and files off the UI thread.
    fn write_note_links(&mut self, ctx: &Context, changes: Vec<Change>, after: After) -> State {
        let Some(explorer) = &mut self.explorer else {
            return State::Idle;
        };
        let (mut drafts, mut files) = (vec![], vec![]);
        for change in changes {
            let mut open = explorer.documents.iter_mut();
            match open.find(|doc| doc.path == change.path && doc.dirty()) {
                None => files.push(change),
                Some(doc) if doc.text == change.before => {
                    doc.text = change.after.text.as_str().into();
                    drafts.push((change, Ok(None)));
                }
                Some(_) => drafts.push((change, Err("It was edited meanwhile.".to_owned()))),
            }
        }
        if !drafts.is_empty() {
            self.edited_at = Some(Instant::now());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (root, stopped) = (explorer.root.clone(), stop.clone());
        let job = Job::start(ctx, move || {
            let files = files.into_iter().map(|change| {
                let done = match stopped.load(Ordering::Relaxed) {
                    true => Err("You stopped before its turn.".to_owned()),
                    false => write(&root, &change),
                };
                (change, done)
            });
            Ok(files.collect())
        });
        State::Writing(Writing {
            job,
            stop,
            drafts,
            steps: self.note_moves.steps.len(),
            after,
        })
    }

    fn note_links_written(&mut self, ctx: &Context, writing: Writing) -> State {
        let Some(written) = writing.job.poll() else {
            if let After::Yes(question) = &writing.after
                && question.show(ctx, true).is_some()
            {
                writing.stop.store(true, Ordering::Relaxed);
            }
            return State::Writing(writing);
        };
        let mut done = writing.drafts;
        match written {
            Ok(files) => done.extend(files),
            Err(e) => self.error = Some(format!("Not all links were updated: {e}")),
        }
        let (mut changed, mut left) = (vec![], vec![]);
        for (change, result) in done {
            match result {
                Ok(entries) => {
                    if let Some((was, is)) = entries {
                        // The explorer could not undo the move of a file that is another now.
                        self.tree_history.saved(&change.path, was, is);
                    }
                    changed.push(change);
                }
                Err(why) => left.push(stays(&change.path, why)),
            }
        }
        let links = links_in(&changed);
        if !changed.is_empty() {
            self.read_again(ctx);
        }
        let own = &mut self.note_moves;
        match writing.after {
            After::Yes(_) => {
                let steps = own.steps.drain(..writing.steps);
                let moves = steps.map(|step| (step.from, step.to)).collect();
                if !changed.is_empty() {
                    let files = changed.into_iter();
                    let files = files.map(|change| (change.path, change.after.names));
                    own.updates.push(Update {
                        moves,
                        files: files.collect(),
                    });
                    if own.updates.len() > MOST {
                        own.updates.remove(0);
                    }
                    let title = format!("Updated {links}");
                    toast::action(ctx, title, "", "Undo", DONE, 10.0);
                }
                warn(ctx, &left);
                State::Idle
            }
            After::Sure(found, told) => {
                for change in &changed {
                    own.record(change);
                }
                if !changed.is_empty() {
                    toast::info(ctx, format!("Updated {links}"));
                }
                warn(ctx, &left);
                if own.steps.len() > writing.steps {
                    // Something else was moved meanwhile, so all is looked for again.
                    return State::Idle;
                }
                self.question_note_links(ctx, found, told)
            }
            After::Back(refused) => {
                own.updates.pop();
                if !changed.is_empty() {
                    toast::info(ctx, format!("Took back {links}"));
                }
                left.extend(refused);
                warn(ctx, &left);
                State::Idle
            }
        }
    }
}

#[cfg(test)]
mod tests;
