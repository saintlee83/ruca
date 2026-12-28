//! Shared presentation for issue trackers. The list and board use the same page of results.
mod status;
use super::linear::edit;
use super::{Job, RowFill, Start, controls, theme};
use eframe::egui::{self, Margin, RichText, Ui, pos2};
use jiff::civil::Date;
use std::time::Duration;
use std::{io, path::Path};

#[derive(Clone, Debug)]
pub(super) struct Card {
    pub id: String,
    pub key: String,
    pub title: String,
    pub assignee: String,
    pub status: String,
    pub finished: bool,
    pub due: Option<Date>,
    pub url: Option<String>,
}

impl Card {
    fn matches(&self, filter: &str) -> bool {
        filter.is_empty()
            || [&self.key, &self.title, &self.assignee, &self.status]
                .iter()
                .any(|text| text.to_lowercase().contains(filter))
    }

    fn due_label(&self, today: Date) -> Option<(String, bool)> {
        let due = self.due?;
        let overdue = !self.finished && due < today;
        let date = due.strftime(if due.year() == today.year() {
            "%b %-d"
        } else {
            "%b %-d, %Y"
        });
        let label = if overdue {
            format!("Overdue · {date}")
        } else {
            format!("Due {date}")
        };
        Some((label, overdue))
    }

    pub fn facts(&self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.weak(&self.status);
            ui.weak("·");
            ui.weak(&self.assignee);
            if let Some((due, late)) = self.due_label(jiff::Zoned::now().date()) {
                let p = theme::palette(ui.ctx());
                ui.colored_label(
                    if late {
                        p.destructive
                    } else {
                        p.muted_foreground
                    },
                    due,
                );
            }
        });
    }

    fn draw(&self, ui: &mut Ui, today: Date, board: bool) -> bool {
        let p = theme::palette(ui.ctx());
        let due = self.due_label(today);
        let title = format!("{}  {}", self.key, self.title);
        let label = format!(
            "{title} · {} · {}{}",
            self.status,
            self.assignee,
            due.as_ref()
                .map(|(text, _)| format!(" · {text}"))
                .unwrap_or_default()
        );
        let height = if board { 86.0 } else { 54.0 };
        let (rect, response) = controls::row(
            ui,
            height,
            false,
            true,
            RowFill {
                hover: p.hover(p.background),
                current: p.accent,
            },
            &label,
        );
        let left = rect.left() + 10.0;
        let width = (rect.width() - 20.0).max(0.0);
        let y = rect.top();
        let meta = if board {
            self.assignee.clone()
        } else {
            format!("{}  ·  {}", self.status, self.assignee)
        };
        let right = if let Some((text, late)) = due {
            let galley = controls::truncated(
                ui,
                &text,
                theme::sans(11.5),
                if late {
                    p.destructive
                } else {
                    p.muted_foreground
                },
                width * 0.74,
            );
            let x = rect.right() - 10.0 - galley.size().x;
            ui.painter().galley(
                pos2(x, rect.bottom() - 17.0 - galley.size().y * 0.5),
                galley,
                p.muted_foreground,
            );
            x - 6.0
        } else {
            rect.right() - 10.0
        };
        if board {
            controls::text(
                ui,
                pos2(left, y + 15.0),
                width,
                &self.key,
                theme::mono(11.0),
                p.muted_foreground,
            );
            controls::text(
                ui,
                pos2(left, y + 40.0),
                width,
                &self.title,
                theme::sans(13.0),
                p.foreground,
            );
        } else {
            controls::text(
                ui,
                pos2(left, y + 16.0),
                width,
                &title,
                theme::sans(13.0),
                p.foreground,
            );
        }
        controls::text(
            ui,
            pos2(left, rect.bottom() - 17.0),
            (right - left).max(0.0),
            &meta,
            theme::sans(11.5),
            p.muted_foreground,
        );
        response.on_hover_text(label).clicked()
    }
}

#[derive(Default)]
pub(super) struct Layout {
    board: bool,
    filter: String,
}

impl Layout {
    pub fn picker(&mut self, ui: &mut Ui) {
        if let Some(board) =
            controls::segmented(ui, self.board, &[(false, "List"), (true, "Board")])
        {
            self.board = board;
        }
    }

    pub fn filter(&mut self, ui: &mut Ui) {
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .hint_text("Filter this page")
                .desired_width((ui.available_width() - 210.0).clamp(48.0, 240.0)),
        );
        crate::find::page_field(&field, &self.filter);
    }

    pub fn show(&self, ui: &mut Ui, rows: &[Card]) -> Option<usize> {
        let wanted = self.filter.trim().to_lowercase();
        let shown: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, c)| c.matches(&wanted))
            .collect();
        if shown.is_empty() {
            controls::empty_state(
                ui,
                if rows.is_empty() {
                    "No issues."
                } else {
                    "No matches on this page."
                },
            );
            return None;
        }
        if shown.iter().any(|(_, c)| c.due.is_some()) {
            ui.ctx().request_repaint_after(Duration::from_secs(60));
        }
        let today = jiff::Zoned::now().date();
        let mut selected = None;
        if !self.board {
            egui::ScrollArea::vertical().id_salt("list").show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        for (at, card) in shown {
                            if card.draw(ui, today, false) {
                                selected = Some(at);
                            }
                        }
                    });
            });
            return selected;
        }
        let mut columns: Vec<(&str, Vec<(usize, &Card)>)> = Vec::new();
        for (at, card) in shown {
            if let Some((_, items)) = columns.iter_mut().find(|(name, _)| *name == card.status) {
                items.push((at, card));
            } else {
                columns.push((&card.status, vec![(at, card)]));
            }
        }
        let p = theme::palette(ui.ctx());
        egui::ScrollArea::both().id_salt("board").show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (name, items) in columns {
                    egui::Frame::new()
                        .fill(p.card)
                        .corner_radius(8)
                        .inner_margin(8)
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(254.0);
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::Label::new(RichText::new(name).strong()).truncate(),
                                    )
                                    .on_hover_text(name);
                                    ui.weak(items.len().to_string());
                                });
                                ui.add_space(4.0);
                                for (at, card) in items {
                                    let inner = egui::Frame::new()
                                        .fill(p.background)
                                        .corner_radius(6)
                                        .show(ui, |ui| card.draw(ui, today, true));
                                    if inner.inner {
                                        selected = Some(at);
                                    }
                                }
                            });
                        });
                }
            });
        });
        selected
    }
}

pub(super) struct Page {
    pub cards: Vec<Card>,
    pub next: Option<String>,
}

pub(super) struct Detail {
    pub card: Card,
    pub description: String,
    pub comments: Vec<(String, String)>,
    pub more_comments: bool,
    /// What Linear had when the page was read, for its edits.
    pub linear: Option<edit::Shown>,
}

impl Card {
    pub(super) fn start(&self, provider: &str, description: &str) -> Start {
        let mut branch = String::new();
        if provider == super::Source::Jira.name() && self.key.is_ascii() && self.key.len() <= 141 {
            // The Jira reader already validated the project key and issue
            // number. A legal underscore is part of the issue identifier.
            branch = self.key.to_ascii_lowercase();
        } else {
            for word in self
                .key
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .filter(|s| !s.is_empty())
            {
                if !branch.is_empty() {
                    branch.push('-');
                }
                branch.push_str(&word.to_ascii_lowercase());
            }
            branch.truncate(48);
        }
        let mut prompt = format!(
            "Work on {provider} issue {}: {}\n\n{}",
            self.key, self.title, description
        );
        prompt.truncate(prompt.floor_char_boundary(super::PROMPT_LIMIT));
        Start {
            branch,
            prompt,
            task: super::workspaces::Task::linked(self.url.as_deref()),
        }
    }
}

pub(super) fn text(v: &serde_json::Value) -> &str {
    v.as_str().unwrap_or_default().trim()
}

pub(super) fn field(v: &serde_json::Value) -> io::Result<String> {
    let s = text(v);
    if s.is_empty() {
        return Err(io::Error::other("The issue is missing its identifier."));
    }
    Ok(s.to_owned())
}

pub(super) fn link(s: &str) -> Option<String> {
    url::Url::parse(s)
        .ok()
        .filter(|url| {
            url.scheme() == "https"
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        })
        .map(String::from)
}

#[derive(Default)]
pub(super) struct Pages {
    pub layout: Layout,
    cursors: Vec<String>,
    page: Option<io::Result<Page>>,
    pending: Option<Job<Page>>,
    selected: Option<String>,
    detail: Option<io::Result<Detail>>,
    reading: Option<Job<Detail>>,
    editor: status::Editor,
    /// The issue is read again while what was read before stays on screen.
    stale: bool,
    unread: Option<io::Error>,
    edit: edit::Shared,
}

impl Pages {
    pub(super) fn palette_rows(&self) -> &[Card] {
        if self.pending.is_some() {
            return &[];
        }
        self.page
            .as_ref()
            .and_then(|p| p.as_ref().ok())
            .map_or(&[], |p| p.cards.as_slice())
    }

    #[cfg(test)]
    pub(super) fn set_page(&mut self, page: Page) {
        self.page = Some(Ok(page));
    }

    pub(super) fn jump_to(&mut self, id: &str) -> bool {
        if self.saving() || !self.palette_rows().iter().any(|card| card.id == id) {
            return false;
        }
        if self.selected.as_deref() != Some(id) {
            self.back();
            self.selected = Some(id.into());
        }
        true
    }

    pub fn busy(&self) -> bool {
        // One that is stale is read again in the next frame.
        self.pending.is_some() || self.reading.is_some() || self.stale || self.saving()
    }

    fn saving(&self) -> bool {
        self.editor.saving() || self.edit.lock().unwrap().sending()
    }

    pub fn reading(&self) -> bool {
        self.selected.is_some()
    }

    pub fn reset(&mut self) {
        let board = self.layout.board;
        *self = Self::default();
        self.layout.board = board;
    }

    /// Reload the list from its first page, keeping an open issue and any status being saved.
    pub fn restart(&mut self) {
        self.layout.filter.clear();
        self.cursors.clear();
        self.page = None;
        self.pending = None;
    }

    pub fn refresh(&mut self) {
        if self.saving() {
            return;
        }
        self.editor = Default::default();
        if self.reading() {
            self.stale = true;
        } else {
            self.page = None;
        }
    }

    fn back(&mut self) {
        self.editor = Default::default();
        self.detail = None;
        self.selected = None;
        self.reading = None;
        self.stale = false;
        self.unread = None;
        self.edit = Default::default();
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        markdown: &mut egui_commonmark::CommonMarkCache,
        provider: &'static str,
        fetch: impl FnOnce(&Path, Option<&str>) -> io::Result<Page> + Send + 'static,
        get: fn(&Path, &str) -> io::Result<Detail>,
    ) -> (Option<Start>, Option<String>) {
        if let Some(id) = &self.selected {
            if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
                self.reading = None;
                let result = result.and_then(|entry| {
                    if entry.card.id == *id {
                        Ok(entry)
                    } else {
                        Err(io::Error::other("The issue changed. Refresh the list."))
                    }
                });
                match result {
                    Err(error) if matches!(self.detail, Some(Ok(_))) => self.unread = Some(error),
                    result => {
                        self.unread = None;
                        self.detail = Some(result);
                    }
                }
            }
            if (self.detail.is_none() || self.stale) && self.reading.is_none() {
                self.stale = false;
                let id = id.clone();
                let path = path.to_owned();
                self.reading = Some(Job::start(ui.ctx(), move || get(&path, &id)));
            }
            return self.show_detail(ui, path, markdown, provider);
        }
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            self.page = Some(result.and_then(|p| {
                if p.next
                    .as_ref()
                    .is_some_and(|n| n.is_empty() || self.cursors.contains(n))
                {
                    return Err(io::Error::other(
                        "The service returned a repeated or empty page token.",
                    ));
                }
                Ok(p)
            }));
        }
        if self.page.is_none() && self.pending.is_none() {
            let path = path.to_owned();
            let cursor = self.cursors.last().cloned();
            self.pending = Some(Job::start(ui.ctx(), move || {
                fetch(&path, cursor.as_deref())
            }));
        }
        let next = self
            .page
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(|p| p.next.clone());
        let p = theme::palette(ui.ctx());
        controls::toolbar(ui, p.card, |ui| {
            self.layout.filter(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if controls::ghost_button(ui, next.is_some(), "Next").clicked()
                    && let Some(token) = next
                {
                    self.cursors.push(token);
                    self.page = None;
                }
                ui.label(format!("Page {}", self.cursors.len() + 1));
                if controls::ghost_button(ui, !self.cursors.is_empty(), "Previous").clicked() {
                    self.cursors.pop();
                    self.pending = None;
                    self.page = None;
                }
            });
        });
        match &self.page {
            None => {
                controls::empty_state(ui, "Loading issues…");
                if self.pending.is_none() {
                    ui.ctx().request_repaint();
                }
            }
            Some(Err(e)) => {
                if read_error(ui, e) {
                    self.page = None;
                    ui.ctx().request_repaint();
                }
            }
            Some(Ok(page)) => {
                if let Some(at) = ui
                    .push_id((provider, path, self.cursors.len()), |ui| {
                        self.layout.show(ui, &page.cards)
                    })
                    .inner
                {
                    self.selected = Some(page.cards[at].id.clone());
                    ui.ctx().request_repaint();
                }
            }
        }
        (None, None)
    }

    fn show_detail(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        markdown: &mut egui_commonmark::CommonMarkCache,
        provider: &'static str,
    ) -> (Option<Start>, Option<String>) {
        let mut start = None;
        let mut page = None;
        if let Some(id) = &self.selected {
            self.edit = edit::shared(ui.ctx(), path, id);
        }
        if self.edit.lock().unwrap().poll(ui.ctx()) {
            self.stale = true;
            self.page = None;
        }
        let saving = self.saving();
        let back = controls::toolbar_rows(ui, theme::palette(ui.ctx()).card, |ui| {
            let back = controls::ghost_button(ui, !saving, "Back").clicked();
            if let Some(Ok(entry)) = &self.detail {
                ui.label(&entry.card.key);
                if let Some(url) = &entry.card.url
                    && controls::ghost_button(ui, true, &format!("Open in {provider}")).clicked()
                {
                    page = Some(url.clone());
                }
                if controls::primary_button(ui, true, "Start workspace").clicked() {
                    start = Some(entry.card.start(provider, &entry.description));
                }
            }
            back
        });
        if back {
            self.back();
            return (None, None);
        }
        if let Some(error) = &self.unread
            && read_error(ui, error)
        {
            self.unread = None;
            self.stale = true;
            ui.ctx().request_repaint();
        }
        let mut reload = false;
        let busy = self.reading.is_some() || self.stale;
        let mut edit = self.edit.lock().unwrap();
        match &self.detail {
            None => controls::empty_state(ui, "Loading issue…"),
            Some(Err(error)) => {
                if read_error(ui, error) {
                    self.detail = None;
                    ui.ctx().request_repaint();
                }
            }
            Some(Ok(entry)) => {
                egui::ScrollArea::vertical()
                    .id_salt((provider, &entry.card.id))
                    .show(ui, |ui| {
                        controls::column(ui, 820.0, |ui| {
                            ui.add_space(16.0);
                            match &entry.linear {
                                Some(shown) => edit.title(ui, path, shown, busy),
                                None => {
                                    ui.heading(&entry.card.title);
                                }
                            }
                            entry.card.facts(ui);
                            if let Some(shown) = &entry.linear {
                                edit.properties(ui, path, shown, busy);
                            }
                            reload=self.editor.show(ui,path,provider,&entry.card);
                            ui.separator();
                            let editing = entry
                                .linear
                                .as_ref()
                                .is_some_and(|shown| edit.description(ui, path, shown, markdown, busy));
                            let mut render = |ui:&mut Ui, body:&str| {
                                if provider == "Jira" {
                                    // Jira sends structured documents or plain text, not Markdown.
                                    ui.label(body);
                                } else {
                                    crate::markdown::text(ui, markdown, body);
                                }
                            };
                            if editing {
                                // The editor stands in for the text.
                            } else if entry.description.is_empty() {
                                ui.weak("No description.");
                            } else {
                                render(ui, &entry.description);
                            }
                            if entry.more_comments {
                                ui.separator();
                                ui.weak(format!("More comments are available. Open in {provider} for the full discussion."));
                            }
                            for (at, (author, body)) in entry.comments.iter().enumerate() {
                                ui.separator();
                                ui.strong(author);
                                ui.push_id(at, |ui| render(ui, body));
                            }
                            if let Some(shown) = &entry.linear {
                                edit.comment(ui, path, shown, markdown, busy);
                            }
                        });
                    });
            }
        }
        if reload {
            self.detail = None;
            self.page = None;
            ui.ctx().request_repaint();
        }
        (start, page)
    }
}

pub(super) fn read_error(ui: &mut Ui, error: &io::Error) -> bool {
    egui::Frame::new()
        .inner_margin(12)
        .show(ui, |ui| {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error.to_string());
            controls::ghost_button(ui, true, "Retry").clicked()
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overdue_uses_calendar_days_and_excludes_closed_work() {
        let date = |s: &str| s.parse::<Date>().unwrap();
        let mut card = Card {
            id: "u".into(),
            key: "DEV-8".into(),
            title: "Search".into(),
            assignee: "Ada".into(),
            status: "In progress".into(),
            finished: false,
            due: Some(date("2026-12-16")),
            url: None,
        };
        assert_eq!(
            card.due_label(date("2026-12-16")),
            Some(("Due Dec 16".into(), false))
        );
        assert_eq!(
            card.due_label(date("2026-12-17")),
            Some(("Overdue · Dec 16".into(), true))
        );
        card.finished = true;
        assert_eq!(
            card.due_label(date("2027-01-01")),
            Some(("Due Dec 16, 2026".into(), false))
        );
        assert!(card.matches("dev-8") && card.matches("ada") && !card.matches("unknown"));
    }
}

#[cfg(test)]
mod interactions {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    fn demo(n: u8) -> Card {
        Card {
            id: n.to_string(),
            key: format!("DOC-{n}"),
            title: format!("Guide {n}"),
            status: if n == 1 { "To do" } else { "In progress" }.to_owned(),
            assignee: "Ada".into(),
            due: None,
            finished: false,
            url: None,
        }
    }

    #[test]
    fn jira_suggestion_keeps_the_project_identifier_and_complete_issue_number() {
        let mut issue = demo(8);
        issue.key = "DEV_12-456".into();
        let jira = issue.start("Jira", "Details");
        assert_eq!(jira.branch, "dev_12-456");
        assert!(jira.prompt.contains("DEV_12-456"));
        assert_eq!(issue.start("Linear", "Details").branch, "dev-12-456");
        issue.key = format!("{}-1234", "A".repeat(60));
        assert_eq!(
            issue.start("Jira", "Details").branch,
            issue.key.to_lowercase()
        );
    }

    fn details(_: &Path, id: &str) -> io::Result<Detail> {
        Ok(Detail {
            card: demo(id.parse().unwrap()),
            description: "Issue text".into(),
            comments: vec![("Reviewer".into(), "Thank you".into())],
            more_comments: true,
            linear: None,
        })
    }

    fn wait(h: &mut Harness<'_, Pages>, label: &str) {
        for _ in 0..12_000 {
            h.run_steps(2);
            if h.query_by_label(label).is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        h.get_by_label(label);
    }

    #[test]
    fn list_and_board_follow_the_same_page_and_open_the_correct_record() {
        let mut markdown = egui_commonmark::CommonMarkCache::default();
        let mut h = Harness::builder()
            .with_size(egui::vec2(900.0, 530.0))
            .build_ui_state(
                move |ui, pages: &mut Pages| {
                    controls::toolbar(ui, theme::palette(ui.ctx()).card, |ui| {
                        pages.layout.picker(ui)
                    });
                    pages.show(
                        ui,
                        Path::new("/fake"),
                        &mut markdown,
                        "Linear",
                        |_, after| {
                            Ok(match after {
                                None => Page {
                                    cards: vec![demo(1), demo(2)],
                                    next: Some("cursor".into()),
                                },
                                Some("cursor") => Page {
                                    cards: vec![demo(3)],
                                    next: None,
                                },
                                _ => panic!("unexpected cursor"),
                            })
                        },
                        details,
                    );
                },
                Pages::default(),
            );
        let label = "DOC-2  Guide 2 · In progress · Ada";
        wait(&mut h, label);
        h.get_by_label("Board").click();
        wait(&mut h, "To do");
        h.get_by_label(label).click();
        wait(&mut h, "Reviewer");
        h.get_by_label("DOC-2");
        h.get_by_label("More comments are available. Open in Linear for the full discussion.");
        // With a long key and a link, on the narrowest page of the smallest window at 200 %.
        if let Some(Ok(entry)) = &mut h.state_mut().detail {
            entry.card.key = "CUSTOMERS-12345".into();
            entry.card.url = Some("https://linear.app/team/issue/CUSTOMERS-12345".into());
        }
        crate::configure_style(&h.ctx);
        h.set_size(egui::vec2(340.0, 530.0));
        h.run_steps(3);
        crate::narrow_tests::apart(&h, egui::Rect::EVERYTHING, "the bar of an issue");
        h.get_by_label("Start workspace");
        h.get_by_label("Back").click();
        wait(&mut h, label);
        h.get_by_label("Next").click();
        wait(&mut h, "DOC-3  Guide 3 · In progress · Ada");
        assert!(h.query_by_label(label).is_none());
        h.get_by_label("Previous").click();
        wait(&mut h, label);
        assert!(h.state().layout.board);
        h.state_mut().reset();
        assert!(h.state().layout.board && h.state().page.is_none());
    }
}
