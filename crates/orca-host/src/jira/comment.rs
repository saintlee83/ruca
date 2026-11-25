use super::{
    BUSY, DENIED, Fault, Grant, INVALID, UNAVAILABLE, connection, directory, get, pin_resource,
    response_status,
};
use anyhow::{Result, ensure};
use orca_workspace::jira::Jira;
use reqwest::{
    Client, Method, Request,
    header::{CONTENT_TYPE, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tokio::time::{Duration, Instant};

pub(super) struct Destination {
    viewer: String,
    pub(super) issue: String,
    pub(super) request: Request,
}

impl Destination {
    pub(super) fn open(
        api: &Jira,
        client: &Client,
        viewer: &str,
        issue: &str,
    ) -> Result<(String, Self)> {
        let viewer = connection::account_id(viewer).map_err(anyhow::Error::msg)?;
        let (key, id) = issue
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("Use ISSUE_KEY=NUMERIC_ID"))?;
        ensure!(super::numeric_id(id), "Expected a numeric Jira issue ID");
        let (key, request) = api.paired_issue_request(client, key)?;
        Ok((
            key,
            Self {
                viewer,
                issue: id.to_owned(),
                request,
            },
        ))
    }

    pub(super) fn same_identity(&self, other: &Self) -> bool {
        self.viewer == other.viewer && self.issue == other.issue
    }
}

pub(super) fn destinations(
    api: &Jira,
    client: &Client,
    args: &[String],
) -> Result<BTreeMap<String, Destination>> {
    ensure!(
        args.len() <= 256 && args.len().is_multiple_of(2),
        "Approve at most 128 Jira issue destinations per permission"
    );
    let mut seen = BTreeSet::new();
    let mut destinations = BTreeMap::new();
    for pair in args.chunks_exact(2) {
        let (key, destination) = Destination::open(api, client, &pair[0], &pair[1])?;
        ensure!(
            seen.insert(destination.issue.clone())
                && destinations.insert(key, destination).is_none(),
            "Duplicate Jira issue approval"
        );
    }
    Ok(destinations)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Comment {
    key: String,
    site_id: Option<String>,
    body: String,
}

impl Grant {
    pub(super) async fn current_write_payload(&self, text: Option<String>) -> Result<Value, Fault> {
        let site = self.site.clone();
        let captured = self.site_request.try_clone().ok_or(UNAVAILABLE)?;
        tokio::task::spawn_blocking(move || {
            let api = Jira::from_env(Some(&site))?;
            api.check_paired_credential(&captured)?;
            text.map_or(Ok(Value::Null), |value| api.text_body(&value))
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| DENIED)
    }

    pub(super) async fn check_write_viewer(
        &self,
        expected: &str,
        deadline: Instant,
    ) -> Result<(), Fault> {
        self.current_write_payload(None).await?;
        let viewer = self.directory_page("myself", &[], true, deadline).await?;
        if viewer["active"] != true
            || directory::user(&viewer, self.is_server())
                .is_none_or(|row| row["accountId"] != expected)
        {
            return Err(DENIED);
        }
        Ok(())
    }
    pub(super) async fn write_target(
        &self,
        destination: &Destination,
        key: &str,
        fields: &str,
        deadline: Instant,
    ) -> Result<Value, Fault> {
        self.check_write_viewer(&destination.viewer, deadline)
            .await?;
        let mut lookup = destination.request.try_clone().ok_or(UNAVAILABLE)?;
        lookup
            .url_mut()
            .query_pairs_mut()
            .append_pair("fields", fields);
        let issue = get(&self.client, lookup).await?;
        if issue["key"] != key || issue["id"] != destination.issue {
            return Err(DENIED);
        }
        Ok(issue)
    }

    pub(crate) fn can_comment(&self) -> bool {
        !self.comments.is_empty()
    }

    pub(crate) async fn post_comment(&self, params: Value) -> Result<Value, Fault> {
        if !self.can_comment() {
            return Err(DENIED);
        }
        let p: Comment = serde_json::from_value(params).map_err(|_| INVALID)?;
        if p.site_id
            .as_deref()
            .is_some_and(|site| site != self.site && Some(site) != self.cloud.as_deref())
        {
            return Err(DENIED);
        }
        let key = p.key.trim().to_ascii_uppercase();
        let destination = self.comments.get(&key).ok_or(DENIED)?;
        let body = p.body.trim();
        if body.is_empty() || body.len() > 65536 || body.contains('\0') {
            return Err(INVALID);
        }
        let _permit = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let deadline = Instant::now() + Duration::from_secs(55);
        let issue = self
            .write_target(destination, &key, "key", deadline)
            .await?;
        let payload = self.current_write_payload(Some(body.to_owned())).await?;
        if Instant::now() >= deadline {
            return Err(UNAVAILABLE);
        }
        let mut request = destination.request.try_clone().ok_or(UNAVAILABLE)?;
        pin_resource(&mut request, &issue, "comment")?;
        *request.method_mut() = Method::POST;
        request
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        *request.body_mut() = Some(
            serde_json::to_vec(&json!({"body":payload}))
                .map_err(|_| INVALID)?
                .into(),
        );
        let result = response_status(&self.client, request, 201).await;
        if let Ok(Ok(row)) = result
            && let Some(id) = row["id"].as_str().filter(|id| super::numeric_id(id))
        {
            return Ok(json!({"ok":true,"id":id}));
        }
        // Jira does not accept a client comment ID. A lost acknowledgment must not trigger a replay.
        Ok(
            json!({"ok":false,"error":"Could not confirm the Jira comment. Inspect the issue before retrying."}),
        )
    }
}
