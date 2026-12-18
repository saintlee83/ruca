use super::*;
use crate::review::file::{Mode, Request, Source, View};

impl Desktop {
    /// A normal request follows an existing tab to its group. A fresh preview
    /// can replace only the destination group's unpinned preview. The other
    /// group's front and the order of permanent tabs remain untouched.
    pub(crate) fn open_change(&mut self, ctx: &egui::Context, workspace: &Path, request: Request) {
        if self.workspace.as_deref() != Some(workspace)
            || self.next.is_some()
            || !request.target.valid()
        {
            return;
        }
        let Request { target, mode } = request;
        let preview = self.settings.preview_tabs && mode == Mode::Preview;
        let right = mode == Mode::Right;
        let second = self.benches.get(workspace).is_some_and(|tabs| {
            if right {
                tabs.group.as_ref().is_some_and(|group| !group.before)
            } else {
                tabs.in_group(tabs.front)
            }
        });
        ui_focus_release(ctx);
        // Orca opens a newly written Markdown document in the editor.
        let path = PathBuf::from(&target.path);
        if target.source == Source::Untracked
            && crate::diff::preview_of(&path) == Some(crate::diff::Preview::Markdown)
        {
            self.open_document_in_group(path.clone(), second, preview, false);
            if let Some(tabs) = self.benches.get_mut(workspace)
                && matches!(tabs.front(), Some(Tab::File(open)) if open == &path)
            {
                if right && tabs.group.is_none() {
                    tabs.move_to_group(tabs.front, true, false, false);
                }
                self.focus_opened_file(ctx, workspace, &path);
            }
            return;
        }

        let tabs = self.benches.entry(workspace.to_owned()).or_default();
        let mut file = View::new(target, preview);
        if let Some(at) = tabs.index_of(file.key()) {
            if let Tab::Diff(existing) = &mut tabs.list[at] {
                if existing.target.old_path != file.target.old_path {
                    file.preview &= existing.preview;
                    *existing = file;
                } else {
                    existing.preview &= preview;
                    existing.reload();
                }
            }
            tabs.focus(at);
            ctx.request_repaint();
            return;
        }
        if preview {
            let slot = tabs.diff_preview(second).or_else(|| {
                let path = tabs.preview.as_ref()?;
                let at = tabs
                    .list
                    .iter()
                    .position(|tab| matches!(tab, Tab::File(open) if open == path))?;
                if at < tabs.pinned
                    || tabs.in_group(at) != second
                    || tabs.untitled.contains_key(path)
                {
                    return None;
                }
                self.explorer.as_mut()?.close_saved(path).then_some(at)
            });
            if let Some(at) = slot {
                tabs.replace_tab(at, Tab::Diff(file));
                tabs.focus(at);
                ctx.request_repaint();
                return;
            }
        }
        let at = tabs.insert_in_group(Tab::Diff(file), second, None);
        if right && tabs.group.is_none() {
            tabs.move_to_group(at, true, false, false);
        }
        ctx.request_repaint();
    }
}
