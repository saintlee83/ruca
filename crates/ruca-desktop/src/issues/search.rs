//! Each Tasks view keeps its input separate from the query and page sent to GitHub.

use super::filters::Filters;
use crate::{controls, icons::Icon, theme};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::github::{
    issues::Remote,
    work_items::tasks::{Kind, Page, Query, is_operator},
};
use std::path::Path;

/// The submitted search of each GitHub list, kept for the next launch.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Queries {
    pub prs: String,
    pub issues: String,
}

impl Queries {
    pub fn of(&mut self, kind: Kind) -> &mut String {
        match kind {
            Kind::PullRequest => &mut self.prs,
            Kind::Issue => &mut self.issues,
        }
    }
}

pub(crate) struct Search {
    pub(crate) draft: String,
    applied: Query,
    submitted: String,
    page: u32,
    pages: u32,
    total: Option<u64>,
    error: Option<String>,
    pub(super) filters: Filters,
}

impl Search {
    pub fn new(kind: Kind) -> Self {
        Self {
            draft: String::new(),
            applied: Query::open(kind),
            submitted: String::new(),
            page: 1,
            pages: 1,
            total: None,
            error: None,
            filters: Filters::default(),
        }
    }

    /// The first list of a launch takes over the search saved for its kind.
    pub fn restore(kind: Kind, saved: &mut Queries) -> Self {
        let mut search = Self::new(kind);
        if search.apply(std::mem::take(saved.of(kind))) {
            search
        } else {
            Self::new(kind)
        }
    }

    pub fn saved(&self) -> String {
        if crate::chat::drafts::eligible(&self.submitted) {
            self.submitted.clone()
        } else {
            String::new()
        }
    }

    /// Plain typing still narrows this page locally. Qualifiers and submitted
    /// phrases are interpreted by GitHub, so never filter those results twice.
    pub fn local_filter(&self) -> String {
        let text = self.draft.trim();
        if self.error.is_some()
            || text == self.submitted
            || text.contains([':', '"', '(', ')'])
            || text.split_whitespace().any(is_operator)
        {
            String::new()
        } else {
            text.to_lowercase()
        }
    }

    pub fn request(&self) -> (Query, u32) {
        (self.applied.clone(), self.page)
    }

    pub fn loaded(&mut self, page: &Page) {
        self.pages = page.pages;
        self.total = page.total;
        self.filters.saw(page.rows.iter());
    }

    pub fn list_key(&self) -> (u32, &str) {
        (self.page, &self.submitted)
    }

    pub fn filtered(&self) -> bool {
        self.page > 1 || !self.applied.terms().is_empty()
    }

    pub(crate) fn apply(&mut self, text: String) -> bool {
        match Query::parse(self.applied.kind(), &text) {
            Ok(query) => {
                self.applied = query;
                self.submitted = text.trim().to_owned();
                self.draft.clone_from(&self.submitted);
                self.error = None;
                self.page = 1;
                self.pages = 1;
                self.total = None;
                true
            }
            Err(error) => {
                self.error = Some(error.to_string());
                false
            }
        }
    }

    /// A state change keeps labels, people and text. Selecting a person changes
    /// only the corresponding preset. Never submit a pending local draft implicitly.
    fn preset(&mut self, choice: &str) -> bool {
        let mut terms = self.applied.terms().to_vec();
        terms.retain(|term| {
            let key = term.split_once(':').map(|(key, _)| key);
            match choice {
                "author:@me" | "review-requested:@me" => {
                    !matches!(key, Some("author" | "review-requested" | "reviewed-by"))
                }
                "assignee:@me" => key != Some("assignee"),
                _ => !matches!(key, Some("state" | "is" | "draft")),
            }
        });
        terms.push(choice.to_owned());
        let text = terms.join(" ");
        // Open is only spelled out next to a group that names another state.
        let text = match Query::parse(self.applied.kind(), &text) {
            Ok(query) if choice == "is:open" => query.terms().join(" "),
            _ => text,
        };
        self.apply(text)
    }

    /// Return true only when explicitly submitting a query or choosing a filter. `paths` are the
    /// checkouts whose `remote` is searched.
    pub fn field(&mut self, ui: &mut Ui, paths: &[&Path], remote: Remote, enabled: bool) -> bool {
        let hint = match self.applied.kind() {
            Kind::PullRequest => "Search GitHub PRs",
            Kind::Issue => "Search GitHub issues",
        };
        // The field's margins, Search, Filters and the Refresh that follows them.
        let gap = ui.spacing().item_spacing.x;
        let rest = 8.0 + controls::button_width(ui, "Filters") + 3.0 * gap + 2.0 * 24.0;
        controls::row_for(ui, 140.0 + rest);
        ui.push_id(("issue-search", remote), |ui| {
            self.controls(ui, paths, remote, enabled, hint, rest)
        })
        .inner
    }

    fn controls(
        &mut self,
        ui: &mut Ui,
        paths: &[&Path],
        remote: Remote,
        enabled: bool,
        hint: &str,
        rest: f32,
    ) -> bool {
        let pr = self.applied.kind() == Kind::PullRequest;
        let width = (ui.available_width() - rest).clamp(50.0, 340.0);
        let search = ui
            .add(
                egui::TextEdit::singleline(&mut self.draft)
                    .id_salt((paths.first(), hint))
                    .hint_text(hint)
                    .desired_width(width),
            )
            .on_hover_text("Type to filter this page. Press Enter to search GitHub.");
        crate::find::page_field(&search, &self.draft);
        if search.changed() {
            self.error = None;
        }
        let enter = search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let mut submit = enabled && enter;
        let mut preset = None;
        let mut chosen = None;
        ui.add_enabled_ui(enabled, |ui| {
            submit |= controls::icon_button(ui, Icon::Search, "Search GitHub").clicked();
            let button = ui.button("Filters");
            let menu = egui::Popup::menu(&button)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            let shown = menu.show(|ui| {
                let (open, choice) = self.filters.show(ui, &self.applied, paths, remote);
                if choice.is_some() {
                    chosen = choice;
                    ui.close();
                }
                if open {
                    return;
                }
                let mut choose = |ui: &mut Ui, name: &str, query: &'static str| {
                    if ui.button(name).clicked() {
                        preset = Some(query);
                        ui.close();
                    }
                };
                choose(ui, "Open", "is:open");
                choose(ui, "Closed", "is:closed");
                if pr {
                    choose(ui, "Merged", "is:merged");
                    choose(ui, "Drafts", "draft:true");
                }
                choose(ui, "All states", "state:all");
                ui.separator();
                if pr {
                    choose(ui, "My PRs", "author:@me");
                    choose(ui, "Review requested", "review-requested:@me");
                }
                choose(ui, "Assigned to me", "assignee:@me");
                ui.separator();
                self.filters.entries(ui, pr, paths, remote);
                ui.separator();
                ui.label(RichText::new("Combine filters in the search field").weak());
                ui.monospace("author:octocat label:\"help wanted\"");
                ui.monospace("label:bug (crash OR hang)");
            });
            if shown.is_none() {
                self.filters.close();
            }
        });
        if let Some(text) = chosen {
            self.filters.close();
            self.apply(text)
        } else if let Some(query) = preset {
            self.preset(query)
        } else {
            submit && self.apply(self.draft.clone())
        }
    }

    /// Draw the applied terms and reserve the bottom of the list for navigation.
    /// A failed page can still be left, or its filters cleared.
    pub fn navigation(&mut self, ui: &mut Ui) -> bool {
        let p = theme::palette(ui.ctx());
        if let Some(error) = &self.error {
            ui.colored_label(p.destructive, error);
        }
        if !self.applied.terms().is_empty() {
            let mut replace = None;
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(12, 5))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let terms = self.applied.terms();
                        for (at, term) in terms.iter().enumerate() {
                            let remove =
                                egui::Button::new(RichText::new(format!("{term} ×")).size(12.0))
                                    .corner_radius(12)
                                    .fill(p.secondary)
                                    .truncate();
                            if ui
                                .add(remove)
                                .on_hover_text(format!("Remove {term}"))
                                .clicked()
                            {
                                let mut next = terms.to_vec();
                                next.remove(at);
                                replace = Some(next.join(" "));
                            }
                        }
                        if controls::ghost_button(ui, true, "Clear filters").clicked() {
                            replace = Some(String::new());
                        }
                    });
                });
            if let Some(text) = replace {
                return self.apply(text);
            }
        }
        if self.pages <= 1 && self.page == 1 {
            return false;
        }
        let mut next = None;
        egui::TopBottomPanel::bottom(ui.id().with("github-task-pages"))
            .exact_height(40.0)
            .frame(controls::surface(p.card))
            .show_inside(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.add_space(8.0);
                    if let Some(total) = self.total {
                        let label = if total > 1000 {
                            format!("First 1,000 of {total}")
                        } else {
                            format!("{total} results")
                        };
                        ui.label(RichText::new(label).size(12.0).color(p.muted_foreground));
                    }
                    if controls::ghost_button(ui, self.page > 1, "Previous").clicked() {
                        next = Some(self.page - 1);
                    }
                    if ui.available_width() >= 340.0 {
                        for page in page_numbers(self.page, self.pages) {
                            if let Some(page) = page {
                                let number =
                                    egui::Button::new(page.to_string()).selected(page == self.page);
                                if ui.add(number).clicked() && page != self.page {
                                    next = Some(page);
                                }
                            } else {
                                ui.label("…");
                            }
                        }
                    } else {
                        ui.label(format!("{} / {}", self.page, self.pages));
                    }
                    if controls::ghost_button(ui, self.page < self.pages, "Next").clicked() {
                        next = Some(self.page + 1);
                    }
                });
            });
        if let Some(page) = next {
            self.page = page;
            self.draft.clone_from(&self.submitted);
            self.error = None;
            return true;
        }
        false
    }
}

/// The ends of the range and at most two neighbours either side of the current page.
/// Work is bounded even when a response advertises a very large last page.
fn page_numbers(current: u32, last: u32) -> Vec<Option<u32>> {
    if last <= 9 {
        return (1..=last).map(Some).collect();
    }
    let start = current.saturating_sub(2).max(2);
    let end = current.saturating_add(2).min(last - 1);
    let mut pages = vec![Some(1)];
    if start > 2 {
        pages.push(None);
    }
    pages.extend((start..=end).map(Some));
    if end < last - 1 {
        pages.push(None);
    }
    pages.push(Some(last));
    pages
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    fn controls(kind: Kind) -> Harness<'static, Search> {
        Harness::builder()
            .with_size(egui::vec2(780.0, 440.0))
            .build_ui_state(
                |ui, search: &mut Search| {
                    let p = theme::palette(ui.ctx());
                    controls::toolbar(ui, p.card, |ui| {
                        let paths = [Path::new("workspace")];
                        search.field(ui, &paths, Remote::Origin, true);
                    });
                    search.navigation(ui);
                },
                Search::new(kind),
            )
    }

    #[test]
    fn typing_is_local_until_submission_and_bad_queries_leave_the_last_page_intact() {
        let mut ui = controls(Kind::Issue);
        ui.get_by_role(egui::accesskit::Role::TextInput).click();
        ui.run_steps(2);
        ui.input_mut()
            .events
            .push(egui::Event::Text("Parser".into()));
        ui.run_steps(2);
        assert_eq!(ui.state().local_filter(), "parser");
        assert!(!ui.state().filtered());
        ui.key_press(egui::Key::Enter);
        ui.run_steps(2);
        assert_eq!(ui.state().applied.terms(), ["Parser"]);
        assert!(ui.state().local_filter().is_empty());
        ui.state_mut().loaded(&Page {
            rows: vec![],
            pages: 28,
            total: Some(1071),
            access: None,
        });
        ui.run_steps(2);
        ui.get_by_label("First 1,000 of 1071");
        ui.get_by_label("Next").click();
        ui.run_steps(2);
        assert_eq!(ui.state().page, 2);
        ui.get_by_label("28").click();
        ui.run_steps(2);
        assert_eq!(ui.state().page, 28);
        ui.get_by_label("Previous").click();
        ui.run_steps(2);
        assert_eq!(ui.state().page, 27);
        ui.state_mut().draft = "repo:another/project".into();
        ui.get_by_label("Search GitHub").click();
        ui.run_steps(2);
        assert_eq!(ui.state().page, 27);
        assert_eq!(ui.state().applied.terms(), ["Parser"]);
        assert!(ui.state().error.is_some());
        ui.get_by_label("Clear filters").click();
        ui.run_steps(2);
        assert_eq!(ui.state().page, 1);
        assert!(ui.state().error.is_none());
        assert!(ui.state().draft.is_empty());
        assert!(ui.query_by_label("Next").is_none());
    }

    #[test]
    fn filters_use_view_specific_presets_and_remove_whole_quoted_labels() {
        let mut ui = controls(Kind::PullRequest);
        ui.get_by_label("Filters").click();
        ui.run_steps(3);
        ui.get_by_label("Review requested").click();
        ui.run_steps(3);
        assert_eq!(ui.state().applied.terms(), ["review-requested:@me"]);
        ui.state_mut().draft = r#"author:ada label:"needs triage" save"#.into();
        ui.get_by_label("Search GitHub").click();
        ui.run_steps(3);
        ui.get_by_label(r#"label:"needs triage" ×"#).click();
        ui.run_steps(3);
        assert_eq!(ui.state().applied.terms(), ["author:ada", "save"]);
        assert_eq!(ui.state().draft, "author:ada save");

        let mut issues = controls(Kind::Issue);
        issues.get_by_label("Filters").click();
        issues.run_steps(3);
        assert!(issues.query_by_label("Review requested").is_none());
        issues.get_by_label("Closed").click();
        issues.run_steps(3);
        assert_eq!(issues.state().applied.terms(), ["is:closed"]);
    }

    #[test]
    fn people_and_labels_chosen_from_a_list_are_written_into_the_search() {
        let mut ui = controls(Kind::PullRequest);
        let labels = ["bug", "help wanted", "say \"hi\""];
        let open = |ui: &mut Harness<Search>, list: &str| {
            ui.get_by_label("Filters").click();
            ui.run_steps(3);
            ui.get_by_label(list).click();
            ui.run_steps(3);
            ui.state_mut().filters.offer(true, Ok(&labels));
            ui.run_steps(2);
        };
        open(&mut ui, "Label…");
        // What is written in the field but not sent is no part of the search.
        ui.state_mut().draft = "unfinished".into();
        ui.input_mut().events.push(egui::Event::Text("HELP".into()));
        ui.run_steps(3);
        assert!(ui.query_by_label("bug").is_none());
        ui.get_by_label("help wanted").click();
        ui.run_steps(3);
        assert_eq!(ui.state().draft, r#"label:"help wanted""#);
        assert!(ui.query_by_label("Back to filters").is_none(), "it closed");
        // The chosen one is on top, and another choice adds to it.
        open(&mut ui, "Label…");
        let top = |name: &str| ui.get_by_label(name).rect().top();
        assert!(top("help wanted") < top("bug"));
        ui.get_by_label("say \"hi\"").click();
        ui.run_steps(3);
        let both = [r#"label:"help wanted""#, r#"label:"say \"hi\"""#];
        assert_eq!(ui.state().applied.terms(), both);
        assert_eq!(ui.state().draft, both.join(" "));
        // Chosen again, it goes.
        open(&mut ui, "Label…");
        ui.get_by_label("help wanted").click();
        ui.run_steps(3);
        assert_eq!(ui.state().applied.terms(), &both[1..]);

        open(&mut ui, "Reviewer…");
        ui.get_by_label("Reviewed by").click();
        ui.run_steps(3);
        ui.get_by_label("Yourself (@me)").click();
        ui.run_steps(3);
        assert_eq!(ui.state().applied.terms(), [both[1], "reviewed-by:@me"]);
    }

    #[test]
    fn a_name_can_be_typed_when_github_does_not_give_the_list() {
        let mut ui = controls(Kind::Issue);
        ui.state_mut().loaded(&Page {
            rows: vec![serde_json::json!({"user":{"login":"helper[bot]"}})],
            pages: 1,
            total: None,
            access: None,
        });
        ui.get_by_label("Filters").click();
        ui.run_steps(3);
        assert!(ui.query_by_label("Reviewer…").is_none());
        ui.get_by_label("Author…").click();
        ui.run_steps(3);
        let refused = "GitHub returned HTTP 403";
        ui.state_mut().filters.offer(false, Err(refused));
        ui.run_steps(2);
        ui.get_by_label(refused);
        ui.get_by_label("Retry");
        // Who wrote what is on the page is known without the list.
        ui.get_by_label("app/helper");
        ui.input_mut()
            .events
            .push(egui::Event::Text("@octocat".into()));
        ui.run_steps(2);
        ui.get_by_label("Use “octocat”");
        ui.key_press(egui::Key::Enter);
        ui.run_steps(3);
        assert_eq!(ui.state().draft, "author:octocat");
        ui.get_by_label("author:octocat ×");
    }

    #[test]
    fn presets_keep_unrelated_terms_and_do_not_submit_a_partial_draft() {
        let mut search = Search::new(Kind::PullRequest);
        assert!(search.apply(r#"draft:true label:"help wanted" test"#.into()));
        search.draft = "unfinished".into();
        assert!(search.preset("is:closed"));
        assert_eq!(
            search.applied.terms(),
            ["is:closed", r#"label:"help wanted""#, "test"]
        );
        assert!(search.preset("author:@me"));
        assert!(search.preset("review-requested:@me"));
        assert_eq!(
            search.applied.terms(),
            [
                "is:closed",
                r#"label:"help wanted""#,
                "test",
                "review-requested:@me"
            ]
        );
    }

    #[test]
    fn grouped_searches_are_submitted_whole_and_never_filter_the_page() {
        let mut ui = controls(Kind::Issue);
        ui.state_mut().draft = "label:bug (crash OR hang)".into();
        ui.get_by_label("Search GitHub").click();
        ui.run_steps(3);
        ui.get_by_label("label:bug ×").click();
        ui.run_steps(3);
        ui.get_by_label("(crash OR hang) ×");
        assert_eq!(ui.state().applied.terms(), ["(crash OR hang)"]);
        assert!(ui.state_mut().preset("is:closed"));
        assert_eq!(ui.state().applied.terms(), ["is:closed", "(crash OR hang)"]);
        assert!(ui.state_mut().preset("is:open"));
        assert_eq!(ui.state().draft, "(crash OR hang)");
        let mixed = "(is:closed OR label:bug)";
        assert!(ui.state_mut().apply(format!("is:open {mixed}")));
        assert!(ui.state_mut().preset("is:open"));
        assert_eq!(ui.state().applied.terms(), ["is:open", mixed]);
        for draft in ["crash OR", "(crash", "crash OR hang"] {
            ui.state_mut().draft = draft.into();
            assert!(ui.state().local_filter().is_empty(), "{draft}");
        }
    }

    #[test]
    fn a_saved_search_returns_once_and_credentials_are_never_saved() {
        let mut saved = Queries {
            prs: "is:closed base:main".into(),
            issues: "crash OR".into(),
        };
        let search = Search::restore(Kind::PullRequest, &mut saved);
        assert_eq!(search.applied.terms(), ["is:closed", "base:main"]);
        assert_eq!(search.saved(), "is:closed base:main");
        let mut search = Search::restore(Kind::Issue, &mut saved);
        assert!(!search.filtered() && search.error.is_none() && search.draft.is_empty());
        assert_eq!(saved, Queries::default());
        for secret in [
            "ghp_abcdefgh12345678",
            "label:bug github_pat_11ABCDEFG0123456789",
            "https://ada:hunter2@example.com",
            "password:hunter2",
        ] {
            assert!(search.apply(secret.into()), "{secret}");
            assert!(search.saved().is_empty(), "{secret}");
        }
    }

    #[test]
    fn page_numbers_keep_ends_and_show_only_the_current_window() {
        assert_eq!(page_numbers(1, 3), [Some(1), Some(2), Some(3)]);
        assert_eq!(
            page_numbers(8, 16),
            [
                Some(1),
                None,
                Some(6),
                Some(7),
                Some(8),
                Some(9),
                Some(10),
                None,
                Some(16)
            ]
        );
        assert_eq!(
            page_numbers(1, u32::MAX),
            [Some(1), Some(2), Some(3), None, Some(u32::MAX)]
        );
    }
}
