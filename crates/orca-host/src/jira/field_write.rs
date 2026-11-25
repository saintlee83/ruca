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
                            .filter(|s| {
                                !s.is_empty()
                                    && s.len() <= 40
                                    && s.bytes().all(|b| b.is_ascii_digit())
                            })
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

impl Grant {
    pub(crate) async fn write_fields(&self, params: Value) -> Result<Value, Fault> {
        if self.field_writes.is_empty() {
            return Err(DENIED);
        }
        let p: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        if p.site_id
            .as_deref()
            .is_some_and(|s| s != self.site && Some(s) != self.cloud.as_deref())
        {
            return Err(DENIED);
        }
        let key = p.key.trim().to_ascii_uppercase();
        let dest = self.field_writes.get(&key).ok_or(DENIED)?;
        let change = Changes::parse(&p.updates)?;
        let _permit = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let deadline = Instant::now() + Duration::from_secs(55);
        let read = || self.write_target(dest, &key, "summary,labels,priority", deadline);
        let before = read().await?;
        if change.matches(&before) {
            return Ok(json!({"ok":true}));
        }
        let mut put = dest.request.try_clone().ok_or(UNAVAILABLE)?;
        pin_resource(&mut put, &before, "")?;
        *put.method_mut() = Method::PUT;
        put.headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        *put.body_mut() = Some(
            serde_json::to_vec(&change.payload())
                .map_err(|_| INVALID)?
                .into(),
        );
        self.current_write_payload(None).await?;
        if Instant::now() >= deadline {
            return Err(UNAVAILABLE);
        }
        // A lost response can follow a successful write. Read back the pinned issue once.
        drop(self.client.execute(put).await);
        let confirmed = self
            .write_target(
                dest,
                &key,
                "summary,labels,priority",
                Instant::now() + Duration::from_secs(55),
            )
            .await;
        Ok(
            if confirmed.as_ref().is_ok_and(|after| change.matches(after)) {
                json!({"ok":true})
            } else {
                json!({"ok":false,"error":"Could not confirm the Jira fields. Check the issue before retrying."})
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
