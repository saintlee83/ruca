//! Reply to a review thread of the pull request on screen. A lost response may
//! hide a posted reply, so the thread is read again before anything is resent.

use super::{Header, Revision};
use crate::{
    github::{HttpFailure, ReviewAction, issues::Remote, read_json, request},
    invalid,
};
use reqwest::Method;
use serde_json::Value;
use std::{io, path::Path};

const ACCEPT: &str = "application/vnd.github+json";

/// What identifies a sent reply in its thread when GitHub's answer was lost.
#[derive(Clone, Debug)]
pub struct Attempt {
    pub comment: u64,
    pub body: String,
    pub author: u64,
    /// The newest review comment before the reply was sent.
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
    invalid("The GitHub repository or account changed. Refresh the pull request before replying.")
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
    /// A new head or base does not invalidate a reply to an existing thread.
    pub fn reply(
        &self,
        path: &Path,
        comment: u64,
        body: &str,
        previous: Option<&Attempt>,
    ) -> Outcome {
        let selected = match Remote::Origin.selection(path) {
            Ok(selected) if selected.target.slug.eq_ignore_ascii_case(&self.repo) => selected,
            Ok(_) => return Outcome::Refused(changed()),
            Err(error) => return Outcome::Refused(error),
        };
        self.reply_at(
            &selected.target.base,
            selected.token.as_deref(),
            comment,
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

    fn reply_at(
        &self,
        base: &str,
        token: Option<&str>,
        comment: u64,
        body: &str,
        previous: Option<&Attempt>,
        still_selected: impl FnOnce() -> bool,
    ) -> io::Result<Outcome> {
        let (suffix, payload) = ReviewAction::Reply { comment, body }.payload(self.number)?;
        if token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Configure a GitHub account, GH_TOKEN or GITHUB_TOKEN to reply.",
            ));
        }
        if Header::read_at(base, self.number, token)?.revision.id != self.id {
            return Err(changed());
        }
        if let Some(previous) = previous
            && let Some(item) = self.find_reply(base, token, previous)?
        {
            return Ok(Outcome::Earlier(item));
        }
        let attempt = Attempt {
            comment,
            body: body.to_owned(),
            author: account(base, token)?,
            after: self
                .newest_threads(base, token, 1, 1)?
                .first()
                .map_or(0, |(id, _)| *id),
        };
        if !still_selected() {
            return Err(changed());
        }
        let sent = request(
            Method::POST,
            base,
            &format!("/pulls{suffix}"),
            ACCEPT,
            payload,
            token,
        );
        // An answer in the 4xx range means GitHub did not accept it. Others can hide a posted reply.
        let refused = |error: &io::Error| {
            error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<HttpFailure>())
                .is_some_and(|http| (400..500).contains(&http.0) && http.0 != 408)
        };
        let error = match sent.and_then(read_json::<Value>) {
            Err(error) if refused(&error) => return Err(error),
            Ok(item) if item["id"].is_u64() && self.is_reply(&item, &attempt) => {
                return Ok(Outcome::Posted(item));
            }
            Ok(_) => invalid("GitHub returned an unexpected answer."),
            Err(error) => error,
        };
        Ok(match self.find_reply(base, token, &attempt) {
            Ok(Some(item)) => Outcome::Posted(item),
            Ok(None) => Outcome::Unconfirmed(
                attempt,
                format!("GitHub did not confirm this reply and it is not in the thread. {error}"),
            ),
            Err(_) => Outcome::Unconfirmed(
                attempt,
                format!(
                    "GitHub may have received this reply, but the thread could not be read to check. {error}"
                ),
            ),
        })
    }

    fn is_reply(&self, item: &Value, attempt: &Attempt) -> bool {
        let pull = format!(
            "https://api.github.com/repos/{}/pulls/{}",
            self.repo, self.number
        );
        item["in_reply_to_id"] == attempt.comment
            && item["user"]["id"] == attempt.author
            && item["pull_request_url"]
                .as_str()
                .is_some_and(|url| url.eq_ignore_ascii_case(&pull))
    }

    fn newest_threads(
        &self,
        base: &str,
        token: Option<&str>,
        limit: usize,
        page: u32,
    ) -> io::Result<Vec<(u64, Value)>> {
        let suffix = format!(
            "/pulls/{}/comments?sort=created&direction=desc&per_page={limit}&page={page}",
            self.number
        );
        let items: Vec<Value> =
            read_json(request(Method::GET, base, &suffix, ACCEPT, None, token)?)?;
        items
            .into_iter()
            .map(|item| Some((item["id"].as_u64()?, item)))
            .collect::<Option<_>>()
            .ok_or_else(|| invalid("GitHub returned a review comment without an ID."))
    }

    fn find_reply(
        &self,
        base: &str,
        token: Option<&str>,
        attempt: &Attempt,
    ) -> io::Result<Option<Value>> {
        for page in 1..=30 {
            let items = self.newest_threads(base, token, 100, page)?;
            let last = items.len() < 100;
            for (id, item) in items {
                if id <= attempt.after {
                    return Ok(None);
                }
                if self.is_reply(&item, attempt)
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
            "Too many new review comments to check. Open the pull request on GitHub.",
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
        serve(steps, |origin| {
            selected().reply_at(
                &format!("{origin}/repos/owner/repo"),
                Some("fixture"),
                11,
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
        for args in [
            &["init", "-q"][..],
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/other/repo.git",
            ],
        ] {
            assert!(
                crate::git::git(dir.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        assert!(matches!(
            selected().reply(dir.path(), 11, "Done", None),
            Outcome::Refused(error) if error.to_string().contains("changed")
        ));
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
}
