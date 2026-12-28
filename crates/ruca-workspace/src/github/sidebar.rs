//! Compact review data for the workspace list. A closed PR is evidence for
//! this checkout only while the local branch still points at its exact tip.
mod upstream;

use super::{
    ApiPull, End, PullRequest, api_pulls, open_pulls,
    pull_details::{Header, lifecycle::Standing},
    repository_url, token, upstream_url,
};
use std::{io, path::Path};

/// The most branches that one reading asks GitHub for one by one.
const MOST_ASKED: usize = 30;

#[derive(Default)]
pub struct Reviews {
    pub repo: Option<String>,
    pub badges: super::badges::Badges,
    pub open: Vec<PullRequest>,
    pub finished: Vec<Finished>,
    pub seen: Seen,
    /// Pull requests asked for by number that `open` does not list, such as a fork's.
    pub linked: Vec<Linked>,
    /// How many of the branches GitHub was not asked for, though the list may miss theirs.
    pub unasked: usize,
    /// The same of `upstream` when this repository is a fork of it, about its own branches and the
    /// linked ones. Empty but for its name if it could not be read.
    pub upstream: Option<Box<Reviews>>,
}

impl Reviews {
    /// One for each repository. Upstream's go first, for that is where a fork's work goes.
    pub fn each(&self) -> impl Iterator<Item = &Self> {
        self.upstream.as_deref().into_iter().chain([self])
    }
}

/// Every pull request the same reads returned, forks included.
#[derive(Default)]
pub struct Seen {
    pub open: Vec<u64>,
    /// `open` is surely the whole list: a number missing from it is not open.
    pub all_open: bool,
    pub closed: Vec<u64>,
}

pub struct Linked {
    pub pull: PullRequest,
    pub standing: Standing,
}

pub struct Finished {
    pub pull: PullRequest,
    pub commit: String,
    pub merged: bool,
}

/// `linked` are pull requests to read whatever their branch is, each with its repository.
pub fn reviews(
    path: &Path,
    include_finished: bool,
    branches: &[String],
    linked: &[(String, u64)],
) -> io::Result<Reviews> {
    // An upstream that is not on GitHub has no pull requests to show.
    let upstream = upstream_url(path).ok().flatten();
    read_both(
        &repository_url(path)?,
        upstream.as_deref(),
        token(path)?.as_deref(),
        include_finished,
        branches,
        linked,
    )
}

fn name(base: &str) -> &str {
    base.rsplit_once("/repos/").map_or("", |(_, name)| name)
}

fn read_both(
    origin: &str,
    upstream: Option<&str>,
    token: Option<&str>,
    include_finished: bool,
    branches: &[String],
    linked: &[(String, u64)],
) -> io::Result<Reviews> {
    let linked = |base: &str| -> Vec<u64> {
        let of = |(repo, _): &&(String, u64)| repo.eq_ignore_ascii_case(name(base));
        linked
            .iter()
            .filter(of)
            .map(|(_, number)| *number)
            .collect()
    };
    let pulls = format!("{origin}/pulls");
    let own = read(&pulls, token, include_finished, branches, &linked(origin));
    let Some(base) = upstream else {
        return own;
    };
    // Either one is shown without the other, and always under its name.
    let named = |base: &str| Reviews {
        repo: Some(name(base).to_owned()),
        ..Default::default()
    };
    let there = upstream::read(base, name(origin), branches, &linked(base), token);
    Ok(Reviews {
        upstream: Some(Box::new(there.unwrap_or_else(|_| named(base)))),
        ..own.unwrap_or_else(|_| named(origin))
    })
}

pub(super) fn same_repository(pull: &ApiPull) -> bool {
    let Some(head) = &pull.head.repo else {
        return false;
    };
    let Some(base) = &pull.base.repo else {
        return false;
    };
    !base.full_name.is_empty() && base.full_name.eq_ignore_ascii_case(&head.full_name)
}

fn read(
    base: &str,
    token: Option<&str>,
    include_finished: bool,
    branches: &[String],
    linked: &[u64],
) -> io::Result<Reviews> {
    let expected = base
        .strip_suffix("/pulls")
        .and_then(|url| url.rsplit_once("/repos/"))
        .map(|(_, repo)| repo);
    let matches = |pull: &ApiPull| {
        same_repository(pull)
            && expected.is_none_or(|repo| {
                pull.base
                    .repo
                    .as_ref()
                    .is_some_and(|base| base.full_name.eq_ignore_ascii_case(repo))
            })
    };
    let (mut open, end) = open_pulls(base, token);
    let end = match end {
        Err(e) if open.is_empty() => return Err(e),
        // Without the next page those before it still have their cards.
        end => end.ok(),
    };
    let mut unasked = 0;
    // The list ends at 1,000. Those of the branches here are asked for by name then, but not if
    // GitHub has just refused a page of it.
    if matches!(end, None | Some(End::Cut))
        && let Some((owner, _)) = expected.and_then(|repo| repo.split_once('/'))
    {
        let listed = |branch: &&String| {
            open.iter()
                .any(|pull| matches(pull) && pull.head.r#ref == **branch)
        };
        let missing: Vec<_> = branches.iter().filter(|branch| !listed(branch)).collect();
        for (at, branch) in missing.iter().enumerate() {
            unasked = missing.len() - at;
            if at == MOST_ASKED || end.is_none() {
                break;
            }
            let mut asked = reqwest::Url::parse(base).map_err(io::Error::other)?;
            asked
                .query_pairs_mut()
                .append_pair("state", "open")
                .append_pair("per_page", "100")
                .append_pair("head", &format!("{owner}:{branch}"));
            let query = format!("?{}", asked.query().unwrap_or_default());
            // Without an answer the cards stay as the list has them.
            let Ok(found) = api_pulls(base, token, &query) else {
                break;
            };
            unasked -= 1;
            for pull in found {
                if open.iter().all(|row| row.number != pull.number) {
                    open.push(pull);
                }
            }
        }
    }
    let mut seen = Seen {
        open: open.iter().map(|pull| pull.number).collect(),
        all_open: end == Some(End::Whole),
        closed: vec![],
    };
    let open: Vec<_> = open.into_iter().filter(matches).collect();
    let mut requests: Vec<_> = open
        .iter()
        .filter(|pull| branches.contains(&pull.head.r#ref) || linked.contains(&pull.number))
        .map(|pull| (pull.number, pull.head.sha.clone()))
        // The most badges one question asks for.
        .take(100)
        .collect();
    let mut others = vec![];
    for number in linked {
        if open.iter().any(|pull| pull.number == *number) {
            continue;
        }
        // One that cannot be read leaves the other cards as they are.
        if let Some(api) = base.strip_suffix("/pulls")
            && let Ok(header) = Header::read_at(api, *number, token)
            && let Ok(pull) = serde_json::from_value::<ApiPull>(header.item.clone())
        {
            // The list can stop before it, or be older than this answer.
            match header.standing() {
                Standing::Open | Standing::Draft => seen.open.push(*number),
                _ => seen.closed.push(*number),
            }
            if requests.len() < 100 {
                requests.push((pull.number, pull.head.sha.clone()));
            }
            others.push(Linked {
                pull: pull.into(),
                standing: header.standing(),
            });
        }
    }
    let badges = expected
        .and_then(|repo| super::badges::fetch(base, repo, &requests, token).ok())
        .unwrap_or_default();
    let mut result = Reviews {
        repo: expected.map(str::to_owned),
        badges,
        open: open.into_iter().map(Into::into).collect(),
        seen,
        linked: others,
        unasked,
        ..Default::default()
    };
    if include_finished {
        // Leave open badges intact if the optional historical read fails.
        if let Ok(rows) = api_pulls(
            base,
            token,
            "?state=closed&sort=updated&direction=desc&per_page=100",
        ) {
            result
                .seen
                .closed
                .extend(rows.iter().map(|pull| pull.number));
            for mut row in rows.into_iter().filter(matches) {
                let Some(commit) = row.head.sha.take().filter(|sha| {
                    matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit())
                }) else {
                    continue;
                };
                result.finished.push(Finished {
                    commit,
                    merged: row.merged_at.is_some(),
                    pull: row.into(),
                });
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    use serde_json::json;

    #[test]
    fn open_and_closed_reviews_are_scoped_to_the_repository_and_requested_view() {
        let row = |number, owner: &str, sha: &str, merged| {
            json!({
                "title":"Test", "number":number, "merged_at":merged,
                "head":{"ref":"feature","sha":sha,"repo":{"full_name":owner}},
                "base":{"ref":"main","repo":{"full_name":"acme/app"}}
            })
        };
        let sha = "a".repeat(40);
        let open = json!([
            row(1, "Acme/app", &sha, None),
            row(2, "fork/app", &sha, None)
        ]);
        let closed = json!([
            row(3, "acme/app", &sha, Some("2026-01-01T00:00:00Z")),
            row(4, "fork/app", &sha, None),
            row(5, "acme/app", "bad", None),
            row(6, "acme/app", &sha, None)
        ]);
        let (rows, requests) = serve(
            vec![(200, open.to_string()), (200, closed.to_string())],
            |base| read(base, None, true, &[], &[]).unwrap(),
        );
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].target, "/?state=open&per_page=100&page=1");
        assert!(
            requests[1]
                .target
                .starts_with("/?state=closed&sort=updated")
        );
        assert_eq!(rows.open.len(), 1);
        assert_eq!(rows.open[0].number, 1);
        assert_eq!(rows.seen.open, [1, 2]);
        assert!(rows.seen.all_open);
        assert_eq!(rows.seen.closed, [3, 4, 5, 6]);
        assert_eq!(rows.finished.len(), 2);
        assert!(rows.finished[0].merged);
        assert_eq!(rows.finished[0].commit, sha);
        assert!(!rows.finished[1].merged);
        let (rows, requests) = serve(vec![(200, open.to_string())], |base| {
            read(base, None, false, &[], &[]).unwrap()
        });
        assert_eq!(requests.len(), 1);
        assert_eq!(rows.open.len(), 1);
        assert!(rows.finished.is_empty());
        let (rows, _) = serve(vec![(200, open.to_string()), (403, "{}".into())], |base| {
            read(base, None, true, &[], &[]).unwrap()
        });
        assert_eq!(rows.open.len(), 1);
        assert!(rows.finished.is_empty());
        assert!(rows.seen.closed.is_empty());
        // A full page may have another one behind it.
        let page = |numbers: std::ops::RangeInclusive<u64>| {
            let rows: Vec<_> = numbers.map(|n| row(n, "acme/app", &sha, None)).collect();
            (200, json!(rows).to_string())
        };
        let (rows, requests) = serve(vec![page(1..=100), page(101..=103)], |base| {
            read(base, None, false, &[], &[]).unwrap()
        });
        assert_eq!(requests[1].target, "/?state=open&per_page=100&page=2");
        // One closed between the two reads would have moved another out of both.
        assert_eq!((rows.open.len(), rows.seen.all_open), (103, false));
        // What was read stays when a later page fails, and the last page that is asked for
        // says nothing about the rest.
        let (rows, _) = serve(vec![page(1..=100), (500, "{}".into())], |base| {
            read(base, None, false, &[], &[]).unwrap()
        });
        assert_eq!((rows.open.len(), rows.seen.all_open), (100, false));
        let steps = (0..10).map(|n| page(n * 100 + 1..=n * 100 + 100)).collect();
        let (rows, requests) = serve(steps, |base| read(base, None, false, &[], &[]).unwrap());
        assert_eq!(requests.len(), 10);
        assert_eq!((rows.open.len(), rows.seen.all_open), (1000, false));
    }

    #[test]
    fn a_branch_whose_pull_request_is_behind_the_end_of_the_list_is_asked_for() {
        let row = |number, branch: &str| {
            json!({"title":"Test","number":number,
                "head":{"ref":branch,"sha":"a","repo":{"full_name":"acme/app"}},
                "base":{"ref":"main","repo":{"full_name":"acme/app"}}})
        };
        let page = |n: u64| {
            let rows: Vec<_> = (n * 100 + 1..=n * 100 + 100)
                .map(|n| row(n, &format!("b{n}")))
                .collect();
            (200, json!(rows).to_string())
        };
        let full = || (0..10).map(page);
        let branches = ["b7", "old & slow", "none"].map(str::to_owned);
        let ask = |steps| {
            serve(steps, |origin| {
                let base = format!("{origin}/repos/acme/app/pulls");
                read(&base, None, false, &branches, &[]).unwrap()
            })
        };
        let found = [
            (200, json!([row(5000, "old & slow")]).to_string()),
            (200, "[]".into()),
        ];
        let (rows, requests) = ask(full().chain(found).collect());
        // `b7` is in the list.
        assert_eq!(requests.len(), 12);
        assert_eq!(
            requests[10].target,
            "/repos/acme/app/pulls?state=open&per_page=100&head=acme%3Aold+%26+slow"
        );
        assert_eq!((rows.open.len(), rows.unasked), (1001, 0));
        assert_eq!(rows.open[1000].number, 5000);
        assert!(rows.seen.open.contains(&5000) && !rows.seen.all_open);
        // One that is refused ends the questions, not the list.
        let (rows, requests) = ask(full().chain([(403, "{}".into())]).collect());
        assert_eq!((rows.open.len(), requests.len()), (1000, 11));
        assert_eq!(rows.unasked, 2);
        // Nor is anything asked after a page of the list that is refused.
        let (rows, requests) = ask(vec![page(0), (403, "{}".into())]);
        assert_eq!((rows.open.len(), requests.len()), (100, 2));
        assert_eq!(rows.unasked, 2);
        // Nor does a project with very many worktrees ask for each of them.
        let many: Vec<_> = (0..MOST_ASKED + 5).map(|n| format!("local-{n}")).collect();
        let ask = |steps| {
            serve(steps, |origin| {
                let base = format!("{origin}/repos/acme/app/pulls");
                read(&base, None, false, &many, &[]).unwrap()
            })
        };
        let none = (0..MOST_ASKED).map(|_| (200, "[]".into()));
        let (rows, requests) = ask(full().chain(none).collect());
        assert_eq!((rows.unasked, requests.len()), (5, 10 + MOST_ASKED));
        // A list that ends on its tenth page is complete, and nothing more is asked.
        let last = (200, json!([row(901, "b901")]).to_string());
        let (rows, requests) = ask((0..9).map(page).chain([last]).collect());
        assert_eq!((rows.open.len(), requests.len()), (900 + 1, 10));
        assert!(rows.unasked == 0 && !rows.seen.all_open);
    }

    #[test]
    fn a_linked_pull_request_that_is_not_listed_is_read_by_its_number() {
        let sha = "a".repeat(40);
        let row = |number, head: &str, repo: &str| {
            json!({"title":"Test","number":number,"id":number,"state":"open",
                "head":{"ref":"feature","sha":sha,"repo":{"full_name":head}},
                "base":{"ref":"main","sha":sha,"repo":{"full_name":repo}}})
        };
        let mut merged = row(4, "fork/app", "acme/app");
        merged["merged_at"] = json!("2026-01-01T00:00:00Z");
        merged["state"] = json!("closed");
        let steps = vec![
            (200, json!([row(1, "acme/app", "acme/app")]).to_string()),
            (200, merged.to_string()),
            (404, "{}".into()),
            (200, row(6, "acme/app", "other/app").to_string()),
        ];
        let (rows, requests) = serve(steps, |origin| {
            let base = format!("{origin}/repos/acme/app/pulls");
            read(&base, None, false, &[], &[1, 4, 5, 6]).unwrap()
        });
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[1].target, "/repos/acme/app/pulls/4");
        assert_eq!(rows.open.len(), 1);
        assert_eq!(rows.linked.len(), 1);
        assert_eq!(rows.linked[0].pull.number, 4);
        assert_eq!(rows.linked[0].standing, Standing::Merged);
        assert_eq!((rows.seen.open, rows.seen.closed), (vec![1], vec![4]));

        // One behind a page that could not be read is open all the same.
        let page: Vec<_> = (101..=200)
            .map(|n| row(n, "acme/app", "acme/app"))
            .collect();
        let steps = vec![
            (200, json!(page).to_string()),
            (500, "{}".into()),
            (200, row(7, "fork/app", "acme/app").to_string()),
        ];
        let (rows, _) = serve(steps, |origin| {
            let base = format!("{origin}/repos/acme/app/pulls");
            read(&base, None, false, &[], &[7]).unwrap()
        });
        assert!(!rows.seen.all_open && rows.seen.open.contains(&7));
    }
}
