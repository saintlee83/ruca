//! Create a pull request for the checked-out branch, pushing the branch first when GitHub
//! does not have its commit. GitHub's own copy of the branch decides, not a tracking ref.
mod stack;
pub use stack::{Parent, Parents, parents, stack_again};

use super::{
    ApiPull, PullAction, api_pulls, checks, invalid, needed, read_json, request, sidebar, status,
};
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
    /// The REST address of origin if that is another repository, a fork of this one. It has the
    /// branch, and nothing else is ever pushed to.
    pub fork: Option<String>,
}

/// What the user confirms. Submitting stops when any of it no longer holds.
#[derive(Clone)]
pub struct Plan {
    /// The GitHub repository the pull request goes to, as `owner/name`.
    pub repo: String,
    /// The one that has the branch, if that is a fork.
    pub fork: Option<String>,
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

impl Plan {
    /// The remote that has the branch to merge into.
    pub fn base_remote(&self) -> &'static str {
        match self.fork {
            Some(_) => "upstream",
            None => "origin",
        }
    }
}

/// What a form opens with.
pub struct Begun {
    pub start: Start,
    /// The repository of `start`, as `owner/name`.
    pub repo: String,
    /// For a project with an upstream, the repositories to choose from. That one goes first.
    pub choices: Vec<String>,
    /// Why upstream is not one of them.
    pub unread: Option<String>,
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
    let push_url = line(path, &["remote", "get-url", "--push", "--all", "origin"])?;
    Ok((branch, commit, push_url))
}

fn full_name(url: &str) -> io::Result<&str> {
    url.rsplit_once("/repos/")
        .map(|(_, name)| name)
        .ok_or_else(|| invalid("Expected a GitHub repository"))
}

impl Repository {
    pub fn origin(path: &Path) -> io::Result<Self> {
        Ok(Self {
            url: super::repository_url(path)?,
            token: super::token(path)?,
            fork: None,
        })
    }

    /// Upstream, for a branch of origin. None in a project without one, or where both are the
    /// same.
    pub fn upstream(path: &Path) -> io::Result<Option<Self>> {
        let Some(url) = super::upstream_url(path)? else {
            return Ok(None);
        };
        let origin = Self::origin(path)?;
        Ok(Some(Self {
            url,
            token: origin.token,
            fork: Some(origin.url),
        }))
    }

    /// The one of the two that is `repo`. If neither is, it is origin, and [`submit`] finds that
    /// this is not what was confirmed.
    pub fn named(path: &Path, repo: &str) -> io::Result<Self> {
        match Self::upstream(path) {
            Ok(Some(upstream)) if upstream.name()?.eq_ignore_ascii_case(repo) => Ok(upstream),
            _ => Self::origin(path),
        }
    }

    pub(super) fn name(&self) -> io::Result<&str> {
        full_name(&self.url)
    }

    /// The address of the repository that has the branch.
    fn source(&self) -> &str {
        self.fork.as_deref().unwrap_or(&self.url)
    }

    fn default_branch(&self) -> io::Result<String> {
        self.get("")?["default_branch"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| io::Error::other("GitHub did not name the default branch."))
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
        let name = full_name(self.source())?;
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
        // The owner can have a branch of this name in the original and in a fork of it.
        let ours = |pull: &&ApiPull| {
            let head = pull.head.repo.as_ref();
            pull.head.r#ref == branch
                && head.is_some_and(|head| head.full_name.eq_ignore_ascii_case(name))
        };
        Ok(pulls.iter().find(ours).map(|pull| pull.number))
    }

    /// The commit GitHub has for `branch`, none when it has no such branch.
    fn head(&self, branch: &str) -> io::Result<Option<String>> {
        let mut url = Url::parse(self.source()).map_err(io::Error::other)?;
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

fn split(name: &str) -> (&str, &str) {
    name.split_once('/').unwrap_or((name, ""))
}

/// Reads what a pull request of the checked-out branch starts from: in upstream if the project has
/// one that can be read, or else in origin. Changes nothing.
pub fn begin(
    path: &Path,
    origin: &Repository,
    upstream: io::Result<Option<Repository>>,
) -> io::Result<Begun> {
    let own = origin.name()?.to_owned();
    let (upstream, mut unread) = match upstream {
        Ok(upstream) => (upstream, None),
        Err(error) => (None, Some(error.to_string())),
    };
    if let Some(upstream) = upstream {
        let here = ready(path, &upstream)?;
        let repo = upstream.name()?.to_owned();
        match upstream.default_branch() {
            Ok(base) => {
                return Ok(Begun {
                    start: start(path, &upstream, here, base)?,
                    choices: vec![repo.clone(), own],
                    repo,
                    unread,
                });
            }
            Err(error) => unread = Some(format!("{repo} could not be read. {error}")),
        }
    }
    Ok(Begun {
        start: prepare(path, origin)?,
        choices: unread.iter().map(|_| own.clone()).collect(),
        repo: own,
        unread,
    })
}

/// Reads what a pull request of the checked-out branch into `repository` starts from. Changes
/// nothing.
pub fn prepare(path: &Path, repository: &Repository) -> io::Result<Start> {
    let here = ready(path, repository)?;
    start(path, repository, here, repository.default_branch()?)
}

fn ready(path: &Path, repository: &Repository) -> io::Result<(String, String, String)> {
    if repository.token.is_none() {
        return Err(needed("create a pull request"));
    }
    let here = checked_out(path)?;
    // Whichever of the two gets the pull request, no push may end in the original project.
    if let Ok(Some(upstream)) = super::upstream_url(path) {
        let original = full_name(&upstream)?;
        let is = |name: &str| name.eq_ignore_ascii_case(original);
        let mut addresses = here.2.lines().filter_map(super::repository_name);
        if addresses.any(|name| is(&name)) {
            return Err(invalid(format!(
                "Git pushes origin to {original}, the original project. Give origin the push address of your fork first."
            )));
        }
    }
    Ok(here)
}

fn start(
    path: &Path,
    repository: &Repository,
    (branch, commit, push_url): (String, String, String),
    base: String,
) -> io::Result<Start> {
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
        fork: repository
            .fork
            .as_deref()
            .map(|url| full_name(url).map(str::to_owned))
            .transpose()?,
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
        let (repo, fork) = (repository.name()?, repository.fork.as_deref());
        let fork = fork.map(full_name).transpose()?;
        // The form would look for this number in the repository that it names.
        let open = |now: &str, number| match (repo, fork) == (&*plan.repo, plan.fork.as_deref()) {
            true if now == plan.branch => Ok(Submitted::Open(number)),
            true => Err(invalid(format!(
                "The checked-out branch changed from {} to {now}, which already has an open pull request, #{number}. Nothing was sent.",
                plan.branch
            ))),
            false => Err(invalid(format!(
                "The remotes of this project changed. The branch already has an open pull request in {repo}, #{number}. Nothing was sent."
            ))),
        };
        // The branch that was asked about, which can be another one again by the time of the answer.
        let look = || {
            let here = ready(path, repository)?;
            let branch = here.0.clone();
            start(path, repository, here, repository.default_branch()?).map(|start| (branch, start))
        };
        let now = match look()? {
            (branch, Start::Open(number)) => return open(&branch, number),
            (_, Start::Ready(now)) => now,
        };
        // A push that has become unnecessary needs no second question. A new one does.
        if (&now.repo, &now.fork) != (&plan.repo, &plan.fork)
            || (&now.branch, &now.commit, &now.push_url)
                != (&plan.branch, &plan.commit, &plan.push_url)
            || now.push && !plan.push
        {
            return Ok(Submitted::Changed(now));
        }
        // The checkout may have moved during the requests above.
        let (branch, commit, push_url) = checked_out(path)?;
        if (&branch, &commit, &push_url) != (&plan.branch, &plan.commit, &plan.push_url) {
            return match look()? {
                (branch, Start::Open(number)) => open(&branch, number),
                (_, Start::Ready(now)) => Ok(Submitted::Changed(now)),
            };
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
            Some(_) if plan.fork.is_some() => Err(invalid(
                "A GitHub stack only takes branches of its own repository.",
            )),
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
    let (owner, _) = split(repository.name()?);
    let fork = repository.fork.as_deref().map(full_name).transpose()?;
    let fork = fork.map(split);
    let label = fork.map(|(owner, _)| format!("{owner}:{head}"));
    let action = PullAction::Create {
        head: label.as_deref().unwrap_or(head),
        head_repo: fork
            .filter(|(other, _)| other.eq_ignore_ascii_case(owner))
            .map(|(_, name)| name),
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
        Ok(None) if status(&error) == Some(422) => {
            let mut text = format!(
                "GitHub refused it. Check that {} exists on GitHub and that {head} has commits it does not.",
                fields.base
            );
            if repository.fork.is_some() {
                let (repo, fork) = (repository.name()?, full_name(repository.source())?);
                text += &format!(" It also refuses it if {fork} is not a fork of {repo}.");
            }
            Err(invalid(text))
        }
        Err(_) if !refused => Err(io::Error::other(format!(
            "{error} Ruca could not confirm whether the pull request exists. Trying again looks for it first."
        ))),
        _ => Err(error),
    }
}

#[cfg(test)]
mod tests;
