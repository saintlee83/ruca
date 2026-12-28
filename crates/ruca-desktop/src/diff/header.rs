//! One set of controls per logical file, spanning both columns in split mode.
use super::{DiffView, File, Preview, edit::Edits, preview_of, theme};
use crate::{
    icons::{self, Icon},
    watch,
};
use eframe::egui::{self, Rect, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2};
use std::path::Path;

pub(super) enum Action {
    Fold(usize),
    Viewed(usize),
    Preview(String),
    Copy,
    Edit(usize),
    /// Unchanged lines to show, by their place in the patch.
    Lines(std::ops::Range<usize>),
}

impl DiffView {
    pub(super) fn apply(&mut self, action: Option<Action>) {
        self.editing = self.comments.edited.take().or(self.editing);
        match action {
            Some(Action::Edit(header)) => self.editing = Some(header),
            Some(Action::Fold(header)) => self.fold(header, !self.folded.contains(&header)),
            Some(Action::Viewed(header)) => self.set_viewed(header, !self.viewed.contains(&header)),
            Some(Action::Preview(path)) => self.previewed = Some(path),
            Some(Action::Copy) => self.copied = true,
            Some(Action::Lines(lines)) => self.open_lines(lines),
            None => {}
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The file whose header stands on `line` of the patch.
pub(super) fn at(files: &[File], line: usize) -> Option<&File> {
    #[cfg(test)]
    LOOKUPS.set(LOOKUPS.get() + 1);
    files.iter().find(|(header, ..)| *header == line)
}

pub(super) fn preview(
    ctx: &egui::Context,
    previews: Option<&Path>,
    path: &str,
) -> Option<(Icon, &'static str)> {
    let root = previews?;
    let preview = preview_of(Path::new(path))?;
    if !ruca_workspace::comparison::file::valid_path(path)
        || !watch::known(ctx, root, "file", root.join(path), Path::is_file)
    {
        return None;
    }
    Some(match preview {
        Preview::Page => (Icon::Globe, "Open in Ruca Browser to the Side"),
        Preview::Markdown => (Icon::named("Eye"), "Open Markdown Preview to the Side"),
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    ui: &mut Ui,
    band: Rect,
    file: &File,
    (folded, viewed): (bool, bool),
    previews: Option<&Path>,
    copies: bool,
    edits: Edits,
    split: bool,
) -> Option<Action> {
    let (header, path, added, removed) = file;
    let p = theme::palette(ui.ctx());
    let id = ui.id().with(("diff-section", path, *header));
    let y = band.center().y;
    let mut right = band.right() - 10.0;
    let mut reserve = |width| {
        right -= width;
        Rect::from_min_size(pos2(right, band.top()), vec2(width, band.height()))
    };
    let fold = reserve(21.0);
    let wide = band.width() >= 200.0;
    let check = reserve(if wide { 72.0 } else { 20.0 });
    let preview = preview(ui.ctx(), previews, path).map(|button| (button, reserve(22.0)));
    let copy = copies.then(|| reserve(22.0));
    let pencil = reserve(22.0);
    let fill = p.hover(p.background);
    // In split mode cover the pair of raw diff headers with one full-width
    // path. Horizontal scrolling in either half leaves its controls in place.
    let start = if split { band.left() } else { right - 2.0 };
    ui.painter().rect_filled(
        Rect::from_min_max(pos2(start, band.top()), band.max),
        0,
        fill,
    );
    let mut action = None;
    if split && right > band.left() {
        let title = Rect::from_min_max(band.min, pos2(right, band.bottom()));
        let available = if title.width() > 130.0 {
            let counts = ui.painter().text(
                pos2(right - 7.0, y),
                egui::Align2::RIGHT_CENTER,
                format!("+{added} −{removed}"),
                theme::mono(10.5),
                p.muted_foreground,
            );
            counts.left() - title.left()
        } else {
            title.width()
        };
        crate::controls::text(
            ui,
            pos2(title.left() + 10.0, y),
            (available - 18.0).max(0.0),
            path,
            theme::mono(11.5),
            p.foreground,
        );
        // For the pointer only: the arrow's button does the same for the keys.
        if ui
            .interact(title, id.with("title"), Sense::CLICK)
            .on_hover_text(path)
            .clicked()
        {
            action = Some(Action::Fold(*header));
        }
    }

    let fold_hit = ui.interact(fold, id.with("fold"), Sense::click());
    let verb = if folded { "Expand" } else { "Collapse" };
    fold_hit
        .widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("{verb} {path}")));
    icons::paint(
        ui.painter(),
        Rect::from_center_size(fold.center(), vec2(12.0, 12.0)),
        if folded {
            Icon::ChevronRight
        } else {
            Icon::ChevronDown
        },
        p.muted_foreground,
    );
    if fold_hit.on_hover_text(format!("{verb} file")).clicked() {
        action = Some(Action::Fold(*header));
    }

    let check_hit = ui.interact(check, id.with("viewed"), Sense::click());
    let verb = if viewed { "Unmark" } else { "Mark" };
    check_hit.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Checkbox,
            true,
            viewed,
            format!("{verb} {path} as viewed"),
        )
    });
    let ink = if viewed || check_hit.hovered() {
        p.foreground
    } else {
        p.muted_foreground
    };
    let tick = Rect::from_center_size(pos2(check.left() + 9.0, y), vec2(11.0, 11.0));
    ui.painter()
        .rect_stroke(tick, 2.0, (1.0, ink), egui::StrokeKind::Inside);
    if viewed {
        icons::paint(ui.painter(), tick.shrink(1.0), Icon::Check, ink);
    }
    if wide {
        ui.painter().text(
            pos2(tick.right() + 5.0, y),
            egui::Align2::LEFT_CENTER,
            "Viewed",
            theme::sans(12.0),
            ink,
        );
    }
    if check_hit.on_hover_text(format!("{verb} viewed")).clicked() {
        action = Some(Action::Viewed(*header));
    }
    let button = |spot: Rect, name: &str, icon: Icon, label: &str| {
        let hit = ui.interact(spot, id.with(name), Sense::click());
        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
        let ink = if hit.hovered() {
            p.foreground
        } else {
            p.muted_foreground
        };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(spot.center(), vec2(13.0, 13.0)),
            icon,
            ink,
        );
        hit.on_hover_text(label).clicked()
    };
    if let Some(((icon, label), spot)) = preview
        && button(spot, "preview", icon, label)
    {
        action = Some(Action::Preview(path.clone()));
    }
    if let Some(spot) = copy
        && button(spot, "copy", Icon::Copy, &format!("Copy path of {path}"))
    {
        action = Some(Action::Copy);
    }
    let sense = match edits.refused {
        Some(_) => Sense::hover(),
        None => Sense::click(),
    };
    let hit = ui.interact(pencil, id.with("edit"), sense);
    let label = edits.label(path);
    hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, edits.refused.is_none(), &label));
    let ink = match edits.refused {
        Some(_) => p.muted_foreground.gamma_multiply(0.45),
        None if hit.hovered() => p.foreground,
        None => p.muted_foreground,
    };
    let place = Rect::from_center_size(pencil.center(), vec2(13.0, 13.0));
    icons::paint(ui.painter(), place, Icon::Pencil, ink);
    if edits.unsaved {
        ui.painter()
            .circle_filled(place.right_top() + vec2(0.0, 3.0), 3.0, p.git_modified);
    }
    if hit.on_hover_text(label).clicked() {
        action = Some(Action::Edit(*header));
    }
    action
}
