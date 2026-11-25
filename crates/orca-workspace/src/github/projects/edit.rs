use super::{
    Target, graph_operation, invalid, owner_login, selected_owner, selected_project, size,
};
use crate::github::manage::node_id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io, path::Path};

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldValue {
    Text(String),
    Number(serde_json::Number),
    Date(String),
    SingleSelectOptionId(String),
    MultiSelectOptionIds(Vec<String>),
    IterationId(String),
}

impl std::str::FromStr for FieldValue {
    type Err = serde_json::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(s)
    }
}

impl FieldValue {
    pub(super) fn data_type(&self) -> &'static str {
        match self {
            Self::Text(_) => "TEXT",
            Self::Number(_) => "NUMBER",
            Self::Date(_) => "DATE",
            Self::SingleSelectOptionId(_) => "SINGLE_SELECT",
            Self::MultiSelectOptionIds(_) => "MULTI_SELECT",
            Self::IterationId(_) => "ITERATION",
        }
    }
}

pub struct FieldEdit<'a> {
    pub owner: Option<&'a str>,
    pub number: u32,
    pub item: &'a str,
    pub field: &'a str,
    pub value: Option<&'a FieldValue>,
}

impl FieldEdit<'_> {
    pub fn run(&self, path: &Path) -> io::Result<Value> {
        let (target, token) = Target::select(path)?;
        self.run_at(&target.base, token.as_deref())
    }

    fn run_at(&self, base: &str, token: Option<&str>) -> io::Result<Value> {
        if !node_id(self.item) || !node_id(self.field) || self.item == self.field {
            return Err(invalid(
                "Expected distinct GitHub project item and field node IDs",
            ));
        }
        let owner = owner_login(base, self.owner)?;
        let scope = graph_operation(
            base,
            SCOPE,
            Some("ProjectFieldTarget"),
            json!({"owner":owner,"number":size(self.number)?,"item":self.item,"field":self.field}),
            token,
        )?;
        let project = selected_project(selected_owner(&scope, owner)?, self.number)?;
        let project_id = &project["id"];
        if project["viewerCanUpdate"] != true {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The selected account cannot edit this GitHub project",
            ));
        }
        if scope["item"]["id"] != self.item
            || scope["field"]["id"] != self.field
            || &scope["item"]["project"]["id"] != project_id
            || &scope["field"]["project"]["id"] != project_id
        {
            return Err(invalid(
                "The selected item and field must both belong to the selected GitHub project",
            ));
        }
        if let Some(value) = self.value
            && scope["field"]["dataType"] != value.data_type()
        {
            return Err(invalid(
                "The value does not match the GitHub project field type",
            ));
        }
        mutate(
            base,
            token,
            project_id.as_str().expect("validated project ID"),
            self.item,
            self.field,
            self.value,
        )
    }
}

pub(super) fn mutate(
    base: &str,
    token: Option<&str>,
    project: &str,
    item_id: &str,
    field: &str,
    value: Option<&FieldValue>,
) -> io::Result<Value> {
    let mut input = json!({"projectId":project,"itemId":item_id,"fieldId":field});
    let (document, result_field) = match value {
        Some(value) => {
            input["value"] = serde_json::to_value(value)?;
            (SET, "updateProjectV2ItemFieldValue")
        }
        None => (CLEAR, "clearProjectV2ItemFieldValue"),
    };
    let data = graph_operation(base, document, None, json!({"input":input}), token)?;
    let item = &data[result_field]["projectV2Item"];
    if item["id"] != item_id || item["project"]["id"] != project {
        return Err(invalid(
            "GitHub returned a different or missing updated item",
        ));
    }
    Ok(item.clone())
}

const SCOPE: &str = "query ProjectFieldTarget($owner:String!,$number:Int!,$item:ID!,$field:ID!){
  repositoryOwner(login:$owner){login ... on ProjectV2Owner{projectV2(number:$number){id number viewerCanUpdate}}}
  item:node(id:$item){... on ProjectV2Item{id project{id}}}
  field:node(id:$field){... on ProjectV2FieldCommon{id dataType project{id}}}
}";
const SET: &str = "mutation($input:UpdateProjectV2ItemFieldValueInput!){
  updateProjectV2ItemFieldValue(input:$input){projectV2Item{id project{id} updatedAt}}
}";
const CLEAR: &str = "mutation($input:ClearProjectV2ItemFieldValueInput!){
  clearProjectV2ItemFieldValue(input:$input){projectV2Item{id project{id} updatedAt}}
}";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;

    fn scope() -> Value {
        json!({"data":{
            "repositoryOwner":{"login":"Acme","projectV2":{"id":"P","number":4,"viewerCanUpdate":true}},
            "item":{"id":"I","project":{"id":"P"}},
            "field":{"id":"F","project":{"id":"P"},"dataType":"NUMBER"}
        }})
    }

    #[test]
    fn set_and_clear_bind_the_mutation_to_the_verified_owner_project_and_item() {
        for value in [
            Some(FieldValue::Number(
                serde_json::Number::from_f64(3.5).unwrap(),
            )),
            None,
        ] {
            let edit = FieldEdit {
                owner: Some("acme"),
                number: 4,
                item: "I",
                field: "F",
                value: value.as_ref(),
            };
            let operation = if value.is_some() {
                "updateProjectV2ItemFieldValue"
            } else {
                "clearProjectV2ItemFieldValue"
            };
            let result =
                json!({"data":{(operation):{"projectV2Item":{"id":"I","project":{"id":"P"}}}}});
            let (result, requests) = serve(
                vec![(200, scope().to_string()), (200, result.to_string())],
                |origin| edit.run_at(&format!("{origin}/repos/other/repo"), Some("local")),
            );
            assert_eq!(result.unwrap()["id"], "I");
            let mut input = json!({"itemId":"I","fieldId":"F","projectId":"P"});
            if value.is_some() {
                input["value"] = json!({"number":3.5});
            }
            assert_eq!(
                requests[0].payload["variables"],
                json!({"owner":"acme","number":4,"item":"I","field":"F"})
            );
            assert_eq!(requests[1].payload["variables"], json!({"input":input}));
            assert!(
                requests[1].payload["query"]
                    .as_str()
                    .unwrap()
                    .contains(operation)
            );
        }
    }

    #[test]
    fn foreign_nodes_mismatched_values_and_read_only_accounts_never_send_a_mutation() {
        let edit = FieldEdit {
            owner: None,
            number: 4,
            item: "I",
            field: "F",
            value: Some(&FieldValue::Number(1.into())),
        };
        for (path, replacement) in [
            ("/data/repositoryOwner/login", json!("other")),
            (
                "/data/repositoryOwner/projectV2/viewerCanUpdate",
                json!(false),
            ),
            ("/data/item/project/id", json!("other")),
            ("/data/field/project/id", json!("other")),
            ("/data/field/dataType", json!("DATE")),
        ] {
            let mut reply = scope();
            *reply.pointer_mut(path).unwrap() = replacement;
            let (result, requests) = serve(vec![(200, reply.to_string())], |origin| {
                edit.run_at(&format!("{origin}/repos/acme/repo"), Some("local"))
            });
            assert!(result.is_err());
            assert_eq!(requests.len(), 1);
        }
        assert!(serde_json::from_str::<FieldValue>(r#"{"text":"x","number":2}"#).is_err());
    }
}
