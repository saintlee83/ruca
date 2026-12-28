//! One review comment on a line, or several in a row, of the reviewed revision.

use super::{Header, Revision, access, reply::account};
use crate::{
    accounts::Access,
    github::{
        HttpFailure, ReviewAction, projects::issue_types::ambiguous, read_json, request, token,
    },
};
use reqwest::Method;
use serde_json::Value;
use std::{io, path::Path};

const ACCEPT: &str = "application/vnd.github+json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineComment {
    /// The path on the new side, also for a renamed file.
    pub file: String,
    /// Counted on the old side for a deleted line, otherwise on the new side.
    pub line: u32,
    pub left: bool,
    /// The first line of several, and whether that one is counted on the old side.
    pub start: Option<(u32, bool)>,
    pub body: String,
}

/// What tells a comment whose response was lost from another one with the same text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost {
    /// The newest review comment from before the first attempt.
    pub after: u64,
    pub author: u64,
}

#[derive(Debug)]
pub enum Sent {
    Posted(Value),
    /// The pull request has another head or base. Nothing was sent.
    Changed,
    /// Nothing was created.
    Refused(String),
    /// The response was lost, and GitHub does not list the comment.
    Missing(Lost),
    /// The response was lost, and the comments could not be read either.
    /// Without `lost` it is not known how far the attempt came.
    Unconfirmed {
        lost: Option<Lost>,
        reason: String,
    },
}

impl LineComment {
    /// GitHub moves `line` and `commit_id` along with new commits, never the originals.
    fn is(&self, item: &Value, revision: &Revision, author: u64) -> bool {
        let side = |left| if left { "LEFT" } else { "RIGHT" };
        let first = self.start.map(|(line, _)| u64::from(line));
        item["user"]["id"] == author
            && item["in_reply_to_id"].is_null()
            && item["path"] == self.file.as_str()
            && item["original_line"] == self.line
            && item["side"] == side(self.left)
            && item["original_start_line"].as_u64() == first
            && (self.start).is_none_or(|(_, left)| item["start_side"] == side(left))
            && item["original_commit_id"]
                .as_str()
                .is_some_and(|id| id.eq_ignore_ascii_case(&revision.head))
            && item["body"]
                .as_str()
                .is_some_and(|body| body.split_whitespace().eq(self.body.split_whitespace()))
    }
}

impl Revision {
    /// `lost` is an earlier attempt whose response never arrived, and `reviewed` the account
    /// that read the page.
    pub fn comment_on_line(
        &self,
        path: &Path,
        reviewed: Option<&Access>,
        comment: &LineComment,
        lost: Option<Lost>,
    ) -> Sent {
        match self.address(path).and_then(|base| Ok((base, access(path)?))) {
            Ok((_, access)) if reviewed != Some(&access) => Sent::Refused(
                "The GitHub account changed after you opened this pull request. Refresh it and try again.".into(),
            ),
            Ok((base, access)) => self.comment_at(&base, access.token.as_deref(), comment, lost),
            Err(error) => Sent::Refused(error.to_string()),
        }
    }

    /// Look for a comment whose response was lost. This never writes.
    pub fn find_line_comment(
        &self,
        path: &Path,
        comment: &LineComment,
        lost: Option<Lost>,
    ) -> Sent {
        match self.address(path).and_then(|base| Ok((base, token(path)?))) {
            Ok((base, token)) => self.find_at(&base, token.as_deref(), comment, lost),
            Err(error) => Sent::Unconfirmed {
                lost,
                reason: error.to_string(),
            },
        }
    }

    // shortcut: reads the newest 100 comments, page on if that many can follow a lost response
    fn newest_comments(&self, base: &str, token: Option<&str>) -> io::Result<Vec<Value>> {
        let suffix = format!(
            "/pulls/{}/comments?sort=created&direction=desc&per_page=100",
            self.number
        );
        read_json(request(Method::GET, base, &suffix, ACCEPT, None, token)?)
    }

    fn find_in(&self, items: &[Value], comment: &LineComment, lost: Lost) -> Option<Value> {
        items
            .iter()
            .find(|item| {
                item["id"].as_u64() > Some(lost.after) && comment.is(item, self, lost.author)
            })
            .cloned()
    }

    fn find_at(
        &self,
        base: &str,
        token: Option<&str>,
        comment: &LineComment,
        lost: Option<Lost>,
    ) -> Sent {
        let read = || {
            let lost = match lost {
                Some(lost) => lost,
                None => Lost {
                    after: 0,
                    author: account(base, token)?,
                },
            };
            Ok::<_, io::Error>((lost, self.newest_comments(base, token)?))
        };
        match read() {
            Ok((lost, items)) => match self.find_in(&items, comment, lost) {
                Some(item) => Sent::Posted(item),
                None => Sent::Missing(lost),
            },
            Err(error) => Sent::Unconfirmed {
                lost,
                reason: error.to_string(),
            },
        }
    }

    fn comment_at(
        &self,
        base: &str,
        token: Option<&str>,
        comment: &LineComment,
        lost: Option<Lost>,
    ) -> Sent {
        let action = ReviewAction::Comment {
            commit: &self.head,
            file: &comment.file,
            line: comment.line,
            start: comment.start,
            left: comment.left,
            body: &comment.body,
        };
        let prepare = || {
            let payload = action.payload(self.number)?;
            let items = self.newest_comments(base, token)?;
            let author = account(base, token)?;
            let revision = Header::read_at(base, self.number, token)?.revision;
            Ok::<_, io::Error>((payload, items, author, revision))
        };
        let ((suffix, data), items, author, revision) = match prepare() {
            Ok(ready) => ready,
            Err(error) => return Sent::Refused(error.to_string()),
        };
        if let Some(item) = lost.and_then(|lost| self.find_in(&items, comment, lost)) {
            return Sent::Posted(item);
        }
        if revision != *self {
            return Sent::Changed;
        }
        let after = lost.map_or_else(
            || {
                let ids = items.iter().filter_map(|item| item["id"].as_u64());
                ids.max().unwrap_or(0)
            },
            |lost| lost.after,
        );
        let sent = Some(Lost { after, author });
        let suffix = format!("/pulls{suffix}");
        match request(Method::POST, base, &suffix, ACCEPT, data, token) {
            Err(error) if !ambiguous(&error) => {
                let status = error
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<HttpFailure>());
                Sent::Refused(if status.is_some_and(|status| status.0 == 422) {
                    "GitHub does not accept a comment on this place. If you have a pending review on GitHub, submit or discard it first.".into()
                } else {
                    error.to_string()
                })
            }
            Err(_) => self.find_at(base, token, comment, sent),
            // Any identified comment in a success response is the one just created.
            Ok(response) => match read_json::<Value>(response) {
                Ok(item) if item["id"].as_u64().is_some_and(|id| id > 0) => Sent::Posted(item),
                _ => self.find_at(base, token, comment, sent),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{Request, serve};
    use serde_json::json;

    fn pull(head: char) -> Value {
        json!({"id":42,"number":7,"head":{"sha":head.to_string().repeat(40)},
            "base":{"sha":"b".repeat(40),"repo":{"full_name":"Owner/Repo"}}})
    }
    fn comment(left: bool) -> LineComment {
        LineComment {
            file: "src/new name.rs".into(),
            line: 12,
            left,
            start: None,
            body: "Name it.\n\nPlease.".into(),
        }
    }
    fn listed(id: u64) -> Value {
        json!({"id":id,"path":"src/new name.rs","line":null,"original_line":12,"side":"RIGHT",
            "commit_id":"d".repeat(40),"original_commit_id":"a".repeat(40),
            "user":{"id":9},"body":"Name it.\r\n\r\nPlease."})
    }
    fn lost(after: u64) -> Lost {
        Lost { after, author: 9 }
    }
    fn send(steps: Vec<(u16, Value)>, left: bool, lost: Option<Lost>) -> (Sent, Vec<Request>) {
        let steps = steps.into_iter().map(|(s, v)| (s, v.to_string())).collect();
        serve(steps, |origin| {
            Revision::from_item("owner/repo", 7, &pull('a'))
                .unwrap()
                .comment_at(
                    &format!("{origin}/repos/owner/repo"),
                    Some("local-test"),
                    &comment(left),
                    lost,
                )
        })
    }
    fn posts(requests: &[Request]) -> usize {
        requests.iter().filter(|r| r.method == "POST").count()
    }

    #[test]
    fn the_comment_goes_to_the_checked_repository_side_and_commit_with_one_token() {
        for (left, side) in [(true, "LEFT"), (false, "RIGHT")] {
            let steps = vec![
                (200, json!([])),
                (200, json!({"id":9})),
                (200, pull('a')),
                (201, json!({"id":50,"body":"Name it."})),
            ];
            let (sent, requests) = send(steps, left, None);
            assert!(matches!(sent, Sent::Posted(item) if item["id"] == 50));
            assert_eq!(requests.len(), 4);
            assert_eq!(requests[1].target, "/user");
            assert_eq!(requests[2].target, "/repos/owner/repo/pulls/7");
            assert_eq!(requests[3].method, "POST");
            assert_eq!(requests[3].target, "/repos/owner/repo/pulls/7/comments");
            assert_eq!(
                requests[3].payload,
                json!({"commit_id":"a".repeat(40),"path":"src/new name.rs","line":12,
                    "side":side,"body":"Name it.\n\nPlease."})
            );
            assert!(
                requests
                    .iter()
                    .all(|r| r.headers.contains("authorization: bearer local-test"))
            );
        }
    }

    #[test]
    fn several_lines_are_sent_with_both_ends_and_found_again_by_them() {
        let revision = Revision::from_item("owner/repo", 7, &pull('a')).unwrap();
        let several = |start| LineComment {
            start: Some(start),
            ..comment(false)
        };
        let steps = vec![
            (200, json!([])),
            (200, json!({"id":9})),
            (200, pull('a')),
            (201, json!({"id":50})),
        ];
        let steps = steps
            .into_iter()
            .map(|(s, v): (u16, Value)| (s, v.to_string()));
        let (sent, requests) = serve(steps.collect(), |origin| {
            let base = format!("{origin}/repos/owner/repo");
            revision.comment_at(&base, Some("local-test"), &several((14, true)), None)
        });
        assert!(matches!(sent, Sent::Posted(_)));
        let payload = &requests[3].payload;
        assert_eq!(
            (&payload["start_line"], &payload["start_side"]),
            (&json!(14), &json!("LEFT"))
        );
        assert_eq!(
            (&payload["line"], &payload["side"]),
            (&json!(12), &json!("RIGHT"))
        );
        let mut item = listed(41);
        assert!(!several((10, false)).is(&item, &revision, 9));
        item["original_start_line"] = 10.into();
        item["start_side"] = "RIGHT".into();
        assert!(several((10, false)).is(&item, &revision, 9));
        assert!(!several((10, true)).is(&item, &revision, 9));
        assert!(!comment(false).is(&item, &revision, 9));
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
        // This page has no account, so no selection can match it.
        let revision = Revision::from_item("owner/repo", 7, &pull('a')).unwrap();
        let sent = revision.comment_on_line(dir.path(), None, &comment(false), None);
        assert!(matches!(sent, Sent::Refused(why) if why.contains("account changed")));
    }

    #[test]
    fn a_changed_pull_request_and_a_refusal_create_nothing() {
        let (sent, requests) = send(
            vec![(200, json!([])), (200, json!({"id":9})), (200, pull('c'))],
            false,
            None,
        );
        assert!(matches!(sent, Sent::Changed));
        assert_eq!((requests.len(), posts(&requests)), (3, 0));
        let steps = vec![
            (200, json!([])),
            (200, json!({"id":9})),
            (200, pull('a')),
            (422, json!({})),
        ];
        let (sent, requests) = send(steps, false, None);
        assert!(matches!(sent, Sent::Refused(why) if why.contains("pending review")));
        assert_eq!(requests.len(), 4);
    }

    #[test]
    fn a_lost_response_is_looked_up_and_never_taken_for_an_older_twin() {
        let attempt = |read: (u16, Value)| {
            // A twin from before the attempt, then a response without a comment.
            let steps = vec![
                (200, json!([listed(40)])),
                (200, json!({"id":9})),
                (200, pull('a')),
                (201, json!(null)),
                read,
            ];
            let (sent, requests) = send(steps, false, None);
            assert_eq!((requests.len(), posts(&requests)), (5, 1));
            sent
        };
        let sent = attempt((200, json!([listed(41), listed(40)])));
        assert!(matches!(sent, Sent::Posted(item) if item["id"] == 41));
        let sent = attempt((200, json!([listed(40)])));
        assert!(matches!(sent, Sent::Missing(sent) if sent == lost(40)));
        // Someone else's twin and a reply in a thread are not the lost comment.
        let (mut other, mut reply) = (listed(41), listed(42));
        other["user"]["id"] = 8.into();
        reply["in_reply_to_id"] = 30.into();
        let sent = attempt((200, json!([reply, other, listed(40)])));
        assert!(matches!(sent, Sent::Missing(sent) if sent == lost(40)));
        let sent = attempt((500, json!({})));
        assert!(matches!(sent, Sent::Unconfirmed { lost: Some(sent), .. } if sent == lost(40)));
        // A server error can also follow a completed write.
        let steps = vec![
            (200, json!([])),
            (200, json!({"id":9})),
            (200, pull('a')),
            (502, json!({})),
            (200, json!([listed(41)])),
        ];
        assert!(matches!(send(steps, false, None).0, Sent::Posted(_)));
    }

    #[test]
    fn a_retry_first_looks_for_the_earlier_attempt_even_after_a_new_head() {
        let steps = vec![
            (200, json!([listed(41)])),
            (200, json!({"id":9})),
            (200, pull('c')),
        ];
        let (sent, requests) = send(steps, false, Some(lost(40)));
        assert!(matches!(sent, Sent::Posted(item) if item["id"] == 41));
        assert_eq!(posts(&requests), 0);
        let steps = vec![
            (200, json!([listed(40)])),
            (200, json!({"id":9})),
            (200, pull('a')),
            (201, json!({"id":42})),
        ];
        let (sent, requests) = send(steps, false, Some(lost(40)));
        assert!(matches!(sent, Sent::Posted(item) if item["id"] == 42));
        assert_eq!(posts(&requests), 1);
    }
}
