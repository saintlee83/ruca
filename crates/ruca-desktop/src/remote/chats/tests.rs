use super::*;
use crate::remote::{
    Pending,
    tests::{Window, press, remote_window},
};
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use tokio::sync::oneshot;

fn row() -> Value {
    json!({"sessionId":Uuid::from_u128(7),"worktreeId":"worktree-0123456789abcdef0123456789abcdef",
        "createdMs":5,"title":"Review the brief","provider":"claude",
        "latest":{"turn":3,"state":"completed"}})
}

fn details() -> Value {
    let mut data = row();
    data["turns"] = json!([{"turn":3,"state":"completed","finishedMs":18,"version":"a".repeat(64),"prompt":true,"answer":true}]);
    data["owner"] = json!("native");
    data["phase"] = json!("idle");
    data["afterTurn"] = json!(0);
    data["more"] = json!(false);
    data["mcpStatus"] = json!(true);
    data
}

fn answer(offset: usize, text: &str, more: bool) -> Value {
    let mut data = row();
    data["turn"] = json!(3);
    data["state"] = json!("completed");
    data["part"] = json!("answer");
    data["version"] = json!("a".repeat(64));
    data["contentVersion"] = json!("c".repeat(64));
    data["page"] = json!({"text":text,"offset":offset,"more":more,"next":offset+text.len()});
    data
}

fn reply(data: Value) -> Value {
    json!({"ok":true,"_meta":{"runtimeId":"selected"},"result":data})
}
fn view(request: &Request, data: Value) -> Result<View> {
    request.decode(
        &reply(data),
        [4; 32],
        (Instant::now(), SystemTime::now()),
        None,
    )
}
fn chat() -> (Request, Identity) {
    let mut request = Request::list();
    let opened = view(&request, json!({"chats":[row()]})).unwrap();
    let Body::List(mut rows) = opened.body else {
        panic!()
    };
    let id = rows.remove(0).chat;
    request.host = Some(opened.host);
    request.page = Page::Chat(id.clone());
    (request, id)
}

#[test]
fn stale_turns_foreign_hosts_and_duplicate_rows_never_open() {
    assert!(view(&Request::list(), json!({"chats":[row(),row()]})).is_err());
    let (request, _) = chat();
    let checked = (Instant::now(), SystemTime::now());
    assert!(
        request
            .decode(&reply(details()), [9; 32], checked, None)
            .is_err()
    );
    let mut foreign = reply(details());
    foreign["_meta"]["runtimeId"] = json!("other");
    assert!(request.decode(&foreign, [4; 32], checked, None).is_err());
    for (field, bad) in [
        ("provider", json!("codex")),
        ("worktreeId", json!("/home/project")),
        ("sessionId", json!(Uuid::from_u128(1))),
        ("owner", json!("other")),
        ("createdMs", json!(6)),
        ("phase", json!("busy")),
        ("afterTurn", json!(3)),
        ("title", json!("🙂".repeat(49))),
        ("latest", Value::Null),
    ] {
        let mut data = details();
        data[field] = bad;
        assert!(view(&request, data).is_err(), "{field}");
    }
    let mut active = details();
    active["turns"][0]["state"] = json!("running");
    active["latest"]["state"] = json!("running");
    assert!(view(&request, active.clone()).is_err());
    active["turns"][0]["version"] = Value::Null;
    active["turns"][0]["prompt"] = json!(false);
    active["turns"][0]["answer"] = json!(false);
    assert!(view(&request, active).is_ok());
    assert!(
        request
            .decode(&reply(details()), [4; 32], checked, Some((3, "Failed", 18)))
            .is_err()
    );
    assert!(
        request
            .decode(
                &reply(details()),
                [4; 32],
                checked,
                Some((3, "Completed", 17))
            )
            .is_err()
    );
    assert!(
        request
            .decode(
                &reply(details()),
                [4; 32],
                checked,
                Some((3, "Completed", 18))
            )
            .is_ok()
    );
}

#[test]
fn a_page_binds_the_chat_turn_part_version_and_byte_offset() {
    let (mut request, chat) = chat();
    request.page = Page::Message(Message {
        chat,
        turn: 3,
        state: "Completed",
        part: Part::Answer,
        version: "a".repeat(64),
        content_version: Some("c".repeat(64)),
        offsets: vec![4094],
    });
    let data = answer(4094, "한글🙂", false);
    let Body::Text(body) = view(&request, data.clone()).unwrap().body else {
        panic!()
    };
    assert_eq!(body.text, "한글🙂");
    assert_eq!(body.end, 4104);
    for (field, bad) in [
        ("part", json!("prompt")),
        ("turn", json!(4)),
        ("version", json!("b".repeat(64))),
        ("contentVersion", json!("b".repeat(64))),
        ("contentVersion", Value::Null),
        ("state", json!("running")),
        ("state", json!("failed")),
    ] {
        let mut different = data.clone();
        different[field] = bad;
        assert!(view(&request, different).is_err());
    }
    for (field, bad) in [
        ("offset", json!(0)),
        ("next", json!(4096)),
        ("more", json!(true)),
        ("text", json!("x".repeat(4097))),
    ] {
        let mut different = data.clone();
        different["page"][field] = bad;
        assert!(view(&request, different).is_err());
    }
}

#[test]
fn watched_cancellations_cannot_claim_an_unexplained_interruption() {
    let (request, _) = chat();
    let mut data = details();
    let done = Some((3, "Cancelled", 18));
    let check = |data| {
        request.decode(
            &reply(data),
            [4; 32],
            (Instant::now(), SystemTime::now()),
            done,
        )
    };
    data["latest"]["state"] = json!("interrupted");
    data["turns"][0]["state"] = json!("interrupted");
    assert!(check(data.clone()).is_err());
    data["latest"]["state"] = json!("canceled");
    data["turns"][0]["state"] = json!("canceled");
    let Body::Chat(chat) = check(data).unwrap().body else {
        panic!()
    };
    assert_eq!(chat.summary.latest, chat.completed);
    assert_eq!(chat.turns[0].state, "Cancelled");
}

#[test]
fn previous_and_refresh_keep_the_displayed_content_version_and_exact_whitespace() {
    let mut h = remote_window();
    h.state_mut().host_key = Some("key".into());
    h.state_mut().chats = Some(Reader::new(&Request::list()));
    deliver(&mut h, json!({"chats":[row()]}));
    press(&mut h, "View turns");
    deliver(&mut h, details());
    press(&mut h, "Read answer");
    let first = "x".repeat(4095);
    deliver(&mut h, answer(0, &first, true));
    press(&mut h, "Next");
    let end = "    한글\n\tcode\n ";
    deliver(&mut h, answer(4095, end, false));
    let Some(Ok(Display::Chats(viewed))) = &h.state().reply else {
        panic!()
    };
    let Body::Text(page) = &viewed.body else {
        panic!()
    };
    assert_eq!(page.text, end);
    press(&mut h, "Previous");
    for _ in 0..2 {
        let request = &h.state().chats.as_ref().unwrap().request;
        let Page::Message(message) = &request.page else {
            panic!()
        };
        assert!(message.offsets.is_empty());
        assert_eq!(message.content_version, Some("c".repeat(64)));
        let mut different = answer(0, &first, true);
        different["contentVersion"] = json!("d".repeat(64));
        assert!(view(request, different).is_err());
        deliver(&mut h, answer(0, &first, true));
        press(&mut h, "Refresh");
    }
}

fn deliver(h: &mut Window, data: Value) {
    let req = h.state().chats.as_ref().unwrap().request.clone();
    let result = view(&req, data).unwrap();
    let (tx, receiver) = oneshot::channel();
    h.state_mut().pending = Some(Pending {
        receiver,
        submitted: None,
    });
    assert!(
        tx.send(Ok(("key".into(), Display::Chats(Box::new(result)))))
            .is_ok()
    );
    h.run_steps(4);
}

#[test]
fn a_small_window_opens_only_the_selected_part_and_drops_it_on_expiry_or_host_switch() {
    let mut h = remote_window();
    h.set_size(egui::vec2(390., 350.));
    h.state_mut().host_key = Some("key".into());
    h.state_mut().chats = Some(Reader::new(&Request::list()));
    let mut summary = row();
    summary["lastAssistantMessage"] = json!("not requested");
    deliver(&mut h, json!({"chats":[summary]}));
    h.get_by_label("Review the brief");
    assert!(h.query_by_label_contains("not requested").is_none());
    press(&mut h, "View turns");
    deliver(&mut h, details());
    for absent in ["Send", "Cancel turn", "Approve", "Start agent"] {
        assert!(h.query_by_label(absent).is_none());
    }
    press(&mut h, "MCP report…");
    let mut servers = row();
    servers["latest"] = json!({"turn":4,"state":"running"});
    servers["status"] = json!("ok");
    servers["runtimeChecked"] = json!(false);
    servers["reported"] = json!(true);
    servers["servers"] =
        json!([{"name":"private-name","status":"unreported","used":true,"error":"private-error"}]);
    deliver(&mut h, servers);
    h.get_by_label("Latest turn 4 · Running");
    h.get_by_label_contains("Used · connection unreported");
    assert!(h.query_by_label_contains("private-").is_none());
    press(&mut h, "Back to turns");
    deliver(&mut h, details());
    press(&mut h, "Read answer");
    deliver(&mut h, answer(0, "선택한 답변", false));
    h.get_by_label("선택한 답변");
    let Some(Ok(Display::Chats(view))) = &mut h.state_mut().reply else {
        panic!()
    };
    view.checked.1 -= Duration::from_secs(65);
    h.run_steps(4);
    assert!(h.query_by_label("선택한 답변").is_none());
    h.get_by_label_contains("snapshot expired");
    press(&mut h, "Back to turns");
    deliver(&mut h, details());
    press(&mut h, "Watch next completion");
    let (tx, receiver) = oneshot::channel();
    h.state_mut().pending = Some(Pending {
        receiver,
        submitted: None,
    });
    h.run_steps(4);
    press(&mut h, "Cancel request");
    assert!(tx.is_closed());
    h.state_mut().destination(
        "new".into(),
        Some(("Saved".into(), "different".into(), None)),
    );
    h.run_steps(4);
    assert!(h.state().chats.is_none());
    assert!(h.query_by_label_contains("Review the brief").is_none());
}

fn codex(mut v: Value) -> Value {
    v["provider"] = json!("codex");
    v
}

fn card(item: &str) -> Value {
    let mut data = codex(row());
    data["card"] = json!({"sessionId":Uuid::from_u128(7),"itemId":item,"turn":2,
        "questions":[{"title":"Should we add a summary?","options":["Add a summary","Keep the text"]}]});
    data
}

#[test]
fn a_skip_needs_the_displayed_card_and_refresh_never_repeats_the_write() {
    let mut h = remote_window();
    h.set_size(egui::vec2(390., 355.));
    h.state_mut().host_key = Some("key".into());
    h.state_mut().chats = Some(Reader::new(&Request::list()));
    deliver(&mut h, json!({"chats":[codex(row())]}));
    press(&mut h, "View turns");
    let mut info = codex(details());
    deliver(&mut h, info.clone());
    assert!(h.query_by_label("Async questions…").is_none());
    press(&mut h, "Refresh");
    info["canSkipAsyncQuestions"] = json!(true);
    deliver(&mut h, info);
    press(&mut h, "Async questions…");
    let first = "a".repeat(64);
    let next = "b".repeat(64);
    deliver(&mut h, card(&first));
    h.get_by_label("Should we add a summary?");
    h.get_by_label("1. Add a summary");
    assert!(h.query_by_label("Confirm skip").is_none());
    press(&mut h, "Skip this card…");
    h.get_by_label_contains("Skip through this card in turn 2?");
    press(&mut h, "Keep questions");
    assert!(h.query_by_label("Confirm skip").is_none());
    press(&mut h, "Skip this card…");
    press(&mut h, "Refresh");
    deliver(&mut h, card(&next));
    assert!(h.query_by_label("Confirm skip").is_none());
    assert!(h.query_by_label_contains(&first).is_none());
    press(&mut h, "Skip this card…");
    press(&mut h, "Confirm skip");
    assert!(
        matches!(&h.state().chats.as_ref().unwrap().request.page,Page::Skip(_,id) if id==&next)
    );
    let (tx, receiver) = oneshot::channel();
    h.state_mut().pending = Some(Pending {
        receiver,
        submitted: None,
    });
    h.run_steps(4);
    press(&mut h, "Stop waiting");
    assert!(tx.is_closed());
    h.get_by_label_contains("may have saved this skip");
    press(&mut h, "Refresh");
    assert!(matches!(
        h.state().chats.as_ref().unwrap().request.page,
        Page::Questions(_)
    ));
    let mut none = codex(row());
    none["card"] = Value::Null;
    deliver(&mut h, none);
    h.get_by_label("No async question is waiting in this chat.");
    assert!(h.query_by_label("Confirm skip").is_none());
}

#[test]
fn a_card_cannot_cross_sessions_or_carry_unbounded_option_labels() {
    let (mut request, mut chat) = chat();
    chat.provider = "Codex";
    request.page = Page::Questions(chat.clone());
    let item = "a".repeat(64);
    assert!(view(&request, card(&item)).is_ok());
    for (key, value) in [
        ("turn", json!(0)),
        ("sessionId", json!(Uuid::from_u128(8))),
        ("itemId", json!("another")),
        ("questions", json!([])),
        (
            "questions",
            json!([{"title":"Test","options":["한".repeat(342)]}]),
        ),
        (
            "questions",
            json!(vec![json!({"title":"x".repeat(4096),"options":[]}); 9]),
        ),
    ] {
        let mut data = card(&item);
        data["card"][key] = value;
        assert!(view(&request, data).is_err(), "{key}");
    }
    request.page = Page::Skip(chat, item);
    assert!(view(&request, json!({"ok":true})).is_ok());
    assert!(view(&request, json!({"ok":false})).is_err());
    assert!(view(&request, json!({"ok":true,"answer":"unreviewed"})).is_err());
}
