//! Read the queue policy and membership for one PR's verified repository, base branch and head.
mod change;
use super::{details::Api, instance::Target, invalid, valid_check_head};
pub(in crate::github) use change::Pr;
pub use change::{Change, change};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

pub(super) const QUERY: &str = r#"query RucaMergeQueue($owner:String!,$repo:String!,$number:Int!,$branch:String!,$qualified:String!){
  repository(owner:$owner,name:$repo){
    nameWithOwner autoMergeAllowed mergeQueue(branch:$branch){id}
    ref(qualifiedName:$qualified){name rules(first:50){nodes{type} pageInfo{hasNextPage}}}
    pullRequest(number:$number){number headRefOid baseRefName mergeStateStatus autoMergeRequest{enabledAt}
      mergeQueueEntry{id position state enqueuedAt estimatedTimeToMerge pullRequest{number headRefOid repository{nameWithOwner}}}}
  }
}"#;

pub fn read(path: &Path, number: u64, head: Option<&str>) -> io::Result<Value> {
    let (target, token) = Target::select(path)?;
    let api = Api::for_target(&target, token.as_deref(), Duration::from_secs(25))?;
    read_at(&api, number, head)
}
pub(super) fn read_at(api: &Api<'_>, number: u64, head: Option<&str>) -> io::Result<Value> {
    let selection = select_pr(api, number, head)?;
    let slug = api.slug()?;
    let (owner, repo) = slug
        .split_once('/')
        .ok_or_else(|| invalid("Invalid repository slug"))?;
    let branch = &selection.branch;
    let graph=api.queue_query(json!({"owner":owner,"repo":repo,"number":number,"branch":branch,"qualified":format!("refs/heads/{branch}")}))?;
    project(&graph["repository"], slug, number, branch, &selection.head)
}

struct PullIdentity {
    head: String,
    branch: String,
    node: Option<String>,
}
fn select_pr(api: &Api<'_>, number: u64, head: Option<&str>) -> io::Result<PullIdentity> {
    api.require_account()?;
    if !(1..=i32::MAX as u64).contains(&number) || head.is_some_and(|s| !valid_check_head(s)) {
        return Err(invalid(
            "Supply a positive GraphQL PR number and an optional full head SHA",
        ));
    }
    let slug = api.slug()?;
    let rest = api.json(&format!("/pulls/{number}"))?;
    let sha = rest["head"]["sha"]
        .as_str()
        .filter(|s| valid_check_head(s))
        .ok_or_else(|| invalid("No valid pull request head"))?;
    let branch = rest["base"]["ref"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
        .ok_or_else(|| invalid("No valid pull request base branch"))?;
    if rest["number"].as_u64() != Some(number)
        || rest["base"]["repo"]["full_name"]
            .as_str()
            .is_none_or(|s| !s.eq_ignore_ascii_case(slug))
        || head.is_some_and(|s| !s.eq_ignore_ascii_case(sha))
    {
        return Err(invalid("The selected repository, PR or head changed"));
    }
    Ok(PullIdentity {
        head: sha.to_ascii_lowercase(),
        branch: branch.to_owned(),
        node: rest["node_id"].as_str().map(str::to_owned),
    })
}
fn queue_required(repo: &Value, branch: &str) -> io::Result<Option<bool>> {
    let queue = repo
        .get("mergeQueue")
        .ok_or_else(|| invalid("Missing branch queue"))?;
    if !queue.is_null() && queue["id"].as_str().is_none_or(str::is_empty) {
        return Err(invalid("Invalid branch queue"));
    }
    let reference = &repo["ref"];
    if reference.is_null() {
        return Ok((!queue.is_null()).then_some(true));
    }
    if reference["name"].as_str() != Some(branch) {
        return Err(invalid("GitHub returned a different branch"));
    }
    if !queue.is_null() {
        return Ok(Some(true));
    }
    let rules = &reference["rules"];
    let Some(rows) = rules["nodes"].as_array() else {
        return Ok(None);
    };
    if rows.len() > 50 {
        return Err(invalid("Too many branch rules"));
    }
    if rows.iter().any(|r| r["type"] == "MERGE_QUEUE") {
        return Ok(Some(true));
    }
    Ok(
        (rules["pageInfo"]["hasNextPage"] == false && rows.iter().all(|r| r["type"].is_string()))
            .then_some(false),
    )
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    position: u32,
    state: String,
    enqueued_at: String,
    estimated_time_to_merge: Option<u32>,
    pull_request: Value,
}
fn project(repo: &Value, slug: &str, number: u64, branch: &str, head: &str) -> io::Result<Value> {
    let pr = &repo["pullRequest"];
    let same = |pr: &Value| {
        pr["number"].as_u64() == Some(number)
            && pr["headRefOid"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(head))
    };
    let owner = |repo: &Value| {
        repo["nameWithOwner"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(slug))
    };
    if !owner(repo) || !same(pr) || pr["baseRefName"] != branch {
        return Err(invalid(
            "Pull request head, branch or repository changed during queue lookup",
        ));
    }
    let required = queue_required(repo, branch)?;
    let entry = pr
        .get("mergeQueueEntry")
        .ok_or_else(|| invalid("GitHub omitted the PR merge queue entry"))?;
    let entry = if entry.is_null() {
        Value::Null
    } else {
        let e: Entry = serde_json::from_value(entry.clone())?;
        if !crate::github::manage::node_id(&e.id)
            || !same(&e.pull_request)
            || !owner(&e.pull_request["repository"])
            || e.state.is_empty()
            || e.state.len() > 64
            || !e.state.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
            || e.enqueued_at.parse::<jiff::Timestamp>().is_err()
        {
            return Err(invalid(
                "GitHub returned an invalid or unrelated queue entry",
            ));
        }
        json!({"id":e.id,"position":e.position,"state":e.state,"enqueuedAt":e.enqueued_at,"estimatedTimeToMerge":e.estimated_time_to_merge})
    };
    let auto = pr
        .get("autoMergeRequest")
        .ok_or_else(|| invalid("Missing pull request auto-merge status"))?;
    if !auto.is_null() && !auto["enabledAt"].is_string() {
        return Err(invalid("Invalid auto-merge status"));
    }
    Ok(
        json!({"number":number,"headSha":head.to_ascii_lowercase(),"baseRefName":branch,"mergeQueueRequired":required,"autoMergeAllowed":repo["autoMergeAllowed"].as_bool(),"autoMergeEnabled":!auto.is_null(),"mergeStateStatus":pr["mergeStateStatus"].as_str(),"mergeQueueEntry":entry}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const SHA: &str = "1111111111111111111111111111111111111111";
    fn repo() -> Value {
        json!({"nameWithOwner":"Acme/Repo","autoMergeAllowed":false,"mergeQueue":null,"ref":{"name":"main","rules":{"nodes":[{"type":"PULL_REQUEST"},{"type":"MERGE_QUEUE"}],"pageInfo":{"hasNextPage":false}}},"pullRequest":{"number":6,"headRefOid":SHA,"baseRefName":"main","mergeStateStatus":"BLOCKED","autoMergeRequest":null,"mergeQueueEntry":{"id":"MQE_1","position":2,"state":"QUEUED","enqueuedAt":"2026-11-23T22:00:00Z","estimatedTimeToMerge":null,"pullRequest":{"number":6,"headRefOid":SHA,"repository":{"nameWithOwner":"acme/repo"}}}}})
    }
    fn run(r: &Value) -> io::Result<Value> {
        project(r, "acme/repo", 6, "main", SHA)
    }
    #[test]
    fn queue_requirement_distinguishes_branch_policy_membership_and_incomplete_rules() {
        let mut r = repo();
        let result = run(&r).unwrap();
        assert_eq!(result["mergeQueueRequired"], true);
        assert_eq!(result["mergeQueueEntry"]["position"], 2);
        assert_eq!(result["autoMergeAllowed"], false);
        assert!(result["mergeQueueEntry"].get("pullRequest").is_none());
        r["pullRequest"]["mergeQueueEntry"] = Value::Null;
        r["ref"]["rules"]["nodes"] = json!([]);
        assert_eq!(run(&r).unwrap()["mergeQueueRequired"], false);
        r["ref"]["rules"]["pageInfo"]["hasNextPage"] = true.into();
        assert!(run(&r).unwrap()["mergeQueueRequired"].is_null());
        r["mergeQueue"] = json!({"id":"MQ_A"});
        r["ref"] = Value::Null;
        assert_eq!(run(&r).unwrap()["mergeQueueRequired"], true);
        r["mergeQueue"] = Value::Null;
        assert!(run(&r).unwrap()["mergeQueueRequired"].is_null());
    }
    #[test]
    fn rejects_unrelated_or_changed_graphql_repository_pr_head_base_and_entry() {
        for (pointer, wrong) in [
            ("/nameWithOwner", json!("other/repo")),
            ("/pullRequest/number", json!(7)),
            ("/pullRequest/headRefOid", json!("2".repeat(40))),
            ("/pullRequest/baseRefName", json!("moved")),
            ("/ref/name", json!("moved")),
            (
                "/pullRequest/mergeQueueEntry/pullRequest/repository/nameWithOwner",
                json!("other/repo"),
            ),
            ("/pullRequest/mergeQueueEntry/pullRequest/number", json!(8)),
            ("/pullRequest/mergeQueueEntry/enqueuedAt", json!("bad-date")),
        ] {
            let mut r = repo();
            *r.pointer_mut(pointer).unwrap() = wrong;
            assert!(run(&r).is_err(), "{pointer}");
        }
        let mut r = repo();
        r["pullRequest"]
            .as_object_mut()
            .unwrap()
            .remove("mergeQueueEntry");
        assert!(run(&r).is_err());
    }
}
