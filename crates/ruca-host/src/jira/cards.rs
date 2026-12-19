//! Both the stream and single-reply methods pin the exact approved issue
//! before reading a comment page. Lists scan approved keys in stable order.
use super::{
    BUSY, Client, DENIED, Fault, Grant, INVALID, Request, Selection, UNAVAILABLE, Value, get,
    issue_reads::bounded, json, pin_resource,
};
use futures_util::{StreamExt, stream};
use ruca_remote::jira_tasks::Command;
use tokio::time::{Duration, Instant, timeout_at};

pub(super) struct Read {
    key: String,
    issue: Request,
    page: Option<Request>,
    start: u32,
    limit: u32,
}
impl Read {
    pub(super) fn prepare(grant: &Grant, params: Value, comments: bool) -> Result<Self, Fault> {
        let p: Selection = serde_json::from_value(params).map_err(|_| INVALID)?;
        let (key, template) = grant.issue(&p.key, p.site_id.as_deref())?;
        if !comments && (p.start_at.is_some() || p.max_results.is_some())
            || p.max_results.is_some_and(|n| !(1..=100).contains(&n))
        {
            return Err(INVALID);
        }
        let mut issue = template.try_clone().ok_or(UNAVAILABLE)?;
        let page = if comments {
            issue
                .url_mut()
                .query_pairs_mut()
                .append_pair("fields", "key");
            Some(template.try_clone().ok_or(UNAVAILABLE)?)
        } else {
            None
        };
        Ok(Self {
            key,
            issue,
            page,
            start: p.start_at.unwrap_or(0),
            limit: p.max_results.unwrap_or(50),
        })
    }
    pub(super) async fn fetch(self, client: &Client) -> Result<Value, Fault> {
        let issue = get(client, self.issue).await?;
        if issue["key"] != self.key {
            return Err(DENIED);
        }
        let Some(mut page) = self.page else {
            return Ok(issue);
        };
        pin_resource(&mut page, &issue, "comment")?;
        page.url_mut()
            .query_pairs_mut()
            .append_pair("startAt", &self.start.to_string())
            .append_pair("maxResults", &self.limit.to_string());
        let value = get(client, page).await?;
        if value["comments"]
            .as_array()
            .is_none_or(|a| a.len() > self.limit as usize)
            || value
                .get("startAt")
                .is_some_and(|n| n.as_u64() != Some(self.start.into()))
        {
            return Err(UNAVAILABLE);
        }
        Ok(value)
    }
}
impl Grant {
    pub(crate) fn has_cards(&self) -> bool {
        !self.issues.is_empty()
    }

    pub(crate) async fn cards(&self, method: &str, mut params: Value) -> Result<Value, Fault> {
        if !self.has_cards() {
            return Err(DENIED);
        }
        if matches!(method, "jira.getIssue" | "jira.issueComments") {
            let read = Read::prepare(self, params, method == "jira.issueComments")?;
            let _permit = self.capacity.try_acquire().map_err(|_| BUSY)?;
            return bounded(read.fetch(&self.client).await?);
        }
        let fields = params.as_object_mut().ok_or(INVALID)?;
        let site = fields
            .remove("siteId")
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or(INVALID)?;
        if site != self.site && Some(&site) != self.cloud.as_ref() {
            return Err(DENIED);
        }
        let command: Command =
            serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let (after, limit, query) = match command {
            Command::List { after, limit } => (after, limit, String::new()),
            Command::Search {
                after,
                limit,
                query,
            } if !query.trim().is_empty()
                && query.len() <= 1024
                && !query.chars().any(char::is_control) =>
            {
                (after, limit, query.trim().to_lowercase())
            }
            _ => return Err(INVALID),
        };
        if !(1..=8).contains(&limit) || after.as_ref().is_some_and(|v| !self.issues.contains_key(v))
        {
            return Err(INVALID);
        }
        let mut page = self
            .issues
            .keys()
            .filter(|k| after.as_ref().is_none_or(|a| *k > a));
        let keys = page
            .by_ref()
            .take(usize::from(limit))
            .cloned()
            .collect::<Vec<_>>();
        let next = if page.next().is_some() {
            keys.last().cloned()
        } else {
            None
        };
        let mut rows = Vec::new();
        let mut missing = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut requests = Vec::new();
        for key in &keys {
            let p = json!({"key":key,"siteId":site});
            requests.push(self.read_issue("jira.lookupIssueSummary", p));
        }
        let mut pending = stream::iter(requests).buffered(2);
        for key in &keys {
            if Instant::now() >= deadline {
                missing.push(key);
                continue;
            }
            match timeout_at(deadline, pending.next()).await {
                Ok(Some(Ok(card))) => {
                    if query.is_empty()
                        || key.to_lowercase().contains(&query)
                        || card["title"]
                            .as_str()
                            .is_some_and(|v| v.to_lowercase().contains(&query))
                    {
                        rows.push(card);
                    }
                }
                Ok(Some(Err(BUSY))) if rows.is_empty() && missing.is_empty() => return Err(BUSY),
                _ => missing.push(key),
            }
        }
        bounded(json!({"issues":rows,"nextAfter":next,"unavailable":missing,"scanned":keys.len()}))
    }
}
