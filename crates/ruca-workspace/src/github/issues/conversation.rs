//! A Tasks issue can remain open while a checkout changes its origin. Bind every
//! read and user-submitted change to the repository and issue originally selected.

use super::{Action, Remote, invalid};
use crate::{
    accounts::Access,
    github::{access, people::changed, remote_slug},
};
use serde_json::Value;
use std::{collections::HashSet, io, path::Path};

pub const COMMENTS_PER_PAGE: u16 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    repo: String,
    pub(in crate::github) number: u64,
    id: u64,
}

pub enum Operation<'a> {
    Conversation(u32),
    EditDescription { before: &'a str, body: &'a str },
    Comment(&'a str),
}

impl Target {
    pub fn from_item(item: &Value) -> Option<Self> {
        let repo = item["repository_url"]
            .as_str()?
            .strip_prefix("https://api.github.com/repos/")?;
        if remote_slug(repo)? != repo || item.get("pull_request").is_some() {
            return None;
        }
        Some(Self {
            repo: repo.to_owned(),
            number: item["number"].as_u64().filter(|n| *n > 0)?,
            id: item["id"].as_u64().filter(|n| *n > 0)?,
        })
    }

    pub fn repository(&self) -> &str {
        &self.repo
    }

    pub fn url(&self) -> String {
        format!("https://github.com/{}/issues/{}", self.repo, self.number)
    }

    pub(in crate::github) fn check_issue(&self, item: &Value) -> io::Result<()> {
        if !Self::from_item(item).is_some_and(|other| {
            self.id == other.id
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
    /// that read the page.
    pub fn run_from(
        &self,
        path: &Path,
        remote: Remote,
        reviewed: Option<&Access>,
        operation: Operation<'_>,
    ) -> io::Result<(Value, Access)> {
        let selected = remote.selection(path)?;
        if !selected.target.slug.eq_ignore_ascii_case(&self.repo) {
            return Err(invalid(format!(
                "The GitHub {} remote changed. Refresh the Tasks list.",
                remote.name()
            )));
        }
        let still_selected = || {
            remote
                .selection(path)
                .is_ok_and(|latest| latest == selected)
        };
        let reading = matches!(operation, Operation::Conversation(_));
        let access = access(path)?;
        if !reading && reviewed != Some(&access) {
            return Err(changed());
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
    use crate::github::service_test::{serve, serve_raw};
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

    #[test]
    fn another_account_than_the_page_had_sends_nothing() {
        let dir = tempfile::tempdir().unwrap();
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "https://github.com/owner/repo"],
        ] {
            let done = crate::git::git(dir.path()).args(args).output().unwrap();
            crate::git::checked(done).unwrap();
        }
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
