use super::{Account, IssueType, Project, changed, invalid, key, required};
use crate::jira::adf;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub id: String,
    value: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Text,
    Paragraph,
    Number,
    User,
    Date,
    Parent,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub key: String,
    pub name: String,
    pub input: Input,
    pub required: bool,
    pub multiple: bool,
    pub options: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub account: Account,
    pub project: Project,
    pub kind: IssueType,
    /// None means the create screen does not accept a description.
    pub description: Option<bool>,
    pub fields: Vec<Field>,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Draft {
    pub summary: String,
    pub description: String,
    /// Free-form values (comma-separated for arrays), or selected option IDs.
    pub values: BTreeMap<String, Vec<String>>,
}

fn choice(row: &Value, user: bool, server: bool) -> io::Result<Choice> {
    if let Some(text) = row.as_str().filter(|s| !s.is_empty()) {
        return Ok(Choice {
            label: text.into(),
            id: text.into(),
            value: text.into(),
        });
    }
    let (id, value) = if user {
        let id = required(&row[if server { "name" } else { "accountId" }])?.to_owned();
        (id.clone(), Value::String(id))
    } else if let Some(id) = row["id"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| row["id"].as_u64().map(|n| n.to_string()))
    {
        (id.clone(), json!({"id":id}))
    } else if let Some(value) = row["value"].as_str() {
        (value.to_owned(), json!({"value":value}))
    } else {
        let name = required(&row["name"])?;
        (name.to_owned(), json!({"name":name}))
    };
    let label = ["displayName", "name", "value"]
        .iter()
        .find_map(|k| row[*k].as_str())
        .unwrap_or(&id)
        .to_owned();
    Ok(Choice { id, label, value })
}

fn writable(raw: &Value) -> bool {
    raw["operations"]
        .as_array()
        .is_none_or(|verbs| verbs.iter().any(|s| s == "set"))
}

impl Field {
    fn parse(key: &str, raw: &Value, server: bool) -> io::Result<Option<Self>> {
        let schema = &raw["schema"];
        let required = raw["required"] == true && raw["hasDefaultValue"] != true;
        let multiple = schema["type"] == "array";
        let kind = if multiple {
            &schema["items"]
        } else {
            &schema["type"]
        };
        let input = match kind.as_str().unwrap_or_default() {
            "user" => Input::User,
            "number" => Input::Number,
            "date" => Input::Date,
            "issuelink" => Input::Parent,
            "textarea" => Input::Paragraph,
            _ if key == "parent" => Input::Parent,
            _ if key == "assignee" => Input::User,
            _ if key == "environment"
                || schema["custom"]
                    .as_str()
                    .is_some_and(|s| s.ends_with(":textarea")) =>
            {
                Input::Paragraph
            }
            "string" | "url" | "datetime" => Input::Text,
            _ => Input::Unsupported,
        };
        let mut options = vec![];
        let mut unique = HashSet::new();
        for value in raw["allowedValues"].as_array().into_iter().flatten() {
            if let Ok(choice) = choice(value, input == Input::User, server)
                && !choice.id.is_empty()
                && unique.insert(choice.id.clone())
            {
                options.push(choice);
            }
        }
        options.sort_by(|a, b| a.id.cmp(&b.id));
        // A declared choice list must never silently turn into an unrestricted
        // text field when Jira sends option records we cannot represent.
        let constrained = raw.get("allowedValues").is_some_and(|values| {
            !values.is_null() && !values.as_array().is_some_and(Vec::is_empty)
        });
        let supported =
            writable(raw) && (!options.is_empty() || (!constrained && input != Input::Unsupported));
        if !supported && !required {
            return Ok(None);
        }
        if !supported {
            options.clear();
        }
        Ok(Some(Self {
            key: key.into(),
            name: raw["name"].as_str().unwrap_or(key).to_owned(),
            required,
            multiple,
            input: if supported { input } else { Input::Unsupported },
            options,
        }))
    }

    fn value(&self, draft: &Draft, screen: &Screen) -> io::Result<Option<Value>> {
        let invalid_field = || invalid(format!("Enter a valid value for {}.", self.name));
        let values = draft
            .values
            .get(&self.key)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut result = Vec::new();
        for raw in values.iter().filter(|s| !s.trim().is_empty()) {
            if let Some(option) = self.options.iter().find(|choice| choice.id == *raw) {
                result.push(option.value.clone());
                continue;
            }
            if !self.options.is_empty() || raw.contains('\0') || raw.len() > 65_536 {
                return Err(invalid_field());
            }
            let inputs = if self.multiple {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            } else {
                vec![raw.trim()]
            };
            for text in inputs {
                let value = match self.input {
                    Input::User | Input::Text => Value::String(text.into()),
                    Input::Paragraph if screen.account.server => Value::String(text.to_owned()),
                    Input::Paragraph => adf(text)?,
                    Input::Number => Value::Number(text.parse().map_err(|_| invalid_field())?),
                    Input::Date => Value::String(
                        text.parse::<jiff::civil::Date>()
                            .map_err(|_| invalid_field())?
                            .to_string(),
                    ),
                    Input::Parent => {
                        let issue = key(text)?;
                        if self.key == "parent"
                            && !issue.starts_with(&format!("{}-", screen.project.key))
                        {
                            return Err(invalid_field());
                        }
                        json!({"key":issue})
                    }
                    Input::Unsupported => return Err(invalid_field()),
                };
                result.push(value);
            }
        }
        if result.is_empty() {
            if self.required {
                return Err(invalid(format!("{} is required.", self.name)));
            }
            return Ok(None);
        }
        if self.multiple {
            Ok(Some(Value::Array(result)))
        } else if result.len() == 1 {
            Ok(result.pop())
        } else {
            Err(invalid_field())
        }
    }
}

impl Screen {
    pub fn from_metadata(
        account: &Account,
        project: &Project,
        kind: &IssueType,
        raw: &[Value],
    ) -> io::Result<Self> {
        let mut description = None;
        let mut fields = Vec::new();
        let mut seen = HashSet::new();
        for item in raw {
            let key = ["fieldId", "key", "fieldKey", "id"]
                .iter()
                .find_map(|k| item[*k].as_str().filter(|s| !s.is_empty()))
                .ok_or_else(changed)?;
            if !seen.insert(key) {
                return Err(changed());
            }
            match key {
                "project" | "issuetype" => {}
                "summary" if writable(item) => {}
                "summary" => {
                    return Err(invalid(
                        "Jira does not allow a summary on this create screen.",
                    ));
                }
                "description" if writable(item) => {
                    description = Some(item["required"] == true && item["hasDefaultValue"] != true)
                }
                "description" if item["required"] == true => {
                    return Err(invalid("Jira requires a read-only description."));
                }
                "description" => {}
                _ => {
                    if let Some(field) = Field::parse(key, item, account.server)? {
                        fields.push(field);
                    }
                }
            }
        }
        if !seen.contains("summary") {
            return Err(invalid(
                "The Jira create screen did not include the summary field.",
            ));
        }
        if kind.subtask && !fields.iter().any(|f| f.key == "parent") {
            fields.push(Field {
                key: "parent".into(),
                name: "Parent issue".into(),
                input: Input::Parent,
                required: true,
                multiple: false,
                options: vec![],
            });
        }
        for field in &mut fields {
            if field.key == "parent" && kind.subtask {
                field.required = true;
            }
        }
        fields.sort_by(|a, b| b.required.cmp(&a.required).then(a.key.cmp(&b.key)));
        Ok(Self {
            account: account.clone(),
            project: project.clone(),
            kind: kind.clone(),
            description,
            fields,
        })
    }

    pub fn validate(&self, draft: &Draft) -> io::Result<()> {
        self.payload(draft).map(|_| ())
    }

    pub(super) fn payload(&self, draft: &Draft) -> io::Result<(Value, Vec<String>)> {
        if draft.summary.trim().is_empty()
            || draft.summary.chars().count() > 255
            || draft.summary.chars().any(char::is_control)
        {
            return Err(invalid(
                "Use a single-line Jira summary of 1 to 255 characters.",
            ));
        }
        if self.description == Some(true) && draft.description.trim().is_empty() {
            return Err(invalid("Description is required."));
        }
        if self.description.is_none() && !draft.description.trim().is_empty() {
            return Err(invalid("This issue type does not accept a description."));
        }
        if draft.description.contains('\0') || draft.description.len() > 65_536 {
            return Err(invalid("Use up to 64 KiB of description text."));
        }
        if draft
            .values
            .keys()
            .any(|key| !self.fields.iter().any(|f| f.key == *key))
        {
            return Err(changed());
        }
        let mut fields = json!({});
        let mut users = Vec::new();
        for field in &self.fields {
            if let Some(value) = field.value(draft, self)? {
                if field.input == Input::User {
                    users.push(field.key.clone());
                }
                fields[&field.key] = value;
            }
        }
        Ok((fields, users))
    }
}
