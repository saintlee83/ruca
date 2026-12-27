use super::*;
use crate::pulls::conversation::Conversation;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::github::pull_details::marks::{Reaction, Thread};
use serde_json::json;
use std::{
    io,
    sync::mpsc,
    time::{Duration, Instant},
};

const PATH: &str = "missing-checkout";

struct Page {
    header: Header,
    conversation: Conversation,
}

type Window = Harness<'static, Page>;
type Sent = Arc<Mutex<Vec<(String, Mark)>>>;

fn page(number: u64) -> Page {
    let item = json!({"title":"Adjust the parser","number":number,"id":number,"body":"",
        "base":{"repo":{"full_name":"owner/repo"},"sha":"b".repeat(40)},
        "head":{"sha":"a".repeat(40)}});
    let threads = vec![
        json!({"id":11,"node_id":"C","body":"First thread","user":{"login":"ada"}}),
        json!({"id":12,"node_id":"R","in_reply_to_id":11,"body":"A reply","user":{"login":"sam"}}),
    ];
    Page {
        header: Header {
            revision: Revision::from_item("owner/repo", number, &item).unwrap(),
            item,
            access: None,
        },
        conversation: Conversation::fixture(threads),
    }
}

fn row(content: &str, count: u64, mine: bool) -> Reaction {
    Reaction {
        content: content.into(),
        count,
        mine,
    }
}

/// The path does not exist, so the read fails before it could reach GitHub.
fn window() -> (Window, Sent, mpsc::Sender<io::Result<State>>) {
    let mut ui = Harness::builder()
        .with_size(egui::vec2(900.0, 900.0))
        .build_ui_state(
            |ui, page: &mut Page| {
                page.conversation
                    .show(ui, Path::new(PATH), &page.header, None);
            },
            page(7),
        );
    let sent = Sent::default();
    let (reply, replies) = mpsc::channel();
    let (log, replies) = (sent.clone(), Mutex::new(replies));
    with(&ui, |marks| {
        marks.fake = Some(Arc::new(move |node, mark| {
            log.lock().unwrap().push((node.to_owned(), mark));
            replies.lock().unwrap().recv().unwrap()
        }))
    });
    wait(&mut ui, |marks| marks.error.is_some());
    ui.get_by_label_contains("Could not read reactions, resolved threads, hidden");
    with(&ui, |marks| {
        marks.error = None;
        marks.known.threads.insert(
            "C".into(),
            Thread {
                node: "T".into(),
                resolved: false,
            },
        );
        for node in ["C", "R"] {
            let rows = vec![row("HEART", 2, false), row("EYES", 0, false)];
            marks.known.reactions.insert(node.into(), rows);
        }
    });
    ui.run_steps(3);
    (ui, sent, reply)
}

fn with<T>(ui: &Window, look: impl FnOnce(&mut Marks) -> T) -> T {
    let shared = marks(&ui.ctx, Path::new(PATH), &page(7).header.revision);
    let mut marks = shared.lock().unwrap();
    look(&mut marks)
}

fn wait(ui: &mut Window, done: impl Fn(&Marks) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !with(ui, |marks| done(marks)) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(3);
}

#[test]
fn a_thread_is_resolved_once_and_its_answer_stays_with_its_pull_request() {
    let (mut ui, sent, reply) = window();
    assert!(ui.query_by_label("Resolved").is_none());
    for _ in 0..2 {
        ui.get_by_label("Resolve").click();
        ui.run_steps(2);
    }
    // The answer arrives while another pull request with the same comments is on screen.
    *ui.state_mut() = page(8);
    reply
        .send(Ok(State {
            resolved: Some(true),
            reactions: vec![],
        }))
        .unwrap();
    ui.run_steps(5);
    assert!(ui.query_by_label("Resolved").is_none());
    *ui.state_mut() = page(7);
    // The note about the failed read moves the row below it.
    wait(&mut ui, |marks| {
        marks.sending.is_none() && marks.error.is_some()
    });
    ui.get_by_label("Resolved · 1").click();
    ui.run_steps(30);
    ui.get_by_label("Resolved");
    ui.get_by_label("Unresolve");
    assert_eq!(
        *sent.lock().unwrap(),
        [("T".to_owned(), Mark::Resolved(true))]
    );
}

#[test]
fn a_reaction_goes_to_its_own_comment_and_a_failure_changes_nothing() {
    let (mut ui, sent, reply) = window();
    // The root comment comes first, then its reply. A count of zero is not shown.
    assert_eq!(ui.get_all_by_label("2 heart reactions").count(), 2);
    assert!(ui.query_by_label("0 eyes reactions").is_none());
    ui.get_all_by_label("2 heart reactions")
        .last()
        .unwrap()
        .click();
    ui.run_steps(2);
    reply
        .send(Ok(State {
            resolved: None,
            reactions: vec![row("HEART", 3, true)],
        }))
        .unwrap();
    wait(&mut ui, |marks| marks.sending.is_none());
    ui.get_by_label("2 heart reactions");
    ui.get_by_label("3 heart reactions").click();
    ui.run_steps(2);
    reply
        .send(Err(io::Error::other("GitHub refused the change.")))
        .unwrap();
    wait(&mut ui, |marks| marks.sending.is_none());
    ui.get_by_label("GitHub refused the change.");
    ui.get_by_label("3 heart reactions");
    let heart = |add| {
        let content = "HEART";
        ("R".to_owned(), Mark::Reaction { content, add })
    };
    assert_eq!(*sent.lock().unwrap(), [heart(true), heart(false)]);
}

#[test]
fn a_reaction_nobody_gave_yet_is_added_from_the_menu() {
    let (mut ui, sent, _reply) = window();
    ui.get_all_by_label("Add reaction").next().unwrap().click();
    ui.run_steps(3);
    ui.get_by_label("Add eyes reaction").click();
    ui.run_steps(3);
    let (content, add) = ("EYES", true);
    let deadline = Instant::now() + Duration::from_secs(10);
    while sent.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(
        *sent.lock().unwrap(),
        [("C".to_owned(), Mark::Reaction { content, add })]
    );
}

#[test]
fn only_a_known_no_hides_the_editors_also_without_a_comment() {
    let (mut ui, ..) = window();
    ui.get_by_label("Edit description");
    with(&ui, |marks| marks.known.may_edit = Some(false));
    ui.run_steps(2);
    assert!(ui.query_by_label("Edit description").is_none());

    // It is read for a pull request that nobody has commented on too.
    with(&ui, |marks| {
        *marks = Marks::default();
        marks.known.may_edit = Some(false);
    });
    ui.state_mut().conversation = Conversation::fixture(vec![]);
    // This read fails, so it is not known any more.
    wait(&mut ui, |marks| marks.error.is_some());
    ui.get_by_label("Edit description");
    // What happened to it is missing too, so that is said.
    ui.get_by_label("Read them again");
}

#[test]
fn what_happened_is_read_once_and_alone_after_a_change() {
    let ctx = egui::Context::default();
    let mut marks = Marks::default();
    let rev = page(7).header.revision;
    let nodes: Vec<_> = (0..=LIMIT).map(|n| n.to_string()).collect();
    let poll = |marks: &mut Marks, fresh| {
        let nodes = nodes.iter().map(String::as_str);
        marks.poll(&ctx, Path::new(PATH), &rev, fresh, nodes);
    };
    // How many comments were asked for by then, and whether what happened was too.
    let asked = |marks: &mut Marks, fresh| {
        poll(marks, fresh);
        // As if it were answered.
        (marks.reading.take()).map(|_| (marks.asked.len(), marks.events))
    };
    assert_eq!(asked(&mut marks, true), Some((LIMIT, true)));
    assert_eq!(asked(&mut marks, false), Some((LIMIT + 1, false)));
    assert_eq!(asked(&mut marks, false), None);
    marks.reread();
    assert_eq!(asked(&mut marks, false), Some((LIMIT + 1, true)));
    assert_eq!(asked(&mut marks, false), None);

    // A reaction that arrives during a read has all of it read once more.
    poll(&mut marks, true);
    let (_hold, held) = mpsc::channel::<()>();
    marks.reading = Some(Job::start(&ctx, move || {
        let _ = held.recv();
        Ok(Default::default())
    }));
    let state = || {
        Ok(State {
            resolved: None,
            reactions: vec![],
        })
    };
    marks.sending = Some(("1".into(), Job::start(&ctx, state)));
    let deadline = Instant::now() + Duration::from_secs(10);
    while marks.sending.is_some() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
        poll(&mut marks, false);
    }
    assert_eq!((marks.asked.len(), marks.events), (LIMIT, true));
}
