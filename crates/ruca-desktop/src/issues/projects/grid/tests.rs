use super::super::{
    data::{Project, ProjectViews, Table, View},
    tests::{Page, page},
};
use super::*;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::{Value, json};

type Window = Harness<'static, Page>;

const KEY: &str = "P:V";

fn identity() -> Value {
    json!({"id":"P","host":"github.com","owner":"acme",
        "ownerType":"organization","number":12,"title":"Road safety"})
}

fn project() -> Project {
    serde_json::from_value(identity()).unwrap()
}

fn view(id: &str, number: u32) -> View {
    serde_json::from_value(json!({"id":id,"name":id,"layout":"TABLE_LAYOUT","number":number}))
        .unwrap()
}

fn row(title: &str, status: Value, estimate: Option<f64>) -> Value {
    let estimate = estimate.map(|n| json!({"kind":"number","number":n}));
    json!({"id":title,"itemType":"DRAFT_ISSUE","content":{"title":title},
        "fieldValuesByFieldId":{"S":status,"E":estimate}})
}

fn field(id: &str, kind: &str, name: &str) -> Value {
    json!({"kind":"field","dataType":kind,"id":id,"name":name})
}

/// Sorted by the estimate on GitHub. Extra text fields make it wide.
fn table(rows: Vec<Value>, extra: usize) -> Table {
    let status = json!({"kind":"single-select","dataType":"SINGLE_SELECT","id":"S","name":"Status",
        "options":[{"id":"todo","name":"Ready"},{"id":"doing","name":"Busy"}]});
    let estimate = field("E", "NUMBER", "Estimate");
    let mut fields = vec![
        status.clone(),
        field("T", "TITLE", "Title"),
        estimate.clone(),
    ];
    fields.extend((0..extra).map(|n| field(&format!("X{n}"), "TEXT", &format!("Extra {n}"))));
    let reply = json!({"ok":true,"data":{"project":identity(),"totalCount":rows.len(),"parentFieldDropped":false,
        "selectedView":{"id":"V","number":3,"name":"V","layout":"TABLE_LAYOUT","fields":fields,
            "groupByFields":[status],"sortByFields":[{"direction":"ASC","field":estimate}]},
        "rows":rows}});
    Table::from_reply(&project(), &view("V", 3), reply).unwrap()
}

fn four() -> Vec<Value> {
    let ready = json!({"kind":"single-select","optionId":"todo","name":"Ready"});
    let busy = json!({"kind":"single-select","optionId":"doing","name":"Busy"});
    vec![
        row("Alpha", ready.clone(), Some(3.0)),
        row("Beta", busy, Some(1.0)),
        row("Gamma", ready, Some(2.0)),
        row("Delta", Value::Null, None),
    ]
}

fn window(extra: usize) -> Window {
    let list = ProjectViews {
        project: project(),
        views: vec![view("V", 3), view("Other", 4)],
    };
    page(list, table(four(), extra))
}

fn point(ui: &mut Window, pos: egui::Pos2, pressed: Option<bool>) {
    ui.input_mut().events.push(match pressed {
        None => egui::Event::PointerMoved(pos),
        Some(pressed) => egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        },
    });
    ui.run_steps(1);
}

fn click(ui: &mut Window, name: &str) {
    let pos = ui.get_by_label(name).rect().center();
    for step in [None, Some(true), Some(false)] {
        point(ui, pos, step);
    }
    ui.run_steps(2);
}

/// The items and the groups from top to bottom.
fn shown(ui: &Window) -> Vec<String> {
    let names = [
        "Alpha",
        "Beta",
        "Gamma",
        "Delta",
        "Ready  ·  2",
        "Busy  ·  1",
        "No Status  ·  1",
    ];
    let mut found = names
        .into_iter()
        .filter_map(|name| Some((ui.query_by_label(name)?.rect().top(), name.to_owned())))
        .collect::<Vec<_>>();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().map(|(_, name)| name).collect()
}

fn width(ui: &Window, column: &str) -> f32 {
    let (edge, head) = (
        format!("Resize column {column}"),
        format!("Sort by {column}"),
    );
    let left = ui.get_by_label_contains(&head).rect().left();
    ui.get_by_label(&edge).rect().center().x - left + EDGE
}

#[test]
fn groups_fold_with_the_pointer_and_the_keyboard_until_another_view_is_shown() {
    let mut ui = window(0);
    let open = [
        "Ready  ·  2",
        "Gamma",
        "Alpha",
        "Busy  ·  1",
        "Beta",
        "No Status  ·  1",
        "Delta",
    ];
    assert_eq!(shown(&ui), open);
    let expanded = |ui: &Window| {
        let row = ui.get_by_label("Ready  ·  2");
        row.accesskit_node().data().is_expanded()
    };
    assert_eq!(expanded(&ui), Some(true));
    click(&mut ui, "Ready  ·  2");
    let folded = [
        "Ready  ·  2",
        "Busy  ·  1",
        "Beta",
        "No Status  ·  1",
        "Delta",
    ];
    assert_eq!(shown(&ui), folded);
    assert_eq!(expanded(&ui), Some(false));
    // It stays folded when the table is read again.
    let selection = ui.state_mut().projects.selection.as_mut().unwrap();
    selection.table = super::super::Read::Ready(table(four(), 0));
    ui.run_steps(2);
    assert_eq!(shown(&ui), folded);
    ui.get_by_label("Ready  ·  2").focus();
    ui.run_steps(1);
    ui.key_press(egui::Key::Enter);
    ui.run_steps(2);
    assert_eq!(shown(&ui), open);
    click(&mut ui, "Busy  ·  1");
    let selection = ui.state_mut().projects.selection.as_mut().unwrap();
    selection.select(1);
    selection.select(0);
    selection.table = super::super::Read::Ready(table(four(), 0));
    ui.run_steps(2);
    assert_eq!(shown(&ui), open);
}

#[test]
fn a_header_sorts_up_then_down_then_as_on_github_and_changes_nothing_there() {
    let mut ui = window(0);
    // GitHub's own order shows until another one is chosen.
    ui.get_by_label("Sort by Estimate, ascending");
    click(&mut ui, "Sort by Title");
    ui.get_by_label("Sort by Title, ascending");
    ui.get_by_label("Sort by Estimate");
    let first = |ui: &Window| shown(ui)[1..3].to_vec();
    assert_eq!(first(&ui), ["Alpha", "Gamma"]);
    ui.get_by_label("Sort by Title, ascending").focus();
    ui.run_steps(1);
    ui.key_press(egui::Key::Enter);
    ui.run_steps(2);
    ui.get_by_label("Sort by Title, descending");
    assert_eq!(first(&ui), ["Gamma", "Alpha"]);
    click(&mut ui, "Sort by Title, descending");
    ui.get_by_label("Sort by Title");
    ui.get_by_label("Sort by Estimate, ascending");
    assert_eq!(first(&ui), ["Gamma", "Alpha"]);
    // Another column begins at its own first turn.
    click(&mut ui, "Sort by Title");
    click(&mut ui, "Sort by Estimate");
    click(&mut ui, "Sort by Estimate, ascending");
    assert_eq!(first(&ui), ["Alpha", "Gamma"]);
    let page = ui.state();
    assert!(!page.projects.cells.unfinished());
    // How it is sorted is not kept, as in Orca.
    assert!(page.columns.is_empty());
    let super::super::Read::Ready(table) = &page.projects.selection.as_ref().unwrap().table else {
        panic!("the table was read again");
    };
    let rows = table.rows.iter().map(|row| row.name()).collect::<Vec<_>>();
    assert_eq!(rows, ["Beta", "Gamma", "Alpha", "Delta"]);
}

#[test]
fn columns_are_hidden_from_the_menu_and_the_title_is_not() {
    let mut ui = window(0);
    click(&mut ui, "Sort by Status");
    click(&mut ui, "Configure columns");
    ui.get_by_label("Columns");
    click(&mut ui, "Title");
    ui.get_by_label("Alpha");
    click(&mut ui, "Status");
    assert!(ui.query_by_label_contains("Sort by Status").is_none());
    assert!(ui.query_by_label("Status: Ready").is_none());
    // A hidden column does not sort the table.
    ui.get_by_label("Sort by Estimate, ascending");
    let hidden = BTreeSet::from(["S".to_owned()]);
    assert_eq!(ui.state().columns[KEY].hidden, hidden);
    // The menu stays open for the next one.
    click(&mut ui, "Status");
    ui.get_by_label("Sort by Status");
    assert!(ui.state().columns.is_empty());
}

#[test]
fn a_column_is_made_wider_with_the_pointer_and_the_keyboard_and_stays_so() {
    let mut ui = window(3);
    let (before, next) = (width(&ui, "Estimate"), width(&ui, "Extra 0"));
    let edge = ui.get_by_label("Resize column Estimate").rect().center();
    // Not from the middle of the edge: the column does not jump to the pointer.
    let grab = edge + vec2(3.0, 0.0);
    point(&mut ui, grab, None);
    point(&mut ui, grab, Some(true));
    point(&mut ui, grab + vec2(30.0, 0.0), None);
    point(&mut ui, grab + vec2(50.0, 0.0), None);
    point(&mut ui, grab + vec2(50.0, 0.0), Some(false));
    ui.run_steps(2);
    assert_eq!(width(&ui, "Estimate"), before + 50.0);
    assert_eq!(width(&ui, "Extra 0"), next);
    // The end of a drag over a header does not sort by it.
    ui.get_by_label("Sort by Estimate, ascending");

    let handle = "Resize column Title";
    let before = width(&ui, "Title");
    ui.get_by_label(handle).focus();
    // egui keeps the arrow keys for a widget from the second frame on.
    ui.run_steps(2);
    ui.key_press(egui::Key::ArrowRight);
    ui.run_steps(2);
    assert_eq!(width(&ui, "Title"), before + 8.0);
    ui.key_press(egui::Key::Home);
    ui.run_steps(2);
    assert_eq!(width(&ui, "Title"), 60.0);
    let kept = ui.state().columns.clone();
    assert_eq!(kept.keys().collect::<Vec<_>>(), [KEY]);
    let text = serde_json::to_string(&kept).unwrap();
    assert_eq!(text, r#"{"P:V":{"widths":{"E":154,"T":60}}}"#);
    let mut again = window(3);
    again.state_mut().columns = serde_json::from_str(&text).unwrap();
    again.run_steps(2);
    assert_eq!(width(&again, "Title"), 60.0);
    assert_eq!(width(&again, "Estimate"), 154.0);
}

#[test]
fn saved_columns_that_make_no_sense_leave_a_table_that_can_be_used() {
    let mut ui = window(0);
    ui.state_mut().columns = serde_json::from_str(
        r#"{"P:V":{"widths":{"S":0,"T":65535,"gone":90},"hidden":["T","gone"],"newer":true}}"#,
    )
    .unwrap();
    ui.run_steps(2);
    assert_eq!(width(&ui, "Status"), 60.0);
    // The title takes no more than half of the page.
    assert!(ui.get_by_label("Sort by Title").rect().width() < 600.0);
    ui.get_by_label("Alpha");
    ui.get_by_label("Resize column Status");
}

#[test]
fn the_title_and_the_header_stay_while_the_rest_scrolls() {
    let mut rows = four();
    rows.extend((0..200).map(|n| row(&format!("Task {n}"), Value::Null, Some(9.0))));
    let list = ProjectViews {
        project: project(),
        views: vec![view("V", 3)],
    };
    let mut ui = page(list, table(rows, 12));
    // A tooltip can have the same text.
    let place = |ui: &Window, name: &str| {
        let button = egui::accesskit::Role::Button;
        ui.get_by_role_and_label(button, name).rect()
    };
    let title = place(&ui, "Gamma");
    let (head, other) = (place(&ui, "Sort by Title"), place(&ui, "Sort by Extra 1"));
    let menu = place(&ui, "Configure columns");
    point(&mut ui, title.center(), None);
    let wheel = |ui: &mut Window, delta| {
        ui.input_mut().events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            modifiers: Default::default(),
        });
        ui.run_steps(60);
    };
    wheel(&mut ui, vec2(-700.0, 0.0));
    assert_eq!(place(&ui, "Gamma").left(), title.left());
    assert_eq!(place(&ui, "Sort by Title"), head);
    assert_eq!(place(&ui, "Configure columns"), menu);
    let moved = place(&ui, "Sort by Extra 1");
    assert!(moved.left() < other.left() - 300.0);
    // Where the title lies over a cell, a click is one on the title.
    for pressed in [true, false] {
        point(&mut ui, title.center(), Some(pressed));
    }
    ui.run_steps(2);
    ui.get_by_label("Back to view");
    click(&mut ui, "Back to view");
    wheel(&mut ui, vec2(0.0, -1500.0));
    assert_eq!(place(&ui, "Sort by Title"), head);
    assert!(place(&ui, "Gamma").top() < title.top() - 1000.0);
}

#[test]
fn a_full_table_draws_only_what_is_in_sight() {
    let rows = (0..500).map(|n| row(&format!("Task {n}"), Value::Null, Some(9.0)));
    let table = table(rows.collect(), 40);
    let (project, mut state) = (project(), State::default());
    let (mut layouts, mut cells) = (Layouts::default(), Cells::default());
    // Without a screen reader, which gets every item.
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0));
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let place = Place {
                    path: std::path::Path::new("offline-project-that-does-not-exist"),
                    project: &project,
                    table: &table,
                };
                let chosen = show(ui, place, "V", &mut state, &mut layouts, &mut cells);
                assert!(chosen.is_none());
            });
        });
    }
    let widgets = ctx.viewport(|v| {
        let layers = v.prev_pass.widgets.layers();
        layers.map(|(_, widgets)| widgets.len()).sum::<usize>()
    });
    // Two for each cell of 27 rows and 8 columns, not of 500 and 43.
    assert!((200..1000).contains(&widgets), "{widgets}");
}
