//! Files dropped on a new workspace's first prompt, note or waiting message are written there
//! as references.
use crate::{Desktop, chat, egui, theme, toast};
use egui::{Id, Response, Ui};
use std::{
    io,
    path::{Path, PathBuf},
};

fn held() -> Id {
    Id::new("new-workspace-dropped-files")
}

/// Keeps files dropped while the dialog is open from the terminal or Explorer behind it.
pub(crate) fn hold(ctx: &egui::Context, open: bool) {
    let paths: Vec<PathBuf> = if open {
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        dropped.into_iter().filter_map(|file| file.path).collect()
    } else {
        vec![]
    };
    ctx.data_mut(|d| d.insert_temp(held(), paths));
}

/// Adds every file or none. A file of the project is named by its place in it, so the agent
/// opens the new checkout's copy.
// shortcut: an uncommitted file is named the same way though the checkout lacks it, ask Git once drops are read off the window's thread.
pub(crate) fn append(
    text: &mut String,
    root: &Path,
    paths: impl IntoIterator<Item = PathBuf>,
) -> io::Result<()> {
    let mut added = String::new();
    for path in paths {
        added.push_str(&chat::documents::reference(root, path)?);
        added.push(' ');
    }
    if !added.is_empty() && !text.is_empty() && !text.ends_with(char::is_whitespace) {
        text.push(' ');
    }
    text.push_str(&added);
    Ok(())
}

/// Gives the dialog's dropped files to the field under the pointer. The system can report no
/// pointer during a drag from another app, so elsewhere they go to the first field shown.
pub(crate) fn fields<const N: usize>(
    ui: &Ui,
    root: &Path,
    fields: [(Option<Response>, &mut String); N],
) {
    let paths = ui
        .data_mut(|d| d.remove_temp::<Vec<PathBuf>>(held()))
        .unwrap_or_default();
    let hovering = ui.input(|i| !i.raw.hovered_files.is_empty());
    if paths.is_empty() && !hovering {
        return;
    }
    let mut shown: Vec<_> = fields
        .into_iter()
        .filter_map(|(field, text)| Some((field?, text)))
        .collect();
    let at = shown
        .iter()
        .position(|(field, _)| ui.rect_contains_pointer(field.interact_rect))
        .unwrap_or(0);
    let Some((field, text)) = shown.get_mut(at) else {
        if !paths.is_empty() {
            toast::info(
                ui.ctx(),
                "Choose an agent or open Advanced › More options, then drop the files on the prompt or note.",
            );
        }
        return;
    };
    if paths.is_empty() {
        let ring = theme::palette(ui.ctx()).ring;
        ui.painter()
            .rect_stroke(field.rect, 4., (2., ring), egui::StrokeKind::Inside);
    } else if let Err(error) = append(text, root, paths) {
        toast::info(ui.ctx(), format!("Could not add the files. {error}"));
    } else {
        field.request_focus();
        ui.ctx().request_repaint();
    }
}

impl Desktop {
    /// Explorer or Source Control files of `workspace` dropped on the message held for a new
    /// workspace, or for this one while its setup runs. The message may have gone meanwhile.
    pub(crate) fn drop_on_new_workspace(
        &mut self,
        workspace: &Path,
        waiting: bool,
        files: Vec<PathBuf>,
    ) -> io::Result<()> {
        if waiting {
            let mut setups = self.waiting_setups.iter_mut();
            return match setups.find(|s| s.target.workspace.path == workspace) {
                Some(setup) => append(&mut setup.composer.text, workspace, files),
                None => Ok(()),
            };
        }
        let Some(job) = &mut self.creation else {
            return Ok(());
        };
        let Some(chat) = &mut job.opening.chat else {
            return Ok(());
        };
        // Another project's file is named by its whole path: the new checkout lacks it.
        let foreign = self.project.as_ref() != Some(&job.project);
        let files = files
            .into_iter()
            .map(|file| if foreign { workspace.join(file) } else { file });
        append(&mut chat.text, &job.project.path, files)
    }
}
