//! One read for the review badges on a page. Never turn a missing
//! observation, moved PR or partial provider response into a passing check.
use super::{checks::valid_check_head, invalid, manage::graph_operation, repository_url, token};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt::Write, io, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Passing,
    Failing,
    Pending,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Badge {
    pub head: String,
    pub outcome: Outcome,
    pub conflicting: bool,
}

pub type Badges = BTreeMap<u64, Badge>;

/// The outcome of a pull request's `statusCheckRollup`. None if GitHub did not send one it knows.
pub(super) fn outcome(pull: &Value) -> Option<Outcome> {
    match pull["statusCheckRollup"]["state"].as_str() {
        Some("SUCCESS") => Some(Outcome::Passing),
        Some("ERROR" | "FAILURE") => Some(Outcome::Failing),
        Some("EXPECTED" | "PENDING") => Some(Outcome::Pending),
        None if pull.get("statusCheckRollup").is_some_and(Value::is_null) => Some(Outcome::None),
        _ => None,
    }
}

/// The badge of a pull request as GraphQL returns it. None if a part is missing.
pub(super) fn badge(pull: &Value) -> Option<Badge> {
    let head = pull["headRefOid"].as_str();
    Some(Badge {
        head: head
            .filter(|sha| valid_check_head(sha))?
            .to_ascii_lowercase(),
        outcome: outcome(pull)?,
        conflicting: pull["mergeable"] == "CONFLICTING",
    })
}

pub fn for_page(
    path: &Path,
    expected_repo: &str,
    requests: &[(u64, Option<String>)],
) -> io::Result<Badges> {
    let base = repository_url(path)?;
    let repo = base
        .rsplit_once("/repos/")
        .map(|(_, repo)| repo)
        .ok_or_else(|| invalid("Invalid GitHub repository"))?;
    if !repo.eq_ignore_ascii_case(expected_repo) {
        return Err(invalid(
            "The GitHub origin changed. Refresh the pull requests.",
        ));
    }
    fetch(&base, repo, requests, token(path)?.as_deref())
}

pub(super) fn fetch(
    base: &str,
    repo: &str,
    requests: &[(u64, Option<String>)],
    token: Option<&str>,
) -> io::Result<Badges> {
    if token.is_none() || requests.is_empty() {
        return Ok(Badges::new());
    }
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| invalid("Expected a GitHub owner and repository"))?;
    if requests.len() > 100
        || requests.iter().any(|(n, head)| {
            *n == 0
                || *n > i32::MAX as u64
                || head.as_deref().is_some_and(|sha| !valid_check_head(sha))
        })
    {
        return Err(invalid("Invalid pull request page"));
    }
    let mut query = String::from(
        "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){nameWithOwner",
    );
    for (index, (number, _)) in requests.iter().enumerate() {
        // Only bounded integer values appear in the document. Repository
        // names and credentials never become part of the query text.
        write!(&mut query," p{index}:pullRequest(number:{number}){{number headRefOid mergeable statusCheckRollup{{state}}}}").unwrap();
    }
    query.push_str("}}");
    let response = graph_operation(
        base,
        &query,
        None,
        json!({"owner":owner,"name":name}),
        token,
    )?;
    let repository = &response["repository"];
    if !repository["nameWithOwner"]
        .as_str()
        .is_some_and(|r| r.eq_ignore_ascii_case(repo))
    {
        return Err(invalid("The checks belong to another repository"));
    }
    let mut badges = Badges::new();
    for (index, (number, expected)) in requests.iter().enumerate() {
        let row = &repository[format!("p{index}")];
        let Some(badge) = badge(row) else {
            continue;
        };
        let moved = |old: &String| !old.eq_ignore_ascii_case(&badge.head);
        if row["number"].as_u64() == Some(*number) && !expected.as_ref().is_some_and(moved) {
            badges.insert(*number, badge);
        }
    }
    Ok(badges)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;

    #[test]
    fn one_page_matches_numbers_repository_and_heads_and_skips_partial_rows() {
        let sha = "a".repeat(40);
        let requests = vec![
            (7, Some(sha.clone())),
            (8, None),
            (9, Some("b".repeat(40))),
            (10, None),
            (11, None),
            (12, None),
        ];
        let data = json!({"data":{"repository":{
            "nameWithOwner":"Acme/Repo",
            "p0":{"number":7,"headRefOid":sha,"mergeable":"CONFLICTING","statusCheckRollup":{"state":"FAILURE"}},
            "p1":{"number":8,"headRefOid":sha,"statusCheckRollup":{"state":"SUCCESS"}},
            "p2":{"number":9,"headRefOid":sha,"statusCheckRollup":{"state":"SUCCESS"}},
            "p3":{"number":10,"headRefOid":sha,"statusCheckRollup":null},
            "p4":{"number":11,"headRefOid":sha,"statusCheckRollup":{"state":"EXPECTED"}},
            "p5":{"number":8,"headRefOid":sha,"statusCheckRollup":{"state":"SUCCESS"}}
        }}});
        let (result, wire) = serve(vec![(200, data.to_string())], |server| {
            fetch(
                &format!("{server}/repos/acme/repo"),
                "acme/repo",
                &requests,
                Some("local"),
            )
        });
        let badges = result.unwrap();
        assert_eq!(badges.len(), 4);
        assert_eq!(badges[&7].outcome, Outcome::Failing);
        assert!(badges[&7].conflicting);
        assert_eq!(badges[&8].outcome, Outcome::Passing);
        assert_eq!(badges[&10].outcome, Outcome::None);
        assert_eq!(badges[&11].outcome, Outcome::Pending);
        assert_eq!(wire.len(), 1);
        assert_eq!(wire[0].target, "/graphql");
        assert_eq!(
            wire[0].payload["variables"],
            json!({"owner":"acme","name":"repo"})
        );
        assert!(
            wire[0].payload["query"]
                .as_str()
                .unwrap()
                .contains("p0:pullRequest(number:7)")
        );
        let (result, _) = serve(vec![(200, data.to_string())], |server| {
            fetch(
                &format!("{server}/repos/acme/other"),
                "acme/other",
                &requests,
                Some("local"),
            )
        });
        assert!(result.is_err());
    }

    #[test]
    fn no_request_for_anonymous_empty_or_invalid_pages() {
        let base = "https://api.github.invalid/repos/a/b";
        assert!(fetch(base, "a/b", &[(1, None)], None).unwrap().is_empty());
        assert!(fetch(base, "a/b", &[], Some("local")).unwrap().is_empty());
        assert!(fetch(base, "a/b", &[(0, None)], Some("local")).is_err());
        assert!(fetch(base, "a/b", &[(11, Some("no".into()))], Some("local")).is_err());
        assert!(fetch(base, "a/b", &vec![(1, None); 101], Some("local")).is_err());
    }
}
