//! Moving cards on the board, which saves through the cells of the table.
use super::*;

fn board() -> (Window, Sent, mpsc::Sender<io::Result<()>>) {
    let (mut ui, sent, reply) = window();
    selection(&mut ui).layout = Layout::Board;
    ui.run_steps(3);
    (ui, sent, reply)
}

fn show(ui: &mut Window, change: impl FnOnce(&mut Value)) {
    let mut reply = reply("Plan", 1, 1.0);
    change(&mut reply["data"]);
    let table = Table::from_reply(&project(), &view("Plan", 1), reply).unwrap();
    selection(ui).table = Read::Ready(table);
    ui.run_steps(3);
}

/// The column a card is in, by the horizontal position of both.
fn column(ui: &Window, card: &str) -> String {
    let x = ui.get_by_label(card).rect().center().x;
    let names = ["Ready", "Busy", "Retired", "No Status"];
    let nearest = names
        .iter()
        .filter_map(|name| Some((ui.query_by_label(name)?.rect().left(), name)))
        .filter(|(left, _)| *left < x)
        .max_by(|a, b| a.0.total_cmp(&b.0));
    nearest.unwrap().1.to_string()
}

fn drag(ui: &mut Window, card: &str, to: &str) {
    let from = ui.get_by_label(card).rect().center();
    let to = ui.get_by_label(to).rect().center() + vec2(0.0, 200.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let middle = from + (to - from) / 2.0;
    for event in [
        egui::Event::PointerMoved(from),
        button(from, true),
        egui::Event::PointerMoved(middle),
        egui::Event::PointerMoved(to),
        button(to, false),
    ] {
        ui.input_mut().events.push(event);
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

fn values(sent: &Sent) -> Vec<(String, Value, Value)> {
    let sent = sent.lock().unwrap();
    sent.iter()
        .map(|edit| (edit.item.clone(), edit.seen.clone(), value(edit)))
        .collect()
}

#[test]
fn a_dropped_card_waits_in_its_new_column_and_only_its_field_is_sent_once() {
    let (mut ui, sent, reply) = board();
    drag(&mut ui, "#1  Alpha", "Busy");
    assert_eq!(column(&ui, "#1  Alpha"), "Busy");
    // While it is saved it cannot be moved again.
    assert!(ui.query_by_label("Move #1  Alpha").is_none());
    drag(&mut ui, "#1  Alpha", "Ready");
    assert_eq!(column(&ui, "#1  Alpha"), "Busy");
    reply.send(Ok(())).unwrap();
    settled(&mut ui);
    assert_eq!(column(&ui, "#1  Alpha"), "Busy");
    // Dropped where it already is, nothing is sent.
    drag(&mut ui, "#1  Alpha", "Busy");
    let option = json!({"singleSelectOptionId":"doing"});
    assert_eq!(values(&sent), [("A".into(), json!("todo"), option)]);
    assert_eq!(sent.lock().unwrap()[0].field, "S");
}

#[test]
fn the_menu_of_a_card_works_from_the_keyboard_and_a_refused_move_returns_it() {
    let (mut ui, sent, reply) = board();
    ui.get_by_label("Move #1  Alpha").focus();
    ui.run_steps(2);
    key(&mut ui, Key::Enter);
    assert!(ui.query_by_label("Move to Ready").is_none());
    ui.get_by_label("Move to Busy");
    ui.get_by_label("Move to No Status").focus();
    ui.run_steps(2);
    key(&mut ui, Key::Enter);
    assert_eq!(column(&ui, "#1  Alpha"), "No Status");
    reply
        .send(Err(io::Error::other("GitHub refused this change.")))
        .unwrap();
    settled(&mut ui);
    assert_eq!(column(&ui, "#1  Alpha"), "Ready");
    ui.get_by_label("Clearing Status of #1  Alpha: GitHub refused this change.");
    assert_eq!(values(&sent), [("A".into(), json!("todo"), Value::Null)]);
}

#[test]
fn a_table_read_before_the_move_does_not_bring_the_card_back() {
    let (mut ui, _sent, reply) = board();
    drag(&mut ui, "Beta", "Ready");
    // Another read finished meanwhile, without the change and with the cards in another order.
    ui.state_mut().cells.reread();
    show(&mut ui, |data| {
        data["rows"].as_array_mut().unwrap().rotate_left(1);
    });
    assert_eq!(column(&ui, "Beta"), "Ready");
    // The open menu holds back the next read, so this table stays on screen.
    click(&mut ui, "Move #1  Alpha");
    reply.send(Ok(())).unwrap();
    settled(&mut ui);
    assert_eq!(column(&ui, "Beta"), "Ready");
    assert_eq!(column(&ui, "#1  Alpha"), "Ready");
    assert!(selection(&mut ui).stale);
    key(&mut ui, Key::Escape);
    ui.run_steps(2);
    assert!(!matches!(selection(&mut ui).table, Read::Ready(_)));
}

#[test]
fn a_board_that_cannot_be_changed_offers_no_move() {
    let (mut ui, sent, _reply) = board();
    // The restricted item never has a menu.
    assert_eq!(ui.get_all_by_label_contains("Move ").count(), 2);
    show(&mut ui, |data| data["project"]["editable"] = false.into());
    assert!(ui.query_by_label_contains("Move ").is_none());
    drag(&mut ui, "#1  Alpha", "Busy");
    show(&mut ui, |data| {
        let view = &mut data["selectedView"];
        view["verticalGroupByFields"] = json!([view["fields"][2]]);
    });
    ui.get_by_label("Sprint 1");
    assert!(ui.query_by_label_contains("Move ").is_none());
    assert!(sent.lock().unwrap().is_empty());
}

#[test]
fn an_option_that_was_deleted_can_only_be_moved_from() {
    let (mut ui, sent, reply) = board();
    show(&mut ui, |data| {
        data["rows"][0]["fieldValuesByFieldId"]["S"] =
            json!({"kind":"single-select","name":"Retired","optionId":"old"});
    });
    drag(&mut ui, "Beta", "Retired");
    assert!(sent.lock().unwrap().is_empty());
    click(&mut ui, "Move Beta");
    assert!(ui.query_by_label("Move to Retired").is_none());
    key(&mut ui, Key::Escape);
    drag(&mut ui, "#1  Alpha", "Ready");
    reply.send(Ok(())).unwrap();
    settled(&mut ui);
    let option = json!({"singleSelectOptionId":"todo"});
    assert_eq!(values(&sent), [("A".into(), json!("old"), option)]);
}
