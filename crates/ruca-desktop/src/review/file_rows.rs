//! Rows of files changed by commits, which only open: there is nothing to stage or discard.
use super::*;
use ruca_workspace::comparison::numstat::File;

/// Keeps the files whose name, or the one before a rename, holds `wanted` in lower case.
pub(super) fn filter(files: &mut Vec<File<'_>>, wanted: &str) {
    if wanted.is_empty() {
        return;
    }
    let holds = |name: &str| name.to_lowercase().contains(wanted);
    files.retain(|file| holds(file.path) || file.old.is_some_and(holds));
}

/// Draws `files`, changed by `source`, and says what a click asked for.
pub(super) fn show(
    ui: &mut Ui,
    worktree: &Path,
    source: &file::Source,
    files: &[File<'_>],
    show_tree: bool,
    active_file: Option<&file::View>,
    notes: &[Note],
) -> Option<Activation> {
    let p = theme::palette(ui.ctx());
    let fill = RowFill {
        hover: p.hover(p.sidebar),
        current: p.sidebar_accent,
    };
    let owner = egui::Id::new((worktree, format!("{source:?}")));
    let mut clicked = None;
    let mut last_folder = None;
    for change in files {
        let File { path, old, lines } = *change;
        let (text, indent) = if show_tree && let Some((folder, name)) = path.rsplit_once('/') {
            if last_folder != Some(folder) {
                if !out_of_view(ui, files.len(), 22.0) {
                    Review::folder_row(ui, folder, fill, &p);
                }
                last_folder = Some(folder);
            }
            (name, 18.0)
        } else {
            (path, 0.0)
        };
        if out_of_view(ui, files.len(), 24.0) {
            continue;
        }
        let label = format!("Committed {path}");
        let active =
            active_file.filter(|tab| tab.target.path == path && tab.target.source == *source);
        let (rect, response) = ui
            .push_id((owner, path), |ui| {
                controls::row(ui, 24.0, active.is_some(), true, fill, &label)
            })
            .inner;
        let response = if comparison::file::valid_path(path) {
            crate::workbench::file_drop::row(response, worktree, Path::new(path), None)
        } else {
            response
        };
        let y = rect.center().y;
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + indent + 14.0, y), vec2(13.0, 13.0)),
            crate::file_icons::for_path(path),
            p.muted_foreground,
        );
        let count = notes
            .iter()
            .filter(|note| note.path == path && note.source.as_ref() == Some(source))
            .count();
        let edge = file::review_marks(
            ui,
            path,
            count,
            active.is_some_and(file::View::viewed),
            rect.right() - 74.0,
            y,
        );
        controls::text(
            ui,
            pos2(rect.left() + indent + 26.0, y),
            edge - rect.left() - indent - 26.0,
            text,
            theme::sans(13.0),
            p.foreground,
        );
        let lines = lines.map_or_else(
            || "Binary".to_owned(),
            |(added, deleted)| format!("+{added} −{deleted}"),
        );
        ui.painter().text(
            pos2(rect.right() - 8.0, y),
            egui::Align2::RIGHT_CENTER,
            lines,
            theme::mono(10.5),
            p.muted_foreground,
        );
        let open = |mode| {
            Activation::Diff(file::Request {
                mode,
                target: file::Target {
                    path: path.to_owned(),
                    old_path: old.map(str::to_owned),
                    source: source.clone(),
                },
            })
        };
        response.context_menu(|ui| {
            if let Some(mode) = file::view_menu(ui) {
                clicked = Some(open(mode));
            }
            file::path_menu(ui, worktree, path);
        });
        let hover = old.map_or_else(|| path.to_owned(), |old| format!("{old} → {path}"));
        let response = response.on_hover_text(hover);
        if response.clicked() {
            clicked = Some(open(file::Mode::from_click(&response, true)));
        }
    }
    clicked
}
