//! Linear projects and custom views beside the issue list. Read-only: opening one lists its
//! issues, and Linear itself applies a view's filter.
use super::super::board::read_error;
use super::{Detail, Job, Page, Pages, Start, card_page, cursor, detail, field, link, nodes, text};
use crate::{
    controls::{self, RowFill},
    icons::Icon,
    theme,
};
use eframe::egui::{self, Align, Color32, Layout, Margin, Rect, Ui, pos2, vec2};
use ruca_workspace::linear::{Linear, ViewModel};
use serde_json::Value;
use std::{io, path::Path};

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(super) enum Source {
    Projects,
    Views,
    /// The projects of a project view.
    ViewProjects(String),
}

impl Source {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Views => "Views",
            Self::Projects | Self::ViewProjects(_) => "Projects",
        }
    }

    /// Orca's columns after the name, with their widths.
    fn columns(&self) -> &'static [(&'static str, f32)] {
        match self {
            Self::Views => &[
                ("Model", 90.0),
                ("Visibility", 100.0),
                ("Owner", 130.0),
                ("Updated", 110.0),
            ],
            Self::Projects | Self::ViewProjects(_) => &[
                ("Status", 110.0),
                ("Health", 90.0),
                ("Priority", 90.0),
                ("Lead", 120.0),
                ("Target", 110.0),
                ("Issues", 60.0),
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Project,
    IssueView,
    ProjectView,
}

#[derive(Clone, Debug)]
struct Row {
    kind: Kind,
    id: String,
    name: String,
    detail: String,
    color: Option<Color32>,
    cells: Vec<String>,
    url: Option<String>,
}

struct Rows {
    rows: Vec<Row>,
    next: Option<String>,
}

fn or(value: &Value, fallback: &str) -> String {
    let value = text(value);
    if value.is_empty() { fallback } else { value }.to_owned()
}

/// A calendar day as sent, or the local day of a timestamp.
fn day(value: &Value, fallback: &str) -> String {
    let value = text(value);
    let date = if value.len() == 10 {
        value.parse::<jiff::civil::Date>().ok()
    } else {
        value
            .parse::<jiff::Timestamp>()
            .ok()
            .map(|t| t.to_zoned(jiff::tz::TimeZone::system()).date())
    };
    match date {
        Some(date) => date.strftime("%b %-d, %Y").to_string(),
        None if value.is_empty() => fallback.to_owned(),
        None => value.to_owned(),
    }
}

fn id(v: &Value) -> io::Result<String> {
    field(&v["id"])
        .map_err(|_| io::Error::other("Linear returned a project or view without its identifier."))
}

fn project(v: &Value) -> io::Result<Row> {
    let labels: Vec<_> = nodes(&v["labels"])
        .unwrap_or_default()
        .iter()
        .map(|label| text(&label["name"]))
        .collect();
    // As in Orca: the latest issue count, else the scope, else the progress.
    let count = v["issueCountHistory"]
        .as_array()
        .and_then(|history| history.iter().rev().find_map(Value::as_f64))
        .or_else(|| v["scope"].as_f64());
    let issues = match (count, v["progress"].as_f64()) {
        (Some(count), _) => count.to_string(),
        (None, Some(progress)) => format!("{:.0}%", progress * 100.0),
        (None, None) => "-".into(),
    };
    Ok(Row {
        kind: Kind::Project,
        id: id(v)?,
        name: or(&v["name"], "Untitled"),
        detail: labels.join(" · "),
        color: Color32::from_hex(text(&v["color"])).ok(),
        cells: vec![
            or(&v["status"]["name"], "Backlog"),
            or(&v["health"], "None"),
            or(&v["priorityLabel"], "None"),
            or(&v["lead"]["displayName"], "Unassigned"),
            day(&v["targetDate"], "None"),
            issues,
        ],
        url: link(text(&v["url"])),
    })
}

fn view(v: &Value) -> io::Result<Row> {
    let model = text(&v["modelName"]);
    let kind = match model {
        "Issue" => Kind::IssueView,
        "Project" => Kind::ProjectView,
        _ => return Err(io::Error::other("Linear returned an unknown kind of view.")),
    };
    let owner = or(&v["creator"]["displayName"], "Unknown");
    let (workspace, slug) = (text(&v["organization"]["urlKey"]), text(&v["slugId"]));
    Ok(Row {
        kind,
        id: id(v)?,
        name: or(&v["name"], "Untitled"),
        detail: text(&v["description"]).to_owned(),
        color: None,
        cells: vec![
            model.to_owned(),
            if v["shared"] == true {
                "Shared"
            } else {
                "Private"
            }
            .to_owned(),
            or(&v["owner"]["displayName"], &owner),
            day(&v["updatedAt"], "Unknown"),
        ],
        url: if workspace.is_empty() || slug.is_empty() {
            None
        } else {
            link(&format!("https://linear.app/{workspace}/view/{slug}"))
        },
    })
}

fn rows(list: &Value, row: fn(&Value) -> io::Result<Row>) -> io::Result<Rows> {
    Ok(Rows {
        rows: nodes(list)?.iter().map(row).collect::<io::Result<_>>()?,
        next: cursor(list)?,
    })
}

/// Say what became of a project or view that was listed but no longer opens.
fn present(result: io::Result<Value>, what: &str) -> io::Result<Value> {
    let state = match &result {
        Ok(list) if !list["archivedAt"].is_null() => "was archived in Linear",
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            "was deleted in Linear, or this account can no longer see it"
        }
        _ => return result,
    };
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("This {what} {state}. Go back and refresh the list."),
    ))
}

/// The path, source, team, search and page cursor.
type ReadList = fn(&Path, &Source, Option<&str>, &str, Option<&str>) -> io::Result<Rows>;

#[derive(Clone, Copy)]
pub(super) struct Reads {
    list: ReadList,
    issues: fn(&Path, Kind, &str, Option<&str>) -> io::Result<Page>,
    detail: fn(&Path, &str) -> io::Result<Detail>,
}

pub(super) const LINEAR: Reads = Reads {
    list: |path, source, team, term, after| {
        let client = Linear::for_path(path)?;
        match source {
            Source::Projects => {
                let term = Some(term).filter(|term| !term.is_empty());
                rows(&client.projects(term, team, 36, after)?, project)
            }
            Source::Views => rows(&client.views(None, team, 36, after)?, view),
            Source::ViewProjects(id) => rows(
                &present(client.view_items(id, ViewModel::Project, 36, after), "view")?,
                project,
            ),
        }
    },
    issues: |path, kind, id, after| {
        let client = Linear::for_path(path)?;
        card_page(&if kind == Kind::Project {
            present(client.project_issues(id, 36, after), "project")?
        } else {
            present(client.view_items(id, ViewModel::Issue, 36, after), "view")?
        })
    },
    detail,
};

enum Contents {
    Issues(Box<Pages>),
    Projects(Box<Browser>),
}

/// One list and the project or view opened from it. Each owns its reads, so leaving it
/// drops a late reply.
#[derive(Default)]
pub(super) struct Browser {
    draft: String,
    term: String,
    cursors: Vec<String>,
    page: Option<io::Result<Rows>>,
    pending: Option<Job<Rows>>,
    open: Option<(Row, Contents)>,
}

impl Browser {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn pages(&mut self) -> Option<&mut Pages> {
        match &mut self.open {
            Some((_, Contents::Issues(pages))) => Some(pages),
            Some((_, Contents::Projects(browser))) => browser.pages(),
            None => None,
        }
    }

    pub fn busy(&self) -> bool {
        match &self.open {
            Some((_, Contents::Issues(pages))) => pages.busy(),
            Some((_, Contents::Projects(browser))) => browser.busy(),
            None => self.pending.is_some(),
        }
    }

    pub fn refresh(&mut self) {
        match &mut self.open {
            Some((_, Contents::Issues(pages))) => pages.refresh(),
            Some((_, Contents::Projects(browser))) => browser.refresh(),
            None => self.page = None,
        }
    }

    /// Reload the list from its first page. An open project or view stays open.
    pub fn restart(&mut self) {
        self.cursors.clear();
        self.page = None;
        self.pending = None;
    }

    pub fn search(&mut self, ui: &mut Ui) {
        // The field, and the two buttons after it.
        controls::row_for(ui, 180.0 + 90.0);
        let field = ui
            .add(
                egui::TextEdit::singleline(&mut self.draft)
                    .hint_text("Search Linear projects...")
                    .desired_width((ui.available_width() - 90.0).clamp(50.0, 240.0)),
            )
            .on_hover_text("Press Enter to search Linear.");
        crate::find::page_field(&field, &self.draft);
        if field.lost_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
            && self.draft.trim() != self.term
        {
            self.term = self.draft.trim().to_owned();
            self.restart();
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        markdown: &mut egui_commonmark::CommonMarkCache,
        source: &Source,
        team: Option<String>,
        reads: Reads,
    ) -> (Option<Start>, Option<String>) {
        let Some((row, contents)) = &mut self.open else {
            return (None, self.show_list(ui, path, source, team, reads));
        };
        // The issue, or the project inside a view, brings its own way back.
        let covered = match contents {
            Contents::Issues(pages) => pages.reading(),
            Contents::Projects(browser) => browser.is_open(),
        };
        let mut back = false;
        let mut url = None;
        if !covered {
            let title = source.title();
            controls::toolbar(ui, theme::palette(ui.ctx()).card, |ui| {
                let label = format!("Back to {}", title.to_lowercase());
                back = controls::small_icon_button(ui, Icon::ChevronLeft, &label).clicked();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if row.url.is_some()
                        && controls::ghost_button(ui, true, "Open in Linear").clicked()
                    {
                        url.clone_from(&row.url);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.weak(format!("Linear / {title}"));
                        ui.add(
                            egui::Label::new(egui::RichText::new(&row.name).strong()).truncate(),
                        );
                    });
                });
            });
        }
        if back {
            self.open = None;
            ui.ctx().request_repaint();
            return (None, None);
        }
        let (kind, id) = (row.kind, row.id.clone());
        let (start, opened) = ui
            .push_id(id.clone(), |ui| match contents {
                Contents::Issues(pages) => pages.show(
                    ui,
                    path,
                    markdown,
                    "Linear",
                    move |path, after| (reads.issues)(path, kind, &id, after),
                    reads.detail,
                ),
                Contents::Projects(browser) => {
                    browser.show(ui, path, markdown, &Source::ViewProjects(id), None, reads)
                }
            })
            .inner;
        (start, url.or(opened))
    }

    fn show_list(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        source: &Source,
        team: Option<String>,
        reads: Reads,
    ) -> Option<String> {
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            self.page = Some(result.and_then(|page| {
                if page.next.as_ref().is_some_and(|n| self.cursors.contains(n)) {
                    return Err(io::Error::other("Linear repeated a page of this list."));
                }
                Ok(page)
            }));
        }
        let scoped = team.is_some();
        if self.page.is_none() && self.pending.is_none() {
            let (path, source, term) = (path.to_owned(), source.clone(), self.term.clone());
            let after = self.cursors.last().cloned();
            self.pending = Some(Job::start(ui.ctx(), move || {
                (reads.list)(&path, &source, team.as_deref(), &term, after.as_deref())
            }));
        }
        let next = match &self.page {
            Some(Ok(page)) => page.next.clone(),
            _ => None,
        };
        if next.is_some() || !self.cursors.is_empty() {
            controls::toolbar(ui, theme::palette(ui.ctx()).card, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if controls::ghost_button(ui, next.is_some(), "Next").clicked() {
                        self.cursors.extend(next);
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
        }
        let views = matches!(source, Source::Views);
        let (mut url, mut chosen) = (None, None);
        match &self.page {
            None => {
                controls::empty_state(
                    ui,
                    if views {
                        "Loading views…"
                    } else {
                        "Loading projects…"
                    },
                );
                if self.pending.is_none() {
                    ui.ctx().request_repaint();
                }
            }
            Some(Err(error)) => {
                if read_error(ui, error) {
                    self.page = None;
                    ui.ctx().request_repaint();
                }
            }
            Some(Ok(page)) if page.rows.is_empty() => controls::empty_state(
                ui,
                match (views, scoped) {
                    (true, true) => "No views found for this team. Choose All teams to see more.",
                    (true, false) => {
                        "No views found. Create or save views in Linear, then refresh."
                    }
                    (false, true) => {
                        "No Linear projects found for this team. Try search or All teams."
                    }
                    (false, false) => "No Linear projects found. Try search or refresh.",
                },
            ),
            Some(Ok(page)) => {
                chosen = ui
                    .push_id(self.cursors.len(), |ui| {
                        table(ui, source, &page.rows, &mut url)
                    })
                    .inner
                    .cloned();
            }
        }
        if let Some(row) = chosen {
            let contents = match row.kind {
                Kind::Project | Kind::IssueView => Contents::Issues(Box::default()),
                Kind::ProjectView => Contents::Projects(Box::default()),
            };
            self.open = Some((row, contents));
            ui.ctx().request_repaint();
        }
        url
    }
}

/// The name takes what the fixed columns and the link leave. Narrow lists put the
/// columns on the second line instead.
fn table<'a>(
    ui: &mut Ui,
    source: &Source,
    rows: &'a [Row],
    url: &mut Option<String>,
) -> Option<&'a Row> {
    const LINK: f32 = 34.0;
    const PAD: f32 = 22.0;
    let columns = source.columns();
    let fixed: f32 = columns.iter().map(|(_, width)| width).sum();
    let wide = ui.available_width() >= fixed + 260.0;
    let p = theme::palette(ui.ctx());
    let cell = |ui: &Ui, rect: Rect, at: usize, text: &str| {
        let left = rect.right() - LINK - columns[at..].iter().map(|(_, w)| w).sum::<f32>();
        controls::text(
            ui,
            pos2(left, rect.center().y),
            columns[at].1 - 10.0,
            text,
            theme::sans(12.0),
            p.muted_foreground,
        );
    };
    if wide {
        let size = vec2(ui.available_width(), 30.0);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let rect = rect.shrink2(vec2(12.0, 0.0));
        let name = source.title().trim_end_matches('s');
        controls::text(
            ui,
            rect.left_center() + vec2(PAD, 0.0),
            120.0,
            name,
            theme::sans(12.0),
            p.muted_foreground,
        );
        for (at, (label, _)) in columns.iter().enumerate() {
            cell(ui, rect, at, label);
        }
        controls::hairline_below(ui, rect);
    }
    let mut chosen = None;
    egui::ScrollArea::vertical()
        .id_salt("collections")
        .auto_shrink(false)
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    for row in rows {
                        let facts = row.cells.join(" · ");
                        let fill = RowFill {
                            hover: p.hover(p.background),
                            current: p.accent,
                        };
                        let label = format!("{} · {facts}", row.name);
                        let (rect, response) = controls::row(ui, 48.0, false, true, fill, &label);
                        if let Some(color) = row.color {
                            let mark = Rect::from_center_size(
                                rect.left_center() + vec2(11.0, 0.0),
                                vec2(9.0, 9.0),
                            );
                            ui.painter().rect_filled(mark, 2, color);
                        }
                        let taken = if wide { fixed + LINK } else { LINK };
                        let width = (rect.width() - PAD - 10.0 - taken).max(0.0);
                        let below = if wide { &row.detail } else { &facts };
                        let name = rect.left_center() + vec2(PAD, 0.0);
                        let shift = if below.is_empty() { 0.0 } else { 9.0 };
                        controls::text(
                            ui,
                            name - vec2(0.0, shift),
                            width,
                            &row.name,
                            theme::sans(13.0),
                            p.foreground,
                        );
                        if !below.is_empty() {
                            controls::text(
                                ui,
                                name + vec2(0.0, 10.0),
                                width,
                                below,
                                theme::sans(11.5),
                                p.muted_foreground,
                            );
                        }
                        if wide {
                            for (at, value) in row.cells.iter().enumerate() {
                                cell(ui, rect, at, value);
                            }
                        }
                        if row.url.is_some() {
                            let spot = Rect::from_center_size(
                                rect.right_center() - vec2(LINK / 2.0, 0.0),
                                vec2(20.0, 20.0),
                            );
                            let mut spot = ui.new_child(egui::UiBuilder::new().max_rect(spot));
                            let label = format!("Open {} in Linear", row.name);
                            if controls::small_icon_button(&mut spot, Icon::ExternalLink, &label)
                                .clicked()
                            {
                                url.clone_from(&row.url);
                            }
                        }
                        if response.on_hover_text(label).clicked() {
                            chosen = Some(row);
                        }
                    }
                });
        });
    chosen
}
