use super::*;
use crate::pulls::{
    detail::{Detail, Tab},
    files::Viewed,
};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::github::{people::Item, pull_details::Revision};
use serde_json::{Value, json};
use std::{
    io,
    sync::mpsc,
    time::{Duration, Instant},
};

type Window = Harness<'static, Detail>;
type Sent = Arc<Mutex<Vec<Change>>>;

fn header(number: u64, title: &str, body: &str, updated: &str) -> Header {
    let item = json!({"title":title,"number":number,"id":number,"body":body,"state":"closed",
        "user":{"login":"sam"},"updated_at":format!("2026-01-01T{updated}Z"),
        "base":{"repo":{"full_name":"owner/repo"},"sha":"b".repeat(40)},
        "head":{"sha":"a".repeat(40)}});
    Header {
        revision: Revision::from_item("owner/repo", number, &item).unwrap(),
        item,
        access: None,
    }
}

fn page(header: Header) -> Detail {
    Detail::new(header, Tab::Conversation)
}

/// The path does not exist, so every read fails before it could reach GitHub.
fn window() -> (Window, Sent, mpsc::Sender<io::Result<Value>>) {
    let mut viewed = Viewed::default();
    let mut ui = Harness::builder()
        .with_size(egui::vec2(960.0, 900.0))
        .build_ui_state(
            move |ui, detail: &mut Detail| {
                detail.show(ui, Path::new("missing-checkout"), None, &mut viewed, None);
            },
            page(header(7, "Parser", "One\r\nTwo", "08:00:00")),
        );
    let sent = Sent::default();
    let (reply, replies) = mpsc::channel();
    let (log, replies) = (sent.clone(), Mutex::new(replies));
    let item = Item::Pull(ui.state().revision().clone(), None);
    editor(&ui.ctx, &item).lock().unwrap().fake = Some(Arc::new(move |change| {
        log.lock().unwrap().push(change.clone());
        replies.lock().unwrap().recv().unwrap()
    }));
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

/// Puts `text` in the open editor of pull request #7.
fn write(ui: &mut Window, part: Part, text: &str) {
    let shown = header(7, "Parser", "One\r\nTwo", "08:00:00");
    let path = Path::new("missing-checkout");
    let draft = shared(&ui.ctx, path, &Subject::pull(&ui.ctx, path, &shown), part);
    draft.lock().unwrap().as_mut().unwrap().editor.text = text.into();
    ui.run_steps(2);
}

fn settle(ui: &mut Window) {
    let shared = editor(&ui.ctx, &Item::Pull(ui.state().revision().clone(), None));
    let deadline = Instant::now() + Duration::from_secs(60);
    while shared.lock().unwrap().sending() {
        ui.run_steps(1);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    ui.run_steps(2);
}

fn edit(part: Part, before: &str, after: &str) -> Change {
    Change::Edit {
        part,
        before: before.into(),
        after: after.into(),
    }
}

#[test]
fn a_new_title_is_sent_once_and_shown_only_on_its_own_pull_request() {
    let (mut ui, sent, reply) = window();
    click(&mut ui, "Edit title");
    // Nothing to save yet, and an empty title cannot be saved.
    click(&mut ui, "Save title");
    write(&mut ui, Part::Title, " ");
    ui.get_by_label("Use a single-line title of 1 to 256 characters.");
    click(&mut ui, "Save title");
    // GitHub would drop the space, so this is the title it has.
    write(&mut ui, Part::Title, " Parser");
    click(&mut ui, "Save title");
    assert!(sent.lock().unwrap().is_empty());
    write(&mut ui, Part::Title, " Adjust the parser ");
    click(&mut ui, "Save title");
    ui.get_by_label("Saving…");
    click(&mut ui, "Save title");

    // The answer arrives while another pull request is on screen.
    *ui.state_mut() = page(header(8, "Lexer", "", "08:00:00"));
    let item = header(7, "Adjust the parser", "One\r\nTwo", "08:01:00").item;
    reply.send(Ok(item)).unwrap();
    ui.run_steps(5);
    ui.get_by_label("Lexer");
    assert!(ui.query_by_label("Save title").is_none());
    // A page read before the change is shown with it.
    *ui.state_mut() = page(header(7, "Parser", "One\r\nTwo", "08:00:00"));
    ui.run_steps(1);
    settle(&mut ui);
    ui.get_by_label("Adjust the parser");
    assert!(ui.query_by_label("Save title").is_none());
    let change = edit(Part::Title, "Parser", "Adjust the parser");
    assert_eq!(*sent.lock().unwrap(), [change]);
}

#[test]
fn a_description_that_changed_on_github_is_replaced_only_when_the_user_says_so() {
    let (mut ui, sent, reply) = window();
    click(&mut ui, "Edit description");
    write(&mut ui, Part::Description, "Mine");
    click(&mut ui, "Save description");
    reply
        .send(Err(io::Error::other("The description changed on GitHub.")))
        .unwrap();
    settle(&mut ui);
    // Said once: beside the description, not beside the people too.
    ui.get_by_label("The description changed on GitHub.");
    let theirs = header(7, "Parser", "Theirs", "08:02:00");
    let old = std::mem::replace(ui.state_mut(), page(header(8, "", "", "")));
    *ui.state_mut() = old.on_return(theirs);
    ui.run_steps(3);
    ui.get_by_label_contains("GitHub has a different description than when you began.");
    ui.get_by_label("Latest description");
    assert!(ui.query_all_by_value("Mine").next().is_some());
    click(&mut ui, "Replace the latest description");
    let item = header(7, "Parser", "Mine\r\n", "08:03:00").item;
    reply.send(Ok(item)).unwrap();
    settle(&mut ui);
    assert!(ui.query_by_label("Cancel edit").is_none());
    let (first, second) = (
        edit(Part::Description, "One\r\nTwo", "Mine"),
        edit(Part::Description, "Theirs", "Mine"),
    );
    assert_eq!(*sent.lock().unwrap(), [first, second]);
}

#[test]
fn a_title_is_saved_with_enter_and_cancel_drops_the_text_and_its_error() {
    let (mut ui, sent, reply) = window();
    click(&mut ui, "Edit title");
    ui.get_by_role(egui::accesskit::Role::TextInput).focus();
    ui.run_steps(2);
    ui.input_mut().events.push(egui::Event::Text(" 2".into()));
    ui.run_steps(2);
    ui.key_press(egui::Key::Enter);
    ui.run_steps(2);
    reply
        .send(Err(io::Error::other("GitHub refused this change.")))
        .unwrap();
    settle(&mut ui);
    let change = edit(Part::Title, "Parser", "Parser 2");
    assert_eq!(*sent.lock().unwrap(), [change]);
    ui.get_by_label("GitHub refused this change.");
    assert!(ui.query_all_by_value("Parser 2").next().is_some());
    assert_eq!(crate::unsent::remembered(&ui.ctx).len(), 1);
    click(&mut ui, "Cancel edit");
    assert!(crate::unsent::remembered(&ui.ctx).is_empty());
    ui.get_by_label("Parser");
    click(&mut ui, "Edit title");
    assert!(ui.query_by_label_contains("refused").is_none());
}

#[test]
fn an_error_that_github_has_settled_does_not_return_with_the_next_edit() {
    let (mut ui, _, reply) = window();
    click(&mut ui, "Edit title");
    write(&mut ui, Part::Title, "Lexer");
    click(&mut ui, "Save title");
    reply
        .send(Err(io::Error::other("GitHub's reply was lost.")))
        .unwrap();
    settle(&mut ui);
    ui.get_by_label("GitHub's reply was lost.");
    *ui.state_mut() = page(header(7, "Lexer", "One\r\nTwo", "08:01:00"));
    ui.run_steps(3);
    assert!(ui.query_by_label("Save title").is_none());
    click(&mut ui, "Edit title");
    ui.get_by_label("Save title");
    assert!(ui.query_by_label_contains("lost").is_none());
}

#[test]
fn undo_does_not_bring_back_the_title_of_another_pull_request() {
    let (mut ui, _, _) = window();
    let mut open = |at: Header, text: &str| {
        *ui.state_mut() = page(at);
        ui.run_steps(2);
        click(&mut ui, "Edit title");
        ui.get_by_role(egui::accesskit::Role::TextInput).focus();
        ui.run_steps(2);
        ui.input_mut().events.push(egui::Event::Text(text.into()));
        ui.run_steps(8);
    };
    open(header(7, "Parser", "", "08:00:00"), " 2");
    open(header(8, "Lexer", "", "08:00:00"), " 3");
    assert!(ui.query_all_by_value("Lexer 3").next().is_some());
    for _ in 0..3 {
        ui.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        ui.run_steps(2);
    }
    assert!(ui.query_all_by_value("Lexer").next().is_some());
}

#[test]
fn an_open_text_that_was_not_changed_follows_github() {
    let (mut ui, sent, _) = window();
    click(&mut ui, "Edit title");
    let theirs = header(7, "Theirs", "One\r\nTwo", "08:02:00");
    *ui.state_mut() = page(theirs);
    ui.run_steps(3);
    assert!(ui.query_all_by_value("Theirs").next().is_some());
    ui.get_by_label("Save title");
    assert!(sent.lock().unwrap().is_empty());
}

#[test]
fn an_answer_to_the_page_of_a_projects_item_leaves_the_reviewers_alone() {
    let (mut ui, _sent, reply) = window();
    let mut shown = header(7, "Parser", "One", "08:00:00");
    shown.item["requested_reviewers"] = json!([{"login":"lin"}]);
    let path = Path::new("missing-checkout");
    let on = item(&shown);
    let change = edit(Part::Title, "Parser", "Mine");
    let shared = editor(&ui.ctx, &on);
    shared.lock().unwrap().send(&ui.ctx, path, &on, change);
    // The issues API does not say who reviews.
    let answer = json!({"title":"Mine","body":"One","updated_at":"2026-01-01T08:05:00Z"});
    reply.send(Ok(answer)).unwrap();
    settle(&mut ui);
    crate::pulls::people::apply(&ui.ctx, &mut shown, Instant::now());
    assert_eq!(shown.item["title"], "Mine");
    assert_eq!(shown.item["requested_reviewers"][0]["login"], "lin");
}
