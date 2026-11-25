use super::{Fault, Grant, INVALID, UNAVAILABLE, comment, get, pin_resource};
use anyhow::{Result, ensure};
use orca_workspace::jira::Jira;
use reqwest::{Client, Request};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) struct Transition {
    pub destination: comment::Destination,
    pub status: String,
}

pub(super) fn destinations(
    api: &Jira,
    client: &Client,
    inputs: &[String],
) -> Result<BTreeMap<(String, String), Transition>> {
    ensure!(
        inputs.len() <= 384 && inputs.len().is_multiple_of(3),
        "Approve at most 128 Jira transitions"
    );
    let mut allowed = BTreeMap::new();
    for parts in inputs.chunks_exact(3) {
        let (id, status) = parts[2]
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("Use TRANSITION_ID=STATUS_ID"))?;
        ensure!(
            super::numeric_id(id) && super::numeric_id(status),
            "Expected numeric Jira transition and destination status IDs"
        );
        let (key, destination) = comment::Destination::open(api, client, &parts[0], &parts[1])?;
        ensure!(
            allowed
                .insert(
                    (key, id.to_owned()),
                    Transition {
                        destination,
                        status: status.to_owned()
                    }
                )
                .is_none(),
            "Duplicate Jira transition approval"
        );
    }
    Ok(allowed)
}

impl Grant {
    pub(super) async fn check_transition(
        &self,
        mut request: Request,
        issue: &Value,
        id: &str,
        status: &str,
    ) -> Result<(), Fault> {
        pin_resource(&mut request, issue, "transitions")?;
        request
            .url_mut()
            .query_pairs_mut()
            .append_pair("expand", "transitions.fields");
        available(&get(&self.client, request).await?, id, status)
    }
}

fn available(body: &Value, id: &str, status: &str) -> Result<(), Fault> {
    let mut found = body["transitions"]
        .as_array()
        .ok_or(UNAVAILABLE)?
        .iter()
        .filter(|t| t["id"] == id);
    let row = found.next().ok_or(INVALID)?;
    if found.next().is_some() || row["to"]["id"] != status || row["isAvailable"] == false {
        return Err(INVALID);
    }
    // The state-only permission never supplies arbitrary transition-screen fields.
    let fields = row["fields"].as_object().ok_or(UNAVAILABLE)?;
    if fields
        .values()
        .any(|f| f["required"].as_bool() != Some(false) && f["hasDefaultValue"] != true)
    {
        return Err((
            "jira_transition_fields_required",
            "The selected transition requires additional fields",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transition_must_be_available_unique_and_usable_without_extra_input() {
        let row = json!({"id":"8","to":{"id":"6"},"fields":{}});
        let check = |rows: Value| available(&json!({"transitions":rows}), "8", "6");
        assert!(check(json!([row])).is_ok());
        assert!(check(json!([row, row])).is_err());
        assert!(check(json!([])).is_err());
        for (key, value) in [
            ("to", json!({"id":"9"})),
            ("isAvailable", json!(false)),
            ("fields", Value::Null),
            ("fields", json!({"resolution":{"required":true}})),
        ] {
            let mut invalid = row.clone();
            invalid[key] = value;
            assert!(check(json!([invalid])).is_err());
        }
        let mut defaulted = row;
        defaulted["fields"] = json!({"resolution":{"required":true,"hasDefaultValue":true}});
        assert!(check(json!([defaulted])).is_ok());
    }
}
