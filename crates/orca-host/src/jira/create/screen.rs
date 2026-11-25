//! The create dialog submits its assignee and populated required fields from the live screen.
use super::super::{Fault, INVALID, UNAVAILABLE, connection, issue_reads, numeric_id};
use serde_json::{Map, Value};

pub(super) fn standard_keys(fields: &Map<String, Value>) -> Result<Vec<String>, Fault> {
    let mut keys = Vec::new();
    for key in fields.keys() {
        if let Some(id) = key.strip_prefix("customfield_") {
            if !numeric_id(id) {
                return Err(INVALID);
            }
        } else {
            if matches!(
                key.as_str(),
                "project" | "issuetype" | "summary" | "description"
            ) || key.len() > 128
                || !key.starts_with(|c: char| c.is_ascii_alphabetic())
                || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return Err(INVALID);
            }
            keys.push(key.clone());
        }
    }
    Ok(keys)
}

pub(super) fn field(fallback: &str, raw: &Value) -> Value {
    let mut row = issue_reads::create_field(fallback, raw);
    let key = &row["key"];
    let consistent = (fallback.is_empty() || key == fallback)
        && ["key", "fieldId", "id", "fieldKey"]
            .iter()
            .all(|k| raw.get(*k).is_none_or(|v| v == key));
    let settable = raw.get("operations").is_none_or(|ops| {
        ops.as_array()
            .is_some_and(|ops| ops.iter().any(|v| v == "set"))
    });
    row["screenWritable"] = (consistent
        && settable
        && raw["schema"].is_object()
        && raw["schema"]["custom"].is_null()
        && raw["schema"].get("system").is_none_or(|v| v == key))
    .into();
    row
}

fn user(value: &Value, key: &str) -> bool {
    let id = value.as_str().or_else(|| {
        let fields = value.as_object()?;
        (fields.len() == 1)
            .then(|| fields.get(key)?.as_str())
            .flatten()
    });
    id.is_some_and(|id| connection::account_id(id).is_ok())
}
fn choice(value: &Value, choices: &[Value]) -> bool {
    let Some(fields) = value.as_object().filter(|fields| fields.len() == 1) else {
        return false;
    };
    ["id", "value", "name"].iter().any(|key| {
        fields.get(*key).and_then(Value::as_str).is_some_and(|v| {
            !v.is_empty() && choices.iter().any(|row| row[*key].as_str() == Some(v))
        })
    })
}

// The pinned create dialog represents multi-line text as plain ADF paragraphs.
fn plain_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_owned());
    }
    if value["type"] != "doc" || value["version"] != 1 {
        return None;
    }
    let lines: Option<Vec<_>> = value["content"]
        .as_array()?
        .iter()
        .map(|p| {
            if p["type"] != "paragraph" {
                return None;
            }
            let children = p["content"].as_array()?;
            match &children[..] {
                [] => Some(""),
                [text] if text["type"] == "text" && text.get("marks").is_none() => {
                    text["text"].as_str()
                }
                _ => None,
            }
        })
        .collect();
    Some(lines?.join("\n"))
}

pub(super) fn validate(
    metadata: &Value,
    keys: &[String],
    values: &Map<String, Value>,
    users: &mut Vec<String>,
    server: bool,
) -> Result<Vec<(String, String)>, Fault> {
    let mut text_fields = Vec::new();
    let rows = metadata.as_array().ok_or(UNAVAILABLE)?;
    for key in keys {
        let row = rows.iter().find(|row| row["key"] == *key).ok_or(INVALID)?;
        if row["screenWritable"] != true || (key != "assignee" && row["required"] != true) {
            return Err(INVALID);
        }
        let schema = &row["schema"];
        let kind = schema["type"].as_str().ok_or(INVALID)?;
        let is_array = kind == "array";
        let scalar = if is_array {
            schema["items"].as_str().ok_or(INVALID)?
        } else {
            kind
        };
        let picked = users.contains(key);
        if (key == "assignee" && kind != "user") || (picked && scalar != "user") {
            return Err(INVALID);
        }
        let value = &values[key];
        if !is_array && (key == "environment" && kind == "string" || kind == "textarea") {
            let text = plain_text(value)
                .filter(|v| !v.trim().is_empty() && v.len() <= 65536 && !v.contains('\0'))
                .ok_or(INVALID)?;
            text_fields.push((key.clone(), text));
            continue;
        }
        let items = if is_array {
            value
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or(INVALID)?
                .as_slice()
        } else {
            std::slice::from_ref(value)
        };
        let choices = row["allowedValues"].as_array().filter(|a| !a.is_empty());
        let valid = items.iter().all(|item| {
            if scalar == "user" {
                user(item, if server { "name" } else { "accountId" })
            } else if let Some(choices) = choices {
                choice(item, choices)
            } else if scalar == "number" {
                item.is_number()
            } else {
                matches!(scalar, "string" | "date" | "datetime" | "url")
                    && item
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0'))
            }
        });
        if !valid {
            return Err(INVALID);
        }
        if scalar == "user" && !picked {
            users.push(key.clone());
        }
    }
    Ok(text_fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn system_fields_follow_the_selected_screen_and_user_cardinality() {
        let fields = json!({"assignee":"acct","components":[{"id":"3"}],"reviewers":["a","b"],"environment":"first\nsecond","customfield_8":"prior"});
        let values = fields.as_object().unwrap();
        let keys = standard_keys(values).unwrap();
        let rows = json!([
            field(
                "assignee",
                &json!({"schema":{"system":"assignee","type":"user"}})
            ),
            field(
                "components",
                &json!({"required":true,"operations":["set"],"schema":{"type":"array","items":"component"},"allowedValues":[{"id":"3"}]})
            ),
            field(
                "reviewers",
                &json!({"required":true,"schema":{"type":"array","items":"user"}})
            ),
            field(
                "environment",
                &json!({"required":true,"schema":{"system":"environment","type":"string"}})
            )
        ]);
        let mut users = vec!["customfield_8".to_owned()];
        let text = validate(&rows, &keys, values, &mut users, false).unwrap();
        assert_eq!(users, ["customfield_8", "assignee", "reviewers"]);
        assert_eq!(
            text,
            [("environment".to_owned(), "first\nsecond".to_owned())]
        );
        for (key, value) in [
            ("components", json!([{"id":"33"}])),
            ("reviewers", json!("a")),
            ("assignee", json!({"name":"wrong-platform"})),
        ] {
            let mut bad = values.clone();
            bad.insert(key.into(), value);
            assert!(validate(&rows, &keys, &bad, &mut Vec::new(), false).is_err());
        }
        let mut mismatch = rows.clone();
        mismatch[1]["required"] = false.into();
        assert!(validate(&mismatch, &keys, values, &mut Vec::new(), true).is_err());
    }

    #[test]
    fn overrides_inconsistent_metadata_and_unsupported_rich_content_are_refused() {
        for k in [
            "project",
            "issuetype",
            "summary",
            "description",
            "customfield_bad",
        ] {
            assert!(standard_keys(json!({(k):"x"}).as_object().unwrap()).is_err());
        }
        for bad in [
            json!({"schema":{"type":"user","custom":"plugin:user"}}),
            json!({"schema":{"type":"user","system":"reporter"}}),
            json!({"schema":{"type":"user"},"key":"customfield_1"}),
            json!({"schema":{"type":"user"},"operations":["add"]}),
        ] {
            assert_eq!(field("assignee", &bad)["screenWritable"], false);
        }
        assert_eq!(plain_text(&json!({"type":"doc","version":1,"content":[{"type":"paragraph","content":[{"type":"text","text":"a"}]},{"type":"paragraph","content":[]}]})).as_deref(),Some("a\n"));
        assert_eq!(
            plain_text(
                &json!({"type":"doc","version":1,"content":[{"type":"media","content":[]}]})
            ),
            None
        );
    }
}
