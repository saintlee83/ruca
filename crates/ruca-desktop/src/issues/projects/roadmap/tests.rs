use super::super::{
    Choice, Projects, Read, Selection,
    data::{Project, ProjectViews, Table, View, stored},
};
use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::github::projects::FieldValue;
use serde_json::json;
use std::path::Path;

fn date(text: &str) -> Date {
    text.parse().unwrap()
}

fn field(id: &str, name: &str) -> Value {
    match id {
        "I" => json!({"kind":"iteration","dataType":"ITERATION","id":id,"name":name,"iterations":[
            {"id":"i1","title":"Sprint 1","startDate":"2027-12-27","duration":14},
            {"id":"i2","title":"Sprint 2","startDate":"2028-02-28","duration":7}]}),
        "S" => json!({"kind":"single-select","dataType":"SINGLE_SELECT","id":id,"name":name,
            "options":[{"id":"todo","name":"Ready","color":"GREEN"},{"id":"done","name":"Shipped","color":"PURPLE"}]}),
        _ => json!({"kind":"field","dataType":"DATE","id":id,"name":name}),
    }
}

fn day_cell(date: impl ToString) -> Value {
    json!({"kind":"date","date":date.to_string(),"fieldName":"Hidden day"})
}

fn item(number: usize, cells: Value) -> Value {
    json!({"id":format!("N{number}"),"itemType":"ISSUE","fieldValuesByFieldId":cells,
        "content":{"title":format!("Task {number}"),"number":number,"url":format!("https://github.com/acme/demo/issues/{number}")}})
}

fn identity() -> Value {
    json!({"id":"P","host":"github.com","owner":"acme","ownerType":"organization","number":12,"title":"Road safety"})
}

fn project() -> Project {
    serde_json::from_value(identity()).unwrap()
}

fn view() -> View {
    serde_json::from_value(json!({"id":"V","name":"Plan","layout":"ROADMAP_LAYOUT","number":3}))
        .unwrap()
}

fn table(fields: Value, group: Value, rows: Vec<Value>) -> Table {
    let reply = json!({"ok":true,"data":{"project":identity(),"totalCount":rows.len(),"parentFieldDropped":false,
        "selectedView":{"id":"V","number":3,"name":"Plan","layout":"ROADMAP_LAYOUT","fields":fields,"groupByFields":group},
        "rows":rows}});
    Table::from_reply(&project(), &view(), reply).unwrap()
}

fn spans(fields: Value, rows: &[Value]) -> Vec<Option<String>> {
    let rows = rows.iter().enumerate().map(|(n, v)| item(n, v.clone()));
    let table = table(fields, json!([]), rows.collect());
    let spans = table.roadmap.unwrap().spans;
    spans.iter().map(|s| s.map(|s| s.label())).collect()
}

#[test]
fn items_without_usable_dates_have_no_bar_and_reversed_dates_keep_theirs() {
    let fields = json!([field("A", "Start date"), field("B", "Target date")]);
    let both = |a: &str, b: &str| json!({"A":day_cell(a),"B":day_cell(b)});
    let shown = spans(
        fields,
        &[
            both("2027-12-31", "2028-01-01"),
            both("2028-03-01", "2028-02-29"),
            both("2027-02-29", "2028-02-05T23:59:59-11:00"),
            both("soon", ""),
            json!({}),
        ],
    );
    let expected = [
        Some("Dec 31, 2027 – Jan 1, 2028"),
        Some("Feb 29, 2028 – Mar 1, 2028"),
        Some("Feb 5, 2028"),
        None,
        None,
    ];
    assert_eq!(shown, expected.map(|s| s.map(str::to_owned)));
}

#[test]
fn an_iteration_ends_on_its_last_day_whatever_its_length() {
    let days = |start: &str, duration: u64| {
        let value = json!({"startDate":start,"duration":duration});
        Span::iteration(&value).map(|span| (span.start.to_string(), span.last.to_string()))
    };
    let pair = |a: &str, b: &str| Some((a.to_owned(), b.to_owned()));
    assert_eq!(days("2027-12-27", 14), pair("2027-12-27", "2028-01-09"));
    assert_eq!(days("2028-02-28", 2), pair("2028-02-28", "2028-02-29"));
    assert_eq!(days("2028-02-28", 0), pair("2028-02-28", "2028-02-28"));
    for duration in [4_000_000, i64::MAX as u64] {
        assert_eq!(
            days("2028-02-28", duration),
            pair("2028-02-28", "9999-12-31")
        );
    }
    assert_eq!(days("", 14), None);
}

#[test]
fn the_fields_that_place_items_follow_their_names_then_their_order() {
    let placed = |fields: Value, group: Value, cells: Value| {
        let table = table(fields, group, vec![item(1, cells)]);
        table.roadmap.map(|roadmap| roadmap.placed)
    };
    let of = |names: &[&str]| {
        let named = |(at, name): (usize, &&str)| field(&format!("D{at}"), name);
        let fields = names.iter().enumerate().map(named).collect::<Vec<_>>();
        placed(json!(fields), json!([]), json!({}))
    };
    assert_eq!(
        of(&["Due", "Review", "Kick-off"]).unwrap(),
        "Kick-off → Due"
    );
    assert_eq!(of(&["Due", "Review"]).unwrap(), "Review → Due");
    assert_eq!(of(&["Review", "Start"]).unwrap(), "Start → Review");
    assert_eq!(of(&["First", "Second"]).unwrap(), "First → Second");
    assert_eq!(of(&["Review"]).unwrap(), "Review");
    assert!(of(&[]).is_none());
    let sprint = field("I", "Sprint");
    let one = json!([field("A", "Due"), sprint]);
    assert_eq!(placed(one, json!([]), json!({})).unwrap(), "Sprint");
    // Hidden fields are found where the view groups, then in the items.
    assert_eq!(
        placed(json!([]), json!([sprint]), json!({})).unwrap(),
        "Sprint"
    );
    let hidden = json!({"A":day_cell("2028-01-01")});
    assert_eq!(placed(json!([]), json!([]), hidden).unwrap(), "Hidden day");
}

#[test]
fn bars_meet_at_month_and_year_ends_and_leap_days_count() {
    let today = date("2028-02-15");
    let scale = |zoom| Scale::new(std::iter::empty(), zoom, today);
    let months = scale(Zoom::Month);
    assert_eq!((months.label(0), months.count), ("Jan 2028".into(), 6));
    assert_eq!(months.label(1), "Feb");
    assert_eq!(months.at(date("2028-02-01"), false), 1.0);
    assert_eq!(months.at(date("2028-02-29"), false), 1.0 + 28.0 / 29.0);
    assert_eq!(months.at(date("2028-02-29"), true), 2.0);
    let quarters = scale(Zoom::Quarter);
    assert_eq!(quarters.label(0), "Q4 2027");
    assert_eq!(quarters.at(date("2027-12-31"), true), 1.0);
    assert_eq!(quarters.at(date("2028-01-01"), false), 1.0);
    assert_eq!(quarters.at(date("2028-02-29"), true), 1.0 + 60.0 / 91.0);
    let years = scale(Zoom::Year);
    assert_eq!((years.label(0), years.count), ("2027".into(), 3));
    assert_eq!(years.at(date("2028-12-31"), false), 1.0 + 365.0 / 366.0);
    assert_eq!(years.at(date("2028-12-31"), true), 2.0);
}

#[test]
fn a_mistyped_year_neither_grows_the_timeline_without_end_nor_hides_today() {
    let today = date("2028-02-15");
    let span = |start, last| Span {
        start: date(start),
        last: date(last),
        point: false,
    };
    for zoom in [Zoom::Month, Zoom::Quarter, Zoom::Year] {
        for wide in [
            span("0000-01-01", "9999-12-31"),
            span("0000-01-01", "2028-03-01"),
            span("2028-01-01", "9999-12-31"),
        ] {
            let scale = Scale::new([wide].into_iter(), zoom, today);
            assert!(scale.count <= MOST);
            let now = scale.at(today, false);
            assert!(now >= 1.0 && now < scale.count as f32 - 1.0);
            assert!(scale.at(wide.start, false) < scale.at(wide.last, true));
        }
    }
}

#[test]
fn an_iteration_saved_in_the_table_moves_the_bar() {
    let sprint = field("I", "Sprint");
    let choices = sprint["iterations"].as_array().unwrap().clone();
    let old = table(json!([sprint]), json!([]), vec![item(1, json!({}))]);
    assert!(old.roadmap.as_ref().unwrap().spans[0].is_none());
    let cell = stored(&choices, &FieldValue::IterationId("i2".into())).unwrap();
    let new = old.with_cell(&project(), &view(), "N1", "I", Some(&cell));
    let span = new.unwrap().roadmap.unwrap().spans[0].unwrap();
    assert_eq!(span.label(), "Feb 28, 2028 – Mar 5, 2028");
}

fn window(table: Table) -> Harness<'static, Projects> {
    let mut selection = Selection::new(Choice::Card(project()));
    selection.views = Read::Ready(ProjectViews {
        project: project(),
        views: vec![view()],
    });
    selection.select(0);
    selection.table = Read::Ready(table);
    let projects = Projects {
        selection: Some(Box::new(selection)),
        ..Default::default()
    };
    let mut ui = Harness::builder()
        .with_size(egui::vec2(1100.0, 600.0))
        .build_ui_state(
            |ui, projects: &mut Projects| {
                projects.show(ui, Path::new("offline-project-that-does-not-exist"));
            },
            projects,
        );
    crate::configure_style(&ui.ctx);
    ui.run_steps(3);
    ui
}

fn click(ui: &mut Harness<'_, Projects>, label: &str) {
    ui.get_by_label(label).click();
    ui.run_steps(3);
}

#[test]
fn a_bar_opens_its_item_and_groups_fold_and_the_zoom_is_kept() {
    let today = jiff::Zoned::now().date();
    let fields = json!([field("A", "Start"), field("B", "End"), field("S", "Status")]);
    let ready = json!({"kind":"single-select","optionId":"todo","name":"Ready","color":"GREEN"});
    let last = today.saturating_add(Length::new().days(20));
    let rows = vec![
        item(1, json!({"A":day_cell(today),"B":day_cell(last),"S":ready})),
        item(2, json!({"A":day_cell(today)})),
        item(3, json!({"S":ready})),
        json!({"id":"R","itemType":"REDACTED","content":{"title":"Hidden"},"fieldValuesByFieldId":{"A":day_cell(today)}}),
    ];
    let mut ui = window(table(fields, json!([field("S", "Status")]), rows));
    ui.get_by_label("Placed by Start → End");
    ui.get_by_label("·  2 without dates");
    assert!(ui.query_by_label_contains("Hidden").is_none());
    let text = |date: Date| date.strftime("%b %-d, %Y").to_string();
    let range = format!("#1  Task 1 — {} – {}", text(today), text(last));
    ui.get_by_label(&format!("#2  Task 2 — {}", text(today)));
    click(&mut ui, &range);
    ui.get_by_label("Back to view");
    ui.get_by_label("#1  Task 1");
    click(&mut ui, "Back to view");
    click(&mut ui, "Year");
    ui.get_by_label(&today.year().to_string());
    click(&mut ui, "Ready  ·  2");
    assert!(ui.query_by_label(&range).is_none());
    ui.get_by_label("#2  Task 2");
    click(&mut ui, "Table");
    ui.get_by_label("Type");
    click(&mut ui, "Roadmap");
    // The zoom and the folded group are as they were.
    ui.get_by_label(&today.year().to_string());
    assert!(ui.query_by_label(&range).is_none());
}

#[test]
fn only_visible_rows_are_drawn_and_a_view_without_dates_lists_its_items() {
    let today = jiff::Zoned::now().date();
    let rows = |cells: Value| (0..5000).map(|n| item(n, cells.clone())).collect();
    let dated = rows(json!({"A":day_cell(today)}));
    let mut ui = window(table(json!([field("A", "Due")]), json!([]), dated));
    let bars = |ui: &Harness<'_, Projects>| ui.query_all_by_label_contains(" — ").count();
    assert!((5..40).contains(&bars(&ui)));
    let pos = egui::pos2(700.0, 400.0);
    ui.input_mut().events.push(egui::Event::PointerMoved(pos));
    ui.input_mut().events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -3000.0),
        modifiers: Default::default(),
    });
    ui.run_steps(60);
    assert!((5..40).contains(&bars(&ui)));
    assert!(ui.query_by_label("#1  Task 1").is_none());
    ui.get_by_label("#105  Task 105");
    // The dates stay at the top.
    ui.get_by_label("Item");

    let ui = window(table(json!([]), json!([]), vec![item(1, json!({}))]));
    ui.get_by_label_contains("no date or iteration field");
    ui.get_by_label("Type");
    ui.get_by_label("#1  Task 1");
}

#[test]
fn today_brings_back_the_part_of_the_timeline_the_user_left() {
    let today = jiff::Zoned::now().date();
    let old = today.saturating_sub(Length::new().years(3));
    let rows = vec![item(1, json!({"A":day_cell(old),"B":day_cell(today)}))];
    let fields = json!([field("A", "Start"), field("B", "End")]);
    let mut ui = window(table(fields, json!([]), rows));
    click(&mut ui, "Quarter");
    let label = |date: Date| format!("Q{} {}", (date.month() - 1) / 3 + 1, date.year());
    ui.get_by_label(&label(today));
    assert!(ui.query_by_label(&label(old)).is_none());
    let pos = egui::pos2(700.0, 400.0);
    ui.input_mut().events.push(egui::Event::PointerMoved(pos));
    ui.input_mut().events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(5000.0, 0.0),
        modifiers: Default::default(),
    });
    ui.run_steps(60);
    ui.get_by_label(&label(old));
    assert!(ui.query_by_label(&label(today)).is_none());
    click(&mut ui, "Today");
    ui.get_by_label(&label(today));
}

#[test]
fn a_view_sorted_by_a_field_it_shows_is_placed_as_without_the_sort() {
    let due = field("D", "Due");
    let reply = json!({"ok":true,"data":{"project":identity(),"totalCount":1,"parentFieldDropped":false,
        "selectedView":{"id":"V","number":3,"name":"Plan","layout":"ROADMAP_LAYOUT",
            "fields":[due, field("I", "Sprint")],"groupByFields":[due],
            "sortByFields":[{"direction":"ASC","field":due}]},
        "rows":[item(1, json!({"I":{"kind":"iteration","iterationId":"i1","title":"Sprint 1",
            "startDate":"2027-12-27","duration":14}}))]}});
    let table = Table::from_reply(&project(), &view(), reply).unwrap();
    let timeline = table.roadmap.unwrap();
    assert_eq!(timeline.placed, "Sprint");
    assert!(timeline.spans[0].is_some());
}
