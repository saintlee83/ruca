//! A new pull request above the one its branch builds on, as a GitHub stack.
use super::{
    Failed, Fields, Plan, PullAction, Repository, Submitted, api_pulls, checked_out, invalid,
    sidebar,
};
use crate::{
    github::{ApiPull, ReviewStackApi},
    index::{
        remote,
        stack::{
            Pair,
            batch::{Layer, scoped::Grant},
        },
    },
};
use std::{cell::Cell, io, path::Path};

/// An open pull request of the repository's own branches, which another can go into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parent {
    pub number: u64,
    pub title: String,
    pub branch: String,
    /// Its stack goes on above it, and GitHub adds a pull request only at the top.
    pub covered: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parents {
    open: Vec<Parent>,
    nearest: Option<usize>,
}

impl Parents {
    /// The one whose last commit the branch contains, the nearest if there are several.
    pub fn nearest(&self) -> Option<&Parent> {
        self.open.get(self.nearest?)
    }

    /// The one offering `branch`. None if two do, for then the branch does not name one.
    pub fn of(&self, branch: &str) -> Option<&Parent> {
        let mut found = self.open.iter().filter(|parent| parent.branch == branch);
        found.next().filter(|_| found.next().is_none())
    }

    /// Forgets what the branch builds on, once it is another one.
    pub fn moved(&mut self) {
        self.nearest = None;
    }
}

/// Whether following the bases from `pull` comes to `branch`, or never ends.
fn leads_to(pulls: &[ApiPull], pull: &ApiPull, branch: &str) -> bool {
    let mut base = &pull.base.r#ref;
    for _ in 0..=pulls.len() {
        if base == branch {
            return true;
        }
        match pulls.iter().find(|pull| pull.head.r#ref == *base) {
            Some(next) => base = &next.base.r#ref,
            None => return false,
        }
    }
    true
}

/// Reads what a pull request of the local `branch` can go into besides `default`, in one
/// request.
pub fn parents(
    path: &Path,
    repository: &Repository,
    branch: &str,
    default: &str,
) -> io::Result<Parents> {
    // shortcut: the 100 newest open ones, read more pages if a base is missed in a repository
    // with more.
    let mut pulls = api_pulls(
        &format!("{}/pulls", repository.url),
        repository.token.as_deref(),
        "?state=open&per_page=100",
    )?;
    pulls.retain(sidebar::same_repository);
    let open: Vec<_> = pulls
        .iter()
        .filter(|pull| {
            let head = &pull.head.r#ref;
            head != branch && head != default && !leads_to(&pulls, pull, branch)
        })
        .collect();
    // The branch of the form, which need not be the one checked out by now.
    let tip = format!("refs/heads/{branch}");
    // What the default branch has too says nothing about the branch this one started from.
    let trunk = format!("^refs/remotes/origin/{default}");
    let commits = remote::lines(
        path,
        &[
            "rev-list",
            "--topo-order",
            "--max-count=1000",
            "--ignore-missing",
            &tip,
            &trunk,
            "--",
        ],
    )?;
    // A pull request that ends at the same commit leaves nothing of its own to offer.
    let nearest = commits.lines().skip(1).find_map(|commit| {
        open.iter()
            .position(|pull| pull.head.sha.as_deref() == Some(commit))
    });
    let open = open
        .into_iter()
        .map(|pull| Parent {
            number: pull.number,
            title: pull.title.clone(),
            branch: pull.head.r#ref.clone(),
            covered: pull.stack["position"].as_u64() < pull.stack["size"].as_u64(),
        })
        .collect();
    Ok(Parents { open, nearest })
}

/// Creates the pull request of a branch GitHub has and adds it to the stack of `parent`.
pub(super) fn create(
    path: &Path,
    repository: &Repository,
    plan: &Plan,
    fields: &Fields<'_>,
    parent: u64,
) -> io::Result<Submitted> {
    PullAction::Create {
        head: &plan.branch,
        head_repo: None,
        base: fields.base,
        title: fields.title,
        body: fields.body,
        draft: fields.draft,
    }
    .payload()?;
    let layer = Layer {
        head: plan.branch.clone(),
        title: fields.title.to_owned(),
        body: fields.body.to_owned(),
        draft: fields.draft,
    };
    let confirmed = || {
        checked_out(path).is_ok_and(|now| {
            now == (
                plan.branch.clone(),
                plan.commit.clone(),
                plan.push_url.clone(),
            )
        })
    };
    // From the creation on GitHub's branches count. The checkout may move.
    let sending = Cell::new(false);
    let check = || {
        if sending.get() || confirmed() {
            Ok(())
        } else {
            Err(invalid(
                "The checkout changed meanwhile. Check the details and confirm again.",
            ))
        }
    };
    let last = || {
        sending.set(confirmed());
        (!sending.get()).then_some("branch_changed")
    };
    let commit = plan.commit.clone();
    let sent = add(repository, layer, fields.base, commit, parent, check, last)?;
    let refusal = match sent {
        Ok(submitted) => return Ok(submitted),
        Err(refusal) => refusal,
    };
    if refusal.reason != "stack_creation_unconfirmed" {
        return Err(io::Error::other(refusal.text));
    }
    // Without a clear answer GitHub may have created it anyway.
    match repository.open_pull(&plan.branch) {
        Ok(Some(number)) => Ok(Submitted::Unstacked(
            number,
            "GitHub gave no clear answer when it was created.".into(),
        )),
        Ok(None) => Err(io::Error::other(
            "GitHub did not confirm the pull request, and it does not exist. Check that the selected account may create one, then try again.",
        )),
        Err(error) => Err(io::Error::other(format!(
            "{error} Ruca could not confirm whether the pull request exists. Trying again looks for it first."
        ))),
    }
}

/// Adds the open pull request `number` of the plan's branch to the stack of `parent`, for one
/// that was created without it. Never creates another.
pub fn stack_again(
    repository: &Repository,
    plan: &Plan,
    base: &str,
    parent: u64,
    number: u64,
) -> Result<Submitted, Failed> {
    let branch = &*plan.branch;
    let add = || -> io::Result<Submitted> {
        if !repository.name()?.eq_ignore_ascii_case(&plan.repo) {
            return Err(invalid(format!(
                "The origin is not {} any more. Nothing was sent.",
                plan.repo
            )));
        }
        let gone = || {
            invalid(format!(
                "PR #{number} is no longer the open pull request of {branch}. Nothing was sent."
            ))
        };
        if repository.open_pull(branch)? != Some(number) {
            return Err(gone());
        }
        let commit = repository.head(branch)?.ok_or_else(gone)?;
        let layer = Layer {
            head: branch.to_owned(),
            title: String::new(),
            body: String::new(),
            draft: false,
        };
        let refuse = || Some("branch_status_unverified");
        add(repository, layer, base, commit, parent, || Ok(()), refuse)?
            .map_err(|refusal| io::Error::other(refusal.text))
    };
    add().map_err(|error| Failed {
        pushed: false,
        error: error.to_string(),
    })
}

struct Refusal {
    reason: String,
    text: String,
}

/// `last` runs just before a pull request is created, and names a reason not to.
fn add(
    repository: &Repository,
    layer: Layer,
    base: &str,
    commit: String,
    parent: u64,
    check: impl Fn() -> io::Result<()>,
    last: impl Fn() -> Option<&'static str>,
) -> io::Result<Result<Submitted, Refusal>> {
    let base_oid = repository.head(base)?.ok_or_else(|| {
        invalid(format!(
            "{base} is no longer on GitHub. Choose another base branch."
        ))
    })?;
    let grant = Grant::github_com(ReviewStackApi::of(repository)?);
    let pair = Pair {
        provider: "github.com",
        repository: grant.slug().to_owned(),
        base: base.to_owned(),
        head: layer.head.clone(),
        base_oid,
        head_oid: commit,
        commits_ahead: 0,
        commits_behind: 0,
        branches_published: true,
    };
    let head = layer.head.clone();
    let answer = grant.add_child(
        &pair,
        grant.repository_id()?,
        Some(parent),
        layer,
        check,
        |_| Ok(last()),
        |_| {},
    )?;
    if answer["ok"] == true {
        let number = answer["number"].as_u64().unwrap_or(0);
        return Ok(Ok(Submitted::Created(number)));
    }
    let reason = answer["reason"].as_str().unwrap_or_default().to_owned();
    let text = match &*reason {
        "rejected" => format!(
            "GitHub refused it. Check that {base} exists on GitHub and that {head} has commits it does not."
        ),
        "base_not_on_remote" => {
            format!("{base} could not be confirmed on GitHub as it was read. Try again.")
        }
        "stack_parent_without_review" => format!("PR #{parent} is not open any more."),
        "stack_parent_not_top" => {
            format!("PR #{parent} already has another above it in its stack.")
        }
        "stack_parent_unverified" => {
            format!("PR #{parent} and its stack could not be confirmed on GitHub.")
        }
        "stack_creation_unconfirmed" => "GitHub does not list it yet.".into(),
        "stack_registration_failed" => {
            "Try again, which adds nothing twice, or add it to the stack on GitHub.".into()
        }
        _ => answer["error"].as_str().unwrap_or_default().to_owned(),
    };
    let text = match answer["githubMessage"].as_str() {
        Some(said) => format!("GitHub answered “{said}”. {text}"),
        None => text,
    };
    Ok(match answer["createdReview"]["number"].as_u64() {
        Some(number) => Ok(Submitted::Unstacked(number, text)),
        None => Err(Refusal { reason, text }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    use serde_json::{Value, json};

    fn git(path: &Path, args: &[&str]) -> String {
        let out = crate::git::git(path)
            .args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgSign=false"])
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(crate::git::checked(out).unwrap())
            .unwrap()
            .trim_end()
            .to_owned()
    }

    fn pull(number: u64, head: &str, base: &str, sha: &str) -> Value {
        let repo = json!({"full_name":"acme/app"});
        json!({"number":number,"title":format!("Add {head}"),
            "head":{"ref":head,"sha":sha,"repo":repo},"base":{"ref":base,"repo":repo}})
    }

    fn read(path: &Path, pulls: &[Value]) -> Parents {
        let (parents, requests) = serve(vec![(200, json!(pulls).to_string())], |origin| {
            let repository = Repository {
                url: format!("{origin}/repos/acme/app"),
                token: Some("test".into()),
                fork: None,
            };
            parents(path, &repository, "docs", "main")
        });
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].target,
            "/repos/acme/app/pulls?state=open&per_page=100"
        );
        parents.unwrap()
    }

    /// `docs` on `parser` on `lexer` on `main`, a commit each. Returns their commits.
    fn chain(path: &Path) -> [String; 4] {
        git(path, &["init", "-q", "-b", "main"]);
        ["main", "lexer", "parser", "docs"].map(|branch| {
            if branch != "main" {
                git(path, &["switch", "-qc", branch]);
            }
            git(path, &["commit", "-q", "--allow-empty", "-m", branch]);
            git(path, &["rev-parse", "HEAD"])
        })
    }

    #[test]
    fn the_nearest_open_pull_request_in_the_history_is_what_the_branch_builds_on() {
        let dir = tempfile::tempdir().unwrap();
        let [main, lexer, parser, docs] = chain(dir.path());
        let elsewhere = "e".repeat(40);
        let mut fork = pull(1, "patch", "main", &parser);
        fork["head"]["repo"]["full_name"] = "someone/app".into();
        let others = [
            fork,
            pull(2, "main", "release", &main),
            pull(3, "other", "main", &elsewhere),
            pull(4, "twin", "main", &docs),
        ];
        let known = [
            pull(5, "lexer", "main", &lexer),
            pull(6, "parser", "lexer", &parser),
        ];
        let found = read(dir.path(), &[&others[..], &known].concat());
        let nearest = found.nearest().unwrap();
        assert_eq!((nearest.number, &*nearest.branch), (6, "parser"));
        assert!(!nearest.covered);
        // Another branch is checked out before the form has its answer.
        git(dir.path(), &["switch", "-q", "lexer"]);
        assert_eq!(read(dir.path(), &known).nearest().unwrap().number, 6);
        // The user may type any of them as the base, but not the default branch or a fork's.
        assert_eq!(found.of("other").unwrap().number, 3);
        assert!(found.of("main").is_none() && found.of("patch").is_none());
        // It has moved on, was merged or closed: the next one still holds.
        assert_eq!(read(dir.path(), &known[..1]).nearest().unwrap().number, 5);
        assert!(read(dir.path(), &others).nearest().is_none());
        // Once origin's default branch has it, the branch does not build on it any more.
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", &parser],
        );
        assert!(read(dir.path(), &known).nearest().is_none());
    }

    #[test]
    fn a_shared_branch_a_loop_or_a_covered_one_cannot_take_a_pull_request_above() {
        let dir = tempfile::tempdir().unwrap();
        let [_, lexer, parser, _] = chain(dir.path());
        // Two for one branch: it can still be the base, but does not name what to stack on.
        let found = read(
            dir.path(),
            &[
                pull(5, "parser", "main", &parser),
                pull(6, "parser", "lexer", &parser),
            ],
        );
        assert_eq!(found.nearest().unwrap().branch, "parser");
        assert!(found.of("parser").is_none());
        // Each of these ends in `docs` itself, or goes round without an end.
        let found = read(
            dir.path(),
            &[
                pull(5, "lexer", "docs", &lexer),
                pull(6, "parser", "lexer", &parser),
                pull(7, "a", "b", &lexer),
                pull(8, "b", "a", &lexer),
            ],
        );
        assert_eq!(found, Parents::default());
        let mut covered = pull(6, "parser", "lexer", &parser);
        for (position, expected) in [(1, true), (2, false)] {
            covered["stack"] = json!({"number":3,"position":position,"size":2});
            let found = read(dir.path(), std::slice::from_ref(&covered));
            assert_eq!(found.of("parser").unwrap().covered, expected);
        }
    }
}
