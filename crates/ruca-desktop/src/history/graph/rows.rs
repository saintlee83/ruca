use super::*;
use crate::{
    controls::RowFill,
    focus,
    history::{LANE, LANES, lanes, page},
};
use egui::{Key, Rect, pos2, vec2};
use history::Row;

pub(crate) fn matches(row: &Row, filter: &str) -> bool {
    !row.id.is_empty()
        && (filter.is_empty()
            || row.id.starts_with(filter)
            || row.subject.to_lowercase().contains(filter)
            || row.author.to_lowercase().contains(filter)
            || row.refs.to_lowercase().contains(filter))
}

pub(super) fn top(rows: &[Row], id: &str, filter: &str) -> Option<f32> {
    let mut y = 0.0;
    for row in rows {
        if matches(row, filter) {
            if row.id == id {
                return Some(y);
            }
            y += 24.0;
        } else if filter.is_empty() && row.id.is_empty() {
            y += 12.0;
        }
    }
    None
}

pub(super) fn menu(
    ui: &mut Ui,
    path: &Path,
    id: &str,
    subject: &str,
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
    for (label, make) in [
        (
            "Checkout",
            GraphAction::Checkout as fn(String) -> GraphAction,
        ),
        ("Cherry-pick", GraphAction::CherryPick),
        ("Revert", GraphAction::Revert),
    ] {
        if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
            request = Some(Request::Mutation(make(id.to_owned())));
        }
    }
    if ui
        .add_enabled(!busy, egui::Button::new("Create branch here…"))
        .clicked()
    {
        request = Some(Request::Mutation(GraphAction::Branch(
            String::new(),
            id.to_owned(),
        )));
    }
    if request.is_some() {
        ui.close();
    }
    request
}

impl Graph {
    pub(super) fn confirmation(&mut self, ui: &mut Ui) {
        let Some(action) = &mut self.confirm else {
            return;
        };
        let mut submit = false;
        let mut cancel = false;
        ui.horizontal_wrapped(|ui| {
            let (verb, id) = match action {
                GraphAction::Branch(name, id) => {
                    ui.label(format!("New branch at {}", &id[..8]));
                    ui.add(
                        egui::TextEdit::singleline(name)
                            .desired_width(155.0)
                            .hint_text("Branch name"),
                    );
                    submit =
                        controls::primary_button(ui, !name.trim().is_empty(), "Create").clicked();
                    if submit {
                        *name = name.trim().to_owned();
                    }
                    ("", id)
                }
                GraphAction::Checkout(id) => ("Checkout", id),
                GraphAction::CherryPick(id) => ("Cherry-pick", id),
                GraphAction::Revert(id) => ("Revert", id),
            };
            if !verb.is_empty() {
                ui.label(format!("{verb} {}?", &id[..8]));
                submit = controls::primary_button(ui, true, &format!("Confirm {verb}")).clicked();
            }
            cancel = controls::ghost_button(ui, true, "Cancel").clicked()
                || !focus::elsewhere(ui.ctx(), ui.clip_rect())
                    && ui.input(|i| i.key_pressed(Key::Escape));
        });
        if cancel {
            self.confirm = None;
        } else if submit && let Some(action) = self.confirm.take() {
            self.notice = None;
            self.mutation = Some(action.start(&self.path, ui.ctx()));
        }
    }

    pub(super) fn rows(&mut self, ui: &mut Ui, active: bool) -> Option<Request> {
        let p = theme::palette(ui.ctx());
        let wanted = self.filter.trim().to_lowercase();
        let rows = &self.page.rows;
        let order = rows
            .iter()
            .filter(|row| matches(row, &wanted))
            .collect::<Vec<_>>();
        if order.is_empty() {
            if self.listing.is_none() {
                controls::empty_state(
                    ui,
                    if wanted.is_empty() {
                        "No commits yet."
                    } else {
                        "No matching commits."
                    },
                );
            }
            if self.page.more && self.limit < 1000 && ui.button("Load more").clicked() {
                self.limit += LIMIT;
                self.load(ui.ctx());
            }
            return None;
        }

        let lane_width = if wanted.is_empty() {
            let count = rows
                .iter()
                .map(|row| row.lanes.len())
                .max()
                .unwrap_or(0)
                .min(LANES);
            (count as f32 * LANE + 12.0).max(50.0)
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
                    ui,
                    pos2(x, header.center().y),
                    space - 8.0,
                    label,
                    theme::sans(11.5),
                    p.muted_foreground,
                );
            }
            x += space;
        }

        let fill = RowFill {
            hover: p.hover(p.background),
            current: p.sidebar_accent,
        };
        let mut request = None;
        let mut more = false;
        let lane = |index: usize| rows.get(index).map_or("", |row| row.lanes.as_str());
        let scroll = egui::ScrollArea::both()
            .id_salt(("graph-rows", &self.path))
            .auto_shrink([false, false])
            .scroll_offset(self.offset)
            .show(ui, |ui| {
                ui.set_min_width(width);
                ui.spacing_mut().item_spacing.y = 0.0;
                for (index, row) in rows.iter().enumerate() {
                    let connector = row.id.is_empty();
                    if !wanted.is_empty() && !matches(row, &wanted) {
                        continue;
                    }
                    let selected = !connector && self.selected.as_ref() == Some(&row.id);
                    let (rect, response) = if connector {
                        ui.allocate_exact_size(vec2(width, 12.0), egui::Sense::hover())
                    } else {
                        let label = format!("{} {} {}", &row.id[..8], row.author, row.subject);
                        ui.push_id((&self.path, &row.id), |ui| {
                            controls::row(ui, 24.0, selected, true, fill, &label)
                        })
                        .inner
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
                                let at = order
                                    .iter()
                                    .position(|other| row.id == other.id)
                                    .unwrap_or(0);
                                let at = if step.0 {
                                    at.saturating_sub(1)
                                } else {
                                    (at + 1).min(order.len() - 1)
                                };
                                self.reveal = true;
                                request = Some(Request::Select(order[at].id.clone()));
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
                        request =
                            menu(ui, &self.path, &row.id, &row.subject, busy).or(request.take());
                    });
                }
                if self.page.more && self.limit < 1000 {
                    more = ui
                        .add_enabled(self.listing.is_none(), egui::Button::new("Load more"))
                        .clicked();
                } else if self.page.more || self.page.truncated {
                    ui.weak(
                        "Showing a limited history. Filter by branch or tag to narrow the list.",
                    );
                }
            });
        self.offset = scroll.state.offset;
        if more {
            self.limit += LIMIT;
            self.load(ui.ctx());
        }
        request
    }
}
