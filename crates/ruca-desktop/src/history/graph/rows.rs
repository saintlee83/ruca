use super::*;
use crate::{
    controls::RowFill,
    history::{LANE, LANES, lanes, page},
};
use egui::{Key, Rect, pos2, vec2};
use history::Row;
use std::collections::HashMap;

pub(crate) fn matches(row: &Row, filter: &str) -> bool {
    !row.id.is_empty()
        && (filter.is_empty()
            || row.id.starts_with(filter)
            || row.subject.to_lowercase().contains(filter)
            || row.author.to_lowercase().contains(filter)
            || row.refs.to_lowercase().contains(filter))
}

/// The commits that match with where their rows begin.
fn tops<'a>(rows: &'a [Row], filter: &str) -> impl Iterator<Item = (&'a str, f32)> {
    let mut y = 0.0;
    rows.iter().filter_map(move |row| {
        let top = y;
        if matches(row, filter) {
            y += 24.0;
            return Some((&*row.id, top));
        }
        if filter.is_empty() && row.id.is_empty() {
            y += 12.0;
        }
        None
    })
}

/// What the list shows of a page for a filter. There can be ten thousand commits, so it is made
/// once for both and not in each frame.
#[derive(Default)]
pub(super) struct Listed {
    filter: Option<String>,
    /// The rows by their place in the page, and how far down each begins.
    shown: Vec<(usize, f32)>,
    height: f32,
    /// How wide the graph is, in characters of Git's drawing.
    lanes: usize,
}

#[cfg(test)]
thread_local! {
    /// How often a list was made, and how many rows were drawn.
    pub(super) static MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many rows are drawn beyond those in view, for the keyboard to go on to.
const BEYOND: usize = 4;

impl Listed {
    fn of(rows: &[Row], filter: String) -> Self {
        #[cfg(test)]
        MADE.set(MADE.get() + 1);
        let (mut shown, mut height, mut lanes) = (vec![], 0.0, 0);
        for (index, row) in rows.iter().enumerate() {
            let connects = filter.is_empty() && row.id.is_empty();
            if connects || matches(row, &filter) {
                shown.push((index, height));
                height += if connects { 12.0 } else { 24.0 };
            }
            if filter.is_empty() {
                lanes = lanes.max(row.lanes.len());
            }
        }
        Self {
            filter: Some(filter),
            shown,
            height,
            lanes,
        }
    }
}

/// Where a list that was scrolled to `offset` has to be once `new` rows take the place of the
/// `old` ones, by the first commit in view that both have. At its top it stays there.
pub(super) fn moved(old: &[Row], new: &[Row], offset: f32, filter: &str) -> f32 {
    if offset <= 0.0 {
        return offset;
    }
    let new: HashMap<_, _> = tops(new, filter).collect();
    tops(old, filter)
        .filter(|(_, top)| *top >= offset)
        .find_map(|(id, top)| Some(offset + new.get(id)? - top))
        .map_or(offset, |offset| offset.max(0.0))
}

pub(super) fn menu(
    ui: &mut Ui,
    path: &Path,
    id: &str,
    subject: &str,
    merge: bool,
    busy: bool,
) -> Option<Request> {
    let mut request = None;
    if ui.button("Open diff").clicked() {
        request = Some(Request::Open(Open::Commit(id.to_owned())));
    }
    page::menu_item(ui, path, id);
    for (label, text, kind) in [
        ("Copy commit hash", id, "commit hash"),
        ("Copy summary", subject, "commit summary"),
    ] {
        if ui.button(label).clicked() {
            crate::toast::copy(ui.ctx(), text, kind);
            ui.close();
        }
    }
    if ui.button("Copy commit message").clicked() {
        request = Some(Request::CopyMessage(id.to_owned()));
    }
    if ui.button("Explain changes").clicked() {
        request = Some(Request::Open(Open::Explain(
            crate::recipes::explain_commit(id, subject),
        )));
    }
    ui.separator();
    if let Some(action) = asking::menu(ui, id, merge, busy) {
        request = Some(Request::Mutation(action, subject.to_owned()));
    }
    if request.is_some() {
        ui.close();
    }
    request
}

impl Graph {
    pub(super) fn confirmation(&mut self, ui: &mut Ui) {
        let asking = self.confirm.as_mut();
        match asking.and_then(|asking| asking.show(ui, &self.path)) {
            Some(Answer::Confirmed(mutation)) => {
                (self.confirm, self.notice) = (None, None);
                self.mutation = Some(mutation);
            }
            Some(Answer::Cancelled) => self.confirm = None,
            None => {}
        }
    }

    pub(super) fn rows(&mut self, ui: &mut Ui, active: bool) -> Option<Request> {
        let p = theme::palette(ui.ctx());
        let wanted = self.filter.trim().to_lowercase();
        if self.listed.filter.as_ref() != Some(&wanted) {
            self.listed = Listed::of(&self.page.rows, wanted.clone());
        }
        if self.listed.shown.is_empty() {
            if self.listing.is_none() && !self.goes_on() {
                controls::empty_state(
                    ui,
                    if wanted.is_empty() {
                        "No commits yet."
                    } else {
                        "No matching commits."
                    },
                );
            }
            let goes_on = self.goes_on();
            end(ui, &self.page, goes_on, &mut self.stuck, &mut self.end_seen);
            self.nears(ui, !self.page.rows.is_empty());
            return None;
        }
        let goes_on = self.goes_on();
        let (rows, listed) = (&self.page.rows, &self.listed);
        let shown = &listed.shown;
        let most = (listed.lanes.min(LANES) as f32 * LANE + 12.0).max(50.0);
        let lane_width = if wanted.is_empty() {
            *self.lanes.get_or_insert(most)
        } else {
            0.0
        };
        let branch = 124.0;
        let author = 118.0;
        let date = 98.0;
        let width = ui
            .available_width()
            .max(branch + lane_width + 196.0 + author + date);
        let message = width - branch - lane_width - author - date;
        let (header, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 25.0), egui::Sense::hover());
        // Titles that have no room scroll along with the rows, and never over the details.
        let mut titles = ui.new_child(egui::UiBuilder::new().max_rect(header));
        titles.shrink_clip_rect(header);
        let mut x = header.left() + 6.0 - self.offset.x;
        for (label, space) in [
            ("Branch / Tag", branch),
            ("Graph", lane_width),
            ("Message", message),
            ("Author", author),
            ("Date", date),
        ] {
            if space > 0.0 {
                controls::text(
                    &titles,
                    pos2(x, header.center().y),
                    space - 8.0,
                    label,
                    theme::sans(11.5),
                    p.muted_foreground,
                );
            }
            x += space;
        }

        if lane_width > 0.0 {
            let left = header.left() + branch - self.offset.x;
            let column =
                Rect::from_min_size(pos2(left, header.top()), vec2(lane_width, header.height()));
            let label = "Resize graph column";
            // A list that was read again can have fewer lanes than there is room for.
            let most = most.max(lane_width);
            let asked = controls::column_edge(&titles, column, 4.0, label, 50.0..=most);
            if let Some(asked) = asked {
                self.lanes = Some(asked.clamp(50.0, most));
                ui.ctx().request_repaint();
            }
        }

        let fill = RowFill {
            hover: p.hover(p.background),
            current: p.sidebar_accent,
        };
        let mut request = None;
        let lane = |index: usize| rows.get(index).map_or("", |row| row.lanes.as_str());
        let chosen = self.selected.as_ref();
        let chosen = chosen.and_then(|id| shown.iter().position(|(at, _)| rows[*at].id == *id));
        let commit = |at: &usize| !rows[shown[*at].0].id.is_empty();
        let scroll = egui::ScrollArea::both()
            .id_salt(("graph-rows", &self.path))
            .auto_shrink([false, false])
            .scroll_offset(self.offset)
            .show(ui, |ui| {
                ui.set_min_width(width);
                ui.spacing_mut().item_spacing.y = 0.0;
                let (top, clip) = (ui.next_widget_position().y, ui.clip_rect());
                let above = |edge: f32| shown.partition_point(|(_, y)| top + y < edge);
                let first = above(clip.top()).saturating_sub(1 + BEYOND);
                let last = (above(clip.bottom()) + BEYOND).min(shown.len());
                // The selected commit has the keyboard, which a row that is not drawn loses.
                let far = chosen.filter(|at| !(first..last).contains(at));
                let before = far.filter(|at| *at < first).into_iter();
                let after = far.filter(|at| *at >= last);
                let (mut next, mut bottom) = (0, 0.0);
                for at in before.chain(first..last).chain(after) {
                    #[cfg(test)]
                    DRAWN.set(DRAWN.get() + 1);
                    let (index, y) = shown[at];
                    let row = &rows[index];
                    if at > next {
                        ui.allocate_space(vec2(width, y - bottom));
                    }
                    let connector = row.id.is_empty();
                    (next, bottom) = (at + 1, y + if connector { 12.0 } else { 24.0 });
                    let selected = chosen == Some(at);
                    let (rect, response) = if connector {
                        ui.allocate_exact_size(vec2(width, 12.0), egui::Sense::hover())
                    } else {
                        let label = format!("{} {} {}", &row.id[..8], row.author, row.subject);
                        // Its own, or another row gets the keyboard when others are not drawn.
                        let id = ui.id().with((&self.path, &row.id));
                        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 24.0));
                        (
                            rect,
                            controls::row_at(ui, id, rect, [selected, true], fill, &label),
                        )
                    };
                    if selected {
                        if std::mem::take(&mut self.reveal) {
                            ui.scroll_to_rect(rect, Some(Align::Center));
                        }
                        if self.focus && active {
                            response.request_focus();
                            self.focus = false;
                        }
                        if active && response.has_focus() {
                            let step = ui.input(|i| {
                                (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown))
                            });
                            if step.0 || step.1 {
                                let to = if step.0 {
                                    (0..at).rev().find(commit)
                                } else {
                                    (at + 1..shown.len()).find(commit)
                                };
                                self.reveal = true;
                                let to = shown[to.unwrap_or(at)].0;
                                request = Some(Request::Select(rows[to].id.clone()));
                            }
                        }
                    }
                    if lane_width > 0.0 && ui.is_rect_visible(rect) {
                        let left = rect.left() + branch;
                        let cell = ui.painter().with_clip_rect(Rect::from_min_size(
                            pos2(left, rect.top()),
                            vec2(lane_width, rect.height()),
                        ));
                        lanes(
                            &cell,
                            left + 6.0,
                            rect,
                            [lane(index.wrapping_sub(1)), &row.lanes, lane(index + 1)],
                        );
                    }
                    if connector {
                        continue;
                    }
                    if ui.is_rect_visible(rect) {
                        let mut x = rect.left() + 6.0;
                        for (text, space, color) in [
                            (row.refs.as_str(), branch, p.git_added),
                            ("", lane_width, p.foreground),
                            (row.subject.as_str(), message, p.foreground),
                            (row.author.as_str(), author, p.muted_foreground),
                            (
                                row.date.get(..10).unwrap_or(&row.date),
                                date,
                                p.muted_foreground,
                            ),
                        ] {
                            if !text.is_empty() {
                                controls::text(
                                    ui,
                                    pos2(x, rect.center().y),
                                    space - 10.0,
                                    text,
                                    theme::sans(12.0),
                                    color,
                                );
                            }
                            x += space;
                        }
                    }
                    let response = response.on_hover_text(format!("{}\n{}", row.subject, row.id));
                    if response.double_clicked() {
                        request = Some(Request::Open(Open::Commit(row.id.clone())));
                    } else if response.clicked() {
                        request = Some(Request::Select(row.id.clone()));
                    }
                    response.context_menu(|ui| {
                        let busy = self.mutation.is_some();
                        request = menu(ui, &self.path, &row.id, &row.subject, row.merge, busy)
                            .or(request.take());
                    });
                }
                if next < shown.len() {
                    ui.allocate_space(vec2(width, listed.height - bottom));
                }
                end(ui, &self.page, goes_on, &mut self.stuck, &mut self.end_seen);
            });
        self.offset = scroll.state.offset;
        let height = scroll.inner_rect.height();
        // The selected commit stays in view when the details move below the list.
        let before = std::mem::replace(&mut self.height, height);
        if let Some(at) = chosen {
            let past = shown[at].1 + 24.0 - self.offset.y;
            if past >= 24.0 && past <= before && past > height {
                self.offset.y += past - height;
                ui.ctx().request_repaint();
            }
        }
        let near = self.offset.y + 2.0 * height >= listed.height;
        self.nears(ui, near);
        request
    }

    /// Tells whether less than what is in view is left below. The next frame loads more then.
    fn nears(&mut self, ui: &Ui, near: bool) {
        self.near = near;
        if near && self.goes_on() && !self.stuck && self.following.is_none() {
            ui.ctx().request_repaint();
        }
    }
}

/// What stands at the end of the list: that it goes on, or why it does not. `seen` tells whether
/// it was in view while more was loaded: the button that takes its place then stays there, also
/// below the message that comes with it.
fn end(ui: &mut Ui, page: &Page, goes_on: bool, stuck: &mut bool, seen: &mut bool) {
    if goes_on && *stuck {
        let button = ui.button("Load more");
        if std::mem::take(seen) {
            button.scroll_to_me(None);
        }
        *stuck = !button.clicked();
    } else if goes_on {
        let text = ui.weak("Loading more commits…");
        *seen = ui.is_rect_visible(text.rect);
    } else if page.more {
        ui.weak(format!(
            "These are the latest {MOST} commits, the most that are listed. Filter by branch or tag to see others."
        ));
    } else if page.truncated {
        ui.weak("Showing a limited history. Filter by branch or tag to narrow the list.");
    }
}
