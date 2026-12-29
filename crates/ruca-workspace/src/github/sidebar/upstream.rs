//! The pull requests of some branches: those of a fork in the original project, or a repository's
//! own that its lists end before. One question asks for all of them, as the lists can be thousands
//! long.
use super::{Branch, Finished, Linked, Reviews, Silence, Standing, name};
use crate::github::{
    PullRequest, badges, invalid,
    manage::{graph_data, graph_response},
};
use serde_json::{Value, json};
use std::{fmt::Write, io};

const FIELDS: &str = "fragment Pull on PullRequest{number title state isDraft headRefName baseRefName headRefOid headRepository{nameWithOwner}} fragment Live on PullRequest{...Pull mergeable statusCheckRollup{state}}";
/// shortcut: the most branches one question asks for, ask again for a project with more worktrees.
const MOST: usize = 100;

/// `fork` is the repository that has the branches, as `owner/name`. Also returns the branches that
/// GitHub answered about.
pub(super) fn read(
    base: &str,
    fork: &str,
    branches: &[Branch],
    linked: &[u64],
    token: Option<&str>,
) -> io::Result<(Reviews, Vec<String>)> {
    let repo = name(base);
    let mut found = Reviews {
        repo: Some(repo.to_owned()),
        ..Default::default()
    };
    // shortcut: GitHub answers this question only with a sign-in. The Checks panel asks without
    // one, about its branch alone. Read the list here too if cards need it.
    if token.is_none() || branches.is_empty() && linked.is_empty() {
        return Ok((found, vec![]));
    }
    found.unasked = branches.len().saturating_sub(MOST);
    let split = |repo: &str| {
        let (owner, name) = repo.split_once('/')?;
        Some((owner.to_owned(), name.to_owned()))
    };
    let ((owner, name), (fork_owner, fork_name)) = split(repo)
        .zip(split(fork))
        .ok_or_else(|| invalid("Expected a GitHub owner and repository"))?;
    let mut variables =
        json!({"owner":owner,"name":name,"forkOwner":fork_owner,"forkName":fork_name});
    let mut query =
        String::from("query($owner:String!,$name:String!,$forkOwner:String!,$forkName:String!");
    let mut asked = String::new();
    // Names go into variables, and only numbers into the question itself.
    // shortcut: the newest 20 open and 10 closed pull requests of a branch name, whoever has the
    // branch. The Checks panel asks for this fork's alone, should more forks use the name.
    for (at, (branch, _)) in branches.iter().take(MOST).enumerate() {
        let newest = "orderBy:{field:CREATED_AT,direction:DESC}";
        write!(query, ",$b{at}:String!").unwrap();
        write!(asked, " o{at}:pullRequests(headRefName:$b{at},states:[OPEN],first:20,{newest}){{nodes{{...Live}}}} c{at}:pullRequests(headRefName:$b{at},states:[CLOSED,MERGED],first:10,{newest}){{nodes{{...Pull}}}}").unwrap();
        variables[format!("b{at}")] = branch.as_str().into();
    }
    let numbers = || linked.iter().filter(|n| i32::try_from(**n).is_ok());
    for (at, number) in numbers().take(MOST).enumerate() {
        write!(asked, " l{at}:pullRequest(number:{number}){{...Live}}").unwrap();
    }
    write!(query, "){{fork:repository(owner:$forkOwner,name:$forkName){{nameWithOwner defaultBranchRef{{name}}}} upstream:repository(owner:$owner,name:$name){{nameWithOwner{asked}}}}} {FIELDS}").unwrap();
    let mut reply = graph_response(base, &query, None, variables, token)?;
    // A linked one that is gone, or checks this sign-in may not see, take only themselves away.
    if let Some(errors) = reply.get_mut("errors").and_then(Value::as_array_mut) {
        // But GitHub can also have no time or a fault for one of them.
        let fault = |error: &Value| {
            let whole = error["path"].as_array().is_some_and(|path| path.len() == 2);
            let kind = error["type"].as_str().unwrap_or_default();
            whole && !matches!(kind, "NOT_FOUND" | "FORBIDDEN" | "INSUFFICIENT_SCOPES")
        };
        found.silence = errors.iter().any(fault).then(|| Silence::new(None));
        errors.retain(|error| match error["path"].as_array().map(Vec::as_slice) {
            Some([whole]) => whole == "upstream",
            Some([_, _, ..]) => false,
            _ => true,
        });
    }
    let data = graph_data(reply)?;
    let there = &data["upstream"];
    let same = |name: &Value, other: &str| {
        name.as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(other))
    };
    if !same(&there["nameWithOwner"], repo) {
        return Err(invalid(
            "The remote upstream has another name on GitHub now.",
        ));
    }
    // GitHub knows a renamed fork by its old name too, and names it as its pull requests do.
    let fork = data["fork"]["nameWithOwner"].as_str().unwrap_or(fork);
    let own = |key: String| {
        let rows = there[key]["nodes"].as_array().into_iter().flatten();
        rows.filter(|pull| same(&pull["headRepository"]["nameWithOwner"], fork))
            .filter_map(|pull| Some((pull, row(pull)?)))
    };
    // The default branch goes on after each pull request.
    let default = &data["fork"]["defaultBranchRef"]["name"];
    found.default_branch = default.as_str().map(str::to_owned);
    let mut answered = vec![];
    for (at, (branch, _)) in branches.iter().take(MOST).enumerate() {
        // GitHub can leave one out with an error of its own.
        if ["o", "c"]
            .iter()
            .all(|of| there[format!("{of}{at}")]["nodes"].is_array())
        {
            answered.push(branch.clone());
        }
        for (live, pull) in own(format!("o{at}")) {
            found.seen.open.push(pull.number);
            found
                .badges
                .extend(badges::badge(live).map(|badge| (pull.number, badge)));
            found.open.push(pull);
        }
        for (ended, pull) in own(format!("c{at}")) {
            found.seen.closed.push(pull.number);
            if *default == *pull.head_ref_name {
                continue;
            }
            found.finished.push(Finished {
                commit: ended["headRefOid"].as_str().unwrap_or_default().into(),
                merged: ended["state"] == "MERGED",
                pull,
            });
        }
    }
    for (at, number) in numbers().take(MOST).enumerate() {
        let live = &there[format!("l{at}")];
        let Some(pull) = row(live).filter(|pull| pull.number == *number) else {
            continue;
        };
        let standing = match live["state"].as_str() {
            Some("OPEN") if pull.is_draft => Standing::Draft,
            Some("OPEN") => Standing::Open,
            Some("MERGED") => Standing::Merged,
            Some("CLOSED") => Standing::Closed,
            _ => continue,
        };
        match standing {
            Standing::Open | Standing::Draft => found.seen.open.push(*number),
            _ => found.seen.closed.push(*number),
        }
        found
            .badges
            .extend(badges::badge(live).map(|badge| (*number, badge)));
        found.linked.push(Linked {
            pull,
            commit: live["headRefOid"].as_str().map(str::to_owned),
            standing,
        });
    }
    Ok((found, answered))
}

fn row(pull: &Value) -> Option<PullRequest> {
    serde_json::from_value(pull.clone()).ok()
}

#[cfg(test)]
mod tests;
