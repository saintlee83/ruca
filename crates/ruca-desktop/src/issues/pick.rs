//! Finds a GitLab, Linear or Jira item inside New workspace and Workspace details, with the readers
//! and prefill of Tasks.
use super::{Job, RowFill, Source, Start, board::Card, controls, gitlab, jira, linear, theme};
use eframe::egui::{self, Ui, pos2};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

const SEARCH_DELAY: Duration = Duration::from_millis(200);

#[derive(Clone)]
pub(crate) enum Next {
    Ready(Start),
    /// A Linear or Jira list has no descriptions: the issue is read once it is chosen.
    Read(String),
}

pub(crate) struct Hit {
    pub label: String,
    pub detail: String,
    pub next: Next,
}

impl From<Card> for Hit {
    fn from(card: Card) -> Self {
        Self {
            label: format!("{} {}", card.key, card.title),
            detail: format!("{} · {}", card.status, card.assignee),
            next: Next::Read(card.id),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Reader {
    pub(crate) find: fn(Source, &Path, &str, &str) -> io::Result<Vec<Hit>>,
    pub(crate) start: fn(Source, &Path, &str) -> io::Result<Start>,
}

impl Default for Reader {
    fn default() -> Self {
        Self { find, start }
    }
}

fn find(source: Source, path: &Path, state: &str, query: &str) -> io::Result<Vec<Hit>> {
    let cards = match source {
        Source::GitLab => return gitlab::find(path, state, query),
        Source::Linear => linear::find(path, query)?,
        Source::Jira => jira::find(path, query)?,
        Source::GitHub => return Err(io::Error::other("Load a GitHub item by its number.")),
    };
    Ok(cards.into_iter().map(Hit::from).collect())
}

fn start(source: Source, path: &Path, id: &str) -> io::Result<Start> {
    let read = if source == Source::Jira {
        jira::detail
    } else {
        linear::issue
    };
    let issue = read(path, id)?;
    if issue.card.id != id {
        return Err(io::Error::other("The issue changed. Search for it again."));
    }
    Ok(issue.card.start(source.name(), &issue.description))
}

fn setup(source: Source, error: &io::Error) -> Option<String> {
    if source == Source::GitLab {
        return Some(gitlab::SETUP.to_owned());
    }
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidInput
    )
    .then(|| {
        format!(
            "Settings › Integrations shows what {} needs.",
            source.name()
        )
    })
}

#[derive(Default)]
pub(crate) struct Finder {
    pub(crate) reader: Reader,
    state: usize,
    due: Option<Instant>,
    searching: Option<Job<Vec<Hit>>>,
    found: Option<io::Result<Vec<Hit>>>,
    chosen: Option<usize>,
}

impl Finder {
    pub(crate) fn new(reader: Reader) -> Self {
        Self {
            reader,
            ..Default::default()
        }
    }

    /// Whether the search ended without an item.
    pub(crate) fn failed(&self) -> bool {
        self.found
            .as_ref()
            .is_some_and(|found| found.as_ref().map_or(true, Vec::is_empty))
    }

    /// Whether the search changed, which retires the item chosen before, and an item just chosen.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        source: Source,
        path: &Path,
        query: &mut String,
        focus: bool,
    ) -> (bool, Option<(String, Next)>) {
        let mut changed = false;
        if source == Source::GitLab {
            let states: Vec<_> = gitlab::STATES
                .iter()
                .enumerate()
                .map(|(at, (name, _))| (at, *name))
                .collect();
            if let Some(state) = controls::segmented(ui, self.state, &states) {
                self.state = state;
                changed = true;
            }
        }
        let (label, hint) = match source {
            Source::GitLab => (
                "Search GitLab MRs and issues",
                "Start typing to search GitLab MRs and issues.",
            ),
            Source::Jira => (
                "Search Jira issues or paste an issue URL",
                "Start typing to search Jira issues, or paste an issue URL.",
            ),
            _ => (
                "Search Linear issues",
                "Start typing to search Linear issues.",
            ),
        };
        let field = ui.add(
            egui::TextEdit::singleline(query)
                .id_salt(("task-search", path, source.name()))
                .hint_text(label)
                .desired_width(f32::INFINITY),
        );
        field.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, label));
        if focus {
            field.request_focus();
        }
        if field.changed() {
            changed = true;
            self.due = Some(Instant::now() + SEARCH_DELAY);
        }
        if changed {
            (self.searching, self.found, self.chosen) = (None, None, None);
        }
        let query = query.trim();
        // Linear and GitLab list recent work before anything is typed; Orca's Jira search does not.
        if source == Source::Jira && query.is_empty() {
            ui.weak(hint);
            return (changed, None);
        }
        if let Some(result) = self.searching.as_ref().and_then(Job::poll) {
            self.searching = None;
            self.found = Some(result);
        }
        let name = source.name();
        let wait = format!("Searching {name}");
        let end = match &self.found {
            Some(Ok(hits)) if hits.is_empty() => format!("Nothing found in {name}"),
            Some(Ok(hits)) if hits.len() == 1 => "1 item found".to_owned(),
            Some(Ok(hits)) => format!("{} items found", hits.len()),
            Some(Err(error)) => format!("{name} search failed: {error}"),
            None => String::new(),
        };
        let wait = self.found.is_none().then_some(&*wait);
        controls::say_loading(ui, field.id, wait, &end);
        let Some(found) = &self.found else {
            crate::motion::spinner(ui);
            let wait = self.due.map_or(Duration::ZERO, |due| {
                due.saturating_duration_since(Instant::now())
            });
            if !wait.is_zero() {
                ui.ctx().request_repaint_after(wait);
            } else if self.searching.is_none() {
                let (path, query) = (path.to_owned(), query.to_owned());
                let (find, state) = (self.reader.find, gitlab::STATES[self.state].1);
                self.searching = Some(Job::start(ui.ctx(), move || {
                    find(source, &path, state, &query)
                }));
            }
            return (changed, None);
        };
        let mut next = None;
        match found {
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                if let Some(setup) = setup(source, error) {
                    ui.label(setup);
                }
                if controls::ghost_button(ui, true, "Retry").clicked() {
                    self.found = None;
                    ui.ctx().request_repaint();
                }
            }
            Ok(hits) if hits.is_empty() => {
                if query.is_empty() {
                    ui.weak(hint);
                } else {
                    ui.weak(format!("No matching {} items.", source.name()));
                }
            }
            Ok(hits) => {
                let p = theme::palette(ui.ctx());
                let fill = RowFill {
                    hover: p.hover(p.background),
                    current: p.accent,
                };
                egui::ScrollArea::vertical()
                    .id_salt("task-results")
                    .max_height(170.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (at, hit) in hits.iter().enumerate() {
                            let current = self.chosen == Some(at);
                            let (rect, response) =
                                controls::row(ui, 28.0, current, true, fill, &hit.label);
                            controls::text(
                                ui,
                                pos2(rect.left() + 8.0, rect.center().y),
                                rect.width() - 16.0,
                                &hit.label,
                                theme::sans(13.0),
                                p.foreground,
                            );
                            if response
                                .on_hover_text(format!("{}\n{}", hit.label, hit.detail))
                                .clicked()
                            {
                                self.chosen = Some(at);
                                next = Some((hit.label.clone(), hit.next.clone()));
                            }
                        }
                    });
            }
        }
        (changed, next)
    }
}
