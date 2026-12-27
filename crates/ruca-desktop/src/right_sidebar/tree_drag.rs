//! What the explorer's tree does while files are dragged over it, from Ruca or from another
//! program: it scrolls at its edges, opens a folder the drag rests on, and shows where files from
//! outside land.
use crate::explorer::Row;
use eframe::egui::{Context, Id, Pos2, Rect, Ui, Vec2, style::ScrollAnimation};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Orca's `DRAG_EXPAND_DELAY_MS`, in seconds.
const OPENS_AFTER: f64 = 0.5;
/// Orca's `DRAG_EDGE_ZONE_PX`.
const EDGE: f32 = 48.0;

/// Where files from another program are over `panel`, held or just dropped.
pub(super) fn from_outside(ui: &Ui, panel: Rect) -> Option<Pos2> {
    let ctx = ui.ctx();
    let files = ctx.input(|i| !(i.raw.hovered_files.is_empty() && i.raw.dropped_files.is_empty()));
    let at = ctx.pointer_latest_pos().filter(|_| files)?;
    // Not behind a menu there, nor behind a dialog anywhere.
    let on_top = ctx.layer_id_at(at) == Some(ui.layer_id());
    (on_top && panel.contains(at)).then_some(at)
}

/// Scrolls the list in `ui` while a drag is near one of the ends of what is in view, the faster
/// the nearer: `axis` is 0 for a row of tabs and 1 for a column.
pub(crate) fn scroll_at_edge(ui: &Ui, at: Pos2, axis: usize) {
    let (view, list) = (ui.clip_rect(), ui.min_rect());
    let edge = EDGE.min(view.size()[axis] / 2.0);
    let back = edge - (at[axis] - view.min[axis]);
    let on = edge - (view.max[axis] - at[axis]);
    let (depth, way) = if back > 0.0 && list.min[axis] < view.min[axis] {
        (back, 1.0)
    } else if on > 0.0 && list.max[axis] > view.max[axis] {
        (on, -1.0)
    } else {
        return;
    };
    // Orca's step for each of 60 frames in a second.
    let speed = (1.25 + depth.min(edge) / edge * 9.0) * 60.0;
    let mut by = Vec2::ZERO;
    by[axis] = way * speed * ui.input(|i| i.stable_dt.min(0.05));
    ui.scroll_with_delta_animation(by, ScrollAnimation::none());
    ui.ctx().request_repaint();
}

/// Whether the drag has now rested on the folder `over` for long enough to open it. That is told
/// once: a folder that cannot be read is not tried again and again.
pub(super) fn opens(ctx: &Context, over: Option<&Path>) -> bool {
    let id = Id::new("explorer-drag-rests");
    let Some(over) = over else {
        ctx.data_mut(|d| d.remove_temp::<(PathBuf, Option<f64>)>(id));
        return false;
    };
    let now = ctx.input(|i| i.time);
    let since = ctx.data_mut(|d| {
        let rests = d.get_temp_mut_or_insert_with(id, || (over.to_owned(), Some(now)));
        if rests.0 != over {
            *rests = (over.to_owned(), Some(now));
        }
        let since = rests.1;
        rests.1.take_if(|since| now - *since >= OPENS_AFTER);
        since
    });
    let left = since.map(|since| OPENS_AFTER - (now - since));
    if let Some(left) = left.filter(|left| *left > 0.0) {
        ctx.request_repaint_after(Duration::from_secs_f64(left));
    }
    left.is_some_and(|left| left <= 0.0)
}

/// The folder that files dropped on the row at `at` go into: the row itself or the one it is
/// in, and below the rows the displayed one. With it come the rows from the folder to the end of
/// what is in it, if the tree has a row for it.
pub(super) fn target(
    rows: &[Row],
    at: Option<usize>,
    root: &Path,
) -> (PathBuf, Option<std::ops::RangeInclusive<usize>>) {
    let folder = at.and_then(|at| rows.get(at)).and_then(|row| {
        let folder = if row.entry.is_dir {
            Some(row.path.as_path())
        } else {
            row.path.parent()
        };
        folder.map(Path::to_owned)
    });
    let folder = folder.unwrap_or_else(|| root.to_owned());
    let first = rows.iter().position(|row| row.path == folder);
    let shown = first.map(|first| {
        let inside = rows[first..].iter();
        let inside = inside.take_while(|row| row.path.starts_with(&folder));
        first..=first + inside.count() - 1
    });
    (folder, shown)
}

/// Where files from outside go that are dropped now: into the folder that the last frame marked,
/// though the rows can have moved from `under` the pointer since.
pub(super) fn landing(ctx: &Context, under: Option<PathBuf>) -> Option<PathBuf> {
    let id = Id::new("explorer-files-land");
    let held = ctx.input(|i| !i.raw.hovered_files.is_empty());
    ctx.data_mut(|d| {
        let marked = d.remove_temp::<PathBuf>(id);
        let under = under?;
        if held {
            d.insert_temp(id, under.clone());
            return Some(under);
        }
        marked.or(Some(under))
    })
}

/// winit tells nothing of the pointer while files from another program are over the window, so
/// AppKit is asked where it is.
#[cfg(target_os = "macos")]
pub(crate) mod finder {
    use super::{Context, Duration, Id, Pos2};
    use eframe::egui::{Event, RawInput, ViewportId, pos2};
    use objc2::rc::Retained;
    use objc2_app_kit::NSView;
    use wry::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    pub(crate) fn view(frame: &eframe::Frame) -> Option<Retained<NSView>> {
        let RawWindowHandle::AppKit(handle) = frame.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: the raw handle is the view of the frame's live window, on the main thread.
        unsafe { Retained::retain(handle.ns_view.cast::<NSView>().as_ptr()) }
    }

    /// Where the pointer is in the window, in egui's points.
    pub(crate) fn pointer(ctx: &Context, view: &NSView) -> Option<Pos2> {
        let at = view.window()?.mouseLocationOutsideOfEventStream();
        // winit's view counts from the top, as egui does.
        let at = view.convertPoint_fromView(at, None);
        Some(pos2(at.x as f32, at.y as f32) / ctx.zoom_factor())
    }

    pub(crate) fn follow(
        ctx: &Context,
        raw: &mut RawInput,
        pointer: impl FnOnce() -> Option<Pos2>,
    ) {
        if raw.viewport_id != ViewportId::ROOT {
            return;
        }
        let id = Id::new("files-from-outside");
        let last = ctx.data_mut(|d| d.remove_temp::<Option<Pos2>>(id));
        if !raw.hovered_files.is_empty() {
            let at = pointer();
            ctx.data_mut(|d| d.insert_temp(id, at));
            raw.events.extend(at.map(Event::PointerMoved));
            // Nothing tells when it moves.
            ctx.request_repaint_after(Duration::from_millis(33));
        } else if !raw.dropped_files.is_empty() {
            // They land where the last frame marked it. The pointer can have gone on since.
            let at = last.flatten().or_else(pointer);
            raw.events.extend(at.map(Event::PointerMoved));
        } else if last.is_some() {
            raw.events.push(Event::PointerGone);
        }
    }
}

#[cfg(test)]
mod tests;
