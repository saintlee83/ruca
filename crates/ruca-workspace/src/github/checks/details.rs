//! Owner-selected GitHub check details. All authenticated requests stay at the selected API repository.
pub(crate) mod excerpt;
pub mod failed;
mod items;
mod writes;
pub use items::ItemRead;
pub use writes::{TargetKind, Write, WriteReceipt, WriteTarget};
#[cfg(test)]
mod tests;

use super::refresh::{self, Cache, Intent, Response as Validated};
use super::{
    instance::{self, Target},
    invalid, read_json, require_head,
};
use crate::github::{HttpFailure, api_request, needed};
use reqwest::header::{CACHE_CONTROL, ETAG, HeaderValue, IF_NONE_MATCH};
use reqwest::{
    Method, StatusCode, Url,
    blocking::{Client, Response},
    header::LOCATION,
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, Read},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub struct RunSelection<'a> {
    pub check_run: Option<u64>,
    pub workflow_run: Option<u64>,
    pub name: Option<&'a str>,
    pub url: Option<&'a str>,
}

pub struct Selection<'a> {
    pub number: u64,
    pub commit: Option<&'a str>,
    pub check_run: Option<u64>,
    pub workflow_run: Option<u64>,
    pub name: Option<&'a str>,
    pub url: Option<&'a str>,
}

const MAX_ID: u64 = 9_007_199_254_740_991;
const LOG_LIMIT: u64 = 64 * 1024 * 1024;
fn id(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| (1..=MAX_ID).contains(n))
}
fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}
fn deadline_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "Timed out loading GitHub check details",
    )
}
pub(super) struct Api<'a> {
    base: &'a str,
    pub(super) web: &'a str,
    blob: Option<&'a str>,
    token: Option<&'a str>,
    client: Client,
    shared: Option<(&'a Cache, Intent)>,
    list_head: std::cell::OnceCell<String>,
    reuse_for: std::cell::Cell<Duration>,
    deadline: Instant,
    /// Set once nobody waits for the answer any more.
    stop: Option<&'a AtomicBool>,
}
impl<'a> Api<'a> {
    pub(super) fn open(
        base: &'a str,
        token: Option<&'a str>,
        timeout: Duration,
    ) -> io::Result<Self> {
        Ok(Self {
            base,
            web: instance::PUBLIC,
            blob: None,
            token,
            shared: None,
            list_head: Default::default(),
            reuse_for: std::cell::Cell::new(Duration::from_secs(60)),
            client: crate::api::client()?,
            deadline: Instant::now() + timeout,
            stop: None,
        })
    }
    pub(super) fn for_target(
        target: &'a Target,
        token: Option<&'a str>,
        timeout: Duration,
    ) -> io::Result<Self> {
        Ok(Self {
            web: &target.web,
            blob: target.blob.as_deref(),
            ..Self::open(&target.base, token, timeout)?
        })
    }
    pub(super) fn slug(&self) -> io::Result<&str> {
        self.base
            .rsplit_once("/repos/")
            .map(|r| r.1)
            .ok_or_else(|| invalid("Invalid GitHub repository URL"))
    }

    pub(super) fn remaining(&self) -> io::Result<Duration> {
        if self.stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
            return Err(io::Error::other("Reading from GitHub was cancelled"));
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(deadline_error)
    }
    fn response(&self, path: &str) -> io::Result<Response> {
        self.conditional(path, None)
    }
    fn conditional(&self, path: &str, validator: Option<&HeaderValue>) -> io::Result<Response> {
        let request = api_request(
            &self.client,
            Method::GET,
            &format!("{}{path}", self.base),
            "application/vnd.github+json",
            self.token,
        );
        let request = if let Some(tag) = validator {
            request.header(IF_NONE_MATCH, tag)
        } else {
            request
        };
        let response = request
            .timeout(self.remaining()?.min(Duration::from_secs(30)))
            .send()
            .map_err(|e| {
                if e.is_timeout() {
                    deadline_error()
                } else {
                    io::Error::other("Could not read GitHub check details")
                }
            })?;
        if response.status() == StatusCode::UNAUTHORIZED {
            crate::accounts::gh_sign_in::refused(self.token);
        }
        if self.shared.is_some() {
            self.reuse_for
                .set(self.reuse_for.get().min(timer_lifetime(&response)));
        }
        Ok(response)
    }
    /// `json_response`, which says how to sign in where GitHub refuses a reader without one.
    fn reply(&self, response: Response) -> io::Result<Value> {
        let status = response.status();
        if self.token.is_none() && !status.is_success() {
            let failure = HttpFailure::new(status.as_u16(), String::new(), None);
            return Err(io::Error::other(failure));
        }
        json_response(response)
    }
    pub(super) fn json(&self, path: &str) -> io::Result<Value> {
        let (Some((cache, intent)), Some(scope)) = (self.shared, self.list_head.get()) else {
            return self.reply(self.response(path)?);
        };
        let body = cache.read(
            refresh::fingerprint(self.token, self.base, self.blob),
            format!("{scope}:{path}"),
            intent,
            self.deadline,
            |old| {
                let response = self.conditional(path, old)?;
                if response.status() == StatusCode::NOT_MODIFIED {
                    return not_modified(&response, old);
                }
                let tag = validator(&response);
                Ok(Validated::Body(
                    serde_json::to_vec(&self.reply(response)?)?,
                    tag,
                ))
            },
        )?;
        Ok(serde_json::from_slice(&body)?)
    }
    pub(super) fn set_list_head(&self, number: u64, sha: &str) {
        let _ = self.list_head.set(format!("{number}:{sha}"));
    }
    pub(super) fn require_account(&self) -> io::Result<&str> {
        self.token.ok_or_else(|| needed("load or change this"))
    }
    pub(super) fn queue_query(&self, variables: Value) -> io::Result<Value> {
        let graph = crate::github::manage::graph_url(self.base)?;
        let reply = api_request(&self.client, Method::POST, &graph, "application/vnd.github+json", Some(self.require_account()?))
            .json(&json!({"operationName":"RucaMergeQueue","query":super::merge_queue::QUERY,"variables":variables}))
            .timeout(self.remaining()?).send().map_err(|error| if error.is_timeout(){deadline_error()}else{io::Error::other("Could not read GitHub merge queue")})?;
        crate::github::manage::graph_data(json_response(reply)?)
    }
    pub(super) fn head(&self, number: u64) -> io::Result<String> {
        let pr = self.reply(self.response(&format!("/pulls/{number}"))?)?;
        if id(&pr["number"]) != Some(number) {
            return Err(invalid("GitHub returned a different pull request"));
        }
        let sha = text(&pr["head"]["sha"])
            .ok_or_else(|| invalid("GitHub returned no pull request head"))?;
        require_head(sha)?;
        Ok(sha.to_ascii_lowercase())
    }
    /// What `part` takes of a job's log, whose lines still have their times.
    fn log(
        &self,
        job: u64,
        completed: Option<&str>,
        head: &str,
        part: &dyn Fn(&str) -> String,
    ) -> io::Result<String> {
        let path = format!("/actions/jobs/{job}/logs");
        let scope = completed
            .filter(|t| t.parse::<jiff::Timestamp>().is_ok())
            .map(|t| format!("log:{job}:{head}:{t}"));
        let cache = self.shared.map(|s| s.0).zip(scope.as_deref());
        let fetch = |tag: Option<&HeaderValue>| {
            let response = self.conditional(&path, tag)?;
            if matches!(
                response.status(),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            ) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "GitHub refused access to this job log",
                ));
            }
            if response.status() != StatusCode::FOUND {
                return log_body(response, tag, part);
            }
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| signed_url(self.web, self.blob, v))
                .ok_or_else(|| invalid("Unsupported GitHub log download location"))?;
            // Always obtain a newly authorized location. Its query is a credential and stays out of the cache.
            if let Some((cache, key)) = cache {
                let object = format!(
                    "{}{}",
                    location.origin().ascii_serialization(),
                    location.path()
                );
                let resource = format!(
                    "{key}:{:x}",
                    <sha2::Sha256 as sha2::Digest>::digest(object.as_bytes())
                );
                let body = cache.read(
                    refresh::fingerprint(self.token, self.base, self.blob),
                    resource,
                    Intent::CompletedLog,
                    self.deadline,
                    |old| {
                        log_body(
                            fetch_signed_log_conditional(
                                &self.client,
                                location,
                                self.remaining()?,
                                old,
                            )?,
                            old,
                            part,
                        )
                    },
                )?;
                return Ok(Validated::Body(body.to_vec(), None));
            }
            log_body(
                fetch_signed_log(&self.client, location, self.remaining()?)?,
                None,
                part,
            )
        };
        let bytes = if let Some((cache, key)) = cache {
            cache.read(
                refresh::fingerprint(self.token, self.base, self.blob),
                key.to_owned(),
                Intent::LogAuthorization,
                self.deadline,
                fetch,
            )?
        } else {
            match fetch(None)? {
                Validated::Body(bytes, _) => bytes.into(),
                Validated::Unchanged | Validated::ForgetAfterUse => {
                    return Err(invalid("Unexpected log HTTP 304"));
                }
            }
        };
        String::from_utf8(bytes.to_vec()).map_err(|_| invalid("Invalid job log excerpt"))
    }
}
fn timer_lifetime(response: &Response) -> Duration {
    if no_store(response) || !response.status().is_success() {
        return Duration::ZERO;
    }
    let mut seconds = 60_u64;
    for raw in response.headers().get_all(CACHE_CONTROL) {
        let Ok(value) = raw.to_str() else {
            return Duration::ZERO;
        };
        for token in value.split(',').map(str::trim) {
            let (key, value) = token.split_once('=').unwrap_or((token, ""));
            if key.eq_ignore_ascii_case("no-cache") || key.eq_ignore_ascii_case("must-revalidate") {
                return Duration::ZERO;
            }
            if key.eq_ignore_ascii_case("max-age") {
                seconds = seconds.min(value.trim_matches('"').parse().unwrap_or(0));
            }
        }
    }
    let age = response.headers().get(reqwest::header::AGE).map_or(0, |v| {
        v.to_str()
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(u64::MAX)
    });
    Duration::from_secs(seconds.saturating_sub(age))
}
fn no_store(response: &Response) -> bool {
    response
        .headers()
        .get_all(CACHE_CONTROL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|s| {
            s.split(',')
                .any(|k| k.trim().eq_ignore_ascii_case("no-store"))
        })
        || response
            .headers()
            .get_all(reqwest::header::VARY)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|s| s.split(',').any(|v| v.trim() == "*"))
}
fn validator(response: &Response) -> Option<HeaderValue> {
    if no_store(response) {
        return None;
    }
    response
        .headers()
        .get(ETAG)
        .filter(|v| {
            v.as_bytes().len() <= 512
                && v.to_str().is_ok_and(|tag| {
                    let tag = tag.strip_prefix("W/").unwrap_or(tag);
                    tag.len() >= 2
                        && tag.starts_with('"')
                        && tag.ends_with('"')
                        && !tag[1..tag.len() - 1].contains('"')
                })
        })
        .cloned()
}
fn not_modified(response: &Response, requested: Option<&HeaderValue>) -> io::Result<Validated> {
    let expected =
        requested.ok_or_else(|| invalid("Unexpected HTTP 304 without a request validator"))?;
    if let Some(received) = response.headers().get(ETAG)
        && received
            .as_bytes()
            .strip_prefix(b"W/")
            .unwrap_or(received.as_bytes())
            != expected
                .as_bytes()
                .strip_prefix(b"W/")
                .unwrap_or(expected.as_bytes())
    {
        return Err(invalid(
            "GitHub returned a different ETag during validation",
        ));
    }
    Ok(if no_store(response) {
        Validated::ForgetAfterUse
    } else {
        Validated::Unchanged
    })
}
fn log_body(
    response: Response,
    tag: Option<&HeaderValue>,
    part: &dyn Fn(&str) -> String,
) -> io::Result<Validated> {
    if response.status() == StatusCode::NOT_MODIFIED {
        return not_modified(&response, tag);
    }
    if response.status() == StatusCode::GONE {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The GitHub job log has expired",
        ));
    }
    if response.status() == StatusCode::NOT_FOUND {
        return Err(invalid("GitHub has no log of this job"));
    }
    if !response.status().is_success() || response.content_length().is_some_and(|n| n > LOG_LIMIT) {
        return Err(invalid("GitHub job log is unavailable or too large"));
    }
    let tag = validator(&response);
    let mut bytes = Vec::new();
    response
        .take(LOG_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| io::Error::other("Could not read GitHub job log"))?;
    if bytes.len() as u64 > LOG_LIMIT {
        return Err(invalid("GitHub job log exceeds 64 MiB"));
    }
    Ok(Validated::Body(
        part(&String::from_utf8_lossy(&bytes)).into_bytes(),
        tag,
    ))
}
fn json_response(response: Response) -> io::Result<Value> {
    if response.status() == StatusCode::FORBIDDEN {
        let body: Value = read_json(response)?;
        let denied = text(&body["message"]).is_some_and(|m| {
            m.to_ascii_lowercase()
                .contains("resource not accessible by personal access token")
        });
        return Err(io::Error::new(
            if denied {
                io::ErrorKind::PermissionDenied
            } else {
                io::ErrorKind::Other
            },
            "GitHub refused this API read",
        ));
    }
    if !response.status().is_success() {
        return Err(io::Error::other(format!(
            "GitHub returned HTTP {}",
            response.status().as_u16()
        )));
    }
    read_json(response)
}
fn signed_url(web: &str, blob: Option<&str>, raw: &str) -> Option<Url> {
    if raw.bytes().any(|b| b.is_ascii_control() || b == b'\\') {
        return None;
    }
    let url = if web != instance::PUBLIC && raw.starts_with('/') && !raw.starts_with("//") {
        Url::parse(web).ok()?.join(raw).ok()?
    } else {
        Url::parse(raw).ok()?
    };
    let host = url.host_str()?;
    let origin = url.origin().ascii_serialization();
    let allowed = if web == instance::PUBLIC {
        url.port_or_known_default() == Some(443)
            && (host.ends_with(".actions.githubusercontent.com")
                || host.ends_with(".blob.core.windows.net"))
    } else {
        origin == web || blob == Some(origin.as_str())
    };
    (allowed
        && url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then_some(url)
}
fn fetch_signed_log(client: &Client, url: Url, timeout: Duration) -> io::Result<Response> {
    fetch_signed_log_conditional(client, url, timeout, None)
}
fn fetch_signed_log_conditional(
    client: &Client,
    url: Url,
    timeout: Duration,
    tag: Option<&HeaderValue>,
) -> io::Result<Response> {
    let request = client.get(url);
    let request = if let Some(tag) = tag {
        request.header(IF_NONE_MATCH, tag)
    } else {
        request
    };
    request
        .timeout(timeout)
        .send()
        .map_err(|_| io::Error::other("Could not download the signed GitHub job log"))
}
pub fn read(path: &Path, selection: Selection<'_>) -> io::Result<Value> {
    read_from(path, "origin", selection)
}
/// [`read`] for a pull request of the repository that `remote` is.
pub fn read_from(path: &Path, remote: &str, selection: Selection<'_>) -> io::Result<Value> {
    let selected = Target::for_remote(path, remote)?;
    let token = selected.token.as_deref();
    let api = Api::for_target(&selected.target, token, Duration::from_secs(25))?;
    read_at(&api, selection)
}
fn check_head(row: &Value, sha: &str) -> io::Result<()> {
    if !text(&row["head_sha"]).is_some_and(|s| s.eq_ignore_ascii_case(sha)) {
        return Err(invalid("GitHub returned data for a different head commit"));
    }
    Ok(())
}
fn ready_at(api: &Api<'_>, run: u64) -> io::Result<(Value, bool)> {
    let response = api.response(&format!("/check-runs/{run}"))?;
    if response.status() == StatusCode::FORBIDDEN {
        let body: Value = read_json(response)?;
        if text(&body["message"]).is_some_and(|m| {
            m.to_ascii_lowercase()
                .contains("resource not accessible by personal access token")
        }) {
            return Ok((api.json(&format!("/actions/jobs/{run}"))?, true));
        }
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "GitHub refused access to the selected check run",
        ));
    }
    Ok((json_response(response)?, false))
}
pub(super) fn actions_run_url(web: &str, repo: &str, raw: &str) -> Option<u64> {
    let u = Url::parse(raw).ok()?;
    if u.origin().ascii_serialization() != web || !u.username().is_empty() || u.password().is_some()
    {
        return None;
    }
    let mut p = u.path_segments()?;
    if !format!("{}/{}", p.next()?, p.next()?).eq_ignore_ascii_case(repo)
        || p.next() != Some("actions")
        || p.next() != Some("runs")
    {
        return None;
    }
    p.next()?.parse().ok().filter(|n| (1..=MAX_ID).contains(n))
}
fn read_at(api: &Api<'_>, s: Selection<'_>) -> io::Result<Value> {
    if s.number == 0
        || s.number > MAX_ID
        || s.check_run.is_none() && s.workflow_run.is_none()
        || [s.check_run, s.workflow_run]
            .into_iter()
            .flatten()
            .any(|v| !(1..=MAX_ID).contains(&v))
    {
        return Err(invalid(
            "Select a positive PR number and a check-run or workflow-run ID",
        ));
    }
    if let Some(commit) = s.commit {
        require_head(commit)?
    }
    let sha = api.head(s.number)?;
    if s.commit.is_some_and(|v| !v.eq_ignore_ascii_case(&sha)) {
        return Err(invalid("The pull request head changed"));
    }
    let row = run_details(
        api,
        RunSelection {
            check_run: s.check_run,
            workflow_run: s.workflow_run,
            name: s.name,
            url: s.url,
        },
        Some(sha.clone()),
    )?;
    if api.head(s.number)? != sha {
        return Err(invalid(
            "The pull request head changed during check inspection",
        ));
    }
    api.remaining()?;
    Ok(row)
}

/// A paired grant binds the registered primary checkout, repository slug and account reference.
/// Only the caller's fixed numeric run IDs enter API paths; no Git subprocess is used to select the destination.
#[derive(PartialEq, Eq)]
pub struct RuntimeBinding {
    target: Target,
    account: Option<(String, instance::Credential)>,
}
impl RuntimeBinding {
    pub fn pin(
        store: &crate::Store,
        project: &crate::Project,
        raw_origin: &str,
    ) -> io::Result<Self> {
        let account = crate::accounts::github_primary_binding(store, project)?;
        let target = Target::from_origin(raw_origin, account.as_ref().map(|(_, refs)| refs))?;
        Ok(Self {
            target,
            account: account.map(|(name, refs)| (name, instance::Credential::from_refs(&refs))),
        })
    }
    pub fn slug(&self) -> &str {
        &self.target.slug
    }
    pub fn matches_host(&self, host: &str) -> bool {
        crate::api::https_authority(host)
            .is_ok_and(|url| url.origin().ascii_serialization() == self.target.web)
    }
    fn with_api<T>(
        &self,
        shared: Option<(&Cache, Intent)>,
        read: impl FnOnce(&Api<'_>) -> io::Result<T>,
    ) -> io::Result<T> {
        let token = instance::token(self.account.as_ref().map(|(_, key)| key))?;
        let mut api = Api::for_target(&self.target, token.as_deref(), Duration::from_secs(25))?;
        api.shared = shared;
        let result = read(&api)?;
        if instance::token(self.account.as_ref().map(|(_, key)| key))? != token {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "GitHub credentials changed during the read",
            ));
        }
        Ok(result)
    }
    pub fn read(&self, s: RunSelection<'_>) -> io::Result<Value> {
        self.with_api(None, |api| run_details(api, s, None))
    }
    pub fn field_options(
        &self,
        selection: crate::github::lookup::field_options::FieldOptions<'_>,
        still_selected: impl Fn() -> bool,
    ) -> io::Result<Value> {
        self.with_api(None, |api| {
            selection.list_at(api.base, api.token, || {
                still_selected()
                    && instance::token(self.account.as_ref().map(|(_, key)| key))
                        .is_ok_and(|now| now.as_deref() == api.token)
            })
        })
    }
    pub fn project_host(&self) -> &str {
        self.target
            .web
            .strip_prefix("https://")
            .expect("validated HTTPS origin")
    }
    pub fn has_project_account(&self) -> bool {
        self.account.is_some()
    }
    fn verify_project_account(&self, token: Option<&str>, active: bool) -> io::Result<()> {
        if active && instance::token(self.account.as_ref().map(|(_, key)| key))?.as_deref() == token
        {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "GitHub account or project sharing changed",
            ))
        }
    }
    pub fn project_picker_viewer(&self) -> io::Result<crate::github::projects::discovery::Viewer> {
        self.with_api(None, |api| {
            crate::github::projects::discovery::pin(api.base, self.project_host(), api.token)
        })
    }
    pub fn discover_projects(
        &self,
        viewer: &crate::github::projects::discovery::Viewer,
        active: impl Fn() -> bool,
    ) -> io::Result<Value> {
        self.with_api(None, |api| {
            crate::github::projects::discovery::list_at(
                api.base,
                self.project_host(),
                api.token,
                Some(viewer),
                || self.verify_project_account(api.token, active()),
            )
        })
    }
    pub fn project_view_identity(
        &self,
        request: &crate::github::projects::views::Request,
    ) -> io::Result<crate::github::projects::views::Identity> {
        self.with_api(None, |api| {
            crate::github::projects::views::pin(api.base, api.token, request)
        })
    }
    pub fn project_field_identity(
        &self,
        request: &crate::github::projects::views::Request,
    ) -> io::Result<crate::github::projects::views::Identity> {
        self.with_api(None, |api| {
            crate::github::projects::views::fields::pin(api.base, api.token, request)
        })
    }
    pub fn edit_project_field(
        &self,
        request: &crate::github::projects::views::Request,
        identity: &crate::github::projects::views::Identity,
        item: &str,
        field: &str,
        value: Option<&crate::github::projects::FieldValue>,
        active: impl Fn() -> bool,
    ) -> io::Result<Value> {
        use crate::github::projects::views::fields::Edit;
        self.with_api(None, |api| {
            Edit { item, field, value }.apply(api.base, api.token, request, identity, || {
                self.verify_project_account(api.token, active())
            })
        })
    }
    pub fn project_view_read(
        &self,
        request: &crate::github::projects::views::Request,
        identity: &crate::github::projects::views::Identity,
        table: Option<&crate::github::projects::views::table::Selector>,
        active: impl Fn() -> bool,
    ) -> io::Result<Value> {
        use crate::github::projects::views;
        self.with_api(None, |api| {
            let verify = || self.verify_project_account(api.token, active());
            match table {
                Some(s) => {
                    views::table::read_at(api.base, api.token, request, Some(identity), s, verify)
                }
                None => views::read_at(api.base, api.token, request, Some(identity), verify),
            }
        })
    }
    pub fn issue_type_authority(
        &self,
    ) -> io::Result<crate::github::projects::issue_types::Authority> {
        self.with_api(None, |api| {
            crate::github::projects::issue_types::Authority::pin(api.base, api.slug()?, api.token)
        })
    }
    pub fn update_issue_type(
        &self,
        grant: &crate::github::projects::issue_types::Authority,
        number: u32,
        kind: Option<&str>,
        still_selected: impl Fn() -> bool,
    ) -> io::Result<Value> {
        self.with_api(None, |api| {
            let until = std::time::Instant::now() + Duration::from_secs(60);
            crate::github::projects::issue_types::update_shared(
                api.base,
                api.slug()?,
                api.token,
                number,
                kind,
                Some(grant),
                || {
                    if !still_selected()
                        || instance::token(self.account.as_ref().map(|(_, key)| key))?.as_deref()
                            != api.token
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "GitHub sharing or credentials changed",
                        ));
                    }
                    if std::time::Instant::now() >= until {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    Ok(())
                },
            )
        })
    }
    pub fn issue_types(&self) -> io::Result<Value> {
        self.with_api(None, |api| {
            crate::github::projects::issue_types::list_at(api.base, api.slug()?, api.token)
        })
    }
    pub fn merge_queue(&self, number: u64, head: Option<&str>) -> io::Result<Value> {
        self.with_api(None, |api| super::merge_queue::read_at(api, number, head))
    }
    pub fn read_shared(&self, s: RunSelection<'_>, cache: &Cache) -> io::Result<Value> {
        self.with_api(Some((cache, Intent::CompletedLog)), |api| {
            run_details(api, s, None)
        })
    }
    pub fn poll(
        &self,
        number: u64,
        head: Option<&str>,
        cache: &Cache,
        intent: Intent,
        policy: refresh::Policy,
    ) -> io::Result<Value> {
        // A missed bounded timer samples all response policies. A 304 can omit a
        // previous restrictive Cache-Control header, so only full responses seed reuse.
        let page_intent = match intent {
            Intent::Timed(_) if policy.reuse_seconds > 0 => Intent::Ordinary,
            other => other,
        };
        self.with_api(Some((cache, page_intent)), |api| {
            cache.polls.read(
                super::polling::Request {
                    credential: refresh::fingerprint(api.token, api.base, api.blob),
                    number,
                    head,
                    intent,
                    policy,
                    deadline: api.deadline,
                },
                || {
                    let report = super::observe_with(api, number, head, super::View::Paired)?;
                    Ok((
                        report.head_sha.clone(),
                        report.runtime(api.web, api.slug()?),
                        api.reuse_for.get(),
                    ))
                },
            )
        })
    }
    pub fn list(&self, number: u64, head: Option<&str>) -> io::Result<Value> {
        self.list_shared(number, head, None)
    }
    pub fn list_shared(
        &self,
        number: u64,
        head: Option<&str>,
        shared: Option<(&Cache, Intent)>,
    ) -> io::Result<Value> {
        self.with_api(shared, |api| {
            Ok(super::observe_with(api, number, head, super::View::Paired)?
                .runtime(api.web, api.slug()?))
        })
    }
}
fn bind_head(row: &Value, sha: &mut Option<String>) -> io::Result<()> {
    let value = text(&row["head_sha"]).ok_or_else(|| invalid("GitHub returned no check head"))?;
    require_head(value)?;
    if let Some(pinned) = sha {
        check_head(row, pinned)
    } else {
        *sha = Some(value.to_ascii_lowercase());
        Ok(())
    }
}
fn run_details(api: &Api<'_>, s: RunSelection<'_>, mut sha: Option<String>) -> io::Result<Value> {
    if [s.check_run, s.workflow_run]
        .into_iter()
        .flatten()
        .any(|v| !(1..=MAX_ID).contains(&v))
    {
        return Err(invalid("Invalid GitHub check or workflow ID"));
    }
    let repo = api
        .base
        .rsplit_once("/repos/")
        .ok_or_else(|| invalid("Invalid GitHub repository URL"))?
        .1;
    let mut check = Value::Null;
    let mut annotations = Vec::new();
    let mut inferred = None;
    let mut suite = None;
    if let Some(check_id) = s.check_run {
        let (metadata, job) = ready_at(api, check_id)?;
        check = metadata;
        if id(&check["id"]) != Some(check_id) {
            return Err(invalid("GitHub returned a different check run"));
        }
        bind_head(&check, &mut sha)?;
        suite = id(&check["check_suite"]["id"]);
        inferred = if job {
            id(&check["run_id"])
        } else {
            id(&check["check_suite"]["workflow_run"]["id"])
        };
        if inferred.is_none() && text(&check["app"]["slug"]) == Some("github-actions") {
            inferred = text(&check["details_url"]).and_then(|u| actions_run_url(api.web, repo, u));
        }
        if !job
            && (check["status"] != "completed"
                || check["output"]["annotations_count"].as_u64() != Some(0))
            && let Ok(rows) = api.json(&format!("/check-runs/{check_id}/annotations?per_page=20"))
            && let Some(rows) = rows.as_array()
        {
            annotations=rows.iter().filter(|v|v.is_object()).take(20).map(|v|json!({
                "path":text(&v["path"]),"startLine":v["start_line"].as_i64(),"endLine":v["end_line"].as_i64(),"annotationLevel":text(&v["annotation_level"]),"title":text(&v["title"]),"message":text(&v["message"]).unwrap_or(""),"rawDetails":text(&v["raw_details"])
            })).collect();
        }
    }
    let mut jobs = Vec::new();
    if let Some(run) = s.workflow_run.or(inferred) {
        if inferred.is_some_and(|r| r != run) {
            return Err(invalid("Workflow does not match the selected check run"));
        }
        // A forbidden/inaccessible optional jobs section is empty. Never attach a mismatched run.
        let verified = api.json(&format!("/actions/runs/{run}"));
        if s.workflow_run.is_some() && verified.is_err() {
            return Err(invalid("Could not verify the selected workflow run"));
        }
        if let Ok(workflow) = verified {
            if id(&workflow["id"]) != Some(run)
                || !text(&workflow["repository"]["full_name"])
                    .is_some_and(|r| r.eq_ignore_ascii_case(repo))
            {
                return Err(invalid(
                    "GitHub returned a different workflow or repository",
                ));
            }
            bind_head(&workflow, &mut sha)?;
            if s.check_run.is_some()
                && match suite {
                    Some(suite) => id(&workflow["check_suite_id"]) != Some(suite),
                    None => inferred != Some(run),
                }
            {
                return Err(invalid("Workflow does not belong to the selected check"));
            }
            if let Ok(page) = jobs_page(api, run, s.check_run, s.name) {
                jobs = workflow_jobs(
                    api,
                    &page,
                    run,
                    sha.as_deref()
                        .ok_or_else(|| invalid("Missing workflow head"))?,
                    s.name,
                )?;
            }
        }
    }
    api.remaining()?;
    let output = &check["output"];
    Ok(
        json!({"name":text(&check["name"]).or(s.name).unwrap_or("Check"),"status":text(&check["status"]),"conclusion":text(&check["conclusion"]),
        "url":text(&check["html_url"]).or(s.url),"detailsUrl":text(&check["details_url"]).or(s.url),"startedAt":text(&check["started_at"]),
        "completedAt":text(&check["completed_at"]),"title":text(&output["title"]),"summary":text(&output["summary"]),"text":text(&output["text"]),"annotations":annotations,"jobs":jobs}),
    )
}
/// The page of the run's jobs with the selected one. If none has it, as after a re-run, it is the
/// first with a job of its name, or else the first. GitHub gives a job the ID of its check run,
/// which tells jobs of one name apart.
fn jobs_page(api: &Api<'_>, run: u64, check: Option<u64>, name: Option<&str>) -> io::Result<Value> {
    // shortcut: a job after the first 1,000 is not found, read on if a run of that size turns up.
    const PAGES: usize = 10;
    let name = name.filter(|name| !name.is_empty());
    let mut best = Value::Null;
    let mut named = false;
    for page in 1..=PAGES {
        let more = if page > 1 {
            format!("&page={page}")
        } else {
            String::new()
        };
        let found = api.json(&format!("/actions/runs/{run}/jobs?per_page=100{more}"))?;
        let rows = found["jobs"].as_array().map_or(&[][..], Vec::as_slice);
        if let Some(row) = check.and_then(|check| rows.iter().find(|r| id(&r["id"]) == Some(check)))
        {
            return Ok(json!({"jobs":[row]}));
        }
        let more = rows.len() >= 100;
        let here = name.is_some_and(|name| rows.iter().any(|r| text(&r["name"]) == Some(name)));
        if best.is_null() || here && !named {
            best = found;
        }
        named |= here;
        // Without time for what follows, the whole check would not show.
        if !more
            || check.is_none() && (named || name.is_none())
            || api.remaining()? < Duration::from_secs(10)
        {
            break;
        }
    }
    Ok(best)
}
fn workflow_jobs(
    api: &Api<'_>,
    page: &Value,
    run: u64,
    sha: &str,
    name: Option<&str>,
) -> io::Result<Vec<Value>> {
    let Some(rows) = page["jobs"].as_array() else {
        return Ok(Vec::new());
    };
    if rows.len() > 100 {
        return Err(invalid("Unexpected GitHub jobs page length"));
    }
    let exact = name.filter(|n| !n.is_empty() && rows.iter().any(|r| text(&r["name"]) == Some(*n)));
    let mut seen = HashSet::new();
    let mut logs = 0;
    let mut jobs = Vec::new();
    for row in rows
        .iter()
        .filter(|r| exact.is_none() || text(&r["name"]) == exact)
    {
        let job = id(&row["id"]).ok_or_else(|| invalid("Invalid GitHub workflow job ID"))?;
        if !seen.insert(job) || id(&row["run_id"]) != Some(run) {
            return Err(invalid(
                "GitHub returned duplicate or unrelated workflow jobs",
            ));
        }
        check_head(row, sha)?;
        let steps=row["steps"].as_array().into_iter().flatten().filter(|s|s.is_object()).map(|s|json!({"name":text(&s["name"]).unwrap_or("Unnamed step"),"status":text(&s["status"]),"conclusion":text(&s["conclusion"]),"startedAt":text(&s["started_at"]),"completedAt":text(&s["completed_at"])})).collect::<Vec<_>>();
        let failure = matches!(
            text(&row["conclusion"]).or(text(&row["status"])),
            Some(
                "failure"
                    | "failed"
                    | "action_required"
                    | "cancelled"
                    | "stale"
                    | "startup_failure"
                    | "timed_out"
            )
        );
        let mut problem = None;
        let (state, tail) = if failure && logs < 5 {
            logs += 1;
            match api.log(
                job,
                (row["status"] == "completed")
                    .then(|| text(&row["completed_at"]))
                    .flatten(),
                sha,
                &excerpt::tail,
            ) {
                Ok(s) if s.is_empty() => ("empty", None),
                Ok(s) => ("available", Some(s)),
                Err(error) => {
                    problem = match error.kind() {
                        io::ErrorKind::NotFound => Some("expired"),
                        io::ErrorKind::PermissionDenied => Some("denied"),
                        _ => None,
                    };
                    ("error", None)
                }
            }
        } else {
            ("not_requested", None)
        };
        let mut entry = json!({"id":job,"name":text(&row["name"]).unwrap_or("Unnamed job"),"status":text(&row["status"]),"conclusion":text(&row["conclusion"]),"startedAt":text(&row["started_at"]),"completedAt":text(&row["completed_at"]),"url":text(&row["html_url"]),"steps":steps,"logState":state,"logTail":tail});
        if let Some(problem) = problem {
            entry["logError"] = problem.into();
        }
        jobs.push(entry);
    }
    Ok(jobs)
}
