//! Owner-only, single-attempt writes. GitHub accepts a head precondition only for enqueue.
use super::select_pr;
use crate::github::{checks::details::Api, instance::Target, manage};
use crate::invalid;
use cap_fs_ext::MetadataExt;
use cap_std::fs::Dir;
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

const TARGET: &str = r#"query RucaQueueChangeTarget($owner:String!,$repo:String!,$number:Int!){
  repository(owner:$owner,name:$repo){nameWithOwner viewerPermission
    pullRequest(number:$number){id number headRefOid baseRefName state isDraft isMergeQueueEnabled
      mergeQueueEntry{id pullRequest{id number headRefOid baseRefName repository{nameWithOwner}}}}}
}"#;
const ENQUEUE: &str = r#"mutation RucaEnqueuePullRequest($id:ID!,$head:GitObjectID!,$request:String!){
  result:enqueuePullRequest(input:{pullRequestId:$id,expectedHeadOid:$head,clientMutationId:$request}){
    clientMutationId mergeQueueEntry{id pullRequest{id number headRefOid baseRefName repository{nameWithOwner}}}}
}"#;
const DEQUEUE: &str = r#"mutation RucaDequeuePullRequest($id:ID!,$request:String!){
  result:dequeuePullRequest(input:{id:$id,clientMutationId:$request}){
    clientMutationId mergeQueueEntry{id pullRequest{id number headRefOid baseRefName repository{nameWithOwner}}}}
}"#;

#[derive(Clone, Copy)]
pub enum Change<'a> {
    Enqueue,
    Dequeue { entry: &'a str },
}
/// The pull request as it was just read and checked.
pub(in crate::github) struct Pr<'a> {
    pub slug: &'a str,
    pub number: u64,
    pub id: &'a str,
    pub head: &'a str,
    pub branch: &'a str,
}
/// Why GitHub did not confirm a write. Unless it was `denied`, it may have happened.
pub(in crate::github) struct Unconfirmed {
    pub cause: io::Error,
    denied: bool,
}
impl From<io::Error> for Unconfirmed {
    fn from(cause: io::Error) -> Self {
        let denied = false;
        Self { cause, denied }
    }
}
impl Pr<'_> {
    fn matches(&self, pr: &Value) -> bool {
        pr["id"] == self.id
            && pr["number"].as_u64() == Some(self.number)
            && pr["baseRefName"] == self.branch
            && pr["headRefOid"]
                .as_str()
                .is_some_and(|h| h.eq_ignore_ascii_case(self.head))
    }
    fn entry<'a>(&self, entry: &'a Value) -> io::Result<&'a str> {
        let pr = &entry["pullRequest"];
        if !self.matches(pr)
            || !pr["repository"]["nameWithOwner"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(self.slug))
        {
            return Err(invalid(
                "Queue entry refers to a different pull request, head or base",
            ));
        }
        entry["id"]
            .as_str()
            .filter(|id| manage::node_id(id))
            .ok_or_else(|| invalid("Missing GitHub merge queue entry ID"))
    }
    /// Sends the change once and returns the ID of the entry that was added or removed.
    pub(in crate::github) fn send(
        &self,
        base: &str,
        token: Option<&str>,
        op: Change<'_>,
        receipt: &str,
    ) -> Result<String, Unconfirmed> {
        let (mutation, operation, variables) = match op {
            Change::Enqueue => (
                ENQUEUE,
                "RucaEnqueuePullRequest",
                json!({"id":self.id,"head":self.head,"request":receipt}),
            ),
            Change::Dequeue { .. } => (
                DEQUEUE,
                "RucaDequeuePullRequest",
                json!({"id":self.id,"request":receipt}),
            ),
        };
        // The provider has no expectedHeadOid/entry ID input for removal. Never replay a
        // lost response; verify the specific removed entry in the provider's acknowledgement.
        let raw = manage::graph_response(base, mutation, Some(operation), variables, token)?;
        // A field-resolution error can coexist with an already-applied write. An explicit
        // authorization rejection at the mutation root carries a definite denial.
        let denied = raw["data"]["result"].is_null()
            && raw["errors"].as_array().is_some_and(|errors| {
                !errors.is_empty()
                    && errors.iter().all(|e| {
                        e["path"] == json!(["result"])
                            && matches!(
                                e["type"]
                                    .as_str()
                                    .or_else(|| e["extensions"]["code"].as_str()),
                                Some("FORBIDDEN" | "UNAUTHORIZED" | "UNAUTHENTICATED")
                            )
                    })
            });
        let ack = manage::graph_data(raw).map_err(|cause| Unconfirmed { cause, denied })?;
        let result = &ack["result"];
        let returned = self.entry(&result["mergeQueueEntry"])?;
        if result["clientMutationId"] != receipt
            || matches!(op, Change::Dequeue { entry } if entry != returned)
        {
            return Err(invalid("GitHub acknowledged a different queue request or entry").into());
        }
        Ok(returned.to_owned())
    }
    fn result(&self, present: bool, changed: bool, entry: Option<&str>) -> Value {
        json!({"number":self.number,"headSha":self.head,"baseRefName":self.branch,"inQueue":present,"changed":changed,"entryId":entry})
    }
}
pub fn change(path: &Path, number: u64, head: &str, op: Change<'_>) -> io::Result<Value> {
    if matches!(op,Change::Dequeue{entry} if !manage::node_id(entry)) {
        return Err(invalid("Supply the observed GitHub merge queue entry ID"));
    }
    let selected = Target::selection(path)?;
    let open_root = || Dir::open_ambient_dir(path, cap_std::ambient_authority());
    let directory = open_root()?;
    let initial = directory.dir_metadata()?;
    let current = || -> io::Result<()> {
        let now = open_root()?.dir_metadata()?;
        if (now.dev(), now.ino()) != (initial.dev(), initial.ino())
            || Target::selection(path)? != selected
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The selected checkout, GitHub origin or account changed",
            ));
        }
        Ok(())
    };
    change_at(
        &selected.target,
        selected.token.as_deref(),
        number,
        head,
        op,
        &uuid::Uuid::new_v4().to_string(),
        current,
    )
}
fn change_at(
    target: &Target,
    token: Option<&str>,
    number: u64,
    head: &str,
    op: Change<'_>,
    receipt: &str,
    current: impl Fn() -> io::Result<()>,
) -> io::Result<Value> {
    let api = Api::for_target(target, token, Duration::from_secs(25))?;
    let identity = select_pr(&api, number, Some(head))?;
    let id = identity
        .node
        .as_deref()
        .filter(|id| manage::node_id(id))
        .ok_or_else(|| invalid("Missing GitHub PR node ID"))?;
    let (owner, repo) = target
        .slug
        .split_once('/')
        .ok_or_else(|| invalid("Invalid repository slug"))?;
    let pr = Pr {
        slug: &target.slug,
        number,
        id,
        head: &identity.head,
        branch: &identity.branch,
    };
    let graph = manage::graph_operation(
        &target.base,
        TARGET,
        Some("RucaQueueChangeTarget"),
        json!({"owner":owner,"repo":repo,"number":number}),
        token,
    )?;
    current()?;
    let repository = &graph["repository"];
    let record = &repository["pullRequest"];
    if !repository["nameWithOwner"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(pr.slug))
        || !pr.matches(record)
    {
        return Err(invalid(
            "The repository, pull request, head or base changed before the merge queue write",
        ));
    }
    if !matches!(
        repository["viewerPermission"].as_str(),
        Some("WRITE" | "MAINTAIN" | "ADMIN")
    ) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "GitHub repository write permission is required to change its merge queue",
        ));
    }
    let entry = record
        .get("mergeQueueEntry")
        .ok_or_else(|| invalid("Missing GitHub queue membership"))?;
    let existing = if entry.is_null() {
        None
    } else {
        Some(pr.entry(entry)?)
    };
    match op {
        Change::Enqueue if existing.is_some() => return Ok(pr.result(true, false, existing)),
        Change::Dequeue { .. } if existing.is_none() => return Ok(pr.result(false, false, None)),
        Change::Dequeue { entry } if existing != Some(entry) => {
            return Err(invalid("The selected merge queue entry was replaced"));
        }
        Change::Enqueue
            if record["state"] != "OPEN"
                || record["isDraft"] != false
                || record["isMergeQueueEnabled"] != true =>
        {
            return Err(invalid(
                "Select an open, ready pull request on a queue-enabled base branch",
            ));
        }
        _ => {}
    }
    let returned = pr
        .send(&target.base, token, op, receipt)
        .map_err(|failure| match failure.denied {
            true => failure.cause,
            false => manage::write_error(failure.cause),
        })?;
    current().map_err(manage::write_error)?;
    let present = matches!(op, Change::Enqueue);
    Ok(pr.result(present, true, Some(&returned)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    fn query(entry: Value, permission: &str) -> Vec<(u16, String)> {
        let rest = json!({"number":3,"node_id":"PR_a","head":{"sha":HEAD},"base":{"repo":{"full_name":"o/r"},"ref":"main"}});
        let target = json!({"data":{"repository":{"nameWithOwner":"O/R","viewerPermission":permission,"pullRequest":{"id":"PR_a","number":3,"headRefOid":HEAD,"baseRefName":"main","state":"OPEN","isDraft":false,"isMergeQueueEnabled":true,"mergeQueueEntry":entry}}}});
        vec![(200, rest.to_string()), (200, target.to_string())]
    }
    fn entry(id: &str) -> Value {
        json!({"id":id,"pullRequest":{"id":"PR_a","number":3,"headRefOid":HEAD,"baseRefName":"main","repository":{"nameWithOwner":"o/r"}}})
    }
    fn target(url: &str) -> Target {
        Target {
            base: format!("{url}/repos/o/r"),
            web: url.to_owned(),
            slug: "o/r".into(),
            blob: None,
        }
    }
    #[test]
    fn mutate_expected_head_or_exact_observed_entry_and_validate_receipts() {
        for (op, present) in [
            (Change::Enqueue, true),
            (Change::Dequeue { entry: "MQE_a" }, false),
        ] {
            let mut steps = query(if present { Value::Null } else { entry("MQE_a") }, "WRITE");
            steps.push((200,json!({"data":{"result":{"clientMutationId":"receipt","mergeQueueEntry":entry("MQE_a")}}}).to_string()));
            let (r, requests) = serve(steps, |url| {
                change_at(
                    &target(url),
                    Some("fixture"),
                    3,
                    HEAD,
                    op,
                    "receipt",
                    || Ok(()),
                )
            });
            let v = r.unwrap();
            assert_eq!(v["inQueue"], present);
            assert_eq!(v["changed"], true);
            assert_eq!(v["entryId"], "MQE_a");
            assert_eq!(requests[0].target, "/repos/o/r/pulls/3");
            assert_eq!(requests[2].target, "/graphql");
            assert_eq!(requests[2].method, "POST");
            let posted = &requests[2].payload;
            if present {
                assert_eq!(
                    posted["variables"],
                    json!({"id":"PR_a","head":HEAD,"request":"receipt"})
                );
                assert!(
                    posted["query"]
                        .as_str()
                        .unwrap()
                        .contains("expectedHeadOid:$head")
                );
            } else {
                assert_eq!(
                    posted["variables"],
                    json!({"id":"PR_a","request":"receipt"})
                );
                assert!(
                    posted["query"]
                        .as_str()
                        .unwrap()
                        .contains("dequeuePullRequest(input:{id:$id")
                );
            }
        }
    }
    #[test]
    fn mismatched_membership_and_insufficient_permission_do_not_write() {
        let (r, w) = serve(query(entry("MQE_new"), "ADMIN"), |url| {
            change_at(
                &target(url),
                Some("fixture"),
                3,
                HEAD,
                Change::Dequeue { entry: "MQE_old" },
                "receipt",
                || Ok(()),
            )
        });
        assert!(r.is_err());
        assert_eq!(w.len(), 2);
        let (r, w) = serve(query(Value::Null, "READ"), |url| {
            change_at(
                &target(url),
                Some("fixture"),
                3,
                HEAD,
                Change::Enqueue,
                "receipt",
                || Ok(()),
            )
        });
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(w.len(), 2);
        for (op, present) in [
            (Change::Enqueue, true),
            (Change::Dequeue { entry: "MQE_a" }, false),
        ] {
            let (r, w) = serve(
                query(if present { entry("MQE_a") } else { Value::Null }, "WRITE"),
                |url| {
                    change_at(
                        &target(url),
                        Some("fixture"),
                        3,
                        HEAD,
                        op,
                        "receipt",
                        || Ok(()),
                    )
                },
            );
            assert_eq!(r.unwrap()["changed"], false);
            assert_eq!(w.len(), 2);
        }
    }
    #[test]
    fn ambiguous_or_different_mutation_receipts_never_report_success() {
        for ack in [
            json!({}),
            json!({"data":{"result":{"clientMutationId":"wrong","mergeQueueEntry":entry("MQE_a")}}}),
            json!({"data":{"result":{"clientMutationId":"receipt","mergeQueueEntry":entry("MQE_other")}}}),
            json!({"data":{"result":null},"errors":[{"type":"FORBIDDEN","path":["result","mergeQueueEntry"]}]}),
        ] {
            let mut steps = query(entry("MQE_a"), "WRITE");
            steps.push((200, ack.to_string()));
            let (r, w) = serve(steps, |url| {
                change_at(
                    &target(url),
                    Some("fixture"),
                    3,
                    HEAD,
                    Change::Dequeue { entry: "MQE_a" },
                    "receipt",
                    || Ok(()),
                )
            });
            assert!(r.unwrap_err().to_string().contains("outcome unverified"));
            assert_eq!(w.len(), 3);
        }
    }
}
