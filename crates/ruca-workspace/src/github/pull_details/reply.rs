//! Comment on the pull request on screen, or reply to one of its review threads. A lost
//! response may hide a posted comment, so GitHub is read again before anything is resent.

use super::{Header, Revision, access};
use crate::{
    accounts::Access,
    github::{HttpFailure, ReviewAction, check_body, issues::Remote, read_json, request},
    invalid,
};
use reqwest::Method;
use serde_json::{Value, json};
use std::{io, path::Path};

const ACCEPT: &str = "application/vnd.github+json";

/// What identifies a sent comment on GitHub when its answer was lost.
#[derive(Clone, Debug)]
pub struct Attempt {
    /// The review comment it answers. None is a comment on the pull request itself.
    pub root: Option<u64>,
    pub body: String,
    pub author: u64,
    /// The newest comment of the same kind before this one was sent.
    pub after: u64,
}

#[derive(Debug)]
pub enum Outcome {
    Posted(Value),
    /// The earlier unconfirmed attempt did arrive. Nothing was sent this time.
    Earlier(Value),
    /// This call posted nothing.
    Refused(io::Error),
    Unconfirmed(Attempt, String),
}

fn changed() -> io::Error {
    invalid(
        "The GitHub repository or account changed. Refresh the pull request before you comment.",
    )
}

/// The account that writes with this token.
pub(super) fn account(base: &str, token: Option<&str>) -> io::Result<u64> {
    let site = base.rsplit_once("/repos/").ok_or_else(changed)?.0;
    let user: Value = read_json(request(Method::GET, site, "/user", ACCEPT, None, token)?)?;
    user["id"]
        .as_u64()
        .ok_or_else(|| invalid("GitHub did not confirm the account."))
}

fn same_text(a: &str, b: &str) -> bool {
    a.replace("\r\n", "\n").trim() == b.replace("\r\n", "\n").trim()
}

impl Revision {
    /// Posts to the thread of review comment `root`, or to the pull request itself.
    /// A new head or base does not matter to either. `reviewed` is the account that read the page.
    pub fn post(
        &self,
        path: &Path,
        reviewed: Option<&Access>,
        root: Option<u64>,
        body: &str,
        previous: Option<&Attempt>,
    ) -> Outcome {
        let selected = match Remote::Origin.selection(path) {
            Ok(selected) if selected.target.slug.eq_ignore_ascii_case(&self.repo) => selected,
            Ok(_) => return Outcome::Refused(changed()),
            Err(error) => return Outcome::Refused(error),
        };
        match access(path) {
            Ok(access) if reviewed == Some(&access) => {}
            Ok(_) => return Outcome::Refused(changed()),
            Err(error) => return Outcome::Refused(error),
        }
        self.post_at(
            &selected.target.base,
            selected.token.as_deref(),
            root,
            body,
            previous,
            || {
                Remote::Origin
                    .selection(path)
                    .is_ok_and(|now| now == selected)
            },
        )
        .unwrap_or_else(Outcome::Refused)
    }

    fn post_at(
        &self,
        base: &str,
        token: Option<&str>,
        root: Option<u64>,
        body: &str,
        previous: Option<&Attempt>,
        still_selected: impl FnOnce() -> bool,
    ) -> io::Result<Outcome> {
        let (suffix, payload) = match root {
            Some(comment) => {
                let (suffix, payload) =
                    ReviewAction::Reply { comment, body }.payload(self.number)?;
                (format!("/pulls{suffix}"), payload)
            }
            None => {
                check_body(body, false)?;
                let suffix = format!("/issues/{}/comments", self.number);
                (suffix, Some(json!({"body":body})))
            }
        };
        if token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Configure a GitHub account, GH_TOKEN or GITHUB_TOKEN to comment.",
            ));
        }
        let now = Header::read_at(base, self.number, token)?;
        if now.revision.id != self.id {
            return Err(changed());
        }
        if let Some(previous) = previous
            && let Some(item) = self.find(base, token, previous)?
        {
            return Ok(Outcome::Earlier(item));
        }
        let attempt = Attempt {
            root,
            body: body.to_owned(),
            author: account(base, token)?,
            after: self
                .newest(base, token, root, 1, 1)?
                .first()
                .map_or(0, |(id, _)| *id),
        };
        if !still_selected() {
            return Err(changed());
        }
        let sent = request(Method::POST, base, &suffix, ACCEPT, payload, token);
        // An answer in the 4xx range means GitHub did not accept it. Others can hide a posted one.
        let refused = |error: &io::Error| {
            error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<HttpFailure>())
                .is_some_and(|http| (400..500).contains(&http.0) && http.0 != 408)
        };
        let error = match sent.and_then(read_json::<Value>) {
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    && now.item["locked"] == true =>
            {
                return Err(invalid(
                    "This conversation is locked, and GitHub did not accept a comment from the selected account.",
                ));
            }
            Err(error) if refused(&error) => return Err(error),
            Ok(item) if item["id"].is_u64() && self.is_sent(&item, &attempt) => {
                return Ok(Outcome::Posted(item));
            }
            Ok(_) => invalid("GitHub returned an unexpected answer."),
            Err(error) => error,
        };
        Ok(match self.find(base, token, &attempt) {
            Ok(Some(item)) => Outcome::Posted(item),
            Ok(None) => Outcome::Unconfirmed(
                attempt,
                format!(
                    "GitHub did not confirm this comment and the pull request does not show it. {error}"
                ),
            ),
            Err(_) => Outcome::Unconfirmed(
                attempt,
                format!(
                    "GitHub may have received this comment, but the pull request could not be read to check. {error}"
                ),
            ),
        })
    }

    fn is_sent(&self, item: &Value, attempt: &Attempt) -> bool {
        let (field, kind) = match attempt.root {
            Some(_) => ("pull_request_url", "pulls"),
            None => ("issue_url", "issues"),
        };
        let place = format!(
            "https://api.github.com/repos/{}/{kind}/{}",
            self.repo, self.number
        );
        item["in_reply_to_id"].as_u64() == attempt.root
            && item["user"]["id"] == attempt.author
            && item[field]
                .as_str()
                .is_some_and(|url| url.eq_ignore_ascii_case(&place))
    }

    /// The newest comments first. GitHub sorts the ordinary comments of a whole repository
    /// only, so those of its other issues and pull requests are among them.
    fn newest(
        &self,
        base: &str,
        token: Option<&str>,
        root: Option<u64>,
        limit: usize,
        page: u32,
    ) -> io::Result<Vec<(u64, Value)>> {
        let list = match root {
            Some(_) => format!("/pulls/{}/comments", self.number),
            None => "/issues/comments".into(),
        };
        let suffix = format!("{list}?sort=created&direction=desc&per_page={limit}&page={page}");
        let items: Vec<Value> =
            read_json(request(Method::GET, base, &suffix, ACCEPT, None, token)?)?;
        items
            .into_iter()
            .map(|item| Some((item["id"].as_u64()?, item)))
            .collect::<Option<_>>()
            .ok_or_else(|| invalid("GitHub returned a comment without an ID."))
    }

    fn find(
        &self,
        base: &str,
        token: Option<&str>,
        attempt: &Attempt,
    ) -> io::Result<Option<Value>> {
        for page in 1..=30 {
            let items = self.newest(base, token, attempt.root, 100, page)?;
            let last = items.len() < 100;
            for (id, item) in items {
                if id <= attempt.after {
                    return Ok(None);
                }
                if self.is_sent(&item, attempt)
                    && item["body"]
                        .as_str()
                        .is_some_and(|body| same_text(body, &attempt.body))
                {
                    return Ok(Some(item));
                }
            }
            if last {
                return Ok(None);
            }
        }
        Err(invalid(
            "Too many new comments to check. Open the pull request on GitHub.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{Request, serve};
    use serde_json::json;

    fn pull(id: u64, head: &str) -> Value {
        json!({"id":id,"number":7,"head":{"sha":head.repeat(40)},
            "base":{"sha":"b".repeat(40),"repo":{"full_name":"Owner/Repo"}}})
    }
    fn selected() -> Revision {
        Revision::from_item("owner/repo", 7, &pull(42, "a")).unwrap()
    }
    fn comment(id: u64, user: u64, body: &str) -> Value {
        json!({"id":id,"in_reply_to_id":11,"user":{"id":user},"body":body,
            "pull_request_url":"https://api.github.com/repos/owner/repo/pulls/7"})
    }
    /// The reads before a POST: a moved head, the account and the newest comment.
    fn before() -> Vec<(u16, String)> {
        vec![
            (200, pull(42, "c").to_string()),
            (200, json!({"id":9}).to_string()),
            (200, json!([comment(20, 9, "Done")]).to_string()),
        ]
    }
    fn send(
        steps: Vec<(u16, String)>,
        previous: Option<&Attempt>,
        still_selected: bool,
    ) -> (io::Result<Outcome>, Vec<Request>) {
        send_to(Some(11), steps, previous, still_selected)
    }
    fn send_to(
        root: Option<u64>,
        steps: Vec<(u16, String)>,
        previous: Option<&Attempt>,
        still_selected: bool,
    ) -> (io::Result<Outcome>, Vec<Request>) {
        serve(steps, |origin| {
            selected().post_at(
                &format!("{origin}/repos/owner/repo"),
                Some("fixture"),
                root,
                "Done",
                previous,
                || still_selected,
            )
        })
    }
    fn posts(requests: &[Request]) -> usize {
        requests.iter().filter(|r| r.method == "POST").count()
    }

    #[test]
    fn a_reply_goes_once_to_the_root_comment_even_after_a_new_head() {
        let mut steps = before();
        steps.push((201, comment(21, 9, "Done").to_string()));
        let (result, requests) = send(steps, None, true);
        assert!(matches!(result.unwrap(), Outcome::Posted(item) if item["id"] == 21));
        assert_eq!(requests.len(), 4);
        assert_eq!(posts(&requests), 1);
        assert_eq!(
            requests[3].target,
            "/repos/owner/repo/pulls/7/comments/11/replies"
        );
        assert_eq!(requests[3].payload, json!({"body":"Done"}));
        assert!(
            requests
                .iter()
                .all(|r| r.headers.contains("authorization: bearer fixture"))
        );
    }

    #[test]
    fn another_pull_request_or_a_changed_account_or_origin_posts_nothing() {
        let (result, requests) = send(vec![(200, pull(43, "a").to_string())], None, true);
        assert!(result.is_err());
        assert_eq!(posts(&requests), 0);
        let (result, requests) = send(before(), None, false);
        assert!(result.unwrap_err().to_string().contains("changed"));
        assert_eq!(posts(&requests), 0);

        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            crate::git::checked(crate::git::git(dir.path()).args(args).output().unwrap()).unwrap()
        };
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "https://github.com/other/repo"]);
        let refused = || {
            for root in [Some(11), None] {
                assert!(matches!(
                    selected().post(dir.path(), None, root, "Done", None),
                    Outcome::Refused(error) if error.to_string().contains("changed")
                ));
            }
        };
        refused();
        // This page has no account, so no selection can match it.
        git(&[
            "remote",
            "set-url",
            "origin",
            "https://github.com/owner/repo",
        ]);
        refused();
    }

    #[test]
    fn a_lost_response_finds_the_posted_reply_instead_of_offering_it_again() {
        for answer in [(502, String::new()), (201, "cut off".into())] {
            let mut steps = before();
            steps.push(answer);
            steps.push((
                200,
                json!([
                    comment(23, 8, "Done"),
                    comment(22, 9, "Done"),
                    comment(20, 9, "Done")
                ])
                .to_string(),
            ));
            let (result, requests) = send(steps, None, true);
            assert!(matches!(result.unwrap(), Outcome::Posted(item) if item["id"] == 22));
            assert_eq!(posts(&requests), 1);
        }
    }

    #[test]
    fn a_retry_looks_for_the_earlier_attempt_before_posting() {
        let mut steps = before();
        steps.extend([(502, String::new()), (503, String::new())]);
        let (result, _) = send(steps, None, true);
        let Ok(Outcome::Unconfirmed(attempt, _)) = result else {
            panic!("{result:?}");
        };
        let (result, requests) = send(
            vec![
                (200, pull(42, "a").to_string()),
                (200, json!([comment(22, 9, "Done\r\n")]).to_string()),
            ],
            Some(&attempt),
            true,
        );
        assert!(matches!(result.unwrap(), Outcome::Earlier(item) if item["id"] == 22));
        assert_eq!(posts(&requests), 0);

        // An older reply with the same words is not the lost one.
        let mut steps = before();
        steps.insert(1, (200, json!([comment(20, 9, "Done")]).to_string()));
        steps.push((201, comment(24, 9, "Done").to_string()));
        let (result, requests) = send(steps, Some(&attempt), true);
        assert!(matches!(result.unwrap(), Outcome::Posted(item) if item["id"] == 24));
        assert_eq!(posts(&requests), 1);
    }

    #[test]
    fn a_refusal_from_github_is_reported_without_another_request() {
        let mut steps = before();
        steps.push((422, String::new()));
        let (result, requests) = send(steps, None, true);
        assert!(result.unwrap_err().to_string().contains("422"));
        assert_eq!(requests.len(), 4);
    }

    /// A comment on the pull request itself, or on issue `number` of the repository.
    fn general(id: u64, user: u64, number: u64) -> Value {
        json!({"id":id,"user":{"id":user},"body":"Done",
            "issue_url":format!("https://api.github.com/repos/owner/repo/issues/{number}")})
    }
    /// The reads before a POST, with a closed pull request and comments of other issues.
    fn before_general(changes: &[(&str, Value)]) -> Vec<(u16, String)> {
        let mut pull = pull(42, "c");
        for (key, value) in changes {
            pull[*key] = value.clone();
        }
        vec![
            (200, pull.to_string()),
            (200, json!({"id":9}).to_string()),
            (200, json!([general(20, 9, 8)]).to_string()),
        ]
    }

    #[test]
    fn a_general_comment_goes_once_to_the_pull_request_itself() {
        let mut steps = before_general(&[("state", "closed".into()), ("merged", true.into())]);
        steps.push((201, general(21, 9, 7).to_string()));
        let (result, requests) = send_to(None, steps, None, true);
        assert!(matches!(result.unwrap(), Outcome::Posted(item) if item["id"] == 21));
        assert_eq!(posts(&requests), 1);
        assert_eq!(
            requests[2].target,
            "/repos/owner/repo/issues/comments?sort=created&direction=desc&per_page=1&page=1"
        );
        assert_eq!(requests[3].target, "/repos/owner/repo/issues/7/comments");
        assert_eq!(requests[3].payload, json!({"body":"Done"}));

        let (result, requests) = send_to(None, before_general(&[]), None, false);
        assert!(result.unwrap_err().to_string().contains("changed"));
        assert_eq!(posts(&requests), 0);
    }

    #[test]
    fn a_lost_general_comment_is_told_from_the_same_words_elsewhere() {
        let newest = |own: bool| {
            let mut rows = vec![
                general(25, 9, 8),
                general(24, 8, 7),
                comment(23, 9, "Done"),
                general(20, 9, 7),
            ];
            if own {
                rows.insert(1, general(22, 9, 7));
            }
            (200, json!(rows).to_string())
        };
        let mut steps = before_general(&[]);
        steps.extend([(504, String::new()), newest(true)]);
        let (result, requests) = send_to(None, steps, None, true);
        assert!(matches!(result.unwrap(), Outcome::Posted(item) if item["id"] == 22));
        assert_eq!(posts(&requests), 1);

        let mut steps = before_general(&[]);
        steps.extend([(504, String::new()), newest(false)]);
        let (result, _) = send_to(None, steps, None, true);
        let Ok(Outcome::Unconfirmed(attempt, _)) = result else {
            panic!("{result:?}");
        };
        let steps = vec![(200, pull(42, "a").to_string()), newest(true)];
        let (result, requests) = send_to(None, steps, Some(&attempt), true);
        assert!(matches!(result.unwrap(), Outcome::Earlier(item) if item["id"] == 22));
        assert_eq!(posts(&requests), 0);
    }

    #[test]
    fn an_expired_sign_in_is_named_and_posts_nothing() {
        let (result, requests) = send_to(None, vec![(401, String::new())], None, true);
        assert!(result.unwrap_err().to_string().contains("expired"));
        assert_eq!(posts(&requests), 0);
    }

    #[test]
    fn a_refused_comment_says_when_the_conversation_is_locked() {
        for (locked, reason) in [(true, "locked"), (false, "403")] {
            let mut steps = before_general(&[("locked", locked.into())]);
            steps.push((403, String::new()));
            let (result, requests) = send_to(None, steps, None, true);
            assert!(result.unwrap_err().to_string().contains(reason));
            assert_eq!(requests.len(), 4);
        }
    }
}
