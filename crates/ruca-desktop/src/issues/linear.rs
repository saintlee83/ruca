mod create;

use super::{
    Job, Start,
    board::{Card, Detail, Page, Pages, field, link, text},
};
use eframe::egui::{self, Ui};
use ruca_workspace::linear::{Filter, Linear};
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

fn detail(path: &Path, id: &str) -> io::Result<Detail> {
    parse_detail(&Linear::for_path(path)?.issue(id, true)?)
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
    })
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

#[derive(Default)]
pub(super) struct Tasks {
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
    fn load_teams(&mut self, ui: &Ui, path: &Path) {
        self.initialized = true;
        let path = path.to_owned();
        let after = self.next_team.clone();
        self.error = None;
        self.loading = Some(Job::start(ui.ctx(), move || teams(&path, after.as_deref())));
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
        if !self.pages.reading() {
            let mut changed = false;
            let current = self
                .teams
                .iter()
                .find(|t| Some(&t.id) == self.team.as_ref())
                .map_or("All teams", |t| t.name.as_str());
            egui::ComboBox::from_id_salt("linear-team")
                .width(110.0)
                .selected_text(current)
                .show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(&mut self.team, None, "All teams")
                        .changed();
                    for t in &self.teams {
                        changed |= ui
                            .selectable_value(&mut self.team, Some(t.id.clone()), &t.name)
                            .changed();
                    }
                    if self.loading.is_some() {
                        ui.spinner();
                    } else if let Some(e) = &self.error {
                        ui.label(e.to_string());
                        if ui.button("Retry teams").clicked() {
                            self.load_teams(ui, path);
                        }
                    } else if self.next_team.is_some() && ui.button("More teams").clicked() {
                        self.load_teams(ui, path);
                    }
                });
            egui::ComboBox::from_id_salt("linear-mode")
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
            if changed {
                self.pages.reset();
            }
            self.pages.layout.picker(ui);
            self.creation.toolbar(ui, self.team.as_deref());
        }
        if super::refresh(ui, !self.pages.busy()) {
            self.pages.refresh();
        }
    }
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        markdown: &mut egui_commonmark::CommonMarkCache,
    ) -> (Option<Start>, Option<String>) {
        let (created_issue, opened) = self.creation.show(ui.ctx(), path);
        if created_issue {
            self.pages.reset();
        }
        let team = self.team.clone();
        let mode = self.mode;
        let (start, link) = self.pages.show(
            ui,
            path,
            markdown,
            "Linear",
            move |path, after| {
                let result =
                    Linear::for_path(path)?.list(mode.filter(), team.as_deref(), 36, after)?;
                Ok(Page {
                    cards: nodes(&result)?
                        .iter()
                        .map(card)
                        .collect::<io::Result<_>>()?,
                    next: cursor(&result)?,
                })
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
}
