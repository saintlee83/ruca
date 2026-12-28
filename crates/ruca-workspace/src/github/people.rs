//! Labels, assignees, requested reviewers, the issue state and the text of a pull request,
//! edited from the page of one item. Each call sends one difference, never a whole list or
//! item, so that other people's changes survive.

pub mod choose;
pub mod comments;

use super::{
    HttpFailure, PullAction, access, check_body, invalid,
    issues::{Remote, Target, create::ASSIGNEE_LIMIT},
    lookup::page_rows,
    manage::{GraphFailure, graph_operation, node_id, validate_reviewers},
    pull_details::Revision,
    read_json, remote_slug, request,
};
use crate::accounts::Access;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Method;
use serde_json::{Value, json};
use std::{io, path::Path};

const ACCEPT: &str = "application/vnd.github+json";
const DUPLICATE: &str = "mutation($issue:ID!,$original:ID!){closeIssue(input:{issueId:$issue,stateReason:DUPLICATE,duplicateIssueId:$original}){issue{id}}}";
const REVIEWER_LIMIT: usize = 15;
/// Pages of 100 names that a picker reads.
const CHOICE_PAGES: u32 = 30;

/// The item on screen, with the account that read its page or list. That is the one that may
/// change it from there.
#[derive(Clone)]
pub enum Item {
    Issue(Target, Remote, Option<Box<Access>>),
    Pull(Revision, Option<Box<Access>>),
    Listed(Listed, Option<Box<Access>>),
}

/// A pull request as a list has it. A search result does not name its commits.
#[derive(Clone)]
pub struct Listed {
    repo: String,
    number: u64,
    node: String,
}

impl Listed {
    pub fn from_item(item: &Value) -> Option<Self> {
        let repo = item["base"]["repo"]["full_name"].as_str().or_else(|| {
            item["pull_request"].as_object()?;
            let url = item["repository_url"].as_str()?;
            url.strip_prefix("https://api.github.com/repos/")
        })?;
        (remote_slug(repo)? == repo).then_some(Self {
            repo: repo.to_owned(),
            number: item["number"].as_u64().filter(|n| *n > 0)?,
            node: item["node_id"]
                .as_str()
                .filter(|id| node_id(id))?
                .to_owned(),
        })
    }

    fn check_pull(&self, item: &Value) -> io::Result<()> {
        if Self::from_item(item).is_some_and(|other| {
            self.node == other.node
                && self.number == other.number
                && self.repo.eq_ignore_ascii_case(&other.repo)
        }) {
            return Ok(());
        }
        Err(invalid("GitHub returned a different pull request."))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Label,
    Assignee,
    Reviewer,
    Team,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Completed,
    NotPlanned,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Add(Kind, String),
    Remove(Kind, String),
    Close(Reason),
    /// Closes the issue as a duplicate of another issue in its repository.
    Duplicate(u64),
    Reopen,
    /// New text for the item. `before` is the text the user saw while writing it.
    Edit {
        part: Part,
        before: String,
        after: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Title,
    Description,
}

impl Part {
    fn field(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Description => "body",
        }
    }

    /// The text of an item from the REST API. An empty description is null there.
    pub fn of(self, item: &Value) -> &str {
        item[self.field()].as_str().unwrap_or_default()
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Description => "description",
        }
    }
}

#[derive(Default)]
pub struct Choices {
    pub names: Vec<String>,
    /// The repository has more names than were read.
    pub cut: bool,
}

/// The names an issue or pull request from the REST API carries.
pub fn names(item: &Value, kind: Kind) -> Vec<String> {
    let (list, name) = match kind {
        Kind::Label => ("labels", "name"),
        Kind::Assignee => ("assignees", "login"),
        Kind::Reviewer => ("requested_reviewers", "login"),
        Kind::Team => ("requested_teams", "slug"),
    };
    let rows = item[list].as_array().into_iter().flatten();
    rows.filter_map(|row| row[name].as_str().map(str::to_owned))
        .collect()
}

/// GitHub compares label names and logins without case.
pub fn has(names: &[String], name: &str) -> bool {
    let name = name.to_lowercase();
    names.iter().any(|other| other.to_lowercase() == name)
}

impl Reason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::NotPlanned => "not_planned",
        }
    }
}

/// GitHub can return other line ends and drop space at the end of a text.
fn same_text(a: &str, b: &str) -> bool {
    let clean = |text: &str| text.replace("\r\n", "\n").trim_end().to_owned();
    clean(a) == clean(b)
}

impl Change {
    /// Whether the item from the REST API is as this change makes it.
    pub fn applied(&self, item: &Value) -> bool {
        match self {
            Self::Add(kind, name) => has(&names(item, *kind), name),
            Self::Remove(kind, name) => !has(&names(item, *kind), name),
            Self::Close(reason) => {
                item["state"] == "closed" && item["state_reason"] == reason.as_str()
            }
            Self::Duplicate(_) => item["state"] == "closed" && item["state_reason"] == "duplicate",
            Self::Reopen => item["state"] == "open",
            Self::Edit { part, after, .. } => same_text(part.of(item), after),
        }
    }

    pub fn check(&self) -> io::Result<()> {
        match self {
            Self::Add(Kind::Label, name) | Self::Remove(Kind::Label, name) => {
                // A URL drops the segments "." and "..", encoded or not. Removing the
                // label "." would then remove every label.
                if name.trim().is_empty()
                    || name.len() > 1024
                    || name.chars().any(char::is_control)
                    || matches!(name.as_str(), "." | "..")
                {
                    return Err(invalid("Change this label on GitHub."));
                }
                Ok(())
            }
            Self::Add(_, login) | Self::Remove(_, login) => {
                validate_reviewers(std::slice::from_ref(login), &[])
            }
            Self::Duplicate(0) => Err(invalid("Use a positive issue number.")),
            Self::Close(_) | Self::Duplicate(_) | Self::Reopen => Ok(()),
            Self::Edit {
                part: Part::Title,
                after,
                ..
            } => {
                // GitHub's own limit.
                if after.is_empty()
                    || after.trim() != after
                    || after.chars().count() > 256
                    || after.chars().any(char::is_control)
                {
                    return Err(invalid("Use a single-line title of 1 to 256 characters."));
                }
                Ok(())
            }
            Self::Edit { after, .. } => check_body(after, true),
        }
    }
}

pub(super) fn changed() -> io::Error {
    invalid("The GitHub repository or account changed, so nothing was sent. Refresh this page.")
}

impl Item {
    fn remote(&self) -> Remote {
        match self {
            Self::Issue(_, remote, _) => *remote,
            Self::Pull(..) | Self::Listed(..) => Remote::Origin,
        }
    }

    pub fn url(&self) -> String {
        match self {
            Self::Issue(target, ..) => target.url(),
            Self::Pull(revision, _) => revision.url(),
            Self::Listed(pull, _) => {
                format!("https://github.com/{}/pull/{}", pull.repo, pull.number)
            }
        }
    }

    pub fn repository(&self) -> &str {
        match self {
            Self::Issue(target, ..) => target.repository(),
            Self::Pull(revision, _) => &revision.repo,
            Self::Listed(pull, _) => &pull.repo,
        }
    }

    fn selection(&self, path: &Path) -> io::Result<super::instance::Selection> {
        let remote = match self {
            Self::Issue(_, remote, _) => *remote,
            Self::Pull(..) | Self::Listed(..) => Remote::with(path, self.repository()),
        };
        let selected = remote.reach(path, self.repository())?;
        if !selected.target.slug.eq_ignore_ascii_case(self.repository()) {
            return Err(changed());
        }
        Ok(selected)
    }

    /// The selected account must be the one that read the item.
    fn check_account(&self, path: &Path) -> io::Result<()> {
        let (Self::Issue(.., reviewed) | Self::Pull(_, reviewed) | Self::Listed(_, reviewed)) =
            self;
        let unread = matches!(self, Self::Issue(target, ..) if !target.known());
        if unread || reviewed.as_deref() != Some(&access(path)?) {
            return Err(self.remote().changed());
        }
        Ok(())
    }

    /// Reads the labels or the people that can be chosen for this item.
    pub fn choices(&self, path: &Path, kind: Kind) -> io::Result<Choices> {
        let selected = self.selection(path)?;
        // The repository may be a private one of the other account.
        if self.remote() == Remote::Project {
            self.check_account(path)?;
        }
        choices_at(&selected.target.base, selected.token.as_deref(), kind)
    }

    /// Sends at most one request that writes. Returns the item as it is after the change.
    pub fn change(&self, path: &Path, change: &Change) -> io::Result<Value> {
        let selected = self.selection(path)?;
        self.check_account(path)?;
        self.change_at(
            &selected.target.base,
            selected.token.as_deref(),
            change,
            || self.selection(path).is_ok_and(|now| now == selected),
        )
    }

    fn read(&self, base: &str, token: Option<&str>) -> io::Result<Value> {
        let pull = |number| PullAction::Show(number).send(&format!("{base}/pulls"), token);
        match self {
            Self::Issue(target, ..) => {
                let path = format!("/issues/{}", target.number);
                let item = read_json(request(Method::GET, base, &path, ACCEPT, None, token)?)?;
                target.check_issue(&item)?;
                Ok(item)
            }
            Self::Pull(revision, _) => {
                let item = pull(revision.number)?;
                revision.check_pull(&item)?;
                Ok(item)
            }
            Self::Listed(listed, _) => {
                let item = pull(listed.number)?;
                listed.check_pull(&item)?;
                Ok(item)
            }
        }
    }

    pub fn number(&self) -> u64 {
        match self {
            Self::Issue(target, ..) => target.number,
            Self::Pull(revision, _) => revision.number,
            Self::Listed(pull, _) => pull.number,
        }
    }

    pub(super) fn change_at(
        &self,
        base: &str,
        token: Option<&str>,
        change: &Change,
        still_selected: impl FnOnce() -> bool,
    ) -> io::Result<Value> {
        change.check()?;
        if token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Configure a GitHub account, GH_TOKEN or GITHUB_TOKEN to change this item.",
            ));
        }
        let unsent = |error: io::Error| {
            io::Error::new(
                error.kind(),
                format!("Could not check this item, so nothing was sent. {error}"),
            )
        };
        let before = self.read(base, token).map_err(unsent)?;
        // One closed as a duplicate already may name another issue.
        if change.applied(&before) && !matches!(change, Change::Duplicate(_)) {
            return Ok(before);
        }
        let number = self.number();
        let member = |add: bool| if add { Method::POST } else { Method::DELETE };
        let (method, suffix, body) = match (self, change) {
            (_, Change::Add(Kind::Label, name)) => {
                // GitHub creates a label that does not exist, such as one deleted a moment ago.
                let label = format!("/labels/{}", utf8_percent_encode(name, NON_ALPHANUMERIC));
                request(Method::GET, base, &label, ACCEPT, None, token).map_err(|error| {
                    if status(&error) == Some(404) {
                        invalid("The repository no longer has this label. Nothing was sent.")
                    } else {
                        unsent(error)
                    }
                })?;
                let body = json!({"labels":[name]});
                (Method::POST, format!("/issues/{number}/labels"), Some(body))
            }
            (_, Change::Remove(Kind::Label, name)) => {
                let name = utf8_percent_encode(name, NON_ALPHANUMERIC);
                let path = format!("/issues/{number}/labels/{name}");
                (Method::DELETE, path, None)
            }
            (_, Change::Add(Kind::Assignee, login) | Change::Remove(Kind::Assignee, login)) => {
                let add = matches!(change, Change::Add(..));
                if add && names(&before, Kind::Assignee).len() >= ASSIGNEE_LIMIT {
                    return Err(invalid("GitHub allows up to 10 assignees."));
                }
                let path = format!("/issues/{number}/assignees");
                (member(add), path, Some(json!({"assignees":[login]})))
            }
            (Self::Pull(..), Change::Add(kind, name) | Change::Remove(kind, name)) => {
                if before["state"] != "open" {
                    return Err(invalid(
                        "The pull request is no longer open, so its reviewers were not changed.",
                    ));
                }
                let add = matches!(change, Change::Add(..));
                let requested =
                    names(&before, Kind::Reviewer).len() + names(&before, Kind::Team).len();
                if add && requested >= REVIEWER_LIMIT {
                    return Err(invalid("You can request up to 15 reviewers."));
                }
                let (users, teams) = if *kind == Kind::Team {
                    (vec![], vec![name])
                } else {
                    (vec![name], vec![])
                };
                let path = format!("/pulls/{number}/requested_reviewers");
                let body = json!({"reviewers":users,"team_reviewers":teams});
                (member(add), path, Some(body))
            }
            (Self::Issue(target, ..), Change::Close(_) | Change::Duplicate(_) | Change::Reopen)
                if target.is_pull() =>
            {
                return Err(invalid(
                    "Change the state of a pull request on its own page.",
                ));
            }
            (Self::Issue(..), Change::Close(_) | Change::Duplicate(_))
                if before["state"] != "open" =>
            {
                return Err(invalid(
                    "The issue was already closed on GitHub, so nothing was sent. Refresh this page.",
                ));
            }
            (Self::Issue(..), Change::Close(reason)) => {
                let body = json!({"state":"closed","state_reason":reason.as_str()});
                (Method::PATCH, format!("/issues/{number}"), Some(body))
            }
            (Self::Issue(target, ..), Change::Duplicate(other)) => {
                if *other == number {
                    return Err(invalid("Choose a different issue. Nothing was sent."));
                }
                let missing = || {
                    invalid(format!(
                        "#{other} is not an issue of this repository. Nothing was sent."
                    ))
                };
                let path = format!("/issues/{other}");
                let found: Value = request(Method::GET, base, &path, ACCEPT, None, token)
                    .and_then(read_json)
                    .map_err(|error| match status(&error) {
                        Some(404 | 410) => missing(),
                        _ => unsent(error),
                    })?;
                // An issue that was moved to another repository answers from there.
                Target::from_item(&found)
                    .filter(|found| {
                        found.number == *other
                            && found.repository().eq_ignore_ascii_case(target.repository())
                    })
                    .ok_or_else(missing)?;
                let node = |item: &Value| {
                    let id = item["node_id"].as_str().filter(|id| node_id(id));
                    id.map(str::to_owned).ok_or_else(|| {
                        invalid("GitHub returned an incomplete issue, so nothing was sent.")
                    })
                };
                let body = json!({"issue":node(&before)?,"original":node(&found)?});
                (Method::POST, String::new(), Some(body))
            }
            (Self::Issue(..), Change::Reopen) => {
                let body = json!({"state":"open"});
                (Method::PATCH, format!("/issues/{number}"), Some(body))
            }
            (
                Self::Pull(..) | Self::Issue(..),
                Change::Edit {
                    part,
                    before: seen,
                    after,
                },
            ) => {
                if !same_text(part.of(&before), seen) {
                    let name = part.name();
                    return Err(invalid(format!(
                        "The {name} changed on GitHub since this page was read, so nothing was sent. Refresh this page to compare it with yours."
                    )));
                }
                let mut body = json!({});
                body[part.field()] = after.as_str().into();
                let kind = match self {
                    Self::Issue(target, ..) if !target.is_pull() => "issues",
                    _ => "pulls",
                };
                (Method::PATCH, format!("/{kind}/{number}"), Some(body))
            }
            _ => return Err(invalid("This change does not apply to this item.")),
        };
        if !still_selected() {
            return Err(changed());
        }
        let sent = match (change, body) {
            // Only GraphQL takes the other issue.
            (Change::Duplicate(_), Some(ids)) => {
                graph_operation(base, DUPLICATE, None, ids, token).map(drop)
            }
            (_, body) => request(method, base, &suffix, ACCEPT, body, token).map(drop),
        };
        // GitHub leaves out a change the account may not make and still reports
        // success, so only the item itself tells what happened.
        let after = self.read(base, token);
        let message = match (sent, after) {
            (_, Ok(after)) if change.applied(&after) => return Ok(after),
            (Err(error), _)
                if status(&error).is_some_and(|code| code < 500 && code != 408) =>
            {
                format!("GitHub refused this change. {error}")
            }
            (Err(error), Ok(_)) if refused(&error) => format!("GitHub refused this change. {error}"),
            (Ok(_), Ok(_)) => "GitHub accepted the request but did not make this change. Check that the selected account may edit this repository.".into(),
            (Ok(_), Err(error)) => format!(
                "GitHub accepted this change, but the item could not be read again. Refresh this page. {error}"
            ),
            (Err(_), Ok(_)) => "GitHub's reply was lost and the item does not show this change. Refresh this page before you try again.".into(),
            (Err(_), Err(_)) => "GitHub's reply was lost, so it is unknown whether this change was made. Refresh this page before you try again.".into(),
        };
        Err(io::Error::other(message))
    }
}

/// GraphQL answered with an error instead of a result.
fn refused(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<GraphFailure>())
}

fn status(error: &io::Error) -> Option<u16> {
    let cause = error.get_ref()?.downcast_ref::<HttpFailure>()?;
    Some(cause.0)
}

fn choices_at(base: &str, token: Option<&str>, kind: Kind) -> io::Result<Choices> {
    let (list, name) = match kind {
        Kind::Label => ("labels", "name"),
        _ => ("assignees", "login"),
    };
    let mut names = vec![];
    let mut cut = false;
    for page in 1..=CHOICE_PAGES {
        let suffix = format!("/{list}?per_page=100&page={page}");
        let (rows, more) = page_rows(
            request(Method::GET, base, &suffix, ACCEPT, None, token)?,
            100,
        )?;
        let found = rows.iter().filter_map(|row| row[name].as_str());
        names.extend(found.filter(|name| !name.is_empty()).map(str::to_owned));
        cut = more;
        if !more {
            break;
        }
    }
    names.sort_by_cached_key(|name| name.to_lowercase());
    names.dedup();
    Ok(Choices { names, cut })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{Request, serve, serve_raw};

    fn issue(changes: Value) -> Value {
        let mut item = json!({"id":86,"number":7,"title":"File picker","body":null,"state":"open",
            "labels":[{"name":"bug"}],"assignees":[{"login":"lin"}],
            "repository_url":"https://api.github.com/repos/owner/repo"});
        for (key, value) in changes.as_object().unwrap() {
            item[key] = value.clone();
        }
        item
    }

    fn pull(changes: Value) -> Value {
        let mut item = json!({"id":42,"number":7,"state":"open","head":{"sha":"a".repeat(40)},
            "base":{"sha":"b".repeat(40),"repo":{"full_name":"Owner/Repo"}},
            "requested_reviewers":[{"login":"lin"}],"requested_teams":[{"slug":"core"}]});
        for (key, value) in changes.as_object().unwrap() {
            item[key] = value.clone();
        }
        item
    }

    fn on_issue() -> Item {
        Item::Issue(
            Target::from_item(&issue(json!({}))).unwrap(),
            Remote::Origin,
            None,
        )
    }

    fn on_pull() -> Item {
        let revision = Revision::from_item("owner/repo", 7, &pull(json!({}))).unwrap();
        Item::Pull(revision, None)
    }

    fn edit(part: Part, before: &str, after: &str) -> Change {
        Change::Edit {
            part,
            before: before.into(),
            after: after.into(),
        }
    }

    /// Runs one change and returns the requests that write.
    fn run(
        item: &Item,
        change: Change,
        replies: Vec<(u16, Value)>,
        still_selected: bool,
    ) -> (io::Result<Value>, Vec<Request>) {
        let expected = replies.len();
        let replies = replies
            .into_iter()
            .map(|(status, body)| (status, body.to_string()))
            .collect();
        let started = std::time::Instant::now();
        let (result, requests) = serve(replies, |origin| {
            let base = format!("{origin}/repos/owner/repo");
            item.change_at(&base, Some("fixture"), &change, || still_selected)
        });
        assert_eq!(requests.len(), expected, "{change:?}: {result:?}");
        // The server cannot record a surplus request. One would wait for the client's limit.
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        let bearer = "authorization: bearer fixture";
        assert!(requests.iter().all(|r| r.headers.contains(bearer)));
        let writes = requests.into_iter().filter(|r| r.method != "GET").collect();
        (result, writes)
    }

    #[test]
    fn each_change_sends_only_its_own_difference() {
        let (label, person) = ("needs/triage ü?".to_owned(), "ada".to_owned());
        let cases = [
            (
                on_issue(),
                Change::Remove(Kind::Label, "bug".into()),
                vec![
                    (200, issue(json!({}))),
                    (200, json!([])),
                    (200, issue(json!({"labels":[]}))),
                ],
                ("DELETE", "/issues/7/labels/bug", Value::Null),
            ),
            (
                on_issue(),
                Change::Remove(Kind::Label, label.clone()),
                vec![
                    (200, issue(json!({"labels":[{"name":label}]}))),
                    (200, json!([])),
                    (200, issue(json!({"labels":[]}))),
                ],
                (
                    "DELETE",
                    "/issues/7/labels/needs%2Ftriage%20%C3%BC%3F",
                    Value::Null,
                ),
            ),
            (
                on_pull(),
                Change::Add(Kind::Label, label.clone()),
                vec![
                    (200, pull(json!({}))),
                    (200, json!({"name":label})),
                    (200, json!([])),
                    (200, pull(json!({"labels":[{"name":label}]}))),
                ],
                ("POST", "/issues/7/labels", json!({"labels":[label]})),
            ),
            (
                on_issue(),
                Change::Add(Kind::Assignee, person.clone()),
                vec![
                    (200, issue(json!({}))),
                    (201, json!({})),
                    (200, issue(json!({"assignees":[{"login":"Ada"}]}))),
                ],
                ("POST", "/issues/7/assignees", json!({"assignees":["ada"]})),
            ),
            (
                on_pull(),
                Change::Add(Kind::Reviewer, person),
                vec![
                    (200, pull(json!({}))),
                    (201, json!({})),
                    (200, pull(json!({"requested_reviewers":[{"login":"ada"}]}))),
                ],
                (
                    "POST",
                    "/pulls/7/requested_reviewers",
                    json!({"reviewers":["ada"],"team_reviewers":[]}),
                ),
            ),
            (
                on_pull(),
                Change::Remove(Kind::Team, "core".into()),
                vec![
                    (200, pull(json!({}))),
                    (200, json!({})),
                    (200, pull(json!({"requested_teams":[]}))),
                ],
                (
                    "DELETE",
                    "/pulls/7/requested_reviewers",
                    json!({"reviewers":[],"team_reviewers":["core"]}),
                ),
            ),
            (
                on_issue(),
                Change::Close(Reason::NotPlanned),
                vec![
                    (200, issue(json!({}))),
                    (200, json!({})),
                    (
                        200,
                        issue(json!({"state":"closed","state_reason":"not_planned"})),
                    ),
                ],
                (
                    "PATCH",
                    "/issues/7",
                    json!({"state":"closed","state_reason":"not_planned"}),
                ),
            ),
            (
                on_issue(),
                Change::Reopen,
                vec![
                    (200, issue(json!({"state":"closed"}))),
                    (200, json!({})),
                    (200, issue(json!({}))),
                ],
                ("PATCH", "/issues/7", json!({"state":"open"})),
            ),
            (
                on_issue(),
                edit(Part::Title, "File picker", "Choose files"),
                vec![
                    (200, issue(json!({}))),
                    (200, json!({})),
                    (200, issue(json!({"title":"Choose files"}))),
                ],
                ("PATCH", "/issues/7", json!({"title":"Choose files"})),
            ),
            (
                on_pull(),
                edit(Part::Title, "Parser", "Adjust the parser"),
                vec![
                    (200, pull(json!({"title":"Parser","state":"closed"}))),
                    (200, json!({})),
                    (200, pull(json!({"title":"Adjust the parser"}))),
                ],
                ("PATCH", "/pulls/7", json!({"title":"Adjust the parser"})),
            ),
            (
                on_pull(),
                edit(Part::Description, "One\nTwo", ""),
                vec![
                    (200, pull(json!({"title":"Parser","body":"One\r\nTwo\r\n"}))),
                    (200, json!({})),
                    (200, pull(json!({"title":"Parser","body":null}))),
                ],
                ("PATCH", "/pulls/7", json!({"body":""})),
            ),
        ];
        for (item, change, replies, (method, target, body)) in cases {
            let after = replies.last().unwrap().1.clone();
            let (result, writes) = run(&item, change, replies, true);
            assert_eq!(result.unwrap(), after);
            assert_eq!(writes.len(), 1);
            assert_eq!(writes[0].method, method);
            assert_eq!(writes[0].target, format!("/repos/owner/repo{target}"));
            assert_eq!(writes[0].payload, body);
        }
    }

    #[test]
    fn nothing_is_sent_for_another_item_or_a_change_that_no_longer_fits() {
        let ada = |kind| Change::Add(kind, "ada".into());
        let full = |count| json!(vec![json!({"login":"x"}); count]);
        let cases = [
            (on_issue(), ada(Kind::Assignee), issue(json!({"id":87}))),
            (
                on_issue(),
                ada(Kind::Assignee),
                issue(json!({"repository_url":"https://api.github.com/repos/other/repo"})),
            ),
            (on_pull(), ada(Kind::Reviewer), pull(json!({"id":43}))),
            (
                on_pull(),
                ada(Kind::Reviewer),
                pull(json!({"state":"closed"})),
            ),
            (
                on_pull(),
                ada(Kind::Reviewer),
                pull(json!({"requested_reviewers":full(14)})),
            ),
            (
                on_issue(),
                ada(Kind::Assignee),
                issue(json!({"assignees":full(10)})),
            ),
            (
                on_issue(),
                Change::Close(Reason::Completed),
                issue(json!({"state":"closed","state_reason":"duplicate"})),
            ),
            (on_pull(), Change::Close(Reason::Completed), pull(json!({}))),
            (on_issue(), ada(Kind::Reviewer), issue(json!({}))),
        ];
        for (item, change, now) in cases {
            let (result, writes) = run(&item, change, vec![(200, now)], true);
            assert!(result.is_err());
            assert!(writes.is_empty());
        }
        // Someone else made the same change first.
        let added = issue(json!({"assignees":[{"login":"ADA"}]}));
        let (result, writes) = run(&on_issue(), ada(Kind::Assignee), vec![(200, added)], true);
        assert!(result.is_ok() && writes.is_empty());

        let (result, writes) = run(
            &on_issue(),
            ada(Kind::Assignee),
            vec![(200, issue(json!({})))],
            false,
        );
        assert!(result.unwrap_err().to_string().contains("changed"));
        assert!(writes.is_empty());
    }

    #[test]
    fn another_repository_or_account_than_the_page_had_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            crate::git::checked(crate::git::git(dir.path()).args(args).output().unwrap()).unwrap()
        };
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "https://github.com/other/repo"]);
        let change = Change::Add(Kind::Assignee, "ada".into());
        let refused = || {
            for item in [on_pull(), on_issue(), on_list()] {
                let error = item.change(dir.path(), &change).unwrap_err();
                assert_eq!(error.to_string(), changed().to_string());
            }
        };
        refused();
        // A pull request of upstream is changed there, and an issue where its list was from.
        git(&["remote", "add", "upstream", "git@github.com:owner/repo"]);
        for item in [on_pull(), on_list()] {
            let selected = item.selection(dir.path()).unwrap();
            assert_eq!(selected.target.slug, "owner/repo");
        }
        assert!(on_issue().selection(dir.path()).is_err());
        git(&["remote", "remove", "upstream"]);
        // This page has no account, so no selection can match it.
        git(&[
            "remote",
            "set-url",
            "origin",
            "https://github.com/owner/repo",
        ]);
        refused();
        // The item of a project can be anywhere, but not under another account or unread.
        let account = access(dir.path()).unwrap();
        let read = Target::from_item(&issue(json!({}))).unwrap();
        let unread = Target::named("team/app", 7, false).unwrap();
        for item in [
            Item::Issue(read, Remote::Project, None),
            Item::Issue(unread, Remote::Project, Some(Box::new(account))),
        ] {
            let error = item.change(dir.path(), &change).unwrap_err();
            assert!(error.to_string().contains("read this project"), "{error}");
            let error = item.choices(dir.path(), Kind::Label).err().unwrap();
            assert!(error.to_string().contains("read this project"), "{error}");
        }
    }

    #[test]
    fn a_text_that_changed_on_github_is_not_overwritten() {
        let now = || pull(json!({"title":"Theirs","body":"Theirs"}));
        for part in [Part::Title, Part::Description] {
            let change = edit(part, "Old", "Mine");
            let (result, writes) = run(&on_pull(), change, vec![(200, now())], true);
            let error = result.unwrap_err().to_string();
            assert!(error.contains("nothing was sent"), "{error}");
            assert!(writes.is_empty());
            // It has this text already, as after an answer that was lost.
            let change = edit(part, "Old", "Theirs");
            let (result, writes) = run(&on_pull(), change, vec![(200, now())], true);
            assert_eq!(result.unwrap(), now());
            assert!(writes.is_empty());
        }
        for title in [String::new(), " ".into(), "a\nb".into(), "ü".repeat(257)] {
            let change = edit(Part::Title, "Old", &title);
            assert!(run(&on_pull(), change, vec![], true).0.is_err());
        }
        assert!(edit(Part::Title, "", &"ü".repeat(256)).check().is_ok());
        let long = "a".repeat(super::super::MAX_REVIEW_BODY + 1);
        assert!(edit(Part::Description, "", &long).check().is_err());
    }

    #[test]
    fn a_pull_request_of_a_project_is_edited_as_the_item_that_was_read() {
        let read = |changes: Value| {
            let mut item = issue(json!({"pull_request":{}}));
            for (key, value) in changes.as_object().unwrap() {
                item[key] = value.clone();
            }
            item
        };
        let target = Target::read(&read(json!({}))).unwrap();
        assert_eq!(target.url(), "https://github.com/owner/repo/pull/7");
        let item = Item::Issue(target, Remote::Project, None);
        let change = edit(Part::Title, "File picker", "Mine");
        let steps = vec![
            (200, read(json!({}))),
            (200, json!({})),
            (200, read(json!({"title":"Mine"}))),
        ];
        let (result, writes) = run(&item, change, steps, true);
        assert_eq!(result.unwrap()["title"], "Mine");
        assert_eq!(writes[0].method, "PATCH");
        assert_eq!(writes[0].target, "/repos/owner/repo/pulls/7");
        assert_eq!(writes[0].payload, json!({"title":"Mine"}));
        // Its state has its own page, and an issue in its place is another item.
        for (change, now) in [
            (Change::Close(Reason::Completed), read(json!({}))),
            (Change::Reopen, read(json!({"state":"closed"}))),
            (edit(Part::Title, "File picker", "Mine"), issue(json!({}))),
        ] {
            let (result, writes) = run(&item, change, vec![(200, now)], true);
            assert!(result.is_err() && writes.is_empty());
        }
    }

    #[test]
    fn a_duplicate_names_an_issue_of_the_same_repository_and_is_sent_once() {
        let first = || issue(json!({"node_id":"I_7"}));
        let other = || issue(json!({"id":90,"number":9,"node_id":"I_9"}));
        let closed = || issue(json!({"state":"closed","state_reason":"duplicate"}));
        let error = json!({"errors":[{"type":"FORBIDDEN","message":"No"}]});
        let sent = json!({"data":{"closeIssue":{"issue":{"id":"I_7"}}}});
        for (reply, after, expected) in [
            ((200, sent.clone()), closed(), None),
            ((502, json!({})), closed(), None),
            ((502, json!({})), first(), Some("does not show")),
            ((200, error), first(), Some("refused")),
            ((200, sent), first(), Some("did not make")),
        ] {
            let (result, writes) = run(
                &on_issue(),
                Change::Duplicate(9),
                vec![(200, first()), (200, other()), reply, (200, after)],
                true,
            );
            assert_eq!(writes.len(), 1);
            assert_eq!(writes[0].target, "/graphql");
            assert_eq!(writes[0].payload["query"], DUPLICATE);
            assert_eq!(
                writes[0].payload["variables"],
                json!({"issue":"I_7","original":"I_9"})
            );
            match expected {
                None => assert_eq!(result.unwrap()["state_reason"], "duplicate"),
                Some(text) => assert!(result.unwrap_err().to_string().contains(text), "{text}"),
            }
        }
        let moved = json!({"id":90,"number":9,"node_id":"I_9",
            "repository_url":"https://api.github.com/repos/owner/other"});
        let pull = json!({"id":90,"number":9,"node_id":"I_9","pull_request":{}});
        for (number, replies) in [
            (9, vec![(200, first()), (404, json!({}))]),
            (9, vec![(200, first()), (200, issue(moved))]),
            (9, vec![(200, first()), (200, issue(pull))]),
            (7, vec![(200, first())]),
            (9, vec![(200, closed())]),
            (0, vec![]),
        ] {
            let (result, writes) = run(&on_issue(), Change::Duplicate(number), replies, true);
            assert!(result.is_err() && writes.is_empty(), "{number}");
        }
    }

    fn row() -> Value {
        // A search result has another ID than the pull request and names no commits.
        json!({"id":4200,"number":7,"node_id":"PR_7","pull_request":{},
            "repository_url":"https://api.github.com/repos/owner/repo"})
    }

    fn on_list() -> Item {
        Item::Listed(Listed::from_item(&row()).unwrap(), None)
    }

    #[test]
    fn a_listed_pull_request_is_the_one_that_changes() {
        let item = on_list();
        assert_eq!(item.url(), on_pull().url());
        let ada = || Change::Add(Kind::Assignee, "ada".into());
        let now = |changes: Value| {
            let mut now = pull(changes);
            now["node_id"] = "PR_7".into();
            now
        };
        let after = now(json!({"assignees":[{"login":"ada"}]}));
        let replies = vec![(200, now(json!({}))), (201, json!({})), (200, after)];
        let (result, writes) = run(&item, ada(), replies, true);
        assert!(result.is_ok());
        assert_eq!(writes[0].target, "/repos/owner/repo/issues/7/assignees");
        let mut other = pull(json!({}));
        other["node_id"] = "PR_8".into();
        let (result, writes) = run(&item, ada(), vec![(200, other)], true);
        assert!(result.is_err() && writes.is_empty());
        let mut issue = row();
        issue.as_object_mut().unwrap().remove("pull_request");
        assert!(Listed::from_item(&issue).is_none());
    }

    #[test]
    fn a_label_that_is_gone_or_would_change_the_address_is_never_sent() {
        let (result, writes) = run(
            &on_issue(),
            Change::Add(Kind::Label, "old".into()),
            vec![(200, issue(json!({}))), (404, json!({}))],
            true,
        );
        assert!(result.unwrap_err().to_string().contains("no longer"));
        assert!(writes.is_empty());
        for name in ["", " ", ".", "..", "a\nb"] {
            let change = Change::Remove(Kind::Label, name.into());
            assert!(run(&on_issue(), change, vec![], true).0.is_err());
        }
        for login in ["", "a/b", "a b"] {
            let change = Change::Add(Kind::Assignee, login.into());
            assert!(run(&on_issue(), change, vec![], true).0.is_err());
        }
    }

    #[test]
    fn the_item_decides_what_happened_and_nothing_is_sent_again() {
        let done = || issue(json!({"assignees":[{"login":"ada"}]}));
        let same = || issue(json!({}));
        for (sent, after, expected) in [
            (502, (200, done()), None),
            (502, (200, same()), Some("does not show")),
            (502, (503, json!({})), Some("unknown")),
            (403, (200, same()), Some("refused")),
            (201, (200, same()), Some("did not make")),
            (201, (503, json!({})), Some("accepted this change")),
        ] {
            let (result, writes) = run(
                &on_issue(),
                Change::Add(Kind::Assignee, "ada".into()),
                vec![(200, same()), (sent, json!({})), after],
                true,
            );
            assert_eq!(writes.len(), 1);
            match expected {
                None => assert_eq!(result.unwrap(), done()),
                Some(text) => assert!(result.unwrap_err().to_string().contains(text), "{text}"),
            }
        }
    }

    #[test]
    fn choices_follow_the_pages_of_one_repository_and_report_a_cut_list() {
        let more = || {
            let link = "<https://elsewhere.invalid/users>; rel=\"next\"";
            vec![("Link".to_owned(), link.to_owned())]
        };
        let read = |replies| {
            serve_raw(replies, |origin| {
                let base = format!("{origin}/repos/owner/repo");
                choices_at(&base, Some("fixture"), Kind::Reviewer).unwrap()
            })
        };
        let (choices, requests) = read(vec![
            (200, more(), br#"[{"login":"bob"},{"login":""}]"#.to_vec()),
            (
                200,
                vec![],
                br#"[{"login":"Ada"},{"login":"bob"}]"#.to_vec(),
            ),
        ]);
        assert_eq!(choices.names, ["Ada", "bob"]);
        assert!(!choices.cut);
        assert_eq!(
            requests[1].target,
            "/repos/owner/repo/assignees?per_page=100&page=2"
        );
        let pages = (0..CHOICE_PAGES).map(|_| (200, more(), b"[]".to_vec()));
        let (choices, requests) = read(pages.collect());
        assert!(choices.cut);
        assert_eq!(requests.len(), CHOICE_PAGES as usize);
    }
}
