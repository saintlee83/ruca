//! The assignees, labels and reviewers of the open pull request.

use super::detail::Pages;
use crate::{
    controls,
    icons::{self, Icon},
    issues::people::{self, editor},
    theme,
};
use eframe::egui::{self, Ui};
use ruca_workspace::{
    accounts::Access,
    github::{
        people::{self as github, Change, Item, Kind, has, names},
        pull_details::{Header, Revision},
    },
};
use serde_json::Value;
use std::{path::Path, time::Instant};

/// The pull request on the page, for changes by the account that read it.
pub(super) fn item(header: &Header) -> Item {
    let access = header.access.clone().map(Box::new);
    Item::Pull(header.revision.clone(), access)
}

/// Shows a change made here before the page is read again. True once when it is a new one.
pub(super) fn apply(ctx: &egui::Context, header: &mut Header, loaded: Instant) -> bool {
    let shared = editor(ctx, &item(header));
    let mut editor = shared.lock().unwrap();
    let updated = header.item["updated_at"].as_str().unwrap_or_default();
    let mut new = false;
    if let Some(item) = editor.confirmed(ctx, updated, loaded) {
        new = item["updated_at"] != updated;
        for key in [
            "labels",
            "assignees",
            "requested_reviewers",
            "requested_teams",
            "title",
            "body",
            "updated_at",
        ] {
            // The issues API, which the page of a project's item uses, has no reviewers.
            if let Some(value) = item.get(key) {
                header.item[key] = value.clone();
            }
        }
    }
    new
}

/// The title, labels and assignees of a list row.
pub(super) struct Listed {
    item: Item,
    loaded: Instant,
    labels: Vec<String>,
    assignees: Vec<String>,
    /// Only an open one has reviewers to ask and can be merged.
    open: bool,
}

impl Listed {
    pub(super) fn from_item(item: &Value, access: &Option<Box<Access>>) -> Option<Self> {
        Some(Self {
            item: Item::Listed(github::Listed::from_item(item)?, access.clone()),
            loaded: Instant::now(),
            labels: names(item, Kind::Label),
            assignees: names(item, Kind::Assignee),
            open: item["state"] == "open",
        })
    }

    /// The account that read the list.
    pub(super) fn access(&self) -> Option<Box<Access>> {
        match &self.item {
            Item::Listed(_, access) => access.clone(),
            _ => None,
        }
    }

    pub(super) fn item(&self) -> Item {
        self.item.clone()
    }

    /// Shows a change made here before the list is read again.
    pub(super) fn apply(&mut self, ctx: &egui::Context, title: &mut String, updated: &mut String) {
        let shared = editor(ctx, &self.item);
        let mut editor = shared.lock().unwrap();
        if let Some(item) = editor.confirmed(ctx, updated, self.loaded) {
            self.labels = names(item, Kind::Label);
            self.assignees = names(item, Kind::Assignee);
            if let Some(new) = item["title"].as_str() {
                *title = new.to_owned();
            }
            *updated = item["updated_at"].as_str().unwrap_or_default().into();
        }
    }

    /// `detail` with the labels and assignees after it.
    pub(super) fn summary(&self, detail: &str) -> String {
        std::iter::once(detail.to_owned())
            .chain(self.labels.iter().cloned())
            .chain(people::assigned(&self.assignees))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// The buttons of the row. True if its reviewers and merge are asked for.
    pub(super) fn tools(&self, ui: &mut Ui, rect: egui::Rect, path: &Path) -> bool {
        let (rect, last) = rect.split_left_right_at_x(rect.right() - 24.0);
        let shared = editor(ui.ctx(), &self.item);
        let mut editor = shared.lock().unwrap();
        editor.row(ui, rect, path, &self.item, &self.labels, &self.assignees);
        if !self.open {
            return false;
        }
        let label = format!("Reviewers and merge of #{}", self.item.number());
        let at = |side| egui::Rect::from_center_size(last.center(), egui::Vec2::splat(side));
        let button = people::hit(ui, at(22.0), &self.item, "merge", &label);
        let ink = theme::palette(ui.ctx()).muted_foreground;
        icons::paint(ui.painter(), at(14.0), Icon::named("GitMerge"), ink);
        button.clicked()
    }
}

pub(super) fn sending(ctx: &egui::Context, rev: &Revision) -> bool {
    let shared = editor(ctx, &Item::Pull(rev.clone(), None));
    let editor = shared.lock().unwrap();
    editor.sending()
}

/// The last verdict of everyone who reviewed. A later comment does not withdraw an approval.
fn reviewed<'a>(reviews: &'a [Value], author: &str) -> Vec<(&'a str, &'static str)> {
    let mut people: Vec<(&str, &str)> = vec![];
    for review in reviews {
        let Some(login) = review["user"]["login"].as_str() else {
            continue;
        };
        let state = match review["state"].as_str() {
            Some("APPROVED") => "Approved",
            Some("CHANGES_REQUESTED") => "Changes requested",
            Some("COMMENTED") => "Commented",
            Some("DISMISSED") => "Dismissed",
            Some("PENDING") => continue,
            _ => "Reviewed",
        };
        if login.eq_ignore_ascii_case(author) {
            continue;
        }
        match people.iter_mut().find(|(other, _)| *other == login) {
            Some(_) if state == "Commented" => {}
            Some(entry) => entry.1 = state,
            None => people.push((login, state)),
        }
    }
    people
}

pub(super) fn show(ui: &mut Ui, path: &Path, header: &Header, reviews: &Pages) {
    let item = item(header);
    let shared = editor(ui.ctx(), &item);
    let mut editor = shared.lock().unwrap();
    for kind in [Kind::Assignee, Kind::Label] {
        editor.field(ui, path, &item, kind, &names(&header.item, kind));
    }
    let requested = names(&header.item, Kind::Reviewer);
    let teams = names(&header.item, Kind::Team);
    let author = header.item["user"]["login"].as_str().unwrap_or_default();
    let mut people = reviewed(&reviews.rows, author);
    people.retain(|(login, _)| !has(&requested, login));
    // GitHub changes the reviewers of an open pull request only.
    let open = header.item["state"] == "open";
    ui.horizontal_wrapped(|ui| {
        ui.weak("Reviewers");
        if requested.is_empty() && teams.is_empty() && people.is_empty() && reviews.loaded {
            ui.weak("No reviewers requested.");
        }
        if open {
            editor.picker(ui, path, &item, Kind::Reviewer, &requested, author);
        }
    });
    let mut remove = None;
    for (kind, names) in [(Kind::Reviewer, &requested), (Kind::Team, &teams)] {
        for name in names {
            ui.horizontal(|ui| {
                ui.label(name);
                ui.weak(if kind == Kind::Team {
                    "Team requested"
                } else {
                    "Requested"
                });
                if open {
                    ui.add_enabled_ui(!editor.sending(), |ui| {
                        let label = format!("Remove reviewer {name}");
                        if controls::small_icon_button(ui, Icon::Close, &label).clicked() {
                            remove = Some(Change::Remove(kind, name.clone()));
                        }
                    });
                }
            });
        }
    }
    for (login, state) in people {
        ui.horizontal(|ui| {
            ui.label(login);
            ui.weak(state);
        });
    }
    if reviews.next.is_some() {
        ui.weak("Newer reviews are not loaded yet, so these review states can be out of date.");
    }
    if let Some(change) = remove {
        editor.send(ui.ctx(), path, &item, change);
    }
    // Why a text was not saved is said where it is edited.
    editor.problem(ui, |change| !matches!(change, Change::Edit { .. }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulls::{
        detail::{Detail, Tab},
        files::Viewed,
    };
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;
    use std::{
        io,
        sync::{Arc, Mutex, mpsc},
        time::{Duration, Instant},
    };

    fn header(number: u64, reviewers: &[&str], updated: &str) -> Header {
        let reviewers = reviewers.iter().map(|login| json!({"login":login}));
        let item = json!({"title":"Adjust the parser","number":number,"id":number,"state":"open",
            "user":{"login":"sam"},"labels":[{"name":"parser"}],"assignees":[],
            "requested_reviewers":reviewers.collect::<Vec<_>>(),
            "requested_teams":[{"slug":"core"}],"updated_at":updated,
            "base":{"repo":{"full_name":"owner/repo"},"sha":"b".repeat(40)},
            "head":{"sha":"a".repeat(40)}});
        Header {
            revision: Revision::from_item("owner/repo", number, &item).unwrap(),
            item,
            access: None,
        }
    }

    fn page(number: u64) -> Detail {
        let header = header(number, &["lin"], "2026-01-01T08:00:00Z");
        Detail::new(header, Tab::Conversation)
    }

    type Sent = Arc<Mutex<Vec<Change>>>;

    /// The path does not exist, so every read fails before it could reach GitHub.
    fn window() -> (
        Harness<'static, Detail>,
        Sent,
        mpsc::Sender<io::Result<Value>>,
    ) {
        let mut viewed = Viewed::default();
        let mut ui = Harness::builder()
            .with_size(egui::vec2(960.0, 900.0))
            .build_ui_state(
                move |ui, detail: &mut Detail| {
                    detail.show(ui, Path::new("missing-checkout"), None, &mut viewed, None);
                },
                page(7),
            );
        let sent = Sent::default();
        let (reply, replies) = mpsc::channel();
        let (log, replies) = (sent.clone(), Mutex::new(replies));
        let item = Item::Pull(ui.state().revision().clone(), None);
        let shared = editor(&ui.ctx, &item);
        shared.lock().unwrap().fake = Some(Arc::new(move |change| {
            log.lock().unwrap().push(change.clone());
            replies.lock().unwrap().recv().unwrap()
        }));
        ui.run_steps(3);
        (ui, sent, reply)
    }

    fn click(ui: &mut Harness<'static, Detail>, name: &str) {
        let pos = ui.get_by_label(name).rect().center();
        ui.input_mut().events.push(egui::Event::PointerMoved(pos));
        ui.run_steps(1);
        for pressed in [true, false] {
            ui.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            ui.run_steps(1);
        }
        ui.run_steps(2);
    }

    fn settle(ui: &mut Harness<'static, Detail>) {
        let shared = editor(&ui.ctx, &Item::Pull(ui.state().revision().clone(), None));
        let deadline = Instant::now() + Duration::from_secs(60);
        while shared.lock().unwrap().sending() {
            ui.run_steps(1);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        ui.run_steps(2);
    }

    #[test]
    fn a_reviewer_is_requested_once_and_only_on_the_pull_request_it_was_chosen_for() {
        let (mut ui, sent, reply) = window();
        click(&mut ui, "Edit reviewers");
        let shared = editor(&ui.ctx, &Item::Pull(ui.state().revision().clone(), None));
        shared
            .lock()
            .unwrap()
            .offer(&["ada", "bob", "lin", "sam"], true);
        ui.run_steps(3);
        assert!(ui.query_by_label("sam").is_none(), "the author is left out");
        ui.get_by_label("Only 4 names were read. Choose the others on GitHub.");
        ui.input_mut().events.push(egui::Event::Text("@AD".into()));
        ui.run_steps(3);
        assert!(ui.query_by_label("bob").is_none());
        click(&mut ui, "ada");
        click(&mut ui, "ada");

        // The answer arrives while another pull request is on screen.
        let first = std::mem::replace(ui.state_mut(), page(8));
        let item = header(7, &["lin", "ada"], "2026-01-01T08:01:00Z").item;
        reply.send(Ok(item)).unwrap();
        ui.run_steps(5);
        assert!(ui.query_by_label("Remove reviewer ada").is_none());
        // A page read before the change is shown with it.
        *ui.state_mut() = page(7);
        settle(&mut ui);
        ui.get_by_label("Remove reviewer ada");
        assert!(ui.query_by_label("Remove reviewer lin").is_some());
        assert_eq!(
            *sent.lock().unwrap(),
            [Change::Add(Kind::Reviewer, "ada".into())]
        );
        drop(first);
    }

    #[test]
    fn a_failed_removal_keeps_the_request_and_says_why() {
        let (mut ui, sent, reply) = window();
        click(&mut ui, "Remove reviewer core");
        reply
            .send(Err(io::Error::other("GitHub refused this change.")))
            .unwrap();
        settle(&mut ui);
        ui.get_by_label("GitHub refused this change.");
        ui.get_by_label("Remove reviewer core");
        assert_eq!(
            *sent.lock().unwrap(),
            [Change::Remove(Kind::Team, "core".into())]
        );
    }

    #[test]
    fn a_comment_does_not_hide_the_verdict_of_a_reviewer() {
        let review = |login: &str, state: &str| json!({"user":{"login":login},"state":state});
        let reviews = [
            review("ada", "COMMENTED"),
            review("ada", "APPROVED"),
            review("bob", "APPROVED"),
            review("sam", "COMMENTED"),
            review("ada", "COMMENTED"),
            review("bob", "CHANGES_REQUESTED"),
            review("lin", "PENDING"),
        ];
        assert_eq!(
            reviewed(&reviews, "Sam"),
            [("ada", "Approved"), ("bob", "Changes requested")]
        );
    }
}
