//! Read the Jira site selected for this workspace, including Cloud and Data Center.
use super::{
    Job, Start,
    board::{Card, Detail, Page, Pages, field, link, text},
    controls, theme,
};
use eframe::egui::{self, Ui};
use ruca_workspace::{
    jira::{self, Filter, Jira},
    references::Reference,
};
use serde_json::Value;
use std::{io, path::Path};

mod create;

const SIZE: u32 = 36;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Preset {
    #[default]
    Assigned,
    Reported,
    Active,
    Done,
    Custom,
}

impl Preset {
    fn name(self) -> &'static str {
        match self {
            Self::Assigned => "Assigned to me",
            Self::Reported => "Reported by me",
            Self::Active => "Active",
            Self::Done => "Done",
            Self::Custom => "JQL",
        }
    }

    fn scoped(self, project: &str) -> io::Result<String> {
        let project = jira::project(project.trim())?;
        let clause = match self {
            Self::Assigned => "assignee = currentUser() AND statusCategory != Done",
            Self::Reported => "reporter = currentUser() AND statusCategory != Done",
            Self::Active => "statusCategory != Done",
            Self::Done => "assignee = currentUser() AND statusCategory = Done",
            Self::Custom => return Err(io::Error::other("Choose a project preset.")),
        };
        Ok(format!(
            "project = {project} AND {clause} ORDER BY updated DESC"
        ))
    }
}

#[derive(Clone, Default)]
struct Query {
    mode: Preset,
    project: String,
    jql: String,
    site: Option<String>,
}

impl Query {
    fn run(&self, path: &Path, after: Option<&str>) -> io::Result<Page> {
        let client = Jira::for_path(path, self.site.as_deref())?;
        let result = if self.mode == Preset::Custom {
            client.search(self.jql.trim(), SIZE, after)?
        } else if !self.project.trim().is_empty() {
            client.search(&self.mode.scoped(&self.project)?, SIZE, after)?
        } else {
            let filter = match self.mode {
                Preset::Assigned => Filter::Assigned,
                Preset::Reported => Filter::Reported,
                Preset::Active => Filter::All,
                Preset::Done => Filter::Done,
                Preset::Custom => unreachable!(),
            };
            client.list(filter, SIZE, after)?
        };
        parse_page(&result, &field(&client.connection()["site"])?)
    }
}

fn card(value: &Value, site: &str) -> io::Result<Card> {
    let fields = &value["fields"];
    let key = field(&value["key"])?.to_ascii_uppercase();
    let (project, number) = key
        .rsplit_once('-')
        .ok_or_else(|| io::Error::other("Invalid Jira issue key."))?;
    jira::project(project)?;
    if number.is_empty() || !number.bytes().all(|c| c.is_ascii_digit()) {
        return Err(io::Error::other("Invalid Jira issue number."));
    }
    let id = field(&value["id"])?;
    let user = text(&fields["assignee"]["displayName"]);
    let status = text(&fields["status"]["name"]);
    Ok(Card {
        // The same key can exist on different sites or be reused after moving a project.
        id: serde_json::to_string(&(site, &key, id))?,
        url: link(&format!("{site}/browse/{key}")),
        key,
        title: text(&fields["summary"]).to_owned(),
        status: if status.is_empty() {
            "No status"
        } else {
            status
        }
        .to_owned(),
        assignee: if user.is_empty() { "Unassigned" } else { user }.to_owned(),
        finished: fields["status"]["statusCategory"]["key"] == "done",
        due: text(&fields["duedate"]).parse().ok(),
    })
}

fn parse_page(data: &Value, site: &str) -> io::Result<Page> {
    let rows = data["issues"]
        .as_array()
        .ok_or_else(|| io::Error::other("Jira did not return an issue page."))?;
    Ok(Page {
        cards: rows
            .iter()
            .map(|v| card(v, site))
            .collect::<io::Result<_>>()?,
        next: data["nextPageToken"].as_str().map(str::to_owned),
    })
}

// Cloud returns Atlassian Document Format. Data Center can return a plain string.
fn body(data: &Value) -> String {
    fn render(node: &Value, out: &mut String) {
        match text(&node["type"]) {
            "text" => out.push_str(node["text"].as_str().unwrap_or_default()),
            "hardBreak" => out.push('\n'),
            "mention" => out.push_str(text(&node["attrs"]["text"])),
            "emoji" => out.push_str(text(&node["attrs"]["shortName"])),
            "inlineCard" => out.push_str(text(&node["attrs"]["url"])),
            _ => {
                if let Some(content) = node["content"].as_array() {
                    for child in content {
                        render(child, out);
                    }
                }
                if matches!(
                    text(&node["type"]),
                    "paragraph" | "heading" | "codeBlock" | "tableRow"
                ) {
                    out.push('\n');
                }
            }
        }
    }
    if let Some(s) = data.as_str() {
        return s.to_owned();
    }
    let mut out = String::new();
    render(data, &mut out);
    out.trim_end().to_owned()
}

pub(super) fn detail(path: &Path, identity: &str) -> io::Result<Detail> {
    let (site, key, _id): (String, String, String) = serde_json::from_str(identity)?;
    let client = Jira::for_path(path, Some(&site))?;
    let issue = client.issue(&key)?;
    parse_detail(&issue, &field(&client.connection()["site"])?)
}

fn parse_detail(issue: &Value, site: &str) -> io::Result<Detail> {
    let fields = &issue["fields"];
    let comment = &fields["comment"];
    let comments: Vec<_> = comment["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            (
                text(&row["author"]["displayName"]).to_owned(),
                body(&row["body"]),
            )
        })
        .collect();
    let more_comments = comment["total"]
        .as_u64()
        .is_some_and(|count| count > comments.len() as u64);
    Ok(Detail {
        card: card(issue, site)?,
        description: body(&fields["description"]),
        comments,
        more_comments,
        linear: None,
    })
}

/// An issue URL, an issue key, or words in the issue's text.
pub(super) fn find(path: &Path, query: &str) -> io::Result<Vec<Card>> {
    let client = Jira::for_path(path, None)?;
    let site = field(&client.connection()["site"])?;
    let link = Reference::parse(query)
        .ok()
        .filter(|link| link.provider == "jira");
    if let Some(link) = link {
        return Ok(vec![card(
            &client.issue(&linked_key(&link, &site)?)?,
            &site,
        )?]);
    }
    let search =
        |jql: &str| Ok::<_, io::Error>(parse_page(&client.search(jql, SIZE, None)?, &site)?.cards);
    // Jira rejects a key it does not have. Such text, `utf-8` for one, can still match as words,
    // and any other failure comes back from that search.
    if let Some(jql) = key_jql(query)
        && let Ok(cards) = search(&jql)
        && !cards.is_empty()
    {
        return Ok(cards);
    }
    text_jql(query).map_or(Ok(vec![]), |jql| search(&jql))
}

fn linked_key(link: &Reference, site: &str) -> io::Result<String> {
    link.url
        .strip_prefix(site)
        .and_then(|path| path.strip_prefix("/browse/"))
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("This Jira site is not connected."))
}

fn key_jql(query: &str) -> Option<String> {
    let (project, number) = query.split_once('-')?;
    let project = jira::project(project).ok()?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        .then(|| format!("key = \"{project}-{number}\""))
}

/// Jira's text index drops this punctuation, and a quote must not end the JQL string.
fn text_jql(query: &str) -> Option<String> {
    let words = query
        .replace(
            |c: char| c.is_control() || r#"+-&|!(){}[]^"~*?:\/"#.contains(c),
            " ",
        )
        .to_lowercase();
    let words: Vec<_> = words.split_whitespace().collect();
    // Jira does not split a term with a wildcard: `c#*` would match nothing.
    let plain = words
        .last()?
        .chars()
        .all(|c| c.is_alphanumeric() || c == '\'');
    Some(format!(
        "text ~ \"{}{}\"",
        words.join(" "),
        if plain { "*" } else { "" }
    ))
}

struct Saved {
    site: String,
    filters: Vec<(String, String)>,
    truncated: bool,
}
fn saved(path: &Path) -> io::Result<Saved> {
    let client = Jira::for_path(path, None)?;
    let site = field(&client.connection()["site"])?;
    let result = client.favourites()?;
    let filters = result["filters"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| Ok((field(&f["name"])?, field(&f["jql"])?)))
        .collect::<io::Result<_>>()?;
    Ok(Saved {
        site,
        filters,
        truncated: result["truncated"] == true,
    })
}

#[derive(Default)]
pub(super) struct Tasks {
    applied: Query,
    draft: Query,
    pub(super) pages: Pages,
    filters: Option<io::Result<Saved>>,
    loading: Option<Job<Saved>>,
    creation: create::Dialog,
}

impl Tasks {
    /// Drops what can be read again and keeps a draft and an unanswered create.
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
    pub(super) fn drafting(summary: &str) -> Self {
        Self {
            creation: create::Dialog::drafting(summary),
            ..Default::default()
        }
    }

    #[cfg(test)]
    pub(super) fn draft_title(&self) -> &str {
        self.creation.draft_title()
    }

    fn apply(&mut self) {
        self.draft.project = self.draft.project.trim().to_ascii_uppercase();
        self.applied = self.draft.clone();
        if self.applied.mode != Preset::Custom {
            self.applied.site = None;
            self.applied.jql.clear();
        }
        self.pages.reset();
    }

    fn load_filters(&mut self, ui: &Ui, path: &Path) {
        let path = path.to_owned();
        self.loading = Some(Job::start(ui.ctx(), move || saved(&path)));
    }

    pub(super) fn toolbar(&mut self, ui: &mut Ui, _path: &Path) {
        if !self.pages.reading() {
            if let Some(data) = self.loading.as_ref().and_then(Job::poll) {
                self.loading = None;
                self.filters = Some(data);
            }
            let before = self.draft.mode;
            let chooser = egui::ComboBox::from_id_salt("jira-presets")
                .selected_text(self.draft.mode.name())
                .width(122.0)
                .show_ui(ui, |ui| {
                    for mode in [
                        Preset::Assigned,
                        Preset::Reported,
                        Preset::Active,
                        Preset::Done,
                        Preset::Custom,
                    ] {
                        ui.selectable_value(&mut self.draft.mode, mode, mode.name());
                    }
                });
            controls::name(&chooser.response, "Filter");
            if before != self.draft.mode && self.draft.mode != Preset::Custom {
                self.apply();
            }
            self.pages.layout.picker(ui);
        }
        if super::refresh(ui, !self.pages.busy()) {
            self.pages.refresh();
            self.filters = None;
        }
    }

    fn saved_menu(&mut self, ui: &mut Ui, path: &Path) {
        let mut chosen = None;
        let mut load = false;
        ui.menu_button("Saved filters", |ui| {
            ui.set_max_width(350.0);
            if self.loading.is_some() {
                crate::motion::spinner(ui);
                return;
            }
            match &self.filters {
                None => {
                    load = true;
                    crate::motion::spinner(ui);
                }
                Some(Err(error)) => {
                    ui.label(error.to_string());
                    load = ui.button("Retry").clicked();
                }
                Some(Ok(saved)) => {
                    if saved.filters.is_empty() {
                        ui.weak("No favorite filters in Jira.");
                    }
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for (index, (name, jql)) in saved.filters.iter().enumerate() {
                                let clicked = ui
                                    .push_id(index, |ui| {
                                        ui.button(name).on_hover_text(jql).clicked()
                                    })
                                    .inner;
                                if clicked {
                                    chosen = Some((saved.site.clone(), jql.clone()));
                                    ui.close();
                                }
                            }
                        });
                    if saved.truncated {
                        ui.weak("Only the first available filters are shown.");
                    }
                    load = ui.button("Reload filters").clicked();
                }
            }
        });
        if load {
            self.load_filters(ui, path);
        }
        if let Some((site, jql)) = chosen {
            self.draft = Query {
                mode: Preset::Custom,
                site: Some(site),
                jql,
                ..Default::default()
            };
            self.apply();
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        markdown: &mut egui_commonmark::CommonMarkCache,
    ) -> (Option<Start>, Option<String>) {
        let mut created_url = None;
        if !self.pages.reading() {
            controls::toolbar_rows(ui, theme::palette(ui.ctx()).card, |ui| {
                created_url = self.creation.button(ui, path, &self.applied);
                self.saved_menu(ui, path);
                let custom = self.draft.mode == Preset::Custom;
                let input = if custom {
                    &mut self.draft.jql
                } else {
                    &mut self.draft.project
                };
                // The field, and Apply after it.
                controls::row_for(ui, 200.0 + 82.0);
                let width = (ui.available_size_before_wrap().x - 82.0).max(56.0);
                let response = ui.add(
                    egui::TextEdit::singleline(input)
                        .id_salt(("jira-query", path, custom))
                        .desired_width(width)
                        .hint_text(if custom {
                            "Enter a JQL query"
                        } else {
                            "Project key · leave empty for all projects"
                        }),
                );
                crate::find::page_field(&response, input);
                let ready = !custom || !self.draft.jql.trim().is_empty();
                if controls::ghost_button(ui, ready, if custom { "Run" } else { "Apply" }).clicked()
                    || (ready
                        && response.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    self.apply();
                }
            });
            if self.draft.mode != self.applied.mode
                || self.draft.project != self.applied.project
                || (self.draft.mode == Preset::Custom && self.draft.jql != self.applied.jql)
            {
                ui.weak("Showing previous results until you apply the new query.");
            }
        }
        if self.creation.show(ui.ctx(), path, &self.applied) {
            self.pages.reset();
        }
        let query = self.applied.clone();
        let (start, url) = self.pages.show(
            ui,
            path,
            markdown,
            "Jira",
            move |path, after| query.run(path, after),
            detail,
        );
        (start, created_url.or(url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scope_normalizes_keys_and_jql_drafts_stay_bound_to_the_saved_filter_site() {
        assert_eq!(
            Preset::Reported.scoped("  dev_1 ").unwrap(),
            "project = DEV_1 AND reporter = currentUser() AND statusCategory != Done ORDER BY updated DESC"
        );
        assert!(Preset::Active.scoped("A OR status = Open").is_err());
        let mut tasks = Tasks {
            draft: Query {
                mode: Preset::Custom,
                jql: "project = LP".to_owned(),
                site: Some("https://app.atlassian.net".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        tasks.apply();
        tasks.draft.jql = "project = R".into();
        assert_eq!(tasks.applied.jql, "project = LP");
        tasks.draft.mode = Preset::Done;
        tasks.apply();
        assert!(tasks.applied.site.is_none() && tasks.applied.jql.is_empty());
        tasks.draft.mode = Preset::Custom;
        tasks.apply();
        assert_eq!(
            tasks.applied.site.as_deref(),
            Some("https://app.atlassian.net")
        );
        assert_eq!(tasks.applied.jql, "project = R");
    }

    #[test]
    fn a_dialog_search_cannot_leave_its_jql_string_or_the_connected_site() -> io::Result<()> {
        assert_eq!(key_jql("dev-31").as_deref(), Some("key = \"DEV-31\""));
        for text in ["dev", "dev-31 fix", "dev-", "a\"b-1"] {
            assert!(key_jql(text).is_none(), "{text}");
        }
        assert_eq!(
            text_jql(r#"Log in" OR project = "X\"#).as_deref(),
            Some(r#"text ~ "log in or project = x*""#)
        );
        assert_eq!(text_jql("use c#").as_deref(), Some(r#"text ~ "use c#""#));
        assert!(text_jql(" \"* ").is_none());
        let link = Reference::parse("https://team.atlassian.net/browse/dev-31?focused=1")?;
        assert_eq!(linked_key(&link, "https://team.atlassian.net")?, "DEV-31");
        assert!(linked_key(&link, "https://other.atlassian.net").is_err());
        Ok(())
    }

    #[test]
    fn cards_pin_site_number_and_key_and_preserve_the_server_context() -> io::Result<()> {
        let site = "https://tracker.example.org/jira";
        let mut record = json!({"key":"dev-31","id":"42","fields":{"summary":"Hello","duedate":"2026-12-17","status":{"name":"Closed","statusCategory":{"key":"done"}}}});
        let listing = parse_page(
            &json!({"issues":[record.clone()],"nextPageToken":"next"}),
            site,
        )?;
        let row = &listing.cards[0];
        assert_eq!(row.key, "DEV-31");
        assert_eq!(row.due.unwrap().to_string(), "2026-12-17");
        assert_eq!(row.assignee, "Unassigned");
        assert!(row.finished);
        assert_eq!(
            row.url.as_deref(),
            Some("https://tracker.example.org/jira/browse/DEV-31")
        );
        assert_eq!(listing.next.as_deref(), Some("next"));
        assert_ne!(row.id, card(&record, "https://other.example.org")?.id);
        record["id"] = json!("43");
        assert_ne!(row.id, card(&record, site)?.id);
        record["key"] = json!("DEV-1/../99");
        assert!(card(&record, site).is_err());
        Ok(())
    }

    #[test]
    fn cloud_documents_and_server_text_keep_their_paragraphs_and_partial_comment_indicator()
    -> io::Result<()> {
        let description = json!({"type":"doc","content":[
            {"type":"paragraph","content":[{"type":"text","text":"Hello "},{"type":"mention","attrs":{"text":"@Ada"}}]},
            {"type":"paragraph","content":[{"type":"text","text":"한글"},{"type":"hardBreak"},{"type":"text","text":"last"}]}]});
        let data = json!({"key":"OPS-2","id":"12","fields":{
            "description":description,
            "comment":{"total":2,"comments":[{"body":"**plain**","author":{"displayName":"Ada"}}]}
        }});
        let detail = parse_detail(&data, "https://tenant.atlassian.net")?;
        assert_eq!(detail.description, "Hello @Ada\n한글\nlast");
        assert_eq!(
            detail.comments,
            vec![("Ada".to_string(), "**plain**".to_string())]
        );
        assert!(detail.more_comments);
        Ok(())
    }
}
