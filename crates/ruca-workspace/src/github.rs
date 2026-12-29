pub mod attachments;
pub mod badges;
pub mod checks;
pub use checks::merge_queue;
mod instance;
mod stack_api;
pub(crate) use stack_api::ReviewStackApi;
pub mod issues;
mod limit;
pub mod lookup;
pub mod manage;
pub(crate) mod merged;
pub mod people;
pub mod preview;
pub mod projects;
pub mod pull_details;
pub mod pull_fork;
pub mod push_create;
mod remote;
pub(crate) use remote::addresses;
pub use remote::repository_name;
#[cfg(test)]
pub(crate) mod service_test;
pub mod sidebar;
pub mod timeline;
pub mod work_items;

use crate::accounts::gh_sign_in::needed;
use crate::api::read_json;
use crate::{canonical_path, git, invalid};
use reqwest::{Method, header::ACCEPT};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{self, Read},
    path::Path,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub is_draft: bool,
}

fn remote_slug(name: &str) -> Option<&str> {
    let name = name.trim_end_matches('/');
    let name = name.strip_suffix(".git").unwrap_or(name);
    full_name(name).then_some(name)
}
/// Whether `name` is `owner/name` as GitHub has them. A name can start with a dot, as `.github`.
fn full_name(name: &str) -> bool {
    name.split_once('/').is_some_and(|(owner, repo)| {
        !owner.starts_with(['.', '-'])
            && !matches!(repo, "." | "..")
            && !repo.starts_with('-')
            && [owner, repo].iter().all(|s| {
                (1..=100).contains(&s.len())
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            })
    })
}

pub fn valid_account_host(host: &str) -> bool {
    crate::api::https_authority(host).is_ok()
}

/// Resolve an explicitly selected gh hostname against the registered checkout's direct origin.
pub fn binding_repository(host: &str, remote: &str) -> io::Result<String> {
    let authority = crate::api::https_authority(host)?;
    remote::name_on(&authority, remote)
        .ok_or_else(|| invalid("The GitHub host does not match the checkout origin"))
}

fn repository_url(path: &Path) -> io::Result<String> {
    remote_repository(path, "origin")
}

/// The REST address of upstream if that is another repository than origin, and none without such a
/// remote. Contacts nobody.
pub fn upstream_url(path: &Path) -> io::Result<Option<String>> {
    let Some(address) = remote_address(path, "upstream")? else {
        return Ok(None);
    };
    let repo = repository_name(&address).ok_or_else(|| {
        invalid(format!(
            "The remote upstream is not a repository on GitHub.com{}.",
            remote::advice(&address)
        ))
    })?;
    let url = format!("https://api.github.com/repos/{repo}");
    Ok((!repository_url(path)?.eq_ignore_ascii_case(&url)).then_some(url))
}

/// The REST address of `repo`, which has to be origin or upstream here still. A pull request's
/// number is another one in another repository, so whatever is about one goes through this.
fn address_of(path: &Path, repo: &str) -> io::Result<String> {
    remote_with(path, repo)?;
    Ok(format!("https://api.github.com/repos/{repo}"))
}

/// A checkout that cannot be read is another error than one with other remotes.
fn remote_with(path: &Path, repo: &str) -> io::Result<&'static str> {
    for remote in ["origin", "upstream"] {
        let name = remote_address(path, remote)?.and_then(|address| repository_name(&address));
        if name.is_some_and(|name| name.eq_ignore_ascii_case(repo)) {
            return Ok(remote);
        }
    }
    Err(invalid(format!(
        "{repo} is neither origin nor upstream of this project now. Refresh the pull requests."
    )))
}

/// The remote of a checkout that is `repo`, without contacting GitHub or reading credentials.
pub fn remote_of(path: &Path, repo: &str) -> Option<&'static str> {
    remote_with(path, repo).ok()
}

/// Where Git finds a remote. It can hold a token, so it never goes into a message.
fn remote_address(path: &Path, remote: &str) -> io::Result<Option<String>> {
    let path = canonical_path(path)?;
    let found = git::git(&path)
        .args(["remote", "get-url", remote])
        .output()?;
    let address = String::from_utf8(found.stdout).unwrap_or_default();
    let address = address.trim_end_matches(['\r', '\n']).to_owned();
    Ok(found.status.success().then_some(address))
}

fn remote_repository(path: &Path, remote: &str) -> io::Result<String> {
    let address = remote_address(path, remote)?.unwrap_or_default();
    let repo = repository_name(&address).ok_or_else(|| {
        invalid(format!(
            "This project needs a GitHub.com {remote} remote{}",
            remote::advice(&address)
        ))
    })?;
    Ok(format!("https://api.github.com/repos/{repo}"))
}

fn repository(path: &Path) -> io::Result<String> {
    Ok(format!("{}/pulls", repository_url(path)?))
}

fn token(path: &Path) -> io::Result<Option<String>> {
    Ok(access(path)?.token)
}

fn access(path: &Path) -> io::Result<crate::accounts::Access> {
    crate::accounts::access(crate::accounts::Service::Github, path, &[])
}

fn api_request(
    client: &reqwest::blocking::Client,
    method: Method,
    url: &str,
    accept: &str,
    token: Option<&str>,
) -> reqwest::blocking::RequestBuilder {
    let request = client
        .request(method, url)
        .header(ACCEPT, accept)
        .header("X-GitHub-Api-Version", "2022-11-28");
    match token {
        Some(token) => request.bearer_auth(token),
        None => request,
    }
}

/// The status, what GitHub said about it (one line to show, empty if it said nothing), and how to
/// sign in if the request had no sign-in and one may help.
#[derive(Debug)]
pub(crate) struct HttpFailure(pub u16, pub String, pub Option<String>);
impl HttpFailure {
    /// Not on the thread that draws: this can ask the GitHub CLI.
    fn new(status: u16, said: String, token: Option<&str>) -> Self {
        let way = (token.is_none() && matches!(status, 401 | 403 | 404 | 429))
            .then(crate::accounts::gh_sign_in::way);
        if status == 401 {
            crate::accounts::gh_sign_in::refused(token);
        }
        Self(status, said, way)
    }
}
impl std::fmt::Display for HttpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GitHub returned HTTP {}. ", self.0)?;
        match (self.0, &self.2) {
            (_, Some(way)) => write!(
                f,
                "Private repositories and more than 60 requests an hour need a sign-in: {way}."
            ),
            (401, None) => f.write_str(
                "The GitHub sign-in that Ruca used is not valid or has expired. Renew it and try again.",
            ),
            (301 | 307 | 308, None) => {
                f.write_str("The repository has another name now. Give the remote its new address.")
            }
            _ => f.write_str("Check repository access and API rate limits."),
        }
    }
}
impl std::error::Error for HttpFailure {}

/// Whether another sign-in, or a first one, may solve this error of a request to GitHub.
pub fn sign_in_helps(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|cause| {
        cause.is::<crate::accounts::gh_sign_in::Needed>()
            || cause
                .downcast_ref::<HttpFailure>()
                .is_some_and(|HttpFailure(status, _, way)| *status == 401 || way.is_some())
    })
}

/// The HTTP status of a refusal by GitHub.
fn status(error: &io::Error) -> Option<u16> {
    error
        .get_ref()?
        .downcast_ref::<HttpFailure>()
        .map(|failure| failure.0)
}

/// The words of a refusal, made safe to show. None if they repeat the sign-in, as they go to
/// paired devices too.
fn said(reply: reqwest::blocking::Response, token: Option<&str>) -> String {
    let mut body = Vec::new();
    let _ = reply.take(64 * 1024).read_to_end(&mut body);
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let errors = body["errors"].as_array().into_iter().flatten();
    let errors = errors.filter_map(|error| error["message"].as_str().or(error.as_str()));
    let said = body["message"].as_str().into_iter().chain(errors);
    let said = said.map(|part| part.trim().trim_end_matches('.'));
    let said: Vec<_> = said.filter(|part| !part.is_empty()).collect();
    let said = checks::details::excerpt::clean(&said.join(". "));
    let line = said.split_whitespace().collect::<Vec<_>>().join(" ");
    if token.is_some_and(|token| line.contains(token)) {
        return String::new();
    }
    line.chars().take(300).collect()
}

fn request(
    method: Method,
    base: &str,
    suffix: &str,
    accept: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> io::Result<reqwest::blocking::Response> {
    if method != Method::GET && token.is_none() {
        return Err(needed("update this repository"));
    }
    let write = method != Method::GET
        && body
            .as_ref()
            .and_then(|v| v["query"].as_str())
            .is_none_or(|q| q.trim_start().starts_with("mutation"));
    let catalog = write.then(crate::Store::open_default).transpose()?;
    if let Some(store) = &catalog {
        store.invalidate_github_checks()?;
    }
    let client = crate::api::client()?;
    let url = format!("{base}{suffix}");
    let mut request = api_request(&client, method, &url, accept, token);
    if let Some(data) = body {
        request = request
            .header("Content-Type", "application/json")
            .body(serde_json::to_vec(&data)?);
    }
    let response = request.send();
    if let Some(store) = catalog {
        store.invalidate_github_checks()?;
    }
    let response = response.map_err(io::Error::other)?;
    if !response.status().is_success() {
        let kind = if matches!(response.status().as_u16(), 401 | 403) {
            io::ErrorKind::PermissionDenied
        } else {
            io::ErrorKind::Other
        };
        let status = response.status().as_u16();
        if matches!(status, 403 | 429) {
            limit::note(&url, token, response.headers());
        }
        return Err(io::Error::new(
            kind,
            HttpFailure::new(status, said(response, token), token),
        ));
    }
    Ok(response)
}

#[derive(Deserialize)]
struct ApiPull {
    number: u64,
    title: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    state: String,
    merged_at: Option<String>,
    head: Branch,
    base: Branch,
    /// Its place in a GitHub stack, as GitHub sent it.
    #[serde(default)]
    stack: Value,
}
#[derive(Deserialize)]
struct Branch {
    r#ref: String,
    sha: Option<String>,
    repo: Option<RepositoryName>,
}
#[derive(Deserialize)]
struct RepositoryName {
    #[serde(default)]
    full_name: String,
    #[serde(default)]
    default_branch: String,
}

/// The open pull requests, the newest 1,000 at most, and whether GitHub has more or did not say.
pub fn pulls(path: &Path) -> io::Result<(Vec<PullRequest>, bool)> {
    pulls_at(&repository(path)?, token(path)?.as_deref())
}

fn pulls_at(base: &str, token: Option<&str>) -> io::Result<(Vec<PullRequest>, bool)> {
    let (rows, end) = open_pulls(base, token);
    let more = end? == End::Cut
        && api_pulls(base, token, "?state=open&per_page=100&page=11")
            .map_or(true, |next| !next.is_empty());
    Ok((rows.into_iter().map(Into::into).collect(), more))
}

/// How a list of open pull requests ended.
#[derive(Clone, Copy, PartialEq)]
enum End {
    /// These are surely all of them.
    Whole,
    /// The last page was read, but one closed between two reads moves a row to the page read before.
    Paged,
    /// There can be more behind the last page that Ruca reads.
    Cut,
}

/// The open pull requests, and how the list ended or why the next page was not read.
fn open_pulls(base: &str, token: Option<&str>) -> (Vec<ApiPull>, io::Result<End>) {
    let mut rows: Vec<ApiPull> = Vec::new();
    // shortcut: the newest 1,000 only. `pulls` says so, and the sidebar asks for its branches.
    for page in 1..=10 {
        let query = format!("?state=open&per_page=100&page={page}");
        let read = match api_pulls(base, token, &query) {
            Ok(read) => read,
            Err(e) => return (rows, Err(e)),
        };
        let more = read.len() >= 100;
        for pull in read {
            // One opened between two reads moves a row to the next page.
            if rows.iter().all(|row| row.number != pull.number) {
                rows.push(pull);
            }
        }
        if !more {
            let end = if page == 1 { End::Whole } else { End::Paged };
            return (rows, Ok(end));
        }
    }
    (rows, Ok(End::Cut))
}

fn api_pulls(base: &str, token: Option<&str>, query: &str) -> io::Result<Vec<ApiPull>> {
    read_json(request(
        Method::GET,
        base,
        query,
        "application/vnd.github+json",
        None,
        token,
    )?)
}

impl From<ApiPull> for PullRequest {
    fn from(row: ApiPull) -> Self {
        Self {
            number: row.number,
            title: row.title,
            head_ref_name: row.head.r#ref,
            base_ref_name: row.base.r#ref,
            is_draft: row.draft,
        }
    }
}

pub fn pull_diff(path: &Path, number: u64) -> io::Result<crate::Changes> {
    if number == 0 {
        return Err(invalid("Expected a positive pull request number"));
    }
    let response = request(
        Method::GET,
        &repository(path)?,
        &format!("/{number}"),
        "application/vnd.github.diff",
        None,
        token(path)?.as_deref(),
    )?;
    let mut data = Vec::new();
    const LIMIT: usize = 256 * 1024;
    response.take(LIMIT as u64 + 1).read_to_end(&mut data)?;
    let truncated = data.len() > LIMIT;
    data.truncate(LIMIT);
    Ok(crate::Changes {
        text: String::from_utf8_lossy(&data).into_owned(),
        truncated,
    })
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReviewEvent {
    Approve,
    Comment,
    RequestChanges,
}

pub enum ReviewAction<'a> {
    List {
        comments: bool,
        page: u32,
    },
    Submit {
        event: ReviewEvent,
        commit: &'a str,
        body: &'a str,
    },
    Comment {
        commit: &'a str,
        file: &'a str,
        line: u32,
        /// The first line of several, and whether it is counted on the old side.
        start: Option<(u32, bool)>,
        left: bool,
        body: &'a str,
    },
    Reply {
        comment: u64,
        body: &'a str,
    },
}

impl ReviewAction<'_> {
    fn payload(&self, number: u64) -> io::Result<(String, Option<Value>)> {
        if number == 0 {
            return Err(invalid("Expected a positive pull request number"));
        }
        let (suffix, data) = match *self {
            Self::List { comments, page } => {
                if page == 0 {
                    return Err(invalid("Expected a positive page number"));
                }
                let kind = if comments { "comments" } else { "reviews" };
                (format!("{kind}?per_page=100&page={page}"), None)
            }
            Self::Submit {
                event,
                commit,
                body,
            } => {
                check_commit(commit)?;
                check_body(body, matches!(event, ReviewEvent::Approve))?;
                (
                    "reviews".to_owned(),
                    Some(json!({"commit_id":commit, "event":event, "body":body})),
                )
            }
            Self::Comment {
                commit,
                file,
                line,
                start,
                left,
                body,
            } => {
                check_commit(commit)?;
                check_body(body, false)?;
                if file.is_empty()
                    || file.starts_with('/')
                    || file.contains('\0')
                    || file.split('/').any(|s| matches!(s, "" | "." | ".."))
                    || line == 0
                    || start.is_some_and(|(n, old)| n == 0 || old == left && n >= line)
                {
                    return Err(invalid(
                        "Expected a relative PR file path and positive diff lines in ascending order",
                    ));
                }
                let side = |left| if left { "LEFT" } else { "RIGHT" };
                let mut data = json!({"commit_id":commit, "path":file, "line":line, "side":side(left), "body":body});
                if let Some((start, old)) = start {
                    data["start_line"] = start.into();
                    data["start_side"] = side(old).into();
                }
                ("comments".to_owned(), Some(data))
            }
            Self::Reply { comment, body } => {
                if comment == 0 {
                    return Err(invalid("Expected a positive review comment ID"));
                }
                check_body(body, false)?;
                (
                    format!("comments/{comment}/replies"),
                    Some(json!({"body":body})),
                )
            }
        };
        Ok((format!("/{number}/{suffix}"), data))
    }
}

fn check_commit(commit: &str) -> io::Result<()> {
    if commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(invalid(
            "Provide the full 40-character SHA of the reviewed commit",
        ))
    }
}

pub const MAX_REVIEW_BODY: usize = 65_536;
fn check_body(body: &str, allow_empty: bool) -> io::Result<()> {
    if (!allow_empty && body.trim().is_empty())
        || body.len() > MAX_REVIEW_BODY
        || body.contains('\0')
    {
        return Err(invalid("Invalid review body (maximum 64 KiB UTF-8)"));
    }
    Ok(())
}

pub fn review(path: &Path, number: u64, action: ReviewAction<'_>) -> io::Result<Value> {
    let (suffix, data) = action.payload(number)?;
    let method = if data.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    read_json(request(
        method,
        &repository(path)?,
        &suffix,
        "application/vnd.github+json",
        data,
        token(path)?.as_deref(),
    )?)
}

/// A GitHub pull request action on an explicitly selected repository.
pub enum PullAction<'a> {
    Show(u64),
    Create {
        /// `owner:branch` for a branch of a fork.
        head: &'a str,
        /// The name of the fork, which GitHub needs if both have the same owner.
        head_repo: Option<&'a str>,
        base: &'a str,
        title: &'a str,
        body: &'a str,
        draft: bool,
    },
    Edit {
        number: u64,
        title: Option<&'a str>,
        body: Option<&'a str>,
        open: Option<bool>,
    },
    Merge {
        number: u64,
        commit: &'a str,
        strategy: MergeStrategy,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeStrategy {
    Merge,
    Rebase,
    Squash,
}

impl PullAction<'_> {
    fn number(&self) -> Option<u64> {
        match self {
            Self::Show(n) | Self::Edit { number: n, .. } | Self::Merge { number: n, .. } => {
                Some(*n)
            }
            Self::Create { .. } => None,
        }
    }

    /// The request, or why it cannot be sent as it is. Contacts nobody.
    fn payload(&self) -> io::Result<(Method, String, Option<Value>)> {
        let number = self.number();
        if number == Some(0) {
            return Err(invalid("Expected a positive pull request number"));
        }
        let suffix = number.map(|n| format!("/{n}")).unwrap_or_default();
        let valid_title =
            |v: &str| !v.trim().is_empty() && v.len() <= 1024 && !v.chars().any(char::is_control);
        Ok(match *self {
            Self::Show(_) => (Method::GET, suffix, None),
            Self::Create {
                head,
                head_repo,
                base,
                title,
                body,
                draft,
            } => {
                if !valid_title(title)
                    || ![head, base].into_iter().all(|v| {
                        !v.is_empty() && v.len() <= 1024 && !v.chars().any(char::is_whitespace)
                    })
                {
                    return Err(invalid("Supply a title, head branch and base branch"));
                }
                check_body(body, true)?;
                let mut fields =
                    json!({"head":head,"base":base,"title":title,"body":body,"draft":draft});
                if let Some(name) = head_repo {
                    fields["head_repo"] = name.into();
                }
                (Method::POST, suffix, Some(fields))
            }
            Self::Edit {
                title, body, open, ..
            } => {
                let mut fields = json!({});
                if let Some(v) = title {
                    if !valid_title(v) {
                        return Err(invalid("Invalid pull request title"));
                    }
                    fields["title"] = v.into();
                }
                if let Some(v) = body {
                    check_body(v, true)?;
                    fields["body"] = v.into();
                }
                if let Some(v) = open {
                    fields["state"] = if v { "open" } else { "closed" }.into();
                }
                if fields.as_object().unwrap().is_empty() {
                    return Err(invalid("Supply a pull request change"));
                }
                (Method::PATCH, suffix, Some(fields))
            }
            Self::Merge {
                commit, strategy, ..
            } => {
                check_commit(commit)?;
                (
                    Method::PUT,
                    format!("{suffix}/merge"),
                    Some(json!({"sha":commit,"merge_method":strategy})),
                )
            }
        })
    }

    fn send(&self, base_url: &str, token: Option<&str>) -> io::Result<Value> {
        let number = self.number();
        let (method, suffix, body) = self.payload()?;
        let result: Value = read_json(request(
            method,
            base_url,
            &suffix,
            "application/vnd.github+json",
            body,
            token,
        )?)?;
        if matches!(self, Self::Merge { .. }) {
            if result["merged"] != true
                || result["sha"]
                    .as_str()
                    .is_none_or(|s| check_commit(s).is_err())
            {
                return Err(io::Error::other("GitHub did not confirm the merge"));
            }
        } else if result["number"]
            .as_u64()
            .is_none_or(|n| n == 0 || number.is_some_and(|expected| expected != n))
        {
            return Err(io::Error::other("Unexpected GitHub pull request response"));
        }
        Ok(result)
    }

    /// Only a merge that GitHub forbids is followed by a look at whether that is for a stack.
    fn send_or_explain(&self, base_url: &str, token: Option<&str>) -> io::Result<Value> {
        self.send(base_url, token).map_err(|error| {
            let forbidden = error
                .get_ref()
                .and_then(|cause| cause.downcast_ref())
                .is_some_and(|HttpFailure(status, ..)| *status == 403);
            match self {
                Self::Merge { number, .. } if forbidden => Self::Show(*number)
                    .send(base_url, token)
                    .and_then(|pull| {
                        check_no_stack(
                            &pull,
                            "This pull request is in a stack, which Ruca cannot merge. GitHub refused it and merged nothing. Merge it on GitHub, together with any open pull requests below it.",
                        )
                    })
                    .err()
                    .filter(|told| told.kind() == io::ErrorKind::Unsupported)
                    .unwrap_or(error),
                _ => error,
            }
        })
    }
}

/// GitHub's requests to merge one pull request, now or later, do not take one of a stack.
pub const STACK_MERGE: &str = "This pull request is in a stack, which Ruca cannot merge. Nothing was sent. Merge it on GitHub, together with any open pull requests below it.";
pub const STACK_AUTO_MERGE: &str = "This pull request is in a stack, for which only GitHub's page can enable auto-merge. Nothing was sent.";

/// Refuses it with one of the texts above. The kind of the error tells it from other refusals.
fn check_no_stack(pull: &Value, refusal: &'static str) -> io::Result<()> {
    if pull["stack"].is_object() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, refusal));
    }
    Ok(())
}

pub fn pull_action(path: &Path, action: PullAction<'_>) -> io::Result<Value> {
    action.send_or_explain(&repository(path)?, token(path)?.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_is_found_as_the_origin_or_the_upstream_of_a_checkout() {
        let dir = tempfile::tempdir().unwrap();
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "https://github.com/lee/App.git"],
            &["remote", "add", "upstream", "git@github.com:team/app.git"],
            &["remote", "add", "other", "https://github.com/other/app"],
        ] {
            git::checked(git::git(dir.path()).args(args).output().unwrap()).unwrap();
        }
        assert_eq!(remote_of(dir.path(), "Lee/app"), Some("origin"));
        assert_eq!(remote_of(dir.path(), "Team/App"), Some("upstream"));
        assert_eq!(remote_of(dir.path(), "other/app"), None);
        assert_eq!(remote_of(&dir.path().join("gone"), "lee/app"), None);
        let address = |repo| address_of(dir.path(), repo).map_err(|error| error.to_string());
        assert!(address("team/app").unwrap().ends_with("/repos/team/app"));
        // One on a disk that is away says nothing about the remotes.
        let away = address_of(&dir.path().join("gone"), "team/app").unwrap_err();
        assert_eq!(away.kind(), io::ErrorKind::NotFound);
        assert!(
            address("other/app")
                .unwrap_err()
                .starts_with("other/app is neither")
        );
    }

    #[test]
    fn upstream_counts_only_as_another_repository_on_github() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            git::checked(git::git(dir.path()).args(args).output().unwrap()).unwrap()
        };
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "git@github.com:lee/app-fork.git"]);
        assert_eq!(upstream_url(dir.path()).unwrap(), None);
        // Only this name tells what the fork is of, whatever gh was set to.
        git(&["remote", "add", "company", "https://github.com/team/app"]);
        git(&["config", "remote.company.gh-resolved", "base"]);
        assert_eq!(upstream_url(dir.path()).unwrap(), None);
        git(&[
            "remote",
            "add",
            "upstream",
            "https://github.com/Lee/App-Fork",
        ]);
        let set = |address| git(&["remote", "set-url", "upstream", address]);
        assert_eq!(upstream_url(dir.path()).unwrap(), None);
        for address in [
            "ssh://git@github.com/team/app.git",
            "git@github.com:team/app",
            "https://lee:s3cret@github.com/team/app.git/",
        ] {
            set(address);
            let url = upstream_url(dir.path()).unwrap();
            assert_eq!(
                url.as_deref(),
                Some("https://api.github.com/repos/team/app")
            );
        }
        set("https://lee:s3cret@example.invalid/team/app.git");
        let error = upstream_url(dir.path()).unwrap_err().to_string();
        assert_eq!(
            error,
            "The remote upstream is not a repository on GitHub.com."
        );
    }

    #[test]
    fn every_page_of_open_pull_requests_is_listed_once() {
        let page = |numbers: std::ops::RangeInclusive<u64>| {
            let rows: Vec<_> = numbers
                .map(|n| json!({"number": n, "title": "x", "draft": false, "head": {"ref": "a"}, "base": {"ref": "main"}}))
                .collect();
            (200, json!(rows).to_string())
        };
        let steps = vec![page(1..=100), page(100..=103)];
        let (rows, requests) = service_test::serve(steps, |origin| {
            pulls_at(&format!("{origin}/repos/acme/repo/pulls"), None)
        });
        let (rows, more) = rows.unwrap();
        let numbers: Vec<_> = rows.iter().map(|row| row.number).collect();
        assert_eq!(numbers, (1..=103).collect::<Vec<_>>());
        assert!(!more);
        assert_eq!(
            requests[1].target,
            "/repos/acme/repo/pulls?state=open&per_page=100&page=2"
        );
        // The list ends at 1,000, and says whether that was all.
        for (last, expected) in [(1000, false), (1001, true)] {
            let full = (0..10).map(|n| page(n * 100 + 1..=n * 100 + 100));
            let (rows, requests) =
                service_test::serve(full.chain([page(1001..=last)]).collect(), |origin| {
                    pulls_at(origin, None)
                });
            let (rows, more) = rows.unwrap();
            assert_eq!((rows.len(), more, requests.len()), (1000, expected, 11));
        }
        // What was read is not lost if that last question is refused.
        let refused = (0..10).map(|n| page(n * 100 + 1..=n * 100 + 100));
        let refused = refused.chain([(403, "{}".into())]).collect();
        let (rows, _) = service_test::serve(refused, |origin| pulls_at(origin, None));
        let (rows, more) = rows.unwrap();
        assert_eq!((rows.len(), more), (1000, true));
        // One that ends on the tenth page is all there is, also with a row that moved to it.
        let steps = (0..9).map(|n| page(n * 100 + 1..=n * 100 + 100));
        let steps = steps.chain([page(900..=950)]).collect();
        let (rows, requests) = service_test::serve(steps, |origin| pulls_at(origin, None));
        let (rows, more) = rows.unwrap();
        assert_eq!((rows.len(), more, requests.len()), (950, false, 10));
    }

    #[test]
    fn merge_checks_the_expected_head_and_requires_a_confirmed_merge() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };
        let commit = "3".repeat(40);
        let action = PullAction::Merge {
            number: 23,
            commit: &commit,
            strategy: MergeStrategy::Squash,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!(
            "http://{}/repos/acme/repo/pulls",
            listener.local_addr().unwrap()
        );
        let server = std::thread::spawn(move || {
            for confirmed in [true, false] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                assert_eq!(first, "PUT /repos/acme/repo/pulls/23/merge HTTP/1.1\r\n");
                let mut length = None;
                for line in (&mut reader).lines() {
                    let line = line.unwrap();
                    if line.is_empty() {
                        break;
                    }
                    let (k, v) = line.split_once(':').unwrap();
                    if k.eq_ignore_ascii_case("content-length") {
                        length = Some(v.trim().parse::<usize>().unwrap());
                    }
                }
                let mut bytes = vec![0; length.unwrap()];
                reader.read_exact(&mut bytes).unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&bytes).unwrap(),
                    json!({"sha":"3".repeat(40),"merge_method":"squash"})
                );
                let reply = json!({"merged":confirmed,"sha":"4".repeat(40)}).to_string();
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        });
        assert!(action.send(&base, None).is_err());
        assert_eq!(
            action.send(&base, Some("local-test")).unwrap()["merged"],
            true
        );
        assert!(action.send(&base, Some("local-test")).is_err());
        server.join().unwrap();
    }

    #[test]
    fn a_refusal_is_one_short_line_that_repeats_no_sign_in() {
        let said = |message: &str, more: Value| {
            let reply = json!({"message": message, "errors": more}).to_string();
            let (result, _) = service_test::serve(vec![(422, reply)], |origin| {
                request(Method::GET, origin, "/x", "*/*", None, Some("s3cret"))
            });
            let error = result.unwrap_err();
            let cause = error.get_ref().unwrap().downcast_ref();
            let HttpFailure(status, said, _) = cause.unwrap();
            assert_eq!(*status, 422);
            said.clone()
        };
        let more = json!([{"message": "Two.\r\n"}, "\u{1b}[31mThree\u{202e}", {"code": "x"}, 4]);
        assert_eq!(said("One\n\n one.", more), "One one. Two. Three");
        assert_eq!(said(&"가".repeat(5000), Value::Null), "가".repeat(300));
        assert_eq!(said("No s3\u{200b}cret here", Value::Null), "");
        assert_eq!(said("", json!(["Bearer s3cret"])), "");
        assert_eq!(said("", json!(["Only this."])), "Only this");
    }

    #[test]
    fn a_failure_that_a_sign_in_may_solve_names_it_first() {
        let read = |status, token: Option<&str>| {
            let steps = vec![(status, String::new())];
            let (result, _) = service_test::serve(steps, |origin| {
                request(Method::GET, origin, "/x", "*/*", None, token)
            });
            let error = result.unwrap_err();
            (sign_in_helps(&error), error.to_string())
        };
        for status in [401, 403, 404, 429] {
            let (helps, text) = read(status, None);
            assert!(helps && text.contains("need a sign-in: "), "{text}");
        }
        assert!(!read(500, None).0);
        // With one, only a sign-in that has expired is the reason for sure.
        let (helps, text) = read(401, Some("s3cret"));
        assert!(helps && text.contains("has expired") && !text.contains("s3cret"));
        assert!(!read(404, Some("s3cret")).0);
        // `gh` is asked for a new token after a 401 only.
        for (status, asked) in [(401, true), (404, false)] {
            let token = format!("s3cret-{status}");
            let forgotten = crate::accounts::gh_sign_in::tests::forgotten_after(&token, || {
                read(status, Some(&token));
            });
            assert_eq!(forgotten, asked);
        }
        let nobody = request(Method::POST, "http://unused", "/x", "*/*", None, None);
        let error = nobody.unwrap_err();
        assert!(sign_in_helps(&error));
        assert!(error.to_string().starts_with("Sign in to GitHub to "));
    }

    #[test]
    fn a_merge_github_forbids_for_a_stack_says_so_and_others_send_one_request() {
        let commit = "3".repeat(40);
        let merge = |replies: Vec<(u16, Value)>| {
            let steps = replies
                .into_iter()
                .map(|(status, v)| (status, v.to_string()));
            let action = PullAction::Merge {
                number: 23,
                commit: &commit,
                strategy: MergeStrategy::Merge,
            };
            let (result, requests) = service_test::serve(steps.collect(), |origin| {
                action.send_or_explain(&format!("{origin}/repos/acme/repo/pulls"), Some("test"))
            });
            let sent: Vec<_> = requests.into_iter().map(|r| r.method).collect();
            (result.map_err(|e| e.to_string()), sent)
        };
        let forbidden = json!({"message":"Merging stacked PRs via this endpoint is not supported"});
        let (stacked, sent) = merge(vec![
            (403, forbidden.clone()),
            (200, json!({"number":23,"stack":{"number":5}})),
        ]);
        let stacked = stacked.unwrap_err();
        assert!(
            stacked.starts_with("This pull request is in a stack"),
            "{stacked}"
        );
        assert!(stacked.contains("merged nothing"), "{stacked}");
        assert_eq!(sent, ["PUT", "GET"]);
        // Not in one, or it cannot be told: what GitHub answered stays.
        for look in [(200, json!({"number":23,"stack":null})), (502, json!({}))] {
            let (refused, _) = merge(vec![(403, forbidden.clone()), look]);
            assert!(refused.unwrap_err().contains("HTTP 403"));
        }
        let (refused, sent) = merge(vec![(409, json!({}))]);
        assert!(refused.unwrap_err().contains("HTTP 409"));
        assert_eq!(sent, ["PUT"]);
        let (merged, sent) = merge(vec![(200, json!({"merged":true,"sha":commit}))]);
        assert!(merged.is_ok());
        assert_eq!(sent, ["PUT"]);
    }

    #[test]
    fn inline_review_is_pinned_and_published_once_with_the_requested_range() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let commit = "a".repeat(40);
        let inline = |start| ReviewAction::Comment {
            commit: &commit,
            file: "src/한 글.rs",
            line: 8,
            start,
            left: true,
            body: "first\nsecond",
        };
        assert!(inline(Some((8, true))).payload(12).is_err());
        let (_, mixed) = inline(Some((9, false))).payload(12).unwrap();
        let mixed = mixed.unwrap();
        assert_eq!(
            (&mixed["start_line"], &mixed["start_side"]),
            (&json!(9), &json!("RIGHT"))
        );
        let (suffix, payload) = inline(Some((6, true))).payload(12).unwrap();
        assert_eq!(suffix, "/12/comments");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!(
            "http://{}/repos/local/test/pulls",
            listener.local_addr().unwrap()
        );
        let expected = json!({"path":"src/한 글.rs","commit_id":commit,"line":8,"start_line":6,"side":"LEFT","start_side":"LEFT","body":"first\nsecond"});
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut conn);
            let mut start = String::new();
            reader.read_line(&mut start).unwrap();
            assert_eq!(
                start,
                "POST /repos/local/test/pulls/12/comments HTTP/1.1\r\n"
            );
            let mut length = None;
            let mut authorized = false;
            loop {
                let mut h = String::new();
                assert!(reader.read_line(&mut h).unwrap() > 0);
                if h == "\r\n" {
                    break;
                }
                let (name, value) = h.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("content-length") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
                if name.eq_ignore_ascii_case("authorization") {
                    authorized = value.trim() == "Bearer local-test";
                }
            }
            assert!(authorized);
            let mut bytes = vec![0; length.unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
            conn.write_all(
                b"HTTP/1.1 201 Created\r\nContent-Length: 8\r\nConnection: close\r\n\r\n{\"id\":7}",
            )
            .unwrap();
        });
        assert!(
            request(
                Method::POST,
                &base,
                &suffix,
                "application/json",
                payload.clone(),
                None
            )
            .is_err()
        );
        let reply: Value = read_json(
            request(
                Method::POST,
                &base,
                &suffix,
                "application/json",
                payload,
                Some("local-test"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(reply["id"], 7);
        server.join().unwrap();
    }

    #[test]
    fn reviews_replies_and_pagination_validate_their_targets() {
        let commit = "0".repeat(40);
        assert!(
            ReviewAction::Submit {
                event: ReviewEvent::RequestChanges,
                commit: &commit,
                body: " "
            }
            .payload(2)
            .is_err()
        );
        assert_eq!(
            ReviewAction::Submit {
                event: ReviewEvent::Approve,
                commit: &commit,
                body: ""
            }
            .payload(2)
            .unwrap()
            .1
            .unwrap()["event"],
            "APPROVE"
        );
        assert_eq!(
            ReviewAction::Reply {
                comment: 42,
                body: "Fixed"
            }
            .payload(2)
            .unwrap(),
            (
                "/2/comments/42/replies".into(),
                Some(json!({"body":"Fixed"}))
            )
        );
        assert_eq!(
            ReviewAction::List {
                comments: true,
                page: 3
            }
            .payload(2)
            .unwrap(),
            ("/2/comments?per_page=100&page=3".into(), None)
        );
        assert!(
            ReviewAction::List {
                comments: false,
                page: 0
            }
            .payload(2)
            .is_err()
        );
    }
}
