//! Site-scoped create screens for desktop Tasks. The selected account, project,
//! issue type and writable fields are rechecked before the one create request.

mod fields;
pub use fields::{Choice, Draft, Field, Input, Screen};

use super::{Create, Jira, id, invalid, key, project};
use serde_json::Value;
use std::{collections::HashSet, io, path::Path};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub site: String,
    pub cloud_id: Option<String>,
    pub server: bool,
    pub user: String,
    pub display_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub key: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueType {
    pub id: String,
    pub name: String,
    pub subtask: bool,
}

pub struct Catalog {
    pub account: Account,
    pub projects: Vec<Project>,
}

#[derive(Debug)]
pub enum Submission {
    Created { key: String, url: String },
    Blocked(String),
    Unconfirmed(String),
}

fn changed() -> io::Error {
    invalid(
        "The Jira account, project or create screen changed. Reload the form and check your selections.",
    )
}

fn required(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid("Missing Jira metadata."))
}

fn number(value: &Value) -> io::Result<String> {
    let value = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|n| n.to_string()))
        .ok_or_else(changed)?;
    id(&value)?;
    Ok(value)
}

/// Jira Cloud uses issueTypes or fields, and Data Center can use values or a
/// map keyed by field ID. Refuse missing pages before exposing the create form.
fn collect(
    key: &str,
    mut fetch: impl FnMut(u32, u32) -> io::Result<Value>,
) -> io::Result<Vec<Value>> {
    let mut all = vec![];
    let mut size = 0;
    for _ in 0..100 {
        let start = all.len();
        let mut page = fetch(start as u32, 100)?;
        if page["startAt"].as_u64().is_some_and(|n| n != start as u64) {
            return Err(changed());
        }
        let entries = page.as_object_mut().ok_or_else(changed)?;
        let rows = entries
            .remove("values")
            .or_else(|| entries.remove(key))
            .ok_or_else(changed)?;
        let rows = match rows {
            Value::Array(rows) => rows,
            Value::Object(map) if key == "fields" => map
                .into_iter()
                .map(|(id, mut row)| {
                    if let Some(object) = row.as_object_mut() {
                        object.entry("fieldId").or_insert(id.into());
                    }
                    row
                })
                .collect(),
            _ => {
                return Err(invalid(
                    "Jira did not return the requested create metadata.",
                ));
            }
        };
        let n = rows.len();
        if n > 100 {
            return Err(invalid("Jira returned an oversized page."));
        }
        size += serde_json::to_vec(&rows)?.len();
        if size > 8 * 1024 * 1024 {
            return Err(invalid("Jira create metadata exceeds 8 MiB."));
        }
        all.extend(rows);
        let total = page["total"].as_u64();
        let last = page["isLast"].as_bool();
        let count = all.len() as u64;
        if total.is_some_and(|n| n < count || last.is_some_and(|last| last != (n == count))) {
            return Err(changed());
        }
        let limit = page["maxResults"]
            .as_u64()
            .filter(|n| *n > 0)
            .unwrap_or(100)
            .min(100);
        if last.unwrap_or_else(|| total.map_or((n as u64) < limit, |n| n == count)) {
            return Ok(all);
        }
        if n == 0 {
            return Err(invalid("Jira returned an incomplete metadata page."));
        }
    }
    Err(invalid("Jira create metadata exceeds 100 pages."))
}

impl Project {
    fn parse(row: &Value) -> io::Result<Self> {
        let key = project(required(&row["key"])?)?;
        if super::numeric(&key) {
            return Err(invalid("Expected a Jira project key."));
        }
        Ok(Self {
            id: number(&row["id"])?,
            name: row["name"].as_str().unwrap_or(&key).to_owned(),
            key,
        })
    }
}

impl Catalog {
    pub fn read(path: &Path, site: Option<&str>) -> io::Result<Self> {
        let client = Jira::for_path(path, site)?;
        let account = Account::read(&client)?;
        let mut seen = HashSet::new();
        let mut projects = vec![];
        for row in collect("values", |start, limit| client.projects(start, limit))? {
            let project = Project::parse(&row)?;
            if !seen.insert(project.id.clone()) {
                return Err(changed());
            }
            projects.push(project);
        }
        projects.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(Self { account, projects })
    }
}

impl Account {
    fn read(api: &Jira) -> io::Result<Self> {
        let me = api.test_connection()?;
        let user = required(&me["accountId"])?;
        Ok(Self {
            site: api.site.clone(),
            cloud_id: api.cloud.clone(),
            server: api.is_server(),
            user: user.to_owned(),
            display_name: me["displayName"].as_str().unwrap_or(user).to_owned(),
        })
    }

    fn client(&self, path: &Path) -> io::Result<Jira> {
        let api = Jira::for_path(path, Some(&self.site))?;
        if Self::read(&api)? != *self {
            return Err(changed());
        }
        Ok(api)
    }

    pub fn types(&self, path: &Path, project: &Project) -> io::Result<Vec<IssueType>> {
        types(&self.client(path)?, project)
    }

    pub fn screen(&self, path: &Path, project: &Project, kind: &IssueType) -> io::Result<Screen> {
        let api = self.client(path)?;
        screen(&api, self, project, kind)
    }
}

fn types(api: &Jira, project: &Project) -> io::Result<Vec<IssueType>> {
    let mut seen = HashSet::new();
    collect("issueTypes", |start, limit| {
        api.types(id(&project.id)?, start, limit)
    })?
    .into_iter()
    .map(|v| {
        let id = number(&v["id"])?;
        if !seen.insert(id.clone()) {
            return Err(changed());
        }
        Ok(IssueType {
            id,
            name: required(&v["name"])?.to_owned(),
            subtask: v["subtask"] == true,
        })
    })
    .collect()
}

fn screen(
    api: &Jira,
    account: &Account,
    project: &Project,
    kind: &IssueType,
) -> io::Result<Screen> {
    let fields = collect("fields", |start, limit| {
        api.fields(id(&project.id)?, id(&kind.id)?, start, limit)
    })?;
    Screen::from_metadata(account, project, kind, &fields)
}

impl Screen {
    /// A new issue has no issue key. Ask for users assignable in this project.
    pub fn assignees(&self, path: &Path, query: &str) -> io::Result<Vec<(String, String)>> {
        if !self
            .fields
            .iter()
            .any(|f| f.key == "assignee" && f.input == Input::User)
        {
            return Err(invalid("Assignee is unavailable on this screen."));
        }
        let api = self.account.client(path)?;
        self.assignees_at(&api, query)
    }

    fn assignees_at(&self, api: &Jira, query: &str) -> io::Result<Vec<(String, String)>> {
        if query.trim().is_empty() || query.len() > 4096 {
            return Err(invalid("Enter a name to search."));
        }
        let key = if api.is_server() { "name" } else { "accountId" };
        let rows = api.get(
            "user/assignable/search",
            &[
                ("project", project(&self.project.key)?),
                (
                    if api.is_server() { "username" } else { "query" },
                    query.trim().into(),
                ),
                ("maxResults", "25".into()),
            ],
        )?;
        let values = rows
            .as_array()
            .ok_or_else(|| invalid("Invalid Jira assignee list."))?;
        Ok(values
            .iter()
            .filter(|u| u["active"] != false)
            .filter_map(|user| {
                let id = user[key].as_str().filter(|id| !id.trim().is_empty())?;
                let name = user["displayName"].as_str().unwrap_or(id);
                Some((id.into(), name.into()))
            })
            .take(25)
            .collect())
    }

    pub fn submit(&self, path: &Path, draft: &Draft) -> Submission {
        let client = || Jira::for_path(path, Some(&self.account.site));
        let api = match client() {
            Ok(api) => api,
            Err(e) => return Submission::Blocked(e.to_string()),
        };
        self.submit_at(&api, draft, || {
            client().is_ok_and(|now| {
                now.endpoint == api.endpoint
                    && now.site == api.site
                    && now.email == api.email
                    && now.token == api.token
            })
        })
    }

    fn submit_at(
        &self,
        api: &Jira,
        draft: &Draft,
        still_selected: impl FnOnce() -> bool,
    ) -> Submission {
        let prepare = || -> io::Result<_> {
            let data = self.payload(draft)?;
            if Account::read(api)? != self.account {
                return Err(changed());
            }
            let project =
                Project::parse(&api.get(&format!("project/{}", id(&self.project.id)?), &[])?)?;
            if project.id != self.project.id
                || project.key != self.project.key
                || !types(api, &self.project)?.contains(&self.kind)
            {
                return Err(changed());
            }
            if screen(api, &self.account, &self.project, &self.kind)? != *self || !still_selected()
            {
                return Err(changed());
            }
            Ok(data)
        };
        let (fields, users) = match prepare() {
            Ok(data) => data,
            Err(e) => return Submission::Blocked(e.to_string()),
        };
        let result = api.create(Create {
            project: &self.project.id,
            kind: &self.kind.id,
            title: draft.summary.trim(),
            body: &draft.description,
            fields,
            user_fields: &users,
        });
        match result {
            Ok(value) => {
                let confirmed = value["key"]
                    .as_str()
                    .and_then(|s| key(s).ok())
                    .filter(|key| {
                        key.split_once('-')
                            .is_some_and(|(p, _)| p == self.project.key)
                    });
                match confirmed {
                    Some(key) => Submission::Created {
                        url: format!("{}/browse/{key}", self.account.site),
                        key,
                    },
                    None => Submission::Unconfirmed(
                        "Jira did not confirm an issue in the selected project.".into(),
                    ),
                }
            }
            // `Jira::request` words a definite refusal this way; nothing was created.
            Err(e) if e.to_string().starts_with("Jira returned HTTP") => {
                Submission::Blocked(e.to_string())
            }
            Err(e) => Submission::Unconfirmed(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests;
