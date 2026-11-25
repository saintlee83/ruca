use super::{BUSY, DENIED, Fault, Grant, INVALID, UNAVAILABLE, pin_resource};
use reqwest::{
    Method,
    header::{CONTENT_TYPE, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use tokio::time::{Duration, Instant};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    site_id: Option<String>,
    key: String,
    updates: Value,
}

fn labels(value: &Value) -> Option<BTreeSet<&str>> {
    let rows = value.as_array()?;
    rows.iter().map(Value::as_str).collect()
}
fn checked_labels(v: &Value) -> Result<BTreeSet<&str>, Fault> {
    let rows = labels(v).ok_or(INVALID)?;
    if rows.len() > 128
        || rows.iter().any(|s| {
            s.is_empty() || s.len() > 255 || s.chars().any(|c| c.is_control() || c.is_whitespace())
        })
    {
        return Err(INVALID);
    }
    Ok(rows)
}

struct Changes<'a> {
    fields: Map<String, Value>,
    add: BTreeSet<&'a str>,
    remove: BTreeSet<&'a str>,
}

impl<'a> Changes<'a> {
    fn parse(input: &'a Value) -> Result<Self, Fault> {
        let mut fields = Map::new();
        let mut add = BTreeSet::new();
        let mut remove = BTreeSet::new();
        let values = input.as_object().ok_or(INVALID)?;
        if input.to_string().len() > 16 * 1024 {
            return Err(INVALID);
        }
        for (key, value) in values {
            match key.as_str() {
                "title" => {
                    let title = value
                        .as_str()
                        .filter(|s| {
                            !s.trim().is_empty()
                                && s.chars().count() <= 255
                                && !s.chars().any(char::is_control)
                        })
                        .ok_or(INVALID)?;
                    fields.insert("summary".into(), title.into());
                }
                "priorityId" => {
                    let priority = if value.is_null() {
                        Value::Null
                    } else {
                        let id = value
                            .as_str()
                            .filter(|s| super::numeric_id(s))
                            .ok_or(INVALID)?;
                        json!({"id":id})
                    };
                    fields.insert("priority".into(), priority);
                }
                "labels" if !values.contains_key("labelOperations") => {
                    fields.insert("labels".into(), json!(checked_labels(value)?));
                }
                "labelOperations" if !values.contains_key("labels") => {
                    for (op, list) in value.as_object().ok_or(INVALID)? {
                        match op.as_str() {
                            "add" => add = checked_labels(list)?,
                            "remove" => remove = checked_labels(list)?,
                            _ => return Err(INVALID),
                        }
                    }
                }
                _ => return Err(INVALID),
            }
        }
        if fields.is_empty() && add.is_empty() && remove.is_empty() || !add.is_disjoint(&remove) {
            return Err(INVALID);
        }
        Ok(Self {
            fields,
            add,
            remove,
        })
    }
    fn payload(&self) -> Value {
        let mut body = json!({"fields":self.fields});
        let ops: Vec<_> = self
            .add
            .iter()
            .map(|s| json!({"add":s}))
            .chain(self.remove.iter().map(|s| json!({"remove":s})))
            .collect();
        if !ops.is_empty() {
            body["update"] = json!({"labels":ops});
        }
        body
    }
    fn matches(&self, issue: &Value) -> bool {
        let fields = &issue["fields"];
        let all = self.fields.iter().all(|(k, want)| {
            let Some(value) = fields.get(k) else {
                return false;
            };
            match k.as_str() {
                "labels" => labels(value).is_some_and(|v| Some(v) == labels(want)),
                "priority" if !want.is_null() => value["id"] == want["id"],
                _ => value == want,
            }
        });
        all && (self.add.is_empty() && self.remove.is_empty()
            || labels(&fields["labels"])
                .is_some_and(|v| self.add.is_subset(&v) && self.remove.is_disjoint(&v)))
    }
}

enum Edit<'a> {
    Fields(Changes<'a>),
    Transition {
        id: String,
        status: &'a str,
        fields: Map<String, Value>,
        comment: Option<String>,
    },
    Assignee {
        property: &'static str,
        user: Option<String>,
    },
}

impl Edit<'_> {
    fn has_transition_details(&self) -> bool {
        matches!(self,Self::Transition {fields,comment,..} if !fields.is_empty() || comment.is_some())
    }
    fn lookup_fields(&self) -> &'static str {
        match self {
            Self::Fields(_) => "summary,labels,priority",
            Self::Assignee { .. } => "assignee",
            Self::Transition { .. } => "status",
        }
    }
    fn matches(&self, issue: &Value) -> bool {
        match self {
            Self::Fields(c) => c.matches(issue),
            Self::Transition { status, .. } => {
                issue["fields"]["status"]["id"].as_str() == Some(*status)
            }
            Self::Assignee { property, user } => {
                issue["fields"]
                    .get("assignee")
                    .is_some_and(|value| match user {
                        Some(id) => value[*property].as_str() == Some(id),
                        None => value.is_null(),
                    })
            }
        }
    }
    fn request(&self) -> (&'static str, Value) {
        match self {
            Self::Fields(c) => ("", c.payload()),
            Self::Transition { id, fields, .. } => {
                let mut payload = json!({"transition":{"id":id}});
                if !fields.is_empty() {
                    payload["fields"] = json!(fields);
                }
                ("transitions", payload)
            }
            Self::Assignee { property, user } => ("assignee", json!({(*property):user})),
        }
    }
}

impl Grant {
    async fn apply_edit(
        &self,
        key: &str,
        target: &super::comment::Destination,
        edit: Edit<'_>,
        deadline: Instant,
    ) -> Result<bool, Fault> {
        let read = || self.write_target(target, key, edit.lookup_fields(), deadline);
        let before = read().await?;
        if edit.matches(&before) {
            // A status alone cannot prove that a previous transition submitted the same fields or comment.
            return Ok(!edit.has_transition_details());
        }
        let mut request = target.request.try_clone().ok_or(UNAVAILABLE)?;
        let (subresource, mut payload) = edit.request();
        pin_resource(&mut request, &before, subresource)?;
        *request.method_mut() = if let Edit::Transition {
            id,
            status,
            fields,
            comment,
        } = &edit
        {
            self.check_transition(
                target.request.try_clone().ok_or(UNAVAILABLE)?,
                &before,
                id,
                status,
                fields,
                comment.is_some(),
            )
            .await?;
            if let Some(text) = comment {
                let body = self.current_write_payload(Some(text.to_owned())).await?;
                payload["update"] = json!({"comment":[{"add":{"body":body}}]});
            }
            Method::POST
        } else {
            Method::PUT
        };
        request
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        *request.body_mut() = Some(serde_json::to_vec(&payload).map_err(|_| INVALID)?.into());
        self.current_write_payload(None).await?;
        if Instant::now() >= deadline {
            return Err(UNAVAILABLE);
        }
        // A lost response may follow a committed change. Confirm the requested state once.
        let accepted = self
            .client
            .execute(request)
            .await
            .is_ok_and(|r| r.status() == reqwest::StatusCode::NO_CONTENT);
        let confirmed = self
            .write_target(
                target,
                key,
                edit.lookup_fields(),
                Instant::now() + Duration::from_secs(55),
            )
            .await
            .is_ok_and(|issue| edit.matches(&issue));
        Ok(confirmed && (accepted || !edit.has_transition_details()))
    }

    pub(crate) fn can_comment_on_transition(&self) -> bool {
        !self.transitions.is_empty() && !self.comments.is_empty()
    }
    pub(crate) async fn write_fields(&self, params: Value) -> Result<Value, Fault> {
        if self.field_writes.is_empty()
            && self.assignments.is_empty()
            && self.transitions.is_empty()
        {
            return Err(DENIED);
        }
        let mut p: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        if p.site_id
            .as_deref()
            .is_some_and(|s| s != self.site && Some(s) != self.cloud.as_deref())
        {
            return Err(DENIED);
        }
        let key = p.key.trim().to_ascii_uppercase();
        let input = p.updates.as_object_mut().ok_or(INVALID)?;
        let assignment = input.remove("assigneeAccountId");
        let transition = input.remove("transitionId");
        let fields = input.remove("transitionFields");
        let comment = input.remove("transitionComment");
        if transition.is_none() && (fields.is_some() || comment.is_some()) {
            return Err(INVALID);
        }
        let has_fields = !input.is_empty();
        if !has_fields && assignment.is_none() && transition.is_none() {
            return Err(INVALID);
        }
        let mut edits = Vec::with_capacity(3);
        if has_fields {
            let dest = self.field_writes.get(&key).ok_or(DENIED)?;
            edits.push((dest, Edit::Fields(Changes::parse(&p.updates)?)));
        }
        if let Some(value) = assignment {
            let dest = self.assignments.get(&key).ok_or(DENIED)?;
            let user = if value.is_null() {
                None
            } else {
                Some(
                    super::connection::account_id(value.as_str().ok_or(INVALID)?)
                        .map_err(|_| INVALID)?,
                )
            };
            let property = if self.is_server() {
                "name"
            } else {
                "accountId"
            };
            edits.push((dest, Edit::Assignee { property, user }));
        }
        let _transition_guard;
        if let Some(transition) = transition {
            let id = transition
                .as_str()
                .filter(|v| super::numeric_id(v))
                .ok_or(INVALID)?
                .to_string();
            let approved = self
                .transitions
                .get(&(key.clone(), id.clone()))
                .ok_or(DENIED)?;
            let fields = match fields {
                None => Map::new(),
                Some(Value::Object(fields))
                    if fields.len() <= 64
                        && serde_json::to_vec(&fields).map_err(|_| INVALID)?.len() <= 16384 =>
                {
                    fields
                }
                _ => return Err(INVALID),
            };
            if fields.keys().any(|k| !approved.fields.contains(k)) {
                return Err(DENIED);
            }
            let comment = match comment {
                None => None,
                Some(Value::String(v)) if v.len() <= 65536 && !v.contains('\0') => {
                    let text = v.trim();
                    if text.is_empty() {
                        None
                    } else {
                        let authorization = self.comments.get(&key).ok_or(DENIED)?;
                        if !authorization.same_identity(&approved.destination) {
                            return Err(DENIED);
                        }
                        Some(text.to_owned())
                    }
                }
                _ => return Err(INVALID),
            };
            // Reserve the issue before any mixed edit or status read can reach Jira.
            _transition_guard = approved.in_flight.try_lock().map_err(|_| BUSY)?;
            edits.push((
                &approved.destination,
                Edit::Transition {
                    id,
                    status: &approved.status,
                    fields,
                    comment,
                },
            ));
        }
        if edits
            .iter()
            .skip(1)
            .any(|(dest, _)| !dest.same_identity(edits[0].0))
        {
            return Err(DENIED);
        }
        let _permit = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut completed = false;
        for (dest, edit) in edits {
            match self.apply_edit(&key, dest, edit, deadline).await {
                Ok(true) => completed = true,
                Err(e) if !completed => return Err(e),
                _ => {
                    return Ok(
                        json!({"ok":false,"error":"Could not confirm all requested Jira changes. Check the issue before retrying."}),
                    );
                }
            }
        }
        Ok(json!({"ok":true}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cloud_and_data_center_use_their_own_assignee_identity() {
        for property in ["accountId", "name"] {
            let who = Edit::Assignee {
                property,
                user: Some("selected".into()),
            };
            assert_eq!(who.request(), ("assignee", json!({(property):"selected"})));
            assert!(who.matches(&json!({"fields":{"assignee":{(property):"selected"}}})));
            assert!(!who.matches(&json!({"fields":{"assignee":{"displayName":"selected"}}})));
            let clear = Edit::Assignee {
                property,
                user: None,
            };
            assert_eq!(clear.request(), ("assignee", json!({(property):null})));
            assert!(clear.matches(&json!({"fields":{"assignee":null}})));
            assert!(!clear.matches(&json!({"fields":{}})));
        }
    }
    #[test]
    fn partial_labels_preserve_concurrent_edits_and_priority_clear_requires_evidence() {
        let input =
            json!({"labelOperations":{"add":["fix","fix"],"remove":["stale"]},"priorityId":null});
        let c = Changes::parse(&input).unwrap();
        assert_eq!(
            c.payload(),
            json!({"fields":{"priority":null},"update":{"labels":[{"add":"fix"},{"remove":"stale"}]}})
        );
        assert!(c.matches(&json!({"fields":{"priority":null,"labels":["concurrent","fix"]}})));
        assert!(!c.matches(&json!({"fields":{"labels":["fix"]}})));
        for bad in [
            json!({"labels":[],"labelOperations":{}}),
            json!({"labelOperations":{"add":["x"],"remove":["x"]}}),
            json!({"assigneeAccountId":"other"}),
            json!({"labels":["two words"]}),
        ] {
            assert!(Changes::parse(&bad).is_err());
        }
    }
}
