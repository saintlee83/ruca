//! Pinned Jira Cloud REST v3 and Jira Server/Data Center REST v2 clients.
pub mod create;
pub mod stream;
use crate::{api, invalid};
use reqwest::{
    Method, Url,
    blocking::Client,
    header::{ACCEPT, CONTENT_TYPE},
};
use serde_json::{Value, json};
use std::{collections::HashSet, env, io};

pub struct Jira {
    site: String,
    cloud: Option<String>,
    endpoint: String,
    email: Option<String>,
    token: String,
    client: Client,
    tenant_verified: std::sync::OnceLock<()>,
}
fn numeric(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_digit())
}
pub fn project(s: &str) -> io::Result<String> {
    let key = s.to_ascii_uppercase();
    if numeric(&key)
        || ((1..=100).contains(&key.len())
            && key.as_bytes()[0].is_ascii_uppercase()
            && key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
    {
        Ok(key)
    } else {
        Err(invalid("Expected a Jira project key or ID"))
    }
}
fn key(s: &str) -> io::Result<String> {
    let (p, n) = s
        .split_once('-')
        .ok_or_else(|| invalid("Expected a Jira issue key such as ENG-123"))?;
    if !numeric(n) || numeric(p) {
        return Err(invalid("Invalid Jira issue key"));
    }
    Ok(format!("{}-{n}", project(p)?))
}
fn id(s: &str) -> io::Result<&str> {
    if numeric(s) {
        Ok(s)
    } else {
        Err(invalid("Expected a numeric Jira ID"))
    }
}
/// Construct the fixed create-metadata endpoint for one validated project and optional issue type.
pub fn create_metadata_path(project_id: &str, issue_type_id: Option<&str>) -> io::Result<String> {
    let mut path = format!("issue/createmeta/{}/issuetypes", project(project_id)?);
    if let Some(kind) = issue_type_id {
        path.push('/');
        path.push_str(id(kind)?);
    }
    Ok(path)
}
fn adf(text: &str) -> io::Result<Value> {
    if text.trim().is_empty() || text.len() > 65536 {
        return Err(invalid("Expected 1 to 65536 bytes of Jira body text"));
    }
    let paragraphs: Vec<_> = text
        .replace("\r\n", "\n")
        .split('\n')
        .map(|line| {
            if line.is_empty() {
                json!({"type":"paragraph","content":[]})
            } else {
                json!({"type":"paragraph","content":[{"type":"text","text":line}]})
            }
        })
        .collect();
    Ok(json!({"type":"doc","version":1,"content":paragraphs}))
}
fn unknown(reason: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!(
        "Jira write outcome unverified ({reason}). Inspect the target in Jira before retrying."
    ))
}
fn env_required(name: &str) -> io::Result<String> {
    env::var(name)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid(format!("Set {name} for this Jira site")))
}
pub enum Filter {
    Assigned,
    Reported,
    All,
    Done,
}
pub enum Labels {
    Set,
    Add,
    Remove,
}
pub struct Create<'a> {
    pub project: &'a str,
    pub kind: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub fields: Value,
    pub user_fields: &'a [String],
}
impl Jira {
    pub fn from_env(selected: Option<&str>) -> io::Result<Self> {
        Self::for_path(std::path::Path::new("."), selected)
    }
    pub fn for_path(path: &std::path::Path, selected: Option<&str>) -> io::Result<Self> {
        if let Some(refs) = crate::accounts::selected(crate::accounts::Service::Jira, path)? {
            use crate::accounts::required;
            if let Some(site) = &refs.jira_server {
                return Self::server(site, required(&refs.token_env)?, selected);
            }
            let site = required(
                refs.site_env
                    .as_deref()
                    .ok_or_else(|| invalid("Missing Jira site reference"))?,
            )?;
            let email = required(
                refs.email_env
                    .as_deref()
                    .ok_or_else(|| invalid("Missing Jira email reference"))?,
            )?;
            let token = required(&refs.token_env)?;
            let cloud = refs.cloud_id_env.as_deref().map(required).transpose()?;
            return Self::new(&site, cloud.as_deref(), email, token, selected);
        }
        let site = env_required("JIRA_SITE")?;
        let email = env_required("JIRA_EMAIL")?;
        let token = env_required("JIRA_API_TOKEN")?;
        Self::new(
            &site,
            env::var("JIRA_CLOUD_ID").ok().as_deref(),
            email,
            token,
            selected,
        )
    }
    fn new(
        site: &str,
        cloud: Option<&str>,
        email: String,
        token: String,
        selected: Option<&str>,
    ) -> io::Result<Self> {
        let url =
            Url::parse(site).map_err(|_| invalid("Expected https://<tenant>.atlassian.net"))?;
        let host = url.host_str().unwrap_or("");
        let tenant = host.strip_suffix(".atlassian.net").unwrap_or("");
        let canonical = format!("https://{host}");
        if site.trim_end_matches('/') != canonical
            || !matches!(url.path(), "" | "/")
            || url.query().is_some()
            || url.fragment().is_some()
            || !(1..=63).contains(&tenant.len())
            || tenant.starts_with('-')
            || tenant.ends_with('-')
            || !tenant
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(invalid(
                "Expected a canonical HTTPS Atlassian Cloud tenant origin",
            ));
        }
        if email.contains([':', '\r', '\n'])
            || !email.contains('@')
            || token.trim().is_empty()
            || token.contains(['\r', '\n'])
        {
            return Err(invalid("Invalid Jira email or API token"));
        }
        let endpoint = if let Some(c) = cloud {
            if c.len() != 36
                || !c.bytes().enumerate().all(|(i, b)| {
                    if [8, 13, 18, 23].contains(&i) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
            {
                return Err(invalid("Expected a UUID in JIRA_CLOUD_ID"));
            }
            format!("https://api.atlassian.com/ex/jira/{c}/rest/api/3")
        } else {
            format!("{canonical}/rest/api/3")
        };
        if selected.is_some_and(|s| s != canonical && s != host && s != tenant && Some(s) != cloud)
        {
            return Err(invalid("--site does not match the configured Jira tenant"));
        }
        Ok(Self {
            site: canonical,
            cloud: cloud.map(str::to_owned),
            endpoint,
            email: Some(email),
            token,
            client: api::client()?,
            tenant_verified: std::sync::OnceLock::new(),
        })
    }
    pub fn connection(&self) -> Value {
        if self.is_server() {
            return json!({"site":self.site,"source":"environment","authType":"server"});
        }
        json!({"site":self.site,"cloudId":self.cloud,"source":"environment"})
    }
    fn verify_tenant(&self) -> io::Result<()> {
        if let Some(expected) = &self.cloud
            && self.tenant_verified.get().is_none()
        {
            let response = self
                .client
                .get(format!("{}/_edge/tenant_info", self.site))
                .header(ACCEPT, "application/json")
                .send()
                .map_err(io::Error::other)?;
            if response.status().as_u16() != 200 {
                return Err(io::Error::other(format!(
                    "Jira tenant lookup returned HTTP {}",
                    response.status().as_u16()
                )));
            }
            let tenant: Value = api::read_json(response)?;
            if !tenant["cloudId"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(expected))
            {
                return Err(invalid("JIRA_CLOUD_ID does not match JIRA_SITE"));
            }
            let _ = self.tenant_verified.set(());
        }
        Ok(())
    }
    fn request(
        &self,
        method: Method,
        path: &str,
        params: &[(&str, String)],
        payload: Option<Value>,
        write: bool,
        success: u16,
    ) -> io::Result<Value> {
        self.verify_tenant()?;
        let mut url = rest_url(&self.endpoint, path)?;
        if !params.is_empty() {
            url.query_pairs_mut().extend_pairs(params);
        }
        let mut req = self
            .client
            .request(method, url)
            .header(reqwest::header::AUTHORIZATION, self.authorization()?)
            .header(ACCEPT, "application/json");
        if let Some(payload) = payload {
            req = req
                .header(CONTENT_TYPE, "application/json")
                .body(serde_json::to_vec(&payload)?)
        }
        let res = req.send().map_err(|e| {
            if write {
                unknown("connection failed")
            } else {
                io::Error::other(e.without_url())
            }
        })?;
        let status = res.status().as_u16();
        if status != success {
            if write && (status >= 500 || status == 408 || (200..300).contains(&status)) {
                return Err(unknown(format!("HTTP {status}")));
            }
            let errors = api::read_json::<Value>(res).unwrap_or_default();
            let messages = errors["errorMessages"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(
                    errors["errors"]
                        .as_object()
                        .into_iter()
                        .flat_map(|m| m.values()),
                )
                .filter_map(Value::as_str)
                .take(5)
                .collect::<Vec<_>>()
                .join(", ");
            let auth = self.authorization()?;
            let encoded = auth
                .to_str()
                .ok()
                .and_then(|s| s.split_once(' '))
                .map(|(_, value)| value);
            if messages.contains(&self.token)
                || encoded.is_some_and(|value| messages.contains(value))
            {
                return Err(io::Error::other(format!("Jira returned HTTP {status}")));
            }
            let text: String = messages
                .chars()
                .filter(|c| !c.is_control())
                .take(400)
                .collect();
            return Err(io::Error::other(format!(
                "Jira returned HTTP {status} {text}"
            )));
        }
        if success == 204 {
            return Ok(Value::Null);
        }
        api::read_json(res).map_err(|e| {
            if write {
                unknown("invalid confirmation from Jira")
            } else {
                e
            }
        })
    }
    fn get(&self, path: &str, q: &[(&str, String)]) -> io::Result<Value> {
        self.request(Method::GET, path, q, None, false, 200)
    }
    fn page(&self, path: &str, offset: u32, limit: u32) -> io::Result<Value> {
        self.get(
            path,
            &[
                ("startAt", offset.to_string()),
                ("maxResults", limit.clamp(1, 100).to_string()),
            ],
        )
    }
    pub fn issue(&self, k: &str) -> io::Result<Value> {
        self.get(&format!("issue/{}", key(k)?), &[])
    }
    pub fn search(&self, jql: &str, limit: u32, cursor: Option<&str>) -> io::Result<Value> {
        if jql.trim().is_empty() || jql.len() > 65536 {
            return Err(invalid(
                "Expected a nonempty JQL query no longer than 64 KiB",
            ));
        }
        let mut data = json!({"jql":jql,"maxResults":limit.clamp(1,100),"fields":["summary","status","assignee","reporter","updated","project","priority","labels","issuetype","duedate"]});
        if self.is_server() {
            let start = cursor
                .unwrap_or("0")
                .parse::<u32>()
                .map_err(|_| invalid("Use a numeric Jira Server search offset"))?;
            data["startAt"] = start.into();
            let mut page = self.request(Method::POST, "search", &[], Some(data), false, 200)?;
            let rows = page["issues"]
                .as_array()
                .ok_or_else(|| invalid("Invalid Jira Server search page"))?;
            let total = page["total"]
                .as_u64()
                .ok_or_else(|| invalid("Invalid Jira Server search total"))?;
            let next = u64::from(start) + rows.len() as u64;
            if page["startAt"].as_u64() != Some(start.into())
                || rows.len() > limit.clamp(1, 100) as usize
                || rows.is_empty() && next < total
            {
                return Err(invalid("Incomplete Jira Server search page"));
            }
            if next < total {
                page["nextPageToken"] = next.to_string().into();
            }
            return Ok(page);
        }
        if let Some(c) = cursor {
            data["nextPageToken"] = json!(c)
        }
        let page = self.request(Method::POST, "search/jql", &[], Some(data), false, 200)?;
        let rows = page["issues"]
            .as_array()
            .ok_or_else(|| invalid("Invalid Jira issue page"))?;
        if rows.is_empty() && cursor.is_none() {
            self.signed_in()?;
        }
        Ok(page)
    }
    /// A Jira Cloud site answers an expired token as an anonymous visitor who sees nothing. The
    /// gateway for scoped tokens refuses it instead, and such a token may not read its account.
    fn signed_in(&self) -> io::Result<()> {
        if self.cloud.is_none() {
            self.test_connection()?;
        }
        Ok(())
    }
    pub fn list(&self, filter: Filter, limit: u32, cursor: Option<&str>) -> io::Result<Value> {
        let clause = match filter {
            Filter::Assigned => "assignee = currentUser() AND statusCategory != Done".to_owned(),
            Filter::Reported => "reporter = currentUser() AND statusCategory != Done".to_owned(),
            Filter::Done => "assignee = currentUser() AND statusCategory = Done".to_owned(),
            Filter::All if self.is_server() => "statusCategory != Done".into(),
            Filter::All => {
                let mut projects = Vec::new();
                let mut start = 0;
                loop {
                    let page = self.projects(start, 100)?;
                    let rows = page["values"]
                        .as_array()
                        .ok_or_else(|| invalid("Invalid Jira project page"))?;
                    if page["startAt"].as_u64() != Some(start as u64) {
                        return Err(invalid("Invalid Jira project page offset"));
                    }
                    for row in rows {
                        let value = id(row["id"].as_str().unwrap_or(""))?;
                        projects.push(value.to_owned());
                    }
                    start += rows.len() as u32;
                    if page["isLast"] == true
                        || page["total"]
                            .as_u64()
                            .is_some_and(|n| u64::from(start) >= n)
                    {
                        break;
                    }
                    if rows.is_empty() || start >= 10000 {
                        return Err(invalid(
                            "Incomplete Jira project inventory; specify projects with jira search",
                        ));
                    }
                }
                if projects.is_empty() {
                    self.signed_in()?;
                    return Ok(json!({"isLast":true,"issues":[]}));
                }
                projects.sort();
                projects.dedup();
                format!(
                    "project in ({}) AND statusCategory != Done",
                    projects.join(",")
                )
            }
        };
        self.search(&format!("{clause} ORDER BY updated DESC"), limit, cursor)
    }
    pub fn projects(&self, start: u32, limit: u32) -> io::Result<Value> {
        if self.is_server() {
            return self.server_page("project", start, limit);
        }
        self.page("project/search", start, limit)
    }
    pub fn types(&self, p: &str, start: u32, limit: u32) -> io::Result<Value> {
        self.page(&create_metadata_path(p, None)?, start, limit)
    }
    pub fn fields(&self, p: &str, kind: &str, start: u32, limit: u32) -> io::Result<Value> {
        self.page(&create_metadata_path(p, Some(kind))?, start, limit)
    }
    pub fn comments(&self, k: &str, start: u32, limit: u32) -> io::Result<Value> {
        self.page(&format!("issue/{}/comment", key(k)?), start, limit)
    }
    pub fn add_comment(&self, k: &str, text: &str) -> io::Result<Value> {
        let res = self.request(
            Method::POST,
            &format!("issue/{}/comment", key(k)?),
            &[],
            Some(json!({"body":self.text_body(text)?})),
            true,
            201,
        )?;
        if !res["id"].as_str().is_some_and(numeric) {
            return Err(unknown("missing Jira comment ID"));
        }
        Ok(res)
    }
    pub fn create_fields(&self, c: Create<'_>) -> io::Result<Value> {
        let project = project(c.project)?;
        let kind = id(c.kind)?;
        if c.title.trim().is_empty() || c.title.chars().count() > 255 {
            return Err(invalid("Jira summary must contain 1 to 255 characters"));
        }
        let mut fields = c
            .fields
            .as_object()
            .cloned()
            .ok_or_else(|| invalid("--fields-json must be an object"))?;
        if ["project", "issuetype", "summary", "description"]
            .iter()
            .any(|k| fields.contains_key(*k))
        {
            return Err(invalid(
                "Use the project, type, title and body options for standard fields",
            ));
        }
        for name in c.user_fields {
            let value = fields
                .get_mut(name)
                .ok_or_else(|| invalid("Missing --user-field in --fields-json"))?;
            let identity_key = if self.is_server() {
                "name"
            } else {
                "accountId"
            };
            let convert = |x: &mut Value| -> io::Result<()> {
                if let Some(s) = x.as_str().filter(|s| !s.trim().is_empty()) {
                    *x = json!({(identity_key):s})
                }
                if x[identity_key].as_str().is_none_or(|s| s.trim().is_empty()) {
                    return Err(invalid("Expected an account ID in --user-field"));
                }
                Ok(())
            };
            if let Some(items) = value.as_array_mut() {
                for x in items {
                    convert(x)?
                }
            } else {
                convert(value)?
            }
        }
        fields.insert(
            "project".into(),
            if numeric(&project) {
                json!({"id":project})
            } else {
                json!({"key":project})
            },
        );
        fields.insert("issuetype".into(), json!({"id":kind}));
        fields.insert("summary".into(), json!(c.title.trim()));
        if !c.body.trim().is_empty() {
            fields.insert("description".into(), self.text_body(c.body)?);
        }
        Ok(Value::Object(fields))
    }
    pub fn create(&self, c: Create<'_>) -> io::Result<Value> {
        let fields = self.create_fields(c)?;
        let result = self.request(
            Method::POST,
            "issue",
            &[],
            Some(json!({"fields":fields})),
            true,
            201,
        )?;
        if !result["id"].as_str().is_some_and(numeric)
            || result["key"].as_str().is_none_or(|s| key(s).is_err())
        {
            return Err(unknown("missing created issue ID or key"));
        }
        Ok(result)
    }
    pub fn transitions(&self, k: &str) -> io::Result<Value> {
        self.get(&format!("issue/{}/transitions", key(k)?), &[])
    }
    pub fn transition(&self, k: &str, to: Option<&str>, to_id: Option<&str>) -> io::Result<Value> {
        let target = match (to, to_id) {
            (Some(s), None) if !s.trim().is_empty() => s.trim(),
            (None, Some(s)) => id(s)?,
            _ => return Err(invalid("Pass exactly one transition name or ID")),
        };
        let options = self.transitions(k)?;
        let matches: Vec<_> = options["transitions"]
            .as_array()
            .ok_or_else(|| invalid("Invalid Jira transitions"))?
            .iter()
            .filter(|v| {
                if to_id.is_some() {
                    v["id"] == target
                } else {
                    [&v["name"], &v["to"]["name"]]
                        .iter()
                        .any(|n| n.as_str().is_some_and(|s| s.eq_ignore_ascii_case(target)))
                }
            })
            .collect();
        let [one] = matches.as_slice() else {
            return Err(invalid(
                "Expected one available Jira transition; use status list and --to-id",
            ));
        };
        let transition = id(one["id"].as_str().unwrap_or(""))?;
        let status = id(one["to"]["id"].as_str().unwrap_or(""))?;
        self.update(
            k,
            Method::POST,
            "/transitions",
            json!({"transition":{"id":transition}}),
            "status",
            |v| v["id"] == status,
        )
    }
    pub fn priorities(&self, start: u32, limit: u32) -> io::Result<Value> {
        if self.is_server() {
            return self.server_page("priority", start, limit);
        }
        self.page("priority/search", start, limit)
    }
    pub fn assignees(
        &self,
        k: &str,
        query: Option<&str>,
        start: u32,
        limit: u32,
    ) -> io::Result<Value> {
        let mut params = vec![
            ("issueKey", key(k)?),
            ("startAt", start.to_string()),
            ("maxResults", limit.clamp(1, 100).to_string()),
        ];
        if let Some(q) = query {
            params.push((
                if self.is_server() {
                    "username"
                } else {
                    "query"
                },
                q.into(),
            ))
        }
        self.get("user/assignable/search", &params)
    }
    pub fn assignee(&self, k: &str, account: Option<&str>) -> io::Result<Value> {
        if account.is_some_and(|s| s.trim().is_empty() || s.len() > 256) {
            return Err(invalid("Expected a Jira account ID"));
        }
        let user_key = if self.is_server() {
            "name"
        } else {
            "accountId"
        };
        self.update(
            k,
            Method::PUT,
            "/assignee",
            json!({(user_key):account}),
            "assignee",
            |v| match account {
                Some(a) => v[user_key] == a,
                None => v.is_null(),
            },
        )
    }
    pub fn priority(&self, k: &str, priority: Option<&str>) -> io::Result<Value> {
        let p = priority.map(id).transpose()?;
        self.update(
            k,
            Method::PUT,
            "",
            json!({"fields":{"priority":p.map(|id|json!({"id":id}))}}),
            "priority",
            |v| match p {
                Some(s) => v["id"] == s,
                None => v.is_null(),
            },
        )
    }
    pub fn labels(&self, k: &str, mode: Labels, labels: &[String]) -> io::Result<Value> {
        let labels: HashSet<_> = labels.iter().map(|v| v.trim()).collect();
        if labels.is_empty()
            || labels
                .iter()
                .any(|s| s.is_empty() || s.chars().any(char::is_whitespace))
        {
            return Err(invalid(
                "Each Jira label must be nonempty and contain no whitespace",
            ));
        }
        let mut ordered: Vec<_> = labels.iter().copied().collect();
        ordered.sort();
        let data = match mode {
            Labels::Set => json!({"fields":{"labels":ordered}}),
            Labels::Add | Labels::Remove => {
                let op = if matches!(mode, Labels::Add) {
                    "add"
                } else {
                    "remove"
                };
                json!({"update":{"labels":ordered.iter().map(|l|json!({(op):l})).collect::<Vec<_>>()}})
            }
        };
        self.update(k, Method::PUT, "", data, "labels", |v| {
            let Some(set) = v.as_array() else {
                return false;
            };
            let current = set.iter().filter_map(Value::as_str).collect::<HashSet<_>>();
            match mode {
                Labels::Set => labels == current,
                Labels::Add => labels.is_subset(&current),
                Labels::Remove => labels.is_disjoint(&current),
            }
        })
    }
    fn update(
        &self,
        k: &str,
        method: Method,
        suffix: &str,
        data: Value,
        field: &str,
        verify: impl FnOnce(&Value) -> bool,
    ) -> io::Result<Value> {
        let k = key(k)?;
        let path = format!("issue/{k}");
        self.request(
            method,
            &format!("{path}{suffix}"),
            &[],
            Some(data),
            true,
            204,
        )?;
        let result = self
            .get(&path, &[("fields", field.into())])
            .map_err(unknown)?;
        if !result["fields"].get(field).is_some_and(verify) {
            return Err(unknown(format!("read-back of {k} did not confirm {field}")));
        }
        Ok(json!({"ok":true,"key":k,"field":field,"value":result["fields"][field]}))
    }
}

mod attachments;
mod server;
pub use server::server_site;
mod lookup;
pub use lookup::{ISSUE_SUMMARY_FIELDS, board_columns, favourite_filter_list, single_board};

#[cfg(test)]
mod tests;

/// Resolve a host-selected REST or Agile resource below the verified Jira tenant API.
pub fn rest_url(endpoint: &str, path: &str) -> io::Result<Url> {
    let address = if let Some(path) = path.strip_prefix("agile/") {
        let base = endpoint
            .strip_suffix("/rest/api/3")
            .or_else(|| endpoint.strip_suffix("/rest/api/2"))
            .ok_or_else(|| invalid("Invalid Jira REST base"))?;
        format!("{base}/rest/agile/1.0/{path}")
    } else {
        format!("{endpoint}/{path}")
    };
    Url::parse(&address).map_err(io::Error::other)
}
