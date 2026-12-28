use super::super::{card, parse_detail};
use super::*;
use crate::issues::board::{Detail, Page, Pages};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use std::{collections::HashMap, time::Duration};

/// What the injected reader finds in Linear, by the test's path and the issue.
static LINEAR: Mutex<Option<HashMap<(String, String), Value>>> = Mutex::new(None);

fn put(path: &str, id: &str, issue: Option<Value>) {
    let mut linear = LINEAR.lock().unwrap();
    let linear = linear.get_or_insert_default();
    let key = (path.to_owned(), id.to_owned());
    match issue {
        Some(issue) => linear.insert(key, issue),
        None => linear.remove(&key),
    };
}

fn issue(id: &str) -> Value {
    json!({
        "id":id,"identifier":format!("ENG-{id}"),"title":format!("Plan {id}"),"description":"Old text",
        "priority":3,"estimate":2,"dueDate":null,"state":{"name":"Open"},"team":{"id":"team"},
        "assignee":{"id":"ada","name":"Ada"},"project":null,
        "labelIds":["bug"],"labels":{"nodes":[{"id":"bug","name":"Bug"}]},
        "comments":{"nodes":[],"pageInfo":{"hasNextPage":false}}
    })
}

fn detail(path: &Path, id: &str) -> io::Result<Detail> {
    let key = (path.display().to_string(), id.to_owned());
    let linear = LINEAR.lock().unwrap();
    let issue = linear
        .as_ref()
        .and_then(|linear| linear.get(&key))
        .ok_or_else(|| io::Error::other("Linear is unreachable"))?;
    let identity = json!({"id":"ada","displayName":"Ada","organization":{"id":"org"}});
    Ok(Detail {
        linear: Some(Shown::new(&identity, issue)?),
        ..parse_detail(issue)?
    })
}

type Sent = Arc<Mutex<Vec<Change>>>;

/// Two issues, 1 and 2, with 1 open. `answer` stands in for Linear's reply to a write on 1.
fn open(
    path: &'static str,
    answer: impl Fn(&Change) -> io::Result<()> + Send + Sync + 'static,
) -> (Harness<'static, Pages>, Sent) {
    put(path, "1", Some(issue("1")));
    put(path, "2", Some(issue("2")));
    let sent = Sent::default();
    let log = sent.clone();
    let fake: Fake = Arc::new(move |change| {
        log.lock().unwrap().push(change.clone());
        answer(change)
    });
    let mut markdown = CommonMarkCache::default();
    let mut ui = Harness::builder()
        .with_size(egui::vec2(900.0, 900.0))
        .build_ui_state(
            move |ui, pages: &mut Pages| {
                let path = Path::new(path);
                shared(ui.ctx(), path, "1").lock().unwrap().fake = Some(fake.clone());
                let fetch = |_: &Path, _: Option<&str>| {
                    Ok(Page {
                        cards: vec![card(&issue("1"))?, card(&issue("2"))?],
                        next: None,
                    })
                };
                pages.show(ui, path, &mut markdown, "Linear", fetch, detail);
            },
            Pages::default(),
        );
    wait(&mut ui, |ui| ui.query_by_label_contains("Plan 1").is_some());
    ui.get_by_label_contains("Plan 1").click();
    wait(&mut ui, |ui| ui.query_by_label("Edit title").is_some());
    (ui, sent)
}

fn wait(ui: &mut Harness<'_, Pages>, done: impl Fn(&Harness<'_, Pages>) -> bool) {
    for _ in 0..12_000 {
        // One at a time, so that no state between two frames is passed over.
        ui.run_steps(1);
        if done(ui) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the page never got there");
}

fn click(ui: &mut Harness<'_, Pages>, label: &str) {
    ui.get_by_label(label).click();
    ui.run_steps(3);
}

fn editor(ui: &Harness<'_, Pages>, path: &str, id: &str) -> Shared {
    shared(&ui.ctx, Path::new(path), id)
}

#[test]
fn a_write_needs_the_field_and_team_it_was_shown_but_not_the_other_fields() {
    let shown = issue("1");
    let changes = [
        (Change::Title("New".into()), "/title"),
        (Change::Description("New".into()), "/description"),
        (Change::Priority(1), "/priority"),
        (Change::Estimate(None), "/estimate"),
        (Change::Due(Some("2027-01-02".into())), "/dueDate"),
        (Change::Assignee(None), "/assignee"),
        (Change::Project(Some("p".into())), "/project"),
    ];
    for (change, field) in &changes {
        change.check(&shown, &shown).unwrap();
        for (_, other) in &changes {
            let mut now = shown.clone();
            *now.pointer_mut(other).unwrap() = json!({"id":"changed"});
            assert_eq!(change.check(&shown, &now).is_err(), field == other);
        }
        for part in ["/id", "/team/id"] {
            let mut now = shown.clone();
            *now.pointer_mut(part).unwrap() = json!("other");
            assert!(change.check(&shown, &now).is_err());
        }
        change.fields();
    }
    let label = Change::Label {
        id: "ui".into(),
        add: true,
    };
    let mut now = shown.clone();
    now["labelIds"] = json!(["bug", "theirs"]);
    label.check(&shown, &now).unwrap();
    assert_eq!(label.fields().added_labels, ["ui"]);
}

#[test]
fn a_label_group_is_not_offered() {
    let mut choices = Choices::default();
    let page = json!({"nodes":[{"id":"a","name":"Area","isGroup":true},{"id":"b","name":"Bug"}]});
    choices.add(&page).unwrap();
    assert_eq!(choices.items, [("b".to_owned(), "Bug".to_owned())]);
}

#[test]
fn an_unsaved_title_outlives_a_failed_write_an_unreachable_service_and_another_issue() {
    const PATH: &str = "/title";
    let (mut ui, sent) = open(PATH, |_| Err(io::Error::other("Lost the reply")));
    click(&mut ui, "Edit title");
    assert!(crate::unsent::remembered(&ui.ctx).is_empty());
    editor(&ui, PATH, "1")
        .lock()
        .unwrap()
        .title
        .as_mut()
        .unwrap()
        .editor
        .text = "Mine".into();
    ui.run_steps(2);
    // The read after the failed write fails too: the page and the text stay.
    put(PATH, "1", None);
    click(&mut ui, "Save title");
    wait(&mut ui, |ui| {
        ui.query_by_label("Linear is unreachable").is_some()
    });
    ui.get_by_label("Lost the reply");
    ui.get_by_label("Save title");
    let mut theirs = issue("1");
    theirs["title"] = json!("Theirs");
    put(PATH, "1", Some(theirs));
    click(&mut ui, "Retry");
    wait(&mut ui, |ui| {
        ui.query_by_label("Replace the latest title").is_some()
    });
    assert_eq!(*sent.lock().unwrap(), [Change::Title("Mine".into())]);

    click(&mut ui, "Back");
    wait(&mut ui, |ui| ui.query_by_label_contains("Plan 2").is_some());
    ui.get_by_label_contains("Plan 2").click();
    wait(&mut ui, |ui| ui.query_by_label("Edit title").is_some());
    assert!(editor(&ui, PATH, "2").lock().unwrap().title.is_none());
    click(&mut ui, "Back");
    wait(&mut ui, |ui| ui.query_by_label_contains("Plan 1").is_some());
    ui.get_by_label_contains("Plan 1").click();
    wait(&mut ui, |ui| {
        ui.query_by_label("Replace the latest title").is_some()
    });
    let kept = editor(&ui, PATH, "1");
    assert_eq!(
        kept.lock().unwrap().title.as_ref().unwrap().editor.text,
        "Mine"
    );
    assert_eq!(sent.lock().unwrap().len(), 1);
    let places = crate::unsent::remembered(&ui.ctx);
    let key = kept.lock().unwrap().key.clone();
    assert!(!key.is_empty() && places == [format!("Linear issue: {key}")]);
}

#[test]
fn undo_does_not_bring_back_the_title_of_another_issue() {
    let (mut ui, _) = open("/undo", |_| Ok(()));
    let edit = |ui: &mut Harness<'_, Pages>, text: &str| {
        click(ui, "Edit title");
        ui.get_by_role(egui::accesskit::Role::TextInput).focus();
        ui.run_steps(2);
        ui.input_mut().events.push(egui::Event::Text(text.into()));
        ui.run_steps(8);
    };
    edit(&mut ui, " first");
    click(&mut ui, "Back");
    wait(&mut ui, |ui| ui.query_by_label_contains("Plan 2").is_some());
    ui.get_by_label_contains("Plan 2").click();
    wait(&mut ui, |ui| ui.query_by_label("Edit title").is_some());
    edit(&mut ui, " second");
    assert!(ui.query_all_by_value("Plan 2 second").next().is_some());
    for _ in 0..3 {
        ui.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        ui.run_steps(2);
    }
    assert!(ui.query_all_by_value("Plan 2").next().is_some());
}

#[test]
fn a_menu_sends_one_change_and_the_page_reads_the_issue_again() {
    const PATH: &str = "/priority";
    let (mut ui, sent) = open(PATH, |_| {
        let mut saved = issue("1");
        saved["priority"] = json!(1);
        put(PATH, "1", Some(saved));
        Ok(())
    });
    editor(&ui, PATH, "1").lock().unwrap().comment.text = "Draft".into();
    click(&mut ui, "Priority: Medium");
    click(&mut ui, "Urgent");
    wait(&mut ui, |ui| {
        ui.query_by_label("Priority: Urgent").is_some()
    });
    assert_eq!(*sent.lock().unwrap(), [Change::Priority(1)]);
    assert_eq!(editor(&ui, PATH, "1").lock().unwrap().comment.text, "Draft");
    // The value it already has is not a change.
    click(&mut ui, "Priority: Urgent");
    click(&mut ui, "Urgent");
    ui.run_steps(4);
    assert_eq!(sent.lock().unwrap().len(), 1);
}

#[test]
fn a_label_menu_adds_and_removes_single_labels() {
    const PATH: &str = "/labels";
    let (mut ui, sent) = open(PATH, |_| Ok(()));
    click(&mut ui, "Labels: Bug");
    editor(&ui, PATH, "1").lock().unwrap().choices = Some(Ok(Choices {
        items: vec![("ui".into(), "Interface".into())],
        cut: false,
    }));
    ui.run_steps(3);
    let idle = |ui: &Harness<'_, Pages>| !ui.state().busy();
    // Bug is on the issue though the team's list lacks it.
    click(&mut ui, "Bug");
    wait(&mut ui, idle);
    click(&mut ui, "Interface");
    wait(&mut ui, idle);
    assert_eq!(
        *sent.lock().unwrap(),
        [
            Change::Label {
                id: "bug".into(),
                add: false
            },
            Change::Label {
                id: "ui".into(),
                add: true
            }
        ]
    );
}

#[test]
fn a_comment_keeps_its_id_until_the_text_changes_or_it_is_posted() {
    const PATH: &str = "/comment";
    let failing = Arc::new(Mutex::new(true));
    let fails = failing.clone();
    let (mut ui, sent) = open(PATH, move |_| {
        if *fails.lock().unwrap() {
            return Err(io::Error::other("Lost the reply"));
        }
        Ok(())
    });
    let idle = |ui: &Harness<'_, Pages>| !ui.state().busy();
    let kept = editor(&ui, PATH, "1");
    kept.lock().unwrap().comment.text = "Hello".into();
    ui.run_steps(2);
    for _ in 0..2 {
        click(&mut ui, "Post comment");
        wait(&mut ui, idle);
        assert_eq!(kept.lock().unwrap().comment.text, "Hello");
    }
    kept.lock().unwrap().comment.text = "Hello again".into();
    *failing.lock().unwrap() = false;
    ui.run_steps(2);
    click(&mut ui, "Post comment");
    wait(&mut ui, idle);
    assert!(kept.lock().unwrap().comment.text.is_empty());
    let ids = sent
        .lock()
        .unwrap()
        .iter()
        .map(|change| match change {
            Change::Comment { id, .. } => *id,
            _ => panic!("not a comment"),
        })
        .collect::<Vec<_>>();
    assert!(ids.len() == 3 && ids[0] == ids[1] && ids[1] != ids[2]);
}

#[test]
fn due_date_and_estimate_menus_take_typed_values_and_clear_them() {
    const PATH: &str = "/values";
    let (mut ui, sent) = open(PATH, |_| Ok(()));
    let idle = |ui: &Harness<'_, Pages>| !ui.state().busy();
    let kept = editor(&ui, PATH, "1");
    click(&mut ui, "Due date: None");
    kept.lock().unwrap().query = "2027-02-30".into();
    ui.run_steps(2);
    click(&mut ui, "Save");
    assert!(sent.lock().unwrap().is_empty());
    kept.lock().unwrap().query = "2027-02-28".into();
    ui.run_steps(2);
    click(&mut ui, "Save");
    wait(&mut ui, idle);
    click(&mut ui, "Estimate: 2");
    assert_eq!(kept.lock().unwrap().query, "2");
    click(&mut ui, "Clear");
    wait(&mut ui, idle);
    assert_eq!(
        *sent.lock().unwrap(),
        [
            Change::Due(Some("2027-02-28".into())),
            Change::Estimate(None)
        ]
    );
}
