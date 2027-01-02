use super::*;
use crate::remote::{
    Pending,
    tests::{Window, press, remote_window},
};
use egui_kittest::kittest::Queryable;
use ruca_remote::{Report, RuntimeRequest, orchestration::Command};
use serde_json::{Value, json};
use std::future::ready;
use tokio::sync::oneshot;

const RUNTIME: &str = "original";
const ROOT: &str = "/projects/sample";
const WORKSPACE: &str = "worktree-0123456789abcdef0123456789abcdef";

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn run() -> Value {
    json!({"id":id(1),"objective":"Check the release","state":"active","sequence":20,"selected":true})
}

fn worker() -> Value {
    json!({"kind":"worker","id":id(2),"dispatchId":id(2),"sessionId":id(3),"turn":7,
        "name":"review", "workerState":"completed","resourceState":"active","keptOpen":false})
}

fn opened() -> Value {
    json!({"location":{"kind":"chat","dispatchId":id(2),"workerSessionId":id(3),"sessionId":id(4),
        "name":"review","workerState":"completed","turn":7,"runId":id(1),"worktreeId":WORKSPACE},
        "access":{"answer":true,"prompt":false}})
}

fn answer(text: &str, offset: usize, more: bool) -> Value {
    let mut data = opened();
    data["page"] =
        json!({"part":"answer","text":text,"offset":offset,"next":offset+text.len(),"more":more});
    data
}

fn fixture(request: Request, response: Value, binding: u8) -> Result<View> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(fetch(request, [binding; 32], |op| {
        let RuntimeRequest::Run(op) = op else {
            panic!("unexpected non-run request")
        };
        assert_eq!(op.worktree, ROOT);
        assert!(matches!(
            op.command,
            Command::List { .. } | Command::Dock { .. } | Command::PartyOpen { .. }
        ));
        ready(Ok(response))
    }))
}

fn read(request: Request, body: Value) -> Result<View> {
    fixture(
        request,
        json!({"ok":true,"_meta":{"runtimeId":RUNTIME},"result":body}),
        1,
    )
}

fn selected() -> Request {
    Request {
        binding: Some([1; 32]),
        dock: Some(Dock {
            run: id(1),
            cursors: vec![],
            chat: Some(Chat {
                key: Key {
                    dispatch: id(2),
                    session: id(3),
                    turn: 7,
                },
                identity: Some((id(4), WORKSPACE.into())),
                part: Some(Part::Answer),
                offsets: vec![],
            }),
        }),
        ..Request::first(ROOT, RUNTIME)
    }
}

#[test]
fn a_page_must_match_the_selected_worker_chat_grant_and_cursor() {
    let body = answer("한글", 0, false);
    assert!(read(selected(), body.clone()).is_ok());
    for field in [
        "dispatchId",
        "workerSessionId",
        "sessionId",
        "runId",
        "worktreeId",
        "turn",
        "kind",
        "workerState",
    ] {
        let mut other = body.clone();
        other["location"][field] = match field {
            "turn" => json!(8),
            "worktreeId" => json!("worktree-11111111111111111111111111111111"),
            "kind" => json!("terminal"),
            "workerState" => json!("running"),
            _ => json!(id(5)),
        };
        assert!(read(selected(), other).is_err(), "{field}");
    }
    for (field, value) in [
        ("next", json!(2)),
        ("offset", json!(1)),
        ("part", json!("prompt")),
        ("text", json!("a".repeat(4097))),
    ] {
        let mut other = body.clone();
        other["page"][field] = value;
        assert!(read(selected(), other).is_err(), "{field}");
    }
    let mut refused = body.clone();
    refused["access"]["answer"] = false.into();
    assert!(read(selected(), refused).is_err());
    assert!(
        fixture(
            selected(),
            json!({"ok":true,"_meta":{"runtimeId":"another"},"result":body}),
            1
        )
        .is_err()
    );
    assert!(
        fixture(
            selected(),
            json!({"ok":true,"_meta":{"runtimeId":RUNTIME},"result":body}),
            2
        )
        .is_err()
    );
    let err = fixture(
        selected(),
        json!({"ok":false,"error":{"code":"permission_denied","message":"private"}}),
        1,
    );
    assert!(err.is_err_and(|error| !error.contains("private")));
}

#[test]
fn run_and_dock_pages_never_repeat_or_change_the_selection() {
    let mut request = Request::first(ROOT, RUNTIME);
    let mut rows = vec![];
    for seq in (1..=PAGE + 1).rev() {
        let mut row = run();
        row["id"] = json!(id(seq as u128));
        row["sequence"] = json!(seq);
        rows.push(row);
    }
    let body = json!({"runs":rows});
    let first = read(request.clone(), body.clone()).unwrap();
    assert!(matches!(first.content, Content::Runs(_, Some(2))));
    request.cursors.push(2);
    assert!(read(request.clone(), body).is_err());
    request.dock = Some(Dock {
        run: id(1),
        cursors: vec![],
        chat: None,
    });
    let mut dock = json!({"run":run(),"rows":[worker(),worker()],"nextBefore":null});
    assert!(read(request.clone(), dock.clone()).is_err());
    dock["rows"] = json!([worker()]);
    dock["run"]["id"] = json!(id(6));
    assert!(read(request, dock).is_err());
}

fn deliver(h: &mut Window, data: Value) {
    let request = h.state().workers.as_ref().unwrap().0.clone();
    let view = read(request, data).unwrap();
    let (tx, receiver) = oneshot::channel();
    h.state_mut().pending = Some(Pending {
        receiver,
        submitted: None,
    });
    assert!(
        tx.send(Ok(("key".into(), Display::Workers(Box::new(view)))))
            .is_ok()
    );
    h.run_steps(4);
}

#[test]
fn a_small_window_returns_to_the_original_chat_without_acknowledging_or_sending() {
    let mut h = remote_window();
    h.set_size(egui::vec2(390., 340.));
    // The fixture sends replies locally. There is no link to contact.
    h.state_mut().host_key = Some("key".into());
    h.state_mut().reply = Some(Ok(Display::Catalog(
        Query::Worktrees,
        Report::Rows {
            title: "Worktrees",
            rows: vec![("Sample".into(), "main".into(), ROOT.into())],
            total: 1,
            partial: false,
        },
        Some(RUNTIME.into()),
    )));
    h.run_steps(5);
    press(&mut h, "Actions…");
    for label in ["Terminals…", "Request tab here…", "Artifacts…"] {
        h.get_by_label(label);
    }
    press(&mut h, "Workers…");
    deliver(&mut h, json!({"runs":[run()]}));
    h.get_by_label("Check the release");
    press(&mut h, "View workers");
    deliver(
        &mut h,
        json!({"run":run(),"rows":[worker()],"nextBefore":null}),
    );
    press(&mut h, "Open chat");
    deliver(&mut h, opened());
    h.get_by_label(&id(4).to_string());
    for absent in ["Original message", "Launch", "Stop", "Acknowledge", "Send"] {
        assert!(h.query_by_label(absent).is_none());
    }
    press(&mut h, "View result");
    deliver(&mut h, answer("first", 0, true));
    h.get_by_label("first");
    press(&mut h, "Next");
    deliver(&mut h, answer("next", 5, false));
    h.get_by_label("next");
    assert!(h.query_by_label("first").is_none());
    press(&mut h, "Previous");
    deliver(&mut h, answer("first", 0, true));
    press(&mut h, "Refresh");
    deliver(&mut h, json!({"location":null,"lost":"chat"}));
    h.get_by_label_contains("no longer has an open chat");
    assert!(h.query_by_label("first").is_none());
    press(&mut h, "Back to workers");
    deliver(&mut h, json!({"run":run(),"rows":[],"nextBefore":null}));
    h.get_by_label("No workers on this page.");
    h.state_mut().destination(
        "another".into(),
        Some(("Other".into(), "other".into(), None)),
    );
    h.run_steps(3);
    assert!(h.state().workers.is_none() && h.state().reply.is_none());
}
