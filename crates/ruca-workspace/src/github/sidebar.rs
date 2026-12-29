//! Compact review data for the workspace list. A closed PR is evidence for
//! this checkout only while the local branch still points at its exact tip.
mod upstream;

use super::{
    ApiPull, End, HttpFailure, PullRequest, api_pulls, limit,
    manage::GraphFailure,
    open_pulls,
    pull_details::{Header, Revision, lifecycle::Standing},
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

#[derive(Clone, Default)]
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
    /// What GitHub said of single branches, for the next reading.
    pub answers: Answers,
    /// GitHub did not answer, or not in full, so what is here can be from before.
    pub silence: Option<Silence>,
    /// What it was read with. Nothing is kept for another one.
    pub sign_in: SignIn,
    /// Goes on after each of its pull requests, so none of them finishes it. None if not known.
    pub default_branch: Option<String>,
}

/// The token of a request, to be compared only. Without `Debug`.
#[derive(Clone, Default, PartialEq)]
pub struct SignIn(Option<String>);

/// GitHub could not be reached, had a fault, or refused because of a rate limit. A repository that
/// is gone or a sign-in that is not valid are answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Silence {
    pub since: SystemTime,
    /// When GitHub takes requests again, if it said so.
    pub until: Option<SystemTime>,
}

impl Silence {
    fn new(until: Option<SystemTime>) -> Self {
        let since = SystemTime::now();
        Self { since, until }
    }

    /// None for an error that is an answer.
    fn of(error: &io::Error, base: &str, token: Option<&str>) -> Option<Self> {
        let cause = error.get_ref();
        let until = limit::running(base, token);
        let silent = if let Some(HttpFailure(status, said, _)) =
            cause.and_then(|cause| cause.downcast_ref())
        {
            match status {
                403 => until.is_some() || said.to_ascii_lowercase().contains("rate limit"),
                // A redirect of that kind is from a network that wants a sign-in of its own.
                302 | 303 | 408 | 429 | 500.. => true,
                _ => false,
            }
        } else if let Some(failure) = cause.and_then(|cause| cause.downcast_ref()) {
            matches!(failure, GraphFailure::RateLimited | GraphFailure::Rejected)
        } else {
            use io::ErrorKind::{InvalidInput, NotFound, PermissionDenied};
            !matches!(error.kind(), InvalidInput | NotFound | PermissionDenied)
        };
        silent.then(|| Self::new(until))
    }

    pub fn and(self, other: Self) -> Self {
        Self {
            since: self.since.min(other.since),
            until: self.until.max(other.until),
        }
    }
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

    /// Whether GitHub was silent about any of the repositories.
    pub fn silence(&self) -> Option<Silence> {
        self.each()
            .filter_map(|reviews| reviews.silence)
            .reduce(Silence::and)
    }

    /// Adds what `before` had and GitHub did not say anything about now: of the open ones those
    /// whose branch is `unread`. One that it named otherwise, or left out of a list that was read
    /// whole, is not open any more. `seen` stays as it is, for it tells what was read now.
    fn keep(&mut self, before: &Self, unread: impl Fn(&str) -> bool) {
        let open = |pull: &PullRequest| self.seen.open.contains(&pull.number);
        let closed = |pull: &PullRequest| self.seen.closed.contains(&pull.number);
        let mut opened = before.open.clone();
        opened.retain(|pull| unread(&pull.head_ref_name) && !open(pull) && !closed(pull));
        let mut linked = before.linked.clone();
        linked.retain(|row| {
            // The lists name one of a fork too, but only by its number.
            let same = |pull: &PullRequest| pull.number == row.pull.number;
            let moved = match row.standing {
                Standing::Merged | Standing::Closed => open(&row.pull),
                Standing::Open | Standing::Draft => closed(&row.pull),
            };
            let read = self.linked.iter().map(|row| &row.pull).chain(&self.open);
            !moved && !read.into_iter().any(same)
        });
        let mut finished = before.finished.clone();
        finished.retain(|row| {
            // It can have ended a second time since, with another commit.
            let same = |now: &Finished| now.pull.number == row.pull.number;
            !open(&row.pull) && !self.finished.iter().any(same)
        });
        for pull in opened.iter().chain(linked.iter().map(|row| &row.pull)) {
            if let Some(badge) = before.badges.get(&pull.number) {
                self.badges.insert(pull.number, badge.clone());
            }
        }
        self.open.append(&mut opened);
        self.linked.append(&mut linked);
        self.finished.append(&mut finished);
    }

    /// What GitHub confirmed that Ruca did to a pull request: `standing` is merged, closed or open.
    /// It counts until GitHub is read again.
    pub fn changed(&mut self, now: &Revision, standing: Standing) {
        if let Some(upstream) = &mut self.upstream {
            upstream.changed(now, standing);
        }
        let repo = self.repo.as_deref();
        if !repo.is_some_and(|repo| repo.eq_ignore_ascii_case(&now.repo)) {
            return;
        }
        let same = |pull: &PullRequest| pull.number == now.number;
        let linked = self.linked.iter().map(|row| &row.pull);
        let finished = self.finished.iter().map(|row| &row.pull);
        let mut known = self.open.iter().chain(linked).chain(finished);
        let Some(mut pull) = known.find(|pull| same(pull)).cloned() else {
            return;
        };
        let commit = now.head.clone();
        let ended = matches!(standing, Standing::Merged | Standing::Closed);
        let closed = |row: &Linked| same(&row.pull) && row.standing == Standing::Closed;
        // One that is offered again is the draft it was. Else it was just made ready.
        pull.is_draft &= ended
            || self.finished.iter().any(|row| same(&row.pull))
            || self.linked.iter().any(closed);
        let standing = match pull.is_draft && !ended {
            true => Standing::Draft,
            false => standing,
        };
        self.open.retain(|pull| !same(pull));
        self.finished.retain(|row| !same(&row.pull));
        let by_number = self.linked.iter().any(|row| same(&row.pull));
        self.linked.retain(|row| !same(&row.pull));
        let default = self.default_branch.as_ref() == Some(&pull.head_ref_name);
        if by_number || ended && default {
            self.linked.push(Linked {
                pull,
                commit: Some(commit),
                standing,
            });
        } else if ended {
            self.finished.push(Finished {
                pull,
                commit,
                merged: standing == Standing::Merged,
            });
        } else {
            self.open.push(pull);
        }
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
#[derive(Clone, Default)]
pub struct Seen {
    pub open: Vec<u64>,
    /// `open` is surely the whole list: a number missing from it is not open.
    pub all_open: bool,
    pub closed: Vec<u64>,
}

#[derive(Clone)]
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
/// `before` is what the last reading returned. Where GitHub is silent, that stays as it was.
pub fn reviews(
    path: &Path,
    include_finished: bool,
    branches: &[Branch],
    linked: &[(String, u64)],
    before: &Reviews,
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
    before: &Reviews,
) -> io::Result<Reviews> {
    let linked = |base: &str| -> Vec<u64> {
        let of = |(repo, _): &&(String, u64)| repo.eq_ignore_ascii_case(name(base));
        linked
            .iter()
            .filter(of)
            .map(|(_, number)| *number)
            .collect()
    };
    let nothing = Reviews::default();
    let of = |known: &Reviews, base: &str| {
        let repo = known.repo.as_deref();
        repo.is_some_and(|repo| repo.eq_ignore_ascii_case(name(base)))
    };
    // What was known of another repository, or with another sign-in, does not count.
    let known = match of(before, origin) && before.sign_in.0.as_deref() == token {
        true => before,
        false => &nothing,
    };
    let pulls = format!("{origin}/pulls");
    let own = heard(origin, token, known, || {
        read(
            &pulls,
            token,
            include_finished,
            branches,
            &linked(origin),
            known,
        )
    });
    let named = |base: &str| Reviews {
        repo: Some(name(base).to_owned()),
        ..Default::default()
    };
    // Either one is shown without the other, and always under its name.
    let mut found = match upstream {
        None => own?,
        Some(_) => own.unwrap_or_else(|_| named(origin)),
    };
    if let Some(base) = upstream {
        let known = known.upstream.as_deref().filter(|known| of(known, base));
        let known = known.unwrap_or(&nothing);
        let there = heard(base, token, known, || {
            let linked = linked(base);
            let (mut there, answered) =
                upstream::read(base, name(origin), branches, &linked, token)?;
            if there.silence.is_some() {
                there.keep(known, |branch| !answered.iter().any(|name| name == branch));
            }
            Ok(there)
        });
        found.upstream = Some(Box::new(there.unwrap_or_else(|_| named(base))));
    }
    found.sign_in = SignIn(token.map(str::to_owned));
    Ok(found)
}

/// What `read` returns, or `known` while GitHub does not answer. Asks for nothing while a rate
/// limit runs. An error is an answer, after which nothing is known.
fn heard(
    base: &str,
    token: Option<&str>,
    known: &Reviews,
    read: impl FnOnce() -> io::Result<Reviews>,
) -> io::Result<Reviews> {
    let kept = |silence| Reviews {
        repo: Some(name(base).to_owned()),
        seen: Seen::default(),
        silence: Some(silence),
        upstream: None,
        ..known.clone()
    };
    let mut now = match limit::running(base, token) {
        Some(until) => kept(Silence::new(Some(until))),
        None => read().or_else(|error| match Silence::of(&error, base, token) {
            Some(silence) => Ok(kept(silence)),
            None => Err(error),
        })?,
    };
    if let (Some(now), Some(before)) = (&mut now.silence, known.silence) {
        now.since = before.since;
    }
    Ok(now)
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

/// The pull requests of `branches`, a question for each, the branches GitHub answered about, and
/// why it did not go on.
fn one_by_one(
    base: &str,
    owner: &str,
    branches: &[Branch],
    matches: impl Fn(&ApiPull) -> bool,
) -> (Reviews, Vec<String>, io::Result<()>) {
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
        let rows = match api_pulls(base, None, &query) {
            Ok(rows) => rows,
            Err(error) => return (found, answered, Err(error)),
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
    (found, answered, Ok(()))
}

fn read(
    base: &str,
    token: Option<&str>,
    include_finished: bool,
    branches: &[Branch],
    linked: &[u64],
    before: &Reviews,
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
    let mut silence: Option<Silence> = None;
    let mut hear = |error: &io::Error| {
        let now = Silence::of(error, base, token);
        silence = silence.into_iter().chain(now).reduce(Silence::and);
        now.is_some()
    };
    let limited = || limit::running(base, token).is_some();
    let end = match end {
        Err(e) if open.is_empty() => return Err(e),
        // Without the next page those before it still have their cards.
        end => end.inspect_err(|e| _ = hear(e)).ok(),
    };
    let closed = match include_finished {
        true if limited() => None,
        true => {
            let query = "?state=closed&sort=updated&direction=desc&per_page=100";
            let rows = api_pulls(base, token, query);
            rows.inspect_err(|e| _ = hear(e)).ok()
        }
        false => Some(vec![]),
    };
    let refused = end.is_none() || closed.is_none();
    // Each list ends somewhere, or was not read. It can miss branches that are here then.
    let open_cut = matches!(end, None | Some(End::Cut));
    let closed_cut = closed.as_ref().is_none_or(|rows| rows.len() >= 100);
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
    let mut answers = before.answers.clone();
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
    let mut unread: Vec<_> = missing.iter().map(|(branch, _)| branch.clone()).collect();
    // Nothing more is asked once GitHub has refused a page.
    if !missing.is_empty()
        && !refused
        && let Some(repo) = expected
        && let Some((owner, _)) = repo.split_once('/')
        && let Some(api) = base.strip_suffix("/pulls")
    {
        let (answered, end);
        (found, answered, end) = match token {
            // In a repository that is no fork the branches are its own.
            Some(_) => match upstream::read(api, repo, &missing, &[], token) {
                Ok((found, answered)) => (found, answered, Ok(())),
                Err(e) => (Reviews::default(), vec![], Err(e)),
            },
            None => one_by_one(base, owner, &missing, matches),
        };
        if let Err(e) = &end {
            hear(e);
        }
        unread.retain(|branch| !answered.contains(branch));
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
        let Some(api) = base.strip_suffix("/pulls").filter(|_| !limited()) else {
            continue;
        };
        // One that cannot be read leaves the other cards as they are.
        let header = Header::read_at(api, *number, token);
        if let Ok(header) = header.inspect_err(|e| _ = hear(e))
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
    let mut badges = super::badges::Badges::new();
    if let Some(repo) = expected {
        let read = match limited() {
            true => None,
            false => Some(super::badges::fetch(base, repo, &requests, token)),
        };
        match read {
            Some(Ok(read)) => badges = read,
            Some(Err(e)) if !hear(&e) => (),
            // Those of a commit that is still the last one hold.
            _ => badges.extend(requests.iter().filter_map(|(number, commit)| {
                let badge = before.badges.get(number)?;
                let same = |now: &String| now.eq_ignore_ascii_case(&badge.head);
                commit
                    .as_ref()
                    .is_some_and(same)
                    .then(|| (*number, badge.clone()))
            })),
        }
    }
    badges.append(&mut found.badges);
    let silence = silence.into_iter().chain(found.silence);
    let mut silence = silence.reduce(Silence::and);
    // Something was left out for it.
    if let Some(until) = limit::running(base, token) {
        silence.get_or_insert(Silence::new(None)).until = Some(until);
    }
    let open = open.into_iter().map(Into::into);
    let mut now = Reviews {
        repo: expected.map(str::to_owned),
        badges,
        open: open.chain(found.open).collect(),
        finished: ended,
        seen,
        linked: others,
        unasked,
        upstream: None,
        answers,
        silence,
        sign_in: SignIn::default(),
        default_branch: default.or_else(|| before.default_branch.clone()),
    };
    if silence.is_some() {
        now.keep(before, |branch| {
            end.is_none() || open_cut && unread.iter().any(|name| name == branch)
        });
    }
    Ok(now)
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
            |base| read(base, None, true, &[], &[], &Reviews::default()).unwrap(),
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
            read(base, None, false, &[], &[], &Reviews::default()).unwrap()
        });
        assert_eq!(requests.len(), 1);
        assert_eq!(rows.open.len(), 1);
        assert!(rows.finished.is_empty());
        let (rows, _) = serve(vec![(200, open.to_string()), (403, "{}".into())], |base| {
            read(base, None, true, &[], &[], &Reviews::default()).unwrap()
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
            read(base, None, false, &[], &[], &Reviews::default()).unwrap()
        });
        assert_eq!(requests[1].target, "/?state=open&per_page=100&page=2");
        // One closed between the two reads would have moved another out of both.
        assert_eq!((rows.open.len(), rows.seen.all_open), (103, false));
        // What was read stays when a later page fails, and the last page that is asked for
        // says nothing about the rest.
        let (rows, _) = serve(vec![page(1..=100), (500, "{}".into())], |base| {
            read(base, None, false, &[], &[], &Reviews::default()).unwrap()
        });
        assert_eq!((rows.open.len(), rows.seen.all_open), (100, false));
        let steps = (0..10).map(|n| page(n * 100 + 1..=n * 100 + 100)).collect();
        let (rows, requests) = serve(steps, |base| {
            read(base, None, false, &[], &[], &Reviews::default()).unwrap()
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
                read(&base, None, false, &branches, &[], &Reviews::default()).unwrap()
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
                read(&base, None, false, &many, &[], &Reviews::default()).unwrap()
            })
        };
        let none = (0..MOST_ASKED).map(|_| (200, "[]".into()));
        let (rows, requests) = ask(full().chain(none).collect());
        assert_eq!((rows.unasked, requests.len()), (5, 10 + MOST_ASKED));
        // The next reading goes on with the others, not with the same ones.
        let rest = (0..5).map(|_| (200, "[]".into()));
        let (rows, requests) = serve(full().chain(rest).collect(), |origin| {
            let base = format!("{origin}/repos/acme/app/pulls");
            read(&base, None, false, &many, &[], &rows).unwrap()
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
            let before = Reviews {
                answers: before.clone(),
                ..Default::default()
            };
            serve(steps, |origin| {
                let base = format!("{origin}/repos/acme/app/pulls");
                read(&base, token, true, branches, &[], &before).unwrap()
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
                read(&base, token, true, &branches, &[], &Reviews::default()).unwrap()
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
                &Reviews::default(),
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
        let ask = |last, before: &Reviews| {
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
        let (rows, requests) = ask(both, &Reviews::default());
        assert_eq!(requests.len(), 11);
        assert_eq!((rows.open[1000].number, rows.unasked), (5000, 0));
        assert!(rows.badges.contains_key(&5000));
        // The open one can change. The branch without one does not come up again.
        let one = answer(json!({"o0":open,"c0":none}));
        let (rows, requests) = ask(one, &rows);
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
            read(&base, None, false, &[], &[1, 4, 5, 6], &Reviews::default()).unwrap()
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
            read(&base, None, false, &[], &[7], &Reviews::default()).unwrap()
        });
        assert!(!rows.seen.all_open && rows.seen.open.contains(&7));
    }
    fn opened(number: u64, branch: &str, sha: &str) -> serde_json::Value {
        let mut row = listed(number, branch, sha, false);
        row["state"] = "open".into();
        // What a single one has besides.
        row["id"] = number.into();
        row["base"]["sha"] = "f".repeat(40).into();
        row
    }

    /// The checks of `#1` at `sha`.
    fn passing(sha: &str) -> (u16, String) {
        let row = json!({"number":1,"headRefOid":sha,"statusCheckRollup":{"state":"SUCCESS"}});
        let data = json!({"data":{"repository":{"nameWithOwner":"acme/app","p0":row,"p1":null}}});
        (200, data.to_string())
    }

    /// Reads `acme/app` with the workspaces `one` and `two`, and `#3` linked.
    fn again(before: &Reviews, token: &str, steps: Vec<(u16, String)>) -> io::Result<Reviews> {
        let (one, two) = ("a".repeat(40), "b".repeat(40));
        let branches = [("one".into(), Some(one)), ("two".into(), Some(two))];
        let (count, linked) = (steps.len(), [("acme/app".to_owned(), 3)]);
        let (rows, requests) = serve(steps, |server| {
            let origin = format!("{server}/repos/acme/app");
            read_both(&origin, None, Some(token), true, &branches, &linked, before)
        });
        assert_eq!(requests.len(), count);
        rows
    }

    /// `#1` is open with checks, `#2` merged, and `#3` linked and merged.
    fn known() -> Reviews {
        let (one, two) = ("a".repeat(40), "b".repeat(40));
        let mut third = opened(3, "elsewhere", &"c".repeat(40));
        third["state"] = "closed".into();
        third["merged_at"] = "2026-01-01T00:00:00Z".into();
        let steps = vec![
            (200, json!([opened(1, "one", &one)]).to_string()),
            (200, json!([listed(2, "two", &two, true)]).to_string()),
            (200, third.to_string()),
            passing(&one),
        ];
        let rows = again(&Reviews::default(), "test", steps).unwrap();
        assert_eq!(all(&rows), (vec![1], vec![2], vec![3], vec![1]));
        assert!(rows.silence().is_none());
        rows
    }

    /// The numbers that are open, finished, linked and with checks.
    fn all(rows: &Reviews) -> (Vec<u64>, Vec<u64>, Vec<u64>, Vec<u64>) {
        (
            rows.open.iter().map(|pull| pull.number).collect(),
            rows.finished.iter().map(|row| row.pull.number).collect(),
            rows.linked.iter().map(|row| row.pull.number).collect(),
            rows.badges.keys().copied().collect(),
        )
    }

    #[test]
    fn a_silent_github_leaves_what_was_known_and_an_answer_ends_it() {
        let known = known();
        let fault = || (500, "{}".to_owned());
        let rows = again(&known, "test", vec![fault()]).unwrap();
        assert_eq!(all(&rows), (vec![1], vec![2], vec![3], vec![1]));
        // Merged is said of exactly those commits, as before.
        assert!(rows.merged(&"b".repeat(40)) && rows.merged(&"c".repeat(40)));
        assert!(!rows.merged(&"a".repeat(40)));
        // Nothing of it was read now, for what is told to bots.
        assert!(rows.seen.open.is_empty() && rows.seen.closed.is_empty() && !rows.seen.all_open);
        // What cannot be reached at all is no answer either, and the first time stays.
        let mut rows = rows;
        let since = SystemTime::now() - Duration::from_secs(300);
        rows.silence.as_mut().unwrap().since = since;
        let origin = "http://127.0.0.1:1/repos/acme/app";
        let rows = read_both(origin, None, Some("test"), true, &[], &[], &rows).unwrap();
        assert_eq!(rows.silence().unwrap().since, since);
        assert_eq!(all(&rows), all(&known));
        // Another sign-in or none, and another repository, has nothing to keep.
        let other = again(&rows, "other", vec![fault()]).unwrap();
        assert_eq!(all(&other), all(&Reviews::default()));
        assert!(other.silence().unwrap().since > since);
        let origin = "http://127.0.0.1:1/repos/acme/new";
        let other = read_both(origin, None, Some("test"), true, &[], &[], &rows).unwrap();
        assert_eq!(all(&other), all(&Reviews::default()));
        assert_eq!(other.repo.as_deref(), Some("acme/new"));
        // Nor is a page of the network instead of GitHub's.
        for (status, said) in [(200, "<html>"), (200, ""), (302, ""), (429, "")] {
            let kept = again(&rows, "test", vec![(status, said.into())]).unwrap();
            assert_eq!(all(&kept), all(&known), "{status} {said}");
        }
        // Gone, private or signed out is an answer.
        for status in [401, 403, 404] {
            assert!(again(&rows, "test", vec![(status, "{}".into())]).is_err());
        }
        // And a good one takes away what is not open any more.
        let none = || (200, "[]".to_owned());
        let rows = again(&rows, "test", vec![none(), none(), (404, "{}".into())]).unwrap();
        assert_eq!(all(&rows), all(&Reviews::default()));
        assert!(rows.silence().is_none());
    }

    #[test]
    fn what_ruca_did_itself_is_not_kept_as_it_was_before() {
        let revision = |number: u64, sha: &str| {
            Revision::from_item("Acme/App", number, &opened(number, "", sha)).unwrap()
        };
        let (one, two) = ("a".repeat(40), "b".repeat(40));
        let mut rows = known();
        assert_eq!(rows.default_branch.as_deref(), Some("main"));
        rows.changed(&revision(1, &one), Standing::Merged);
        assert_eq!(all(&rows), (vec![], vec![2, 1], vec![3], vec![1]));
        assert!(rows.merged(&one));
        // Nor does the silence after it bring the old mark back, also not in part.
        let fault = || (500, "{}".to_owned());
        let kept = again(&rows, "test", vec![fault()]).unwrap();
        assert_eq!(all(&kept).0, [0u64; 0]);
        assert!(kept.merged(&one));
        // Closed is not merged, and one that is offered again is not closed.
        let mut rows = known();
        rows.open[0].is_draft = true;
        rows.changed(&revision(1, &one), Standing::Closed);
        assert!(rows.open.is_empty() && !rows.merged(&one));
        assert_eq!(rows.finished.len(), 2);
        rows.changed(&revision(1, &one), Standing::Open);
        assert!(rows.open[0].is_draft && rows.finished.len() == 1);
        // Made ready.
        rows.changed(&revision(1, &one), Standing::Open);
        assert!(!rows.open[0].is_draft);
        // A linked one is named by its number still, and the default branch is not done.
        rows.linked[0].standing = Standing::Open;
        rows.changed(&revision(3, &two), Standing::Merged);
        assert_eq!(all(&rows).2, [3]);
        assert!(rows.linked[0].standing == Standing::Merged && rows.merged(&two));
        rows.open[0].head_ref_name = "main".into();
        rows.changed(&revision(1, &one), Standing::Merged);
        assert_eq!((all(&rows).1, all(&rows).2), (vec![2], vec![3, 1]));
        // The number is another one's in another repository, but upstream can have it.
        let mut fork = Reviews {
            repo: Some("you/app".into()),
            ..known()
        };
        fork.changed(&revision(1, &one), Standing::Merged);
        assert_eq!(all(&fork).0, [1]);
        let mut fork = Reviews {
            upstream: Some(Box::new(known())),
            ..fork
        };
        fork.changed(&revision(1, &one), Standing::Merged);
        assert_eq!(all(&fork).0, [1]);
        assert!(fork.upstream.unwrap().open.is_empty());
    }

    #[test]
    fn a_reading_that_fails_halfway_keeps_only_what_it_did_not_read() {
        let known = known();
        let (one, two) = ("a".repeat(40), "b".repeat(40));
        let fault = || (502, "{}".to_owned());
        let list = |rows: &[serde_json::Value]| (200, json!(rows).to_string());
        // Not the closed ones, the linked one or the checks.
        let steps = || vec![list(&[opened(1, "one", &one)]), fault(), fault(), fault()];
        let rows = again(&known, "test", steps()).unwrap();
        assert_eq!(all(&rows), all(&known));
        assert!(rows.silence().is_some() && rows.seen.open == [1] && rows.seen.all_open);
        // Checks are those of one commit.
        let moved = [list(&[opened(1, "one", &two)]), fault(), fault(), fault()];
        let rows = again(&known, "test", moved.to_vec()).unwrap();
        assert_eq!(all(&rows).3, [0u64; 0]);
        // One that is offered again is not merged or closed, and one that a whole list leaves out
        // is not open.
        let steps = vec![list(&[opened(2, "two", &two)]), fault(), fault(), fault()];
        let rows = again(&known, "test", steps).unwrap();
        assert_eq!(all(&rows), (vec![2], vec![], vec![3], vec![]));
        // One that was closed, offered again and merged with more commits.
        let mut closed = known.clone();
        closed.finished[0].merged = false;
        let again_merged = list(&[listed(2, "two", &one, true)]);
        let steps = vec![list(&[]), again_merged, fault()];
        let rows = again(&closed, "test", steps).unwrap();
        assert_eq!(rows.finished.len(), 1);
        assert!(rows.merged(&one) && rows.silence().is_some());
        // The list has a fork's linked one as well, but not what the card needs of it.
        let mut fork = listed(3, "elsewhere", &"c".repeat(40), true);
        fork["head"]["repo"]["full_name"] = "you/app".into();
        let lists = |open: &[_], closed: &[_]| vec![list(open), list(closed), fault()];
        let rows = again(&known, "test", lists(&[], std::slice::from_ref(&fork))).unwrap();
        assert_eq!((all(&rows).2, &*rows.seen.closed), (vec![3], &[3][..]));
        fork["state"] = "open".into();
        let rows = again(&known, "test", lists(&[fork], &[])).unwrap();
        assert_eq!(all(&rows).2, [0u64; 0]);
        // The next page can have it.
        let page: Vec<_> = (101..=200)
            .map(|n| opened(n, &format!("b{n}"), &two))
            .collect();
        let steps = vec![list(&page), fault(), list(&[]), fault()];
        let rows = again(&known, "test", steps).unwrap();
        assert_eq!((rows.open.len(), rows.open[100].number), (101, 1));
        assert_eq!((all(&rows).3, all(&rows).1), (vec![1], vec![2]));
        // Without a fault a refused list is an answer, as it was.
        let (denied, gone) = ((403, "{}".to_owned()), (404, "{}".to_owned()));
        let steps = vec![list(&[]), denied, gone];
        let rows = again(&known, "test", steps).unwrap();
        assert_eq!(all(&rows), all(&Reviews::default()));
        assert!(rows.silence().is_none());
    }

    #[test]
    fn nothing_is_asked_while_a_rate_limit_runs() {
        use crate::github::service_test::serve_raw;
        let known = Reviews {
            sign_in: SignIn(Some("spent".into())),
            ..known()
        };
        let reset = SystemTime::now() + Duration::from_secs(1200);
        let at = reset.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        let limit = || {
            let header = |name: &str, value: String| (name.to_owned(), value);
            vec![
                header("X-RateLimit-Remaining", "0".into()),
                header("X-RateLimit-Reset", at.as_secs().to_string()),
            ]
        };
        let own = json!([opened(1, "one", &"a".repeat(40))]).to_string();
        let branches = [("one".to_owned(), None)];
        let refused = json!({"errors":[{"type":"RATE_LIMIT"}]}).to_string();
        for (steps, whole) in [
            (vec![(403, limit(), b"{}".to_vec())], true),
            // The list was read, but its checks were not.
            (
                vec![
                    (200, vec![], own.into_bytes()),
                    (200, limit(), refused.into_bytes()),
                ],
                false,
            ),
        ] {
            let count = steps.len();
            let (rows, requests) = serve_raw(steps, |server| {
                let origin = format!("{server}/repos/acme/app");
                let read = |token, before: &Reviews| {
                    let upstream = format!("{server}/repos/team/app");
                    // Nor the upstream, with the same sign-in.
                    read_both(
                        &origin,
                        Some(&upstream),
                        token,
                        false,
                        &branches,
                        &[],
                        before,
                    )
                };
                let first = read(Some("spent"), &known).unwrap();
                // One more request would only time out here, so its place is looked at.
                heard(&origin, Some("spent"), &first, || panic!("asked")).unwrap();
                [read(Some("spent"), &first).unwrap(), first]
            });
            assert_eq!(requests.len(), if whole { 1 } else { count });
            for rows in rows {
                assert_eq!(all(&rows).0, [1]);
                let until = rows.silence().unwrap().until.unwrap();
                let off = until.duration_since(SystemTime::UNIX_EPOCH).unwrap();
                assert!(off.as_secs().abs_diff(at.as_secs()) < 5);
                assert!(rows.upstream.unwrap().silence.is_some());
            }
        }
        // A refusal can also name no time.
        let said = json!({"message":"You have exceeded a secondary rate limit."});
        let rows = again(&known, "spent", vec![(403, said.to_string())]).unwrap();
        assert_eq!(rows.silence().unwrap().until, None);
        assert_eq!(all(&rows).0, [1]);
    }
}
