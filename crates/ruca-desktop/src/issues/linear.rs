mod collections;
mod create;
pub(super) mod edit;

use super::{
    Job, Start,
    board::{Card, Detail, Page, Pages, field, link, text},
    controls,
};
use eframe::egui::{self, Ui};
use ruca_workspace::{
    linear::{Filter, Linear},
    references::Reference,
};
use serde_json::Value;
use std::{io, path::Path};

#[derive(Clone, Debug)]
struct Team {
    id: String,
    name: String,
}

fn nodes(list: &Value) -> io::Result<&[Value]> {
    list["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| io::Error::other("Expected a list from Linear."))
}

fn cursor(list: &Value) -> io::Result<Option<String>> {
    if list["pageInfo"]["hasNextPage"] == true {
        return Ok(Some(field(&list["pageInfo"]["endCursor"])?));
    }
    Ok(None)
}

fn teams(path: &Path, after: Option<&str>) -> io::Result<(Vec<Team>, Option<String>)> {
    let data = Linear::for_path(path)?.teams(100, after)?;
    team_page(&data)
}

fn team_page(data: &Value) -> io::Result<(Vec<Team>, Option<String>)> {
    let entries = nodes(data)?
        .iter()
        .map(|t| {
            Ok(Team {
                id: field(&t["id"])?,
                name: field(&t["name"])?,
            })
        })
        .collect::<io::Result<_>>()?;
    Ok((entries, cursor(data)?))
}

fn card(v: &Value) -> io::Result<Card> {
    let assignee = text(&v["assignee"]["name"]);
    let status = text(&v["state"]["name"]);
    let due = text(&v["dueDate"]);
    Ok(Card {
        id: field(&v["id"])?,
        key: field(&v["identifier"])?,
        title: text(&v["title"]).to_owned(),
        assignee: if assignee.is_empty() {
            "Unassigned"
        } else {
            assignee
        }
        .to_owned(),
        status: if status.is_empty() {
            "No status"
        } else {
            status
        }
        .to_owned(),
        finished: matches!(text(&v["state"]["type"]), "completed" | "canceled"),
        due: if due.len() == 10 {
            due.parse().ok()
        } else {
            None
        },
        url: link(text(&v["url"])),
    })
}

fn card_page(list: &Value) -> io::Result<Page> {
    Ok(Page {
        cards: nodes(list)?.iter().map(card).collect::<io::Result<_>>()?,
        next: cursor(list)?,
    })
}

fn detail(path: &Path, id: &str) -> io::Result<Detail> {
    let (client, identity) = Linear::for_creation(path)?;
    let issue = client.issue(id, true)?;
    Ok(Detail {
        linear: Some(edit::Shown::new(&identity, &issue)?),
        ..parse_detail(&issue)?
    })
}

fn parse_detail(issue: &Value) -> io::Result<Detail> {
    let comments = nodes(&issue["comments"])?
        .iter()
        .map(|c| {
            (
                text(&c["user"]["name"]).to_owned(),
                text(&c["body"]).to_owned(),
            )
        })
        .collect();
    Ok(Detail {
        card: card(issue)?,
        description: text(&issue["description"]).to_owned(),
        comments,
        more_comments: issue["comments"]["pageInfo"]["hasNextPage"] == true,
        linear: None,
    })
}

pub(super) fn issue(path: &Path, id: &str) -> io::Result<Detail> {
    detail(path, id)
}

/// The user's open issues until something is typed, as in Orca's create dialog.
pub(super) fn find(path: &Path, query: &str) -> io::Result<Vec<Card>> {
    let client = Linear::for_path(path)?;
    let link = Reference::parse(query)
        .ok()
        .filter(|link| link.provider == "linear");
    if let Some(link) = link {
        return linked(card(&client.issue(&link.url, false)?)?, &link).map(|card| vec![card]);
    }
    let list = if query.is_empty() {
        client.list(Filter::Assigned, None, 36, None)?
    } else {
        client.search(query, 36, None)?
    };
    Ok(card_page(&list)?.cards)
}

/// Another organization can have an issue with the same key.
fn linked(card: Card, link: &Reference) -> io::Result<Card> {
    let same = card
        .url
        .as_deref()
        .and_then(|url| Reference::parse(url).ok())
        .is_some_and(|found| found.url == link.url);
    if !same {
        return Err(io::Error::other(
            "This Linear URL is for an issue the connected account cannot read.",
        ));
    }
    Ok(card)
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Mode {
    #[default]
    Assigned,
    Created,
    Open,
    Done,
    All,
}

impl Mode {
    fn filter(self) -> Filter {
        match self {
            Self::Assigned => Filter::Assigned,
            Self::Created => Filter::Created,
            Self::Open => Filter::Open,
            Self::Done => Filter::Completed,
            Self::All => Filter::All,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Assigned => "Assigned to me",
            Self::Created => "Created by me",
            Self::Open => "Active",
            Self::Done => "Completed",
            Self::All => "All issues",
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum List {
    #[default]
    Issues,
    Projects,
    Views,
}

#[derive(Default)]
pub(super) struct Tasks {
    list: List,
    projects: collections::Browser,
    views: collections::Browser,
    teams: Vec<Team>,
    team: Option<String>,
    next_team: Option<String>,
    loading: Option<Job<(Vec<Team>, Option<String>)>>,
    error: Option<io::Error>,
    initialized: bool,
    mode: Mode,
    pub(super) pages: Pages,
    creation: create::Creation,
}

impl Tasks {
    /// Drops what can be read again and keeps drafts and an unanswered create.
    pub(super) fn park(self) -> Option<Self> {
        let creation = self.creation.park()?;
        Some(Self {
            creation,
            ..Default::default()
        })
    }

    pub(super) fn unsent(&self, places: &mut Vec<String>) {
        self.creation.unsent(places);
    }

    #[cfg(test)]
    pub(super) fn drafting(title: &str) -> Self {
        Self {
            creation: create::Creation::drafting(title),
            ..Default::default()
        }
    }

    #[cfg(test)]
    pub(super) fn draft_title(&self) -> Option<&str> {
        self.creation.draft_title()
    }

    fn load_teams(&mut self, ui: &Ui, path: &Path) {
        self.initialized = true;
        let path = path.to_owned();
        let after = self.next_team.clone();
        self.error = None;
        self.loading = Some(Job::start(ui.ctx(), move || teams(&path, after.as_deref())));
    }

    pub(super) fn jump_to(&mut self, id: &str) -> bool {
        let found = self.pages.jump_to(id);
        if found {
            self.list = List::Issues;
        }
        found
    }

    /// The issue pages on screen: the issue list, or an open project or view.
    fn shown_pages(&mut self) -> Option<&mut Pages> {
        match self.list {
            List::Issues => Some(&mut self.pages),
            List::Projects => self.projects.pages(),
            List::Views => self.views.pages(),
        }
    }

    pub(super) fn toolbar(&mut self, ui: &mut Ui, path: &Path) {
        if !self.initialized {
            self.load_teams(ui, path);
        }
        if let Some(result) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            match result {
                Ok((items, next)) => {
                    self.teams.extend(items);
                    self.next_team = next;
                }
                Err(error) => self.error = Some(error),
            }
        }
        if let Some(list) = controls::segmented(
            ui,
            self.list,
            &[
                (List::Issues, "Issues"),
                (List::Projects, "Projects"),
                (List::Views, "Views"),
            ],
        ) {
            self.list = list;
        }
        let reading = self.shown_pages().is_some_and(|pages| pages.reading());
        // An open project or view shows all its issues, whatever the team.
        let scoped = match self.list {
            List::Issues => !reading,
            List::Projects => !self.projects.is_open(),
            List::Views => !self.views.is_open(),
        };
        if scoped {
            let mut changed = false;
            let current = self
                .teams
                .iter()
                .find(|t| Some(&t.id) == self.team.as_ref())
                .map_or("All teams", |t| t.name.as_str())
                .to_owned();
            let wide = controls::chooser_width(ui, &current).clamp(110.0, 240.0);
            controls::row_for(ui, wide);
            let chooser = controls::within(ui, wide, |ui| {
                let chooser = egui::ComboBox::from_id_salt("linear-team").width(110.0);
                chooser.selected_text(current).show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(&mut self.team, None, "All teams")
                        .changed();
                    for t in &self.teams {
                        changed |= ui
                            .selectable_value(&mut self.team, Some(t.id.clone()), &t.name)
                            .changed();
                    }
                    if self.loading.is_some() {
                        crate::motion::spinner(ui);
                    } else if let Some(e) = &self.error {
                        ui.label(e.to_string());
                        if ui.button("Retry teams").clicked() {
                            self.load_teams(ui, path);
                        }
                    } else if self.next_team.is_some() && ui.button("More teams").clicked() {
                        self.load_teams(ui, path);
                    }
                })
            });
            controls::name(&chooser.response, "Team");
            if changed {
                self.projects.restart();
                self.views.restart();
            }
            if self.list == List::Issues {
                controls::row_for(ui, 116.0);
                let chooser = egui::ComboBox::from_id_salt("linear-mode")
                    .width(116.0)
                    .selected_text(self.mode.name())
                    .show_ui(ui, |ui| {
                        for mode in [
                            Mode::Assigned,
                            Mode::Created,
                            Mode::Open,
                            Mode::Done,
                            Mode::All,
                        ] {
                            changed |= ui
                                .selectable_value(&mut self.mode, mode, mode.name())
                                .changed();
                        }
                    });
                controls::name(&chooser.response, "Filter");
            }
            if changed {
                self.pages.restart();
            }
            if self.list == List::Projects {
                self.projects.search(ui);
            }
        }
        if !reading {
            if let Some(pages) = self.shown_pages() {
                pages.layout.picker(ui);
            }
            self.creation.toolbar(ui, self.team.as_deref());
        }
        let busy = match self.list {
            List::Issues => self.pages.busy(),
            List::Projects => self.projects.busy(),
            List::Views => self.views.busy(),
        };
        if super::refresh(ui, !busy) {
            match self.list {
                List::Issues => self.pages.refresh(),
                List::Projects => self.projects.refresh(),
                List::Views => self.views.refresh(),
            }
        }
    }
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        markdown: &mut egui_commonmark::CommonMarkCache,
    ) -> (Option<Start>, Option<String>) {
        let (created, opened) = self.creation.show(ui.ctx(), path);
        match created {
            Some(create::Kind::Issue) => self.pages.restart(),
            Some(create::Kind::Project) => self.projects.restart(),
            None => {}
        }
        let team = self.team.clone();
        let browser = match self.list {
            List::Issues => None,
            List::Projects => Some((&mut self.projects, collections::Source::Projects)),
            List::Views => Some((&mut self.views, collections::Source::Views)),
        };
        if let Some((browser, source)) = browser {
            let (start, link) = ui
                .push_id(source.title(), |ui| {
                    browser.show(ui, path, markdown, &source, team, collections::LINEAR)
                })
                .inner;
            return (start, opened.or(link));
        }
        let mode = self.mode;
        let (start, link) = self.pages.show(
            ui,
            path,
            markdown,
            "Linear",
            move |path, after| {
                card_page(&Linear::for_path(path)?.list(
                    mode.filter(),
                    team.as_deref(),
                    36,
                    after,
                )?)
            },
            detail,
        );
        (start, opened.or(link))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn comments_keep_the_continuation_flag_instead_of_guessing_from_the_page_size() -> io::Result<()>
    {
        let mut issue = json!({"id":"one","identifier":"DOC-8","comments":{"nodes":[{"body":"Hi"}],"pageInfo":{"hasNextPage":true,"endCursor":"more"}}});
        let page = parse_detail(&issue)?;
        assert_eq!(page.comments.len(), 1);
        assert!(page.more_comments);
        issue["comments"]["pageInfo"]["hasNextPage"] = json!(false);
        assert!(!parse_detail(&issue)?.more_comments);
        Ok(())
    }

    #[test]
    fn a_pasted_url_never_opens_the_same_key_of_another_organization() -> io::Result<()> {
        let data = json!({"id":"a1","identifier":"ENG-1","url":"https://linear.app/acme/issue/ENG-1/meet"});
        let link = |org| Reference::parse(&format!("https://linear.app/{org}/issue/eng-1/old"));
        assert_eq!(linked(card(&data)?, &link("acme")?)?.key, "ENG-1");
        assert!(linked(card(&data)?, &link("other")?).is_err());
        Ok(())
    }

    #[test]
    fn due_dates_are_local_days_and_missing_assignees_remain_visible() -> io::Result<()> {
        let mut data = json!({"id":"a1","identifier":"ENG-1","title":"Meet","state":{"type":"started","name":"Started"},"dueDate":"2026-12-16"});
        let first = card(&data)?;
        assert_eq!(first.assignee, "Unassigned");
        assert_eq!(first.due.unwrap().to_string(), "2026-12-16");
        assert!(!first.finished);
        data["dueDate"] = json!("2026-02-30");
        data["state"]["type"] = json!("canceled");
        let next = card(&data)?;
        assert!(next.finished && next.due.is_none());
        data["state"]["type"] = json!("completed");
        assert!(card(&data)?.finished);
        assert!(cursor(&json!({"pageInfo":{"hasNextPage":true}})).is_err());
        Ok(())
    }

    #[test]
    fn a_team_with_a_long_name_stays_in_the_bar() {
        let team = |name: &str| Team {
            id: name.into(),
            name: name.into(),
        };
        let long = "Customer experience and internal tools for the whole company";
        let tasks = Tasks {
            initialized: true,
            teams: vec![team(long)],
            team: Some(long.into()),
            ..Default::default()
        };
        let mut h = egui_kittest::Harness::new_ui_state(
            |ui, tasks: &mut Tasks| {
                let ink = crate::theme::palette(ui.ctx()).card;
                controls::toolbar_rows(ui, ink, |ui| tasks.toolbar(ui, Path::new("unused")));
            },
            tasks,
        );
        crate::configure_style(&h.ctx);
        for width in (320..1000).step_by(20) {
            h.set_size(egui::vec2(width as f32, 400.0));
            h.run_steps(3);
            crate::narrow_tests::apart(&h, egui::Rect::EVERYTHING, &width.to_string());
        }
    }

    #[test]
    fn a_palette_jump_returns_to_the_issue_list_and_a_team_change_keeps_an_open_issue() {
        let mut tasks = Tasks {
            list: List::Views,
            ..Default::default()
        };
        assert!(!tasks.jump_to("one"));
        assert!(tasks.list == List::Views);
        let issue = json!({"nodes":[{"id":"one","identifier":"ENG-1"}]});
        tasks.pages.set_page(card_page(&issue).unwrap());
        assert!(tasks.jump_to("one"));
        assert!(tasks.list == List::Issues);
        tasks.pages.restart();
        assert!(tasks.pages.reading() && tasks.pages.palette_rows().is_empty());
    }
}
