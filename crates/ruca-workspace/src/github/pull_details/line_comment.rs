//! One review comment on one line of the reviewed revision.

use super::{Header, Revision};
use crate::github::{
    HttpFailure, ReviewAction, projects::issue_types::ambiguous, read_json, request, token,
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
    pub body: String,
}

/// `after` is the newest review comment from before the first attempt. An older
/// comment with the same text is therefore never taken for the lost one.
#[derive(Debug)]
pub enum Sent {
    Posted(Value),
    /// The pull request has another head or base. Nothing was sent.
    Changed,
    /// Nothing was created.
    Refused(String),
    /// The response was lost, and GitHub does not list the comment.
    Missing {
        after: u64,
    },
    /// The response was lost, and the comments could not be read either.
    Unconfirmed {
        after: u64,
        reason: String,
    },
}

impl LineComment {
    /// GitHub moves `line` and `commit_id` along with new commits, never the originals.
    fn is(&self, item: &Value, revision: &Revision) -> bool {
        item["path"] == self.file.as_str()
            && item["original_line"] == self.line
            && item["side"] == if self.left { "LEFT" } else { "RIGHT" }
            && item["original_commit_id"]
                .as_str()
                .is_some_and(|id| id.eq_ignore_ascii_case(&revision.head))
            && item["body"]
                .as_str()
                .is_some_and(|body| body.split_whitespace().eq(self.body.split_whitespace()))
    }
}

impl Revision {
    /// `lost` is the `after` of an earlier attempt whose response never arrived.
    pub fn comment_on_line(&self, path: &Path, comment: &LineComment, lost: Option<u64>) -> Sent {
        match self.origin(path).and_then(|base| Ok((base, token(path)?))) {
            Ok((base, token)) => self.comment_at(&base, token.as_deref(), comment, lost),
            Err(error) => Sent::Refused(error.to_string()),
        }
    }

    /// Look for a comment whose response was lost. This never writes.
    pub fn find_line_comment(&self, path: &Path, comment: &LineComment, after: u64) -> Sent {
        match self.origin(path).and_then(|base| Ok((base, token(path)?))) {
            Ok((base, token)) => self.find_at(&base, token.as_deref(), comment, after),
            Err(error) => Sent::Unconfirmed {
                after,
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

    fn find_in(&self, items: &[Value], comment: &LineComment, after: u64) -> Option<Value> {
        items
            .iter()
            .find(|item| item["id"].as_u64() > Some(after) && comment.is(item, self))
            .cloned()
    }

    fn find_at(&self, base: &str, token: Option<&str>, comment: &LineComment, after: u64) -> Sent {
        match self.newest_comments(base, token) {
            Ok(items) => match self.find_in(&items, comment, after) {
                Some(item) => Sent::Posted(item),
                None => Sent::Missing { after },
            },
            Err(error) => Sent::Unconfirmed {
                after,
                reason: error.to_string(),
            },
        }
    }

    fn comment_at(
        &self,
        base: &str,
        token: Option<&str>,
        comment: &LineComment,
        lost: Option<u64>,
    ) -> Sent {
        let action = ReviewAction::Comment {
            commit: &self.head,
            file: &comment.file,
            line: comment.line,
            start: None,
            left: comment.left,
            body: &comment.body,
        };
        let prepare = || {
            let payload = action.payload(self.number)?;
            let items = self.newest_comments(base, token)?;
            let revision = Header::read_at(base, self.number, token)?.revision;
            Ok::<_, io::Error>((payload, items, revision))
        };
        let ((suffix, data), items, revision) = match prepare() {
            Ok(ready) => ready,
            Err(error) => return Sent::Refused(error.to_string()),
        };
        if let Some(item) = lost.and_then(|after| self.find_in(&items, comment, after)) {
            return Sent::Posted(item);
        }
        if revision != *self {
            return Sent::Changed;
        }
        let after = lost.unwrap_or_else(|| {
            let ids = items.iter().filter_map(|item| item["id"].as_u64());
            ids.max().unwrap_or(0)
        });
        let suffix = format!("/pulls{suffix}");
        match request(Method::POST, base, &suffix, ACCEPT, data, token) {
            Err(error) if !ambiguous(&error) => {
                let status = error
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<HttpFailure>());
                Sent::Refused(if status.is_some_and(|status| status.0 == 422) {
                    "GitHub does not accept a comment on this line. If you have a pending review on GitHub, submit or discard it first.".into()
                } else {
                    error.to_string()
                })
            }
            Err(_) => self.find_at(base, token, comment, after),
            // Any identified comment in a success response is the one just created.
            Ok(response) => match read_json::<Value>(response) {
                Ok(item) if item["id"].as_u64().is_some_and(|id| id > 0) => Sent::Posted(item),
                _ => self.find_at(base, token, comment, after),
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
            body: "Name it.\n\nPlease.".into(),
        }
    }
    fn listed(id: u64) -> Value {
        json!({"id":id,"path":"src/new name.rs","line":null,"original_line":12,"side":"RIGHT",
            "commit_id":"d".repeat(40),"original_commit_id":"a".repeat(40),
            "body":"Name it.\r\n\r\nPlease."})
    }
    fn send(steps: Vec<(u16, Value)>, left: bool, lost: Option<u64>) -> (Sent, Vec<Request>) {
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
                (200, pull('a')),
                (201, json!({"id":50,"body":"Name it."})),
            ];
            let (sent, requests) = send(steps, left, None);
            assert!(matches!(sent, Sent::Posted(item) if item["id"] == 50));
            assert_eq!(requests.len(), 3);
            assert_eq!(requests[1].target, "/repos/owner/repo/pulls/7");
            assert_eq!(requests[2].method, "POST");
            assert_eq!(requests[2].target, "/repos/owner/repo/pulls/7/comments");
            assert_eq!(
                requests[2].payload,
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
    fn a_changed_pull_request_and_a_refusal_create_nothing() {
        let (sent, requests) = send(vec![(200, json!([])), (200, pull('c'))], false, None);
        assert!(matches!(sent, Sent::Changed));
        assert_eq!((requests.len(), posts(&requests)), (2, 0));
        let steps = vec![(200, json!([])), (200, pull('a')), (422, json!({}))];
        let (sent, requests) = send(steps, false, None);
        assert!(matches!(sent, Sent::Refused(why) if why.contains("pending review")));
        assert_eq!(requests.len(), 3);
    }

    #[test]
    fn a_lost_response_is_looked_up_and_never_taken_for_an_older_twin() {
        let attempt = |read: (u16, Value)| {
            // A twin from before the attempt, then a response without a comment.
            let steps = vec![
                (200, json!([listed(40)])),
                (200, pull('a')),
                (201, json!(null)),
                read,
            ];
            let (sent, requests) = send(steps, false, None);
            assert_eq!((requests.len(), posts(&requests)), (4, 1));
            sent
        };
        let sent = attempt((200, json!([listed(41), listed(40)])));
        assert!(matches!(sent, Sent::Posted(item) if item["id"] == 41));
        let sent = attempt((200, json!([listed(40)])));
        assert!(matches!(sent, Sent::Missing { after: 40 }));
        let sent = attempt((500, json!({})));
        assert!(matches!(sent, Sent::Unconfirmed { after: 40, .. }));
        // A server error can also follow a completed write.
        let steps = vec![
            (200, json!([])),
            (200, pull('a')),
            (502, json!({})),
            (200, json!([listed(41)])),
        ];
        assert!(matches!(send(steps, false, None).0, Sent::Posted(_)));
    }

    #[test]
    fn a_retry_first_looks_for_the_earlier_attempt_even_after_a_new_head() {
        let steps = vec![(200, json!([listed(41)])), (200, pull('c'))];
        let (sent, requests) = send(steps, false, Some(40));
        assert!(matches!(sent, Sent::Posted(item) if item["id"] == 41));
        assert_eq!(posts(&requests), 0);
        let steps = vec![
            (200, json!([listed(40)])),
            (200, pull('a')),
            (201, json!({"id":42})),
        ];
        let (sent, requests) = send(steps, false, Some(40));
        assert!(matches!(sent, Sent::Posted(item) if item["id"] == 42));
        assert_eq!(posts(&requests), 1);
    }
}
