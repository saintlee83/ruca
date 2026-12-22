//! The desktop issue composer shows a concrete GitHub repository and author.
//! Only those identifiers cross the thread boundary. Resolve credentials again
//! when submitting and refuse a changed destination before the single POST.

use super::{Remote, Target, fields, invalid, read_json, request};
use crate::github::{instance, lookup::field_options::FieldOptions};
use reqwest::Method;
use serde_json::{Value, json};
use std::{collections::BTreeSet, io, path::Path};

const ACCEPT: &str = "application/vnd.github+json";
pub const ASSIGNEE_LIMIT: usize = 10;

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub title: String,
    pub body: String,
    pub labels: BTreeSet<String>,
    pub assignees: BTreeSet<String>,
}

impl Draft {
    fn payload(&self) -> io::Result<Value> {
        let mut payload = fields(Some(self.title.trim()), Some(&self.body))?;
        if self.assignees.len() > ASSIGNEE_LIMIT
            || self
                .labels
                .iter()
                .chain(&self.assignees)
                .any(|s| s.trim().is_empty() || s.chars().any(char::is_control))
        {
            return Err(invalid("Select valid labels and up to ten assignees."));
        }
        if !self.labels.is_empty() {
            payload["labels"] = json!(self.labels);
        }
        if !self.assignees.is_empty() {
            payload["assignees"] = json!(self.assignees);
        }
        Ok(payload)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    remote: Remote,
    repository: String,
    repo_id: u64,
    login: String,
    user_id: u64,
    can_assign: bool,
}

#[derive(Clone, Copy)]
pub enum Options {
    Labels,
    Assignees,
}

#[derive(Debug)]
pub struct Receipt {
    pub number: u64,
    pub url: String,
    pub omitted: Vec<&'static str>,
}

#[derive(Debug)]
pub enum Submission {
    Created(Receipt),
    /// No POST was attempted. Recheck the selection before trying again.
    Blocked(String),
    /// A POST was attempted. Its response could not confirm the new issue.
    Unconfirmed(String),
}

fn selected(path: &Path, remote: Remote) -> io::Result<instance::Selection> {
    let selected = remote.selection(path)?;
    if selected.token.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Configure a GitHub account, GH_TOKEN or GITHUB_TOKEN to create an issue.",
        ));
    }
    Ok(selected)
}

fn changed() -> io::Error {
    invalid(
        "The GitHub repository or account changed. Check the destination before creating this issue.",
    )
}

impl Destination {
    pub fn repository(&self) -> &str {
        &self.repository
    }
    pub fn login(&self) -> &str {
        &self.login
    }
    pub fn can_assign(&self) -> bool {
        self.can_assign
    }

    pub fn read(path: &Path) -> io::Result<Self> {
        Self::read_from(path, Remote::Origin)
    }

    pub fn read_from(path: &Path, remote: Remote) -> io::Result<Self> {
        let selection = selected(path, remote)?;
        let result = Self::identify(&selection.target.base, selection.token.as_deref(), remote)?;
        if selected(path, remote)? != selection {
            return Err(changed());
        }
        Ok(result)
    }

    fn identify(base: &str, token: Option<&str>, remote: Remote) -> io::Result<Self> {
        let (site, repo) = base.rsplit_once("/repos/").ok_or_else(changed)?;
        let user: Value = read_json(request(Method::GET, site, "/user", ACCEPT, None, token)?)?;
        let repo_info: Value = read_json(request(Method::GET, base, "", ACCEPT, None, token)?)?;
        Ok(Self {
            remote,
            ..Self::from_responses(repo, &user, &repo_info)?
        })
    }

    /// Extract only the public destination information needed by the composer.
    pub fn from_responses(repo: &str, user: &Value, repo_info: &Value) -> io::Result<Self> {
        if crate::github::remote_slug(repo) != Some(repo) {
            return Err(invalid("Expected a GitHub.com OWNER/REPO."));
        }
        if repo_info["has_issues"] != true
            || repo_info["archived"] == true
            || repo_info["disabled"] == true
        {
            return Err(invalid(
                "This repository is archived, disabled or has issues turned off.",
            ));
        }
        let missing = || invalid("GitHub did not confirm the repository and account.");
        Ok(Self {
            remote: Remote::Origin,
            repository: repo_info["full_name"]
                .as_str()
                .filter(|name| name.eq_ignore_ascii_case(repo))
                .ok_or_else(missing)?
                .to_owned(),
            repo_id: repo_info["id"]
                .as_u64()
                .filter(|id| *id > 0)
                .ok_or_else(missing)?,
            login: user["login"]
                .as_str()
                .filter(|login| !login.is_empty())
                .ok_or_else(missing)?
                .to_owned(),
            user_id: user["id"]
                .as_u64()
                .filter(|id| *id > 0)
                .ok_or_else(missing)?,
            can_assign: repo_info["permissions"]["push"] == true,
        })
    }

    fn selection(&self, path: &Path) -> io::Result<instance::Selection> {
        let selection = selected(path, self.remote)?;
        if !self.repository.eq_ignore_ascii_case(&selection.target.slug) {
            return Err(changed());
        }
        Ok(selection)
    }

    pub fn options(&self, path: &Path, kind: Options) -> io::Result<Vec<String>> {
        let selection = self.selection(path)?;
        let base = &selection.target.base;
        let token = selection.token.as_deref();
        if !self.can_assign || Self::identify(base, token, self.remote)? != *self {
            return Err(changed());
        }
        let (kind, key) = match kind {
            Options::Labels => (FieldOptions::Labels, "labels"),
            Options::Assignees => (FieldOptions::Assignees(&[]), "users"),
        };
        let data = kind.list_at(base, token, || {
            selected(path, self.remote).is_ok_and(|now| now == selection)
        })?;
        let mut names = data[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().or_else(|| v["login"].as_str()))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        names.sort_by_cached_key(|s| s.to_lowercase());
        names.dedup();
        Ok(names)
    }

    pub fn submit(&self, path: &Path, draft: &Draft) -> Submission {
        let selection = match self.selection(path) {
            Ok(selection) => selection,
            Err(e) => return Submission::Blocked(e.to_string()),
        };
        self.submit_at(
            &selection.target.base,
            selection.token.as_deref(),
            draft,
            || selected(path, self.remote).is_ok_and(|now| now == selection),
        )
    }

    fn submit_at(
        &self,
        base: &str,
        token: Option<&str>,
        draft: &Draft,
        still_selected: impl FnOnce() -> bool,
    ) -> Submission {
        let prepare = || -> io::Result<Value> {
            let payload = draft.payload()?;
            if !self.can_assign && (!draft.labels.is_empty() || !draft.assignees.is_empty()) {
                return Err(invalid("Push access is required for labels and assignees."));
            }
            if Self::identify(base, token, self.remote)? != *self || !still_selected() {
                return Err(changed());
            }
            Ok(payload)
        };
        let body = match prepare() {
            Ok(payload) => payload,
            Err(e) => return Submission::Blocked(e.to_string()),
        };
        let sent = request(Method::POST, base, "/issues", ACCEPT, Some(body), token)
            .and_then(read_json)
            .and_then(|item| self.confirm(&item, draft));
        match sent {
            Ok(receipt) => Submission::Created(receipt),
            Err(e) => Submission::Unconfirmed(e.to_string()),
        }
    }

    fn confirm(&self, item: &Value, draft: &Draft) -> io::Result<Receipt> {
        let target = Target::from_item(item)
            .filter(|t| {
                t.repository().eq_ignore_ascii_case(&self.repository)
                    && item["user"]["id"] == self.user_id
            })
            .ok_or_else(|| {
                invalid("GitHub did not confirm an issue for the selected repository and account.")
            })?;
        let mut omitted = Vec::new();
        // GitHub can create an issue but silently drop labels or assignees.
        // Report that without ever making a second request to create the issue.
        for (names, key, field) in [
            (&draft.labels, "labels", "name"),
            (&draft.assignees, "assignees", "login"),
        ] {
            if names.iter().any(|wanted| {
                !item[key].as_array().into_iter().flatten().any(|entry| {
                    entry[field]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
                })
            }) {
                omitted.push(key);
            }
        }
        Ok(Receipt {
            number: item["number"].as_u64().unwrap(),
            url: target.url(),
            omitted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;

    fn user() -> Value {
        json!({"id":9,"login":"ada"})
    }
    fn repo() -> Value {
        json!({"id":8,"full_name":"owner/repo","has_issues":true,"permissions":{"push":true}})
    }
    fn destination() -> Destination {
        Destination::from_responses("owner/repo", &user(), &repo()).unwrap()
    }
    fn draft() -> Draft {
        Draft {
            title: " Fix the picker ".into(),
            body: "**Steps**".into(),
            labels: BTreeSet::from(["bug".into()]),
            assignees: BTreeSet::from(["ada".into()]),
        }
    }
    fn issue() -> Value {
        json!({"id":10,"number":21,"repository_url":"https://api.github.com/repos/owner/repo",
            "user":{"id":9},"labels":[{"name":"bug"}],"assignees":[{"login":"ada"}]})
    }

    #[test]
    fn an_issue_and_its_fields_are_sent_in_one_explicit_request() {
        let (result, requests) = serve(
            vec![
                (200, user().to_string()),
                (200, repo().to_string()),
                (201, issue().to_string()),
            ],
            |origin| {
                destination().submit_at(
                    &format!("{origin}/repos/owner/repo"),
                    Some("fixture"),
                    &draft(),
                    || true,
                )
            },
        );
        let Submission::Created(receipt) = result else {
            panic!("unexpected response {result:?}")
        };
        assert_eq!(receipt.number, 21);
        assert_eq!(receipt.url, "https://github.com/owner/repo/issues/21");
        assert!(receipt.omitted.is_empty());
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].target, "/user");
        assert_eq!(requests[1].target, "/repos/owner/repo");
        assert_eq!(requests[2].method, "POST");
        assert_eq!(requests[2].target, "/repos/owner/repo/issues");
        assert_eq!(
            requests[2].payload,
            json!({"title":"Fix the picker","body":"**Steps**","labels":["bug"],"assignees":["ada"]})
        );
        assert!(
            requests
                .iter()
                .all(|r| r.headers.contains("authorization: bearer fixture"))
        );
    }

    #[test]
    fn changed_repo_or_account_and_revoked_selection_stop_before_posting() {
        for (user_id, repo_id, active) in [(100, 8, true), (9, 100, true), (9, 8, false)] {
            let mut person = user();
            let mut project = repo();
            person["id"] = json!(user_id);
            project["id"] = json!(repo_id);
            let (result, requests) = serve(
                vec![(200, person.to_string()), (200, project.to_string())],
                |origin| {
                    destination().submit_at(
                        &format!("{origin}/repos/owner/repo"),
                        Some("fixture"),
                        &draft(),
                        || active,
                    )
                },
            );
            assert!(matches!(result, Submission::Blocked(_)));
            assert!(requests.iter().all(|r| r.method == "GET"));
        }
        let mut disabled = repo();
        disabled["archived"] = true.into();
        assert!(Destination::from_responses("owner/repo", &user(), &disabled).is_err());
        assert!(Destination::from_responses("other/repo", &user(), &repo()).is_err());
    }

    #[test]
    fn never_repost_after_an_ambiguous_reply_and_report_silently_dropped_fields() {
        let mut wrong = issue();
        wrong["repository_url"] = "https://api.github.com/repos/another/repo".into();
        for (status, reply) in [
            (503, "busy".into()),
            (201, "{".into()),
            (201, wrong.to_string()),
        ] {
            let (result, requests) = serve(
                vec![
                    (200, user().to_string()),
                    (200, repo().to_string()),
                    (status, reply),
                ],
                |origin| {
                    destination().submit_at(
                        &format!("{origin}/repos/owner/repo"),
                        Some("fixture"),
                        &draft(),
                        || true,
                    )
                },
            );
            assert!(matches!(result, Submission::Unconfirmed(_)));
            assert_eq!(requests.iter().filter(|r| r.method == "POST").count(), 1);
        }
        let mut dropped = issue();
        dropped["labels"] = json!([]);
        let result = destination().confirm(&dropped, &draft()).unwrap();
        assert_eq!(result.omitted, ["labels"]);
    }

    #[test]
    fn the_title_is_required_and_metadata_cannot_exceed_the_assignee_limit() {
        let mut input = Draft::default();
        assert!(input.payload().is_err());
        input.title = "Hello".into();
        assert_eq!(input.payload().unwrap(), json!({"title":"Hello","body":""}));
        input.assignees = (0..=ASSIGNEE_LIMIT).map(|i| format!("user{i}")).collect();
        assert!(input.payload().is_err());
    }
    #[test]
    fn an_upstream_destination_stays_bound_through_creation_and_confirmation() {
        let upstream = Destination {
            remote: Remote::Upstream,
            ..destination()
        };
        assert_ne!(upstream, destination());
        let (result, calls) = serve(
            vec![
                (200, user().to_string()),
                (200, repo().to_string()),
                (201, issue().to_string()),
            ],
            |base| {
                upstream.submit_at(
                    &format!("{base}/repos/owner/repo"),
                    Some("fixture"),
                    &draft(),
                    || true,
                )
            },
        );
        assert!(
            matches!(result, Submission::Created(receipt) if receipt.url=="https://github.com/owner/repo/issues/21")
        );
        assert_eq!(calls[2].target, "/repos/owner/repo/issues");
        assert_eq!(calls[2].method, "POST");
        let mut wrong = issue();
        wrong["repository_url"] = json!("https://api.github.com/repos/fork/repo");
        assert!(upstream.confirm(&wrong, &draft()).is_err());
    }
}
