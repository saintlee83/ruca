//! Change one cell of the project table on screen. The API URL and token are
//! resolved once and used for the checks, the write and the read after it.
use super::{
    Reader, Request, Target, Value,
    fields::{Edit, Phase, pin},
    invalid, io,
};
use crate::github::{people::changed, projects::FieldValue};
use std::path::Path;

const ACCESS: &str = "The selected GitHub account needs permission to edit this project and a token with the project scope, or with read and write access to Projects.";

#[derive(Clone)]
pub struct CellEdit {
    pub host: String,
    pub owner: String,
    pub owner_type: String,
    pub number: u32,
    /// Node IDs from the table the user saw.
    pub project: String,
    pub item: String,
    pub field: String,
    /// The text, number, date, option ID or iteration ID on screen. Null when empty.
    pub seen: Value,
    /// None clears the field.
    pub value: Option<FieldValue>,
    /// The account that read the table, which is the one that may change it.
    pub reader: Option<Reader>,
}

impl CellEdit {
    /// Sends at most one change. An error says whether it was made.
    pub fn run(&self, path: &Path) -> io::Result<()> {
        let now = Target::selection(path)?;
        if now.target.web.strip_prefix("https://") != Some(self.host.as_str()) {
            return Err(invalid(
                "The selected GitHub host changed, so nothing was sent. Choose the project again.",
            ));
        }
        let read = self.reader.as_ref().map(|reader| &*reader.selection);
        if read != Some(&now) {
            return Err(changed());
        }
        self.run_at(&now.target.base, now.token.as_deref(), || {
            Target::selection(path).is_ok_and(|latest| latest == now)
        })
    }

    fn run_at(
        &self,
        base: &str,
        token: Option<&str>,
        still_selected: impl Fn() -> bool,
    ) -> io::Result<()> {
        let denied = |message: String| io::Error::new(io::ErrorKind::PermissionDenied, message);
        if token.is_none() {
            return Err(denied(format!("Nothing was sent. {ACCESS}")));
        }
        let request = Request::list(&self.owner, &self.owner_type, self.number, Some(&self.host))?;
        let unsent = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound => invalid(
                "The project, item or field is no longer available to the selected account, so nothing was sent. Refresh the project.",
            ),
            kind => io::Error::new(
                kind,
                format!("Could not check this item, so nothing was sent. {error}"),
            ),
        };
        let identity = pin(base, token, &request).map_err(|error| {
            if error.kind() == io::ErrorKind::PermissionDenied {
                denied(format!(
                    "GitHub denied access, so nothing was sent. {ACCESS}"
                ))
            } else {
                unsent(error)
            }
        })?;
        if identity.project_id() != self.project {
            return Err(invalid(
                "This is no longer the project you opened, so nothing was sent. Choose the project again.",
            ));
        }
        let edit = Edit {
            item: &self.item,
            field: &self.field,
            value: self.value.as_ref(),
        };
        let mut phase = Phase::Unsent;
        let result = edit.attempt(
            base,
            token,
            &request,
            &identity,
            || still_selected().then_some(()).ok_or_else(changed),
            Some(&self.seen),
            &mut phase,
        );
        let Err(error) = result else {
            return Ok(());
        };
        Err(match phase {
            // GitHub named the updated item. Only the read after it failed.
            Phase::Accepted => return Ok(()),
            Phase::Unsent if !still_selected() => changed(),
            Phase::Unsent => unsent(error),
            Phase::Conflict => invalid(
                "This item changed on GitHub after you opened it, so nothing was sent. Refresh the project to see its current value.",
            ),
            Phase::Refused if error.kind() == io::ErrorKind::PermissionDenied => {
                denied(format!("GitHub refused this change. {ACCESS}"))
            }
            Phase::Refused => io::Error::other(format!("GitHub refused this change. {error}")),
            Phase::Differs => io::Error::other(
                "GitHub does not show this change. Refresh the project before you try again.",
            ),
            Phase::Sent => io::Error::other(
                "GitHub's reply was lost, so it is unknown whether this field was changed. Refresh the project before you try again.",
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{Request as Sent, serve};
    use serde_json::json;

    fn edit(seen: Value, value: Option<FieldValue>) -> CellEdit {
        CellEdit {
            host: "github.com".into(),
            owner: "acme".into(),
            owner_type: "organization".into(),
            number: 7,
            project: "P".into(),
            item: "I".into(),
            field: "F".into(),
            seen,
            value,
            reader: None,
        }
    }

    fn option(id: &str) -> Option<FieldValue> {
        Some(FieldValue::SingleSelectOptionId(id.into()))
    }

    /// The project, field and item as one reply that serves every read.
    fn state(option: Option<&str>, stamp: &str) -> Value {
        let cells = option.map(|id| json!({"__typename":"ProjectV2ItemFieldSingleSelectValue","field":{"id":"F"},"optionId":id}));
        json!({"data":{"viewer":{"id":"V"},
            "repositoryOwner":{"id":"O","login":"Acme","__typename":"Organization","projectV2":{"id":"P","number":7,"viewerCanUpdate":true}},
            "field":{"id":"F","dataType":"SINGLE_SELECT","project":{"id":"P"},"options":[{"id":"todo"},{"id":"done"}]},
            "item":{"id":"I","project":{"id":"P"},"updatedAt":stamp,
                "fieldValues":{"nodes":Vec::from_iter(cells),"pageInfo":{"hasNextPage":false}}}}})
    }

    fn receipt(operation: &str) -> Value {
        json!({"data":{(operation):{"projectV2Item":{"id":"I","project":{"id":"P"}}}}})
    }

    fn run(edit: &CellEdit, steps: Vec<(u16, Value)>) -> (io::Result<()>, Vec<Sent>) {
        run_while(edit, steps, || true)
    }

    fn run_while(
        edit: &CellEdit,
        steps: Vec<(u16, Value)>,
        still_selected: impl Fn() -> bool,
    ) -> (io::Result<()>, Vec<Sent>) {
        let expected = steps.len();
        let steps = steps.into_iter().map(|(s, v)| (s, v.to_string()));
        let (result, requests) = serve(steps.collect(), |origin| {
            let base = format!("{origin}/repos/acme/demo");
            edit.run_at(&base, Some("local-test"), still_selected)
        });
        assert_eq!(requests.len(), expected);
        (result, requests)
    }

    fn writes(requests: &[Sent]) -> Vec<&Value> {
        let mutation = |r: &&Sent| r.payload["query"].as_str().unwrap().starts_with("mutation");
        let writes = requests.iter().filter(mutation);
        writes.map(|r| &r.payload["variables"]["input"]).collect()
    }

    /// The four checks before a write, then `after`.
    fn steps(before: &Value, after: Vec<(u16, Value)>) -> Vec<(u16, Value)> {
        let mut steps = vec![(200, before.clone()); 4];
        steps.extend(after);
        steps
    }

    #[test]
    fn one_change_or_clear_is_sent_with_one_account_and_confirmed() {
        for (value, operation) in [
            (option("done"), "updateProjectV2ItemFieldValue"),
            (None, "clearProjectV2ItemFieldValue"),
        ] {
            let after = state(value.as_ref().map(|_| "done"), "2");
            let mut input = json!({"projectId":"P","itemId":"I","fieldId":"F"});
            if value.is_some() {
                input["value"] = json!({"singleSelectOptionId":"done"});
            }
            let (result, requests) = run(
                &edit(json!("todo"), value),
                steps(
                    &state(Some("todo"), "1"),
                    vec![
                        (200, receipt(operation)),
                        (200, after.clone()),
                        (200, after),
                    ],
                ),
            );
            result.unwrap();
            assert_eq!(writes(&requests), [&input]);
            for request in &requests {
                assert!(request.headers.contains("authorization: bearer local-test"));
            }
        }
    }

    #[test]
    fn another_account_than_the_table_had_sends_nothing() {
        let edit = edit(json!("todo"), option("done"));
        let dir = tempfile::tempdir().unwrap();
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "https://github.com/acme/demo"],
        ] {
            let done = crate::git::git(dir.path()).args(args).output().unwrap();
            crate::git::checked(done).unwrap();
        }
        // This table has no account, so no selection can match it.
        let sent = edit.run(dir.path()).unwrap_err();
        assert_eq!(sent.to_string(), changed().to_string());
        // Another account is selected once the item was checked, right before the write.
        let current = state(Some("todo"), "1");
        let asked = std::cell::Cell::new(0);
        let (result, requests) = run_while(&edit, steps(&current, vec![]), || {
            asked.set(asked.get() + 1);
            asked.get() < 7
        });
        assert_eq!(result.unwrap_err().to_string(), changed().to_string());
        assert!(writes(&requests).is_empty());
    }

    #[test]
    fn a_value_someone_else_changed_is_reported_and_never_overwritten() {
        for (seen, now) in [
            (json!("todo"), None),
            (Value::Null, Some("todo")),
            (json!("gone"), Some("todo")),
        ] {
            let now = state(now, "1");
            let (result, requests) = run(&edit(seen, option("done")), vec![(200, now); 3]);
            let error = result.unwrap_err().to_string();
            assert!(error.contains("changed on GitHub"), "{error}");
            assert!(writes(&requests).is_empty());
        }
        // The other person chose the same value.
        let (result, requests) = run(
            &edit(json!("todo"), option("done")),
            vec![(200, state(Some("done"), "1")); 3],
        );
        result.unwrap();
        assert!(writes(&requests).is_empty());
    }

    #[test]
    fn another_project_a_moved_item_and_an_unknown_option_send_nothing() {
        let current = state(Some("todo"), "1");
        let mut other = edit(json!("todo"), option("done"));
        other.project = "OLD".into();
        let (result, _) = run(&other, vec![(200, current.clone())]);
        assert!(result.unwrap_err().to_string().contains("nothing was sent"));
        let mut moved = current.clone();
        moved["data"]["item"]["project"]["id"] = "OTHER".into();
        let steps = vec![(200, current.clone()), (200, moved)];
        let (result, requests) = run(&edit(json!("todo"), option("done")), steps);
        assert!(result.unwrap_err().to_string().contains("nothing was sent"));
        assert!(writes(&requests).is_empty());
        let (result, requests) = run(
            &edit(json!("todo"), option("removed")),
            vec![(200, current); 2],
        );
        assert!(result.unwrap_err().to_string().contains("does not belong"));
        assert!(writes(&requests).is_empty());
    }

    #[test]
    fn missing_permission_names_the_scope() {
        let current = state(Some("todo"), "1");
        let edit = edit(json!("todo"), option("done"));
        let mut viewer = current.clone();
        viewer["data"]["repositoryOwner"]["projectV2"]["viewerCanUpdate"] = false.into();
        let scopes = json!({"errors":[{"type":"INSUFFICIENT_SCOPES","message":"No"}]});
        for replies in [
            vec![(200, viewer)],
            vec![(200, scopes.clone())],
            steps(&current, vec![(200, scopes)]),
        ] {
            let error = run(&edit, replies).0.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("project scope"), "{error}");
        }
        let signed_out = edit.run_at("http://127.0.0.1:9/repos/acme/demo", None, || true);
        assert!(
            signed_out
                .unwrap_err()
                .to_string()
                .contains("project scope")
        );
    }

    #[test]
    fn an_unclear_answer_is_settled_by_one_read_and_never_sent_again() {
        let before = state(Some("todo"), "1");
        let done = state(Some("done"), "2");
        let edit = edit(json!("todo"), option("done"));
        for lost in [
            (502, json!({})),
            (408, json!({})),
            (200, json!({"data":{}})),
            (200, json!({"errors":[{"message":"Something went wrong"}]})),
        ] {
            for (after, expected) in [
                (vec![(200, done.clone()); 2], None),
                (vec![(200, before.clone()); 2], Some("does not show")),
                (vec![(502, json!({}))], Some("unknown whether")),
            ] {
                let mut replies = vec![lost.clone()];
                replies.extend(after);
                let (result, requests) = run(&edit, steps(&before, replies));
                match expected {
                    None => result.unwrap(),
                    Some(text) => {
                        let error = result.unwrap_err().to_string();
                        assert!(error.contains(text), "{error}");
                    }
                }
                assert_eq!(writes(&requests).len(), 1);
            }
        }
        // GitHub's own answer is enough when only the read after it fails.
        let accepted = vec![
            (200, receipt("updateProjectV2ItemFieldValue")),
            (502, json!({})),
        ];
        run(&edit, steps(&before, accepted)).0.unwrap();
        let (result, requests) = run(&edit, steps(&before, vec![(422, json!({}))]));
        assert!(result.unwrap_err().to_string().contains("GitHub refused"));
        assert_eq!(writes(&requests).len(), 1);
    }
}
