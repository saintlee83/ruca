//! What the REST pages of a pull request leave out: which review threads are resolved, the
//! reactions of the selected account, which comments are its own or hidden, and whether it may
//! edit the pull request. A change is checked, sent once and read back.

use super::{
    Header, Revision, access, invalid,
    lifecycle::{refusal, send_graph},
    repository, token,
};
use crate::{
    accounts::Access,
    github::{
        manage,
        timeline::{self, Timeline},
    },
};
use serde_json::{Value, json};
use std::{collections::HashMap, io, path::Path, sync::Arc};

/// The comments and reviews that one call reads.
pub const LIMIT: usize = 100;
/// Pages of 100 review threads.
const THREAD_PAGES: usize = 30;

const THREADS: &str = r#"query RucaReviewThreads($owner:String!,$repo:String!,$number:Int!,$after:String){
  repository(owner:$owner,name:$repo){nameWithOwner pullRequest(number:$number){number viewerCanUpdate
    reviewThreads(first:100,after:$after){pageInfo{hasNextPage endCursor}
      nodes{id isResolved comments(first:1){nodes{id}}}}EVENTS}}
}"#;
pub(in crate::github) const NODES: &str = r#"nodes(ids:$ids){id
  ... on Reactable{reactionGroups{content viewerHasReacted reactors{totalCount}}}
  ... on Comment{viewerDidAuthor} ... on Updatable{viewerCanUpdate}
  ... on Minimizable{isMinimized minimizedReason}}"#;
const NODE: &str = "query($id:ID!){node(id:$id){id ... on PullRequestReviewThread{isResolved} ... on Reactable{reactionGroups{content viewerHasReacted reactors{totalCount}}}}}";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub node: String,
    pub resolved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reaction {
    /// GitHub's name, such as THUMBS_UP.
    pub content: String,
    pub count: u64,
    pub mine: bool,
}

/// What GitHub says of a comment or review besides its text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Note {
    /// The account wrote it and may edit it.
    pub own: bool,
    /// Why GitHub hides it, such as "spam", or nothing if it does not say. None is not hidden.
    pub hidden: Option<String>,
}

#[derive(Default)]
pub struct Marks {
    /// By the node ID of the comment that starts the thread.
    pub threads: HashMap<String, Thread>,
    /// By the node ID of a comment or review.
    pub reactions: HashMap<String, Vec<Reaction>>,
    /// By the node ID of a comment or review.
    pub notes: HashMap<String, Note>,
    /// Whether the account may edit the title and the description. None is not known.
    pub may_edit: Option<bool>,
    /// What happened in between, if that was asked for.
    pub timeline: Option<Arc<Timeline>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Resolved(bool),
    Reaction { content: &'static str, add: bool },
}

/// A thread or comment as it is after a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub resolved: Option<bool>,
    pub reactions: Vec<Reaction>,
}

fn incomplete() -> io::Error {
    invalid("GitHub returned incomplete comment information.")
}

fn reactions(node: &Value) -> Vec<Reaction> {
    let groups = node["reactionGroups"].as_array().into_iter().flatten();
    groups
        .filter_map(|group| {
            Some(Reaction {
                content: group["content"].as_str()?.to_owned(),
                count: group["reactors"]["totalCount"].as_u64()?,
                mine: group["viewerHasReacted"] == true,
            })
        })
        .collect()
}

pub(in crate::github) type Nodes = (HashMap<String, Vec<Reaction>>, HashMap<String, Note>);

/// The reactions and notes of the first `LIMIT` of these comments and reviews.
pub(in crate::github) fn read_nodes(
    base: &str,
    token: Option<&str>,
    nodes: &[String],
) -> io::Result<Nodes> {
    let ids = &nodes[..nodes.len().min(LIMIT)];
    let query = format!("query($ids:[ID!]!){{{NODES}}}");
    let data = manage::graph_operation(base, &query, None, json!({"ids":ids}), token)?;
    told(&data)
}

/// What an answer to [`NODES`] says of each comment and review.
pub(in crate::github) fn told(data: &Value) -> io::Result<Nodes> {
    let mut read = Nodes::default();
    for node in data["nodes"].as_array().ok_or_else(incomplete)? {
        // A comment deleted meanwhile is null.
        let Some(id) = node["id"].as_str() else {
            continue;
        };
        let note = Note {
            own: node["viewerDidAuthor"] == true && node["viewerCanUpdate"] == true,
            hidden: (node["isMinimized"] == true).then(|| {
                let reason = node["minimizedReason"].as_str().unwrap_or_default();
                reason.to_lowercase()
            }),
        };
        read.0.insert(id.to_owned(), reactions(node));
        read.1.insert(id.to_owned(), note);
    }
    Ok(read)
}

impl State {
    fn has(&self, mark: Mark) -> bool {
        match mark {
            Mark::Resolved(resolved) => self.resolved == Some(resolved),
            Mark::Reaction { content, add } => {
                let mine = |r: &Reaction| r.content == content && r.mine;
                self.reactions.iter().any(mine) == add
            }
        }
    }

    fn apply(&mut self, mark: Mark) {
        match mark {
            Mark::Resolved(resolved) => self.resolved = Some(resolved),
            Mark::Reaction { content, add } => {
                if let Some(row) = self.reactions.iter_mut().find(|r| r.content == content) {
                    row.mine = add;
                    row.count = if add {
                        row.count + 1
                    } else {
                        row.count.saturating_sub(1)
                    };
                }
            }
        }
    }
}

impl Revision {
    /// The state of every review thread, and the reactions of `nodes`, at most `LIMIT`. `events`
    /// tells whether to read what happened in between too.
    pub fn marks(&self, path: &Path, nodes: &[String], events: bool) -> io::Result<Marks> {
        self.marks_at(&self.address(path)?, token(path)?.as_deref(), nodes, events)
    }

    fn marks_at(
        &self,
        base: &str,
        token: Option<&str>,
        nodes: &[String],
        events: bool,
    ) -> io::Result<Marks> {
        let mut marks = Marks::default();
        let (owner, repo) = repository(base)?.split_once('/').ok_or_else(incomplete)?;
        let mut after = Value::Null;
        for page in 1.. {
            let vars = json!({"owner":owner,"repo":repo,"number":self.number,"after":after});
            let query = |events: &str| THREADS.replace("EVENTS", events);
            // What happened in between comes along with the first page.
            let events = events && page == 1;
            let asked = events.then(timeline::of_pull).unwrap_or_default();
            let (data, whole) = timeline::joined(base, query, &asked, &vars, token)?;
            let found = &data["repository"];
            let pull = &found["pullRequest"];
            if !found["nameWithOwner"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(&self.repo))
                || pull["number"] != self.number
            {
                return Err(invalid("GitHub returned a different pull request."));
            }
            marks.may_edit = pull["viewerCanUpdate"].as_bool();
            if events {
                let item = (&*self.repo, self.number);
                let timeline = timeline::read(base, token, item, pull, whole);
                marks.timeline = Some(Arc::new(timeline));
            }
            let threads = &pull["reviewThreads"];
            for thread in threads["nodes"].as_array().ok_or_else(incomplete)? {
                let (Some(node), Some(resolved)) =
                    (thread["id"].as_str(), thread["isResolved"].as_bool())
                else {
                    return Err(incomplete());
                };
                if let Some(root) = thread["comments"]["nodes"][0]["id"].as_str() {
                    let node = node.to_owned();
                    marks
                        .threads
                        .insert(root.to_owned(), Thread { node, resolved });
                }
            }
            if threads["pageInfo"]["hasNextPage"] != true || page == THREAD_PAGES {
                break;
            }
            after = threads["pageInfo"]["endCursor"].clone();
            if !after.is_string() {
                return Err(incomplete());
            }
        }
        if !nodes.is_empty() {
            (marks.reactions, marks.notes) = read_nodes(base, token, nodes)?;
        }
        Ok(marks)
    }

    /// Sends at most one change to a thread or comment of this pull request. A new head or
    /// base does not matter to it. `reviewed` is the account that read the page.
    pub fn mark(
        &self,
        path: &Path,
        reviewed: Option<&Access>,
        node: &str,
        mark: Mark,
    ) -> io::Result<State> {
        let base = self.address(path)?;
        let access = access(path)?;
        if reviewed != Some(&access) {
            return Err(invalid(
                "The GitHub account changed after you opened this pull request, so nothing was sent. Refresh it and try again.",
            ));
        }
        self.mark_at(&base, access.token.as_deref(), node, mark)
    }

    fn mark_at(
        &self,
        base: &str,
        token: Option<&str>,
        node: &str,
        mark: Mark,
    ) -> io::Result<State> {
        if token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Select a GitHub account, or set GH_TOKEN or GITHUB_TOKEN, to change comments.",
            ));
        }
        let read = || -> io::Result<State> {
            let data = manage::graph_operation(base, NODE, None, json!({"id":node}), token)?;
            let found = &data["node"];
            if found["id"] != node {
                return Err(invalid("The comment is no longer on GitHub."));
            }
            Ok(State {
                resolved: found["isResolved"].as_bool(),
                reactions: reactions(found),
            })
        };
        let unsent = |error: io::Error| {
            io::Error::new(
                error.kind(),
                format!("Could not check the comment, so nothing was sent. {error}"),
            )
        };
        let now = Header::read_at(base, self.number, token).map_err(unsent)?;
        if now.revision.id != self.id {
            return Err(invalid(
                "GitHub returned a different pull request, so nothing was sent.",
            ));
        }
        let mut state = read().map_err(unsent)?;
        if state.has(mark) {
            return Ok(state);
        }
        let change = match mark {
            Mark::Resolved(resolved) => manage::Change::Thread { node, resolved },
            Mark::Reaction { content, add } => manage::Change::Reaction { node, content, add },
        };
        let Err(error) = send_graph(base, &now.item, change, token) else {
            state.apply(mark);
            return Ok(state);
        };
        // The change is never sent again from here. The comment itself tells what happened.
        let after = read();
        if let Ok(after) = &after
            && after.has(mark)
        {
            return Ok(after.clone());
        }
        Err(io::Error::other(match (refusal(&error), after) {
            (Some(reason), _) => format!("GitHub refused the change. {reason}"),
            (None, Ok(_)) => {
                "GitHub did not confirm the change and the comment does not show it. You can try again.".into()
            }
            (None, Err(_)) => {
                "GitHub's reply was lost, so it is unknown whether the change was made. Check it on GitHub before trying again.".into()
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{Request, serve};

    fn pull(id: u64) -> Value {
        json!({"id":id,"node_id":"PR","number":7,"head":{"sha":"c".repeat(40)},
            "base":{"sha":"b".repeat(40),"repo":{"full_name":"Owner/Repo"}}})
    }
    fn selected() -> Revision {
        Revision::from_item("owner/repo", 7, &pull(42)).unwrap()
    }
    fn thread(resolved: bool) -> Value {
        json!({"data":{"node":{"id":"T","isResolved":resolved}}})
    }
    fn heart(count: u64, mine: bool) -> Value {
        json!({"data":{"node":{"id":"C","reactionGroups":[
            {"content":"HEART","viewerHasReacted":mine,"reactors":{"totalCount":count}}]}}})
    }
    fn owned(node: &str, pr: &str) -> Value {
        json!({"data":{"node":{"id":node,"pullRequest":{"id":pr}}}})
    }
    fn run(node: &str, mark: Mark, steps: Vec<(u16, Value)>) -> (io::Result<State>, Vec<Request>) {
        let expected = steps.len();
        let steps = steps.into_iter().map(|(s, v)| (s, v.to_string())).collect();
        let (result, requests) = serve(steps, |origin| {
            let base = format!("{origin}/repos/owner/repo");
            selected().mark_at(&base, Some("fixture"), node, mark)
        });
        assert_eq!(requests.len(), expected);
        (result, requests)
    }
    fn writes(requests: &[Request]) -> usize {
        let query = |r: &&Request| {
            r.payload["query"]
                .as_str()
                .is_some_and(|q| q.starts_with("mutation"))
        };
        requests.iter().filter(query).count()
    }

    #[test]
    fn threads_and_reactions_are_read_for_the_selected_pull_request_only() {
        let page = |name: &str, node: &str, next: bool| {
            json!({"data":{"repository":{"nameWithOwner":name,"pullRequest":{"number":7,"viewerCanUpdate":false,
                "timelineItems":{"pageInfo":{},"nodes":[
                    {"__typename":"MergedEvent","createdAt":"2026-01-01T08:00:00Z"}]},
                "reviewThreads":{"pageInfo":{"hasNextPage":next,"endCursor":"next"},
                    "nodes":[{"id":node,"isResolved":next,"comments":{"nodes":[{"id":format!("root-{node}")}]}}]}}}}})
            .to_string()
        };
        let groups = json!({"data":{"nodes":[null,
            {"id":"C","viewerDidAuthor":true,"viewerCanUpdate":true,"isMinimized":false,"reactionGroups":[
                {"content":"EYES","viewerHasReacted":true,"reactors":{"totalCount":2}}]},
            {"id":"D","viewerDidAuthor":false,"viewerCanUpdate":true,"isMinimized":true,
                "minimizedReason":"SPAM"}]}});
        let steps = vec![
            (200, page("Owner/Repo", "T1", true)),
            (200, page("Owner/Repo", "T2", false)),
            (200, groups.to_string()),
        ];
        let read = |origin: &str, events| {
            let base = format!("{origin}/repos/owner/repo");
            selected().marks_at(&base, Some("fixture"), &["gone".into(), "C".into()], events)
        };
        let (marks, requests) = serve(steps, |origin| read(origin, true));
        let marks = marks.unwrap();
        let asked = |at: usize| requests[at].payload["query"].as_str().unwrap();
        assert!(asked(0).contains("timelineItems") && !asked(1).contains("timelineItems"));
        let kind = marks.timeline.unwrap().events[0].kind;
        assert_eq!(kind, timeline::Kind::Merged);
        assert_eq!(requests[1].payload["variables"]["after"], "next");
        assert!(marks.threads["root-T1"].resolved && !marks.threads["root-T2"].resolved);
        assert_eq!(marks.threads["root-T2"].node, "T2");
        assert_eq!(marks.may_edit, Some(false));
        assert_eq!(marks.reactions["C"][0].count, 2);
        assert!(marks.reactions["C"][0].mine && marks.reactions.len() == 2);
        // Someone with write access may edit the comments of others on GitHub, but not here.
        let note = |own, hidden: Option<&str>| Note {
            own,
            hidden: hidden.map(str::to_owned),
        };
        assert_eq!(marks.notes["C"], note(true, None));
        assert_eq!(marks.notes["D"], note(false, Some("spam")));
        // For the comments after the first hundred, the events are not read once more.
        let steps = vec![
            (200, page("Owner/Repo", "T1", false)),
            (200, groups.to_string()),
        ];
        let (marks, requests) = serve(steps, |origin| read(origin, false));
        let asked = requests[0].payload["query"].as_str().unwrap();
        assert!(!asked.contains("timelineItems") && marks.unwrap().timeline.is_none());
        let steps = vec![(200, page("other/repo", "T1", false))];
        let (other, _) = serve(steps, |origin| read(origin, true));
        assert!(other.is_err());
    }

    #[test]
    fn a_change_is_checked_and_sent_once() {
        let done = json!({"data":{"result":{"thread":{"id":"T","isResolved":true}}}});
        let (state, requests) = run(
            "T",
            Mark::Resolved(true),
            vec![
                (200, pull(42)),
                (200, thread(false)),
                (200, owned("T", "PR")),
                (200, done),
            ],
        );
        assert_eq!(state.unwrap().resolved, Some(true));
        assert_eq!(writes(&requests), 1);

        let done = json!({"data":{"result":{"subject":{"id":"C"},
            "reactionGroups":[{"content":"HEART","viewerHasReacted":true}]}}});
        let add = Mark::Reaction {
            content: "HEART",
            add: true,
        };
        let (state, requests) = run(
            "C",
            add,
            vec![
                (200, pull(42)),
                (200, heart(2, false)),
                (200, owned("C", "PR")),
                (200, done),
            ],
        );
        let state = state.unwrap();
        assert!(state.reactions[0].mine && state.reactions[0].count == 3);
        assert_eq!(writes(&requests), 1);
    }

    #[test]
    fn nothing_is_sent_when_it_is_done_already_or_the_target_is_another() {
        let resolve = Mark::Resolved(true);
        let (state, requests) = run("T", resolve, vec![(200, pull(42)), (200, thread(true))]);
        assert_eq!(state.unwrap().resolved, Some(true));
        assert_eq!(writes(&requests), 0);
        let (state, requests) = run("T", resolve, vec![(200, pull(43))]);
        assert!(state.unwrap_err().to_string().contains("nothing was sent"));
        assert_eq!(writes(&requests), 0);
        let steps = vec![
            (200, pull(42)),
            (200, thread(false)),
            (200, owned("T", "ANOTHER")),
            (200, thread(false)),
        ];
        let (state, requests) = run("T", resolve, steps);
        assert!(state.is_err());
        assert_eq!(writes(&requests), 0);
    }

    #[test]
    fn a_lost_reply_is_settled_by_reading_and_never_by_sending_again() {
        let resolve = Mark::Resolved(true);
        for (after, message) in [
            ((200, thread(true)), None),
            ((200, thread(false)), Some("You can try again")),
            ((503, json!({})), Some("unknown whether")),
        ] {
            let steps = vec![
                (200, pull(42)),
                (200, thread(false)),
                (200, owned("T", "PR")),
                (502, json!({})),
                after,
            ];
            let (state, requests) = run("T", resolve, steps);
            assert_eq!(writes(&requests), 1);
            match message {
                None => assert_eq!(state.unwrap().resolved, Some(true)),
                Some(text) => assert!(state.unwrap_err().to_string().contains(text)),
            }
        }
        let refused = json!({"errors":[{"type":"FORBIDDEN"}]});
        let steps = vec![
            (200, pull(42)),
            (200, thread(false)),
            (200, owned("T", "PR")),
            (200, refused),
            (200, thread(false)),
        ];
        let (state, _) = run("T", resolve, steps);
        assert!(state.unwrap_err().to_string().starts_with("GitHub refused"));
    }
}
