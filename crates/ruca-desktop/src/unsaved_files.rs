//! Text that was typed into an editor and not saved, kept in the profile's `unsaved-files` until it
//! is saved or given up, so that a crash or a power cut does not take it.
//!
//! shortcut: a store beside that of the unsent chat text (`chat::drafts`), which bounds and
//! filters its texts. Join the folders, the threads and the two switches once both have settled.
mod store;
pub(crate) use store::reconnect_files;

use crate::{
    Desktop, controls,
    document::{
        Document,
        kept::{Kept, State},
    },
    egui,
    explorer::Explorer,
    settings::{group, quiet},
    toast,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub(crate) const LABEL: &str = "Keep unsaved text of files";
const FOLDER: &str = "unsaved-files";
const NOTICE: &str = "unsaved-files-failed";

/// It is written this long after the last key, or after this much typing without a pause.
const STILL: Duration = Duration::from_secs(1);
const LATEST: Duration = Duration::from_secs(5);
/// What is written in a second at most, so that a text of 4 MiB is written every 8 seconds.
const BYTES_A_SECOND: usize = 512 * 1024;
const END_LIMIT: Duration = Duration::from_secs(5);

/// A document with unsaved text.
struct Open {
    name: String,
    replaces: Vec<String>,
    /// As the window saw it last.
    seen: State,
    /// When its text changed last, and first since it was given to the worker.
    changed: Instant,
    since: Option<Instant>,
    /// Not before.
    next: Instant,
}

impl Open {
    /// When it is to be written, or at once if the window is `away`, as it may get no frames then.
    fn due(&self, away: bool) -> Option<Instant> {
        let since = self.since?;
        let still = (self.changed + STILL).min(since + LATEST);
        Some(if away { since } else { still }.max(self.next))
    }

    fn names(self) -> impl Iterator<Item = String> {
        self.replaces.into_iter().chain([self.name])
    }
}

pub(crate) struct Keeper {
    worker: store::Worker,
    on: bool,
    /// The window does not have the keyboard.
    away: bool,
    /// The kept texts that no document in the window has, the newest first.
    left: Vec<Arc<Kept>>,
    /// Files in the folder that could not be read.
    odd: usize,
    /// The documents with unsaved text, by their ids.
    open: HashMap<u64, Open>,
    /// The workspace that the window let go of with unsaved edits, in this frame.
    left_open: Option<PathBuf>,
    /// What to say in the next frame, and what the worker was last heard to fail with.
    notice: Option<String>,
    failed: Option<store::Failed>,
    asking: bool,
    /// The one text that the user is asked about.
    deleting: Option<Arc<Kept>>,
}

/// A floating file outlives workspace switches. Keep its timer with its own
/// document so leaving an unrelated workspace cannot flush or remove it.
#[derive(Default)]
pub(crate) struct FloatingDraft(Option<Open>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    Frame,
    LeaveWorkspace,
    Exit,
}

impl Keeper {
    pub(crate) fn restore_floating(
        &mut self,
        workspace: &Path,
        root: &cap_std::fs::Dir,
        doc: Document,
        held: &mut FloatingDraft,
    ) -> std::io::Result<Document> {
        let kept = self.left.iter().find(|item| {
            Path::new(&item.workspace) == workspace && Path::new(&item.path) == doc.path
        });
        let Some(kept) = kept else { return Ok(doc) };
        let path = doc.path.clone();
        let mut doc = Document::restored(Ok(doc), &path, kept, root)?;
        // A save or discard can precede the first end-of-frame sync.
        self.sync_file(
            workspace,
            &mut doc,
            &mut held.0,
            Instant::now(),
            Pass::Frame,
        );
        Ok(doc)
    }

    pub(crate) fn keep_floating(
        &mut self,
        workspace: &Path,
        doc: &mut Document,
        held: &mut FloatingDraft,
        now: Instant,
        exiting: bool,
    ) -> Option<Instant> {
        let pass = if exiting { Pass::Exit } else { Pass::Frame };
        self.sync_file(workspace, doc, &mut held.0, now, pass);
        held.0.as_ref()?.due(self.away)
    }

    pub(crate) fn close_floating(&self, held: FloatingDraft) {
        if let Some(open) = held.0 {
            self.worker.remove(open.names());
        }
    }

    pub(crate) fn new(profile: &Path) -> Self {
        let worker = store::Worker::new(profile.join(FOLDER));
        let mut keeper = Self {
            on: true,
            away: false,
            left: vec![],
            odd: 0,
            open: HashMap::new(),
            left_open: None,
            notice: None,
            failed: None,
            asking: false,
            deleting: None,
            worker,
        };
        match store::read(keeper.worker.folder()) {
            Ok(found) if found.off => {
                keeper.on = false;
                // Ruca ended before all was deleted.
                if !found.kept.is_empty() || !found.old.is_empty() || found.odd > 0 {
                    keeper.worker.switch(false);
                }
            }
            Ok(found) => {
                if !found.old.is_empty() {
                    keeper.worker.remove(found.old);
                }
                (keeper.left, keeper.odd) = (found.kept, found.odd);
                if keeper.odd > 0 {
                    keeper.notice = Some(format!(
                        "Some unsaved text could not be read. It is damaged, or a newer Ruca wrote it, and was left as it is in {}",
                        keeper.worker.folder().display()
                    ));
                }
            }
            Err(e) => {
                keeper.notice = Some(format!(
                    "Unsaved text that was kept could not be read: {e} ({})",
                    keeper.worker.folder().display()
                ));
            }
        }
        keeper
    }

    /// Has the kept texts of a workspace that was just opened come back with its files.
    pub(crate) fn bring_back(&self, explorer: &mut Explorer) {
        for kept in &self.left {
            if Path::new(&kept.workspace) == explorer.path {
                let path = explorer.spelled(Path::new(&kept.path));
                explorer.expect_kept(path, kept.clone());
            }
        }
    }

    /// Both editors track cheap document stamps on every frame and build
    /// a recovery copy only once it is due. Return whether undoing the last
    /// edit exposed a stale workspace file that should be read again.
    fn sync_file(
        &mut self,
        workspace: &Path,
        doc: &mut Document,
        slot: &mut Option<Open>,
        now: Instant,
        pass: Pass,
    ) -> bool {
        if let Some(kept) = doc.kept.take() {
            self.left.retain(|left| !Arc::ptr_eq(left, &kept));
            // Another window can have the same text. Each writes its own.
            *slot = Some(Open {
                name: store::name(),
                replaces: kept.names().cloned().collect(),
                seen: doc.state(),
                changed: now,
                since: (!doc.is_as(&kept)).then_some(now),
                next: now,
            });
        }
        if !doc.dirty() || !self.on || why_not(workspace, doc).is_some() {
            if let Some(open) = slot.take() {
                self.worker.remove(open.names());
                return doc.stale;
            }
            return false;
        }
        let state = doc.state();
        let open = slot.get_or_insert_with(|| Open {
            name: store::name(),
            replaces: vec![],
            seen: state.clone(),
            changed: now,
            since: Some(now),
            next: now,
        });
        if open.seen != state {
            (open.seen, open.changed) = (state, now);
            open.since.get_or_insert(now);
        }
        let due = open
            .due(self.away)
            .is_some_and(|when| pass != Pass::Frame || now >= when);
        if (due || pass == Pass::LeaveWorkspace)
            && let Some(kept) = doc.keep(workspace, open.name.clone(), open.replaces.clone())
        {
            let kept = Arc::new(kept);
            if due {
                let gap = doc.text.len() as f64 / BYTES_A_SECOND as f64;
                open.next = now + Duration::from_secs_f64(gap);
                open.since = None;
                self.worker.write(kept.clone());
            }
            if pass == Pass::LeaveWorkspace {
                self.left.insert(0, kept);
            }
        }
        false
    }

    /// On leaving a workspace, keep all its unsaved documents for the next visit.
    fn sync(&mut self, explorer: &mut Explorer, now: Instant, leaving: bool) -> Option<Instant> {
        let mut before = std::mem::take(&mut self.open);
        let mut wake = None::<Instant>;
        let mut undone = vec![];
        let pass = if leaving {
            Pass::LeaveWorkspace
        } else {
            Pass::Frame
        };
        for doc in &mut explorer.documents {
            let mut open = before.remove(&doc.id);
            if self.sync_file(&explorer.path, doc, &mut open, now, pass) {
                undone.push(doc.path.clone());
            }
            if !leaving && let Some(open) = open {
                wake = [wake, open.due(self.away)].into_iter().flatten().min();
                self.open.insert(doc.id, open);
            }
        }
        // Closed, or read again from the disk: never without the user's word while it has edits.
        for closed in before.into_values() {
            self.worker.remove(closed.names());
        }
        // Its edits are gone, so what is on disk now is its text.
        for path in undone {
            explorer.look_at(path);
            wake = Some(now);
        }
        wake
    }

    /// The files with kept text in the workspace at `path` that the window does not have open.
    pub(crate) fn left_in(&self, path: &Path) -> impl Iterator<Item = &str> {
        let left = self.left.iter();
        let left = left.filter(move |kept| Path::new(&kept.workspace) == path);
        left.map(|kept| kept.path.as_str())
    }

    /// Deletes what is kept of a workspace that the user had deleted, edits included.
    pub(crate) fn forget(&mut self, workspace: &Path) {
        let (gone, left) = std::mem::take(&mut self.left)
            .into_iter()
            .partition::<Vec<_>, _>(|kept| Path::new(&kept.workspace) == workspace);
        self.left = left;
        for kept in gone {
            self.worker.remove(kept.names().cloned());
        }
    }

    /// Deletes this one text.
    fn delete(&mut self, gone: &Arc<Kept>) {
        self.left.retain(|left| !Arc::ptr_eq(left, gone));
        self.worker.remove(gone.names().cloned());
    }

    fn switch(&mut self, on: bool) {
        self.on = on;
        self.worker.switch(on);
        self.open.clear();
        if !on {
            self.left.clear();
            self.odd = 0;
        }
    }

    /// The mark of a document with unsaved edits, and what it says of them when pointed at.
    pub(crate) fn mark(&self, workspace: &Path, doc: &Document) -> (&'static str, String) {
        const LOST: &str = "Unsaved · not kept";
        let only_here = "It is only in this window until you save it.";
        if !self.on {
            (
                "Unsaved",
                format!("{only_here} Settings > Chat has a switch to keep such text."),
            )
        } else if let Some(why) = why_not(workspace, doc) {
            (LOST, format!("{why} {only_here}"))
        } else if let Some(failed) = self.failed.as_ref().filter(|failed| failed.writing) {
            (LOST, format!("{} {only_here}", failed.why))
        } else {
            let kept = "Kept on this computer until you save it, also when Ruca ends unexpectedly.";
            ("Unsaved", kept.to_owned())
        }
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.worker.finish(END_LIMIT);
    }
}

/// Why the unsaved text of a file is not written anywhere else.
fn why_not(workspace: &Path, doc: &Document) -> Option<&'static str> {
    let path = &doc.path;
    let mut names = [Some(path), doc.real.as_ref()].into_iter().flatten();
    if names.any(|path| secret(&workspace.join(path))) {
        Some("A file of this name can hold secrets, so its unsaved text is not kept.")
    } else if workspace.to_str().is_none() || path.to_str().is_none() {
        Some("Its unsaved text is not kept, as its path is not valid Unicode.")
    } else {
        None
    }
}

/// Whether a file holds passwords or keys by its name. The names that `chat::drafts` looks for in
/// a text are among them.
pub(crate) fn secret(path: &Path) -> bool {
    const FOLDERS: [&str; 4] = [".ssh", ".aws", ".gnupg", ".kube"];
    const NAMES: [&str; 13] = [
        ".netrc",
        "_netrc",
        ".npmrc",
        ".pypirc",
        ".pgpass",
        ".git-credentials",
        ".htpasswd",
        ".dockercfg",
        ".my.cnf",
        ".s3cfg",
        ".boto",
        ".vault-token",
        "auth.json",
    ];
    /// In the name of a file with data, not of code or a text about them.
    const WORDS: [&str; 3] = ["credentials", "secret", "kubeconfig"];
    const DATA: [&str; 12] = [
        "",
        "json",
        "toml",
        "yml",
        "yaml",
        "xml",
        "ini",
        "csv",
        "tsv",
        "conf",
        "properties",
        "kubeconfig",
    ];
    const KEYS: [&str; 4] = ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];
    const ENDINGS: [&str; 11] = [
        ".env",
        ".pem",
        ".key",
        ".p8",
        ".p12",
        ".pfx",
        ".ppk",
        ".tfvars",
        ".jks",
        ".keystore",
        ".kdbx",
    ];
    let mut parts = path
        .iter()
        .map(|part| part.to_string_lossy().to_lowercase());
    let Some(name) = parts.next_back() else {
        return false;
    };
    let ending = name.rsplit_once('.').map_or("", |(_, ending)| ending);
    let folder = parts.next_back().unwrap_or_default();
    FOLDERS.contains(&folder.as_str())
        || parts.any(|folder| FOLDERS.contains(&folder.as_str()))
        || folder == ".docker" && name == "config.json"
        || DATA.contains(&ending) && WORDS.iter().any(|word| name.contains(word))
        || NAMES.contains(&name.as_str())
        || ENDINGS.iter().any(|ending| name.ends_with(ending))
        || name.starts_with(".env")
        || KEYS.iter().any(|key| name.starts_with(key)) && !name.ends_with(".pub")
}

impl Desktop {
    /// At the end of a frame, when what it did to the documents is done.
    pub(crate) fn keep_unsaved_files(&mut self, ctx: &egui::Context) {
        self.keep_unsaved_files_at(ctx, Instant::now());
    }

    fn keep_unsaved_files_at(&mut self, ctx: &egui::Context, now: Instant) {
        let keeper = &mut self.unsaved_files;
        keeper.worker.wakes(ctx);
        keeper.away = ctx.input(|i| !i.focused);
        let workspace = self
            .explorer
            .as_mut()
            .and_then(|explorer| keeper.sync(explorer, now, false));
        let floating = self.floating.sync_drafts(keeper, now, false);
        if let Some(due) = [workspace, floating].into_iter().flatten().min() {
            let wait = due.saturating_duration_since(now);
            ctx.request_repaint_after(wait.max(Duration::from_millis(1)));
        }
        // The user was asked before, unless the workspace went away by itself.
        if let Some(path) = keeper.left_open.take()
            && self.explorer.as_ref().is_none_or(|e| e.path != path)
        {
            keeper.notice = Some(format!(
                "Unsaved text of files in {} is kept. It comes back when you open that workspace. Settings > Chat lists it.",
                path.display()
            ));
        }
        if let Some(notice) = keeper.notice.take() {
            toast::warning(ctx, notice);
        }
        let failed = keeper.worker.failed();
        // Once, however often it fails.
        let writing = |failed: &Option<store::Failed>| failed.as_ref().map(|f| f.writing);
        if writing(&failed) != writing(&keeper.failed) {
            toast::dismiss(ctx, NOTICE);
            if let Some(failed) = &failed {
                let title = if failed.writing {
                    "Unsaved changes are not kept"
                } else {
                    "Kept text could not be deleted"
                };
                let card = toast::Card::default();
                let more = if failed.writing {
                    "They are only in this window until you save them. Ruca tries again."
                } else {
                    "Ruca tries again."
                };
                let why = format!("{} {more}", failed.why);
                toast::card(ctx, NOTICE, title, why, None, card, f64::INFINITY);
            }
        }
        keeper.failed = failed;
    }

    /// The workspaces with text that is saved nowhere, which are not deleted with a plain click.
    pub(crate) fn unsaved_workspaces(&self) -> Vec<PathBuf> {
        let open = self.workspace.clone().filter(|_| self.has_edits());
        let left = self.unsaved_files.left.iter();
        open.into_iter()
            .chain(left.map(|kept| PathBuf::from(&kept.workspace)))
            .collect()
    }

    /// Takes the documents out of the window, which opens another workspace or this one again.
    pub(crate) fn leave_files(&mut self) -> Option<Explorer> {
        let mut shown = self.explorer.take();
        if let Some(explorer) = &mut shown {
            let keeper = &mut self.unsaved_files;
            let before = keeper.left.len();
            keeper.sync(explorer, Instant::now(), true);
            keeper.left_open = (keeper.left.len() > before).then(|| explorer.path.clone());
        }
        shown
    }

    /// No frame comes any more.
    pub(crate) fn finish_unsaved_files(&mut self) {
        let now = Instant::now();
        if let Some(explorer) = &mut self.explorer {
            self.unsaved_files.sync(explorer, now, true);
        }
        self.floating
            .sync_drafts(&mut self.unsaved_files, now, true);
        self.unsaved_files.worker.finish(END_LIMIT);
    }

    pub(crate) fn unsaved_file_settings(&mut self, ui: &mut egui::Ui) {
        let keeper = &mut self.unsaved_files;
        // Its files wait there with their text, or for their tab to be opened.
        let open = self.explorer.as_ref().map(|explorer| &*explorer.path);
        let folder = keeper.worker.folder().to_owned();
        group(ui, "Unsaved files", |ui| {
            let mut on = keeper.on;
            if controls::switch_row(ui, &mut on, LABEL).changed() {
                // What is open in the window is not lost with its copy.
                if on || keeper.left.is_empty() && keeper.odd == 0 {
                    keeper.switch(on);
                } else {
                    keeper.asking = true;
                }
            }
            quiet(
                ui,
                "Text that you typed into a file and did not save comes back after a crash or a power cut. It is deleted when you save or discard it. Files that can hold secrets by their name, such as .env or keys, are left out.",
            );
            quiet(
                ui,
                &format!(
                    "It is stored in {}, only for your user account, and not encrypted. Turning this off deletes it.",
                    folder.display()
                ),
            );
            for kept in &keeper.left {
                controls::rule(ui);
                ui.horizontal_wrapped(|ui| {
                    let file = PathBuf::from(&kept.workspace).join(&kept.path);
                    ui.label(format!("Unsaved: {}", file.display()));
                    if ui.small_button("Copy text").clicked() {
                        toast::copy(ui.ctx(), String::from(kept.text.clone()), "text");
                    }
                    if open == Some(Path::new(&kept.workspace)) {
                        return;
                    }
                    let delete = ui.small_button("Delete…");
                    let name = format!("Delete unsaved text of {}", file.display());
                    controls::name(&delete, &name);
                    if delete.clicked() {
                        keeper.deleting = Some(kept.clone());
                    }
                });
            }
        });
        if let Some(kept) = keeper.deleting.clone() {
            let when = match &*crate::chat::ago(kept.written_ms, crate::sidebar::now_ms()) {
                "now" => "just now".to_owned(),
                ago => format!("{ago} ago"),
            };
            let body = format!(
                "This deletes the unsaved text of {}, last typed {when}. It is stored nowhere else, and this cannot be undone. The file itself, if it is still there, stays as it is.",
                Path::new(&kept.workspace).join(&kept.path).display(),
            );
            // Another program can have had Ruca open its workspace meanwhile.
            let there = open != Some(Path::new(&kept.workspace))
                && keeper.left.iter().any(|left| Arc::ptr_eq(left, &kept));
            let answer = controls::confirm_always(
                ui.ctx(),
                "unsaved-file-delete",
                "Delete this unsaved text?",
                &body,
                "Delete",
            );
            if answer.is_some() || !there {
                keeper.deleting = None;
            }
            if there && matches!(answer, Some(controls::Answer::Confirm { .. })) {
                keeper.delete(&kept);
            }
        }
        if !keeper.asking {
            return;
        }
        let mut lost: Vec<String> = keeper.left.iter().map(|kept| kept.path.clone()).collect();
        if keeper.odd > 0 {
            lost.push(format!("text that this Ruca cannot read ({})", keeper.odd));
        }
        let body = format!(
            "This deletes unsaved text that is stored nowhere else and not open in this window: {}. It cannot be undone.",
            lost.join(", ")
        );
        match controls::confirm_always(
            ui.ctx(),
            "unsaved-files-off",
            "Delete kept text?",
            &body,
            "Delete",
        ) {
            Some(controls::Answer::Confirm { .. }) => {
                keeper.asking = false;
                keeper.switch(false);
            }
            Some(controls::Answer::Cancel) => keeper.asking = false,
            None => {}
        }
    }
}

#[cfg(test)]
mod tests;
