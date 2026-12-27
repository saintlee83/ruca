//! Wide task pages share column boundaries and sorting. Keep the source
//! indices intact so sorting never changes the issue selected for editing.
use crate::{controls, theme};
use eframe::egui::{self, Color32, Rect, Ui, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Number,
    Title,
    Author,
    Updated,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Order {
    key: Option<Key>,
    descending: bool,
}

pub(crate) struct Data<'a> {
    pub number: u64,
    pub title: &'a str,
    pub detail: &'a str,
    pub author: &'a str,
    pub updated: &'a str,
}

pub(crate) trait Item {
    fn data(&self) -> Data<'_>;
}

impl Item for super::Issue {
    fn data(&self) -> Data<'_> {
        Data {
            number: self.number,
            title: &self.title,
            detail: "",
            author: &self.author,
            updated: &self.updated,
        }
    }
}

impl Order {
    fn toggle(&mut self, key: Key) {
        let first = matches!(key, Key::Number | Key::Updated);
        if self.key != Some(key) {
            self.key = Some(key);
            self.descending = first;
        } else if self.descending == first {
            self.descending = !first;
        } else {
            *self = Self::default();
        }
    }
    pub(crate) fn arrange<T: Item>(&self, rows: &mut [(usize, &T)]) {
        let Some(key) = self.key else { return };
        rows.sort_by(|(_, a), (_, b)| {
            let (a, b) = (a.data(), b.data());
            let order = match key {
                Key::Number => a.number.cmp(&b.number),
                Key::Title => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
                Key::Author => a.author.to_lowercase().cmp(&b.author.to_lowercase()),
                Key::Updated => a.updated.cmp(b.updated),
            };
            if self.descending {
                order.reverse()
            } else {
                order
            }
        });
    }

    pub(crate) fn header(&mut self, ui: &mut Ui, pulls: bool, margin: f32) -> bool {
        if ui.available_width() < 720.0 {
            return false;
        }
        let p = theme::palette(ui.ctx());
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 30.), egui::Sense::hover());
        let cols = columns(rect.shrink2(vec2(margin, 0.)));
        for (key, label, at) in [
            (Some(Key::Number), "Number", cols.number),
            (Some(Key::Title), "Title", cols.title),
            (Some(Key::Author), "Author", cols.author),
            (Some(Key::Updated), "Updated", cols.updated),
            (None, if pulls { "Checks" } else { "Status" }, cols.status),
            (None, "Workspace", cols.action),
        ] {
            let mut text = label.to_string();
            let mut ink = p.muted_foreground;
            if let Some(key) = key {
                let response = ui.interact(
                    at,
                    ui.id().with(("task-order", label)),
                    egui::Sense::click(),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        true,
                        format!("Sort page by {label}"),
                    )
                });
                if response.hovered() {
                    ui.painter().rect_filled(at, 4, p.wash(0.05));
                    ink = p.foreground;
                }
                if response
                    .on_hover_text("Sort this page. Click a third time to restore provider order.")
                    .clicked()
                {
                    self.toggle(key);
                }
                if self.key == Some(key) {
                    text.push_str(if self.descending { " ↓" } else { " ↑" });
                    ink = p.foreground;
                }
            }
            controls::text(
                ui,
                at.left_center(),
                at.width(),
                &text,
                theme::sans(11.5),
                ink,
            );
        }
        ui.painter()
            .hline(rect.x_range(), rect.bottom(), p.hairline());
        true
    }
}

pub(crate) struct Columns {
    number: Rect,
    title: Rect,
    author: Rect,
    updated: Rect,
    pub status: Rect,
    action: Rect,
}

pub(crate) fn columns(row: Rect) -> Columns {
    let cell = |x: f32, end: f32| row.with_min_x(x).with_max_x(end);
    let action = cell(row.right() - 88., row.right() - 10.);
    let status = cell(action.left() - 95., action.left() - 10.);
    let updated = cell(status.left() - 99., status.left() - 10.);
    let author = cell(
        updated.left() - (row.width() * 0.16).clamp(100., 185.),
        updated.left() - 12.,
    );
    let number = cell(row.left() + 10., row.left() + 86.);
    let title = cell(number.right() + 8., author.left() - 10.);
    Columns {
        number,
        title,
        author,
        updated,
        status,
        action,
    }
}

impl Columns {
    /// Room for so many small buttons after the title.
    pub(crate) fn tools(&mut self, buttons: u8) -> Rect {
        let x = self.title.right() - 24. * f32::from(buttons);
        let tools = self.title.with_min_x(x);
        self.title.set_right(x - 6.);
        tools
    }

    pub(crate) fn paint(&self, ui: &Ui, data: Data<'_>, status: Option<(&str, Color32)>) {
        let p = theme::palette(ui.ctx());
        let muted = p.muted_foreground;
        let cell = |area: Rect, text: &str, color: Color32| {
            controls::text(
                ui,
                area.left_center(),
                area.width(),
                text,
                theme::sans(12.),
                color,
            );
        };
        controls::text(
            ui,
            self.number.left_center(),
            self.number.width(),
            &format!("#{}", data.number),
            theme::mono(12.),
            muted,
        );
        let title =
            self.title.left_center() - vec2(0., if data.detail.is_empty() { 0. } else { 8. });
        controls::text(
            ui,
            title,
            self.title.width(),
            data.title,
            theme::sans(13.),
            p.foreground,
        );
        if !data.detail.is_empty() {
            controls::text(
                ui,
                title + vec2(0., 17.),
                self.title.width(),
                data.detail,
                theme::sans(11.5),
                muted,
            );
        }
        cell(self.author, data.author, muted);
        cell(
            self.updated,
            data.updated.get(..10).unwrap_or(data.updated),
            muted,
        );
        if let Some((label, ink)) = status {
            cell(self.status, label, ink);
        }
    }
}

/// Tells a screen reader once that the list is being read, and then once what came of it: how
/// many there are, or nothing if that failed.
pub(crate) fn say(ui: &Ui, pulls: bool, loading: bool, found: Option<usize>) {
    let what = if pulls { "pull requests" } else { "issues" };
    let end = match found {
        Some(1) if pulls => "1 pull request".to_owned(),
        Some(1) => "1 issue".to_owned(),
        Some(0) => format!("No {what}"),
        Some(count) => format!("{count} {what}"),
        None => format!("The {what} could not be loaded"),
    };
    let wait = format!("Loading {what}");
    controls::say_loading(ui, ui.id().with("list"), loading.then_some(&wait), &end);
}

/// Static placeholders avoid a continuous animation when a network is slow.
pub(crate) fn loading(ui: &mut Ui, pulls: bool) {
    let p = theme::palette(ui.ctx());
    ui.add_space(8.);
    ui.horizontal(|ui| {
        ui.add_space(12.);
        ui.add(crate::motion::Spinner::new().size(14.));
        ui.weak(if pulls {
            "Loading pull requests…"
        } else {
            "Loading issues…"
        });
    });
    let count = ((ui.available_height() / 48.).floor() as usize).min(10);
    for i in 0..count {
        let (row, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 42.), egui::Sense::hover());
        let left = row.left() + 18.;
        let y = row.center().y;
        let width = (row.width() - 36.).max(0.);
        let size = [0.45, 0.32, 0.52, 0.37][i % 4];
        for (start, portion) in [(0., 0.08), (0.11, size), (0.74, 0.11), (0.9, 0.1)] {
            ui.painter().rect_filled(
                Rect::from_min_size(
                    pos2(left + width * start, y - 5.),
                    vec2(width * portion, 10.),
                ),
                4,
                p.wash(0.08),
            );
        }
        ui.painter()
            .hline(row.x_range(), row.bottom(), p.hairline());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sorting_keeps_provider_indices_and_resets_on_the_third_click() {
        let list = crate::issues::parse(&[
            serde_json::json!({"number":8,"title":"Beta"}),
            serde_json::json!({"number":4,"title":"alpha"}),
        ]);
        let mut order = Order::default();
        for expected in [1, 0, 0] {
            order.toggle(Key::Title);
            let mut rows: Vec<_> = list.iter().enumerate().collect();
            order.arrange(&mut rows);
            assert_eq!(rows[0].0, expected);
        }
        assert_eq!(order.key, None);
        for width in [680., 740., 900., 1490.] {
            let c = columns(Rect::from_min_size(pos2(0., 0.), vec2(width, 48.)));
            assert!(c.title.width() >= 150.);
            let cells = [c.number, c.title, c.author, c.updated, c.status, c.action];
            assert!(
                cells
                    .windows(2)
                    .all(|pair| pair[0].right() < pair[1].left())
            );
        }
    }
}

#[cfg(test)]
mod rendered {
    use super::*;
    use crate::controls::spoken::tests::heard;
    use crate::issues::{Issues, Job, workspaces::Links};
    use egui_kittest::{Harness, kittest::Queryable};
    use std::{io, path::Path, sync::mpsc};

    #[test]
    fn a_quiet_refresh_preserves_sorted_visible_issues_and_cannot_retarget_an_open_row() {
        let (tx, rx) = mpsc::channel();
        let list = Issues {
            rows: crate::issues::parse(&[
                serde_json::json!({"number":3,"title":"Zebra"}),
                serde_json::json!({"number":4,"title":"Alpha"}),
            ]),
            ..Default::default()
        };
        let mut h = Harness::builder()
            .with_size(vec2(960., 640.))
            .build_ui_state(
                |ui, issues: &mut Issues| {
                    let _ = issues.show_list(ui, Path::new("offline"), &mut Links::default());
                },
                list,
            );
        h.run_steps(3);
        h.get_by_label("Sort page by Title").click();
        h.run_steps(3);
        assert!(h.get_by_label("#4 Alpha").rect().top() < h.get_by_label("#3 Zebra").rect().top());
        let job = Job::start(&h.ctx, move || {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(10));
            Err(io::Error::other("delayed response"))
        });
        h.state_mut().pending = Some(job);
        h.state_mut().quiet = true;
        h.run_steps(3);
        assert!(h.query_by_label("Loading issues…").is_none());
        h.get_by_label("#4 Alpha").click();
        h.run_steps(3);
        let _ = tx.send(());
        assert!(h.state().pending.is_none());
        let detail = h.state().open.as_ref().unwrap();
        assert_eq!(h.state().rows[detail.at].number, 4);
        assert!(h.state().error.is_none());
    }

    #[test]
    fn initial_load_has_a_readable_placeholder_for_either_list() {
        for pulls in [false, true] {
            let mut h = Harness::builder()
                .with_size(vec2(670., 360.))
                .build_ui(move |ui| loading(ui, pulls));
            h.run_steps(2);
            h.get_by_label(if pulls {
                "Loading pull requests…"
            } else {
                "Loading issues…"
            });
        }
    }

    #[test]
    fn a_load_and_its_end_are_said_once_and_a_quiet_refresh_is_not() {
        let mut h = Harness::builder()
            .with_size(vec2(960., 640.))
            .build_ui_state(
                |ui, issues: &mut Issues| {
                    let _ = issues.show_list(ui, Path::new("offline"), &mut Links::default());
                },
                Issues::default(),
            );
        let mut load = |quiet: bool, failed: bool| {
            let (tx, rx) = mpsc::channel::<()>();
            let job = Job::start(&h.ctx, move || {
                let _ = rx.recv_timeout(std::time::Duration::from_secs(10));
                Err(io::Error::other("no answer"))
            });
            let issues = h.state_mut();
            (issues.pending, issues.quiet) = (Some(job), quiet);
            let mut said = heard(&mut h, 12);
            let issues = h.state_mut();
            issues.pending = None;
            issues.error = failed.then(|| io::Error::other("no answer"));
            let one = [serde_json::json!({"number":3,"title":"Zebra"})];
            issues.rows = crate::issues::parse(if failed { &[] } else { &one });
            drop(tx);
            said.extend(heard(&mut h, 12));
            said
        };
        assert_eq!(load(false, false), ["Loading issues", "1 issue"]);
        assert_eq!(load(true, false), [""; 0]);
        let failed = "The issues could not be loaded";
        assert_eq!(load(false, true), ["Loading issues", failed]);
    }
}
