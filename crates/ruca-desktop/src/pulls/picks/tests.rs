use super::*;
use crate::pulls::{conversation::Conversation, marks::marks};
use eframe::egui::accesskit::Role;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_workspace::github::{
    people::comments::Shown,
    pull_details::{
        Collection,
        marks::{Note, Thread},
    },
};
use serde_json::json;
use std::{
    io,
    sync::mpsc,
    time::{Duration, Instant},
};

/// A prompt with the one comment that is chosen.
pub fn taken(ctx: &egui::Context) -> Taken {
    let picks = picks(ctx, Path::new(PATH), &header(7).revision);
    let key = (Collection::Threads, 1);
    picks.lock().unwrap().chosen.insert(key);
    Taken(picks, vec![key])
}

pub fn chosen(ctx: &egui::Context) -> usize {
    let picks = picks(ctx, Path::new(PATH), &header(7).revision);
    picks.lock().unwrap().chosen.len()
}

const PATH: &str = "missing-checkout";
const URL: &str = "https://github.com/owner/repo/pull/7";

struct Page {
    header: Header,
    conversation: Conversation,
    links: Links,
    /// In the narrow Checks panel.
    panel: bool,
}

type Window = Harness<'static, Page>;

fn header(number: u64) -> Header {
    let item = json!({"title":"Adjust the parser","number":number,"id":number,"body":"",
        "base":{"repo":{"full_name":"owner/repo"},"sha":"b".repeat(40)},
        "head":{"sha":"a".repeat(40)}});
    Header {
        revision: Revision::from_item("owner/repo", number, &item).unwrap(),
        item,
        access: None,
    }
}

fn comment(id: u64, root: Option<u64>, who: &str, body: &str) -> Value {
    let kind = if who.ends_with("[bot]") {
        "Bot"
    } else {
        "User"
    };
    json!({"id":id,"node_id":format!("N{id}"),"in_reply_to_id":root,"body":body,
        "path":format!("src/{id}.rs"),"line":4,"commit_id":"a".repeat(40),
        "user":{"login":who,"type":kind},"created_at":format!("2026-01-01T09:{id:02}:00Z")})
}

fn talk() -> Vec<Value> {
    vec![
        comment(1, None, "ada", "Name it."),
        comment(2, Some(1), "lint[bot]", "Unused name."),
        comment(3, None, "lint[bot]", "Wrong indent."),
        comment(4, None, "robot", "A person."),
    ]
}

/// The path does not exist, so the read fails before it could reach GitHub.
fn window(threads: Vec<Value>) -> Window {
    let mut ui = Harness::builder()
        .with_size(egui::vec2(900.0, 1600.0))
        .build_ui_state(
            |ui, page: &mut Page| {
                let (path, links) = (Path::new(PATH), &mut page.links);
                if page.panel {
                    ui.set_max_width(280.0);
                    page.conversation.sidebar(ui, path, &page.header, links);
                } else {
                    (page.conversation).show(ui, path, &page.header, Some(links));
                }
            },
            Page {
                header: header(7),
                conversation: Conversation::fixture(threads),
                links: Links::default(),
                panel: false,
            },
        );
    read(&mut ui);
    ui
}

/// Waits for the note that the read failed. It moves what is below it, which must not happen
/// during a click.
fn read(ui: &mut Window) {
    wait(ui, |ui| ui.query_by_label("Read them again").is_some());
}

fn wait(ui: &mut Window, done: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done(ui) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(3);
}

fn click(ui: &mut Window, name: &str) {
    ui.get_by_label(name).click();
    ui.run_steps(3);
}

fn resolve(ui: &Window, id: u64, resolved: bool) {
    let shared = marks(&ui.ctx, Path::new(PATH), &header(7).revision);
    let node = format!("T{id}");
    let thread = Thread { node, resolved };
    let threads = &mut shared.lock().unwrap().known.threads;
    threads.insert(format!("N{id}"), thread);
}

fn note(ui: &Window, id: u64, own: bool, hidden: Option<&str>) {
    let shared = marks(&ui.ctx, Path::new(PATH), &header(7).revision);
    let hidden = hidden.map(str::to_owned);
    let notes = &mut shared.lock().unwrap().known.notes;
    notes.insert(format!("N{id}"), Note { own, hidden });
}

#[test]
fn resolved_threads_are_folded_until_opened_and_an_unsent_reply_keeps_one_in_sight() {
    let mut ui = window(talk());
    ui.get_by_label("Name it.");
    resolve(&ui, 1, true);
    resolve(&ui, 3, true);
    ui.run_steps(3);
    assert!(ui.query_by_label("Name it.").is_none());
    ui.get_by_label("A person.");
    let fold = ui.get_by_label("Resolved · 2");
    let open = |ui: &Window, name: &str| {
        let node = ui.get_by_label(name);
        node.accesskit_node().data().is_expanded()
    };
    assert_eq!(open(&ui, "Resolved · 2"), Some(false));
    fold.focus();
    ui.run_steps(1);
    ui.key_press(egui::Key::Enter);
    ui.run_steps(30);
    assert_eq!(open(&ui, "Resolved · 2"), Some(true));
    ui.get_by_label("Name it.");
    assert_eq!(ui.get_all_by_label("Unresolve").count(), 2);

    // The threads are in the order of their first comments.
    ui.get_all_by_label("Reply").nth(1).unwrap().click();
    ui.run_steps(3);
    ui.input_mut().events.push(egui::Event::Text("Why?".into()));
    ui.run_steps(3);
    let role = Role::MultilineTextInput;
    let typed = |field: egui_kittest::Node| field.value().as_deref() == Some("Why?");
    assert!(ui.get_all_by_role(role).any(typed));
    ui.get_by_label("Resolved · 2").click();
    ui.run_steps(30);
    ui.get_by_label("Name it.");
    assert!(ui.query_by_label("Wrong indent.").is_none());
}

#[test]
fn people_and_bots_are_told_apart_by_github_and_a_thread_stays_whole() {
    let mut ui = window(talk());
    ui.get_by_label("All 4");
    ui.get_by_label("Humans 2");
    ui.get_by_label("Bots 2").focus();
    ui.run_steps(1);
    ui.key_press(egui::Key::Space);
    ui.run_steps(3);
    let bots = ui.get_by_label("Bots 2");
    assert_eq!(
        bots.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    for text in ["Name it.", "Unused name.", "Wrong indent."] {
        ui.get_by_label(text);
    }
    assert!(ui.query_by_label("A person.").is_none());
    click(&mut ui, "Humans 2");
    ui.get_by_label("Unused name.");
    ui.get_by_label("A person.");
    assert!(ui.query_by_label("Wrong indent.").is_none());

    ui.state_mut().conversation = Conversation::fixture(vec![comment(4, None, "robot", "Hi.")]);
    ui.run_steps(2);
    read(&mut ui);
    click(&mut ui, "Bots 0");
    ui.get_by_label("No bot comments.");
}

#[test]
fn comments_on_their_way_to_an_agent_leave_the_choice_of_others_alone() {
    let ctx = egui::Context::default();
    let picks = picks(&ctx, Path::new(PATH), &header(7).revision);
    let of = |id| (Collection::Threads, id);
    for (arrives, left) in [(false, vec![of(1), of(2)]), (true, vec![of(2)])] {
        picks.lock().unwrap().chosen = [of(1)].into();
        let held = Taken(picks.clone(), vec![of(1)]).hold();
        assert!(picks.lock().unwrap().empty());
        picks.lock().unwrap().chosen.insert(of(2));
        if arrives {
            held.done();
        } else {
            drop(held);
        }
        assert!(picks.lock().unwrap().chosen.iter().eq(&left));
    }
}

#[test]
fn chosen_comments_go_to_one_agent_and_a_resolved_one_does_not() {
    let mut ui = window(talk());
    assert!(ui.query_by_label("Send to agent").is_none());
    click(&mut ui, "Choose the comment by @ada");
    click(&mut ui, "Choose the comment by @robot");
    // A refresh keeps the choice, and so does the filter.
    let page = ui.state_mut();
    let talk = std::mem::replace(&mut page.conversation, Conversation::fixture(vec![]));
    page.conversation = talk.again();
    ui.run_steps(2);
    read(&mut ui);
    click(&mut ui, "Bots 2");
    ui.get_by_label("1 of them not in this filter");
    // The Checks panel shows the same choice.
    ui.state_mut().panel = true;
    ui.run_steps(3);
    ui.get_by_label("Send 2 to agent");
    for role in [Role::Button, Role::CheckBox, Role::RadioButton] {
        for node in ui.get_all_by_role(role) {
            assert!(
                node.rect().right() <= 280.0,
                "{:?}",
                node.accesskit_node().label()
            );
        }
    }
    resolve(&ui, 1, true);
    ui.run_steps(3);
    click(&mut ui, "Send 1 to agent");
    let request = ui.state_mut().links.help.take().unwrap();
    ui.get_by_label("Send 1 to agent");
    request.taken.unwrap().done();
    ui.run_steps(3);
    ui.get_by_label("Send to agent").click();
    ui.run_steps(3);
    assert!(
        ui.state().links.help.is_none(),
        "nothing is chosen any more"
    );

    ui.state_mut().panel = false;
    ui.run_steps(3);
    click(&mut ui, "All 4");
    click(&mut ui, "Choose all");
    ui.get_by_label("Send 2 to agent");
    click(&mut ui, "Clear choice");
    assert!(ui.query_by_label_contains("Send").is_none());
}

#[test]
fn a_comment_hidden_on_github_is_neither_shown_nor_sent_before_it_is_opened() {
    let mut ui = window(talk());
    note(&ui, 4, false, Some("spam"));
    note(&ui, 2, false, Some(""));
    ui.run_steps(3);
    ui.get_by_label("Hidden on GitHub as spam.");
    ui.get_by_label("Hidden on GitHub.");
    assert!(ui.query_by_label("A person.").is_none());
    assert!(ui.query_by_label("Choose the comment by @robot").is_none());
    let picks = picks(&ui.ctx, Path::new(PATH), &header(7).revision);
    let marks = marks(&ui.ctx, Path::new(PATH), &header(7).revision);
    let sent = |item: &Value, reply: &Value| {
        let entry = Entry::fixture(item, vec![reply]);
        let (picks, marks) = (picks.lock().unwrap(), marks.lock().unwrap());
        picks.sent(&marks, &entry).len()
    };
    let rows = talk();
    assert_eq!(sent(&rows[0], &rows[1]), 1, "the hidden reply is left out");
    assert_eq!(sent(&rows[3], &rows[0]), 0);
    ui.get_all_by_label("Show comment").last().unwrap().click();
    ui.run_steps(3);
    ui.get_by_label("A person.");
    ui.get_by_label("Choose the comment by @robot");
    click(&mut ui, "Hide comment");
    assert!(ui.query_by_label("A person.").is_none());
}

#[test]
fn a_thread_with_a_hundred_replies_is_one_choice() {
    let mut rows = vec![comment(1, None, "ada", "First.")];
    let mut reply = |id| rows.push(comment(id, Some(1), "sam", "Again."));
    (2..=59).chain(100..142).for_each(&mut reply);
    let mut ui = window(rows);
    ui.get_by_label("All 101");
    click(&mut ui, "Choose all");
    click(&mut ui, "Send 1 to agent");
    assert!(ui.state().links.help.is_some());
}

type Sent = Arc<Mutex<Vec<(Shown, String)>>>;

/// Records what is sent and answers when the test says so.
fn saving(ui: &Window) -> (Sent, mpsc::Sender<io::Result<Value>>) {
    let sent = Sent::default();
    let (reply, replies) = mpsc::channel();
    let (log, replies) = (sent.clone(), Mutex::new(replies));
    let edits = comments::edits(&ui.ctx, Path::new(PATH), URL);
    edits.lock().unwrap().fake = Some(Arc::new(move |shown, after| {
        log.lock().unwrap().push((shown.clone(), after.to_owned()));
        replies.lock().unwrap().recv().unwrap()
    }));
    (sent, reply)
}

fn settle(ui: &mut Window) {
    wait(ui, |ui| {
        !Conversation::sending(&ui.ctx, Path::new(PATH), &header(7).revision)
    });
}

/// Opens the editor of the first comment and types at the end of its text.
fn edit(ui: &mut Window) {
    note(ui, 1, true, None);
    ui.run_steps(2);
    click(ui, "Actions for the comment by @ada");
    click(ui, "Edit comment");
    ui.input_mut().events.push(egui::Event::Text(" Now".into()));
    ui.run_steps(3);
}

#[test]
fn only_your_own_comment_can_be_edited_and_every_one_has_its_link() {
    let mut ui = window(talk());
    note(&ui, 1, true, None);
    note(&ui, 4, false, None);
    ui.run_steps(2);
    click(&mut ui, "Actions for the comment by @robot");
    assert!(ui.query_by_label("Edit comment").is_none());
    ui.get_by_label("Copy link").click();
    ui.run_steps(1);
    let link = egui::OutputCommand::CopyText(format!("{URL}#discussion_r4"));
    let commands = &ui.output().platform_output.commands;
    assert!(commands.contains(&link));
    ui.run_steps(2);
    click(&mut ui, "Actions for the comment by @robot");
    ui.get_by_label("Open in browser").click();
    ui.run_steps(1);
    let page = egui::OpenUrl::new_tab(format!("{URL}#discussion_r4"));
    let commands = &ui.output().platform_output.commands;
    assert!(commands.contains(&egui::OutputCommand::OpenUrl(page)));
    ui.run_steps(2);
    click(&mut ui, "Actions for the comment by @ada");
    ui.get_by_label("Edit comment");
}

#[test]
fn an_edit_is_sent_once_and_an_older_read_does_not_undo_it() {
    let mut ui = window(talk());
    let (sent, reply) = saving(&ui);
    edit(&mut ui);
    click(&mut ui, "Save comment");
    ui.get_by_label("Saving…");
    // The panel shows the same edit, which cannot be sent from there either.
    ui.state_mut().panel = true;
    ui.run_steps(3);
    click(&mut ui, "Save comment");
    reply.send(Ok(json!({"body":"Name it. Now"}))).unwrap();
    settle(&mut ui);
    ui.get_by_label("Name it. Now");
    assert!(ui.query_by_label("Save comment").is_none());
    let shown = Shown {
        source: Collection::Threads,
        id: 1,
        node: "N1".into(),
        text: "Name it.".into(),
    };
    assert_eq!(*sent.lock().unwrap(), [(shown, "Name it. Now".to_owned())]);

    // A read that began before still has the old text. A newer one stays.
    ui.state_mut().panel = false;
    ui.state_mut().conversation = Conversation::fixture(talk());
    ui.run_steps(2);
    ui.get_by_label("Name it. Now");
    let newer = vec![comment(1, None, "ada", "Changed since.")];
    ui.state_mut().conversation = Conversation::fixture(newer);
    ui.run_steps(2);
    ui.get_by_label("Changed since.");
}

#[test]
fn an_unsaved_edit_outlives_a_refusal_other_pages_and_a_change_on_github() {
    let mut ui = window(talk());
    let (sent, reply) = saving(&ui);
    edit(&mut ui);
    click(&mut ui, "Save comment");
    reply.send(Err(io::Error::other("Not changed."))).unwrap();
    settle(&mut ui);
    ui.get_by_label("Not changed.");
    let field = |ui: &Window| {
        let role = Role::MultilineTextInput;
        let all = ui.get_all_by_role(role);
        all.filter_map(|field| field.value()).collect::<Vec<_>>()
    };
    assert!(field(&ui).contains(&"Name it. Now".to_owned()));
    ui.state_mut().header = header(8);
    ui.run_steps(3);
    assert!(!field(&ui).contains(&"Name it. Now".to_owned()));
    assert_eq!(crate::unsent::remembered(&ui.ctx), [URL]);
    ui.state_mut().header = header(7);
    // The thread is resolved and its comment changed meanwhile, and the filter leaves it out.
    resolve(&ui, 1, true);
    let rows = vec![
        comment(1, None, "ada", "Say why."),
        comment(3, None, "lint[bot]", "Wrong indent."),
    ];
    ui.state_mut().conversation = Conversation::fixture(rows);
    ui.run_steps(3);
    read(&mut ui);
    click(&mut ui, "Bots 1");
    assert!(field(&ui).contains(&"Name it. Now".to_owned()));
    ui.get_by_label("GitHub has a different comment than when you began. Your text is kept.");
    assert!(ui.query_by_label("Save comment").is_none());
    click(&mut ui, "Replace the latest comment");
    reply.send(Err(io::Error::other("Lost."))).unwrap();
    settle(&mut ui);
    let replaced = sent.lock().unwrap().last().unwrap().0.text.clone();
    assert_eq!(replaced, "Say why.");

    // It did arrive, so there is nothing left to save.
    let arrived = vec![comment(1, None, "ada", "Name it. Now")];
    ui.state_mut().conversation = Conversation::fixture(arrived);
    ui.run_steps(3);
    assert!(ui.query_by_label("Lost.").is_none());
    assert!(ui.query_by_label("Cancel edit").is_none());
    assert!(crate::unsent::remembered(&ui.ctx).is_empty());
}

#[test]
fn an_edit_of_a_comment_that_is_gone_stays_until_it_is_dropped() {
    let mut ui = window(talk());
    edit(&mut ui);
    ui.state_mut().conversation = Conversation::fixture(vec![]);
    ui.run_steps(3);
    // What it says about a failed read moves the buttons.
    read(&mut ui);
    ui.get_by_label("Unsent edit of comment #1");
    ui.get_by_label("Name it. Now");
    click(&mut ui, "Cancel edit");
    assert!(ui.query_by_label("Unsent edit of comment #1").is_none());

    // One nobody has changed yet follows the text on GitHub.
    ui.state_mut().conversation = Conversation::fixture(talk());
    ui.run_steps(3);
    read(&mut ui);
    click(&mut ui, "Actions for the comment by @ada");
    click(&mut ui, "Edit comment");
    let changed = vec![comment(1, None, "ada", "Say why.")];
    ui.state_mut().conversation = Conversation::fixture(changed);
    ui.run_steps(3);
    let role = Role::MultilineTextInput;
    let fields = ui.get_all_by_role(role).filter_map(|field| field.value());
    assert!(fields.collect::<Vec<_>>().contains(&"Say why.".to_owned()));
    assert!(ui.query_by_label_contains("than when you began").is_none());
}

#[test]
fn a_change_on_github_leaves_the_field_the_keyboard_and_a_picture_on_its_way() {
    let mut ui = window(talk());
    note(&ui, 1, true, None);
    ui.run_steps(2);
    click(&mut ui, "Actions for the comment by @ada");
    click(&mut ui, "Edit comment");
    let field = ui.ctx.memory(|memory| memory.focused());
    assert!(field.is_some());
    let changed = |ui: &mut Window, text: &str| {
        let rows = vec![comment(1, None, "ada", text)];
        ui.state_mut().conversation = Conversation::fixture(rows);
        ui.run_steps(2);
        read(ui);
    };
    changed(&mut ui, "Say why.");
    assert_eq!(ui.ctx.memory(|memory| memory.focused()), field);

    // The same text arrives there while a picture is still to be added to it.
    ui.input_mut().events.push(egui::Event::Text(" Now".into()));
    ui.run_steps(3);
    let (images, answer) = crate::issues::images::tests::uploading(&ui.ctx);
    let edits = comments::edits(&ui.ctx, Path::new(PATH), URL);
    edits
        .lock()
        .unwrap()
        .uploading((Collection::Threads, 1), images);
    changed(&mut ui, "Say why. Now");
    answer
        .send(Ok("https://example.invalid/a.png".into()))
        .unwrap();
    let unsent = |_: &Window| {
        let edits = edits.lock().unwrap();
        edits.unsent().any(|text| text.contains("a.png"))
    };
    wait(&mut ui, unsent);
}

#[test]
fn an_edit_of_a_review_stays_when_github_has_no_text_of_it_any_more() {
    let review = |body: &str| {
        let user = json!({"login":"ada","type":"User"});
        let at = "2026-01-01T09:00:00Z";
        vec![
            json!({"id":1,"node_id":"N1","state":"COMMENTED","body":body,"user":user,"submitted_at":at}),
        ]
    };
    let page = |body: &str| Conversation::fixture(vec![]).with_reviews(review(body));
    let mut ui = window(talk());
    ui.state_mut().conversation = page("Name it.");
    ui.run_steps(2);
    read(&mut ui);
    note(&ui, 1, true, None);
    ui.run_steps(2);
    click(&mut ui, "Actions for the review by @ada");
    click(&mut ui, "Edit review");
    ui.input_mut().events.push(egui::Event::Text(" Now".into()));
    ui.run_steps(3);
    ui.state_mut().conversation = page("");
    ui.run_steps(3);
    ui.get_by_label("Unsent edit of review #1");
    ui.get_by_label("Name it. Now");
}

#[test]
fn a_long_conversation_draws_what_is_near_the_view_and_the_comment_being_edited() {
    crate::pulls::conversation::ONLY_SEEN.set(true);
    let rows = (1..=400).map(|id| comment(id, None, "ada", &format!("Text {id}.")));
    let rows: Vec<_> = (rows.enumerate())
        .map(|(at, mut row)| {
            row["created_at"] = format!("2026-01-01T{:02}:{:02}:00Z", at / 60, at % 60).into();
            row
        })
        .collect();
    let mut ui = window(rows);
    ui.run_steps(3);
    let drawn = |ui: &Window| ui.get_all_by_label("Reply").count();
    assert!((5..80).contains(&drawn(&ui)), "{}", drawn(&ui));
    ui.get_by_label("Text 1.");
    note(&ui, 1, true, None);
    ui.run_steps(3);
    ui.get_all_by_label("Actions for the comment by @ada")
        .next()
        .unwrap()
        .click();
    ui.run_steps(3);
    click(&mut ui, "Edit comment");
    let scroll = |ui: &mut Window, by: f32| {
        let over = egui::Event::PointerMoved(egui::pos2(450.0, 800.0));
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, by),
            modifiers: Default::default(),
        };
        ui.input_mut().events.extend([over, wheel]);
        ui.run_steps(20);
    };
    scroll(&mut ui, -1e6);
    assert!(ui.query_by_label("Text 2.").is_none());
    let last = ui.get_by_label("Text 400.").rect();
    assert!(ui.ctx.screen_rect().contains_rect(last), "{last:?}");
    ui.input_mut().events.push(egui::Event::Text(" Now".into()));
    ui.run_steps(3);
    let edits = comments::edits(&ui.ctx, Path::new(PATH), URL);
    assert!(
        edits
            .lock()
            .unwrap()
            .unsent()
            .any(|text| text == "Text 1. Now")
    );
    scroll(&mut ui, 1e6);
    ui.get_by_label("Text 2.");
    assert!(ui.query_by_label("Text 400.").is_none());
}
