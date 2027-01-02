use super::*;
use crate::remote::tests::{Window, press, remote_window};
use egui_kittest::kittest::Queryable;
use serde_json::json;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod paired;

const ROOT: &str = "/project/demo";
const RUNTIME: &str = "fixture-host";
const WORKTREE: &str = "12345678901234567890123456789012::/project/demo";

fn row(id: Uuid) -> Value {
    json!({
        "handle":id,"incarnationId":id,"tabId":id,"leafId":id,"worktreeId":WORKTREE,
        "worktreePath":ROOT,"title":"Shell","executionHostId":"local","state":"running",
        "connected":true,"writable":true,"ptyId":id,"scrollbackRef":format!("v1-{}",id.simple()),
        "branch":"main","lastOutputAt":null
    })
}

fn listing(rows: Vec<Value>) -> Value {
    json!({"ok":true,"_meta":{"runtimeId":RUNTIME},"result":{
        "terminals":rows,"totalCount":rows.len(),"truncated":false}})
}

fn list(rows: Vec<Value>) -> Result<List> {
    wire::list(
        &Request::first(ROOT, RUNTIME),
        &listing(rows),
        [1; 32],
        Checked::now(),
    )
}

fn terminal() -> Terminal {
    list(vec![row(Uuid::new_v4())]).unwrap().rows.pop().unwrap()
}

#[test]
fn listing_is_bounded_to_the_exact_worktree_and_requests_no_preview() {
    let RuntimeRequest::Terminals {
        worktree,
        limit,
        preview,
    } = wire::listing(ROOT)
    else {
        panic!("expected a list")
    };
    assert_eq!(worktree.as_deref(), Some(ROOT));
    assert_eq!(limit, Some(MAX_ROWS));
    assert!(!preview);
    let id = Uuid::new_v4();
    let mut good = row(id);
    assert_eq!(list(vec![good.clone()]).unwrap().rows[0].id, id);
    assert!(list(vec![good.clone(), good.clone()]).is_err());
    assert!(list((0..=MAX_ROWS).map(|_| row(Uuid::new_v4())).collect()).is_err());
    for key in [
        "worktreePath",
        "worktreeId",
        "tabId",
        "leafId",
        "incarnationId",
        "handle",
        "executionHostId",
        "ptyId",
        "scrollbackRef",
        "state",
        "preview",
    ] {
        let mut bad = good.clone();
        bad[key] = json!("other");
        assert!(list(vec![bad]).is_err(), "{key}");
    }
    good["title"] = json!("untrusted\nname");
    assert_eq!(list(vec![good]).unwrap().rows[0].title, "Terminal");
    let reply = listing(vec![]);
    assert!(wire::result(&reply, "new runtime").is_err());
}

#[test]
fn an_ended_or_lost_pane_can_never_become_a_new_process_or_rewind_its_journal() {
    let target = terminal();
    let mut status = row(target.id);
    status["writable"] = false.into();
    status["history"] = json!({"status":"available","firstByte":8,"endByte":400,"truncated":true});
    let live = wire::observe(&json!({"terminal":status}), &target).unwrap();
    assert!(!live.accepts(Observation { end: 300, ..live }));
    assert!(!live.accepts(Observation { first: 0, ..live }));
    assert!(live.accepts(Observation { end: 700, ..live }));
    for key in [
        "handle",
        "incarnationId",
        "tabId",
        "leafId",
        "worktreeId",
        "executionHostId",
        "scrollbackRef",
    ] {
        let mut changed = status.clone();
        changed[key] = json!("replacement");
        assert!(wire::observe(&json!({"terminal":changed}), &target).is_err());
    }
    for state in ["lost", "exited", "stopped", "failed"] {
        let mut ended = status.clone();
        ended["state"] = json!(state);
        ended["connected"] = false.into();
        ended["ptyId"] = Value::Null;
        let saved = wire::observe(&json!({"terminal":ended}), &target).unwrap();
        assert!(live.accepts(saved));
        assert!(!saved.accepts(live));
        assert!(!saved.accepts(Observation { end: 401, ..saved }));
        let old = Terminal {
            state: saved.state,
            ..target.clone()
        };
        assert!(wire::observe(&json!({"terminal":status}), &old).is_err());
    }
}

#[test]
fn cleared_screens_replace_every_cell_and_terminal_commands_never_become_labels() {
    let mut screen = wire::Screen::default();
    let data = |value: &str| json!({"type":"data","chunk":value});
    let mut snapshot = json!({"type":"scrollback","rows":20,"cols":80,"lines":["old"],
        "truncated":false,"serialized":"\u{1b}[31mprevious\u{1b}[0m\r\n"});
    assert!(screen.update(&data("before receipt")).is_err());
    let (first, _) = screen.update(&snapshot).unwrap();
    assert!(first.contains("previous") && !first.contains("old"));
    screen.update(&data("\u{1b}]8;;https://")).unwrap();
    let (text, _) = screen
        .update(&data(
            "ignored.invalid\u{7}한글🙂\u{1b}]8;;\u{7}\u{1b}]52;c;c2VjcmV0\u{7}\u{202e}",
        ))
        .unwrap();
    assert!(text.contains("한글🙂"));
    for hidden in ["ignored.invalid", "c2VjcmV0", "\u{202e}", "\u{1b}"] {
        assert!(!text.contains(hidden));
    }
    snapshot["serialized"] = json!("");
    snapshot["lines"] = json!([]);
    assert_eq!(screen.update(&snapshot).unwrap().0.as_ref(), "");
    let replacement = screen.update(&data("fresh")).unwrap();
    assert_eq!(&*replacement.0, "fresh");
    snapshot["rows"] = json!(201);
    assert!(screen.update(&snapshot).is_err());
    assert!(screen.update(&data(&"x".repeat(3 * 32768 + 1))).is_err());
    let mut wide = json!({"type":"scrollback","rows":200,"cols":400,"lines":[],"truncated":true});
    wide["serialized"] = json!("x".repeat(32 * 1024));
    screen.update(&wide).unwrap();
    let (bounded, clipped) = screen.update(&data(&"x".repeat(32 * 1024))).unwrap();
    assert!(clipped && bounded.len() <= 32 * 1024);
}

fn watching(h: &mut Window, state: State) -> watch::Sender<Update> {
    let row = terminal();
    let request = Request {
        selected: Some(row),
        ..Request::first(ROOT, RUNTIME)
    };
    let (tx, rx) = watch::channel(Some(Ok(Frame {
        status: Observation {
            state,
            first: 0,
            end: 10,
        },
        text: Arc::from("visible output"),
        clipped: false,
        phase: Phase::Current,
        received: Instant::now(),
        checked: Checked::now(),
    })));
    let app = h.state_mut();
    app.host_key = Some("pinned".into());
    app.panes = Some(Reader::new(&request));
    app.reply = Some(Ok(Display::Panes(Box::new(View {
        visit: request.visit,
        content: RefCell::new(Content::Screen(rx)),
    }))));
    h.run_steps(4);
    tx
}

#[test]
fn disconnect_revocation_and_new_destinations_drop_the_only_screen() {
    let mut h = remote_window();
    let tx = watching(&mut h, State::Running);
    h.get_by_label("Live · Read only");
    h.get_by_label("visible output");
    tx.send_modify(|update| {
        update.as_mut().unwrap().as_mut().unwrap().phase = Phase::Finalizing;
    });
    h.run_steps(3);
    h.get_by_label("Checking final status · Read only");
    assert!(h.query_by_label("Live · Read only").is_none());
    press(&mut h, "Disconnect");
    assert!(tx.is_closed());
    assert!(h.query_by_label("visible output").is_none());
    h.get_by_label("Retry");
    let next = watching(&mut h, State::Lost);
    h.get_by_label("Saved history · Read only");
    h.get_by_label("Owner lost");
    assert!(h.query_by_label("Disconnect").is_none());
    next.send_replace(Some(Err(DENIED)));
    h.run_steps(3);
    h.get_by_label(DENIED);
    assert!(next.is_closed() && h.query_by_label("visible output").is_none());
    let newer = watching(&mut h, State::Running);
    h.state_mut().destination(
        "another".into(),
        Some(("Other".into(), "another".into(), None)),
    );
    assert!(newer.is_closed());
    h.run_steps(3);
    assert!(h.query_by_label("visible output").is_none());
    assert!(h.state().panes.is_none());
}

#[test]
fn late_replies_clock_changes_and_a_dead_reader_cannot_restore_a_screen() {
    let mut h = remote_window();
    let late = watching(&mut h, State::Running);
    h.state_mut().panes.as_mut().unwrap().request.visit = Uuid::new_v4();
    h.run_steps(3);
    h.get_by_label(CHANGED);
    assert!(late.is_closed() && h.query_by_label("visible output").is_none());

    for wall in [SystemTime::now() - EXPIRE, SystemTime::now() + EXPIRE] {
        let old = watching(&mut h, State::Exited);
        old.send_modify(|update| {
            let frame = update.as_mut().unwrap().as_mut().unwrap();
            frame.checked = Checked(Instant::now(), wall);
        });
        h.run_steps(3);
        h.get_by_label(EXPIRED);
        assert!(old.is_closed() && h.query_by_label("visible output").is_none());
    }

    drop(watching(&mut h, State::Running));
    h.run_steps(3);
    h.get_by_label(UNAVAILABLE);
    assert!(h.query_by_label("visible output").is_none());
}

#[test]
fn a_permission_reply_cannot_keep_stalled_output_live() {
    let mut h = remote_window();
    let tx = watching(&mut h, State::Running);
    let mut frame = tx.borrow().as_ref().unwrap().as_ref().unwrap().clone();
    frame.received = frame.checked.0 - Duration::from_secs(1);
    let quiet = frame.status;
    // No output and no traffic on a quiet PTY are both normal.
    for _ in 0..3 {
        frame = frame.confirm(quiet, Checked::now(), false).unwrap();
        assert!(frame.phase == Phase::Current);
    }
    let growth = Observation { end: 24, ..quiet };
    let waiting = frame.confirm(growth, Checked::now(), false).unwrap();
    tx.send_replace(Some(Ok(waiting.clone())));
    h.run_steps(3);
    h.get_by_label("Waiting for terminal output · Read only");
    assert!(h.query_by_label("Live · Read only").is_none());
    assert!(h.query_by_label("visible output").is_none());

    // Bytes received during a permission query can be reflected in the
    // following one and a delayed stream may catch up before then.
    let caught_up = Frame {
        phase: Phase::Current,
        received: Instant::now(),
        ..waiting.clone()
    };
    let additional = Observation { end: 29, ..growth };
    assert!(
        caught_up
            .confirm(additional, Checked::now(), false)
            .unwrap()
            .phase
            == Phase::Current
    );
    // An end marker must not turn a stale screen into saved history.
    let exited = Observation {
        state: State::Exited,
        ..growth
    };
    assert!(matches!(
        waiting.clone().confirm(exited, Checked::now(), true),
        Err(STALLED)
    ));
    // Even a single missed update followed by quiet must expire.
    for updated in [growth, additional] {
        let result = waiting.clone().confirm(updated, Checked::now(), false);
        assert!(matches!(result, Err(STALLED)));
        tx.send_replace(Some(result));
    }
    h.run_steps(3);
    h.get_by_label(STALLED);
    h.get_by_label("Retry");
    assert!(tx.is_closed() && h.query_by_label("visible output").is_none());
}
