//! GitHub Projects v2 reads and the projection shared by the table, board and roadmap.

use super::Layout;
use super::roadmap::{Span, Timeline};
use ruca_workspace::github::{
    issues::Target,
    projects::{FieldValue, discovery, views},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::{Ref, RefCell},
    cmp::Ordering,
    io,
    path::Path,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Catalog {
    pub projects: Vec<Project>,
    #[serde(default)]
    pub partial_failures: Vec<Warning>,
}

#[derive(Deserialize)]
pub(super) struct Warning {
    pub message: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Project {
    id: Option<String>,
    pub host: String,
    pub owner: String,
    pub owner_type: String,
    pub number: u32,
    pub title: String,
    pub view_number: Option<u32>,
    /// Set where a table was read: the project is open and the account and token may change it.
    #[serde(default)]
    editable: bool,
}

#[derive(Clone)]
pub(super) enum Choice {
    Card(Project),
    Reference(String),
}

#[derive(Clone, Deserialize)]
pub(super) struct View {
    pub id: String,
    pub name: String,
    pub number: u32,
    pub layout: String,
}

impl View {
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            format!("View {}", self.number)
        } else {
            self.name.clone()
        }
    }

    pub fn readable(&self) -> bool {
        matches!(
            self.layout.as_str(),
            "TABLE_LAYOUT" | "BOARD_LAYOUT" | "ROADMAP_LAYOUT"
        )
    }
}

#[derive(Deserialize)]
struct Views {
    views: Vec<View>,
}

pub(super) struct ProjectViews {
    pub project: Project,
    pub views: Vec<View>,
}

fn missing() -> io::Error {
    io::Error::other("GitHub returned incomplete project data.")
}

fn checked(reply: Value) -> io::Result<Value> {
    if reply["ok"] == true {
        return Ok(reply);
    }
    let error = &reply["error"];
    let message = error["message"].as_str().ok_or_else(missing)?;
    let help = match error["type"].as_str() {
        Some("auth_required") => {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, message));
        }
        Some("scope_missing") => " Select a GitHub account with read access to Projects.",
        Some("too_large") => " Narrow the GitHub search and try again.",
        _ => "",
    };
    Err(io::Error::other(format!("{message}{help}")))
}

pub(super) fn discover(path: &Path) -> io::Result<Catalog> {
    Ok(serde_json::from_value(checked(discovery::run(path)?)?)?)
}

pub(super) fn list_views(path: &Path, choice: Choice) -> io::Result<ProjectViews> {
    let project = match choice {
        Choice::Card(project) => project,
        Choice::Reference(input) => {
            let resolved = views::run(path, |host, _| views::Request::resolve(&input, Some(host)))?;
            serde_json::from_value(checked(resolved)?)?
        }
    };
    let reply = views::run(path, |_, _| {
        views::Request::list(
            &project.owner,
            &project.owner_type,
            project.number,
            Some(&project.host),
        )
    })?;
    let views: Views = serde_json::from_value(checked(reply)?)?;
    Ok(ProjectViews {
        project,
        views: views.views,
    })
}

impl Project {
    pub fn key(&self) -> String {
        format!("{}/{}", self.owner, self.number)
    }

    pub fn label(&self) -> String {
        if self.title.trim().is_empty() {
            self.key()
        } else {
            format!("{}  ·  {}", self.title, self.key())
        }
    }

    pub fn view_url(&self, view: &View) -> Option<String> {
        let request =
            views::Request::list(&self.owner, &self.owner_type, self.number, Some(&self.host))
                .ok()?;
        let route = if self.owner_type == "user" {
            "users"
        } else {
            "orgs"
        };
        (view.number > 0).then(|| {
            format!(
                "https://{}/{}/{}/projects/{}/views/{}",
                request.host, route, request.owner, request.number, view.number
            )
        })
    }

    fn matches(&self, selected: &Self) -> bool {
        self.number == selected.number
            && self.owner_type == selected.owner_type
            && self.owner.eq_ignore_ascii_case(&selected.owner)
            && self.host == selected.host
            && self
                .id
                .as_ref()
                .is_none_or(|id| selected.id.as_ref() == Some(id))
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Field {
    pub id: String,
    pub name: String,
    pub data_type: String,
    pub kind: String,
    #[serde(default)]
    pub options: Vec<Value>,
    #[serde(default)]
    pub iterations: Vec<Value>,
}

impl Field {
    /// Names the column of this field. The two that Ruca adds have no ID.
    pub fn key(&self) -> &str {
        if self.id.is_empty() {
            &self.data_type
        } else {
            &self.id
        }
    }

    pub fn is_title(&self) -> bool {
        self.data_type == "TITLE"
    }

    pub fn choices(&self) -> &[Value] {
        if self.kind == "iteration" {
            &self.iterations
        } else {
            &self.options
        }
    }

    /// Where a cell of this field keeps its value. None when it cannot be edited here.
    pub fn property(&self) -> Option<&'static str> {
        Some(match (self.kind.as_str(), self.data_type.as_str()) {
            ("single-select", _) => "optionId",
            ("iteration", _) => "iterationId",
            (_, "TEXT") => "text",
            (_, "NUMBER") => "number",
            (_, "DATE") => "date",
            _ => return None,
        })
    }

    pub fn synthetic(data_type: &str, name: &str) -> Self {
        Self {
            id: String::new(),
            name: name.into(),
            data_type: data_type.into(),
            kind: "field".into(),
            options: vec![],
            iterations: vec![],
        }
    }
}

/// The cell GitHub returns once `value` is saved in a field with these choices.
pub(super) fn stored(choices: &[Value], value: &FieldValue) -> Option<Value> {
    let choice = |id: &str| choices.iter().find(|c| c["id"] == id);
    Some(match value {
        FieldValue::Text(text) => json!({"kind":"text","text":text}),
        FieldValue::Number(number) => json!({"kind":"number","number":number}),
        FieldValue::Date(date) => json!({"kind":"date","date":date}),
        FieldValue::SingleSelectOptionId(id) => {
            let option = choice(id)?;
            json!({"kind":"single-select","optionId":id,"name":option["name"],"color":option["color"]})
        }
        FieldValue::IterationId(id) => {
            let choice = choice(id)?;
            json!({"kind":"iteration","iterationId":id,"title":choice["title"],
                "startDate":choice["startDate"],"duration":choice["duration"]})
        }
        FieldValue::MultiSelectOptionIds(_) => return None,
    })
}

#[derive(Deserialize)]
struct Sort {
    direction: String,
    field: Field,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    #[serde(flatten)]
    view: View,
    #[serde(default)]
    filter: String,
    fields: Vec<Field>,
    #[serde(default)]
    vertical_group_by_fields: Vec<Field>,
    #[serde(default)]
    group_by_fields: Vec<Field>,
    #[serde(default)]
    sort_by_fields: Vec<Sort>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Row {
    pub id: String,
    item_type: String,
    content: Value,
    field_values_by_field_id: Value,
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default().trim()
}

fn names(values: &Value, key: &str) -> String {
    values
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v[key].as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

impl Row {
    pub fn restricted(&self) -> bool {
        !matches!(
            self.item_type.as_str(),
            "ISSUE" | "PULL_REQUEST" | "DRAFT_ISSUE"
        )
    }

    pub fn number(&self) -> Option<u64> {
        self.content["number"].as_u64()
    }

    /// The title as it is on GitHub.
    pub fn name(&self) -> &str {
        text(&self.content["title"])
    }

    pub fn title(&self) -> String {
        if self.restricted() {
            return "Restricted item".into();
        }
        let title = if self.name().is_empty() {
            "Untitled item"
        } else {
            self.name()
        };
        match self.number() {
            Some(n) => format!("#{n}  {title}"),
            None => title.to_owned(),
        }
    }

    /// The issue or pull request behind the row. A draft has none, nor has what the account may
    /// not read.
    pub fn target(&self) -> Option<Target> {
        let pull = match self.item_type.as_str() {
            "ISSUE" => false,
            "PULL_REQUEST" => true,
            _ => return None,
        };
        Target::named(self.content["repository"].as_str()?, self.number()?, pull)
    }

    pub fn kind(&self) -> &'static str {
        match self.item_type.as_str() {
            "ISSUE" => "Issue",
            "PULL_REQUEST" if self.content["isDraft"] == true => "Draft PR",
            "PULL_REQUEST" => "PR",
            "DRAFT_ISSUE" => "Draft issue",
            _ => "Restricted",
        }
    }

    pub fn url(&self, host: &str) -> Option<String> {
        if self.restricted() {
            return None;
        }
        let url = url::Url::parse(text(&self.content["url"])).ok()?;
        (url.scheme() == "https"
            && url.authority() == host
            && url.username().is_empty()
            && url.password().is_none())
        .then(|| url.to_string())
    }

    pub fn body(&self) -> Option<&str> {
        (self.item_type == "DRAFT_ISSUE")
            .then(|| text(&self.content["body"]))
            .filter(|text| !text.is_empty())
    }

    pub fn facts(&self) -> String {
        if self.restricted() {
            return String::new();
        }
        [
            text(&self.content["repository"]).to_owned(),
            text(&self.content["state"]).to_lowercase(),
            names(&self.content["assignees"], "login"),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("  ·  ")
    }

    pub fn values(&self) -> impl Iterator<Item = (&String, &Value)> {
        let values = self.field_values_by_field_id.as_object();
        values.filter(|_| !self.restricted()).into_iter().flatten()
    }

    pub fn value(&self, field: &Field) -> &Value {
        if self.restricted() {
            &Value::Null
        } else {
            &self.field_values_by_field_id[&field.id]
        }
    }

    /// The value behind the cell, null when it is empty.
    pub fn raw(&self, field: &Field) -> Value {
        field
            .property()
            .map(|key| self.value(field)[key].clone())
            .unwrap_or_default()
    }

    fn option(&self, field: &Field) -> &str {
        let cell = self.value(field);
        text(
            &cell[if field.kind == "iteration" {
                "iterationId"
            } else {
                "optionId"
            }],
        )
    }

    /// What Orca sorts a cell by whose text begins with a number.
    fn amount(&self, field: &Field) -> Option<f64> {
        let content = &self.content;
        match field.data_type.as_str() {
            "NUMBER" => &self.value(field)["number"],
            "PARENT_ISSUE" => &content["parentIssue"]["number"],
            "SUB_ISSUES_PROGRESS" => &content["subIssuesProgress"]["percentCompleted"],
            "LINKED_PULL_REQUESTS" => &content["linkedPullRequests"]["pullRequests"][0]["number"],
            _ => &Value::Null,
        }
        .as_f64()
    }

    pub fn cell(&self, field: &Field) -> String {
        let content = &self.content;
        let value = self.value(field);
        match field.data_type.as_str() {
            "TITLE" => self.title(),
            "ITEM_TYPE" => self.kind().to_owned(),
            _ if self.restricted() => String::new(),
            "REPOSITORY" => text(&content["repository"]).into(),
            "ISSUE_TYPE" => text(&content["issueType"]["name"]).into(),
            "ASSIGNEES" if !value["users"].is_array() => names(&content["assignees"], "login"),
            "LABELS" if !value["labels"].is_array() => names(&content["labels"], "name"),
            "PARENT_ISSUE" => content["parentIssue"]["number"]
                .as_u64()
                .map(|n| format!("#{n}"))
                .unwrap_or_default(),
            "SUB_ISSUES_PROGRESS" => {
                let progress = &content["subIssuesProgress"];
                match (progress["completed"].as_u64(), progress["total"].as_u64()) {
                    (Some(n), Some(total)) if total > 0 => format!("{n}/{total}"),
                    _ => String::new(),
                }
            }
            "LINKED_PULL_REQUESTS" => content["linkedPullRequests"]["pullRequests"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["number"].as_u64().map(|n| format!("#{n}")))
                .collect::<Vec<_>>()
                .join(", "),
            _ => match text(&value["kind"]) {
                "text" => text(&value["text"]).into(),
                "number" => value["number"]
                    .as_f64()
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
                "date" => text(&value["date"]).into(),
                "iteration" => text(&value["title"]).into(),
                "single-select" => text(&value["name"]).into(),
                "labels" => names(&value["labels"], "name"),
                "users" => names(&value["users"], "login"),
                _ => String::new(),
            },
        }
    }
}

fn compare(a: &Row, b: &Row, sort: &Sort) -> Ordering {
    let field = &sort.field;
    // The displayed title includes an issue or PR number. Sort the actual
    // title together with unnumbered drafts and leave hidden titles last.
    let key = |row: &Row| match field.data_type.as_str() {
        "TITLE" if row.restricted() => String::new(),
        "TITLE" => row.name().to_owned(),
        _ => row.cell(field),
    };
    let (left, right) = (key(a), key(b));
    if left.is_empty() || right.is_empty() {
        return left.is_empty().cmp(&right.is_empty());
    }
    let order = if !field.choices().is_empty() {
        let rank = |r: &Row| {
            field
                .choices()
                .iter()
                .position(|o| o["id"] == r.option(field))
                .unwrap_or(usize::MAX)
        };
        rank(a).cmp(&rank(b))
    } else if let (Some(left), Some(right)) = (a.amount(field), b.amount(field)) {
        left.total_cmp(&right)
    } else {
        left.to_lowercase().cmp(&right.to_lowercase())
    };
    if sort.direction == "DESC" {
        order.reverse()
    } else {
        order
    }
}

#[derive(Default)]
pub(super) struct Group {
    /// The option or iteration, empty for the items without a value.
    pub id: String,
    /// The field no longer has this option, so nothing can be moved here.
    pub retired: bool,
    pub label: String,
    pub color: String,
    /// The days of an iteration.
    pub span: Option<Span>,
    pub rows: Vec<usize>,
}

fn group(rows: &[Row], field: &Field, board: bool) -> Vec<Group> {
    let mut groups = Vec::new();
    let mut ids = std::collections::HashMap::new();
    for choice in field.choices() {
        let key = text(&choice["id"]);
        let label = if field.kind == "iteration" {
            text(&choice["title"])
        } else {
            text(&choice["name"])
        };
        ids.insert(key.to_owned(), groups.len());
        groups.push(Group {
            id: key.into(),
            label: label.into(),
            color: text(&choice["color"]).into(),
            span: Span::iteration(choice),
            ..Default::default()
        });
    }
    let mut empty = Group {
        label: format!("No {}", field.name),
        ..Default::default()
    };
    for (index, row) in rows.iter().enumerate() {
        let label = row.cell(field);
        let key = if matches!(field.kind.as_str(), "single-select" | "iteration") {
            row.option(field).to_owned()
        } else {
            label.clone()
        };
        if key.is_empty() {
            empty.rows.push(index);
        } else {
            let at = *ids.entry(key.clone()).or_insert_with(|| {
                groups.push(Group {
                    id: key,
                    retired: true,
                    label: if label.is_empty() {
                        format!("Unknown {}", field.name)
                    } else {
                        label
                    },
                    ..Default::default()
                });
                groups.len() - 1
            });
            groups[at].rows.push(index);
        }
    }
    groups.push(empty);
    if !board {
        groups.retain(|g| !g.rows.is_empty());
    }
    groups
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    project: Project,
    selected_view: Config,
    rows: Vec<Row>,
    total_count: usize,
    parent_field_dropped: bool,
}

/// The column that a table is sorted by, and whether it descends.
pub(super) type Order = Option<(String, bool)>;

pub(super) struct Table {
    /// GitHub's reply, so that a saved cell can sort and group the items again.
    source: Value,
    pub project_id: Option<String>,
    pub filter: String,
    pub columns: Vec<Field>,
    pub rows: Vec<Row>,
    pub groups: Vec<Group>,
    pub board: Vec<Group>,
    /// The field whose values are the columns of the board.
    pub column: Option<Field>,
    /// Set for a roadmap view that has a field to place its items on.
    pub roadmap: Option<Timeline>,
    editable: bool,
    /// Who may change it from here.
    pub reader: Option<views::Reader>,
    /// What the view on GitHub is sorted by first.
    pub order: Order,
    /// The rows of each group by the order asked for last.
    ordered: RefCell<(Order, Vec<Vec<usize>>)>,
    pub total: usize,
    pub parent_missing: bool,
}

impl Table {
    pub fn read(
        path: &Path,
        project: &Project,
        view: &View,
        query: Option<String>,
    ) -> io::Result<Self> {
        let selector = views::table::Selector {
            view_id: Some(view.id.clone()),
            query_override: query,
            ..Default::default()
        };
        let (result, reader) = views::table::run(
            path,
            Some(&project.owner),
            &project.owner_type,
            project.number,
            &selector,
        )?;
        Ok(Self {
            reader: Some(reader),
            ..Self::from_reply(project, view, result)?
        })
    }

    /// The field that moving a card changes. None when the columns cannot be changed here.
    pub fn movable(&self) -> Option<&Field> {
        let field = self.column.as_ref()?;
        (self.editable && field.kind == "single-select").then_some(field)
    }

    /// How a view that asks for `wanted` can be shown.
    pub fn layout(&self, wanted: Layout) -> Layout {
        match wanted {
            Layout::Board if self.board.is_empty() => Layout::Table,
            Layout::Roadmap if self.roadmap.is_none() => Layout::Table,
            _ => wanted,
        }
    }

    /// The rows of each group, or all of them where the view has no groups. `order` is another
    /// than that of the view on GitHub.
    pub fn ordered(&self, order: &Order) -> Ref<'_, Vec<Vec<usize>>> {
        let known = self.ordered.borrow();
        if known.0 == *order && !known.1.is_empty() {
            return Ref::map(known, |(_, rows)| rows);
        }
        drop(known);
        let mut groups = if self.groups.is_empty() {
            vec![(0..self.rows.len()).collect()]
        } else {
            (self.groups.iter().map(|group| group.rows.clone())).collect::<Vec<_>>()
        };
        let field = order.as_ref().and_then(|(key, descending)| {
            let field = self.columns.iter().find(|field| field.key() == key)?;
            Some((field, *descending))
        });
        if let Some((field, descending)) = field {
            let sort = Sort {
                direction: if descending { "DESC" } else { "ASC" }.into(),
                field: field.clone(),
            };
            for rows in &mut groups {
                rows.sort_by(|a, b| compare(&self.rows[*a], &self.rows[*b], &sort));
            }
        }
        *self.ordered.borrow_mut() = (order.clone(), groups);
        Ref::map(self.ordered.borrow(), |(_, rows)| rows)
    }

    /// The same table after one cell was saved.
    pub fn with_cell(
        &self,
        project: &Project,
        view: &View,
        item: &str,
        field: &str,
        cell: Option<&Value>,
    ) -> io::Result<Self> {
        let mut reply = self.source.clone();
        let rows = reply["data"]["rows"].as_array_mut().ok_or_else(missing)?;
        if let Some(row) = rows.iter_mut().find(|row| row["id"] == item) {
            row["fieldValuesByFieldId"][field] = cell.cloned().unwrap_or_default();
        }
        Ok(Self {
            reader: self.reader.clone(),
            ..Self::from_reply(project, view, reply)?
        })
    }

    pub fn from_reply(project: &Project, view: &View, reply: Value) -> io::Result<Self> {
        let mut result = checked(reply)?;
        let source = result.clone();
        let data: Snapshot = serde_json::from_value(result["data"].take())?;
        let mut config = data.selected_view;
        if !project.matches(&data.project)
            || config.view.id != view.id
            || config.view.number != view.number
            || config.view.layout != view.layout
            || data.rows.len() > data.total_count
        {
            return Err(io::Error::other(
                "The selected project or view changed. Choose it again.",
            ));
        }
        let mut rows = data.rows;
        if !config.sort_by_fields.is_empty() {
            rows.sort_by(|a, b| {
                config
                    .sort_by_fields
                    .iter()
                    .map(|sort| compare(a, b, sort))
                    .find(|order| *order != Ordering::Equal)
                    .unwrap_or(Ordering::Equal)
            });
        }
        let group_by = config
            .group_by_fields
            .first()
            .map(|field| group(&rows, field, false))
            .unwrap_or_default();
        let single = || config.fields.iter().filter(|f| f.kind == "single-select");
        let board_field = config
            .vertical_group_by_fields
            .first()
            .filter(|f| matches!(f.kind.as_str(), "single-select" | "iteration"))
            .or_else(|| single().find(|f| f.name.eq_ignore_ascii_case("status")))
            .or_else(|| single().next());
        let column = board_field.cloned();
        let board = column
            .as_ref()
            .map(|field| group(&rows, field, true))
            .unwrap_or_default();
        let roadmap = (config.view.layout == "ROADMAP_LAYOUT")
            .then(|| {
                let sorts = config.sort_by_fields.iter().map(|sort| &sort.field);
                let mut fields = config.fields.iter().collect::<Vec<_>>();
                // A field that is shown and sorted by is still one field.
                for field in sorts.chain(&config.group_by_fields) {
                    if fields.iter().all(|known| known.id != field.id) {
                        fields.push(field);
                    }
                }
                let mut colors = config.group_by_fields.iter().chain(&config.fields);
                let color = colors.find(|f| f.kind == "single-select");
                Timeline::new(&rows, &fields, color)
            })
            .flatten();
        let title = config
            .fields
            .iter()
            .position(Field::is_title)
            .unwrap_or_else(|| {
                config.fields.insert(0, Field::synthetic("TITLE", "Title"));
                0
            });
        config
            .fields
            .insert(title + 1, Field::synthetic("ITEM_TYPE", "Type"));
        Ok(Self {
            source,
            editable: data.project.editable,
            project_id: data.project.id,
            filter: config.filter,
            columns: config.fields,
            rows,
            groups: group_by,
            board,
            column,
            roadmap,
            reader: None,
            order: (config.sort_by_fields.first())
                .map(|sort| (sort.field.key().to_owned(), sort.direction == "DESC")),
            ordered: Default::default(),
            total: data.total_count,
            parent_missing: data.parent_field_dropped,
        })
    }
}
