use super::{
    BUSY, DENIED, Fault, Grant, INVALID, UNAVAILABLE, Value, get_status, json, pin_resource,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    key: String,
    site_id: Option<String>,
    strict: Option<bool>,
    media_format: Option<String>,
}

impl Grant {
    pub(crate) async fn read_issue(&self, method: &str, params: Value) -> Result<Value, Fault> {
        let input: Input = serde_json::from_value(params).map_err(|_| INVALID)?;
        let summary = method == "jira.lookupIssueSummary";
        if input
            .media_format
            .as_deref()
            .is_some_and(|s| s != "reference")
            || summary && input.site_id.is_none()
        {
            return Err(INVALID);
        }
        let (key, template) = self.issue(&input.key, input.site_id.as_deref())?;
        let _permit = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let mut request = template.try_clone().ok_or(UNAVAILABLE)?;
        let fields = if summary {
            orca_workspace::jira::ISSUE_SUMMARY_FIELDS
        } else {
            "key"
        };
        request
            .url_mut()
            .query_pairs_mut()
            .append_pair("fields", fields);
        let response = get_status(&self.client, request).await.map_err(|fault| {
            if summary {
                ("read-failed", "jira_summary_lookup:read-failed")
            } else {
                fault
            }
        })?;
        let issue = match response {
            Ok(value) => value,
            Err(status) if summary => {
                return Err(match status {
                    401 | 403 => ("auth", "jira_summary_lookup:auth"),
                    404 => ("not-found", "jira_summary_lookup:not-found"),
                    _ => ("read-failed", "jira_summary_lookup:read-failed"),
                });
            }
            Err(401 | 403) => return Err(UNAVAILABLE),
            Err(_) if input.strict != Some(true) => return Ok(json!([])),
            Err(_) => return Err(UNAVAILABLE),
        };
        if issue["key"] != key {
            return Err(DENIED);
        }
        if summary {
            return bounded(summary_row(
                &issue,
                &key,
                &self.site,
                self.cloud.as_deref().unwrap_or(&self.site),
            )?);
        }
        let mut transitions = template.try_clone().ok_or(UNAVAILABLE)?;
        pin_resource(&mut transitions, &issue, "transitions")?;
        let mut expanded = transitions.try_clone().ok_or(UNAVAILABLE)?;
        expanded
            .url_mut()
            .query_pairs_mut()
            .append_pair("expand", "transitions.fields");
        let value = match get_status(&self.client, expanded).await? {
            Ok(v) => v,
            Err(400 | 403 | 404) => match get_status(&self.client, transitions).await? {
                Ok(v) => v,
                Err(401 | 403) => return Err(UNAVAILABLE),
                Err(_) if input.strict != Some(true) => return Ok(json!([])),
                Err(_) => return Err(UNAVAILABLE),
            },
            Err(401) => return Err(UNAVAILABLE),
            Err(_) if input.strict != Some(true) => return Ok(json!([])),
            Err(_) => return Err(UNAVAILABLE),
        };
        let rows = value["transitions"].as_array().ok_or(UNAVAILABLE)?;
        let mut result = Vec::with_capacity(rows.len());
        for row in rows {
            let mut transition = json!({"id":row["id"].as_str().ok_or(UNAVAILABLE)?,
                "name":row["name"].as_str().ok_or(UNAVAILABLE)?,"to":status(&row["to"])});
            if let Some(fields) = row["fields"].as_object() {
                transition["fields"] = fields
                    .iter()
                    .map(|(key, field)| create_field(key, field))
                    .collect();
            }
            result.push(transition);
        }
        bounded(Value::Array(result))
    }
}

pub(super) fn bounded(value: Value) -> Result<Value, Fault> {
    if value.to_string().len() > 3 * 1024 * 1024 {
        return Err(("too_large", "Jira response exceeds the reply limit"));
    }
    Ok(value)
}

fn string_fields(from: &Value, into: &mut Value, keys: &[&str]) {
    for key in keys {
        if let Some(value) = from[key].as_str().filter(|s| !s.is_empty()) {
            into[*key] = value.into();
        }
    }
}

fn status(raw: &Value) -> Value {
    let cat = &raw["statusCategory"];
    let mut out = json!({"id":raw["id"].as_str().unwrap_or_default(),
        "name":raw["name"].as_str().unwrap_or("Unknown"),
        "categoryKey":cat["key"].as_str().unwrap_or("undefined"),
        "categoryName":cat["name"].as_str().unwrap_or("No Category")});
    string_fields(cat, &mut out, &["colorName"]);
    out
}

pub(super) fn create_field(fallback: &str, raw: &Value) -> Value {
    let key = ["key", "fieldId", "id", "fieldKey"]
        .iter()
        .find_map(|k| raw[k].as_str().filter(|s| !s.is_empty()))
        .unwrap_or(fallback);
    let mut field = json!({"key":key,"name":raw["name"].as_str().unwrap_or(key),"required":raw["required"]==true,"schema":{}});
    string_fields(
        &raw["schema"],
        &mut field["schema"],
        &["type", "items", "system", "custom"],
    );
    if let Some(values) = raw["allowedValues"].as_array() {
        field["allowedValues"] = values
            .iter()
            .map(|v| {
                let mut row = json!({});
                string_fields(v, &mut row, &["id", "value", "name"]);
                row
            })
            .collect();
    }
    field
}

fn summary_row(issue: &Value, key: &str, site: &str, site_id: &str) -> Result<Value, Fault> {
    let f = &issue["fields"];
    let p = &f["project"];
    let name = site.strip_prefix("https://").unwrap_or(site);
    let issue_type = issue_type(&f["issuetype"]);
    Ok(
        json!({"id":issue["id"].as_str().unwrap_or(key),"key":key,"siteId":site_id,"siteName":name,
        "title":f["summary"].as_str().ok_or(UNAVAILABLE)?,"description":"","url":format!("{site}/browse/{key}"),
        "project":{"id":p["id"].as_str().unwrap_or_default(),"key":p["key"].as_str().unwrap_or_default(),
            "name":p["name"].as_str().or_else(||p["key"].as_str()).unwrap_or_default(),"siteId":site_id,"siteName":name},
        "issueType":issue_type,"status":status(&f["status"]),"labels":[],
        "createdAt":f["created"].as_str().ok_or(UNAVAILABLE)?,"updatedAt":f["updated"].as_str().ok_or(UNAVAILABLE)?}),
    )
}

pub(super) fn issue_type(kind: &Value) -> Value {
    let mut issue_type = json!({"id":kind["id"].as_str().unwrap_or_default(),"name":kind["name"].as_str().unwrap_or("Issue")});
    string_fields(kind, &mut issue_type, &["description", "iconUrl"]);
    if let Some(subtask) = kind["subtask"].as_bool() {
        issue_type["subtask"] = subtask.into();
    }
    issue_type
}
