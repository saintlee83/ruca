//! Scoped reads and issue writes for the host-selected Jira Cloud or Data Center site.
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use orca_workspace::jira::{Jira, stream::Payload};
use reqwest::{Client, Request};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{
    sync::{Semaphore, mpsc},
    task::JoinHandle,
};

mod comment;
mod connection;
mod create;
mod directory;
mod field_write;
mod issue_reads;
mod project;
mod transition_write;
pub(super) use directory::SiteReads;

const UNAVAILABLE: Fault = (
    "jira_unavailable",
    "Could not read the approved Jira resource",
);
const BUSY: Fault = (
    "stream_limit",
    "A Jira stream is already active or this host is busy",
);

pub(super) struct Grant {
    site: String,
    cloud: Option<String>,
    issues: BTreeMap<String, Request>,
    creations: create::Projects,
    comments: BTreeMap<String, comment::Destination>,
    field_writes: BTreeMap<String, comment::Destination>,
    assignments: BTreeMap<String, comment::Destination>,
    transitions: BTreeMap<(String, String), transition_write::Transition>,
    client: Client,
    capacity: Arc<Semaphore>,
    reads: SiteReads,
    site_request: Request,
    viewer: tokio::sync::Mutex<Option<Value>>,
}

fn numeric_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.bytes().all(|b| b.is_ascii_digit())
}

impl Grant {
    fn is_server(&self) -> bool {
        self.site_request.url().path().ends_with("/rest/api/2")
    }
    pub(super) fn open(site: String, keys: Vec<String>, reads: SiteReads) -> Result<Self> {
        ensure!(
            keys.len() <= 128 && (!keys.is_empty() || reads.enabled()),
            "Share up to 128 exact Jira issue keys or select a site read"
        );
        project::check_grants(&reads.share_jira_project_metadata)?;
        let api = Jira::from_env(Some(&site))?;
        let identity = api.connection();
        ensure!(
            identity["site"] == site,
            "Use the canonical HTTPS Jira site origin"
        );
        let client = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(30))
            .build()?;
        let site_request = api.paired_site_request(&client)?;
        let transitions =
            transition_write::destinations(&api, &client, &reads.transition_jira_issue)?;
        let creations = create::grants(&reads.create_jira_issue)?;
        let assignments = comment::destinations(&api, &client, &reads.assign_jira_issue)?;
        let field_writes = comment::destinations(&api, &client, &reads.edit_jira_fields)?;
        let comments = comment::destinations(&api, &client, &reads.allow_jira_comment)?;
        let mut issues = BTreeMap::new();
        for key in keys {
            let (key, request) = api.paired_issue_request(&client, &key)?;
            ensure!(
                issues.insert(key, request).is_none(),
                "Duplicate Jira issue key"
            );
        }
        Ok(Self {
            site,
            cloud: identity["cloudId"].as_str().map(str::to_owned),
            client,
            issues,
            comments,
            creations,
            field_writes,
            assignments,
            transitions,
            reads,
            site_request,
            viewer: Default::default(),
            capacity: Arc::new(Semaphore::new(4)),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    key: String,
    site_id: Option<String>,
    #[serde(rename = "strict")]
    _strict: Option<bool>,
    start_at: Option<u32>,
    max_results: Option<u32>,
}

impl Grant {
    fn issue(&self, key: &str, site: Option<&str>) -> Result<(String, &Request), Fault> {
        if site.is_some_and(|s| s != self.site && Some(s) != self.cloud.as_deref()) {
            return Err(DENIED);
        }
        let key = key.trim().to_ascii_uppercase();
        let request = self.issues.get(&key).ok_or(DENIED)?;
        Ok((key, request))
    }
}

fn pin_resource(request: &mut Request, issue: &Value, subresource: &str) -> Result<(), Fault> {
    let id = issue["id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 40 && s.bytes().all(|c| c.is_ascii_digit()))
        .ok_or(UNAVAILABLE)?;
    // Jira may redirect a historical key to a moved issue. Follow up by verified numeric identity.
    let mut path = request
        .url_mut()
        .path_segments_mut()
        .map_err(|_| UNAVAILABLE)?;
    path.pop().push(id);
    if !subresource.is_empty() {
        path.push(subresource);
    }
    Ok(())
}

async fn get(client: &Client, request: Request) -> Result<Value, Fault> {
    get_status(client, request).await?.map_err(|_| UNAVAILABLE)
}

async fn get_status(client: &Client, request: Request) -> Result<Result<Value, u16>, Fault> {
    response_status(client, request, 200).await
}

async fn response_status(
    client: &Client,
    request: Request,
    expected: u16,
) -> Result<Result<Value, u16>, Fault> {
    const MAX: usize = 8 * 1024 * 1024;
    let header = request
        .headers()
        .get(reqwest::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or(UNAVAILABLE)?;
    let (token, encoded) = if let Some(auth) = header.strip_prefix("Basic ") {
        let decoded = STANDARD.decode(auth).map_err(|_| UNAVAILABLE)?;
        let raw = std::str::from_utf8(&decoded).map_err(|_| UNAVAILABLE)?;
        let (_, token) = raw
            .split_once(':')
            .filter(|(_, t)| !t.is_empty())
            .ok_or(UNAVAILABLE)?;
        (token.to_owned(), auth.to_owned())
    } else {
        let pat = header
            .strip_prefix("Bearer ")
            .filter(|t| !t.is_empty())
            .ok_or(UNAVAILABLE)?;
        (pat.to_owned(), pat.to_owned())
    };
    let mut response = client.execute(request).await.map_err(|_| UNAVAILABLE)?;
    if response.status().as_u16() != expected {
        return Ok(Err(response.status().as_u16()));
    }
    if response.content_length().is_some_and(|n| n > MAX as u64) {
        return Err(UNAVAILABLE);
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| UNAVAILABLE)? {
        if chunk.len() > MAX - data.len() {
            return Err(UNAVAILABLE);
        }
        data.extend_from_slice(&chunk);
    }
    let value = serde_json::from_slice(&data).map_err(|_| UNAVAILABLE)?;
    // Jira error messages and credentials reflected in an otherwise valid REST body stay on the host.
    if contains_secret(&value, &token, &encoded) {
        return Err(UNAVAILABLE);
    }
    Ok(Ok(value))
}

fn contains_secret(value: &Value, token: &str, encoded: &str) -> bool {
    let contains = |text: &str| text.contains(token) || text.contains(encoded);
    match value {
        Value::String(s) => contains(s),
        Value::Array(items) => items.iter().any(|v| contains_secret(v, token, encoded)),
        Value::Object(fields) => fields
            .iter()
            .any(|(k, v)| contains(k) || contains_secret(v, token, encoded)),
        _ => false,
    }
}

struct Active {
    id: String,
    rx: mpsc::Receiver<Result<Value, Fault>>,
    handle: JoinHandle<()>,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[derive(Default)]
pub(super) struct Stream(Option<Active>);

impl Stream {
    pub(super) fn active(&self) -> bool {
        self.0.is_some()
    }
    pub(super) fn start(
        &mut self,
        grant: &Grant,
        id: &str,
        params: Value,
        comments: bool,
    ) -> Result<(), Fault> {
        let p: Selection = serde_json::from_value(params).map_err(|_| INVALID)?;
        let (key, template) = grant.issue(&p.key, p.site_id.as_deref())?;
        let mut issue = template.try_clone().ok_or(UNAVAILABLE)?;
        if !comments && (p.start_at.is_some() || p.max_results.is_some())
            || p.max_results.is_some_and(|n| !(1..=100).contains(&n))
        {
            return Err(INVALID);
        }
        if self.active() {
            return Err(BUSY);
        }
        let permit = grant
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| BUSY)?;
        let page = if comments {
            Some(template.try_clone().ok_or(UNAVAILABLE)?)
        } else {
            None
        };
        if comments {
            issue
                .url_mut()
                .query_pairs_mut()
                .append_pair("fields", "key");
        }
        let client = grant.client.clone();
        let (tx, rx) = mpsc::channel(1);
        let handle = tokio::spawn(async move {
            let _permit = permit;
            let result = async {
                let mut value = get(&client, issue).await?;
                if value["key"] != key {
                    return Err(DENIED);
                }
                if let Some(mut request) = page {
                    pin_resource(&mut request, &value, "comment")?;
                    request
                        .url_mut()
                        .query_pairs_mut()
                        .append_pair("startAt", &p.start_at.unwrap_or(0).to_string())
                        .append_pair("maxResults", &p.max_results.unwrap_or(50).to_string());
                    value = get(&client, request).await?;
                    if !value["comments"].is_array() {
                        return Err(UNAVAILABLE);
                    }
                }
                for chunk in Payload::new(&value).map_err(|_| UNAVAILABLE)? {
                    tx.send(Ok(json!({"type":"chunk","content":chunk})))
                        .await
                        .map_err(|_| UNAVAILABLE)?;
                }
                Ok(json!({"type":"end"}))
            }
            .await;
            let _ = tx.send(result).await;
        });
        self.0 = Some(Active {
            id: id.to_owned(),
            rx,
            handle,
        });
        Ok(())
    }
    pub(super) fn cancel(&mut self, params: &Value) -> Result<Value, Fault> {
        let id = params["requestId"].as_str().ok_or(INVALID)?;
        if self.0.as_ref().is_none_or(|s| s.id != id) {
            return Err(DENIED);
        }
        self.0 = None;
        Ok(json!({"cancelled":true}))
    }
    pub(super) async fn next(&mut self) -> (String, Result<Value, Fault>) {
        let active = self.0.as_mut().expect("active Jira stream");
        let event = active.rx.recv().await.unwrap_or(Err(UNAVAILABLE));
        let id = active.id.clone();
        if !event.as_ref().is_ok_and(|v| v["type"] != "end") {
            self.0 = None;
        }
        (id, event)
    }
}

#[cfg(test)]
mod tests;
