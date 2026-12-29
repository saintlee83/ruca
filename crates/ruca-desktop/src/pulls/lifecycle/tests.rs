use super::*;
use crate::{
    github_refresh,
    pulls::{
        Read,
        conversation::Conversation,
        detail::{Detail, Tab},
    },
};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_workspace::github::{MergeStrategy, pull_details::Revision};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

fn header(changes: &[(&str, Value)]) -> Header {
    let mut item = json!({"id":123,"number":7,"title":"Adjust the parser","state":"open",
        "head":{"sha":"a".repeat(40),"label":"sam:feature"},
        "base":{"sha":"b".repeat(40),"ref":"main","repo":{"full_name":"owner/repo"}}});
    for (key, value) in changes {
        item[*key] = value.clone();
    }
    let revision = Revision::from_item("owner/repo", 7, &item).unwrap();
    Header {
        revision,
        item,
        access: None,
    }
}

fn status(state: MergeState) -> Status {
    Status {
        state,
        denied: false,
        auto_merge: false,
        methods: None,
        auto_methods: vec![],
        when_ready: None,
        queued: None,
        conflicting: Some(false),
        base_tip: None,
        draft: false,
    }
}

fn detail(header: Header, status: Status) -> Detail {
    let mut detail = Detail::new(header, Tab::Checks);
    detail.lifecycle.status = Some(Ok(status));
    detail
}

type Sent = Arc<Mutex<Vec<Change>>>;
type Window = Harness<'static, Pulls>;

/// The path does not exist, so every read fails before it could reach GitHub.
fn window(header: Header, status: Status) -> (Window, Sent, mpsc::Sender<io::Result<()>>) {
    let sent = Sent::default();
    let (reply, replies) = mpsc::channel();
    let (log, replies) = (sent.clone(), Mutex::new(replies));
    let sender: Sender = Arc::new(move |_, change| {
        log.lock().unwrap().push(change);
        replies.lock().unwrap().recv().unwrap()
    });
    let pulls = Pulls {
        path: "offline-project-that-does-not-exist".into(),
        detail: Some(detail(header, status)),
        change_sender: Some(sender),
        ..Pulls::default()
    };
    let mut ui = Harness::builder()
        .with_size(egui::vec2(960.0, 680.0))
        .build_ui_state(
            |ui, pulls: &mut Pulls| {
                pulls.show(ui, false, None);
            },
            pulls,
        );
    ui.run_steps(3);
    (ui, sent, reply)
}

fn press(ui: &mut Window, pos: egui::Pos2) {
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

fn click(ui: &mut Window, name: &str) -> egui::Pos2 {
    let pos = ui.get_by_label(name).rect().center();
    press(ui, pos);
    pos
}

fn wait(ui: &mut Window) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while ui.state().busy() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

#[test]
fn the_strip_says_where_the_merge_stands_and_what_can_be_done() {
    for (state, label, enabled) in [
        (MergeState::Checking, "Checking", true),
        (MergeState::Ready, "Able to merge", true),
        (MergeState::ChecksFailed, "Checks failed", true),
        (MergeState::Conflicts, "Conflicts", false),
        (MergeState::Behind, "Behind", false),
        (MergeState::Blocked, "Blocked", false),
        (MergeState::Queue, "Merge queue", false),
    ] {
        let (ui, ..) = window(header(&[]), status(state));
        ui.get_by_label(label);
        ui.get_by_label(state_text(state).1);
        let button = ui.get_by_label("Merge pull request");
        assert_eq!(!button.accesskit_node().is_disabled(), enabled, "{label}");
        assert!(ui.query_by_label("Enable auto-merge").is_none());
    }
    let denied = Status {
        denied: true,
        ..status(MergeState::Ready)
    };
    let (ui, ..) = window(header(&[]), denied);
    ui.get_by_label("Your GitHub account can't merge into this repository");
    let button = ui.get_by_label("Merge pull request");
    assert!(button.accesskit_node().is_disabled());
}

#[test]
fn an_unreadable_status_says_so_and_leaves_the_merge_to_its_own_check() {
    let (mut ui, ..) = window(header(&[]), status(MergeState::Ready));
    ui.state_mut().detail = Some(Detail::new(header(&[]), Tab::Checks));
    let deadline = Instant::now() + Duration::from_secs(10);
    while ui.query_by_label("Merge status unavailable").is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    let button = ui.get_by_label("Merge pull request");
    assert!(!button.accesskit_node().is_disabled());
}

#[test]
fn each_standing_offers_only_its_own_changes() {
    for (change, present) in [
        (("state", json!("open")), "Merge pull request"),
        (("draft", json!(true)), "Ready for review"),
        (("state", json!("closed")), "Reopen"),
        (("merged", json!(true)), "Merged into main"),
    ] {
        let closable = matches!(present, "Merge pull request" | "Ready for review");
        let (ui, ..) = window(header(&[change]), status(MergeState::Ready));
        for name in [
            "Merge pull request",
            "Ready for review",
            "Reopen",
            "Merged into main",
        ] {
            assert_eq!(ui.query_by_label(name).is_some(), name == present, "{name}");
        }
        assert_eq!(ui.query_by_label("More actions").is_some(), closable);
    }
}

#[test]
fn closing_asks_first_and_one_answer_sends_one_change() {
    let (mut ui, sent, reply) = window(header(&[]), status(MergeState::Ready));
    click(&mut ui, "More actions");
    click(&mut ui, "Close pull request");
    ui.get_by_label("Close PR #7?");
    click(&mut ui, "Cancel");
    assert!(ui.query_by_label("Close PR #7?").is_none());
    assert!(!ui.state().busy() && sent.lock().unwrap().is_empty());

    click(&mut ui, "More actions");
    click(&mut ui, "Close pull request");
    let confirm = click(&mut ui, "Close");
    // More clicks in the same place, a refresh and a jump all wait.
    press(&mut ui, confirm);
    let ctx = ui.ctx.clone();
    let pulls = ui.state_mut();
    assert!(!pulls.can_refresh() && !pulls.jump_to(&ctx, "other/repo", 7));
    assert!(!pulls.submit_palette(&ctx, "is:open".into()));
    assert!(pulls.busy() && github_refresh::take_merged(&ctx).is_none());
    reply.send(Ok(())).unwrap();
    wait(&mut ui);
    assert_eq!(*sent.lock().unwrap(), [Change::Close]);
    // The page, the list behind it, the sidebar and the Checks panel are read again.
    assert!(matches!(ui.state().read, Some(Read::ReturnToPull(7))));
    let (_, confirmed) = github_refresh::take_merged(&ctx).unwrap();
    assert!(confirmed.is_some_and(|(_, now)| now == Standing::Closed));
    assert!(ui.state().list_stale());
}

#[test]
fn reopening_ready_and_disabling_auto_merge_send_their_own_change() {
    let auto = Status {
        auto_merge: true,
        ..status(MergeState::Blocked)
    };
    let ready = status(MergeState::Ready);
    for (change, status, clicks, expected) in [
        (
            ("state", json!("closed")),
            ready.clone(),
            &["Reopen", "Reopen"][..],
            Change::Reopen,
        ),
        (
            ("draft", json!(true)),
            ready,
            &["Ready for review"],
            Change::Ready,
        ),
        (
            ("state", json!("open")),
            auto,
            &["Disable auto-merge"],
            Change::DisableAutoMerge,
        ),
    ] {
        let (mut ui, sent, reply) = window(header(&[change]), status);
        for name in clicks {
            // The question repeats the button's name and is drawn over it.
            let pos = ui.get_all_by_label(name).last().unwrap().rect().center();
            press(&mut ui, pos);
        }
        reply
            .send(Err(io::Error::other("GitHub refused it.")))
            .unwrap();
        wait(&mut ui);
        assert_eq!(*sent.lock().unwrap(), [expected]);
        ui.get_by_label("GitHub refused it.");
    }
}

#[test]
fn a_stacked_pull_request_leaves_auto_merge_to_github() {
    let blocked = Status {
        auto_methods: vec![MergeStrategy::Squash],
        ..status(MergeState::Blocked)
    };
    let (mut ui, ..) = window(header(&[("stack", json!({"number":3}))]), blocked);
    let button = ui.get_by_label("Enable auto-merge");
    assert!(button.accesskit_node().is_disabled());
    click(&mut ui, "Enable auto-merge");
    assert!(ui.query_by_label("Enable auto-merge for PR #7?").is_none());
}

#[test]
fn auto_merge_offers_the_allowed_methods_and_sends_the_chosen_one() {
    let methods = vec![MergeStrategy::Rebase, MergeStrategy::Squash];
    let blocked = Status {
        methods: Some(methods.clone()),
        auto_methods: methods,
        ..status(MergeState::Blocked)
    };
    let (mut ui, sent, reply) = window(header(&[]), blocked);
    click(&mut ui, "Enable auto-merge");
    ui.get_by_label("Enable auto-merge for PR #7?");
    ui.get_by_label("Rebase and merge");
    assert!(ui.query_by_label("Create merge commit").is_none());
    click(&mut ui, "Squash and merge");
    click(&mut ui, "Enable");
    reply.send(Ok(())).unwrap();
    wait(&mut ui);
    assert_eq!(
        *sent.lock().unwrap(),
        [Change::EnableAutoMerge(MergeStrategy::Squash)]
    );
}

#[test]
fn the_merge_offers_only_the_allowed_methods_with_the_default_chosen() {
    use MergeStrategy::{Rebase, Squash};
    let known = Status {
        methods: Some(vec![Squash, Rebase]),
        ..status(MergeState::Ready)
    };
    let (mut ui, ..) = window(header(&[]), known);
    click(&mut ui, "Merge pull request");
    ui.get_by_label("Squash and merge PR #7?");
    ui.get_by_label("Rebase and merge");
    assert!(ui.query_by_label("Create merge commit").is_none());
    assert!(ui.query_by_label_contains("It is not known").is_none());

    let none = Status {
        methods: Some(vec![]),
        ..status(MergeState::Ready)
    };
    let (ui, ..) = window(header(&[]), none);
    let button = ui.get_by_label("Merge pull request");
    assert!(button.accesskit_node().is_disabled());
    ui.get_by_label_contains("leave no way to merge");
}

#[test]
fn a_method_that_turns_out_not_to_be_allowed_is_never_sent_nor_replaced() {
    let (mut ui, sent, _reply) = window(header(&[]), status(MergeState::Ready));
    // Not read yet, or GitHub did not say: all are offered.
    click(&mut ui, "Merge pull request");
    ui.get_by_label("It is not known which of these the repository allows.");
    click(&mut ui, "Rebase and merge");
    let learn = |ui: &mut Window, methods: &[MergeStrategy]| {
        let detail = ui.state_mut().detail.as_mut().unwrap();
        detail.lifecycle.status = Some(Ok(Status {
            methods: Some(methods.to_vec()),
            ..status(MergeState::Ready)
        }));
        ui.run_steps(3);
        !ui.get_by_label("Confirm merge")
            .accesskit_node()
            .is_disabled()
    };
    // Allowed: the choice stays, although it is not the default.
    assert!(learn(
        &mut ui,
        &[MergeStrategy::Squash, MergeStrategy::Rebase]
    ));
    ui.get_by_label("Rebase and merge PR #7?");
    assert!(!learn(&mut ui, &[MergeStrategy::Squash]));
    ui.get_by_label("\u{201c}Rebase and merge\u{201d} is not allowed here. Choose another method.");
    click(&mut ui, "Confirm merge");
    let detail = ui.state().detail.as_ref().unwrap();
    assert!(detail.merge.confirmed.is_none() && sent.lock().unwrap().is_empty());
    click(&mut ui, "Squash and merge");
    ui.get_by_label("Squash and merge PR #7?");
    let confirm = ui.get_by_label("Confirm merge");
    assert!(!confirm.accesskit_node().is_disabled());
}

#[test]
fn a_refresh_reads_the_status_again_and_withdraws_a_question_about_an_older_page() {
    let (mut ui, sent, _reply) = window(header(&[]), status(MergeState::Ready));
    click(&mut ui, "More actions");
    click(&mut ui, "Close pull request");
    let refresh = |ui: &mut Window, next: Header, kept: bool| {
        let detail = ui.state_mut().detail.take().unwrap().on_return(next);
        assert!(detail.lifecycle.stale && detail.lifecycle.reading.is_none());
        assert_eq!(detail.lifecycle.status.is_some(), kept);
        ui.state_mut().detail = Some(detail);
        ui.run_steps(3);
    };
    refresh(&mut ui, header(&[]), true);
    assert!(!ui.state().detail.as_ref().unwrap().lifecycle.stale);
    ui.get_by_label("Close PR #7?");
    refresh(&mut ui, header(&[("state", json!("closed"))]), false);
    assert!(ui.query_by_label("Close PR #7?").is_none());
    ui.get_by_label("The pull request changed. Review it again before changing its state.");
    assert!(sent.lock().unwrap().is_empty());
}

#[test]
fn a_merge_that_turns_out_blocked_withdraws_its_open_question() {
    let (mut ui, sent, _reply) = window(header(&[]), status(MergeState::Ready));
    ui.state_mut().detail.as_mut().unwrap().lifecycle.status = None;
    click(&mut ui, "Merge pull request");
    ui.get_by_label("Confirm merge");
    let detail = ui.state_mut().detail.as_mut().unwrap();
    detail.lifecycle.reading = None;
    detail.lifecycle.status = Some(Ok(status(MergeState::Blocked)));
    ui.run_steps(3);
    assert!(ui.query_by_label("Confirm merge").is_none());
    ui.get_by_label_contains(
        "The merge was not sent. GitHub reports this pull request is blocked.",
    );
    assert!(sent.lock().unwrap().is_empty());
}

#[test]
fn a_queue_takes_the_pull_request_and_gives_it_back_each_after_a_question() {
    let join = Change::MergeWhenReady(Some(MergeStrategy::Squash));
    let offered = Status {
        when_ready: Some(join.clone()),
        ..status(MergeState::Queue)
    };
    let queued = Status {
        queued: Some(Queued {
            entry: "MQE_a".into(),
            position: Some(3),
            state: "AWAITING_CHECKS".into(),
        }),
        ..status(MergeState::Queue)
    };
    let leave = Change::LeaveQueue {
        entry: "MQE_a".into(),
    };
    for (status, label, button, title, confirm, change) in [
        (
            offered.clone(),
            "Merge queue",
            "Merge when ready",
            "Merge PR #7 when ready?",
            "Merge when ready",
            join,
        ),
        (
            queued.clone(),
            "In merge queue",
            "Remove from merge queue",
            "Remove PR #7 from the merge queue?",
            "Remove",
            leave,
        ),
    ] {
        let (mut ui, sent, reply) = window(header(&[]), status);
        ui.get_by_label(label);
        let merge = ui.get_by_label("Merge pull request");
        assert!(merge.accesskit_node().is_disabled());
        click(&mut ui, button);
        ui.get_by_label(title);
        click(&mut ui, "Cancel");
        assert!(ui.query_by_label(title).is_none() && sent.lock().unwrap().is_empty());
        click(&mut ui, button);
        // The question can repeat the button's name and is drawn over it.
        let pos = ui.get_all_by_label(confirm).last().unwrap().rect().center();
        press(&mut ui, pos);
        reply.send(Ok(())).unwrap();
        wait(&mut ui);
        assert_eq!(*sent.lock().unwrap(), [change]);
    }
    let (ui, ..) = window(header(&[]), queued);
    ui.get_by_label_contains("Position 3.");
    assert!(ui.query_by_label("Merge when ready").is_none());
    let (ui, ..) = window(header(&[("stack", json!({"number":3}))]), offered);
    let button = ui.get_by_label("Merge when ready");
    assert!(button.accesskit_node().is_disabled());
    let waiting = Status {
        auto_merge: true,
        ..status(MergeState::Queue)
    };
    let (ui, ..) = window(header(&[]), waiting);
    ui.get_by_label("Auto-merge on");
    ui.get_by_label("Disable auto-merge");
}

#[test]
fn the_place_in_a_queue_is_read_again_after_a_while() {
    let queued = Status {
        queued: Some(Queued {
            entry: "MQE_a".into(),
            position: None,
            state: "QUEUED".into(),
        }),
        ..status(MergeState::Queue)
    };
    let (mut ui, ..) = window(header(&[]), queued.clone());
    // A tab that could not be read would keep the page as it is.
    let mut page = detail(header(&[]), queued.clone());
    page.tab = Tab::Conversation;
    page.conversation = Conversation::fixture(vec![]);
    ui.state_mut().detail = Some(page);
    fn lifecycle(ui: &mut Window) -> &mut Lifecycle {
        &mut ui.state_mut().detail.as_mut().unwrap().lifecycle
    }
    lifecycle(&mut ui).read = Some(Instant::now());
    ui.run_steps(2);
    assert!(!lifecycle(&mut ui).reading());
    let deadline = Instant::now() + Duration::from_secs(90);
    let failed = |ui: &mut Window| {
        while lifecycle(ui).reading() || matches!(lifecycle(ui).status, Some(Ok(_))) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            ui.run_steps(1);
        }
    };
    lifecycle(&mut ui).read = Some(Instant::now() - QUEUE);
    ui.run_steps(2);
    // This read fails at once here, as it does offline. It is not repeated on its own, and the page
    // with what is being written stays.
    failed(&mut ui);
    ui.run_steps(3);
    assert!(!lifecycle(&mut ui).reading() && !ui.state().busy());
    assert!(ui.state().error.is_none());
    ui.get_by_label("Merge status unavailable");

    // After the merge GitHub says that it changed: the pull request is read again, once.
    let changed = || Err(io::Error::new(io::ErrorKind::InvalidInput, "It changed."));
    let answer = Job::start(&ui.ctx, changed);
    lifecycle(&mut ui).status = Some(Ok(queued));
    lifecycle(&mut ui).reading = Some(answer);
    failed(&mut ui);
    while ui.state().error.is_none() {
        assert!(Instant::now() < deadline);
        assert!(!ui.state().busy() || ui.state().quiet);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    assert!(matches!(ui.state().read, Some(Read::ReturnToPull(7))));
    ui.run_steps(3);
    assert!(!lifecycle(&mut ui).reading() && !ui.state().busy());
}

#[test]
fn conflicts_are_known_for_a_draft_too_and_not_carried_to_another_state() {
    let draft = header(&[("draft", json!(true))]);
    let conflicting = Status {
        conflicting: Some(true),
        base_tip: Some("c".repeat(40)),
        draft: true,
        ..status(MergeState::ReviewRequired)
    };
    let mut lifecycle = Lifecycle {
        status: Some(Ok(conflicting)),
        read: Some(Instant::now()),
        ..Default::default()
    };
    let conflict = lifecycle.conflict(&draft).unwrap();
    assert_eq!(
        (conflict.base, conflict.latest),
        ("main", Some(&*"c".repeat(40)))
    );
    let mut merge = Merge::default();
    lifecycle = lifecycle.on_return(&draft, true, &mut merge);
    assert!(lifecycle.conflict(&draft).is_some());
    let open = header(&[]);
    lifecycle = lifecycle.on_return(&open, true, &mut merge);
    assert!(lifecycle.conflict(&open).is_none());
}
