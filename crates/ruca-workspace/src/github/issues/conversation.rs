//! A Tasks issue can remain open while a checkout changes its origin. Bind every
//! read and user-submitted change to the repository and issue originally selected.

use super::{Action, Remote, invalid};
use crate::{
    accounts::Access,
    github::{
        access,
        people::{Change, Item, Part},
        remote_slug,
    },
};
use serde_json::Value;
use std::{collections::HashSet, io, path::Path};

pub const COMMENTS_PER_PAGE: u16 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    repo: String,
    pub(in crate::github) number: u64,
    /// None until it was read.
    id: Option<u64>,
    pull: bool,
}

pub enum Operation<'a> {
    Conversation(u32),
    EditDescription { before: &'a str, body: &'a str },
    Comment(&'a str),
}

impl Target {
    pub fn from_item(item: &Value) -> Option<Self> {
        Self::read(item).filter(|target| !target.pull)
    }

    /// What a row of a GitHub project names. It can be changed once it was read.
    pub fn named(repo: &str, number: u64, pull: bool) -> Option<Self> {
        (remote_slug(repo)? == repo && number > 0).then(|| Self {
            repo: repo.to_owned(),
            number,
            id: None,
            pull,
        })
    }

    /// The issue or the pull request in an answer of GitHub's issues API, which serves both.
    pub fn read(item: &Value) -> Option<Self> {
        let repo = item["repository_url"]
            .as_str()?
            .strip_prefix("https://api.github.com/repos/")?;
        if remote_slug(repo)? != repo {
            return None;
        }
        Some(Self {
            repo: repo.to_owned(),
            number: item["number"].as_u64().filter(|n| *n > 0)?,
            id: Some(item["id"].as_u64().filter(|n| *n > 0)?),
            pull: item.get("pull_request").is_some(),
        })
    }

    pub fn known(&self) -> bool {
        self.id.is_some()
    }

    pub fn is_pull(&self) -> bool {
        self.pull
    }

    pub fn repository(&self) -> &str {
        &self.repo
    }

    pub fn url(&self) -> String {
        let kind = if self.pull { "pull" } else { "issues" };
        format!("https://github.com/{}/{kind}/{}", self.repo, self.number)
    }

    pub(in crate::github) fn check_issue(&self, item: &Value) -> io::Result<()> {
        if !Self::read(item).is_some_and(|other| {
            self.id.is_none_or(|id| other.id == Some(id))
                && self.pull == other.pull
                && self.number == other.number
                && self.repo.eq_ignore_ascii_case(&other.repo)
        }) || !item["title"].is_string()
            || !matches!(item.get("body"), Some(Value::String(_) | Value::Null))
        {
            return Err(invalid(
                "GitHub did not return the selected issue. Refresh the Tasks list.",
            ));
        }
        Ok(())
    }

    pub(super) fn check_comments(&self, items: &[Value]) -> io::Result<()> {
        let url = format!(
            "https://api.github.com/repos/{}/issues/{}",
            self.repo, self.number
        );
        let mut seen = HashSet::new();
        if items.len() > usize::from(COMMENTS_PER_PAGE)
            || items.iter().any(|c| {
                c["id"]
                    .as_u64()
                    .is_none_or(|id| id == 0 || !seen.insert(id))
                    || c["issue_url"]
                        .as_str()
                        .is_none_or(|value| !value.eq_ignore_ascii_case(&url))
                    || !c["body"].is_string()
            })
        {
            return Err(invalid(
                "GitHub did not confirm the comments for this issue.",
            ));
        }
        Ok(())
    }

    /// Also gives the account that did it. A change is only sent if that is `reviewed`, the one
    /// that read the page. An item of a project is not even read with another one.
    pub fn run_from(
        &self,
        path: &Path,
        remote: Remote,
        reviewed: Option<&Access>,
        operation: Operation<'_>,
    ) -> io::Result<(Value, Access)> {
        let selected = remote.reach(path, &self.repo)?;
        if !selected.target.slug.eq_ignore_ascii_case(&self.repo) {
            return Err(invalid(format!(
                "The GitHub {} remote changed. Refresh the Tasks list.",
                remote.name()
            )));
        }
        let still_selected = || {
            remote
                .reach(path, &self.repo)
                .is_ok_and(|latest| latest == selected)
        };
        let reading = matches!(operation, Operation::Conversation(_));
        let access = access(path)?;
        let bound = !reading || remote == Remote::Project;
        if bound && reviewed != Some(&access) || !reading && !self.known() {
            return Err(remote.changed());
        }
        let value = self.send_checked(
            &format!("{}/issues", selected.target.base),
            selected.token.as_deref(),
            operation,
            still_selected,
        )?;
        if reading && !still_selected() {
            return Err(invalid(
                "The selected GitHub repository or account changed. Refresh the issue.",
            ));
        }
        Ok((value, access))
    }

    #[cfg(test)]
    fn send(&self, base: &str, token: Option<&str>, operation: Operation<'_>) -> io::Result<Value> {
        self.send_checked(base, token, operation, || true)
    }

    fn send_checked(
        &self,
        base: &str,
        token: Option<&str>,
        operation: Operation<'_>,
        still_selected: impl Fn() -> bool,
    ) -> io::Result<Value> {
        let number = self.number;
        let (action, previous) = match operation {
            Operation::Conversation(page) => (
                Action::Comments {
                    number,
                    page,
                    limit: COMMENTS_PER_PAGE,
                },
                None,
            ),
            // GitHub documents the text of a pull request at its own address, where its title goes.
            Operation::EditDescription { before, body } if self.pull => {
                let change = Change::Edit {
                    part: Part::Description,
                    before: before.to_owned(),
                    after: body.to_owned(),
                };
                let base = base.strip_suffix("/issues").unwrap_or(base);
                return Item::Issue(self.clone(), Remote::Project, None).change_at(
                    base,
                    token,
                    &change,
                    still_selected,
                );
            }
            Operation::EditDescription { before, body } => (
                Action::Edit {
                    number,
                    title: None,
                    body: Some(body),
                    open: None,
                },
                Some(before),
            ),
            Operation::Comment(body) => (Action::Comment { number, body }, None),
        };
        action.send_checked(base, token, Some(self), previous, still_selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::{
        people::changed,
        service_test::{serve, serve_raw},
    };
    use serde_json::json;

    fn issue() -> Value {
        json!({"id":86, "number":7, "title":"File picker", "body":"Before",
               "repository_url":"https://api.github.com/repos/owner/repo"})
    }

    fn comment() -> Value {
        json!({"id":92, "body":"Comment", "issue_url":"https://api.github.com/repos/owner/repo/issues/7"})
    }

    fn target() -> Target {
        Target::from_item(&issue()).unwrap()
    }

    #[test]
    fn the_conversation_reads_the_selected_issue_and_one_page_of_its_comments() {
        let link =
            r#"<https://api.github.com/repos/owner/repo/issues/7/comments?page=3>; rel="next""#;
        let steps = vec![
            (200, vec![], issue().to_string().into_bytes()),
            (
                200,
                vec![("Link".into(), link.into())],
                json!([comment()]).to_string().into_bytes(),
            ),
        ];
        let (result, requests) = serve_raw(steps, |origin| {
            target().send(
                &format!("{origin}/repos/owner/repo/issues"),
                None,
                Operation::Conversation(2),
            )
        });
        let result = result.unwrap();
        assert_eq!(result["issue"], issue());
        assert_eq!(result["items"], json!([comment()]));
        assert_eq!(result["nextPage"], 3);
        assert_eq!(requests[0].target, "/repos/owner/repo/issues/7");
        assert_eq!(
            requests[1].target,
            "/repos/owner/repo/issues/7/comments?per_page=30&page=2"
        );
        assert!(requests.iter().all(|r| r.method == "GET"));
        assert_eq!(target().url(), "https://github.com/owner/repo/issues/7");
    }

    #[test]
    fn issue_changes_send_only_the_requested_body_and_never_retry_a_failed_post() {
        let mut updated = issue();
        updated["body"] = "After".into();
        let (result, requests) = serve(
            vec![(200, issue().to_string()), (200, updated.to_string())],
            |origin| {
                target().send(
                    &format!("{origin}/repos/owner/repo/issues"),
                    Some("fixture"),
                    Operation::EditDescription {
                        before: "Before",
                        body: "After",
                    },
                )
            },
        );
        assert_eq!(result.unwrap(), updated);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[1].method, "PATCH");
        assert_eq!(requests[1].payload, json!({"body":"After"}));
        for status in [201, 503] {
            let (result, requests) = serve(
                vec![(200, issue().to_string()), (status, comment().to_string())],
                |origin| {
                    target().send(
                        &format!("{origin}/repos/owner/repo/issues"),
                        Some("fixture"),
                        Operation::Comment("Comment"),
                    )
                },
            );
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[1].method, "POST");
            assert_eq!(requests[1].target, "/repos/owner/repo/issues/7/comments");
            assert_eq!(requests[1].payload, json!({"body":"Comment"}));
            assert_eq!(result.is_ok(), status == 201);
        }
    }

    #[test]
    fn a_changed_issue_or_description_prevents_the_patch() {
        for (key, value) in [
            ("number", json!(8)),
            ("id", json!(99)),
            (
                "repository_url",
                json!("https://api.github.com/repos/other/repo"),
            ),
            ("pull_request", json!({})),
            ("body", json!("Changed")),
        ] {
            let mut item = issue();
            item[key] = value;
            let (result, reqs) = serve(vec![(200, item.to_string())], |origin| {
                target().send(
                    &format!("{origin}/repos/owner/repo/issues"),
                    Some("fixture"),
                    Operation::EditDescription {
                        before: "Before",
                        body: "After",
                    },
                )
            });
            assert!(result.is_err(), "{key}");
            assert_eq!(reqs.len(), 1);
            assert_eq!(reqs[0].method, "GET");
        }
        let mut wrong = comment();
        wrong["issue_url"] = "https://api.github.com/repos/owner/repo/issues/8".into();
        assert!(target().check_comments(&[wrong]).is_err());
        assert!(target().check_comments(&[comment(), comment()]).is_err());
    }

    fn checkout() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "https://github.com/owner/repo"],
        ] {
            let done = crate::git::git(dir.path()).args(args).output().unwrap();
            crate::git::checked(done).unwrap();
        }
        dir
    }

    #[test]
    fn an_item_of_a_project_is_read_at_its_own_repository_and_only_as_what_the_row_named() {
        let pull = || {
            let mut item = issue();
            item["pull_request"] = json!({});
            item
        };
        let row = Target::named("owner/repo", 7, true).unwrap();
        assert!(!row.known());
        let read = |found: Value| {
            let steps = vec![
                (200, found.to_string()),
                (200, json!([comment()]).to_string()),
            ];
            let row = row.clone();
            serve(steps, move |origin| {
                let base = format!("{origin}/repos/owner/repo/issues");
                row.send(&base, None, Operation::Conversation(1))
            })
        };
        let found = read(pull()).0.unwrap();
        let target = Target::read(&found["issue"]).unwrap();
        assert!(target.known() && target.is_pull());
        assert_eq!(target.url(), "https://github.com/owner/repo/pull/7");
        // The lists of issues still leave pull requests out.
        assert!(Target::from_item(&pull()).is_none());
        for name in ["owner", "owner/repo/x", "../repo", "owner/re po", ""] {
            assert!(Target::named(name, 7, false).is_none(), "{name}");
        }
        assert!(Target::named("owner/repo", 0, false).is_none());

        let dir = checkout();
        let own = Remote::Origin.reach(dir.path(), "team/app").unwrap();
        assert_eq!(own.target.slug, "owner/repo");
        let other = Remote::Project.reach(dir.path(), "Team/App").unwrap();
        assert_eq!(other.target.base, "https://api.github.com/repos/team/app");
        assert!(other.token == own.token);
    }

    #[test]
    fn the_description_of_a_pull_request_is_sent_to_the_pull_request() {
        let item = |body: &str| {
            let mut item = issue();
            item["pull_request"] = json!({});
            item["body"] = body.into();
            item
        };
        let save = |steps: Vec<(u16, Value)>| {
            let steps = steps.into_iter().map(|(at, body)| (at, body.to_string()));
            serve(steps.collect(), |origin| {
                let base = format!("{origin}/repos/owner/repo/issues");
                let operation = Operation::EditDescription {
                    before: "Before",
                    body: "After",
                };
                let target = Target::read(&item("Before")).unwrap();
                target.send(&base, Some("fixture"), operation)
            })
        };
        let (result, requests) = save(vec![
            (200, item("Before")),
            (200, json!({})),
            (200, item("After")),
        ]);
        // It is still the item as the issues API has it, which the page is made of.
        assert_eq!(result.unwrap(), item("After"));
        let sent = &requests[1];
        assert_eq!(
            (&*sent.method, &*sent.target),
            ("PATCH", "/repos/owner/repo/pulls/7")
        );
        assert_eq!(sent.payload, json!({"body":"After"}));
        let (result, requests) = save(vec![(200, item("Changed"))]);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("description changed on GitHub"), "{error}");
        assert_eq!(requests.len(), 1);
    }

    #[test]
    fn an_issue_in_the_place_of_a_pull_request_is_not_shown_as_it() {
        let (result, requests) = serve(vec![(200, issue().to_string())], |origin| {
            Target::named("owner/repo", 7, true).unwrap().send(
                &format!("{origin}/repos/owner/repo/issues"),
                None,
                Operation::Conversation(1),
            )
        });
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("did not return the selected issue"),
            "{error}"
        );
        assert_eq!(requests.len(), 1);
    }

    #[test]
    fn an_item_of_a_project_is_not_even_read_with_another_account_than_its_table() {
        let dir = checkout();
        let item = Target::named("team/app", 7, false).unwrap();
        // This table has no account, so no selection can match it.
        let read = item.run_from(
            dir.path(),
            Remote::Project,
            None,
            Operation::Conversation(1),
        );
        let error = read.unwrap_err().to_string();
        assert!(error.contains("read this project"), "{error}");
        // What was not read cannot be changed, also with the right account.
        let account = access(dir.path()).unwrap();
        let sent = item.run_from(
            dir.path(),
            Remote::Project,
            Some(&account),
            Operation::Comment("Hello"),
        );
        let error = sent.unwrap_err().to_string();
        assert!(error.contains("nothing was sent"), "{error}");
    }

    #[test]
    fn another_account_than_the_page_had_sends_nothing() {
        let dir = checkout();
        for operation in [
            Operation::Comment("Keep local"),
            Operation::EditDescription {
                before: "Before",
                body: "New text",
            },
        ] {
            // This page has no account, so no selection can match it.
            let sent = target().run_from(dir.path(), Remote::Origin, None, operation);
            assert_eq!(sent.unwrap_err().to_string(), changed().to_string());
        }
    }

    #[test]
    fn a_changed_remote_or_account_during_read_never_posts_the_draft() {
        for operation in [
            Operation::Comment("Keep local"),
            Operation::EditDescription {
                before: "Before",
                body: "New text",
            },
        ] {
            let (result, calls) = serve(vec![(200, issue().to_string())], |base| {
                target().send_checked(
                    &format!("{base}/repos/owner/repo/issues"),
                    Some("fixture"),
                    operation,
                    || false,
                )
            });
            assert!(result.unwrap_err().to_string().contains("changed"));
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].method, "GET");
        }
    }
}
