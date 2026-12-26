//! Create a pull request for the checked-out branch, pushing the branch first when GitHub
//! does not have its commit. GitHub's own copy of the branch decides, not a tracking ref.
mod stack;
pub use stack::{Parent, Parents, parents, stack_again};

use super::{HttpFailure, PullAction, api_pulls, checks, invalid, read_json, request, sidebar};
use crate::{comparison::files_command, git, index::remote};
use reqwest::{Method, Url};
use serde_json::Value;
use std::{io, path::Path};

const ACCEPT: &str = "application/vnd.github+json";

/// Where the pull request is created.
pub struct Repository {
    /// The REST address of the repository.
    pub url: String,
    pub token: Option<String>,
}

/// What the user confirms. Submitting stops when any of it no longer holds.
#[derive(Clone)]
pub struct Plan {
    /// The GitHub repository, as `owner/name`.
    pub repo: String,
    pub branch: String,
    pub commit: String,
    /// The commit is not on GitHub yet.
    pub push: bool,
    /// There are changes the commit does not hold.
    pub dirty: bool,
    /// The repository's default branch, and the subject of the last commit.
    pub base: String,
    pub title: String,
    /// May hold credentials, so it is only ever compared.
    push_url: String,
}

pub enum Start {
    Ready(Plan),
    /// The branch already has this open pull request.
    Open(u64),
}

pub struct Fields<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub base: &'a str,
    pub draft: bool,
    /// The open pull request to stack this one on. Its branch is `base`.
    pub above: Option<u64>,
}

pub enum Submitted {
    Created(u64),
    /// This one is open, but not known to be in the stack it was meant for, and why.
    Unstacked(u64, String),
    /// Someone else opened this one for the branch. Nothing was created.
    Open(u64),
    /// The checkout, branch or origin is not the one confirmed. Nothing was sent.
    Changed(Plan),
}

pub struct Failed {
    pub pushed: bool,
    pub error: String,
}

/// The default branch if origin/HEAD names it, for a checkout with a GitHub origin. Never a
/// guess: the answer hides the offer. Contacts nobody.
pub fn default_branch(path: &Path) -> io::Result<Option<String>> {
    super::repository_url(path)?;
    let head = remote::lines(
        path,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    );
    Ok(head
        .ok()
        .and_then(|name| name.strip_prefix("refs/remotes/origin/").map(str::to_owned)))
}

fn line(path: &Path, args: &[&str]) -> io::Result<String> {
    remote::lines(path, args)
        .map_err(|_| io::Error::other("Git could not read the checked-out branch."))
}

/// The checked-out branch, its commit, and where origin is pushed to.
fn checked_out(path: &Path) -> io::Result<(String, String, String)> {
    let (local, remote, branch) = remote::push_target(path)?;
    if remote != "origin" || local != branch {
        return Err(invalid(format!(
            "{local} is pushed to {remote}/{branch}. Ruca creates pull requests for branches pushed to origin under their own name."
        )));
    }
    let commit = line(path, &["rev-parse", "--verify", "HEAD^{commit}"])
        .map_err(|_| invalid("Commit a change before creating a pull request."))?;
    let push_url = line(path, &["remote", "get-url", "--push", "origin"])?;
    Ok((branch, commit, push_url))
}

impl Repository {
    pub fn origin(path: &Path) -> io::Result<Self> {
        Ok(Self {
            url: super::repository_url(path)?,
            token: super::token(path)?,
        })
    }

    pub(super) fn name(&self) -> io::Result<&str> {
        self.url
            .rsplit_once("/repos/")
            .map(|(_, name)| name)
            .ok_or_else(|| invalid("Expected a GitHub repository"))
    }

    fn get(&self, suffix: &str) -> io::Result<Value> {
        read_json(request(
            Method::GET,
            &self.url,
            suffix,
            ACCEPT,
            None,
            self.token.as_deref(),
        )?)
    }

    fn open_pull(&self, branch: &str) -> io::Result<Option<u64>> {
        let name = self.name()?;
        let owner = name.split('/').next().unwrap_or_default();
        let mut url = Url::parse(&self.url).map_err(io::Error::other)?;
        url.query_pairs_mut()
            .append_pair("state", "open")
            .append_pair("per_page", "100")
            .append_pair("head", &format!("{owner}:{branch}"));
        let query = format!("?{}", url.query().unwrap_or_default());
        let pulls = api_pulls(
            &format!("{}/pulls", self.url),
            self.token.as_deref(),
            &query,
        )?;
        Ok(pulls
            .iter()
            .find(|pull| pull.head.r#ref == branch && sidebar::same_repository(pull))
            .map(|pull| pull.number))
    }

    /// The commit GitHub has for `branch`, none when it has no such branch.
    fn head(&self, branch: &str) -> io::Result<Option<String>> {
        let mut url = Url::parse(&self.url).map_err(io::Error::other)?;
        url.path_segments_mut()
            .map_err(|()| invalid("Expected a GitHub repository"))?
            .extend(["git", "ref", "heads"])
            .extend(branch.split('/'));
        let found = request(
            Method::GET,
            url.as_str(),
            "",
            ACCEPT,
            None,
            self.token.as_deref(),
        );
        let found: Value = match found {
            Ok(response) => read_json(response)?,
            Err(error) if status(&error) == Some(404) => return Ok(None),
            Err(error) => return Err(error),
        };
        found["object"]["sha"]
            .as_str()
            .filter(|sha| {
                found["ref"] == format!("refs/heads/{branch}") && checks::valid_check_head(sha)
            })
            .map(|sha| Some(sha.to_ascii_lowercase()))
            .ok_or_else(|| io::Error::other("GitHub returned an unexpected branch."))
    }
}

fn status(error: &io::Error) -> Option<u16> {
    error
        .get_ref()?
        .downcast_ref::<HttpFailure>()
        .map(|failure| failure.0)
}

/// Reads what a pull request of the checked-out branch starts from. Changes nothing.
pub fn prepare(path: &Path, repository: &Repository) -> io::Result<Start> {
    if repository.token.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Set GH_TOKEN or GITHUB_TOKEN to create a pull request.",
        ));
    }
    let (branch, commit, push_url) = checked_out(path)?;
    let base = repository.get("")?["default_branch"]
        .as_str()
        .ok_or_else(|| io::Error::other("GitHub did not name the default branch."))?
        .to_owned();
    if base == branch {
        return Err(invalid(format!(
            "{branch} is the default branch. Switch to a feature branch before creating a pull request."
        )));
    }
    if let Some(number) = repository.open_pull(&branch)? {
        return Ok(Start::Open(number));
    }
    let push = match repository.head(&branch)? {
        None => true,
        Some(head) if head == commit => false,
        Some(head) => {
            let ancestor = git::git(path)
                .args(["merge-base", "--is-ancestor", &head, &commit])
                .output()?;
            if !ancestor.status.success() {
                return Err(invalid(format!(
                    "{branch} on origin has commits this checkout does not have. Nothing was pushed. Use Pull or Sync in Source Control, then create the pull request."
                )));
            }
            true
        }
    };
    let mut changes = files_command(path)?;
    let changes = git::checked(changes.args(["status", "--porcelain"]).output()?)?;
    let title = ["log", "-1", "--no-show-signature", "--format=%s", &commit];
    Ok(Start::Ready(Plan {
        repo: repository.name()?.to_owned(),
        push,
        dirty: !changes.is_empty(),
        title: line(path, &title)?,
        push_url,
        branch,
        commit,
        base,
    }))
}

/// Pushes the branch when the plan says so, then creates one pull request for that commit.
/// Safe to call again after a failure: whatever is already on GitHub is not sent twice.
pub fn submit(
    path: &Path,
    repository: &Repository,
    plan: &Plan,
    fields: Fields<'_>,
) -> Result<Submitted, Failed> {
    let mut pushed = false;
    let result = (|| {
        let now = match prepare(path, repository)? {
            Start::Open(number) => return Ok(Submitted::Open(number)),
            Start::Ready(now) => now,
        };
        // A push that has become unnecessary needs no second question. A new one does.
        if (&now.repo, &now.branch, &now.commit, &now.push_url)
            != (&plan.repo, &plan.branch, &plan.commit, &plan.push_url)
            || now.push && !plan.push
        {
            return Ok(Submitted::Changed(now));
        }
        // The checkout may have moved during the requests above.
        let (branch, commit, push_url) = checked_out(path)?;
        if (&branch, &commit, &push_url) != (&plan.branch, &plan.commit, &plan.push_url) {
            return Ok(match prepare(path, repository)? {
                Start::Open(number) => Submitted::Open(number),
                Start::Ready(now) => Submitted::Changed(now),
            });
        }
        if now.push {
            remote::push_commit(path, &plan.commit, &plan.branch)?;
            pushed = true;
            if repository.head(&plan.branch)?.as_ref() != Some(&plan.commit) {
                return Err(io::Error::other(format!(
                    "GitHub does not show the confirmed commit on {}. Check the branch and origin, then try again.",
                    plan.branch
                )));
            }
        }
        match fields.above {
            Some(parent) => stack::create(path, repository, plan, &fields, parent),
            None => create(repository, &plan.branch, &fields),
        }
    })();
    result.map_err(|error| Failed {
        pushed,
        error: if pushed {
            format!("Push succeeded, but PR creation failed: {error}")
        } else {
            error.to_string()
        },
    })
}

fn create(repository: &Repository, head: &str, fields: &Fields<'_>) -> io::Result<Submitted> {
    let action = PullAction::Create {
        head,
        base: fields.base,
        title: fields.title,
        body: fields.body,
        draft: fields.draft,
    };
    let sent = action.send(
        &format!("{}/pulls", repository.url),
        repository.token.as_deref(),
    );
    let error = match sent {
        Ok(pull) => return Ok(Submitted::Created(pull["number"].as_u64().unwrap_or(0))),
        Err(error) => error,
    };
    // Without a clear refusal GitHub may have created it, and only the reply was lost.
    let refused = status(&error).is_some_and(|status| (400..500).contains(&status));
    match repository.open_pull(head) {
        Ok(Some(number)) if refused => Ok(Submitted::Open(number)),
        Ok(Some(number)) => Ok(Submitted::Created(number)),
        Ok(None) if status(&error) == Some(422) => Err(invalid(format!(
            "GitHub refused it. Check that {} exists on GitHub and that {head} has commits it does not.",
            fields.base
        ))),
        Err(_) if !refused => Err(io::Error::other(format!(
            "{error} Ruca could not confirm whether the pull request exists. Trying again looks for it first."
        ))),
        _ => Err(error),
    }
}
