//! Finds the pull request that brought a branch into the project, also by a squash or a rebase,
//! which leave the branch's own commits out of its base.
use super::{
    invalid,
    lookup::{Lookup, lookup},
    repository_url, token,
};
use serde_json::Value;
use std::{io, path::Path};

/// The number of a pull request and the branch it went into.
type Found = Option<(u64, String)>;

/// The pull request in the project's own repository that was merged with exactly `commit` as the
/// last one of its branch, which has one of the `names`. An error where GitHub cannot be asked, as
/// without a sign-in.
pub(crate) fn find(path: &Path, names: &[String], commit: &str) -> io::Result<Found> {
    let base = repository_url(path)?;
    let token = token(path)?.ok_or_else(|| invalid("Nobody is signed in to GitHub"))?;
    for name in names {
        let found = read(&base, &token, name, commit)?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// Whether the project is on GitHub.com at all.
pub(crate) fn there(path: &Path) -> bool {
    repository_url(path).is_ok()
}

fn read(base: &str, token: &str, branch: &str, commit: &str) -> io::Result<Found> {
    let repo = base.rsplit_once("/repos/").map_or("", |(_, repo)| repo);
    let asked = Lookup::Branch {
        branch,
        owner: None,
        page: 1,
        limit: 100,
    };
    let found = lookup(base, Some(token), asked)?;
    let is = |value: &Value, text: &str| {
        let value = value.as_str();
        value.is_some_and(|value| value.eq_ignore_ascii_case(text))
    };
    let mut rows = found["items"].as_array().into_iter().flatten();
    Ok(rows.find_map(|row| {
        let merged = row["merged_at"].is_string()
            && is(&row["head"]["sha"], commit)
            // The owner can have a fork of it, too.
            && is(&row["head"]["repo"]["full_name"], repo);
        let into = row["base"]["ref"].as_str().filter(|_| merged)?;
        Some((row["number"].as_u64()?, into.to_owned()))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    use serde_json::json;

    #[test]
    fn only_a_merged_pull_request_of_this_repository_that_ends_with_the_commit_counts() {
        let (head, other) = ("a".repeat(40), "b".repeat(40));
        let row = |number: u64, repo: &str, sha: &str, merged: Option<&str>| {
            json!({"number":number,"merged_at":merged,
                "head":{"label":"acme:fix/a+b","ref":"fix/a+b","sha":sha,"repo":{"full_name":repo}},
                "base":{"ref":"main","repo":{"full_name":"acme/app"}}})
        };
        let at = Some("2026-01-01T00:00:00Z");
        let ask = |rows: Value| {
            let (found, requests) = serve(vec![(200, rows.to_string())], |origin| {
                let base = format!("{origin}/repos/acme/app");
                read(&base, "fixture", "fix/a+b", &head)
            });
            assert_eq!(
                requests[0].target,
                "/repos/acme/app/pulls?state=all&head=acme%3Afix%2Fa%2Bb&per_page=100&page=1"
            );
            assert!(
                requests[0]
                    .headers
                    .contains("authorization: bearer fixture")
            );
            found
        };
        let not = [
            // Still open, or closed without a merge.
            row(1, "acme/app", &head, None),
            // The branch had another last commit then, or has one now.
            row(2, "acme/app", &other, at),
            // A fork of the same owner.
            row(3, "acme/app-fork", &head, at),
        ];
        assert_eq!(ask(json!(not)).unwrap(), None);
        let mut gone = row(4, "", &head, at);
        gone["head"]["repo"] = Value::Null;
        assert_eq!(ask(json!([gone])).unwrap(), None);
        let merged = row(5, "Acme/App", &head.to_uppercase(), at);
        let rows = [&not[..], &[merged]].concat();
        assert_eq!(ask(json!(rows)).unwrap(), Some((5, "main".into())));
        // Another repository, or another branch, than what was asked for.
        for (what, name) in [("base", "acme/other"), ("head", "acme/app")] {
            let mut row = row(6, "acme/app", &head, at);
            row[what]["repo"]["full_name"] = name.into();
            row["head"]["ref"] = if what == "head" { "fix" } else { "fix/a+b" }.into();
            assert!(ask(json!([row])).is_err(), "{what}");
        }
    }

    #[test]
    fn without_an_answer_nothing_is_said() {
        let (found, _) = serve(vec![(403, "{}".into())], |origin| {
            read(&format!("{origin}/repos/acme/app"), "fixture", "a", "b")
        });
        assert!(found.is_err());
    }
}
