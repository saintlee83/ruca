use super::*;
use crate::issues::{Issues, Source, Tasks, View};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::{Value, json};

/// The page as Tasks draws it, with what Tasks keeps of it.
#[derive(Default)]
pub(super) struct Page {
    pub projects: Projects,
    pub markdown: CommonMarkCache,
    pub links: Links,
    pub columns: grid::Layouts,
    pub add_project: bool,
    pub start: Option<Start>,
    pub opened: Option<String>,
}

impl Page {
    /// The path does not exist, so every read fails before it could reach GitHub.
    pub fn draw(&mut self, ui: &mut Ui) {
        let shared = Shared {
            markdown: &mut self.markdown,
            links: &mut self.links,
            columns: &mut self.columns,
            add_project: &mut self.add_project,
        };
        let path = Path::new("offline-project-that-does-not-exist");
        let (start, opened) = self.projects.show(ui, path, shared);
        self.start = start.or(self.start.take());
        self.opened = opened.or(self.opened.take());
    }
}

pub(super) fn draw(ui: &mut Ui, projects: &mut Projects) {
    let mut page = Page {
        projects: std::mem::take(projects),
        ..Default::default()
    };
    page.draw(ui);
    *projects = page.projects;
}

/// The page with `table` in it, which has the views of `list`.
pub(super) fn page(list: ProjectViews, table: Table) -> Harness<'static, Page> {
    let mut state = Selection::new(Choice::Card(list.project.clone()));
    state.views = Read::Ready(list);
    state.select(0);
    state.table = Read::Ready(table);
    let page = Page {
        projects: Projects {
            selection: Some(Box::new(state)),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut h = Harness::builder()
        .with_size(egui::vec2(1150.0, 680.0))
        .build_ui_state(|ui, page: &mut Page| page.draw(ui), page);
    crate::configure_style(&h.ctx);
    h.run_steps(3);
    h
}

fn identity() -> Value {
    json!({"id":"P","host":"github.com","owner":"acme","ownerType":"organization","number":12,"title":"Road safety"})
}

fn project() -> data::Project {
    serde_json::from_value(identity()).unwrap()
}

fn view() -> data::View {
    serde_json::from_value(json!({"id":"V","name":"Sprint","layout":"TABLE_LAYOUT","number":3}))
        .unwrap()
}

fn reply() -> Value {
    let title = json!({"kind":"field","dataType":"TITLE","name":"Title","id":"T"});
    let status = json!({"kind":"single-select","dataType":"SINGLE_SELECT","id":"S","name":"Status",
        "options":[{"id":"todo","name":"Ready","color":"GREEN"},{"id":"doing","name":"Busy","color":"BLUE"}]});
    let number = json!({"kind":"field","dataType":"NUMBER","id":"P","name":"Estimate"});
    let mut config = json!({"id":"V","number":3,"name":"Sprint","layout":"TABLE_LAYOUT","filter":"is:open",
        "fields":[title,status,number,{"kind":"field","dataType":"REPOSITORY","name":"Repository","id":"R"}],
        "groupByFields":[],"sortByFields":[{"direction":"DESC","field":number}]});
    config["verticalGroupByFields"] = json!([status]);
    json!({"ok":true,"data":{"project":identity(),"selectedView":config,"totalCount":4,"parentFieldDropped":false,
    "rows":[
        {"id":"A","itemType":"ISSUE","content":{"title":"Fix crash","number":4,"state":"OPEN","repository":"acme/demo","url":"https://github.com/acme/demo/issues/4","assignees":[{"login":"lee"}]},
         "fieldValuesByFieldId":{"S":{"kind":"single-select","name":"Ready","optionId":"todo"},"P":{"kind":"number","number":0}}},
        {"id":"B","itemType":"PULL_REQUEST","content":{"title":"Update docs","number":8,"repository":"acme/help","url":"https://other.example/pr/8"},
         "fieldValuesByFieldId":{"S":{"kind":"single-select","name":"Retired","optionId":"old"},"P":{"kind":"number","number":10}}},
        {"id":"C","itemType":"DRAFT_ISSUE","content":{"title":"Next steps","body":"First pass"},"fieldValuesByFieldId":{}},
        {"id":"D","itemType":"REDACTED","content":{"title":"Hidden","repository":"hidden/repo","url":"https://github.com/hidden/repo/issues/1"},
         "fieldValuesByFieldId":{"S":{"kind":"single-select","name":"Ready","optionId":"todo"}}}
    ]}})
}

fn table() -> Table {
    Table::from_reply(&project(), &view(), reply()).unwrap()
}

#[test]
fn table_order_columns_and_board_buckets_share_the_same_items() {
    let table = table();
    assert_eq!(
        table.rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["B", "A", "C", "D"]
    );
    assert_eq!(
        table
            .columns
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        ["Title", "Type", "Status", "Estimate", "Repository"]
    );
    assert_eq!(table.rows[1].cell(&table.columns[3]), "0");
    assert_eq!(table.rows[0].kind(), "PR");
    assert!(table.rows[0].url("github.com").is_none());
    assert_eq!(table.rows[2].body(), Some("First pass"));
    assert_eq!(table.rows[3].title(), "Restricted item");
    assert!(table.rows[3].facts().is_empty());
    assert!(table.rows[3].url("github.com").is_none());
    assert!(table.rows[3].cell(&table.columns[4]).is_empty());
    let columns = table
        .board
        .iter()
        .map(|c| (c.label.as_str(), c.rows.clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        columns,
        [
            ("Ready", vec![1]),
            ("Busy", vec![]),
            ("Retired", vec![0]),
            ("No Status", vec![2, 3])
        ]
    );
}

#[test]
fn title_sort_ignores_display_numbers_and_orders_drafts_with_issues_and_prs() {
    let mut data = reply();
    let rows = &mut data["data"]["rows"];
    rows[0]["content"]["number"] = json!(10);
    rows[0]["content"]["title"] = json!("Zebra");
    rows[1]["content"]["number"] = json!(20);
    rows[1]["content"]["title"] = json!("alpha");
    for (direction, expected) in [
        (
            "ASC",
            ["#20  alpha", "Next steps", "#10  Zebra", "Restricted item"],
        ),
        (
            "DESC",
            ["#10  Zebra", "Next steps", "#20  alpha", "Restricted item"],
        ),
    ] {
        let config = &mut data["data"]["selectedView"];
        config["sortByFields"] = json!([{"direction":direction,"field":config["fields"][0]}]);
        let table = Table::from_reply(&project(), &view(), data.clone()).unwrap();
        assert_eq!(
            table.rows.iter().map(|row| row.title()).collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn cells_that_begin_with_a_number_are_sorted_by_it() {
    let field = |id: &str, kind: &str| json!({"kind":"field","dataType":kind,"id":id,"name":id});
    let fields = [
        field("Parent", "PARENT_ISSUE"),
        field("Progress", "SUB_ISSUES_PROGRESS"),
        field("Links", "LINKED_PULL_REQUESTS"),
    ];
    let link = |number: u64| json!({"number":number,"title":"Other","url":""});
    let mut data = reply();
    // As texts, all three of the first row come before those of the second.
    for (row, number, completed, percent) in [(0, 10, 10, 83), (1, 9, 3, 30)] {
        let content = &mut data["data"]["rows"][row]["content"];
        content["parentIssue"] = link(number);
        content["subIssuesProgress"] =
            json!({"completed":completed,"total":12,"percentCompleted":percent});
        content["linkedPullRequests"] = json!({"totalCount":1,"pullRequests":[link(number)]});
    }
    for field in &fields {
        for (direction, expected) in [
            ("ASC", ["B", "A", "C", "D"]),
            ("DESC", ["A", "B", "C", "D"]),
        ] {
            let config = &mut data["data"]["selectedView"];
            config["fields"] = json!(fields);
            config["sortByFields"] = json!([{"direction":direction,"field":field}]);
            let table = Table::from_reply(&project(), &view(), data.clone()).unwrap();
            let order: Vec<_> = table.rows.iter().map(|row| row.id.as_str()).collect();
            assert_eq!(order, expected, "{field} {direction}");
        }
    }
}

#[test]
fn board_uses_the_saved_iteration_or_the_status_fallback() {
    let mut data = reply();
    let iteration = json!({"id":"I","name":"Sprint","kind":"iteration","dataType":"ITERATION",
        "iterations":[{"id":"v3","title":"Sprint 3"},{"id":"v4","title":"Sprint 4"}]});
    data["data"]["selectedView"]["verticalGroupByFields"] = json!([iteration]);
    data["data"]["rows"][0]["fieldValuesByFieldId"]["I"] =
        json!({"kind":"iteration","iterationId":"v4","title":"Sprint 4"});
    let snapshot = Table::from_reply(&project(), &view(), data.clone()).unwrap();
    assert!(snapshot.board[0].rows.is_empty());
    assert_eq!(snapshot.board[1].label, "Sprint 4");
    assert_eq!(snapshot.board[1].rows, [1]);
    let config = &mut data["data"]["selectedView"];
    config
        .as_object_mut()
        .unwrap()
        .remove("verticalGroupByFields");
    config["groupByFields"] = json!([config["fields"][1]]);
    let snapshot = Table::from_reply(&project(), &view(), data).unwrap();
    assert_eq!(snapshot.board[0].label, "Ready");
    assert_eq!(snapshot.groups.len(), 3);
}

#[test]
fn a_view_cannot_publish_results_for_a_different_project_host_or_view() {
    for (key, value) in [
        ("host", json!("other.example")),
        ("owner", json!("another")),
        ("number", json!(9)),
        ("id", json!("other")),
    ] {
        let mut data = reply();
        data["data"]["project"][key] = value;
        assert!(Table::from_reply(&project(), &view(), data).is_err());
    }
    let mut data = reply();
    data["data"]["selectedView"]["id"] = json!("different");
    assert!(Table::from_reply(&project(), &view(), data).is_err());
    let error = json!({"ok":false,"error":{"type":"too_large","message":"Over 500 items."}});
    assert!(
        Table::from_reply(&project(), &view(), error)
            .err()
            .unwrap()
            .to_string()
            .contains("Narrow")
    );
}

fn catalog() -> Catalog {
    serde_json::from_value(json!({"ok":true,"projects":[identity()],
        "partialFailures":[{"owner":"*","message":"Organization unavailable."}]}))
    .unwrap()
}

#[test]
fn github_mode_opens_a_filterable_picker_with_partial_results() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    let mut tasks = Tasks::new(View::Issues, Source::GitHub);
    tasks.path = path.clone();
    tasks.issues = Some(Issues::default());
    tasks.projects.catalog = Read::Ready(catalog());
    let mut markdown = egui_commonmark::CommonMarkCache::default();
    let mut h = Harness::builder()
        .with_size(egui::vec2(860.0, 500.0))
        .build_ui_state(
            move |ui, tasks: &mut Tasks| {
                tasks.show(ui, &path, &mut markdown);
            },
            tasks,
        );
    h.get_by_label("Projects").click();
    h.run_steps(3);
    assert_eq!(h.state().view, View::Projects);
    h.get_by_label("Choose a GitHub project");
    h.get_by_label_contains("Organization unavailable");
    h.get_by_label("Road safety  ·  acme/12");
    h.state_mut().projects.input = "missing".into();
    h.run_steps(2);
    h.get_by_label("No matching projects.");
    h.get_by_label("Issues").click();
    h.run_steps(2);
    h.state_mut().path = root.path().join("different");
    h.run_steps(2);
    assert!(matches!(h.state().projects.catalog, Read::Idle));
    assert!(h.state().projects.input.is_empty());
}

fn loaded() -> Harness<'static, Page> {
    let list = ProjectViews {
        project: project(),
        views: vec![view()],
    };
    let mut h = page(list, table());
    h.state_mut().projects.catalog = Read::Ready(catalog());
    h.state_mut().projects.selection.as_mut().unwrap().draft = "is:open".into();
    h.run_steps(1);
    h
}

fn click(h: &mut Harness<'_, Page>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

#[test]
fn table_and_board_open_the_same_detail_and_links_require_a_click() {
    let mut h = loaded();
    h.get_by_label("Sort by Estimate, descending");
    h.get_by_label("Restricted item");
    assert!(h.query_by_label("Hidden").is_none());
    click(&mut h, "#4  Fix crash");
    h.get_by_label("Issue #4");
    assert!(h.state().opened.is_none());
    click(&mut h, "Open on GitHub");
    assert_eq!(
        h.state().opened.as_deref(),
        Some("https://github.com/acme/demo/issues/4")
    );
    click(&mut h, "Back");
    click(&mut h, "Board");
    h.get_by_label("No Status");
    h.get_by_label("Busy");
    click(&mut h, "#4  Fix crash");
    h.get_by_label("Issue #4");
    click(&mut h, "Back");
    h.get_by_label("Busy");
    click(&mut h, "Open view in GitHub");
    assert_eq!(
        h.state().opened.as_deref(),
        Some("https://github.com/orgs/acme/projects/12/views/3")
    );
    click(&mut h, "Choose project");
    h.get_by_label("Choose a GitHub project");
}

#[test]
fn view_failures_and_empty_results_have_distinct_recovery_states() {
    let mut h = loaded();
    let mut empty = table();
    empty.total = 0;
    empty.rows.clear();
    h.state_mut().projects.selection.as_mut().unwrap().table = Read::Ready(empty);
    h.run_steps(2);
    h.get_by_label("No items match this view.");
    h.state_mut().projects.selection.as_mut().unwrap().table =
        Read::Failed(io::Error::other("Project unavailable"));
    h.run_steps(2);
    h.get_by_label("Project unavailable");
    h.get_by_label("Retry");
    assert!(h.query_by_label("No items match this view.").is_none());
}

#[test]
fn a_different_view_retires_the_previous_read_and_keeps_its_own_filter() {
    let ctx = egui::Context::default();
    let mut state = Selection::new(Choice::Card(project()));
    let mut second = view();
    second.id = "board".into();
    second.number = 4;
    second.layout = "BOARD_LAYOUT".into();
    state.views = Read::Ready(ProjectViews {
        project: project(),
        views: vec![view(), second],
    });
    state.filters.insert("V".into(), "assignee:@me".into());
    state.filters.insert("board".into(), String::new());
    state.select(0);
    assert_eq!(state.draft, "assignee:@me");
    state.table = Read::Pending(Job::start(&ctx, || Ok(table())));
    state.detail = Some(2);
    state.select(1);
    assert!(state.layout == Layout::Board && state.detail.is_none());
    assert!(matches!(state.table, Read::Idle));
    assert_eq!(state.filters.get("board").map(String::as_str), Some(""));
    assert!(state.draft.is_empty());
    state.select(0);
    assert_eq!(state.draft, "assignee:@me");
    assert!(state.layout == Layout::Table);
}

#[test]
fn absent_grouping_does_not_offer_an_empty_board() {
    let mut h = loaded();
    let mut data = reply();
    data["data"]["selectedView"]["fields"] = json!([]);
    data["data"]["selectedView"]["verticalGroupByFields"] = json!([]);
    let plain = Table::from_reply(&project(), &view(), data).unwrap();
    assert!(plain.board.is_empty());
    h.state_mut().projects.selection.as_mut().unwrap().table = Read::Ready(plain);
    h.run_steps(2);
    h.get_by_label("Sort by Title");
    h.get_by_label("#4  Fix crash");
    assert!(h.query_by_label("Board").is_none());
}
