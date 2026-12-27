//! What happened to an issue or pull request between its comments. It is asked for in the GraphQL
//! query that says more about those comments, and a fault in it leaves the rest of that answer alone.

use super::{
    HttpFailure, full_name,
    manage::{GraphFailure, graph_data, graph_operation, graph_response},
};
use serde_json::{Value, json};
use std::io;

/// Pages of 100 events, the latest first.
const PAGES: usize = 10;
const TYPES: &str = "ASSIGNED_EVENT,UNASSIGNED_EVENT,LABELED_EVENT,UNLABELED_EVENT,CONNECTED_EVENT,DISCONNECTED_EVENT,CROSS_REFERENCED_EVENT,REFERENCED_EVENT,RENAMED_TITLE_EVENT,CLOSED_EVENT,REOPENED_EVENT";
/// The name of a team needs a scope that an account can lack, and would then spoil the answer.
const NODES: &str = r"__typename
  ... on AssignedEvent{createdAt actor{__typename login} assignee{... on Actor{login}}}
  ... on UnassignedEvent{createdAt actor{__typename login} assignee{... on Actor{login}}}
  ... on LabeledEvent{createdAt actor{__typename login} label{name}}
  ... on UnlabeledEvent{createdAt actor{__typename login} label{name}}
  ... on ConnectedEvent{createdAt actor{__typename login} subject{ITEM}}
  ... on DisconnectedEvent{createdAt actor{__typename login} subject{ITEM}}
  ... on CrossReferencedEvent{createdAt actor{__typename login} willCloseTarget source{ITEM}}
  ... on ReferencedEvent{createdAt actor{__typename login} commit{COMMIT}}
  ... on RenamedTitleEvent{createdAt actor{__typename login} previousTitle currentTitle}
  ... on ClosedEvent{createdAt actor{__typename login} stateReason closer{ITEMS ... on Commit{COMMIT}} duplicateOf{ITEM}}
  ... on ReopenedEvent{createdAt actor{__typename login}}";
const PULL_TYPES: &str = ",REVIEW_REQUESTED_EVENT,REVIEW_REQUEST_REMOVED_EVENT,MERGED_EVENT";
const PULL_NODES: &str = r"
  ... on ReviewRequestedEvent{createdAt actor{__typename login} requestedReviewer{__typename ... on Actor{login}}}
  ... on ReviewRequestRemovedEvent{createdAt actor{__typename login} requestedReviewer{__typename ... on Actor{login}}}
  ... on MergedEvent{createdAt actor{__typename login} commit{COMMIT}}";
const PULL_ITEM: &str = "... on PullRequest{__typename number title repository{nameWithOwner}}";
const ITEM: &str = "... on Issue{__typename number title repository{nameWithOwner}} ... on PullRequest{__typename number title repository{nameWithOwner}}";
const COMMIT: &str = "oid messageHeadline repository{nameWithOwner}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Assigned,
    Unassigned,
    Labeled,
    Unlabeled,
    ReviewRequested,
    ReviewUnrequested,
    /// Linked, so that one closes the other.
    Linked,
    Unlinked,
    Mentioned,
    /// By a commit.
    Referenced,
    Renamed,
    Closed,
    Completed,
    NotPlanned,
    Duplicate,
    Reopened,
    Merged,
}

/// A person, label, issue, pull request or commit that an event is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subject {
    pub name: String,
    /// The title that belongs to a number or commit.
    pub title: String,
    /// Its page on GitHub.
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// In the form of the times of the comments.
    pub at: String,
    pub actor: String,
    pub bot: bool,
    pub kind: Kind,
    pub subject: Option<Subject>,
}

/// The events of one item, the oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Timeline {
    pub events: Vec<Event>,
    /// GitHub has more than these.
    pub cut: bool,
}

/// The events in a query for a pull request, or else for an issue. `at` places the page.
fn field(pull: bool, at: &str) -> String {
    let (types, nodes) = if pull {
        (PULL_TYPES, PULL_NODES)
    } else {
        ("", "")
    };
    let nodes = format!("{NODES}{nodes}")
        .replace("ITEMS", PULL_ITEM)
        .replace("ITEM", ITEM)
        .replace("COMMIT", COMMIT);
    format!(
        "timelineItems(last:100{at},itemTypes:[{TYPES}{types}]){{pageInfo{{hasPreviousPage startCursor}} nodes{{{nodes}}}}}"
    )
}

/// The latest events, inside `pullRequest` of another query.
pub(super) fn of_pull() -> String {
    field(true, "")
}

/// The latest events of `$number`, which can be an issue or a pull request, in `$owner/$repo`.
pub(super) fn of_item() -> String {
    item("")
}

fn item(at: &str) -> String {
    let (issue, pull) = (field(false, at), field(true, at));
    format!(
        "repository(owner:$owner,name:$repo){{nameWithOwner issueOrPullRequest(number:$number){{... on Issue{{number {issue}}} ... on PullRequest{{number {pull}}}}}}}"
    )
}

/// Sends the query that `query` builds around `events`. Reports whether all of those came. If they
/// spoil the answer, the rest is asked for once more without them.
pub(super) fn joined(
    base: &str,
    query: impl Fn(&str) -> String,
    events: &str,
    vars: &Value,
    token: Option<&str>,
) -> io::Result<(Value, bool)> {
    let first = graph_response(base, &query(events), None, vars.clone(), token).and_then(sifted);
    match first {
        // An error can take what is around it along.
        Ok((data, whole)) if whole || !lost(&data["repository"]) => Ok((data, whole)),
        Err(error) if events.is_empty() || refused(&error) => Err(error),
        _ => Ok((
            graph_operation(base, &query(""), None, vars.clone(), token)?,
            false,
        )),
    }
}

/// The data of an answer without the errors in its events, and whether there were none.
fn sifted(mut reply: Value) -> io::Result<(Value, bool)> {
    let mut whole = true;
    // One can name an item of an organization that has not admitted this account.
    if let Some(errors) = reply.get_mut("errors").and_then(Value::as_array_mut) {
        let all = errors.len();
        errors.retain(|error| {
            let path = error["path"].as_array().into_iter().flatten();
            !path.into_iter().any(|step| step == "timelineItems")
        });
        whole = errors.len() == all;
    }
    Ok((graph_data(reply)?, whole))
}

/// Whether GitHub would refuse this account any query now. A missing scope is not that: it can be
/// one that only the events need.
fn refused(error: &io::Error) -> bool {
    let cause = error.get_ref();
    match cause.and_then(|cause| cause.downcast_ref::<GraphFailure>()) {
        Some(GraphFailure::AuthRequired | GraphFailure::RateLimited) => true,
        Some(_) => false,
        None => {
            let status = cause.and_then(|cause| cause.downcast_ref::<HttpFailure>());
            error.kind() == io::ErrorKind::PermissionDenied || status.is_some_and(|s| s.0 == 429)
        }
    }
}

fn lost(repository: &Value) -> bool {
    repository
        .as_object()
        .is_none_or(|found| found.values().any(Value::is_null))
}

/// The events in `found`, the item `number` of the repository `repo` as [`joined`] read it, and
/// those on the pages before. What cannot be read is missing, and nothing else fails with it.
pub(super) fn read(
    base: &str,
    token: Option<&str>,
    (repo, number): (&str, u64),
    found: &Value,
    whole: bool,
) -> Timeline {
    let mut pages = vec![];
    let mut cut = false;
    let mut take = |found: &Value, whole: bool| {
        cut |= !whole;
        let items = &found["timelineItems"];
        if found["number"] != number || !items["nodes"].is_array() {
            cut = true;
            return None;
        }
        let nodes = items["nodes"].as_array().into_iter().flatten();
        pages.push(
            nodes
                .filter_map(|node| event(node, repo))
                .collect::<Vec<_>>(),
        );
        let before = items["pageInfo"]["startCursor"].as_str();
        let before = before.filter(|_| items["pageInfo"]["hasPreviousPage"] == true)?;
        // Said again by the last page that is read.
        cut |= pages.len() == PAGES;
        (pages.len() < PAGES).then(|| before.to_owned())
    };
    let mut before = take(found, whole);
    while let (Some(cursor), Some((owner, name))) = (&before, repo.split_once('/')) {
        let query = format!(
            "query($owner:String!,$repo:String!,$number:Int!,$before:String!){{{}}}",
            item(",before:$before")
        );
        let vars = json!({"owner":owner,"repo":name,"number":number,"before":cursor});
        let page = graph_response(base, &query, None, vars, token).and_then(sifted);
        let (data, whole) = page.unwrap_or_default();
        before = take(&data["repository"]["issueOrPullRequest"], whole);
    }
    let mut events: Vec<_> = pages.into_iter().rev().flatten().collect();
    events.sort_by(|a, b| a.at.cmp(&b.at));
    // GitHub closes a pull request as it merges it, which is one thing to a reader.
    let merged = events.iter().find(|event| event.kind == Kind::Merged);
    if let Some(at) = merged.map(|event| event.at.clone()) {
        events.retain(|event| event.kind != Kind::Closed || event.at < at);
    }
    Timeline { events, cut }
}

/// One line of at most 300 characters.
fn line(text: &str) -> String {
    let text = text.chars().take(300);
    text.map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// An issue, pull request or commit, seen from the repository `repo`.
fn linked(found: &Value, repo: &str) -> Option<Subject> {
    let at = found["repository"]["nameWithOwner"].as_str();
    let at = at.filter(|name| full_name(name))?;
    let here = at.eq_ignore_ascii_case(repo);
    let (mark, page, title) = if let Some(oid) = found["oid"].as_str() {
        let hash = (7..=64).contains(&oid.len()) && oid.bytes().all(|b| b.is_ascii_hexdigit());
        let short = hash.then(|| &oid[..7])?;
        let mark = if here {
            short.to_owned()
        } else {
            format!("@{short}")
        };
        (mark, format!("commit/{oid}"), &found["messageHeadline"])
    } else {
        let number = found["number"].as_u64().filter(|number| *number > 0)?;
        let pull = found["__typename"] == "PullRequest";
        let place = if pull { "pull" } else { "issues" };
        (
            format!("#{number}"),
            format!("{place}/{number}"),
            &found["title"],
        )
    };
    Some(Subject {
        name: if here { mark } else { format!("{at}{mark}") },
        title: line(title.as_str().unwrap_or_default()),
        url: Some(format!("https://github.com/{at}/{page}")),
    })
}

fn event(node: &Value, repo: &str) -> Option<Event> {
    let only = |name: String| {
        Some(Subject {
            name,
            title: String::new(),
            url: None,
        })
    };
    let named = |name: &str| only(line(name));
    let person = |who: &Value| match who["login"].as_str() {
        Some(login) => named(login),
        None if matches!(who["__typename"].as_str(), Some("Team" | "EnterpriseTeam")) => {
            named("a team")
        }
        None => named("ghost"),
    };
    let item = |field: &str| linked(&node[field], repo);
    let (kind, subject) = match node["__typename"].as_str()? {
        "AssignedEvent" => (Kind::Assigned, person(&node["assignee"])),
        "UnassignedEvent" => (Kind::Unassigned, person(&node["assignee"])),
        "LabeledEvent" => (Kind::Labeled, named(node["label"]["name"].as_str()?)),
        "UnlabeledEvent" => (Kind::Unlabeled, named(node["label"]["name"].as_str()?)),
        "ReviewRequestedEvent" => (Kind::ReviewRequested, person(&node["requestedReviewer"])),
        "ReviewRequestRemovedEvent" => {
            (Kind::ReviewUnrequested, person(&node["requestedReviewer"]))
        }
        "ConnectedEvent" => (Kind::Linked, Some(item("subject")?)),
        "DisconnectedEvent" => (Kind::Unlinked, Some(item("subject")?)),
        "CrossReferencedEvent" if node["willCloseTarget"] == true => {
            (Kind::Linked, Some(item("source")?))
        }
        "CrossReferencedEvent" => (Kind::Mentioned, Some(item("source")?)),
        "ReferencedEvent" => (Kind::Referenced, Some(item("commit")?)),
        "RenamedTitleEvent" => {
            let title = |field: &str| node[field].as_str().map(line);
            let (from, to) = (title("previousTitle")?, title("currentTitle")?);
            (Kind::Renamed, only(format!("“{from}” to “{to}”")))
        }
        "ClosedEvent" => match node["stateReason"].as_str() {
            Some("COMPLETED") => (Kind::Completed, item("closer")),
            Some("NOT_PLANNED") => (Kind::NotPlanned, None),
            Some("DUPLICATE") => (Kind::Duplicate, item("duplicateOf")),
            _ => (Kind::Closed, item("closer")),
        },
        "ReopenedEvent" => (Kind::Reopened, None),
        "MergedEvent" => (Kind::Merged, item("commit")),
        _ => return None,
    };
    let actor = &node["actor"];
    Some(Event {
        at: line(node["createdAt"].as_str()?),
        actor: line(actor["login"].as_str().unwrap_or("ghost")),
        bot: actor["__typename"] == "Bot",
        kind,
        subject,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{Request, serve};

    fn node(kind: &str, at: &str, more: Value) -> Value {
        let mut node = json!({"__typename":kind,"createdAt":at,
            "actor":{"__typename":"User","login":"ada"}});
        for (key, value) in more.as_object().unwrap() {
            node[key] = value.clone();
        }
        node
    }

    fn found(nodes: Vec<Value>, before: Option<&str>) -> Value {
        json!({"number":7,"timelineItems":{"nodes":nodes,
            "pageInfo":{"hasPreviousPage":before.is_some(),"startCursor":before}}})
    }

    fn reply(found: Value) -> (u16, String) {
        let data = json!({"repository":{"nameWithOwner":"Owner/Repo","issueOrPullRequest":found}});
        (200, json!({"data":data}).to_string())
    }

    fn run(first: Value, steps: Vec<(u16, String)>) -> (Timeline, Vec<Request>) {
        serve(steps, |origin| {
            let base = format!("{origin}/repos/owner/repo");
            read(&base, Some("fixture"), ("owner/repo", 7), &first, true)
        })
    }

    #[test]
    fn events_say_who_did_what_and_lead_only_to_checked_places() {
        let other = |kind: &str, repo: &str| json!({"__typename":kind,"number":12,"title":"Fix\nit","repository":{"nameWithOwner":repo}});
        let commit = json!({"oid":"0123456789abcdef","messageHeadline":"Save","repository":{"nameWithOwner":"owner/repo"}});
        let nodes = vec![
            node("LabeledEvent", "1", json!({"label":{"name":"help wanted"}})),
            node(
                "CrossReferencedEvent",
                "2",
                json!({"source":other("PullRequest", "Owner/Repo")}),
            ),
            node(
                "CrossReferencedEvent",
                "3",
                json!({"willCloseTarget":true,"source":other("Issue", "other/place")}),
            ),
            // An address is never built from a name that is not one.
            node(
                "ConnectedEvent",
                "4",
                json!({"subject":other("Issue", "other/../place")}),
            ),
            node("ReferencedEvent", "5", json!({"commit":commit})),
            node("ReferencedEvent", "5", json!({"commit":null})),
            node(
                "ReviewRequestedEvent",
                "6",
                json!({"requestedReviewer":{"__typename":"Team"}}),
            ),
            node("AssignedEvent", "7", json!({"assignee":null,"actor":null})),
            node(
                "ClosedEvent",
                "8",
                json!({"stateReason":"DUPLICATE","duplicateOf":other("Issue", "owner/repo")}),
            ),
            node("SomethingNewEvent", "9", json!({})),
            Value::Null,
        ];
        let (timeline, _) = run(found(nodes, None), vec![]);
        assert!(!timeline.cut);
        let said: Vec<_> = timeline
            .events
            .iter()
            .map(|event| {
                let subject = event.subject.as_ref().unwrap();
                let url = subject.url.as_deref().unwrap_or_default();
                (event.kind, &*event.actor, &*subject.name, url)
            })
            .collect();
        assert_eq!(
            said,
            [
                (Kind::Labeled, "ada", "help wanted", ""),
                (
                    Kind::Mentioned,
                    "ada",
                    "#12",
                    "https://github.com/Owner/Repo/pull/12"
                ),
                (
                    Kind::Linked,
                    "ada",
                    "other/place#12",
                    "https://github.com/other/place/issues/12"
                ),
                (
                    Kind::Referenced,
                    "ada",
                    "0123456",
                    "https://github.com/owner/repo/commit/0123456789abcdef"
                ),
                (Kind::ReviewRequested, "ada", "a team", ""),
                (Kind::Assigned, "ghost", "ghost", ""),
                (
                    Kind::Duplicate,
                    "ada",
                    "#12",
                    "https://github.com/owner/repo/issues/12"
                ),
            ]
        );
        assert_eq!(timeline.events[1].subject.as_ref().unwrap().title, "Fix it");
    }

    #[test]
    fn earlier_pages_come_before_and_one_that_fails_is_said_to_be_missing() {
        let late = found(vec![node("ReopenedEvent", "5", json!({}))], Some("p2"));
        let early = found(vec![node("ReopenedEvent", "2", json!({}))], None);
        let (timeline, requests) = run(late.clone(), vec![reply(early)]);
        let times: Vec<_> = timeline.events.iter().map(|event| &*event.at).collect();
        assert_eq!(times, ["2", "5"]);
        assert!(!timeline.cut);
        assert_eq!(
            requests[0].payload["variables"],
            json!({"owner":"owner","repo":"repo","number":7,"before":"p2"})
        );
        for step in [(502, "{}".to_owned()), reply(Value::Null)] {
            let (timeline, _) = run(late.clone(), vec![step]);
            assert!(timeline.cut && timeline.events.len() == 1);
        }
        // A fault in one event of a page costs that one.
        let early = found(
            vec![Value::Null, node("ReopenedEvent", "2", json!({}))],
            None,
        );
        let (_, early) = reply(early);
        let mut early: Value = serde_json::from_str(&early).unwrap();
        let path = json!([
            "repository",
            "issueOrPullRequest",
            "timelineItems",
            "nodes",
            0
        ]);
        early["errors"] = json!([{"type":"FORBIDDEN","path":path}]);
        let (timeline, _) = run(late.clone(), vec![(200, early.to_string())]);
        assert!(timeline.cut && timeline.events.len() == 2);
        // No more than so many are read.
        let more = || reply(found(vec![], Some("again")));
        let (timeline, requests) = run(late, (1..PAGES).map(|_| more()).collect());
        assert!(timeline.cut && requests.len() == PAGES - 1);
    }

    #[test]
    fn a_long_title_is_named_whole_beside_the_one_before() {
        let (from, to) = ("a".repeat(256), "b".repeat(256));
        let titles = json!({"previousTitle":from,"currentTitle":to});
        let (timeline, _) = run(
            found(vec![node("RenamedTitleEvent", "1", titles)], None),
            vec![],
        );
        let said = &timeline.events[0].subject.as_ref().unwrap().name;
        assert_eq!(*said, format!("“{from}” to “{to}”"));
    }

    #[test]
    fn a_merge_is_not_also_a_close() {
        let nodes = vec![
            node("ClosedEvent", "1", json!({})),
            node("ReopenedEvent", "2", json!({})),
            node("ClosedEvent", "3", json!({})),
            node("MergedEvent", "3", json!({"commit":null})),
        ];
        let (timeline, _) = run(found(nodes, None), vec![]);
        let kinds: Vec<_> = timeline.events.iter().map(|event| event.kind).collect();
        assert_eq!(kinds, [Kind::Closed, Kind::Reopened, Kind::Merged]);
    }

    #[test]
    fn a_fault_in_the_events_leaves_the_rest_of_the_answer() {
        let ask = |steps| {
            serve(steps, |origin| {
                let base = format!("{origin}/repos/owner/repo");
                let query = |events: &str| format!("query{{rest {events}}}");
                joined(&base, query, "events", &json!({}), Some("fixture"))
            })
        };
        let fault = |data: Value| {
            let path = json!([
                "repository",
                "issueOrPullRequest",
                "timelineItems",
                "nodes",
                3,
                "source"
            ]);
            (
                200,
                json!({"data":data,"errors":[{"type":"FORBIDDEN","path":path}]}).to_string(),
            )
        };
        let good = json!({"rest":1,"repository":{"issueOrPullRequest":{"number":7}}});
        let (read, requests) = ask(vec![fault(good.clone())]);
        assert_eq!(read.unwrap(), (good, false));
        assert_eq!(requests.len(), 1);
        // The fault took the item along, GitHub took too long for all of it, or the account lacks
        // a scope for the events.
        let rest = json!({"rest":2});
        let lost = fault(json!({"rest":1,"repository":{"issueOrPullRequest":null}}));
        let error = |kind: &str| (200, json!({"errors":[{"type":kind}]}).to_string());
        for first in [lost, (502, "{}".into()), error("INSUFFICIENT_SCOPES")] {
            let again = (200, json!({"data":rest}).to_string());
            let (read, requests) = ask(vec![first, again]);
            assert_eq!(read.unwrap(), (rest.clone(), false));
            assert_eq!(requests[1].payload["query"], "query{rest }");
        }
        for refusal in [
            (401, "{}".into()),
            (429, "{}".into()),
            error("RATE_LIMITED"),
        ] {
            // A second request would find no server, and fail with that instead.
            let (read, requests) = ask(vec![refusal]);
            assert!(refused(&read.unwrap_err()) && requests.len() == 1);
        }
    }
}
