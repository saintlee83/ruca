//! A line of a diff to correct: the file opens in its Changes view, with the cursor in that line.
use super::Desktop;
use crate::{diff::edit::Edit, document::Document, terminal::SourcePosition, toast};
use eframe::egui::Context;
use std::{collections::HashSet, path::Path};
use unicode_normalization::UnicodeNormalization;

/// The files with unsaved edits, as Git names them.
pub(in crate::workbench) fn unsaved<'a>(
    documents: impl Iterator<Item = &'a Document>,
) -> HashSet<String> {
    let unsaved = documents.filter(|doc| doc.dirty());
    let names = unsaved.map(|doc| crate::slash_path(&doc.path));
    // On macOS Git composes the Hangul that the disk can keep in parts.
    let names = names.flat_map(|name| [name.nfc().collect(), name.into_owned()]);
    names.collect()
}

impl Desktop {
    /// `index` is the tab with the diff.
    pub(in crate::workbench) fn edit_from_diff(
        &mut self,
        ctx: &Context,
        root: &Path,
        index: usize,
        edit: &Edit,
    ) {
        let Some(explorer) = &self.explorer else {
            return;
        };
        if let Err(e) = ruca_workspace::reach::answers(root) {
            self.error = Some(e.to_string());
            return;
        }
        let file = explorer.spelled(Path::new(&edit.path));
        let locked = explorer.root.metadata(&file);
        if locked.is_ok_and(|now| now.permissions().readonly()) {
            toast::info(ctx, "This file is read-only.");
            return;
        }
        let Some(tabs) = self.benches.get_mut(root) else {
            return;
        };
        tabs.focus(index);
        let second = tabs.in_group(index);
        let mode = tabs.changes.entry(file.clone()).or_default();
        mode.sought = true;
        mode.generation = None;
        self.open_document_in_group(file.clone(), second, false, false);
        let Some(doc) = self.explorer.as_mut().and_then(|e| e.current(&file)) else {
            // The window says why the file did not open.
            if let Some(tabs) = self.benches.get_mut(root) {
                tabs.changes.remove(&file);
            }
            return;
        };
        let (line, same) = edit.place(&doc.text);
        if let Some(position) = SourcePosition::from_one_based(line, None) {
            self.go_to(ctx, root, &file, position);
        }
        if !same {
            toast::info(
                ctx,
                "This line is different in the editor. The cursor is where it was.",
            );
        }
        ctx.request_repaint();
    }
}
