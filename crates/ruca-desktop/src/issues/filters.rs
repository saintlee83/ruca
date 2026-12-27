//! The lists in the Filters menu of a GitHub search: who wrote an item, who it is assigned to,
//! who reviews it, and its labels. A choice changes the text of the search and nothing else.

use crate::{controls, icons::Icon, job::Job, theme};
use eframe::egui::{self, Ui};
use ruca_workspace::github::{
    issues::Remote,
    people::{Kind, choose::Names, has},
    work_items::tasks::{Query, named, term},
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// How long names are offered before they are read again.
const KEPT: Duration = Duration::from_secs(300);
const ME: &str = "@me";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    Author,
    Label,
    Assignee,
    Requested,
    Reviewed,
}

impl Field {
    fn key(self) -> &'static str {
        match self {
            Self::Author => "author",
            Self::Label => "label",
            Self::Assignee => "assignee",
            Self::Requested => "review-requested",
            Self::Reviewed => "reviewed-by",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Author => "Author",
            Self::Label => "Label",
            Self::Assignee => "Assignee",
            Self::Requested | Self::Reviewed => "Reviewer",
        }
    }

    /// Whether `term` is replaced by another choice here. A search can name several labels, and
    /// several authors to choose from, but the others only once.
    fn replaces(self, term: &str) -> bool {
        let is = |field: Self| named(term, field.key()).is_some();
        match self {
            Self::Author | Self::Label => false,
            Self::Assignee => is(self),
            Self::Requested | Self::Reviewed => is(Self::Requested) || is(Self::Reviewed),
        }
    }
}

/// GitHub's search has another name for an app than its lists.
fn searched(login: &str) -> String {
    match login.strip_suffix("[bot]") {
        Some(app) => format!("app/{app}"),
        None => login.to_owned(),
    }
}

/// The search with `name` added to `field`, or without it if it was there.
fn toggled(query: &Query, field: Field, name: &str) -> String {
    let is = |term: &String| named(term, field.key()).is_some_and(|of| has(&[of], name));
    let mut terms = query.terms().to_vec();
    let on = terms.iter().any(is);
    terms.retain(|term| !is(term) && !field.replaces(term));
    if !on {
        terms.push(term(field.key(), name));
    }
    terms.join(" ")
}

#[derive(Default)]
struct List {
    kept: Option<(Instant, Arc<Names>)>,
    reading: Option<Job<Arc<Names>>>,
    error: Option<String>,
}

impl List {
    /// Reads the names, unless those that are here are young and from the same account.
    fn open(&mut self, ctx: &egui::Context, paths: &[&Path], remote: Remote, kind: Kind) {
        // One that ended after the list was closed is from then, and maybe another account.
        if (self.reading.as_ref()).is_some_and(|job| job.poll().is_none()) {
            return;
        }
        self.error = None;
        let known = self.kept.as_ref().filter(|(at, _)| at.elapsed() < KEPT);
        let known = known.map(|(_, names)| names.clone());
        let paths: Vec<PathBuf> = paths.iter().map(|path| path.to_path_buf()).collect();
        self.reading = Some(Job::start(ctx, move || {
            Names::read(&paths, remote, kind, known)
        }));
    }

    fn poll(&mut self) {
        let Some(result) = self.reading.as_ref().and_then(Job::poll) else {
            return;
        };
        self.reading = None;
        match result {
            Ok(names) => {
                let same = |(_, kept): &&(Instant, Arc<Names>)| Arc::ptr_eq(kept, &names);
                let at = self.kept.as_ref().filter(same).map(|(at, _)| *at);
                self.kept = Some((at.unwrap_or_else(Instant::now), names));
            }
            Err(error) => {
                self.kept = None;
                self.error = Some(error.to_string());
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Filters {
    open: Option<Field>,
    text: String,
    /// The text field has yet to take the keyboard.
    opened: bool,
    labels: List,
    people: List,
    /// Who wrote the items read so far. Only some of them can be assigned, and only those who
    /// can are in the list of a repository.
    authors: Vec<String>,
}

impl Filters {
    pub fn saw<'a>(&mut self, rows: impl Iterator<Item = &'a Value>) {
        for login in rows.filter_map(|row| row["user"]["login"].as_str()) {
            if self.authors.len() < 500 && !has(&self.authors, login) {
                self.authors.push(login.to_owned());
            }
        }
    }

    pub fn close(&mut self) {
        self.open = None;
    }

    fn list(&mut self, field: Field) -> (&mut List, Kind) {
        if field == Field::Label {
            (&mut self.labels, Kind::Label)
        } else {
            (&mut self.people, Kind::Assignee)
        }
    }

    /// The entries that lead to the lists.
    pub fn entries(&mut self, ui: &mut Ui, pulls: bool, paths: &[&Path], remote: Remote) {
        let fields = [
            Field::Author,
            Field::Label,
            Field::Assignee,
            Field::Requested,
        ];
        for field in &fields[..if pulls { 4 } else { 3 }] {
            if ui.button(format!("{}…", field.title())).clicked() {
                self.open = Some(*field);
                self.text.clear();
                self.opened = true;
                let (list, kind) = self.list(*field);
                list.open(ui.ctx(), paths, remote, kind);
                ui.ctx().request_repaint();
            }
        }
    }

    /// The open list in the place of the menu. Returns whether one is open, and the new search
    /// once something is chosen.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        query: &Query,
        paths: &[&Path],
        remote: Remote,
    ) -> (bool, Option<String>) {
        let Some(mut field) = self.open else {
            return (false, None);
        };
        ui.set_width(260.0);
        let back = ui.horizontal(|ui| {
            let back = controls::small_icon_button(ui, Icon::ArrowLeft, "Back to filters");
            ui.strong(field.title());
            back.clicked()
        });
        if back.inner {
            self.close();
            ui.ctx().request_repaint();
            return (true, None);
        }
        if matches!(field, Field::Requested | Field::Reviewed) {
            let ways = [
                (Field::Requested, "Review requested"),
                (Field::Reviewed, "Reviewed by"),
            ];
            if let Some(way) = controls::segmented(ui, field, &ways) {
                field = way;
                self.open = Some(way);
            }
        }
        let people = field != Field::Label;
        let hint = if people {
            "Type or choose a user"
        } else {
            "Find labels"
        };
        let edit = egui::TextEdit::singleline(&mut self.text)
            .hint_text(hint)
            .desired_width(f32::INFINITY);
        let edit = ui.add(edit);
        if std::mem::take(&mut self.opened) {
            edit.request_focus();
        }
        let enter = edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));

        let mut typed = self.text.trim();
        if people && !typed.eq_ignore_ascii_case(ME) {
            typed = typed.trim_start_matches('@');
        }
        let typed = typed.to_owned();
        let chosen: Vec<_> = (query.terms().iter())
            .filter_map(|term| named(term, field.key()))
            .collect();
        let mut names = chosen.clone();
        if people {
            names.push(ME.to_owned());
        }
        if field == Field::Author {
            names.extend(self.authors.iter().map(|login| searched(login)));
        }
        let list = self.list(field).0;
        list.poll();
        if let Some((_, read)) = &list.kept {
            names.extend(read.choices.names.iter().map(|login| match people {
                true => searched(login),
                false => login.clone(),
            }));
        }
        let mut seen = std::collections::HashSet::new();
        names.retain(|name| seen.insert(name.to_lowercase()));
        // Those chosen and yourself stay on top.
        let top = |name: &&String| has(&chosen, name) || people && *name == ME;
        let first = names.iter().take_while(top).count();
        names[first..].sort_by_cached_key(|name| name.to_lowercase());
        let whole = names
            .iter()
            .find(|name| name.to_lowercase() == typed.to_lowercase());
        let entered = whole.cloned().unwrap_or_else(|| typed.clone());
        let known = whole.is_some();
        let wanted = typed.to_lowercase();
        names.retain(|name| name.to_lowercase().contains(&wanted));

        let mut choice = None;
        let area = egui::ScrollArea::vertical()
            .max_height(240.0)
            .min_scrolled_height(240.0);
        controls::button_rows(ui, area, &names, |ui, name| {
            let on = has(&chosen, name);
            let label = if name == ME && people {
                "Yourself (@me)"
            } else {
                name
            };
            let row = ui.add(egui::Button::selectable(on, label).truncate());
            if row.clicked() {
                choice = Some(name.clone());
            }
            row
        });
        // What is typed can be used although the list is not here, or does not have it.
        let usable = !(typed.is_empty() || people && typed.contains(char::is_whitespace));
        if usable && !known {
            let label = format!("Use “{typed}”");
            if ui.add(egui::Button::new(label).truncate()).clicked() {
                choice = Some(typed.clone());
            }
        } else if names.is_empty() && list.reading.is_none() && list.error.is_none() {
            ui.weak("No matches.");
        }
        let mut again = false;
        if list.reading.is_some() && list.kept.is_none() {
            ui.weak("Loading…");
        } else if let Some(error) = &list.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
            ui.weak("Type a name to use it anyway.");
            again = controls::ghost_button(ui, true, "Retry").clicked();
        } else if (list.kept.as_ref()).is_some_and(|(_, names)| names.choices.cut) {
            ui.weak("Not every name could be read. Type one to use it.");
        }
        if again {
            let (list, kind) = self.list(field);
            list.open(ui.ctx(), paths, remote, kind);
        }
        if enter && usable {
            choice = Some(entered);
        } else if enter {
            edit.request_focus();
        }
        (true, choice.map(|name| toggled(query, field, &name)))
    }
}

#[cfg(test)]
impl Filters {
    /// The names that a read would bring, or why it failed.
    pub fn offer(&mut self, labels: bool, names: Result<&[&str], &str>) {
        let list = if labels {
            &mut self.labels
        } else {
            &mut self.people
        };
        *list = List::default();
        match names {
            Ok(names) => {
                let mut read = Names::default();
                read.choices.names = names.iter().map(|name| name.to_string()).collect();
                list.kept = Some((Instant::now(), Arc::new(read)));
            }
            Err(error) => list.error = Some(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruca_workspace::github::work_items::tasks::Kind as Search;

    #[test]
    fn a_choice_changes_only_its_own_part_of_the_search() {
        let kind = Search::PullRequest;
        let choose = |raw: &str, field, name: &str| {
            let query = Query::parse(kind, raw).unwrap();
            let text = toggled(&query, field, name);
            // What comes out can be typed as well.
            Query::parse(kind, &text).unwrap().terms().join(" ")
        };
        let raw = r#"is:closed label:bug author:ada (crash OR hang)"#;
        assert_eq!(
            choose(raw, Field::Label, "help \"wanted\""),
            r#"is:closed label:bug author:ada (crash OR hang) label:"help \"wanted\"""#
        );
        assert_eq!(
            choose(raw, Field::Author, "bob"),
            "is:closed label:bug author:ada (crash OR hang) author:bob"
        );
        assert_eq!(
            choose(raw, Field::Author, "Ada"),
            "is:closed label:bug (crash OR hang)"
        );
        assert_eq!(
            choose("assignee:ada", Field::Assignee, "bob"),
            "assignee:bob"
        );
        assert_eq!(choose("assignee:ada", Field::Assignee, "ada"), "");
        for old in ["review-requested:@me", "reviewed-by:ada"] {
            assert_eq!(choose(old, Field::Reviewed, "bob"), "reviewed-by:bob");
        }
        assert_eq!(
            choose("-label:bug", Field::Label, "bug"),
            "-label:bug label:bug"
        );
    }

    #[test]
    fn a_read_that_ended_while_the_list_was_closed_is_made_again() {
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        while ctx.has_requested_repaint() {
            assert!(Instant::now() < deadline);
            let _ = ctx.run(Default::default(), |_| {});
        }
        let old = || {
            let mut read = Names::default();
            read.choices.names = vec!["old".into()];
            Ok(Arc::new(read))
        };
        let mut list = List {
            reading: Some(Job::start(&ctx, old)),
            ..Default::default()
        };
        // The worker asks for a frame once its result is there.
        while !ctx.has_requested_repaint() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        // No project, so nothing is asked of GitHub.
        list.open(&ctx, &[], Remote::Origin, Kind::Label);
        while list.reading.is_some() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
            list.poll();
        }
        assert!(list.kept.unwrap().1.choices.names.is_empty());
    }

    #[test]
    fn an_app_is_searched_by_its_own_name() {
        assert_eq!(term("author", &searched("robot[bot]")), "author:app/robot");
        assert_eq!(term("author", &searched("ada")), "author:ada");
    }
}
