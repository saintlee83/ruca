//! Labels, assignees, requested reviewers and the issue state, edited from the page of one item.
//! Each call sends one difference, never a whole list, so that other people's changes survive.

use super::{
    HttpFailure, PullAction, invalid,
    issues::{Remote, Target, create::ASSIGNEE_LIMIT},
    lookup::page_rows,
    manage::validate_reviewers,
    pull_details::Revision,
    read_json, request,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Method;
use serde_json::{Value, json};
use std::{io, path::Path};

const ACCEPT: &str = "application/vnd.github+json";
const REVIEWER_LIMIT: usize = 15;
/// Pages of 100 names that a picker reads.
const CHOICE_PAGES: u32 = 30;

/// The item on screen.
#[derive(Clone)]
pub enum Item {
    Issue(Target, Remote),
    Pull(Revision),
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
    Reopen,
}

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

impl Change {
    fn applied(&self, item: &Value) -> bool {
        match self {
            Self::Add(kind, name) => has(&names(item, *kind), name),
            Self::Remove(kind, name) => !has(&names(item, *kind), name),
            Self::Close(reason) => {
                item["state"] == "closed" && item["state_reason"] == reason.as_str()
            }
            Self::Reopen => item["state"] == "open",
        }
    }

    fn check(&self) -> io::Result<()> {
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
            Self::Close(_) | Self::Reopen => Ok(()),
        }
    }
}

fn changed() -> io::Error {
    invalid("The GitHub repository or account changed, so nothing was sent. Refresh this page.")
}

impl Item {
    fn remote(&self) -> Remote {
        match self {
            Self::Issue(_, remote) => *remote,
            Self::Pull(_) => Remote::Origin,
        }
    }

    pub fn url(&self) -> String {
        match self {
            Self::Issue(target, _) => target.url(),
            Self::Pull(revision) => revision.url(),
        }
    }

    fn repository(&self) -> &str {
        match self {
            Self::Issue(target, _) => target.repository(),
            Self::Pull(revision) => &revision.repo,
        }
    }

    fn selection(&self, path: &Path) -> io::Result<super::instance::Selection> {
        let selected = self.remote().selection(path)?;
        if !selected.target.slug.eq_ignore_ascii_case(self.repository()) {
            return Err(changed());
        }
        Ok(selected)
    }

    /// Reads the labels or the people that can be chosen for this item.
    pub fn choices(&self, path: &Path, kind: Kind) -> io::Result<Choices> {
        let selected = self.selection(path)?;
        choices_at(&selected.target.base, selected.token.as_deref(), kind)
    }

    /// Sends at most one request that writes. Returns the item as it is after the change.
    pub fn change(&self, path: &Path, change: &Change) -> io::Result<Value> {
        let selected = self.selection(path)?;
        self.change_at(
            &selected.target.base,
            selected.token.as_deref(),
            change,
            || {
                self.remote()
                    .selection(path)
                    .is_ok_and(|now| now == selected)
            },
        )
    }

    fn read(&self, base: &str, token: Option<&str>) -> io::Result<Value> {
        match self {
            Self::Issue(target, _) => {
                let path = format!("/issues/{}", target.number);
                let item = read_json(request(Method::GET, base, &path, ACCEPT, None, token)?)?;
                target.check_issue(&item)?;
                Ok(item)
            }
            Self::Pull(revision) => {
                let show = PullAction::Show(revision.number);
                let item = show.send(&format!("{base}/pulls"), token)?;
                revision.check_pull(&item)?;
                Ok(item)
            }
        }
    }

    fn change_at(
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
        if change.applied(&before) {
            return Ok(before);
        }
        let number = match self {
            Self::Issue(target, _) => target.number,
            Self::Pull(revision) => revision.number,
        };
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
            (Self::Pull(_), Change::Add(kind, name) | Change::Remove(kind, name)) => {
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
            (Self::Issue(..), Change::Close(_)) if before["state"] != "open" => {
                return Err(invalid(
                    "The issue was already closed on GitHub, so nothing was sent. Refresh this page.",
                ));
            }
            (Self::Issue(..), Change::Close(reason)) => {
                let body = json!({"state":"closed","state_reason":reason.as_str()});
                (Method::PATCH, format!("/issues/{number}"), Some(body))
            }
            (Self::Issue(..), Change::Reopen) => {
                let body = json!({"state":"open"});
                (Method::PATCH, format!("/issues/{number}"), Some(body))
            }
            _ => return Err(invalid("This change does not apply to this item.")),
        };
        if !still_selected() {
            return Err(changed());
        }
        let sent = request(method, base, &suffix, ACCEPT, body, token);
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
        )
    }

    fn on_pull() -> Item {
        Item::Pull(Revision::from_item("owner/repo", 7, &pull(json!({}))).unwrap())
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
