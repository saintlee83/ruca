//! The errors in a JSON file: marked in the text and, as in Orca, listed behind a button in the
//! corner of the editor. Orca also checks a file against schemas it downloads, which Ruca does not.
mod syntax;

use super::{egui, text_layout::common_ends};
use crate::{
    controls,
    icons::{self, Icon},
    job::Job,
    theme::{self, Palette},
};
use egui::{
    Align, Button, Color32, Context, Id, Layout, Popup, PopupCloseBehavior, Rect, RectAlign,
    RichText, ScrollArea, Ui, epaint::text::LayoutJob, vec2,
};
use regex::Regex;
use std::{
    fmt,
    ops::Range,
    path::Path,
    sync::{Arc, LazyLock, Mutex, PoisonError},
};
pub(super) use syntax::Problem;

/// How long after an edit the text is read again, in seconds, as in Monaco.
const DELAY: f64 = 0.5;

/// Whether a file is JSON to Orca, and whether it may have comments. It also only warns of
/// trailing commas in one that may.
fn kind(path: &Path) -> Option<bool> {
    static JSONC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?:\.jsonc|(?:^|[/\\])(?:[jt]sconfig(?:[.-][^/\\]*)?\.json",
            r"|\.vscode[/\\][^/\\]+\.json|\.?devcontainer\.json|\.eslintrc(?:\.json)?",
            r"|\.babelrc(?:\.json)?|babel\.config\.json|\.jshintrc|typedoc\.json))$",
        ))
        .expect("a valid pattern")
    });
    const NAMES: [&str; 9] = [
        ".json",
        ".jsonc",
        ".excalidraw",
        ".har",
        ".babelrc",
        ".bowerrc",
        ".eslintrc",
        ".jscsrc",
        ".jshintrc",
    ];
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    let json = NAMES.iter().any(|end| name.ends_with(end));
    json.then(|| JSONC.is_match(&path.to_string_lossy()))
}

/// A text a worker reads.
#[derive(Clone)]
struct Work {
    text: Arc<LayoutJob>,
    job: Arc<Mutex<Job<Vec<Problem>>>>,
}

#[derive(Clone, Default)]
pub(crate) struct Problems {
    pub found: Arc<Vec<Problem>>,
    /// The lines and columns they begin in, counted once the list is open: that reads the text.
    pub places: Option<Arc<Vec<[usize; 2]>>>,
    /// The text they lie in, and whether they were read from just this one.
    text: Option<Arc<LayoutJob>>,
    fresh: bool,
    comments: Option<bool>,
    /// When the text last changed.
    changed: f64,
    work: Option<Work>,
}

impl Problems {
    /// Brings the problems to the text about to be painted.
    pub fn update(&mut self, ui: &Ui, text: &Arc<LayoutJob>, path: &Path) {
        let kind = kind(path);
        if self.comments != kind {
            *self = Self {
                comments: kind,
                ..Self::default()
            };
        }
        let Some(comments) = kind else {
            return;
        };
        if let Some(Work { text, job }) = &self.work {
            let job = job.lock().unwrap_or_else(PoisonError::into_inner).poll();
            if let Some(found) = job {
                // A worker that failed would fail again.
                self.found = Arc::new(found.unwrap_or_default());
                self.places = None;
                self.text = Some(text.clone());
                self.fresh = true;
                self.work = None;
            }
        }
        let now = ui.input(|i| i.time);
        if let Some(before) = self.text.replace(text.clone()) {
            if !Arc::ptr_eq(&before, text) && before.text != text.text {
                self.follow(&before.text, &text.text);
                self.places = None;
                self.fresh = false;
                self.changed = now;
            }
        } else {
            self.changed = now - DELAY;
        }
        if self.fresh || self.work.is_some() {
            return;
        }
        let left = self.changed + DELAY - now;
        if left > 0. {
            ui.ctx().request_repaint_after_secs(left as f32);
            return;
        }
        let code = text.clone();
        let read = move || Ok(syntax::problems(&code.text, comments));
        self.work = Some(Work {
            text: text.clone(),
            job: Arc::new(Mutex::new(Job::start(ui.ctx(), read))),
        });
    }

    /// Moves what was found before an edit to its place in the text after it. What the edit
    /// reached is dropped.
    fn follow(&mut self, before: &str, after: &str) {
        if self.found.is_empty() {
            return;
        }
        let (head, tail) = common_ends(before, after);
        let (cut, end) = (before.len() - tail, after.len() - tail);
        let found = Arc::make_mut(&mut self.found);
        found.retain(|problem| problem.at.end <= head || problem.at.start >= cut);
        for Range { start, end: ends } in found.iter_mut().map(|problem| &mut problem.at) {
            if *ends > head {
                (*start, *ends) = (*start - cut + end, *ends - cut + end);
            }
        }
    }

    /// Orca's button in the corner of `pane`, with the list of problems behind it.
    pub fn show(&mut self, ui: &mut Ui, id: Id, pane: Rect, text: &str) {
        if self.found.is_empty() {
            return;
        }
        let p = theme::palette(ui.ctx());
        let errors = self.found.iter().any(|problem| !problem.warning);
        let (icon, color) = if errors {
            (Icon::CircleAlert, p.destructive)
        } else {
            (Icon::AlertTriangle, p.status_warning)
        };
        let count = self.found.len();
        let full = count == syntax::MOST;
        let label = format!("JSON problems ({count}{})", if full { "+" } else { "" });
        let place = Rect::from_min_max(pane.min, pane.max - vec2(20., 20.));
        let mut corner = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("json-problems")
                .max_rect(place)
                .layout(Layout::right_to_left(Align::Max)),
        );
        let button = Button::image_and_text(
            icons::widget(icon, 14., color),
            RichText::new(&label).size(12.).color(p.foreground),
        );
        let button = corner.add(button.fill(p.popover).stroke((1., p.border)));
        Popup::menu(&button)
            .align(RectAlign::TOP_END)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(384.);
                if full {
                    ui.weak(format!("The first {count} are shown."));
                }
                ScrollArea::vertical().max_height(256.).show(ui, |ui| {
                    let places = self
                        .places
                        .get_or_insert_with(|| Arc::new(places(text, &self.found)));
                    for (problem, [line, column]) in self.found.iter().zip(places.iter()) {
                        let start = problem.at.start;
                        let said = format!("{line}:{column}  {problem}");
                        let icon = if problem.warning {
                            Icon::AlertTriangle
                        } else {
                            Icon::CircleAlert
                        };
                        if controls::menu_item(ui, icon, &said).clicked() {
                            ui.data_mut(|d| d.insert_temp(chosen_id(id), start..start));
                            ui.ctx().request_repaint();
                            ui.close();
                        }
                    }
                });
            });
    }
}

/// The line and the column each problem begins in, counted from one.
fn places(text: &str, found: &[Problem]) -> Vec<[usize; 2]> {
    let (mut line, mut column, mut counted) = (1, 1, 0);
    let place = |problem: &Problem| {
        let passed = text.get(counted..problem.at.start).unwrap_or_default();
        counted = problem.at.start;
        if let Some(last) = passed.rfind('\n') {
            line += passed.matches('\n').count();
            column = 1 + passed[last + 1..].chars().count();
        } else {
            column += passed.chars().count();
        }
        [line, column]
    };
    found.iter().map(place).collect()
}

/// Not only its color tells a warning from an error.
impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let warning = if self.warning { "Warning: " } else { "" };
        write!(f, "{warning}{}", self.message)
    }
}

impl Problem {
    pub fn color(&self, p: &Palette) -> Color32 {
        if self.warning {
            p.status_warning
        } else {
            p.destructive
        }
    }
}

fn chosen_id(id: Id) -> Id {
    id.with("json-problem")
}

/// The place of the problem that was chosen in the list of the editor `id`.
pub(super) fn chosen(ctx: &Context, id: Id) -> Option<Range<usize>> {
    ctx.data_mut(|d| d.remove_temp(chosen_id(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_files_are_known_by_name_and_some_may_have_comments() {
        for (path, comments) in [
            ("a/data.json", Some(false)),
            ("package.JSON", Some(false)),
            ("board.excalidraw", Some(false)),
            ("a/data.jsonc", Some(true)),
            ("tsconfig.app.json", Some(true)),
            (".vscode/settings.json", Some(true)),
            (r".vscode\settings.json", Some(true)),
            (".eslintrc", Some(true)),
            // One text for each line, not for the whole file.
            ("log.jsonl", None),
            ("json", None),
            ("json.rs", None),
        ] {
            assert_eq!(kind(Path::new(path)), comments, "{path}");
        }
    }
}
