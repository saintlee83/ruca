use super::super::{
    Choice, Layout, Projects, Read, Selection,
    data::{ProjectViews, Table, View},
};
use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use std::{
    io,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

mod board;

fn project() -> Project {
    serde_json::from_value(json!({"id":"P","host":"github.com","owner":"acme",
        "ownerType":"organization","number":12,"title":"Road safety"}))
    .unwrap()
}

fn view(id: &str, number: u32) -> View {
    serde_json::from_value(json!({"id":id,"name":id,"layout":"TABLE_LAYOUT","number":number}))
        .unwrap()
}

fn reply(view: &str, number: u32, estimate: f64) -> Value {
    let status = json!({"kind":"single-select","dataType":"SINGLE_SELECT","id":"S","name":"Status",
        "options":[{"id":"todo","name":"Ready","color":"GREEN"},{"id":"doing","name":"Busy","color":"BLUE"}]});
    let field = |id: &str, kind: &str, name: &str| json!({"kind":"field","dataType":kind,"id":id,"name":name});
    let sprint = json!({"kind":"iteration","dataType":"ITERATION","id":"I","name":"Sprint","iterations":[
        {"id":"i1","title":"Sprint 1","startDate":"2026-01-05","duration":14,"completed":true},
        {"id":"i2","title":"Sprint 2","startDate":"2026-01-19","duration":14,"completed":false}]});
    let estimates = field("E", "NUMBER", "Estimate");
    json!({"ok":true,"data":{"project":{"id":"P","host":"github.com","owner":"acme","ownerType":"organization","number":12,"title":"Road safety","editable":true},
    "selectedView":{"id":view,"number":number,"name":view,"layout":"TABLE_LAYOUT","filter":"",
        "fields":[field("T","TITLE","Title"),status,sprint,estimates,field("N","TEXT","Note"),field("D","DATE","Due"),field("R","REPOSITORY","Repository")],
        "verticalGroupByFields":[status],"groupByFields":[],"sortByFields":[{"direction":"ASC","field":estimates}]},
    "totalCount":3,"parentFieldDropped":false,"rows":[
        {"id":"A","itemType":"ISSUE","content":{"title":"Alpha","number":1,"repository":"acme/demo"},
         "fieldValuesByFieldId":{"S":{"kind":"single-select","name":"Ready","optionId":"todo"},"E":{"kind":"number","number":estimate},"N":{"kind":"text","text":"first"}}},
        {"id":"B","itemType":"DRAFT_ISSUE","content":{"title":"Beta"},"fieldValuesByFieldId":{"E":{"kind":"number","number":5.0}}},
        {"id":"C","itemType":"REDACTED","content":{"title":"Hidden"},"fieldValuesByFieldId":{"S":{"kind":"single-select","name":"Ready","optionId":"todo"}}}
    ]}})
}

fn table(view_id: &str, number: u32, estimate: f64) -> Table {
    let reply = reply(view_id, number, estimate);
    Table::from_reply(&project(), &view(view_id, number), reply).unwrap()
}

type Sent = Arc<Mutex<Vec<CellEdit>>>;
type Window = Harness<'static, Projects>;

/// The path does not exist, so every read fails before it could reach GitHub.
fn window() -> (Window, Sent, mpsc::Sender<io::Result<()>>) {
    let sent = Sent::default();
    let (reply, replies) = mpsc::channel();
    let (log, replies) = (sent.clone(), Mutex::new(replies));
    let sender: Sender = Arc::new(move |edit| {
        log.lock().unwrap().push(edit.clone());
        replies.lock().unwrap().recv().unwrap()
    });
    let mut selection = Selection::new(Choice::Card(project()));
    selection.views = Read::Ready(ProjectViews {
        project: project(),
        views: vec![view("Plan", 1), view("Other", 2)],
    });
    selection.select(0);
    selection.table = Read::Ready(table("Plan", 1, 1.0));
    let mut projects = Projects {
        selection: Some(Box::new(selection)),
        ..Default::default()
    };
    projects.cells.sender = Some(sender);
    let mut ui = Harness::builder()
        .with_size(egui::vec2(1400.0, 600.0))
        .build_ui_state(
            |ui, projects: &mut Projects| {
                projects.show(ui, Path::new("offline-project-that-does-not-exist"));
            },
            projects,
        );
    crate::configure_style(&ui.ctx);
    ui.run_steps(3);
    (ui, sent, reply)
}

fn click(ui: &mut Window, name: &str) {
    let pos = ui.get_by_label(name).rect().center();
    ui.input_mut().events.push(egui::Event::PointerMoved(pos));
    ui.run_steps(1);
    for pressed in [true, false] {
        ui.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

fn key(ui: &mut Window, key: Key) {
    ui.key_press(key);
    ui.run_steps(2);
}

/// Replaces the draft, as typing over a selected value does.
fn enter(ui: &mut Window, text: &str) {
    ui.state_mut().cells.editor.as_mut().unwrap().draft.clear();
    ui.input_mut().events.push(egui::Event::Text(text.into()));
    ui.run_steps(2);
}

fn settled(ui: &mut Window) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ui.state().cells.writes.is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

fn selection(ui: &mut Window) -> &mut Selection {
    ui.state_mut().selection.as_mut().unwrap()
}

fn rows(ui: &mut Window) -> Vec<String> {
    match &selection(ui).table {
        Read::Ready(table) => table.rows.iter().map(|row| row.id.clone()).collect(),
        _ => panic!("no table"),
    }
}

fn value(edit: &CellEdit) -> Value {
    serde_json::to_value(&edit.value).unwrap()
}

#[test]
fn a_selected_option_is_sent_once_and_shown_after_github_confirms_it() {
    let (mut ui, sent, reply) = window();
    click(&mut ui, "Status: Ready");
    click(&mut ui, "Busy");
    ui.get_by_label("Saving…");
    // The rest of the item waits, and other items stay editable.
    assert!(ui.query_by_label("Estimate: 1").is_none());
    ui.get_by_label("Estimate: 5");
    reply.send(Ok(())).unwrap();
    settled(&mut ui);
    ui.get_by_label("Status: Busy");
    let Read::Ready(table) = &selection(&mut ui).table else {
        panic!("the table was read again");
    };
    assert_eq!(table.board[1].rows, [0]);
    let sent = sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    let edit = &sent[0];
    assert_eq!((&*edit.project, &*edit.item, &*edit.field), ("P", "A", "S"));
    assert_eq!(edit.seen, "todo");
    assert_eq!(value(edit), json!({"singleSelectOptionId":"doing"}));
}

#[test]
fn clear_and_iterations_come_from_the_menu_and_the_same_value_sends_nothing() {
    let (mut ui, sent, reply) = window();
    click(&mut ui, "Status: Ready");
    click(&mut ui, "Ready");
    assert!(sent.lock().unwrap().is_empty());
    click(&mut ui, "Status: Ready");
    click(&mut ui, "Clear");
    reply.send(Ok(())).unwrap();
    settled(&mut ui);
    assert_eq!(ui.get_all_by_label("Status: Select").count(), 2);
    let first = ui.get_all_by_label("Sprint: Select").next().unwrap();
    let pos = first.rect().center();
    for pressed in [true, false] {
        ui.input_mut().events.push(egui::Event::PointerMoved(pos));
        ui.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        ui.run_steps(2);
    }
    ui.get_by_label("Completed");
    ui.get_by_label("Current & upcoming");
    click(&mut ui, "Sprint 2");
    reply.send(Ok(())).unwrap();
    settled(&mut ui);
    ui.get_by_label("Sprint: Sprint 2");
    let sent = sent.lock().unwrap();
    let values: Vec<_> = sent.iter().map(value).collect();
    assert_eq!(values, [Value::Null, json!({"iterationId":"i2"})]);
}

#[test]
fn enter_saves_a_number_that_sorts_again_and_escape_or_no_change_sends_nothing() {
    let (mut ui, sent, reply) = window();
    click(&mut ui, "Estimate: 1");
    enter(&mut ui, "7");
    key(&mut ui, Key::Escape);
    ui.get_by_label("Estimate: 1");
    click(&mut ui, "Estimate: 1");
    enter(&mut ui, "1.0");
    key(&mut ui, Key::Enter);
    assert!(ui.state().cells.editor.is_none() && sent.lock().unwrap().is_empty());
    click(&mut ui, "Estimate: 1");
    enter(&mut ui, "many");
    key(&mut ui, Key::Enter);
    ui.get_by_label("Enter a number such as 3 or 0.5.");
    assert!(sent.lock().unwrap().is_empty());
    enter(&mut ui, "7.5");
    key(&mut ui, Key::Enter);
    assert_eq!(rows(&mut ui), ["A", "B", "C"]);
    reply.send(Ok(())).unwrap();
    settled(&mut ui);
    ui.get_by_label("Estimate: 7.5");
    assert_eq!(rows(&mut ui), ["B", "A", "C"]);
    let sent = sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(value(&sent[0]), json!({"number":7.5}));
}

#[test]
fn undo_does_not_bring_back_the_text_of_another_cell() {
    let (mut ui, sent, _reply) = window();
    click(&mut ui, "Estimate: 1");
    key(&mut ui, Key::Escape);
    click(&mut ui, "Estimate: 5");
    for _ in 0..3 {
        ui.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
        ui.run_steps(2);
    }
    assert_eq!(ui.state().cells.editor.as_ref().unwrap().draft, "5");
    assert!(sent.lock().unwrap().is_empty());
}

#[test]
fn clicking_away_saves_text_and_an_empty_field_clears_it() {
    let (mut ui, sent, reply) = window();
    click(&mut ui, "Note: first");
    enter(&mut ui, " second ");
    click(&mut ui, "Title");
    reply.send(Ok(())).unwrap();
    settled(&mut ui);
    click(&mut ui, "Note: second");
    ui.state_mut().cells.editor.as_mut().unwrap().draft.clear();
    key(&mut ui, Key::Enter);
    reply.send(Ok(())).unwrap();
    settled(&mut ui);
    assert_eq!(ui.get_all_by_label("Note: Add text").count(), 2);
    let sent = sent.lock().unwrap();
    let values: Vec<_> = sent.iter().map(value).collect();
    assert_eq!(values, [json!({"text":"second"}), Value::Null]);
    assert_eq!(sent[1].seen, "second");
}

#[test]
fn numbers_and_dates_are_checked_before_they_are_sent() {
    let valid = |property, draft| {
        let value = parse(property, draft).ok()?;
        serde_json::to_value(value).ok()
    };
    assert_eq!(valid("number", " -0.5 "), Some(json!({"number":-0.5})));
    assert_eq!(
        valid("date", "2028-02-29"),
        Some(json!({"date":"2028-02-29"}))
    );
    for (property, draft) in [
        ("number", "1,5"),
        ("number", "NaN"),
        ("number", "1e999"),
        ("date", "2027-02-29"),
        ("date", "3/4/2027"),
    ] {
        assert!(parse(property, draft).is_err(), "{draft}");
    }
}

#[test]
fn a_failed_change_keeps_the_old_cell_and_names_what_was_not_saved() {
    let (mut ui, sent, reply) = window();
    click(&mut ui, "Note: first");
    enter(&mut ui, "a long remark");
    key(&mut ui, Key::Enter);
    let error = io::Error::other("Someone changed it.");
    reply.send(Err(error)).unwrap();
    settled(&mut ui);
    ui.get_by_label("Note: first");
    ui.get_by_label("Changing Note of #1  Alpha to “a long remark”: Someone changed it.");
    ui.run_steps(5);
    assert_eq!(sent.lock().unwrap().len(), 1);
    click(&mut ui, "Dismiss");
    assert!(ui.query_by_label_contains("Someone changed it").is_none());
}

#[test]
fn a_late_answer_never_lands_on_another_view_and_an_older_read_is_replaced() {
    let (mut ui, _sent, reply) = window();
    click(&mut ui, "Estimate: 1");
    enter(&mut ui, "9");
    key(&mut ui, Key::Enter);
    // Another view of the project was read while the change was under way.
    let path = Path::new("unused");
    ui.state_mut().cells.reread();
    let ctx = ui.ctx.clone();
    let state = selection(&mut ui);
    state.select(1);
    state.table = Read::Ready(table("Other", 2, 1.0));
    ui.run_steps(2);
    let write = ui.state_mut().cells.writes.remove(0);
    let state = selection(&mut ui);
    state.saved(&write);
    assert!(std::mem::take(&mut state.stale));
    state.table = Read::Pending(Job::start(&ctx, || Ok(table("Other", 2, 1.0))));
    state.saved(&write);
    assert!(std::mem::take(&mut state.stale));
    // Another project is left alone, and a later read replaces a saved cell.
    state.table = Read::Ready(table("Other", 2, 1.0));
    let mut foreign = write;
    foreign.edit.number = 13;
    state.saved(&foreign);
    assert!(!state.stale);
    state.table = Read::Ready(table("Other", 2, 3.0));
    ui.run_steps(2);
    ui.get_by_label("Estimate: 3");
    drop(reply);
    ui.state_mut().cells.leave(&ctx, path);
}

#[test]
fn leaving_the_view_saves_the_draft_and_reports_one_it_cannot_save() {
    let (mut ui, sent, reply) = window();
    let ctx = ui.ctx.clone();
    for (draft, count) in [("8", 1), ("eight", 1)] {
        click(&mut ui, "Estimate: 5");
        ui.state_mut().cells.editor.as_mut().unwrap().draft = draft.into();
        ui.state_mut().cells.leave(&ctx, Path::new("unused"));
        let _ = reply.send(Err(io::Error::other("Offline.")));
        settled(&mut ui);
        assert_eq!(sent.lock().unwrap().len(), count);
    }
    ui.get_by_label_contains("“eight” was not saved. ");
    // Opening another cell does the same.
    click(&mut ui, "Estimate: 5");
    enter(&mut ui, "nine");
    click(&mut ui, "Estimate: 1");
    ui.get_by_label_contains("“nine” was not saved. ");
    assert_eq!(ui.state().cells.editor.as_ref().unwrap().edit.item, "A");
}

#[test]
fn restricted_items_and_other_fields_have_no_editor() {
    let (ui, ..) = window();
    // One for the issue and one for the draft, none for the restricted item.
    assert_eq!(ui.get_all_by_label("Due: Add date").count(), 2);
    assert_eq!(ui.get_all_by_label_contains("Status: ").count(), 2);
    assert!(ui.query_by_label_contains("Repository: ").is_none());
}

#[test]
fn a_refresh_the_board_and_an_opened_item_finish_the_editor() {
    let leave: [fn(&mut Window); 3] = [
        |ui| ui.state_mut().refresh = true,
        |ui| selection(ui).layout = Layout::Board,
        |ui| selection(ui).detail = Some(0),
    ];
    for leave in leave {
        let (mut ui, sent, reply) = window();
        click(&mut ui, "Estimate: 5");
        enter(&mut ui, "8");
        leave(&mut ui);
        ui.run_steps(2);
        assert!(!ui.state().cells.editing());
        reply.send(Ok(())).unwrap();
        settled(&mut ui);
        let edits = sent.lock().unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(value(&edits[0]), json!({"number":8.0}));
    }
}

#[test]
fn a_filtered_view_is_read_again_once_nothing_is_open_in_it() {
    let (mut ui, _sent, reply) = window();
    selection(&mut ui)
        .filters
        .insert("Plan".into(), "status:Ready".into());
    click(&mut ui, "Estimate: 5");
    enter(&mut ui, "8");
    key(&mut ui, Key::Enter);
    click(&mut ui, "Estimate: 1");
    enter(&mut ui, "2");
    reply.send(Ok(())).unwrap();
    settled(&mut ui);
    // The saved value shows, and the draft of the other item is not cut short.
    ui.get_by_label("Estimate: 8");
    assert_eq!(ui.state().cells.editor.as_ref().unwrap().draft, "2");
    assert!(matches!(selection(&mut ui).table, Read::Ready(_)));
    key(&mut ui, Key::Escape);
    ui.run_steps(2);
    assert!(!matches!(selection(&mut ui).table, Read::Ready(_)));
}

#[test]
fn a_cell_being_edited_and_a_change_under_way_wait_in_their_own_workspace() {
    let (mut ui, sent, reply) = window();
    let visit = |ui: &mut Window| {
        let mut tasks =
            crate::issues::Tasks::new(crate::issues::View::Projects, crate::issues::Source::GitHub);
        tasks.select_workspace(Path::new("first"));
        tasks.projects = std::mem::take(ui.state_mut());
        tasks.select_workspace(Path::new("second"));
        assert!(tasks.projects.selection.is_none());
        tasks.select_workspace(Path::new("first"));
        *ui.state_mut() = std::mem::take(&mut tasks.projects);
        ui.run_steps(2);
    };
    click(&mut ui, "Note: first");
    enter(&mut ui, "a long remark");
    visit(&mut ui);
    assert!(sent.lock().unwrap().is_empty());
    key(&mut ui, Key::Enter);
    assert!(!ui.state().cells.writes.is_empty());
    reply
        .send(Err(io::Error::other("Someone changed it.")))
        .unwrap();
    visit(&mut ui);
    settled(&mut ui);
    assert_eq!(sent.lock().unwrap().len(), 1);
    ui.get_by_label("Changing Note of #1  Alpha to “a long remark”: Someone changed it.");
    // The table is read again, for what changed in the meantime.
    assert!(!matches!(selection(&mut ui).table, Read::Ready(_)));
}
