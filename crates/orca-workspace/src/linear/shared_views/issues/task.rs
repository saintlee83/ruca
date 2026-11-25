use super::{Account, DOCUMENT, IssueWriteTarget, Store, Value, fields, invalid, io, json, uuid};
use crate::linear::{IssueFields, shared_views::TeamRead};
use std::{
    collections::BTreeSet,
    fs::File,
    time::{Duration, Instant},
};

pub struct TaskUpdate {
    operation: &'static str,
    value: Change,
}

enum Change {
    Scalar(Value),
    Me,
    Labels {
        key: &'static str,
        selectors: Vec<String>,
    },
}

impl TaskUpdate {
    /// Parse only the operation-specific wire fields; the host parses the issue selector separately.
    pub fn parse(params: Value) -> io::Result<Self> {
        let mut obj = params
            .as_object()
            .cloned()
            .ok_or_else(|| invalid("Expected task operation"))?;
        let op = obj
            .remove("operation")
            .ok_or_else(|| invalid("Missing task operation"))?;
        let mut scalar = IssueFields::default();
        let (operation, value) = match op.as_str() {
            Some("assignee") if obj.get("assigneeMe") == Some(&Value::Bool(true)) => {
                obj.remove("assigneeMe");
                ("assignee", Change::Me)
            }
            Some("assignee") => {
                if obj.get("assigneeMe") == Some(&Value::Bool(false)) {
                    obj.remove("assigneeMe");
                }
                scalar.assignee = Some(take(&mut obj, "assigneeId")?);
                ("assignee", Change::Scalar(scalar.input()?))
            }
            Some("priority") => {
                scalar.priority = Some(take(&mut obj, "priority")?);
                ("priority", Change::Scalar(scalar.input()?))
            }
            Some("estimate") => {
                scalar.estimate = Some(take(&mut obj, "estimate")?);
                ("estimate", Change::Scalar(scalar.input()?))
            }
            Some("dueDate") => {
                scalar.due_date = Some(take(&mut obj, "dueDate")?);
                ("dueDate", Change::Scalar(scalar.input()?))
            }
            Some("labels") => {
                let key = match obj.remove("labelMode").as_ref().and_then(Value::as_str) {
                    Some("add") => "addedLabelIds",
                    Some("remove") => "removedLabelIds",
                    Some("set") => "labelIds",
                    _ => return Err(invalid("Invalid label mode")),
                };
                let selectors: Vec<String> = take(&mut obj, "labels")?;
                if selectors.is_empty()
                    || selectors.len() > 100
                    || selectors.iter().any(|s| {
                        s.trim().is_empty() || s.len() > 255 || s.chars().any(char::is_control)
                    })
                {
                    return Err(invalid("Expected one to 100 label IDs or names"));
                }
                ("labels", Change::Labels { key, selectors })
            }
            _ => return Err(invalid("Unknown task operation")),
        };
        if !obj.is_empty() {
            return Err(invalid("Unexpected task fields"));
        }
        Ok(Self { operation, value })
    }

    fn input(&self, viewer: &str, labels: &[Value]) -> io::Result<Value> {
        match &self.value {
            Change::Scalar(input) => Ok(input.clone()),
            Change::Me => Ok(json!({"assigneeId":viewer})),
            Change::Labels { key, selectors } => {
                let mut selected = BTreeSet::new();
                for selector in selectors {
                    let by_id = labels.iter().find(|v| {
                        v["id"]
                            .as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case(selector))
                    });
                    let row = if let Some(label) = by_id {
                        label
                    } else {
                        let name = selector.to_lowercase();
                        let mut matches = labels.iter().filter(|v| {
                            v["name"].as_str().is_some_and(|s| s.to_lowercase() == name)
                        });
                        let label = matches.next().ok_or(io::ErrorKind::NotFound)?;
                        if matches.next().is_some() {
                            return Err(io::ErrorKind::NotFound.into());
                        }
                        label
                    };
                    selected.insert(
                        row["id"]
                            .as_str()
                            .ok_or_else(|| invalid("Invalid team label ID"))?,
                    );
                }
                Ok(json!({*key:selected}))
            }
        }
    }
}
fn take<T: serde::de::DeserializeOwned>(
    obj: &mut serde_json::Map<String, Value>,
    key: &str,
) -> io::Result<T> {
    serde_json::from_value(
        obj.remove(key)
            .ok_or_else(|| invalid("Missing task value"))?,
    )
    .map_err(|_| invalid("Invalid task value"))
}

struct Snapshot {
    task: Value,
    label_ids: BTreeSet<String>,
}

fn snapshot(row: &Value) -> io::Result<Snapshot> {
    let missing = || invalid("Incomplete Linear task fields");
    let assignee = row.get("assignee").ok_or_else(missing)?;
    if !assignee.is_null() && !assignee["id"].as_str().is_some_and(uuid) {
        return Err(missing());
    }
    // Linear declares the response as Float and the update input as Int.
    let priority = row["priority"]
        .as_f64()
        .filter(|n| n.fract() == 0.0 && (0.0..=4.0).contains(n))
        .ok_or_else(missing)? as u8;
    let estimate = row
        .get("estimate")
        .filter(|v| v.is_null() || v.is_number())
        .ok_or_else(missing)?;
    let date = row
        .get("dueDate")
        .filter(|v| v.is_null() || v.is_string())
        .ok_or_else(missing)?;
    let connection = &row["labels"];
    let more = connection["pageInfo"]["hasNextPage"]
        .as_bool()
        .ok_or_else(missing)?;
    let mut label_ids = BTreeSet::new();
    for value in row["labelIds"].as_array().ok_or_else(missing)? {
        let id = value.as_str().filter(|s| uuid(s)).ok_or_else(missing)?;
        if !label_ids.insert(id.to_owned()) {
            return Err(missing());
        }
    }
    let nodes = connection["nodes"]
        .as_array()
        .filter(|v| v.len() <= 50)
        .ok_or_else(missing)?;
    let mut ids = BTreeSet::new();
    let mut labels = Vec::new();
    for node in nodes {
        let id = node["id"]
            .as_str()
            .filter(|s| uuid(s))
            .ok_or_else(missing)?;
        if !ids.insert(id) || !label_ids.contains(id) || !node["name"].is_string() {
            return Err(missing());
        }
        labels.push(fields(node, &["id", "name", "color"]));
    }
    if more != (ids.len() < label_ids.len()) || (more && ids.len() != 50) {
        return Err(missing());
    }
    let assignee = if assignee.is_null() {
        Value::Null
    } else {
        fields(assignee, &["id", "displayName", "avatarUrl"])
    };
    let task = json!({"assignee": assignee, "priority": priority, "estimate": estimate, "dueDate": date, "labels": labels});
    Ok(Snapshot { task, label_ids })
}

fn matches(snapshot: &Snapshot, input: &Value) -> bool {
    let row = &snapshot.task;
    let (key, value) = input.as_object().unwrap().iter().next().unwrap();
    match key.as_str() {
        "assigneeId" => row["assignee"]["id"] == *value,
        "estimate" if !value.is_null() => row["estimate"].as_f64() == value.as_f64(),
        "addedLabelIds" | "removedLabelIds" | "labelIds" => {
            let existing = &snapshot.label_ids;
            let selected: BTreeSet<_> = value
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            match key.as_str() {
                "addedLabelIds" => selected.is_subset(existing),
                "removedLabelIds" => existing.is_disjoint(&selected),
                _ => *existing == selected,
            }
        }
        key => row.get(key) == Some(value),
    }
}

impl Account {
    pub fn update_issue_task(
        &self,
        store: &Store,
        target: IssueWriteTarget<'_>,
        change: &TaskUpdate,
        hold: impl FnOnce() -> io::Result<Option<File>>,
    ) -> io::Result<Value> {
        let start = Instant::now();
        self.with_client(store, |client| {
            let read = |selector: &str, expected: Option<(&str, &str)>| {
                let mut data =
                    client.request(DOCUMENT, "IssueTaskTarget", json!({"id": selector}))?;
                let row = data["issue"].take();
                if !target.permits(&self.name, self.organization(&data)?, &row)
                    || expected.is_some_and(|(issue, team)| {
                        row["id"] != issue || row["team"]["id"] != team
                    })
                {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                if !row["team"]["id"].as_str().is_some_and(uuid)
                    || !row["identifier"].is_string()
                    || !row["url"].is_string()
                {
                    return Err(invalid("Invalid Linear issue identity"));
                }
                Ok(row)
            };
            let first = read(target.lookup(), None)?;
            let issue = first["id"].as_str().unwrap();
            let team = first["team"]["id"].as_str().unwrap();
            let labels = if matches!(change.value, Change::Labels { .. }) {
                self.fetch_teams(client, TeamRead::Labels(team))?
            } else {
                Vec::new()
            };
            let input = change.input(&self.viewer, &labels)?;
            let row = read(issue, Some((issue, team)))?;
            let previous = snapshot(&row)?;
            let already = matches(&previous, &input);
            let issue_ref = fields(&row, &["id", "identifier", "url"]);
            let ensure_public = |value: &Value| {
                if client
                    .authorization
                    .to_str()
                    .is_ok_and(|token| value.to_string().contains(token))
                {
                    return Err(invalid("Unexpected credential in Linear reply"));
                }
                Ok(())
            };
            ensure_public(&issue_ref)?;
            ensure_public(&previous.task)?;
            let _selection = hold()?;
            self.check(store)?;
            let current = if already {
                previous.task.clone()
            } else {
                if start.elapsed() >= Duration::from_secs(110) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                // Submit once. The same read verifies the resulting fields even if the reply is lost.
                let _reply = client.request(
                    DOCUMENT,
                    "UpdatePinnedIssueTask",
                    json!({"id": issue, "input": input}),
                );
                let after = read(issue, Some((issue, team)))
                    .and_then(|row| snapshot(&row))
                    .map_err(|_| io::Error::other("Could not confirm the task update"))?;
                ensure_public(&after.task)?;
                if !matches(&after, &input) {
                    return Err(io::Error::other("Linear did not confirm the task update"));
                }
                after.task
            };
            let result = json!({
                "issue": issue_ref, "operation": change.operation,
                "previous": previous.task, "current": current,
                "meta": {"workspaceId": self.workspace, "alreadySet": already}
            });
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    #[test]
    fn null_requires_an_explicit_clear_and_invalid_values_never_reach_linear() {
        for wire in [
            json!({"operation":"assignee"}),
            json!({"operation":"assignee","assigneeMe":true,"assigneeId":null}),
            json!({"operation":"estimate"}),
            json!({"operation":"estimate","estimate":-1}),
            json!({"operation":"estimate","estimate":1.5}),
            json!({"operation":"priority","priority":5}),
            json!({"operation":"dueDate","dueDate":"2025-02-29"}),
            json!({"operation":"dueDate","dueDate":null,"projectId":A}),
        ] {
            assert!(TaskUpdate::parse(wire.clone()).is_err(), "{wire}");
        }
        assert_eq!(
            TaskUpdate::parse(json!({"operation":"dueDate","dueDate":null}))
                .unwrap()
                .input(A, &[])
                .unwrap(),
            json!({"dueDate":null})
        );
        assert_eq!(
            TaskUpdate::parse(json!({"operation":"assignee","assigneeMe":true}))
                .unwrap()
                .input(A, &[])
                .unwrap(),
            json!({"assigneeId":A})
        );
    }
    #[test]
    fn incremental_labels_preserve_unrelated_edits_and_ambiguous_names_cannot_write() {
        let catalog = [
            json!({"id":A,"name":"Queue"}),
            json!({"id":B,"name":"Queue"}),
        ];
        let op = |m: &str, s: &str| {
            TaskUpdate::parse(json!({"operation":"labels","labelMode":m,"labels":[s]})).unwrap()
        };
        assert!(op("add", "queue").input(A, &catalog).is_err());
        let row = Snapshot {
            task: json!({"labels":catalog}),
            label_ids: [A, B].map(str::to_owned).into(),
        };
        let add = op("add", A).input(A, &catalog).unwrap();
        assert_eq!(add, json!({"addedLabelIds":[A]}));
        assert!(matches(&row, &add));
        let remove = op("remove", A).input(A, &catalog).unwrap();
        assert!(!matches(&row, &remove));
        assert!(matches(
            &Snapshot {
                task: json!({"labels":[catalog[1]]}),
                label_ids: [B.to_owned()].into()
            },
            &remove
        ));
        assert!(!matches(&row, &op("set", A).input(A, &catalog).unwrap()));
    }
    #[test]
    fn a_label_beyond_the_display_page_can_be_added_or_removed_idempotently() {
        let labels: Vec<_> = (1..=125)
            .map(|n| uuid::Uuid::from_u128(n).to_string())
            .collect();
        let cards: Vec<_> = labels
            .iter()
            .take(50)
            .map(|id| json!({"id": id,"name":"item"}))
            .collect();
        let mut row = json!({"assignee":null,"priority":0.0,"estimate":null,"dueDate":null,"labelIds":labels,"labels":{"nodes":cards,"pageInfo":{"hasNextPage":true}}});
        let result = snapshot(&row).unwrap();
        assert_eq!(result.task["labels"].as_array().unwrap().len(), 50);
        assert!(matches(&result, &json!({"addedLabelIds":[labels[124]]})));
        assert!(!matches(&result, &json!({"removedLabelIds":[labels[124]]})));
        row["labelIds"] = json!([A]);
        assert!(snapshot(&row).is_err());
    }
    #[test]
    fn truncated_or_missing_snapshot_cannot_confirm_a_clear() {
        let mut row = json!({"assignee":null,"priority":0,"estimate":null,"dueDate":null,"labelIds":[],"labels":{"nodes":[],"pageInfo":{"hasNextPage":false}}});
        assert!(matches(
            &snapshot(&row).unwrap(),
            &json!({"assigneeId":null})
        ));
        row["priority"] = json!(2.0);
        assert!(matches(&snapshot(&row).unwrap(), &json!({"priority":2})));
        row["priority"] = json!(2.5);
        assert!(snapshot(&row).is_err());
        row["priority"] = json!(0);
        row["labels"]["pageInfo"]["hasNextPage"] = true.into();
        assert!(snapshot(&row).is_err());
        row["labels"]["pageInfo"]["hasNextPage"] = false.into();
        row.as_object_mut().unwrap().remove("dueDate");
        assert!(snapshot(&row).is_err());
    }
}
