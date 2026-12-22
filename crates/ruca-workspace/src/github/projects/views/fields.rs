//! Write one field of a separately approved project using the selected account.
use super::{
    Identity, Request, Value, graph_operation, invalid, io, json, node_id, selected_page, table,
};
use crate::github::{
    HttpFailure,
    projects::{FieldValue, edit::mutate, issue_types::ambiguous},
};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

const APPROVE: &str = "query RucaProjectFieldApproval($owner:String!,$number:Int!){viewer{id} repositoryOwner(login:$owner){__typename id login ... on ProjectV2Owner{projectV2(number:$number){id number viewerCanUpdate}}}}";
const CELL: &str = include_str!("fields.graphql");

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum MutationValue {
    Text { text: String },
    Number { number: serde_json::Number },
    Date { date: String },
    SingleSelect { option_id: String },
    Iteration { iteration_id: String },
}

impl MutationValue {
    pub fn checked(self) -> io::Result<FieldValue> {
        match self {
            Self::Text { text } if text.len() <= 65536 => Ok(FieldValue::Text(text)),
            Self::Number { number } if number.as_f64().is_some_and(f64::is_finite) => {
                Ok(FieldValue::Number(number))
            }
            Self::Date { date }
                if date.len() == 10
                    && date
                        .parse::<jiff::civil::Date>()
                        .is_ok_and(|d| d.to_string() == date) =>
            {
                Ok(FieldValue::Date(date))
            }
            Self::SingleSelect { option_id } if node_id(&option_id) => {
                Ok(FieldValue::SingleSelectOptionId(option_id))
            }
            Self::Iteration { iteration_id } if node_id(&iteration_id) => {
                Ok(FieldValue::IterationId(iteration_id))
            }
            _ => Err(invalid("Invalid project field value")),
        }
    }
}
fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The approved GitHub project, viewer, field, item or edit permission changed",
    )
}
fn drift() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "GitHub returned incomplete field data",
    )
}
pub(crate) fn pin(base: &str, token: Option<&str>, request: &Request) -> io::Result<Identity> {
    let data = graph_operation(
        base,
        APPROVE,
        Some("RucaProjectFieldApproval"),
        json!({"owner":request.owner,"number":request.number}),
        token,
    )?;
    let p = selected_page(request, data)?;
    if p.project["viewerCanUpdate"] != true {
        return Err(denied());
    }
    Ok(p.identity)
}

fn valid_choice(options: &Value, choice: &str) -> io::Result<bool> {
    let options = options
        .as_array()
        .filter(|v| v.len() <= 4096)
        .ok_or_else(drift)?;
    let mut ids = BTreeSet::new();
    for option in options {
        let id = option["id"]
            .as_str()
            .filter(|s| node_id(s))
            .ok_or_else(drift)?;
        if !ids.insert(id) {
            return Err(drift());
        }
    }
    Ok(ids.contains(choice))
}
fn check_kind(field: &Value, desired: Option<&FieldValue>) -> io::Result<&'static str> {
    let (ty, property) = match field["dataType"].as_str() {
        Some("TEXT") => ("TEXT", "text"),
        Some("NUMBER") => ("NUMBER", "number"),
        Some("DATE") => ("DATE", "date"),
        Some("SINGLE_SELECT") => ("SINGLE_SELECT", "optionId"),
        Some("ITERATION") => ("ITERATION", "iterationId"),
        _ => return Err(invalid("Choose a writable project field type")),
    };
    if desired.is_some_and(|v| v.data_type() != ty) {
        return Err(invalid(
            "The value does not match the GitHub project field type",
        ));
    }
    let member = match desired {
        Some(FieldValue::SingleSelectOptionId(id)) => valid_choice(&field["options"], id)?,
        Some(FieldValue::IterationId(id)) => {
            let current = valid_choice(&field["configuration"]["iterations"], id)?;
            let completed = valid_choice(&field["configuration"]["completedIterations"], id)?;
            current != completed
        }
        _ => true,
    };
    if !member {
        return Err(invalid(
            "The requested option or iteration does not belong to this field",
        ));
    }
    Ok(property)
}

pub(crate) struct Edit<'a> {
    pub item: &'a str,
    pub field: &'a str,
    pub value: Option<&'a FieldValue>,
}
/// How far an edit got. An error after `Sent` does not say whether GitHub made the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Unsent,
    /// The cell no longer has the value the user saw.
    Conflict,
    Sent,
    Accepted,
    Refused,
    /// GitHub answered or was read again, and the cell has another value.
    Differs,
}
/// A field without a value and an empty text are the same to the user.
fn same(a: &Value, b: &Value) -> bool {
    let blank = |v: &Value| v.is_null() || v == "";
    a == b || blank(a) && blank(b) || a.is_number() && a.as_f64() == b.as_f64()
}
fn timed_out(error: &io::Error) -> bool {
    let cause = error
        .get_ref()
        .and_then(|e| e.downcast_ref::<HttpFailure>());
    cause.is_some_and(|status| status.0 == 408)
}
struct Cell {
    stamp: String,
    property: &'static str,
    values: Value,
}
impl Edit<'_> {
    pub(crate) fn apply(
        &self,
        base: &str,
        token: Option<&str>,
        req: &Request,
        pin: &Identity,
        active: impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        self.attempt(base, token, req, pin, active, None, &mut Phase::Unsent)
    }

    /// With `seen`, writes only while the cell still has that value.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn attempt(
        &self,
        base: &str,
        token: Option<&str>,
        req: &Request,
        pin: &Identity,
        active: impl Fn() -> io::Result<()>,
        seen: Option<&Value>,
        phase: &mut Phase,
    ) -> io::Result<Value> {
        if !node_id(self.item)
            || !node_id(self.field)
            || self.item == self.field
            || self.item == pin.project
            || self.field == pin.project
        {
            return Err(invalid(
                "Expected distinct GitHub project, item and field node IDs",
            ));
        }
        let until = Instant::now() + Duration::from_secs(75);
        let verify = || -> io::Result<()> {
            active()?;
            if Instant::now() >= until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Ok(())
        };
        let read = |values: bool, after: Option<&str>| {
            verify()?;
            let vars = json!({"owner":req.owner,"number":req.number,"item":self.item,"field":self.field,"read":values,"after":after});
            let mut data = graph_operation(base, CELL, Some("RucaProjectCell"), vars, token)?;
            let mut item = data["item"].take();
            let field = data["field"].take();
            let page = selected_page(req, data)?;
            if &page.identity != pin
                || page.project["viewerCanUpdate"] != true
                || item["id"] != self.item
                || item["project"]["id"] != pin.project
                || field["id"] != self.field
                || field["project"]["id"] != pin.project
            {
                return Err(denied());
            }
            let property = check_kind(&field, self.value)?;
            let stamp = item["updatedAt"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .ok_or_else(drift)?
                .to_owned();
            verify()?;
            Ok(Cell {
                stamp,
                property,
                values: item["fieldValues"].take(),
            })
        };
        let observe = |baseline: &Cell| {
            let mut after = None;
            let mut seen = BTreeSet::new();
            let mut current = None;
            loop {
                let got = read(true, after.as_deref())?;
                if got.stamp != baseline.stamp || got.property != baseline.property {
                    return Err(invalid("GitHub project item changed during the read"));
                }
                for node in table::nodes(&got.values, 100)? {
                    let kind = node["__typename"].as_str().ok_or_else(drift)?;
                    let key = match kind {
                        "ProjectV2ItemFieldNumberValue" => "number",
                        "ProjectV2ItemFieldTextValue" => "text",
                        "ProjectV2ItemFieldDateValue" => "date",
                        "ProjectV2ItemFieldSingleSelectValue" => "optionId",
                        "ProjectV2ItemFieldIterationValue" => "iterationId",
                        _ if node["field"]["id"] == self.field => return Err(drift()),
                        _ => continue,
                    };
                    let field = node["field"]["id"]
                        .as_str()
                        .filter(|s| node_id(s))
                        .ok_or_else(drift)?;
                    if field == self.field {
                        let v = node.get(key).ok_or_else(drift)?;
                        if current.is_some()
                            || key != got.property
                            || !(v.is_null()
                                || if key == "number" {
                                    v.is_number()
                                } else {
                                    v.is_string()
                                })
                        {
                            return Err(drift());
                        }
                        current = Some(v.clone());
                    }
                }
                after = table::next(&got.values, &mut seen)?;
                if after.is_none() {
                    return Ok(current.unwrap_or(Value::Null));
                }
                if seen.len() >= 10 {
                    return Err(drift());
                }
            }
        };
        let desired = match self.value {
            None => Value::Null,
            Some(FieldValue::Number(n)) => Value::Number(n.clone()),
            Some(
                FieldValue::Text(s)
                | FieldValue::Date(s)
                | FieldValue::SingleSelectOptionId(s)
                | FieldValue::IterationId(s),
            ) => Value::String(s.clone()),
            Some(FieldValue::MultiSelectOptionIds(_)) => {
                return Err(invalid("Unsupported paired project field type"));
            }
        };
        // The first query establishes membership before reading any values from an item.
        let initial = read(false, None)?;
        let current = observe(&initial)?;
        if !same(&current, &desired) {
            if seen.is_some_and(|seen| !same(&current, seen)) {
                *phase = Phase::Conflict;
                return Err(invalid("The GitHub field has another value now"));
            }
            let final_scope = read(false, None)?;
            if final_scope.stamp != initial.stamp || final_scope.property != initial.property {
                *phase = Phase::Conflict;
                return Err(invalid("GitHub project item changed before the edit"));
            }
            verify()?;
            *phase = Phase::Sent;
            let receipt = mutate(base, token, &pin.project, self.item, self.field, self.value);
            let doubt = match receipt {
                Ok(_) => {
                    *phase = Phase::Accepted;
                    None
                }
                Err(e) if ambiguous(&e) => None,
                // An unusable answer, an untyped error or a server-side timeout
                // can follow a change that was made.
                Err(e) if e.kind() == io::ErrorKind::InvalidInput || timed_out(&e) => Some(e),
                Err(e) => {
                    *phase = Phase::Refused;
                    return Err(e);
                }
            };
            // A lost acknowledgment can be recovered by observing the selected cell. Never resend here.
            let result = read(false, None)?;
            if !same(&observe(&result)?, &desired) {
                *phase = Phase::Differs;
                return Err(doubt.unwrap_or_else(|| {
                    io::Error::other(
                        "Could not confirm the GitHub field change; refresh before retrying",
                    )
                }));
            }
        }
        verify()?;
        Ok(json!({"ok":true}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;

    fn state(value: Option<f64>, stamp: &str) -> Value {
        let nodes=value.map(|n|json!({"__typename":"ProjectV2ItemFieldNumberValue","field":{"id":"F"},"number":n})).into_iter().collect::<Vec<_>>();
        json!({"data":{"viewer":{"id":"V"},"repositoryOwner":{"id":"O","login":"Acme","__typename":"Organization","projectV2":{"id":"P","number":7,"viewerCanUpdate":true}},
            "field":{"id":"F","dataType":"NUMBER","project":{"id":"P"}},"item":{"id":"I","project":{"id":"P"},"updatedAt":stamp,"fieldValues":{"nodes":nodes,"pageInfo":{"hasNextPage":false}}}}})
    }
    fn exercise(
        steps: Vec<(u16, Value)>,
        value: Option<&FieldValue>,
    ) -> (io::Result<Value>, usize) {
        let req = Request::list("Acme", "organization", 7, None).unwrap();
        let identity = Identity {
            project: "P".into(),
            owner: "O".into(),
            viewer: "V".into(),
        };
        let (result, requests) = serve(
            steps.into_iter().map(|(s, v)| (s, v.to_string())).collect(),
            |origin| {
                Edit {
                    item: "I",
                    field: "F",
                    value,
                }
                .apply(
                    &format!("{origin}/repos/acme/demo"),
                    Some("fixture"),
                    &req,
                    &identity,
                    || Ok(()),
                )
            },
        );
        let writes = requests
            .iter()
            .filter(|r| r.payload["query"].as_str().unwrap().starts_with("mutation"))
            .count();
        (result, writes)
    }
    #[test]
    fn unchanged_cells_no_op_and_ambiguous_write_is_observed_once() {
        let value = FieldValue::Number(3.into());
        let from = state(None, "1");
        let to = state(Some(3.0), "2");
        let (success, writes) = exercise(vec![(200, to.clone()); 2], Some(&value));
        assert_eq!(success.unwrap(), json!({"ok":true}));
        assert_eq!(writes, 0);
        for (final_state, confirmed) in [(&to, true), (&from, false)] {
            let mut steps = vec![(200, from.clone()); 3];
            steps.push((503, json!({})));
            steps.extend(vec![(200, final_state.clone()); 2]);
            let (result, writes) = exercise(steps, Some(&value));
            assert_eq!(result.is_ok(), confirmed);
            assert_eq!(writes, 1);
        }
    }
    #[test]
    fn permission_nodes_and_concurrent_changes_stop_writes() {
        let first = state(Some(1.0), "1");
        for (ptr, v) in [
            ("/data/viewer/id", json!("OTHER")),
            ("/data/field/project/id", json!("OTHER")),
            ("/data/item/project/id", json!("OTHER")),
            (
                "/data/repositoryOwner/projectV2/viewerCanUpdate",
                json!(false),
            ),
        ] {
            let mut bad = first.clone();
            *bad.pointer_mut(ptr).unwrap() = v;
            let (result, writes) = exercise(vec![(200, bad)], None);
            assert!(result.is_err());
            assert_eq!(writes, 0);
        }
        let (result, writes) = exercise(
            vec![
                (200, first.clone()),
                (200, first),
                (200, state(Some(3.0), "2")),
            ],
            None,
        );
        assert!(result.is_err());
        assert_eq!(writes, 0);
    }
    #[test]
    fn mutation_kind_values_and_option_membership_are_checked() {
        for value in [
            json!({"kind":"date","date":"2025-02-29"}),
            json!({"kind":"text","text":"가".repeat(21846)}),
            json!({"kind":"single-select","optionId":"bad id"}),
        ] {
            assert!(
                serde_json::from_value::<MutationValue>(value)
                    .unwrap()
                    .checked()
                    .is_err()
            );
        }
        assert!(
            serde_json::from_value::<MutationValue>(json!({"kind":"text","text":"a","number":1}))
                .is_err()
        );
        let field = json!({"dataType":"ITERATION","configuration":{"iterations":[{"id":"A"}],"completedIterations":[{"id":"B"}]}});
        for id in ["A", "B"] {
            assert!(check_kind(&field, Some(&FieldValue::IterationId(id.into()))).is_ok());
        }
        assert!(check_kind(&field, Some(&FieldValue::IterationId("C".into()))).is_err());
        assert!(
            check_kind(
                &json!({"dataType":"SINGLE_SELECT","options":[{"id":"A"},{"id":"A"}]}),
                Some(&FieldValue::SingleSelectOptionId("A".into()))
            )
            .is_err()
        );
    }
}
