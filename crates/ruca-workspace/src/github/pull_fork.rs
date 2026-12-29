//! The branch in a fork that a pull request comes from, as the place a workspace made from it is
//! pushed to and pulls from. Where that is comes only from GitHub's answer for this very pull
//! request. It is noted in Git's own settings of the branch, so Git in a terminal does the same.
use super::{full_name, pull_details::Header, read_json, remote_slug, repository_name};
use crate::{
    git,
    index::{
        activity,
        remote::{AGREED, Failure, Online, config, lines, safe_name},
    },
    invalid,
};
use reqwest::Method;
use serde_json::Value;
use std::{io, path::Path};

/// The setting of a remote that names the pull request it was made for, as `owner/name#7`.
const PULL: &str = "rucaPull";

/// Before the name of the branch that a plain `git push` sends to such a remote, until the user
/// agreed to the place in Ruca. There is no such ref, so Git refuses and shows this name.
const ASKS: &str = "refs/ruca/agree-in-ruca-first/";

const KEPT: &str = "Nothing was pushed, and your commits stay in this workspace. To publish them as a branch of origin instead, run git push origin HEAD in a terminal.";

/// Where a pull request comes from, if the user may change it there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fork {
    pull: String,
    number: u64,
    /// `owner/name`.
    name: String,
    branch: String,
    head: String,
}

/// The server to ask, and the sign-in for it.
#[cfg(not(test))]
fn server(path: &Path) -> io::Result<(String, Option<String>)> {
    Ok(("https://api.github.com".into(), super::token(path)?))
}

#[cfg(test)]
thread_local! {
    pub(crate) static SERVER: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

#[cfg(test)]
fn server(_: &Path) -> io::Result<(String, Option<String>)> {
    let server = SERVER.with_borrow(Clone::clone);
    let nowhere = || "http://127.0.0.1:1".to_owned();
    let server = Some(server)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(nowhere);
    Ok((server, Some("test".into())))
}

/// What `read` gives, which asks GitHub, until `online` is stopped.
fn ask<T: Send + 'static>(
    online: Option<&Online>,
    read: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let Some(online) = online else { return read() };
    #[cfg(test)]
    let read = {
        let server = SERVER.with_borrow(Clone::clone);
        move || {
            SERVER.set(server);
            read()
        }
    };
    online.ask(read)
}

/// The address as GitHub gives it.
fn address(name: &str, web: bool) -> String {
    let start = if web {
        "https://github.com/"
    } else {
        "git@github.com:"
    };
    format!("{start}{name}.git")
}

/// The fork and the branch there. None if the fork is gone or hidden from the user.
fn source(path: &Path, item: &Value) -> io::Result<Option<(String, String)>> {
    let repo = &item["head"]["repo"];
    if repo.is_null() {
        return Ok(None);
    }
    let odd = || invalid("GitHub named an unexpected repository or branch for this pull request.");
    let name = repo["full_name"].as_str().filter(|name| full_name(name));
    let name = name.ok_or_else(odd)?;
    let branch = item["head"]["ref"].as_str().ok_or_else(odd)?;
    if repo["clone_url"] != address(name, true) || repo["ssh_url"] != address(name, false) {
        return Err(odd());
    }
    git::check_branch(path, branch)?;
    Ok(Some((name.to_owned(), branch.to_owned())))
}

/// Why no more commits can or should go to this pull request.
fn ended(pull: &str, item: &Value) -> Option<String> {
    if item["merged_at"].is_string() || item["merged"] == true {
        Some(format!(
            "Pull request {pull} was merged, so it takes no more commits."
        ))
    } else if item["state"] != "open" {
        Some(format!("Pull request {pull} was closed."))
    } else {
        None
    }
}

fn gone(pull: &str) -> String {
    format!("The fork that pull request {pull} comes from was deleted, or you may not see it.")
}

/// Whether maintainers may change the pull request, or the fork is the user's own.
fn allowed(path: &Path, item: &Value, name: &str) -> io::Result<bool> {
    if item["maintainer_can_modify"] == true {
        return Ok(true);
    }
    let origin = super::remote_address(path, "origin")?;
    if origin
        .and_then(|origin| repository_name(&origin))
        .is_some_and(|origin| origin.eq_ignore_ascii_case(name))
    {
        return Ok(true);
    }
    let (server, token) = server(path)?;
    if token.is_none() {
        return Ok(false);
    }
    let user = super::request(
        Method::GET,
        &server,
        "/user",
        "application/vnd.github+json",
        None,
        token.as_deref(),
    )?;
    let user: Value = read_json(user)?;
    let owner = name.split('/').next().unwrap_or_default();
    Ok(user["login"]
        .as_str()
        .is_some_and(|login| login.eq_ignore_ascii_case(owner)))
}

fn not_allowed(pull: &str) -> String {
    format!(
        "Only the author can change the branch of pull request {pull}, as it does not allow edits by maintainers."
    )
}

impl Fork {
    /// Reads from GitHub's answer where the pull request comes from. None if that is no fork, and
    /// an error that says why if the user cannot push there. One of the kind `Interrupted` once
    /// `online` is stopped.
    pub fn of(path: &Path, header: &Header, online: &Online) -> io::Result<Option<Self>> {
        let (item, revision) = (&header.item, &header.revision);
        let base = item["base"]["repo"]["full_name"].as_str();
        let base = base.unwrap_or(&revision.repo);
        let pull = format!("{base}#{}", revision.number);
        let source = source(path, item)?;
        if source
            .as_ref()
            .is_some_and(|(name, _)| name.eq_ignore_ascii_case(base))
        {
            return Ok(None);
        }
        if let Some(why) = ended(&pull, item) {
            return Err(invalid(why));
        }
        let (name, branch) = source.ok_or_else(|| invalid(gone(&pull)))?;
        let (at, of, its) = (path.to_owned(), item.clone(), name.clone());
        if !ask(Some(online), move || allowed(&at, &of, &its))? {
            return Err(invalid(not_allowed(&pull)));
        }
        Ok(Some(Self {
            pull,
            number: revision.number,
            name,
            branch,
            head: revision.head.clone(),
        }))
    }

    /// Makes the fork's branch the one that `local`, just made at its commit, is pushed to and
    /// pulls from. The remote for it has this branch alone, and none that is there is changed.
    pub fn connect(&self, profile: &Path, path: &Path, local: &str) -> io::Result<()> {
        let _mutation = activity::begin_in(profile, path)?;
        git::check_branch(path, local)?;
        let start = start(path);
        let (branch, owner) = (&self.branch, self.name.split('/').next());
        let plain = |c: char| match c.is_ascii_alphanumeric() {
            true => c.to_ascii_lowercase(),
            false => '-',
        };
        let owner: String = owner.unwrap_or_default().chars().map(plain).collect();
        let owner = &owner[..owner.len().min(60)];
        for count in 1..100 {
            let mut remote = format!("pr-{}-{owner}", self.number);
            if count > 1 {
                remote += &format!("-{count}");
            }
            debug_assert!(safe_name(&remote));
            let tracking = format!("refs/remotes/{remote}/{branch}");
            let mut wanted = [
                ("url", format!("{start}{}.git", self.name)),
                ("fetch", format!("+refs/heads/{branch}:{tracking}")),
                ("push", format!("{ASKS}{local}:refs/heads/{branch}")),
                ("tagopt", "--no-tags".into()),
                // Else `git fetch --all` fails once the fork is gone.
                ("skipfetchall", "true".into()),
                (PULL, self.pull.clone()),
            ]
            .map(|(key, value)| (key.to_ascii_lowercase(), value));
            wanted.sort();
            let mut there = settings(path, &remote)?;
            // Nobody agreed for the new branch, whatever goes for the one that had its name.
            for (_, value) in there.iter_mut().filter(|(key, _)| key == "push") {
                if *value == format!("refs/heads/{local}:refs/heads/{branch}") {
                    *value = format!("{ASKS}{local}:refs/heads/{branch}");
                }
            }
            // One that an earlier workspace left can be taken again.
            if there.is_empty() || there == wanted {
                return self.write(path, local, &remote, &tracking, &wanted, there.is_empty());
            }
        }
        Err(invalid(format!(
            "There are too many remotes for pull request {}.",
            self.pull
        )))
    }

    fn write(
        &self,
        path: &Path,
        local: &str,
        remote: &str,
        tracking: &str,
        settings: &[(String, String)],
        new: bool,
    ) -> io::Result<()> {
        let of_branch = [
            ("pushRemote", remote.to_owned()),
            ("remote", remote.to_owned()),
            ("merge", format!("refs/heads/{}", self.branch)),
        ]
        .map(|(key, value)| (format!("branch.{local}.{key}"), value));
        for (key, value) in &of_branch {
            if config(path, key)?.is_some_and(|there| there != *value) {
                return Err(invalid(format!(
                    "Git has the setting {key} for a branch of this name already, which stays as it is."
                )));
            }
        }
        let run = |args: &[&str]| git::checked(git::git(path).args(args).output()?).map(drop);
        let set = |key: &str, value: &str| run(&["config", "--local", key, value]);
        let written = (|| {
            for (key, value) in settings.iter().filter(|(key, _)| new || key == "push") {
                set(&format!("remote.{remote}.{key}"), value)?;
            }
            // Not every tool that deletes a branch takes its settings away.
            let agreed = format!("branch.{local}.{AGREED}");
            if config(path, &agreed)?.is_some() {
                run(&["config", "--local", "--unset-all", &agreed])?;
            }
            // GitHub just said that the branch is there, so nothing has to be fetched for it.
            run(&["update-ref", tracking, &self.head])?;
            of_branch
                .iter()
                .try_for_each(|(key, value)| set(key, value))
        })();
        if written.is_err() {
            for (key, _) in &of_branch {
                let _ = run(&["config", "--local", "--unset-all", key]);
            }
            if new {
                let _ = run(&["update-ref", "-d", tracking]);
                let section = format!("remote.{remote}");
                let _ = run(&["config", "--local", "--remove-section", &section]);
            }
        }
        written
    }
}

/// What an address on GitHub starts with, up to the owner, in the way the user's Git pushes there.
fn start(path: &Path) -> String {
    let address = |remote| lines(path, &["remote", "get-url", "--push", "--", remote]).ok();
    let mut starts = ["origin", "upstream"].into_iter().filter_map(address);
    let start = starts.find_map(|address| start_of(&address));
    start.unwrap_or_else(|| "https://github.com/".into())
}

/// The same of one `address`. SSH keeps its host: that can be a name in the user's SSH
/// configuration, which chooses the account. A user or password for HTTPS is left out.
fn start_of(address: &str) -> Option<String> {
    repository_name(address)?;
    let (scheme, rest, end) = match address.split_once("://") {
        Some((scheme, _)) if !scheme.to_ascii_lowercase().contains("ssh") => {
            return Some("https://github.com/".into());
        }
        Some((_, rest)) => ("ssh://", rest, '/'),
        None => ("", address, ':'),
    };
    let server = rest.split(end).next()?;
    let secret = server
        .split_once('@')
        .is_some_and(|(user, _)| user.contains(':'));
    Some(match secret {
        true => "git@github.com:".into(),
        false => format!("{scheme}{server}{end}"),
    })
}

/// All that Git has for the remote, sorted.
fn settings(path: &Path, remote: &str) -> io::Result<Vec<(String, String)>> {
    let start = format!("remote.{remote}.");
    let out = git::git(path)
        .args(["config", "-z", "--get-regexp"])
        .arg(format!("^remote\\.{remote}\\."))
        .output()?;
    if out.status.code() == Some(1) {
        return Ok(vec![]);
    }
    let text = git::checked(out)?;
    let text = String::from_utf8_lossy(&text);
    let mut found: Vec<_> = text
        .split_terminator('\0')
        .map(|entry| entry.split_once('\n').unwrap_or((entry, "")))
        .map(|(key, value)| (key.strip_prefix(&start).unwrap_or(key), value))
        .map(|(key, value)| (key.to_ascii_lowercase(), value.to_owned()))
        .collect();
    found.sort();
    Ok(found)
}

/// The pull request that `remote` was made for.
pub(crate) fn pull_of(path: &Path, remote: &str) -> io::Result<Option<String>> {
    config(path, &format!("remote.{remote}.{PULL}"))
}

/// Lets a plain `git push` go to `target` on `remote`, if that was made for a pull request, now
/// that the user agreed to it for `branch`.
pub(crate) fn agreed(path: &Path, branch: &str, remote: &str, target: &str) {
    let key = format!("remote.{remote}.push");
    if matches!(config(path, &key), Ok(Some(push)) if push.starts_with(ASKS)) {
        let push = format!("refs/heads/{branch}:refs/heads/{target}");
        let _ = lines(path, &["config", "--local", "--replace-all", &key, &push]);
    }
}

/// What is no longer as it was when `remote` was made for `pull`, asked of GitHub until `online` is
/// stopped. `target` is the branch to push to, and None for a fetch.
fn changed(
    path: &Path,
    remote: &str,
    pull: &str,
    target: Option<&str>,
    online: Option<&Online>,
) -> io::Result<Option<String>> {
    let (path, remote, pull) = (path.to_owned(), remote.to_owned(), pull.to_owned());
    let target = target.map(str::to_owned);
    ask(online, move || {
        changes(&path, &remote, &pull, target.as_deref())
    })
}

fn changes(
    path: &Path,
    remote: &str,
    pull: &str,
    target: Option<&str>,
) -> io::Result<Option<String>> {
    let addresses = lines(
        path,
        &["remote", "get-url", "--push", "--all", "--", remote],
    )?;
    let plain = ["http://", "git://"].iter().any(|scheme| {
        let start = addresses.get(..scheme.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    let Some(fork) = repository_name(&addresses).filter(|_| !plain) else {
        return Ok(Some(format!(
            "The remote {remote} is not one HTTPS or SSH address on GitHub.com."
        )));
    };
    let read = pull.rsplit_once('#').and_then(|(repo, number)| {
        let number: u64 = number.parse().ok()?;
        (remote_slug(repo) == Some(repo)).then_some((repo, number))
    });
    let (repo, number) =
        read.ok_or_else(|| invalid("The remote names no pull request that GitHub could have."))?;
    let (server, token) = server(path)?;
    let base = format!("{server}/repos/{repo}");
    let item = Header::read_at(&base, number, token.as_deref())?.item;
    if let Some(why) = ended(pull, &item) {
        return Ok(Some(why));
    }
    let Some((name, branch)) = source(path, &item)? else {
        return Ok(Some(gone(pull)));
    };
    if !name.eq_ignore_ascii_case(&fork) {
        let start = start_of(&addresses).unwrap_or_default();
        return Ok(Some(format!(
            "Pull request {pull} comes from {name} now, and not from {fork}. If that is the same fork under a new name, run git remote set-url {remote} {start}{name}.git in a terminal and try again."
        )));
    }
    let Some(target) = target else {
        return Ok(None);
    };
    if branch != target {
        return Ok(Some(format!(
            "The branch of pull request {pull} is {branch}, and not {target}. Make a new workspace from the pull request to go on with it."
        )));
    }
    Ok((!allowed(path, &item, &name)?).then(|| not_allowed(pull)))
}

/// Refuses a push to `target` on `remote`, if that was made for a pull request, unless GitHub says
/// that this is still where it comes from and that the user may change it.
pub(crate) fn check(
    path: &Path,
    remote: &str,
    target: &str,
    online: Option<&Online>,
) -> io::Result<()> {
    let Some(pull) = pull_of(path, remote)? else {
        return Ok(());
    };
    match changed(path, remote, &pull, Some(target), online) {
        Ok(None) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(io::Error::new(
            error.kind(),
            "The push was stopped before it began. Nothing was pushed.",
        )),
        Ok(Some(why)) => Err(invalid(format!("{why} {KEPT}"))),
        Err(error) => Err(io::Error::new(
            error.kind(),
            format!(
                "Ruca could not ask GitHub whether pull request {pull} still takes commits, so nothing was pushed. {error}"
            ),
        )),
    }
}

/// `error` of a fetch from `remote` with what GitHub says of the pull request it was made for.
pub(crate) fn not_fetched(
    path: &Path,
    remote: &str,
    error: io::Error,
    online: Option<&Online>,
) -> io::Error {
    let missing = crate::index::remote::why(&error).is_some_and(Failure::missing);
    let pull = missing.then(|| pull_of(path, remote).ok().flatten());
    match pull
        .flatten()
        .map(|pull| changed(path, remote, &pull, None, online))
    {
        Some(Ok(Some(why))) => invalid(format!(
            "{why} Nothing was fetched, and your files and branches are as they were."
        )),
        _ => error,
    }
}

/// `error` of a push to `remote` with who may push to the pull request it was made for.
pub(crate) fn not_pushed(path: &Path, remote: &str, error: io::Error) -> io::Error {
    let refused = crate::index::remote::why(&error).is_some_and(Failure::refused);
    let Some(pull) = refused
        .then(|| pull_of(path, remote).ok().flatten())
        .flatten()
    else {
        return error;
    };
    let base = pull.split('#').next().unwrap_or_default();
    match error.downcast::<Failure>() {
        Ok(mut failure) => {
            failure.sentence += &format!(
                " GitHub takes a push to the branch of pull request {pull} only from its author and from people who may write to {base}. {KEPT}"
            );
            io::Error::other(failure)
        }
        Err(error) => error,
    }
}

#[cfg(all(test, unix))]
mod tests;
