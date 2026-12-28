//! Compact review data for the workspace list. A closed PR is evidence for
//! this checkout only while the local branch still points at its exact tip.
mod upstream;

use super::{
    ApiPull, End, PullRequest, api_pulls, open_pulls,
    pull_details::{Header, lifecycle::Standing},
    repository_url, token, upstream_url,
};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    time::{Duration, SystemTime},
};

/// The most branches that one reading asks GitHub for one by one, as it has to without a sign-in.
/// GitHub answers 60 questions an hour then.
const MOST_ASKED: usize = 10;
/// How long an answer about a branch holds while the branch stays at its commit.
const REMEMBERED: Duration = Duration::from_secs(60 * 60);

/// The branch of a workspace and the commit it is at.
pub type Branch = (String, Option<String>);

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
    /// To be handed to the next reading.
    pub answers: Answers,
}

/// What GitHub said of the branches that are not in its lists and have no open pull request, so
/// that not every reading asks for them.
#[derive(Clone, Default)]
pub struct Answers {
    /// Whose branches these are, as `owner/name`.
    pub repo: String,
    of: BTreeMap<String, Answer>,
}

#[derive(Clone)]
struct Answer {
    commit: Option<String>,
    at: SystemTime,
    /// Those that ended with `commit`.
    finished: Vec<Finished>,
}

impl Reviews {
    /// One for each repository. Upstream's go first, for that is where a fork's work goes.
    pub fn each(&self) -> impl Iterator<Item = &Self> {
        self.upstream.as_deref().into_iter().chain([self])
    }

    /// Whether a pull request was merged that ended with exactly `commit`.
    pub fn merged(&self, commit: &str) -> bool {
        self.each().any(|reviews| {
            let mut ended = reviews.finished.iter();
            let mut linked = reviews.linked.iter();
            ended.any(|row| row.merged && row.commit == commit)
                || linked.any(|row| {
                    row.standing == Standing::Merged && row.commit.as_deref() == Some(commit)
                })
        })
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
    /// The commit it is at, or ended with.
    pub commit: Option<String>,
    pub standing: Standing,
}

#[derive(Clone)]
pub struct Finished {
    pub pull: PullRequest,
    pub commit: String,
    pub merged: bool,
}

/// `linked` are pull requests to read whatever their branch is, each with its repository, and
/// `before` is what the last reading was told.
pub fn reviews(
    path: &Path,
    include_finished: bool,
    branches: &[Branch],
    linked: &[(String, u64)],
    before: &Answers,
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
        before,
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
    branches: &[Branch],
    linked: &[(String, u64)],
    before: &Answers,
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
    let own = read(
        &pulls,
        token,
        include_finished,
        branches,
        &linked(origin),
        before,
    );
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
        upstream: Some(Box::new(
            there.map_or_else(|_| named(base), |(there, _)| there),
        )),
        ..own.unwrap_or_else(|_| Reviews {
            answers: before.clone(),
            ..named(origin)
        })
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

/// One that is closed, with the commit it ended with. Not one of the default branch, which goes
/// on after each of them.
fn finished(mut row: ApiPull) -> Option<Finished> {
    let default = row.head.repo.as_ref().map(|repo| &repo.default_branch);
    if default == Some(&row.head.r#ref) {
        return None;
    }
    let commit =
        row.head.sha.take().filter(|sha| {
            matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit())
        })?;
    Some(Finished {
        commit,
        merged: row.merged_at.is_some(),
        pull: row.into(),
    })
}

/// The pull requests of `branches`, a question for each, and the branches GitHub answered about.
fn one_by_one(
    base: &str,
    owner: &str,
    branches: &[Branch],
    matches: impl Fn(&ApiPull) -> bool,
) -> (Reviews, Vec<String>) {
    let (mut found, mut answered) = (Reviews::default(), vec![]);
    for (branch, _) in branches.iter().take(MOST_ASKED) {
        let Ok(mut asked) = reqwest::Url::parse(base) else {
            break;
        };
        asked
            .query_pairs_mut()
            .append_pair("state", "all")
            .append_pair("per_page", "100")
            .append_pair("head", &format!("{owner}:{branch}"));
        let query = format!("?{}", asked.query().unwrap_or_default());
        // Without an answer the cards stay as the lists have them.
        let Ok(rows) = api_pulls(base, None, &query) else {
            break;
        };
        answered.push(branch.clone());
        for row in rows {
            if !matches(&row) || row.head.r#ref != *branch {
                continue;
            }
            if row.state == "open" {
                found.seen.open.push(row.number);
                found.open.push(row.into());
            } else {
                found.seen.closed.push(row.number);
                found.finished.extend(finished(row));
            }
        }
    }
    (found, answered)
}

fn read(
    base: &str,
    token: Option<&str>,
    include_finished: bool,
    branches: &[Branch],
    linked: &[u64],
    before: &Answers,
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
    let (open, end) = open_pulls(base, token);
    let end = match end {
        Err(e) if open.is_empty() => return Err(e),
        // Without the next page those before it still have their cards.
        end => end.ok(),
    };
    let closed = match include_finished {
        true => api_pulls(
            base,
            token,
            "?state=closed&sort=updated&direction=desc&per_page=100",
        ),
        false => Ok(vec![]),
    };
    let refused = end.is_none() || closed.is_err();
    // Each list ends somewhere, or was not read. It can miss branches that are here then.
    let open_cut = matches!(end, None | Some(End::Cut));
    let closed_cut = closed.as_ref().map_or(true, |rows| rows.len() >= 100);
    // Leave open badges intact if the optional historical read fails.
    let closed = closed.unwrap_or_default();
    let mut seen = Seen {
        open: open.iter().map(|pull| pull.number).collect(),
        all_open: end == Some(End::Whole),
        closed: closed.iter().map(|pull| pull.number).collect(),
    };
    let default = open.iter().chain(&closed).find_map(|pull| {
        let name = &pull.base.repo.as_ref()?.default_branch;
        (!name.is_empty()).then(|| name.clone())
    });
    let open: Vec<_> = open.into_iter().filter(matches).collect();
    let mut ended: Vec<_> = closed
        .into_iter()
        .filter(matches)
        .filter_map(finished)
        .collect();
    let of = |row: &Finished, (branch, commit): &Branch| {
        row.pull.head_ref_name == *branch && commit.as_ref() == Some(&row.commit)
    };
    let listed = |branch: &String| open.iter().any(|pull| pull.head.r#ref == *branch);
    let mut answers = before.clone();
    if Some(&*answers.repo) != expected {
        answers = Answers {
            repo: expected.unwrap_or_default().to_owned(),
            ..Default::default()
        };
    }
    answers.of.retain(|branch, answer| {
        let same = |(name, commit): &Branch| name == branch && *commit == answer.commit;
        answer.at.elapsed().is_ok_and(|age| age < REMEMBERED)
            && branches.iter().any(same)
            && !listed(branch)
    });
    let missing: Vec<_> = branches
        .iter()
        .filter(|branch| {
            let finished = || ended.iter().any(|row| of(row, branch));
            let (name, commit) = branch;
            !listed(name)
                && !answers.of.contains_key(name)
                && (open_cut
                    || closed_cut
                        && commit.is_some()
                        && default.as_ref() != Some(name)
                        && !finished())
        })
        .cloned()
        .collect();
    let (mut found, mut unasked) = (Reviews::default(), missing.len());
    // Nothing more is asked once GitHub has refused a page.
    if !missing.is_empty()
        && !refused
        && let Some(repo) = expected
        && let Some((owner, _)) = repo.split_once('/')
        && let Some(api) = base.strip_suffix("/pulls")
    {
        let answered;
        (found, answered) = match token {
            // In a repository that is no fork the branches are its own.
            Some(_) => upstream::read(api, repo, &missing, &[], token).unwrap_or_default(),
            None => one_by_one(base, owner, &missing, matches),
        };
        unasked = missing.len() - answered.len();
        for branch in missing {
            // An open one can change, so it is asked for again each time.
            let open = |pull: &PullRequest| pull.head_ref_name == branch.0;
            if !answered.contains(&branch.0) || found.open.iter().any(open) {
                continue;
            }
            let rows = found.finished.iter().filter(|row| of(row, &branch));
            let answer = Answer {
                finished: rows.cloned().collect(),
                commit: branch.1,
                at: SystemTime::now(),
            };
            answers.of.insert(branch.0, answer);
        }
        seen.open.append(&mut found.seen.open);
        seen.closed.append(&mut found.seen.closed);
    }
    ended.extend(answers.of.values().flat_map(|a| a.finished.iter().cloned()));
    let mut requests: Vec<_> = open
        .iter()
        .filter(|pull| {
            branches.iter().any(|(name, _)| *name == pull.head.r#ref)
                || linked.contains(&pull.number)
        })
        .map(|pull| (pull.number, pull.head.sha.clone()))
        // The most badges one question asks for.
        .take(100)
        .collect();
    let mut others = vec![];
    for number in linked {
        if open.iter().any(|pull| pull.number == *number)
            || found.open.iter().any(|pull| pull.number == *number)
        {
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
                commit: pull.head.sha.clone(),
                pull: pull.into(),
                standing: header.standing(),
            });
        }
    }
    let mut badges = expected
        .and_then(|repo| super::badges::fetch(base, repo, &requests, token).ok())
        .unwrap_or_default();
    badges.append(&mut found.badges);
    let open = open.into_iter().map(Into::into);
    Ok(Reviews {
        repo: expected.map(str::to_owned),
        badges,
        open: open.chain(found.open).collect(),
        finished: ended,
        seen,
        linked: others,
        unasked,
        upstream: None,
        answers,
    })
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
            |base| read(base, None, true, &[], &[], &Answers::default()).unwrap(),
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
            read(base, None, false, &[], &[], &Answers::default()).unwrap()
        });
        assert_eq!(requests.len(), 1);
        assert_eq!(rows.open.len(), 1);
        assert!(rows.finished.is_empty());
        let (rows, _) = serve(vec![(200, open.to_string()), (403, "{}".into())], |base| {
            read(base, None, true, &[], &[], &Answers::default()).unwrap()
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
            read(base, None, false, &[], &[], &Answers::default()).unwrap()
        });
        assert_eq!(requests[1].target, "/?state=open&per_page=100&page=2");
        // One closed between the two reads would have moved another out of both.
        assert_eq!((rows.open.len(), rows.seen.all_open), (103, false));
        // What was read stays when a later page fails, and the last page that is asked for
        // says nothing about the rest.
        let (rows, _) = serve(vec![page(1..=100), (500, "{}".into())], |base| {
            read(base, None, false, &[], &[], &Answers::default()).unwrap()
        });
        assert_eq!((rows.open.len(), rows.seen.all_open), (100, false));
        let steps = (0..10).map(|n| page(n * 100 + 1..=n * 100 + 100)).collect();
        let (rows, requests) = serve(steps, |base| {
            read(base, None, false, &[], &[], &Answers::default()).unwrap()
        });
        assert_eq!(requests.len(), 10);
        assert_eq!((rows.open.len(), rows.seen.all_open), (1000, false));
    }

    #[test]
    fn a_branch_whose_pull_request_is_behind_the_end_of_the_list_is_asked_for() {
        let row = |number, branch: &str| {
            json!({"title":"Test","number":number,"state":"open",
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
        let branches = ["b7", "old & slow", "none"].map(|name| (name.to_owned(), None));
        let ask = |steps| {
            serve(steps, |origin| {
                let base = format!("{origin}/repos/acme/app/pulls");
                read(&base, None, false, &branches, &[], &Answers::default()).unwrap()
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
            "/repos/acme/app/pulls?state=all&per_page=100&head=acme%3Aold+%26+slow"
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
        let many: Vec<_> = (0..MOST_ASKED + 5)
            .map(|n| (format!("local-{n}"), None))
            .collect();
        let ask = |steps| {
            serve(steps, |origin| {
                let base = format!("{origin}/repos/acme/app/pulls");
                read(&base, None, false, &many, &[], &Answers::default()).unwrap()
            })
        };
        let none = (0..MOST_ASKED).map(|_| (200, "[]".into()));
        let (rows, requests) = ask(full().chain(none).collect());
        assert_eq!((rows.unasked, requests.len()), (5, 10 + MOST_ASKED));
        // The next reading goes on with the others, not with the same ones.
        let rest = (0..5).map(|_| (200, "[]".into()));
        let (rows, requests) = serve(full().chain(rest).collect(), |origin| {
            let base = format!("{origin}/repos/acme/app/pulls");
            read(&base, None, false, &many, &[], &rows.answers).unwrap()
        });
        assert_eq!((rows.unasked, requests.len()), (0, 15));
        let next = format!("acme%3Alocal-{MOST_ASKED}");
        assert!(requests[10].target.ends_with(&next));
        // A list that ends on its tenth page is complete, and nothing more is asked.
        let last = (200, json!([row(901, "b901")]).to_string());
        let (rows, requests) = ask((0..9).map(page).chain([last]).collect());
        assert_eq!((rows.open.len(), requests.len()), (900 + 1, 10));
        assert!(rows.unasked == 0 && !rows.seen.all_open);
    }

    /// A row of the lists, of `acme/app` with the default branch `main`.
    fn listed(number: u64, branch: &str, sha: &str, merged: bool) -> serde_json::Value {
        let repo = json!({"full_name":"acme/app","default_branch":"main"});
        json!({"title":"Test","number":number,"state":"closed",
            "merged_at":merged.then_some("2026-01-01T00:00:00Z"),
            "head":{"ref":branch,"sha":sha,"repo":repo},"base":{"ref":"main","repo":repo}})
    }

    fn closed(count: u64) -> (u16, String) {
        let rows: Vec<_> = (1..=count)
            .map(|n| listed(n, &format!("b{n}"), &"f".repeat(40), true))
            .collect();
        (200, json!(rows).to_string())
    }

    /// The same as one of the rows that the question by branch returns.
    fn node(number: u64, state: &str, branch: &str, sha: &str, repo: &str) -> serde_json::Value {
        json!({"number":number,"title":"Test","state":state,"isDraft":false,"headRefName":branch,
            "baseRefName":"main","headRefOid":sha,"headRepository":{"nameWithOwner":repo},
            "mergeable":"MERGEABLE","statusCheckRollup":{"state":"SUCCESS"}})
    }

    fn answer(rows: serde_json::Value) -> (u16, String) {
        let mut there = rows;
        there["nameWithOwner"] = "acme/app".into();
        let fork = json!({"nameWithOwner":"acme/app","defaultBranchRef":{"name":"main"}});
        let data = json!({"data":{"fork":fork,"upstream":there}});
        (200, data.to_string())
    }

    fn numbers(rows: &Reviews) -> Vec<(u64, bool)> {
        let rows = rows.finished.iter().filter(|row| row.pull.number > 100);
        rows.map(|row| (row.pull.number, row.merged)).collect()
    }

    #[test]
    fn work_that_was_merged_before_the_last_hundred_is_asked_for_once() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let at = |name: &str, sha: &str| (name.to_owned(), Some(sha.to_owned()));
        let mut branches = vec![
            at("old", &a),
            at("reused", &b),
            at("shut", &a),
            at("fork", &a),
            // In the list, the default branch, and one without a commit.
            at("b7", &"f".repeat(40)),
            at("main", &a),
            ("empty".to_owned(), None),
        ];
        let ask = |token, steps, branches: &[Branch], before: &Answers| {
            serve(steps, |origin| {
                let base = format!("{origin}/repos/acme/app/pulls");
                read(&base, token, true, branches, &[], before).unwrap()
            })
        };
        let none = || (200, "[]".to_owned());
        let nothing = || json!({"nodes":[]});
        let told = answer(
            json!({"o0":nothing(),"o1":nothing(),"o2":nothing(),"o3":nothing(),
            "c0":{"nodes":[node(201, "MERGED", "old", &a, "acme/app")]},
            // The name was used before, for other work.
            "c1":{"nodes":[node(202, "MERGED", "reused", &a, "acme/app")]},
            "c2":{"nodes":[node(203, "CLOSED", "shut", &a, "acme/app")]},
            "c3":{"nodes":[node(204, "MERGED", "fork", &a, "you/app")]}}),
        );
        let first = Answers::default();
        let steps = vec![none(), closed(100), told.clone()];
        let (rows, requests) = ask(Some("test"), steps, &branches, &first);
        let asked = &requests[2].payload["variables"];
        let names: Vec<_> = (0..5).map(|n| asked[format!("b{n}")].as_str()).collect();
        let four = [
            Some("old"),
            Some("reused"),
            Some("shut"),
            Some("fork"),
            None,
        ];
        assert_eq!(names, four);
        assert_eq!(numbers(&rows), [(201, true), (203, false)]);
        assert_eq!(rows.unasked, 0);
        assert!(rows.seen.closed.contains(&201));

        // The answers hold, also that there is none.
        let known = rows.answers;
        let steps = || vec![none(), closed(100)];
        let (rows, requests) = ask(Some("test"), steps(), &branches, &known);
        assert_eq!(requests.len(), 2);
        assert_eq!(numbers(&rows), [(201, true), (203, false)]);
        // Until the branch has another commit, or an hour went by.
        branches[0] = at("old", &b);
        let moved = answer(json!({"o0":nothing(),
            "c0":{"nodes":[node(201, "MERGED", "old", &a, "acme/app")]}}));
        let more = [steps(), vec![moved]].concat();
        let (rows, requests) = ask(Some("test"), more, &branches, &known);
        assert_eq!(requests[2].payload["variables"]["b0"], "old");
        assert!(requests[2].payload["variables"].get("b1").is_none());
        assert_eq!(numbers(&rows), [(203, false)]);
        branches[0] = at("old", &a);
        let mut stale = known.clone();
        for answer in stale.of.values_mut() {
            answer.at -= REMEMBERED;
        }
        let again = [steps(), vec![told.clone()]].concat();
        let (_, requests) = ask(Some("test"), again, &branches, &stale);
        assert_eq!(requests.len(), 3);
        // Nor do they tell of another repository.
        stale = known.clone();
        stale.repo = "acme/other".into();
        let again = [steps(), vec![told]].concat();
        let (_, requests) = ask(Some("test"), again, &branches, &stale);
        assert_eq!(requests.len(), 3);
        // One that is open now is not what it was.
        let mut open = listed(203, "shut", &a, false);
        open["state"] = "open".into();
        let steps = vec![
            (200, json!([open]).to_string()),
            closed(100),
            (200, "{}".into()),
        ];
        let (rows, _) = ask(Some("test"), steps, &branches, &known);
        assert_eq!(numbers(&rows), [(201, true)]);
        assert_eq!(rows.open.len(), 1);

        // A list that is not full has all of them.
        let (_, requests) = ask(Some("test"), vec![none(), closed(99)], &branches, &first);
        assert_eq!(requests.len(), 2);
    }

    #[test]
    fn a_branch_that_github_did_not_answer_about_has_nothing_that_is_finished() {
        let sha = "a".repeat(40);
        let branches = ["one", "two"].map(|name| (name.to_owned(), Some(sha.clone())));
        let ask = |token, last: Vec<(u16, String)>| {
            let steps = [vec![(200, "[]".into()), closed(100)], last].concat();
            serve(steps, |origin| {
                let base = format!("{origin}/repos/acme/app/pulls");
                read(&base, token, true, &branches, &[], &Answers::default()).unwrap()
            })
        };
        let limited = json!({"errors":[{"type":"RATE_LIMITED"}]}).to_string();
        for refused in [(401, "{}".into()), (403, "{}".into()), (200, limited)] {
            let (rows, _) = ask(Some("test"), vec![refused]);
            assert!(numbers(&rows).is_empty() && rows.answers.of.is_empty());
            assert_eq!((rows.finished.len(), rows.unasked), (100, 2));
        }
        // The list of the closed ones itself, and nothing is asked after it.
        let (rows, requests) = serve(vec![(200, "[]".into()), (403, "{}".into())], |origin| {
            let base = format!("{origin}/repos/acme/app/pulls");
            read(
                &base,
                Some("test"),
                true,
                &branches,
                &[],
                &Answers::default(),
            )
            .unwrap()
        });
        assert_eq!((requests.len(), rows.unasked), (2, 2));
        assert!(rows.finished.is_empty());
        // An error about one of them leaves the other.
        let merged = json!({"nodes":[node(201, "MERGED", "two", &sha, "acme/app")]});
        let none = json!({"nodes":[]});
        let (_, half) = answer(json!({"o0":none,"c0":null,"o1":none,"c1":merged}));
        let mut half: serde_json::Value = serde_json::from_str(&half).unwrap();
        half["errors"] = json!([{"type":"INTERNAL","path":["upstream","c0"]}]);
        let (rows, _) = ask(Some("test"), vec![(200, half.to_string())]);
        assert_eq!((numbers(&rows), rows.unasked), (vec![(201, true)], 1));
        assert!(!rows.answers.of.contains_key("one"));

        // Without a sign-in each is a question of its own.
        let fork = {
            let mut row = listed(202, "one", &sha, true);
            row["head"]["repo"]["full_name"] = "you/app".into();
            row
        };
        let steps = vec![
            (200, json!([fork]).to_string()),
            (200, json!([listed(201, "two", &sha, true)]).to_string()),
        ];
        let (rows, requests) = ask(None, steps);
        assert_eq!(
            requests[3].target,
            "/repos/acme/app/pulls?state=all&per_page=100&head=acme%3Atwo"
        );
        assert_eq!((numbers(&rows), rows.unasked), (vec![(201, true)], 0));
        let (rows, requests) = ask(None, vec![(403, "{}".into())]);
        assert_eq!((requests.len(), rows.unasked), (3, 2));
        assert!(numbers(&rows).is_empty());
    }

    #[test]
    fn one_question_finds_all_open_ones_behind_the_end_of_the_list() {
        let page = |n: u64| {
            let row = |n| {
                let mut row = listed(n, &format!("b{n}"), &"f".repeat(40), false);
                row["state"] = "open".into();
                row
            };
            let rows: Vec<_> = (n * 100 + 1..=n * 100 + 100).map(row).collect();
            (200, json!(rows).to_string())
        };
        let sha = "a".repeat(40);
        let ask = |last, before: &Answers| {
            let branches = ["old", "none"].map(|name| (name.to_owned(), Some(sha.clone())));
            let steps = (0..10).map(page).chain([last]).collect();
            serve(steps, |origin| {
                let base = format!("{origin}/repos/acme/app/pulls");
                read(&base, Some("test"), false, &branches, &[], before).unwrap()
            })
        };
        let open = json!({"nodes":[node(5000, "OPEN", "old", &sha, "acme/app")]});
        let none = json!({"nodes":[]});
        let both = answer(json!({"o0":open,"c0":none,"o1":none,"c1":none}));
        let (rows, requests) = ask(both, &Answers::default());
        assert_eq!(requests.len(), 11);
        assert_eq!((rows.open[1000].number, rows.unasked), (5000, 0));
        assert!(rows.badges.contains_key(&5000));
        // The open one can change. The branch without one does not come up again.
        let one = answer(json!({"o0":open,"c0":none}));
        let (rows, requests) = ask(one, &rows.answers);
        assert_eq!(requests[10].payload["variables"]["b0"], "old");
        assert!(requests[10].payload["variables"].get("b1").is_none());
        assert_eq!((rows.open.len(), rows.unasked), (1001, 0));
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
            read(&base, None, false, &[], &[1, 4, 5, 6], &Answers::default()).unwrap()
        });
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[1].target, "/repos/acme/app/pulls/4");
        assert_eq!(rows.open.len(), 1);
        assert_eq!(rows.linked.len(), 1);
        assert_eq!(rows.linked[0].pull.number, 4);
        assert_eq!(rows.linked[0].standing, Standing::Merged);
        assert!(rows.merged(&sha) && !rows.merged(&"b".repeat(40)));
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
            read(&base, None, false, &[], &[7], &Answers::default()).unwrap()
        });
        assert!(!rows.seen.all_open && rows.seen.open.contains(&7));
    }
}
