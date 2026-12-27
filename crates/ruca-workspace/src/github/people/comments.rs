//! Changes the text of a comment or review that the selected account wrote itself. A lost
//! answer is settled by reading the comment, never by sending again.

use super::{ACCEPT, Item, invalid, refused, same_text, status};
use crate::github::{
    check_body,
    manage::graph_operation,
    pull_details::{
        Collection,
        marks::{LIMIT, NODES, Note, read_nodes, told},
    },
    read_json, request,
    timeline::{self, Timeline},
};
use reqwest::Method;
use serde_json::{Value, json};
use std::{collections::HashMap, io, path::Path};

const OWN: &str = "query($id:ID!){node(id:$id){id ... on Comment{viewerDidAuthor} ... on Updatable{viewerCanUpdate}}}";

/// A comment as the page shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// Where it stands, which a file does not.
    pub source: Collection,
    pub id: u64,
    pub node: String,
    pub text: String,
}

fn text(item: &Value) -> &str {
    item["body"].as_str().unwrap_or_default()
}

/// What GitHub says of each comment, by node, and what happened if that was asked for.
pub type Notes = (HashMap<String, Note>, Option<Timeline>);

impl Item {
    /// What GitHub says of `nodes`, the comments on the page of this item, at most
    /// [`LIMIT`], and `events` tells whether to read what happened in between too. It says nothing
    /// without an account.
    pub fn notes(&self, path: &Path, nodes: &[String], events: bool) -> io::Result<Notes> {
        let selected = self.selection(path)?;
        self.check_account(path)?;
        let Some(token) = selected.token.as_deref() else {
            return Ok(Default::default());
        };
        self.notes_at(&selected.target.base, token, nodes, events)
    }

    fn notes_at(
        &self,
        base: &str,
        token: &str,
        nodes: &[String],
        events: bool,
    ) -> io::Result<Notes> {
        let token = Some(token);
        let repo = self.repository();
        let Some((owner, name)) = repo.split_once('/').filter(|_| events) else {
            return Ok((read_nodes(base, token, nodes)?.1, None));
        };
        let ids = &nodes[..nodes.len().min(LIMIT)];
        let vars = json!({"ids":ids,"owner":owner,"repo":name,"number":self.number()});
        let query = |events: &str| {
            // GitHub refuses a query that names a variable and does not use it.
            let more = if events.is_empty() {
                ""
            } else {
                ",$owner:String!,$repo:String!,$number:Int!"
            };
            format!("query($ids:[ID!]!{more}){{{NODES} {events}}}")
        };
        let (data, whole) = timeline::joined(base, query, &timeline::of_item(), &vars, token)?;
        let found = &data["repository"]["issueOrPullRequest"];
        let events = timeline::read(base, token, (repo, self.number()), found, whole);
        Ok((told(&data)?.1, Some(events)))
    }

    /// Puts `after` in the place of the text of `shown`. Sends at most one request that writes,
    /// and none if the comment is another account's or has another text by now.
    pub fn edit_comment(&self, path: &Path, shown: &Shown, after: &str) -> io::Result<Value> {
        let selected = self.selection(path)?;
        self.check_account(path)?;
        self.edit_comment_at(
            &selected.target.base,
            selected.token.as_deref(),
            shown,
            after,
            || self.selection(path).is_ok_and(|now| now == selected),
        )
    }

    fn edit_comment_at(
        &self,
        base: &str,
        token: Option<&str>,
        shown: &Shown,
        after: &str,
        still_selected: impl FnOnce() -> bool,
    ) -> io::Result<Value> {
        check_body(after, false)?;
        if token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Configure a GitHub account, GH_TOKEN or GITHUB_TOKEN to change a comment.",
            ));
        }
        let (number, id) = (self.number(), shown.id);
        let (method, address, field, place) = match shown.source {
            Collection::Comments => {
                let address = format!("/issues/comments/{id}");
                (Method::PATCH, address, "issue_url", "issues")
            }
            Collection::Threads => {
                let address = format!("/pulls/comments/{id}");
                (Method::PATCH, address, "pull_request_url", "pulls")
            }
            Collection::Reviews => {
                let address = format!("/pulls/{number}/reviews/{id}");
                (Method::PUT, address, "pull_request_url", "pulls")
            }
            Collection::Files => return Err(invalid("A file is not a comment.")),
        };
        let name = shown.source.said();
        let repo = self.repository();
        let place = format!("https://api.github.com/repos/{repo}/{place}/{number}");
        let read = || -> io::Result<Value> {
            let item: Value =
                read_json(request(Method::GET, base, &address, ACCEPT, None, token)?)?;
            let here = item[field].as_str();
            if item["id"] != id || !here.is_some_and(|url| url.eq_ignore_ascii_case(&place)) {
                return Err(invalid(format!("GitHub returned a different {name}.")));
            }
            Ok(item)
        };
        let unsent = |error: io::Error| {
            let kind = error.kind();
            let message = format!("Could not check the {name}, so nothing was sent. {error}");
            io::Error::new(kind, message)
        };
        let own = graph_operation(base, OWN, None, json!({"id":shown.node}), token);
        let own = &own.map_err(unsent)?["node"];
        if own["id"] != shown.node.as_str() {
            return Err(invalid(format!(
                "The {name} is no longer on GitHub, so nothing was sent."
            )));
        }
        if own["viewerDidAuthor"] != true || own["viewerCanUpdate"] != true {
            return Err(invalid(format!(
                "GitHub does not let the selected account edit this {name}, so nothing was sent."
            )));
        }
        let now = read().map_err(unsent)?;
        if now["node_id"] != shown.node.as_str() {
            return Err(unsent(invalid("GitHub returned a different one.")));
        }
        if same_text(text(&now), after) {
            return Ok(now);
        }
        if !same_text(text(&now), &shown.text) {
            return Err(invalid(format!(
                "The {name} changed on GitHub since this page was read, so nothing was sent. Refresh this page to compare it with yours."
            )));
        }
        if !still_selected() {
            return Err(self.remote().changed());
        }
        let body = Some(json!({"body":after}));
        let sent = request(method, base, &address, ACCEPT, body, token).and_then(read_json);
        let applied = |item: &Value| {
            item["id"] == id && item["body"].is_string() && same_text(text(item), after)
        };
        let error = match sent {
            Ok(item) if applied(&item) => return Ok(item),
            Ok(_) => None,
            Err(error) => Some(error),
        };
        // Never sent again from here. The comment itself tells what happened.
        let message = match (error, read()) {
            (_, Ok(item)) if applied(&item) => return Ok(item),
            (Some(error), _)
                if refused(&error)
                    || status(&error).is_some_and(|code| code < 500 && code != 408) =>
            {
                format!("GitHub refused this change. {error}")
            }
            (None, Ok(_)) => "GitHub accepted the request but did not make this change.".into(),
            (Some(_), Ok(_)) => format!(
                "GitHub's reply was lost and the {name} does not show this change. You can try again."
            ),
            (_, Err(_)) => format!(
                "GitHub's reply was lost, so it is unknown whether the {name} was changed. Refresh this page before you try again."
            ),
        };
        Err(io::Error::other(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::{
        issues::{Remote, Target},
        pull_details::Revision,
        service_test::{Request, serve},
    };

    fn on_pull() -> Item {
        let pull = json!({"id":42,"number":7,"head":{"sha":"a".repeat(40)},
            "base":{"sha":"b".repeat(40),"repo":{"full_name":"Owner/Repo"}}});
        Item::Pull(Revision::from_item("owner/repo", 7, &pull).unwrap(), None)
    }

    fn on_issue() -> Item {
        let issue = json!({"id":86,"number":7,
            "repository_url":"https://api.github.com/repos/owner/repo"});
        let target = Target::from_item(&issue).unwrap();
        Item::Issue(target, Remote::Origin, None)
    }

    fn shown(source: Collection) -> Shown {
        Shown {
            source,
            id: 11,
            node: "C".into(),
            text: "Before\nand more".into(),
        }
    }

    fn comment(body: &str) -> Value {
        let api = "https://api.github.com/repos/Owner/Repo";
        json!({"id":11,"node_id":"C","body":body,"issue_url":format!("{api}/issues/7"),
            "pull_request_url":format!("{api}/pulls/7")})
    }

    fn own(mine: bool, may: bool) -> Value {
        json!({"data":{"node":{"id":"C","viewerDidAuthor":mine,"viewerCanUpdate":may}}})
    }

    fn run(
        item: &Item,
        source: Collection,
        steps: Vec<(u16, Value)>,
        still_selected: bool,
    ) -> (io::Result<Value>, Vec<Request>) {
        let expected = steps.len();
        let steps = steps.into_iter().map(|(s, v)| (s, v.to_string())).collect();
        let started = std::time::Instant::now();
        let (result, requests) = serve(steps, |origin| {
            let base = format!("{origin}/repos/owner/repo");
            let shown = shown(source);
            item.edit_comment_at(&base, Some("fixture"), &shown, "After", || still_selected)
        });
        assert_eq!(requests.len(), expected, "{result:?}");
        // The server cannot record a surplus request. One would wait for the client's limit.
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        let bearer = "authorization: bearer fixture";
        assert!(requests.iter().all(|r| r.headers.contains(bearer)));
        (result, requests)
    }

    fn writes(requests: &[Request]) -> Vec<&Request> {
        let write = |r: &&Request| !matches!(r.method.as_str(), "GET" | "POST");
        requests.iter().filter(write).collect()
    }

    #[test]
    fn your_own_comment_is_checked_and_changed_once_at_its_own_address() {
        for (item, source, method, address) in [
            (
                on_issue(),
                Collection::Comments,
                "PATCH",
                "/issues/comments/11",
            ),
            (
                on_pull(),
                Collection::Comments,
                "PATCH",
                "/issues/comments/11",
            ),
            (
                on_pull(),
                Collection::Threads,
                "PATCH",
                "/pulls/comments/11",
            ),
            (on_pull(), Collection::Reviews, "PUT", "/pulls/7/reviews/11"),
        ] {
            // GitHub gives back the line ends of a text that was written on its page.
            let steps = vec![
                (200, own(true, true)),
                (200, comment("Before\r\nand more\r\n")),
                (200, comment("After")),
            ];
            let (result, requests) = run(&item, source, steps, true);
            assert_eq!(result.unwrap()["body"], "After");
            let address = format!("/repos/owner/repo{address}");
            assert_eq!(requests[0].payload["variables"], json!({"id":"C"}));
            assert_eq!(requests[1].target, address);
            let writes = writes(&requests);
            assert_eq!(writes.len(), 1);
            assert_eq!(
                (writes[0].method.as_str(), &writes[0].target),
                (method, &address)
            );
            assert_eq!(writes[0].payload, json!({"body":"After"}));
        }
    }

    #[test]
    fn nothing_is_sent_for_a_foreign_changed_moved_or_missing_comment() {
        let mut elsewhere = comment("Before\nand more");
        elsewhere["pull_request_url"] = "https://api.github.com/repos/owner/repo/pulls/8".into();
        let mut other = comment("Before\nand more");
        other["node_id"] = "D".into();
        for (steps, said) in [
            (vec![(200, own(false, true))], "does not let"),
            (vec![(200, own(true, false))], "does not let"),
            (vec![(200, json!({"data":{"node":null}}))], "no longer on"),
            (vec![(502, json!({}))], "Could not check"),
            (vec![(200, own(true, true)), (404, json!({}))], "HTTP 404"),
            (vec![(200, own(true, true)), (200, elsewhere)], "different"),
            (vec![(200, own(true, true)), (200, other)], "different"),
            (
                vec![(200, own(true, true)), (200, comment("Someone else's"))],
                "changed on GitHub",
            ),
        ] {
            let (result, requests) = run(&on_pull(), Collection::Threads, steps, true);
            let error = result.unwrap_err().to_string();
            assert!(error.contains(said), "{error}");
            assert!(writes(&requests).is_empty());
        }
        // The account was switched while the comment was being checked.
        let steps = vec![(200, own(true, true)), (200, comment("Before\nand more"))];
        let (result, requests) = run(&on_pull(), Collection::Threads, steps, false);
        assert!(result.is_err() && writes(&requests).is_empty());
        // What GitHub has already is not sent again.
        let steps = vec![(200, own(true, true)), (200, comment("After"))];
        let (result, requests) = run(&on_pull(), Collection::Threads, steps, true);
        assert!(result.is_ok() && writes(&requests).is_empty());
        // Without a token, or without a text, not even the comment is read.
        for (token, after) in [(None, "After"), (Some("fixture"), " \n")] {
            let (result, requests) = serve(vec![], |origin| {
                let base = format!("{origin}/repos/owner/repo");
                let shown = shown(Collection::Comments);
                on_pull().edit_comment_at(&base, token, &shown, after, || true)
            });
            assert!(result.is_err() && requests.is_empty());
        }
    }

    #[test]
    fn a_lost_reply_is_settled_by_reading_and_a_refusal_is_told() {
        let old = || comment("Before\nand more");
        for (sent, after, said) in [
            ((502, json!({})), (200, comment("After")), None),
            ((502, json!({})), (200, old()), Some("You can try again")),
            ((502, json!({})), (503, json!({})), Some("it is unknown")),
            ((200, old()), (200, old()), Some("did not make this change")),
            ((403, json!({})), (200, old()), Some("GitHub refused")),
            ((422, json!({})), (503, json!({})), Some("GitHub refused")),
        ] {
            let steps = vec![(200, own(true, true)), (200, old()), sent, after];
            let (result, requests) = run(&on_pull(), Collection::Comments, steps, true);
            assert_eq!(writes(&requests).len(), 1);
            match said {
                None => assert_eq!(result.unwrap()["body"], "After"),
                Some(said) => {
                    let error = result.unwrap_err().to_string();
                    assert!(error.contains(said), "{error}");
                }
            }
        }
    }

    #[test]
    fn events_come_with_the_notes_in_one_request_also_when_there_is_no_comment() {
        let event = json!({"__typename":"ReopenedEvent","createdAt":"2026-01-01T08:00:00Z"});
        let found = json!({"number":7,"timelineItems":{"pageInfo":{},"nodes":[event]}});
        let read = |nodes: &[String], events| {
            let own: Vec<_> = (nodes.iter())
                .map(|id| json!({"id":id,"viewerDidAuthor":true,"viewerCanUpdate":true}))
                .collect();
            let data = json!({"nodes":own,"repository":{"issueOrPullRequest":found}});
            let step = (200, json!({"data":data}).to_string());
            serve(vec![step], |origin| {
                let base = format!("{origin}/repos/owner/repo");
                on_issue()
                    .notes_at(&base, "fixture", nodes, events)
                    .unwrap()
            })
        };
        for nodes in [vec!["C".to_owned()], vec![]] {
            let ((notes, timeline), requests) = read(&nodes, true);
            assert_eq!(notes.len(), nodes.len());
            assert_eq!(timeline.unwrap().events.len(), 1);
            assert_eq!(
                requests[0].payload["variables"],
                json!({"ids":nodes,"owner":"owner","repo":"repo","number":7})
            );
        }
        let ((notes, timeline), requests) = read(&["C".to_owned()], false);
        assert!(notes["C"].own && timeline.is_none());
        let asked = requests[0].payload["query"].as_str().unwrap();
        assert!(!asked.contains("timelineItems") && !asked.contains("$owner"));
    }

    #[test]
    fn a_page_read_by_another_account_changes_nothing() {
        // Its remote is not looked at before the path, which does not exist.
        let path = Path::new("missing-checkout");
        let shown = shown(Collection::Comments);
        assert!(on_pull().edit_comment(path, &shown, "After").is_err());
        assert!(on_issue().notes(path, &["C".into()], true).is_err());
    }
}
