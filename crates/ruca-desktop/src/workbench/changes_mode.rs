//! An editor-local view of uncommitted changes. The file tab, its actual
//! input, undo stack, selection and save/close handlers stay in place.
mod from_diff;
pub(super) use from_diff::unsaved;
mod layout;
use super::{Desktop, Icon, Page, Tab, controls, egui, preview_find};
use crate::{document::Document, job::Job, tabs::Tabs, watch};
use egui::{Context, Id, Ui};
use layout::Display;
use ruca_workspace::{
    comparison::{editor, file::valid_path},
    reach,
};
use std::path::Path;

pub(super) fn available(ctx: &Context, root: &Path, doc: &Document, untitled: bool) -> bool {
    if untitled || doc.read_only || !valid_path(&crate::slash_path(&doc.path)) {
        return false;
    }
    let ext = doc
        .path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // SVG can be edited as markup. Keep binary preview surfaces, large
    // "open anyway" buffers and notebook JSON out of Changes.
    if (super::is_picture(&doc.path) && ext != "svg")
        || matches!(
            ext.as_str(),
            "ipynb"
                | "pdf"
                | "avif"
                | "mp4"
                | "m4v"
                | "mov"
                | "webm"
                | "mp3"
                | "wav"
                | "ogg"
                | "oga"
                | "flac"
                | "m4a"
                | "aac"
                | "opus"
        )
    {
        return false;
    }
    // A linked worktree's marker is a file. Never discover a parent repo
    // after the directory has stopped being a Git worktree.
    watch::known(ctx, root, "worktree", root.join(".git"), |marker| {
        let marker = marker.symlink_metadata();
        marker.is_ok_and(|m| m.is_file() || m.is_dir())
    })
}

impl Desktop {
    pub(crate) fn changes_file(&self, ctx: &Context) -> Option<&Path> {
        if self.page != Page::Workbench || !self.is_git() || self.disk_change.comparing() {
            return None;
        }
        let root = self.workspace.as_deref()?;
        let tabs = self.benches.get(root)?;
        let Tab::File(file) = tabs.front()? else {
            return None;
        };
        let doc = self
            .explorer
            .as_ref()?
            .documents
            .iter()
            .find(|d| d.path == *file)?;
        let untitled = tabs.untitled.get(file).is_some_and(|n| n.owns(doc));
        available(ctx, root, doc, untitled).then_some(file)
    }

    pub(super) fn changes_shortcut_available(&self, ctx: &Context) -> bool {
        if self.header_rename.is_some() || egui::Popup::is_any_open(ctx) {
            return false;
        }
        let Some(file) = self.changes_file(ctx) else {
            return false;
        };
        let Some(root) = self.workspace.as_ref() else {
            return false;
        };
        let id = self.benches[root].editor_id(root, file);
        let Some(field) = ctx.memory(|m| m.focused()) else {
            return true;
        };
        field == id.with("source")
            || (field != preview_find::field(id) && preview_find::owns(ctx, id))
    }

    pub(super) fn toggle_changes(&mut self, ctx: &Context) {
        let Some(file) = self.changes_file(ctx).map(Path::to_owned) else {
            return;
        };
        let Some(root) = self.workspace.as_ref() else {
            return;
        };
        let Some(tabs) = self.benches.get_mut(root) else {
            return;
        };
        let id = tabs.editor_id(root, &file);
        let on = !tabs.changes.contains_key(&file);
        switch(tabs, &file, on);
        focus(ctx, id, !on && self.previews.contains(&file));
    }
}

pub(super) fn switch(tabs: &mut Tabs, file: &Path, on: bool) {
    if on {
        tabs.changes.entry(file.to_owned()).or_default();
    } else {
        tabs.changes.remove(file);
    }
}

pub(super) fn focus(ctx: &Context, id: Id, preview: bool) {
    let field = if preview {
        preview_find::body(id)
    } else {
        id.with("source")
    };
    ctx.memory_mut(|m| m.request_focus(field));
    ctx.request_repaint();
}

#[derive(Default)]
pub(crate) struct Mode {
    generation: Option<u64>,
    job: Option<Job<Head>>,
    head: Option<Result<Head, String>>,
    shown: bool,
    /// The editor was sent to a place in the text, which shows once Git has read, and not the
    /// first change.
    pub sought: bool,
}

struct Head {
    commit: Option<String>,
    new: bool,
    submodule: bool,
    display: Display,
}

impl Mode {
    /// Ends the read of a view out of sight, and asks Git again once it is back. What it showed
    /// stays until then: with fewer rows it could not come back where it was.
    pub(crate) fn rest(&mut self) {
        (self.generation, self.job) = (None, None);
    }

    pub(super) fn prepare(
        &mut self,
        ui: &mut Ui,
        root: &Path,
        doc: &Document,
        generation: u64,
        split: &mut bool,
    ) -> Option<&mut Display> {
        if self.generation != Some(generation) {
            // Dropping the old receiver ensures an out-of-date Git read
            // cannot replace a newer HEAD or a different file.
            let disk = root;
            let root = root.to_owned();
            let file = doc.path.clone();
            // A refresh can supersede the first read before it can be drawn.
            // Only a displayed baseline consumes the initial reveal.
            let reveal = !self.shown;
            self.generation = Some(generation);
            if self.job.is_none()
                && let Some(Ok(head)) = &mut self.head
            {
                // Only what is asked for from now on is asked of the new rows, too.
                head.display.at_cursor = false;
            }
            self.job = Some(Job::on(ui.ctx(), disk, move || {
                let original = editor::read(&root, &file)?;
                let new = original.bytes.is_none();
                let text =
                    Document::decode_original(original.bytes.as_deref().unwrap_or_default())?;
                Ok(Head {
                    commit: original.commit,
                    submodule: original.submodule,
                    new,
                    display: Display::new(text, reveal),
                })
            }));
        }
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            // What it showed stays while the disk does not answer, and Git is asked again.
            if result.is_err() && matches!(self.head, Some(Ok(_))) && reach::silent(root) {
                self.generation = None;
                ui.ctx().request_repaint();
            } else {
                let mut head = result.map_err(|e| e.to_string());
                if let (Some(Ok(old)), Ok(new)) = (self.head.take(), &mut head) {
                    new.display.keep(old.display);
                }
                self.head = Some(head);
            }
        }
        let mut limited = false;
        ui.horizontal(|ui| {
            if controls::small_icon_button(ui, Icon::Refresh, "Refresh changes").clicked() {
                self.generation = None;
                ui.ctx().request_repaint();
            }
            let layout = if *split {
                "Switch to inline diff"
            } else {
                "Switch to side-by-side diff"
            };
            let icon = if *split {
                Icon::SplitDown
            } else {
                Icon::SplitRight
            };
            if controls::small_icon_button(ui, icon, layout).clicked() {
                *split = !*split;
            }
            match self.head.as_ref() {
                None => {
                    crate::motion::spinner(ui);
                    ui.weak("Loading changes…");
                }
                Some(Err(message)) => {
                    let error = format!("Could not compare with Git. {message}");
                    ui.add(egui::Label::new(&error).truncate())
                        .on_hover_text(&error);
                }
                Some(Ok(head)) => {
                    let version = head
                        .commit
                        .as_deref()
                        .and_then(|s| s.get(..8))
                        .unwrap_or_default();
                    let name = if head.new {
                        "New file".into()
                    } else if head.submodule {
                        format!("Recorded submodule · {version}")
                    } else {
                        format!("HEAD · {version}")
                    };
                    limited = head.display.limited(&doc.text);
                    if !limited {
                        crate::diff::whitespace_button(ui);
                    }
                    let caption = if limited {
                        "This comparison is too large. Showing the editable file.".to_owned()
                    } else if head.display.identical(&doc.text) {
                        "No uncommitted changes.".to_owned()
                    } else if doc.dirty() {
                        format!("{name} → Unsaved edits")
                    } else {
                        format!("{name} → Working tree")
                    };
                    ui.add(egui::Label::new(caption).truncate())
                        .on_hover_text(head.commit.as_deref().unwrap_or("No commits yet"));
                }
            }
        });
        ui.separator();
        if limited {
            return None;
        }
        let head = self.head.as_mut()?.as_mut().ok()?;
        self.shown = true;
        if std::mem::take(&mut self.sought) {
            head.display.seek_cursor();
        }
        Some(&mut head.display)
    }
}
