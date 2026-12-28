//! Merge exactly the pull request the user reviewed. The repository URL and
//! token are resolved once and used for the last check, the write and the read after it.

use super::{Header, PullAction, Revision, access, invalid};
use crate::accounts::Access;
use crate::github::{HttpFailure, MergeStrategy, STACK_MERGE, check_no_stack};
use std::{io, path::Path};

/// What the user confirms: one revision, its branches and the account that read it.
#[derive(Clone)]
pub struct Reviewed {
    pub revision: Revision,
    /// The head branch, with its owner when GitHub names one.
    pub head: String,
    pub base: String,
    access: Option<Access>,
}

impl Header {
    pub(super) fn merged(&self) -> bool {
        self.item["merged"] == true || self.item["merged_at"].is_string()
    }

    /// None for a draft, closed or merged pull request.
    pub fn reviewed(&self) -> Option<Reviewed> {
        let item = &self.item;
        if item["state"] != "open" || item["draft"] == true || self.merged() {
            return None;
        }
        let head = &item["head"];
        Some(Reviewed {
            revision: self.revision.clone(),
            head: head["label"]
                .as_str()
                .or_else(|| head["ref"].as_str())?
                .to_owned(),
            base: item["base"]["ref"].as_str()?.to_owned(),
            access: self.access.clone(),
        })
    }
}

fn changed() -> io::Error {
    invalid(
        "The pull request changed after you reviewed it, so it was not merged. Review the new revision and confirm again.",
    )
}

impl Reviewed {
    /// Sends at most one merge request. An error says whether it can be tried again.
    pub fn merge(&self, path: &Path, strategy: MergeStrategy) -> io::Result<()> {
        let base = self.revision.address(path)?;
        let access = access(path)?;
        if self.access.as_ref() != Some(&access) {
            return Err(invalid(
                "The GitHub account changed after you reviewed this pull request, so it was not merged. Refresh it and confirm again.",
            ));
        }
        self.merge_at(&base, access.token.as_deref(), strategy)
    }

    fn merge_at(&self, base: &str, token: Option<&str>, strategy: MergeStrategy) -> io::Result<()> {
        if token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Select a GitHub account, or set GH_TOKEN or GITHUB_TOKEN, to merge pull requests.",
            ));
        }
        let number = self.revision.number;
        let read = || Header::read_at(base, number, token);
        let now = read().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("Could not check the pull request, so it was not merged. {error}"),
            )
        })?;
        let Some(current) = now.reviewed() else {
            return Err(invalid(
                "The pull request is no longer open for merging. Nothing was sent.",
            ));
        };
        // Two branches can point at one commit, so the revision alone does not name the target.
        if current.revision != self.revision || current.base != self.base {
            return Err(changed());
        }
        // GitHub's request for one merge does not take a stack. The one that does merges others too.
        check_no_stack(&now.item, STACK_MERGE)?;
        let action = PullAction::Merge {
            number,
            commit: &self.revision.head,
            strategy,
        };
        let Err(error) = action.send(&format!("{base}/pulls"), token) else {
            return Ok(());
        };
        let refused = error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<HttpFailure>())
            .map(|failure| failure.0)
            .filter(|status| *status < 500);
        match refused {
            Some(status @ (401 | 403 | 404)) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "GitHub refused the merge (HTTP {status}). Check that the selected account may merge into {} and is within its API rate limit.",
                        self.base
                    ),
                ));
            }
            Some(409) => return Err(changed()),
            _ => {}
        }
        // GitHub's refusal does not say why, and without a usable reply the merge
        // may have happened. Either way only the pull request itself can tell.
        let after = match (read(), refused) {
            (Ok(after), _) => after,
            (Err(_), Some(status)) => {
                return Err(io::Error::other(format!(
                    "GitHub refused the merge (HTTP {status}). Check the pull request on GitHub for the reason."
                )));
            }
            (Err(_), None) => {
                return Err(io::Error::other(
                    "GitHub's reply was lost, so it is unknown whether the pull request was merged. Check it on GitHub before trying again.",
                ));
            }
        };
        let same =
            (after.revision.id, &after.revision.head) == (self.revision.id, &self.revision.head);
        if after.merged() {
            return if same {
                Ok(())
            } else {
                Err(io::Error::other(
                    "The pull request was merged with a different commit than the one you reviewed. Check it on GitHub.",
                ))
            };
        }
        let Some(current) = after.reviewed() else {
            return Err(io::Error::other(
                "The pull request was not merged and is no longer open for merging.",
            ));
        };
        if current.revision != self.revision || current.base != self.base {
            return Err(changed());
        }
        if refused.is_none() {
            return Err(io::Error::other(
                "GitHub's reply was lost, but the pull request is still open and was not merged. You can try again.",
            ));
        }
        Err(io::Error::other(
            match after.item["mergeable_state"].as_str() {
                Some("dirty") => {
                    "The branch conflicts with its base. Resolve the conflicts, push and try again."
                }
                Some("blocked") => {
                    "Required checks or reviews block this merge. Complete them and try again."
                }
                Some("behind") => {
                    "The branch must be updated with its base before it can be merged."
                }
                _ => {
                    "GitHub does not allow this merge now. The repository may have this merge method turned off."
                }
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{Request, serve};
    use serde_json::{Value, json};

    fn item() -> Value {
        json!({"id":42,"number":7,"state":"open","draft":false,"merged":false,
            "head":{"sha":"a".repeat(40),"ref":"fix","label":"sam:fix"},
            "base":{"sha":"b".repeat(40),"ref":"main","repo":{"full_name":"Owner/Repo"}}})
    }

    fn with(changes: &[(&str, Value)]) -> Value {
        let mut item = item();
        for (pointer, value) in changes {
            match item.pointer_mut(pointer) {
                Some(slot) => *slot = value.clone(),
                None => item[&pointer[1..]] = value.clone(),
            }
        }
        item
    }

    fn header(item: Value) -> Header {
        Header {
            revision: Revision::from_item("owner/repo", 7, &item).unwrap(),
            item,
            access: None,
        }
    }

    fn run(replies: Vec<(u16, Value)>) -> (io::Result<()>, Vec<Request>) {
        let reviewed = header(item()).reviewed().unwrap();
        let expected = replies.len();
        let replies = replies
            .into_iter()
            .map(|(status, body)| (status, body.to_string()))
            .collect();
        let started = std::time::Instant::now();
        let (result, requests) = serve(replies, |origin| {
            let base = format!("{origin}/repos/owner/repo");
            reviewed.merge_at(&base, Some("local-test"), MergeStrategy::Squash)
        });
        assert_eq!(requests.len(), expected);
        // The server cannot record a surplus request. One would wait for the client's 30 second limit.
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        (result, requests)
    }

    fn puts(requests: &[Request]) -> usize {
        requests.iter().filter(|r| r.method == "PUT").count()
    }

    #[test]
    fn only_an_open_pull_request_that_is_ready_can_be_reviewed_for_merging() {
        let reviewed = header(item()).reviewed().unwrap();
        assert_eq!((&*reviewed.head, &*reviewed.base), ("sam:fix", "main"));
        for change in [
            ("/state", json!("closed")),
            ("/draft", json!(true)),
            ("/merged", json!(true)),
            ("/merged_at", json!("2026-01-01T00:00:00Z")),
        ] {
            assert!(header(with(&[change])).reviewed().is_none());
        }
    }

    #[test]
    fn the_reviewed_commit_is_sent_once_with_the_account_that_checked_it() {
        let confirmed = json!({"merged":true,"sha":"c".repeat(40)});
        let (result, requests) = run(vec![(200, item()), (200, confirmed)]);
        result.unwrap();
        assert_eq!(requests[0].method, "GET");
        assert_eq!(
            (&*requests[1].method, &*requests[1].target),
            ("PUT", "/repos/owner/repo/pulls/7/merge")
        );
        assert_eq!(
            requests[1].payload,
            json!({"sha":"a".repeat(40),"merge_method":"squash"})
        );
        for request in &requests {
            assert!(request.headers.contains("authorization: bearer local-test"));
        }
    }

    #[test]
    fn a_target_that_changed_after_the_review_is_never_written_to() {
        for (pointer, value) in [
            ("/head/sha", json!("d".repeat(40))),
            ("/base/sha", json!("d".repeat(40))),
            ("/base/ref", json!("release")),
            ("/id", json!(43)),
            ("/base/repo/full_name", json!("other/repo")),
            ("/state", json!("closed")),
            ("/draft", json!(true)),
            ("/stack", json!({"number":3})),
        ] {
            let (result, requests) = run(vec![(200, with(&[(pointer, value)]))]);
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("was not merged") || error.contains("Nothing was sent"),
                "{pointer}: {error}"
            );
            assert_eq!(puts(&requests), 0, "{pointer}");
        }
    }

    #[test]
    fn a_changed_origin_or_account_stops_before_any_request() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            crate::git::checked(crate::git::git(dir.path()).args(args).output().unwrap()).unwrap()
        };
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "https://github.com/other/repo"]);
        let reviewed = header(item()).reviewed().unwrap();
        let merge = || {
            let error = reviewed.merge(dir.path(), MergeStrategy::Merge);
            error.unwrap_err().to_string()
        };
        assert!(merge().contains("neither origin nor upstream"));
        // It is where this pull request is, and is asked next for the account.
        git(&["remote", "add", "upstream", "git@github.com:Owner/Repo"]);
        assert!(merge().contains("account changed"));
        git(&["remote", "remove", "upstream"]);
        // This page has no account, so no selection can match it.
        git(&[
            "remote",
            "set-url",
            "origin",
            "https://github.com/owner/repo",
        ]);
        assert!(merge().contains("account changed"));
        let signed_out = reviewed.merge_at("http://127.0.0.1:9", None, MergeStrategy::Merge);
        assert_eq!(
            signed_out.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn refusals_name_the_reason_and_are_not_retried() {
        for (status, state, reason) in [
            (403, None, "may merge into main"),
            (404, None, "may merge into main"),
            (409, None, "changed after you reviewed"),
            (405, Some("dirty"), "conflicts"),
            (405, Some("blocked"), "Required checks or reviews"),
            (405, Some("behind"), "updated with its base"),
            (405, Some("clean"), "merge method"),
        ] {
            let mut replies = vec![(200, item()), (status, json!({"message":"No"}))];
            if let Some(state) = state {
                replies.push((200, with(&[("/mergeable_state", json!(state))])));
            }
            let (result, requests) = run(replies);
            let error = result.unwrap_err().to_string();
            assert!(error.contains(reason), "{status} {state:?}: {error}");
            assert_eq!(puts(&requests), 1);
        }
    }

    #[test]
    fn a_lost_reply_is_settled_by_reading_the_pull_request_and_never_sent_again() {
        let merged = with(&[("/state", json!("closed")), ("/merged", json!(true))]);
        let mut other = merged.clone();
        other["head"]["sha"] = "d".repeat(40).into();
        for (after, expected) in [
            ((200, merged), None),
            ((200, other), Some("different commit")),
            ((200, item()), Some("You can try again")),
            ((502, json!({})), Some("unknown whether")),
        ] {
            // A gateway error and an unreadable success both hide what GitHub did.
            for lost in [(502, json!({})), (200, json!({"merged":"?"}))] {
                let (result, requests) = run(vec![(200, item()), lost, after.clone()]);
                match expected {
                    None => result.unwrap(),
                    Some(text) => assert!(result.unwrap_err().to_string().contains(text)),
                }
                assert_eq!(puts(&requests), 1);
            }
        }
    }

    #[test]
    fn a_connection_closed_after_the_merge_was_sent_is_a_lost_reply() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/repos/owner/repo", listener.local_addr().unwrap());
        let merged = with(&[("/state", json!("closed")), ("/merged", json!(true))]);
        let server = std::thread::spawn(move || {
            let mut methods = vec![];
            for reply in [Some(item()), None, Some(merged)] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let (mut first, mut length) = (String::new(), 0);
                reader.read_line(&mut first).unwrap();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; length]).unwrap();
                methods.push(first.split(' ').next().unwrap().to_owned());
                if let Some(body) = reply.map(|item| item.to_string()) {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
            }
            methods
        });
        let reviewed = header(item()).reviewed().unwrap();
        let result = reviewed.merge_at(&base, Some("local-test"), MergeStrategy::Merge);
        assert_eq!(server.join().unwrap(), ["GET", "PUT", "GET"]);
        result.unwrap();
    }
}
