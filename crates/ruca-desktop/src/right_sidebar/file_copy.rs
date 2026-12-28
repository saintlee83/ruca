//! The Explorer's clipboard belongs to the window, not to one project. Reads
//! and writes keep their original workspace even if the user switches panels.
mod native;
use super::{Desktop, Icon, Path, PathBuf, RowAsk, Ui, controls, egui};
use crate::{
    explorer::copy::{Destination, Selection},
    terminal::image_paste,
    toast,
};
use egui::{Context, Event, Id, Key, Modifiers};
use std::{
    io,
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(50);
/// A copy that takes longer than this says that it goes on.
const SLOW: Duration = Duration::from_secs(1);
const COPYING: &str = "explorer-copying";

struct Preparing {
    generation: Option<u64>,
    worker: JoinHandle<io::Result<Selection>>,
}

/// What was copied in, and why the rest was not.
type Copied = (Vec<PathBuf>, io::Result<()>);

struct Pending {
    workspace: PathBuf,
    selection: Vec<PathBuf>,
    anchor: Option<PathBuf>,
    /// The folder files from another app are copied into, by its path.
    importing: Option<PathBuf>,
    began: Instant,
    /// Whether it was said that the copy goes on.
    told: bool,
    worker: JoinHandle<Copied>,
}

#[derive(Default)]
pub(crate) struct FileCopy {
    preparing: Option<Preparing>,
    source: Option<Arc<Selection>>,
    native: native::Board,
    window_only: Option<Arc<egui_winit::clipboard::TextFingerprint>>,
    pending: Option<Pending>,
}

impl FileCopy {
    pub(super) fn clear(&mut self) {
        // A superseded scan only reads metadata. Its result is never published.
        self.preparing = None;
        self.source = None;
        self.window_only = None;
    }

    pub(crate) fn pasting(&self) -> bool {
        self.pending.is_some()
    }

    /// Refuses to take away a folder that dropped files are still being copied into.
    pub(super) fn allow_moving(&self, workspace: &Path, path: &Path) -> io::Result<()> {
        let below = |p: &Pending| {
            let into = p.importing.as_ref();
            !p.worker.is_finished()
                && p.workspace == workspace
                && into.is_some_and(|into| into.starts_with(path))
        };
        if self.pending.as_ref().is_some_and(below) {
            return Err(io::Error::other(
                "Files are still being copied into this folder. Try again when they are there.",
            ));
        }
        Ok(())
    }

    /// Native Quit can bypass the close-request frame. The worker uses no UI
    /// callbacks, so waiting for it here cannot depend on another event loop pass.
    pub(crate) fn finish_writes(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let began = Instant::now();
        let mut pause = Duration::from_millis(5);
        while !pending.worker.is_finished() {
            std::thread::sleep(pause);
            if began.elapsed() > crate::reach::LIMIT {
                pause = Duration::from_millis(500);
                if ruca_workspace::reach::answers(&pending.workspace).is_err() {
                    return;
                }
            }
        }
        let _ = pending.worker.join();
    }

    pub(crate) fn finish_frame(&mut self, ctx: &Context) {
        if (self.window_only.is_some() || self.preparing.is_some())
            && ctx.output(|o| {
                o.commands.iter().any(|cmd| {
                    matches!(
                        cmd,
                        egui::OutputCommand::CopyText(_) | egui::OutputCommand::CopyImage(_)
                    )
                })
            })
        {
            self.clear();
        }
    }

    pub(crate) fn can_paste(&self) -> bool {
        self.source.is_some() && self.pending.is_none()
    }

    /// Whether a paste can begin. Whether another app copied files shows only then.
    pub(crate) fn ready(&self) -> bool {
        let others = image_paste::TELLS_FILES && self.preparing.is_none();
        self.pending.is_none() && (others || self.source.is_some())
    }

    /// Whether what was copied here last is still what there is to paste.
    fn current(&mut self) -> bool {
        let Some(source) = &self.source else {
            return false;
        };
        self.window_only.is_some() || self.native.current(&source.files())
    }
}

impl Drop for FileCopy {
    fn drop(&mut self) {
        self.finish_writes();
    }
}

impl Desktop {
    pub(super) fn copy_entries(&mut self, ctx: &Context, paths: &[PathBuf]) -> io::Result<()> {
        let Some(explorer) = &self.explorer else {
            return Ok(());
        };
        ruca_workspace::reach::answers(explorer.path())?;
        self.file_copy.clear();
        let source = Selection::new(explorer, paths)?;
        if source.needs_scan() {
            let generation = self.file_copy.native.generation();
            let worker = std::thread::Builder::new()
                .name("explorer-copy".into())
                .spawn(move || {
                    source.prepare()?;
                    Ok(source)
                })?;
            self.file_copy.preparing = Some(Preparing { generation, worker });
            ctx.request_repaint_after(POLL);
            return Ok(());
        }
        source.prepare()?;
        self.publish_entries(ctx, source)
    }

    fn publish_entries(&mut self, ctx: &Context, source: Selection) -> io::Result<()> {
        let files = source.files();
        // arboard uses X11 on Linux. A pure Wayland desktop may not have
        // an XWayland clipboard at all. Keep copying within this window usable.
        self.file_copy.window_only = match self.file_copy.native.publish(&files) {
            Ok(()) => None,
            Err(_) if egui_winit::clipboard::uses_wayland(ctx) => {
                Some(egui_winit::clipboard::TextFingerprint::request(ctx))
            }
            Err(e) => return Err(e),
        };
        self.file_copy.source = Some(Arc::new(source));
        toast::info(
            ctx,
            if self.file_copy.window_only.is_some() {
                "Copied for pasting in this Ruca window".to_owned()
            } else if files.len() == 1 {
                "Copied item".into()
            } else {
                format!("Copied {} items", files.len())
            },
        );
        Ok(())
    }

    pub(super) fn paste_entries(&mut self, ctx: &Context, folder: &Path) -> io::Result<()> {
        if !self.file_copy.can_paste() {
            return Ok(());
        }
        let (Some(workspace), Some(explorer), Some(source)) = (
            &self.workspace,
            &self.explorer,
            self.file_copy.source.clone(),
        ) else {
            return Ok(());
        };
        if !self.file_copy.current() {
            self.file_copy.source = None;
            return Err(io::Error::other(
                "The clipboard changed. Copy the items again in Explorer.",
            ));
        }
        let dest = Destination::new(explorer, folder)?;
        let worker = std::thread::Builder::new()
            .name("explorer-paste".into())
            .spawn(move || match source.paste(dest) {
                Ok(paths) => (paths, Ok(())),
                Err(e) => (vec![], Err(e)),
            })?;
        self.file_copy.pending = Some(Pending {
            workspace: workspace.clone(),
            selection: self.tree_selection.clone(),
            anchor: self.tree_anchor.clone(),
            importing: None,
            began: Instant::now(),
            told: false,
            worker,
        });
        ctx.request_repaint_after(POLL);
        Ok(())
    }

    /// Pastes what was copied here, or else the files `copied` in another app, into `folder`.
    pub(super) fn paste_files(
        &mut self,
        ctx: &Context,
        folder: &Path,
        copied: impl FnOnce() -> Vec<PathBuf>,
    ) {
        // The clipboard still has what was there before the copy that is being prepared.
        if self.file_copy.preparing.is_some() {
            return;
        }
        let own = self.file_copy.current();
        let files = if own { Vec::new() } else { copied() };
        let done = if let Some(workspace) = self.workspace.clone()
            && !files.is_empty()
        {
            self.file_copy.clear();
            self.import_entries(ctx, &workspace, files, folder.to_owned())
        } else {
            if self.file_copy.source.is_none() && !self.file_copy.pasting() {
                toast::info(ctx, "There are no copied files to paste");
            }
            self.paste_entries(ctx, folder)
        };
        self.error = done.err().map(|e| e.to_string());
    }

    /// Copies in files from another app, dropped or pasted, in the place of a paste: it is waited
    /// for before the window closes. One that cannot be copied does not hold back the others.
    pub(super) fn import_entries(
        &mut self,
        ctx: &Context,
        workspace: &Path,
        sources: Vec<PathBuf>,
        folder: PathBuf,
    ) -> io::Result<()> {
        if self.file_copy.pasting() {
            return Err(io::Error::other(
                "Other files are still being copied. Try again when they are there.",
            ));
        }
        let root = workspace.to_owned();
        let importing = Some(folder.clone());
        let worker = std::thread::Builder::new()
            .name("explorer-import".into())
            .spawn(move || {
                let (mut copied, mut failed) = (vec![], vec![]);
                for source in sources {
                    match crate::explorer::import(&root, &source, &folder) {
                        Ok(path) => copied.push(path),
                        Err(e) => failed.push(e.to_string()),
                    }
                }
                let more = failed.len().saturating_sub(1);
                let done = failed.into_iter().next().map_or(Ok(()), |mut why| {
                    if more > 0 {
                        let items = if more == 1 { "item was" } else { "items were" };
                        why += &format!("\n{more} more {items} not copied either.");
                    }
                    Err(io::Error::other(why))
                });
                (copied, done)
            })?;
        self.file_copy.pending = Some(Pending {
            workspace: workspace.to_owned(),
            selection: self.tree_selection.clone(),
            anchor: self.tree_anchor.clone(),
            importing,
            began: Instant::now(),
            told: false,
            worker,
        });
        ctx.request_repaint_after(POLL);
        Ok(())
    }

    pub(crate) fn poll_file_paste(&mut self, ctx: &Context) {
        if (self.file_copy.window_only.is_some() || self.file_copy.preparing.is_some())
            && ctx.input(|input| {
                !input.focused
                    || input.events.iter().any(|event| match event {
                        Event::Copy | Event::Cut | Event::WindowFocused(false) => true,
                        Event::Paste(text) => self
                            .file_copy
                            .window_only
                            .as_ref()
                            .is_some_and(|stamp| !stamp.matches(text)),
                        _ => false,
                    })
            })
        {
            self.file_copy.clear();
        }
        if let Some(scan) = &self.file_copy.preparing {
            if !scan.worker.is_finished() {
                ctx.request_repaint_after(POLL);
            } else if let Some(scan) = self.file_copy.preparing.take()
                && scan.generation == self.file_copy.native.generation()
            {
                let ready = scan.worker.join().unwrap_or_else(|_| {
                    Err(io::Error::other("Could not prepare the selected files."))
                });
                if let Err(e) = ready.and_then(|source| self.publish_entries(ctx, source)) {
                    self.error = Some(e.to_string());
                }
            }
        }
        if let Some(pending) = &mut self.file_copy.pending
            && !pending.worker.is_finished()
        {
            if !pending.told && pending.began.elapsed() > SLOW {
                pending.told = true;
                let (card, stays) = (Default::default(), f64::INFINITY);
                toast::card(ctx, COPYING, "Copying files…", "", None, card, stays);
            }
            ctx.request_repaint_after(POLL);
            return;
        }
        let Some(pending) = self.file_copy.pending.take() else {
            return;
        };
        toast::dismiss(ctx, COPYING);
        let (paths, done) = pending.worker.join().unwrap_or_else(|_| {
            let why = io::Error::other("Could not finish pasting the files.");
            (vec![], Err(why))
        });
        let here = self.workspace.as_ref() == Some(&pending.workspace);
        let unchanged =
            self.tree_selection == pending.selection && self.tree_anchor == pending.anchor;
        if here {
            self.review.invalidate();
            self.invalidate_explorer_search();
            if let Some(tree) = &mut self.explorer {
                tree.refresh();
                if let Some(first) = paths.first() {
                    // As in Orca: Undo does not cover it, and must not pass over it.
                    self.tree_history.end();
                    // A later user selection or a text field owns the keyboard.
                    if unchanged && self.search.tree_focused(ctx) {
                        tree.reveal(first);
                        self.tree_selection.clone_from(&paths);
                        self.tree_anchor = Some(first.clone());
                        self.tree_scroll = Some(first.clone());
                    }
                }
            }
        }
        match done {
            Ok(()) if paths.len() == 1 => {
                toast::info(ctx, format!("Pasted {}", paths[0].display()))
            }
            Ok(()) => toast::info(ctx, format!("Pasted {} items", paths.len())),
            Err(e) => self.error = Some(e.to_string()),
        }
    }
}

/// What the tree can paste of its own while it has the keyboard.
#[derive(Clone, Copy, PartialEq)]
enum Own {
    None,
    Files,
    /// The clipboard could not take the files, so its text tells whether it changed since.
    WindowOnly,
}

fn target(ctx: &Context) -> Id {
    Id::new(("explorer-paste-target", ctx.viewport_id()))
}

/// The tree, if it had the keyboard in the frame before, and what it can paste of its own.
fn armed(ctx: &Context) -> Option<(Id, Own)> {
    let frame = ctx.cumulative_frame_nr();
    let focused = ctx.memory(|m| m.focused().filter(|_| m.top_modal_layer().is_none()))?;
    // Not inside: a second look at `ctx` waits for ever if another thread wants it in between.
    let key = target(ctx);
    let (at, owner, own) = ctx.data(|d| d.get_temp::<(u64, Id, Own)>(key))?;
    let live = ctx.input(|i| i.focused) && !egui::Popup::is_any_open(ctx);
    (live && at == frame && owner == focused).then_some((owner, own))
}

/// Whether the tree has files to paste as the key is pressed. Those copied in another app are
/// kept for it. It has no use for `text`, whatever that says.
pub(crate) fn takes_paste(ctx: &Context, text: &str) -> bool {
    let Some((owner, own)) = armed(ctx) else {
        return false;
    };
    let copied = image_paste::copied(ctx, "");
    let any = !copied.is_empty();
    if any {
        image_paste::keep_files(ctx, owner, copied);
    }
    any && own != Own::WindowOnly || text.is_empty() && own != Own::None
}

#[derive(Clone, Copy)]
enum KeyAction {
    Copy,
    Paste,
    Paths(bool),
}

fn path_modifiers(relative: bool) -> Modifiers {
    if relative {
        Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT
    } else if cfg!(target_os = "macos") {
        Modifiers::COMMAND | Modifiers::ALT
    } else {
        Modifiers::ALT | Modifiers::SHIFT
    }
}

fn action(key: Key, held: Modifiers) -> Option<KeyAction> {
    match key {
        Key::C if held.matches_exact(path_modifiers(true)) => Some(KeyAction::Paths(true)),
        Key::C if held.matches_exact(path_modifiers(false)) => Some(KeyAction::Paths(false)),
        Key::C if held.matches_exact(Modifiers::COMMAND) => Some(KeyAction::Copy),
        Key::V if held.matches_exact(Modifiers::COMMAND) => Some(KeyAction::Paste),
        _ => None,
    }
}

fn item(ui: &mut Ui, icon: Icon, label: &str, key: Key, mods: Modifiers, enabled: bool) -> bool {
    let hint = ui
        .ctx()
        .format_shortcut(&egui::KeyboardShortcut::new(mods, key));
    let button = controls::menu_row(ui, icon, label).shortcut_text(hint);
    let response = ui.add_enabled(enabled, button);
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(label));
    response.clicked()
}

pub(super) fn menu(
    ui: &mut Ui,
    selected: &[PathBuf],
    folder: &Path,
    can_paste: bool,
) -> Option<RowAsk> {
    let mut request = None;
    if item(ui, Icon::Copy, "Copy", Key::C, Modifiers::COMMAND, true) {
        request = Some(RowAsk::Copy(selected.to_vec()));
    }
    if paste_button(ui, can_paste) {
        request = Some(RowAsk::Paste(folder.to_owned()));
    }
    for relative in [false, true] {
        let label = match (relative, selected.len() > 1) {
            (false, false) => "Copy Path",
            (false, true) => "Copy Paths",
            (true, false) => "Copy Relative Path",
            (true, true) => "Copy Relative Paths",
        };
        if item(
            ui,
            Icon::Copy,
            label,
            Key::C,
            path_modifiers(relative),
            true,
        ) {
            request = Some(RowAsk::CopyPaths(selected.to_vec(), relative));
        }
    }
    request
}

pub(super) fn paste_button(ui: &mut Ui, enabled: bool) -> bool {
    item(
        ui,
        Icon::named("Clipboard"),
        "Paste",
        Key::V,
        Modifiers::COMMAND,
        enabled,
    )
}

impl Desktop {
    /// With no selection the visible folder is the destination. A stale
    /// selection is never treated as an empty one.
    fn paste_target(&self, folder: impl FnOnce(&Path) -> Option<bool>) -> Option<PathBuf> {
        let Some(path) = self.tree_anchor.as_deref() else {
            return Some(self.explorer.as_ref()?.display_root().to_owned());
        };
        // What was just pasted is picked before the tree lists it.
        let inside = folder(path).or_else(|| {
            let tree = self.explorer.as_ref().filter(|tree| !tree.settled())?;
            let workspace = self.workspace.as_deref()?;
            ruca_workspace::reach::answers(workspace).ok()?;
            Some(tree.root.symlink_metadata(path).ok()?.is_dir())
        })?;
        Some(if inside { path } else { path.parent()? }.to_owned())
    }

    /// Whether the tree of files is in view, not its search or another page.
    pub(crate) fn tree_shown(&self) -> bool {
        self.page == crate::Page::Workbench
            && self.right_sidebar_open
            && self.activity == super::Activity::Explorer
            && self.workspace.is_some()
            && self.explorer.is_some()
            && self.search.draft.query.trim().is_empty()
    }

    fn tree_owns_clipboard(&self, ctx: &Context) -> bool {
        self.tree_shown()
            && self.tree_keys
            && self.search.tree_focused(ctx)
            && !self.explorer_find_blocked(ctx)
            && ctx.memory(|m| m.top_modal_layer().is_none())
            && ctx.input(|i| i.focused)
            && self.closing.is_none()
            && self.plus_target.is_none()
    }

    pub(crate) fn tree_paste_enabled(&self, ctx: &Context) -> bool {
        self.file_copy.ready() && self.tree_owns_clipboard(ctx)
    }

    pub(crate) fn paste_from_tree_menu(&mut self, ctx: &Context) {
        if !self.tree_paste_enabled(ctx) {
            return;
        }
        let Some(folder) = self.paste_target(|path| {
            self.explorer
                .as_ref()?
                .rows()
                .into_iter()
                .find(|r| r.path == path)
                .map(|r| r.entry.is_dir)
        }) else {
            return;
        };
        self.paste_files(ctx, &folder, || image_paste::copied(ctx, ""));
    }

    pub(super) fn file_keys(&mut self, ctx: &Context, order: &[(PathBuf, bool, bool)]) {
        if !self.tree_owns_clipboard(ctx) {
            return;
        }
        let owner = self.search.tree_id();
        // A non-text marker may have been captured by a terminal or chat
        // before focus moved here. Only the tree that armed it may paste.
        let accepts_marker = armed(ctx).is_some();
        let mut copied = image_paste::pasted_files(ctx, owner, None);
        let has_files = self.file_copy.can_paste() || copied.is_some();
        let mut commands = Vec::new();
        ctx.input_mut(|i| {
            i.events.retain(|event| match event {
                Event::Copy => {
                    commands.push(None);
                    false
                }
                // poll_file_paste already invalidated any replaced file selection.
                Event::Paste(text) if has_files && (!text.is_empty() || accepts_marker) => {
                    commands.push(Some(KeyAction::Paste));
                    false
                }
                Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    repeat,
                    ..
                } if action(*key, *modifiers).is_some() => {
                    if !repeat {
                        commands.push(action(*key, *modifiers));
                    }
                    false
                }
                _ => true,
            });
        });
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        for command in commands {
            let command = match command {
                Some(command) => command,
                None => match egui_winit::clipboard::take_copy_cut_key(ctx, owner) {
                    Some(Event::Key {
                        key,
                        modifiers,
                        repeat: false,
                        ..
                    }) => {
                        let Some(command) = action(key, modifiers) else {
                            continue;
                        };
                        command
                    }
                    Some(_) => continue,
                    None => KeyAction::Copy,
                },
            };
            let request = match command {
                KeyAction::Paste => {
                    let Some(folder) = self.paste_target(|path| {
                        order
                            .iter()
                            .find(|(p, ..)| p == path)
                            .map(|(_, folder, _)| *folder)
                    }) else {
                        continue;
                    };
                    self.paste_files(ctx, &folder, || copied.take().unwrap_or_default());
                    continue;
                }
                _ => {
                    let paths = self.picked_rows(order);
                    if paths.is_empty() {
                        continue;
                    }
                    if let KeyAction::Paths(relative) = command {
                        RowAsk::CopyPaths(paths, relative)
                    } else {
                        RowAsk::Copy(paths)
                    }
                }
            };
            self.explorer_action(ctx, &workspace, request);
        }
        // Native egui turns Cmd+C into Copy, and drops a paste with no text.
        // Retain the modifiers and opt just this focused tree into file paste.
        egui_winit::clipboard::retain_copy_cut_keys(ctx, owner);
        let own = match &self.file_copy {
            copy if !copy.can_paste() => Own::None,
            copy if copy.window_only.is_some() => Own::WindowOnly,
            _ => Own::Files,
        };
        let key = target(ctx);
        let frame = ctx.cumulative_frame_nr() + 1;
        ctx.data_mut(|d| d.insert_temp(key, (frame, owner, own)));
    }
}

#[cfg(test)]
mod tests;
