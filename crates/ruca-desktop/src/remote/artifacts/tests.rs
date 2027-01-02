use super::*;
use crate::remote::{Remote, inspect::Answer};
use base64::{Engine, engine::general_purpose::STANDARD};
use egui_kittest::kittest::Queryable;
use ruca_remote::{ArtifactQuery, Report, RuntimeRequest};
use ruca_sessions::Uuid;
use serde_json::{Value, json};
use std::future::ready;
use tokio::sync::oneshot;

const ROOT: &str = "/work/selected";
const RUNTIME: &str = "original-runtime";

fn first() -> Request {
    Request::first(ROOT, RUNTIME)
}

fn response(value: Value) -> Value {
    json!({"ok":true, "_meta":{"runtimeId":RUNTIME}, "result":value})
}

fn publication(id: u128, size: usize) -> Value {
    json!({
        "fileName":"summary.html","slug":Uuid::from_u128(id), "revision":3,
        "contentType":"text/html","byteSize":size,"title":format!("Report {id}"),
        "createdAt":"2026-10-01T00:00:00Z","updatedAt":"2026-10-02T00:00:00Z"
    })
}

fn run(
    request: Request,
    mut reply: impl FnMut(ArtifactQuery) -> Value,
) -> Result<View, &'static str> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(fetch(request, |request| {
        let RuntimeRequest::Artifact {
            worktree,
            operation,
        } = request
        else {
            panic!("unexpected operation")
        };
        assert_eq!(worktree, ROOT);
        ready(Ok(reply(operation)))
    }))
    .map(|(view, _)| view)
}

fn open(item: &Value) -> Request {
    let list = run(first(), |query| {
        assert!(matches!(
            query,
            ArtifactQuery::List {
                cursor: None,
                limit: 8
            }
        ));
        response(json!({"page":{"artifacts":[item],"nextCursor":null}}))
    })
    .unwrap();
    let View::List(mut page) = list else {
        panic!("expected a list")
    };
    Request {
        mode: Mode::Open(Box::new(page.rows.pop().unwrap())),
        ..first()
    }
}

fn reply_for(op: ArtifactQuery, item: &Value, data: &[u8]) -> Value {
    match op {
        ArtifactQuery::Show { slug } => {
            assert_eq!(item["slug"], slug);
            response(json!({"artifact":item}))
        }
        ArtifactQuery::Read {
            slug,
            revision,
            offset,
            length,
        } => {
            assert_eq!(item["slug"], slug);
            assert_eq!(item["revision"], revision);
            assert!(length > 0 && length <= ruca_artifacts::MAX_CHUNK);
            let end = offset as usize + length as usize;
            response(json!({"chunk":{
                "slug":slug,"revision":revision,"offset":offset,"byteSize":data.len(),
                "nextOffset":(end < data.len()).then_some(end),
                "dataBase64":STANDARD.encode(&data[offset as usize..end])
            }}))
        }
        _ => panic!("only read operations are permitted"),
    }
}

#[test]
fn a_revision_is_checked_before_and_after_split_utf8_chunks() {
    let text = format!(
        "{}한글🙂",
        "a".repeat(ruca_artifacts::MAX_CHUNK as usize - 1)
    );
    let item = publication(1, text.len());
    let mut reads = vec![];
    let result = run(open(&item), |op| {
        reads.push(match &op {
            ArtifactQuery::Read { offset, .. } => Some(*offset),
            _ => None,
        });
        reply_for(op, &item, text.as_bytes())
    })
    .unwrap();
    assert_eq!(reads, [None, Some(0), Some(65536), None]);
    let View::Document(document) = result else {
        panic!("expected document")
    };
    assert_eq!(document.pages.concat(), text);
    assert!(document.pages.iter().all(|s| s.len() <= 4096));
    assert!(!document.clipped);
}

#[test]
fn a_changed_or_withdrawn_document_never_publishes_partial_text() {
    let item = publication(1, 4);
    for (field, wrong) in [
        ("slug", json!(Uuid::new_v4())),
        ("revision", json!(4)),
        ("offset", json!(1)),
        ("byteSize", json!(5)),
        ("nextOffset", json!(4)),
        ("dataBase64", json!("!!!!")),
        ("dataBase64", json!(STANDARD.encode(b"bad"))),
    ] {
        assert!(
            run(open(&item), |op| {
                let mut reply = reply_for(op, &item, b"safe");
                if let Some(chunk) = reply["result"].get_mut("chunk") {
                    chunk[field] = wrong.clone();
                }
                reply
            })
            .is_err(),
            "{field}"
        );
    }
    for bytes in [b"nul\0", b"\xffbad"] {
        assert!(run(open(&item), |op| reply_for(op, &item, bytes)).is_err());
    }
    for phase in [0, 1, 2] {
        for field in ["revision", "host", "denied"] {
            let mut index = 0;
            let result = run(open(&item), |op| {
                let mut reply = reply_for(op, &item, b"safe");
                if index == phase {
                    match field {
                        "host" => reply["_meta"]["runtimeId"] = json!("replacement"),
                        "denied" => {
                            reply = json!({"ok":false,"error":{"code":"permission_denied","message":"private details"}})
                        }
                        _ => {
                            let body = if index == 1 { "chunk" } else { "artifact" };
                            reply["result"][body]["revision"] = json!(4);
                        }
                    }
                }
                index += 1;
                reply
            });
            assert!(result.is_err_and(|e| !e.contains("private details")));
            assert_eq!(index, phase + 1);
        }
    }
    let large = publication(1, PREVIEW_LIMIT + 1);
    assert!(run(open(&large), |_| panic!("oversized data read")).is_err());
}

#[test]
fn list_rejects_bad_metadata_pagination_and_other_hosts() {
    let valid = publication(1, 3);
    for (key, value) in [
        ("fileName", json!("../other")),
        ("fileName", json!("bad\nfile")),
        ("revision", json!(0)),
        ("byteSize", json!(0)),
        ("contentType", json!("image/svg+xml")),
        ("slug", json!("bad")),
        ("title", json!("x".repeat(513))),
        ("openUrl", json!("external")),
    ] {
        let mut bad = valid.clone();
        bad[key] = value;
        assert!(
            run(first(), |_| response(
                json!({"page":{"artifacts":[bad],"nextCursor":null}})
            ))
            .is_err()
        );
    }
    for page in [
        json!({"artifacts":[valid,valid],"nextCursor":null}),
        json!({"artifacts":[publication(2, 3),valid],"nextCursor":null}),
        json!({"artifacts":vec![valid.clone();9],"nextCursor":null}),
        json!({"artifacts":[],"nextCursor":"unexpected"}),
        json!({"artifacts":[valid]}),
    ] {
        assert!(run(first(), |_| response(json!({"page":page}))).is_err());
    }
    let mut bad = response(json!({"page":{"artifacts":[valid],"nextCursor":null}}));
    bad["_meta"]["runtimeId"] = json!("changed");
    assert!(run(first(), |_| bad.clone()).is_err());
}

type Window = egui_kittest::Harness<'static, Remote>;

fn press(h: &mut Window, label: &str) {
    h.get_by_label(label).click_accesskit();
    h.run_steps(4);
}

fn pending() -> (oneshot::Sender<Answer>, Pending) {
    let (tx, receiver) = oneshot::channel();
    (
        tx,
        Pending {
            receiver,
            submitted: None,
        },
    )
}

fn deliver(h: &mut Window, view: View) {
    let (tx, wait) = pending();
    h.state_mut().pending = Some(wait);
    assert!(
        tx.send(Ok((
            "pinned".into(),
            Display::Artifacts(Box::new(view), Checked::now())
        )))
        .is_ok()
    );
    h.run_steps(5);
}

fn window() -> Window {
    // No access-link file. Inject only the responses produced by the
    // in-memory fixture, without starting a transport.
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(390., 340.))
        .build_state(
            |ctx, remote: &mut Remote| remote.show(ctx),
            Remote {
                open: true,
                host_key: Some("pinned".into()),
                reply: Some(Ok(Display::Catalog(
                    Query::Worktrees,
                    Report::Rows {
                        title: "Worktrees",
                        rows: vec![("Example".into(), "main".into(), ROOT.into())],
                        total: 1,
                        partial: false,
                    },
                    Some(RUNTIME.into()),
                ))),
                ..Remote::default()
            },
        );
    h.run_steps(5);
    press(&mut h, "Actions…");
    press(&mut h, "Artifacts…");
    assert_eq!(
        h.state().artifacts.as_ref().unwrap().location.worktree,
        ROOT
    );
    h
}

#[test]
fn the_compact_reader_pages_without_reusing_a_different_hosts_content() {
    let mut h = window();
    let rows = (1..=8).map(|i| publication(i, 4)).collect::<Vec<_>>();
    let next = rows[7]["slug"].as_str().unwrap();
    deliver(
        &mut h,
        run(first(), |_| {
            response(json!({"page":{"artifacts":rows,"nextCursor":next}}))
        })
        .unwrap(),
    );
    h.get_by_label("Page 1");
    press(&mut h, "Next");
    let location = h.state().artifacts.as_ref().unwrap().location.clone();
    assert_eq!(location.cursors, [next]);
    let request = Request {
        location,
        mode: Mode::List,
    };
    let text = "<script>never()</script><img src='https://external.invalid'><a href='https://secret.invalid'>Read me</a>";
    let item = publication(9, text.len());
    let page = run(request, |op| {
        assert!(matches!(op,ArtifactQuery::List{cursor:Some(c),..} if c==next));
        response(json!({"page":{"artifacts":[item],"nextCursor":null}}))
    })
    .unwrap();
    deliver(&mut h, page);
    h.get_by_label("Page 2");
    h.get_by_label("Report 9");
    press(&mut h, "Preview");
    deliver(
        &mut h,
        run(open(&item), |op| reply_for(op, &item, text.as_bytes())).unwrap(),
    );
    h.get_by_label("Read me");
    assert!(h.query_by_label_contains("never()").is_none());
    assert!(h.query_by_label_contains(".invalid").is_none());
    assert!(h.output().platform_output.commands.is_empty());
    press(&mut h, "Back to artifacts");
    assert_eq!(
        h.state().artifacts.as_ref().unwrap().location.cursors,
        [next]
    );
    assert!(h.query_by_label("Read me").is_none());
    let (tx, wait) = pending();
    h.state_mut().pending = Some(wait);
    h.state_mut().destination(
        "replacement".into(),
        Some((
            "Other host".into(),
            "different".into(),
            Some("alias".into()),
        )),
    );
    h.run_steps(4);
    assert!(tx.is_closed());
    assert!(h.state().artifacts.is_none());
    assert!(h.query_by_label("Report 9").is_none());
    h.get_by_label_contains("Other host · SSH");
}

#[test]
fn markdown_is_plain_paged_text_and_a_revision_check_fetches_no_body() {
    let mut h = window();
    let markdown = format!(
        "{}\n\n[Last page](https://external.invalid)",
        "x".repeat(4096)
    );
    let mut item = publication(1, markdown.len());
    item["contentType"] = json!("text/markdown");
    let request = open(&item);
    let view = run(request, |op| reply_for(op, &item, markdown.as_bytes())).unwrap();
    deliver(&mut h, view);
    h.get_by_label("Page 1 of 2");
    press(&mut h, "Next");
    h.get_by_label("Page 2 of 2");
    h.get_by_label_contains("Last page");
    assert!(h.query_by_label_contains("external.invalid").is_none());
    press(&mut h, "Previous");
    h.get_by_label("Page 1 of 2");
    let Mode::Open(selected) = open(&item).mode else {
        panic!("expected preview")
    };
    let request = Request {
        mode: Mode::Check(selected),
        ..first()
    };
    let mut count = 0;
    let verified = run(request, |op| {
        count += 1;
        assert!(matches!(op, ArtifactQuery::Show { .. }));
        reply_for(op, &item, b"")
    })
    .unwrap();
    assert_eq!(count, 1);
    assert!(matches!(verified, View::Current));
}

#[test]
fn the_final_check_includes_time_spent_waiting_for_its_reply() {
    use std::cell::Cell;

    let item = publication(1, 4);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let start = Checked::now();
    let body_time = Duration::from_secs(8);
    let fetch = |delay: Duration| {
        let clock = Cell::new(start);
        let mut step = 0;
        rt.block_on(read::fetch_at(
            open(&item),
            |request| {
                let RuntimeRequest::Artifact { operation, .. } = request else {
                    panic!("unexpected operation")
                };
                step += 1;
                let mut now = clock.get();
                // The body takes time. Only the last show renews permission,
                // and the clock can advance during that request as well.
                match step {
                    2 => now.wall += body_time,
                    3 => now.wall += delay,
                    _ => (),
                }
                clock.set(now);
                ready(Ok(reply_for(operation, &item, b"body")))
            },
            || clock.get(),
        ))
    };
    let (view, checked) = fetch(RECHECK).unwrap();
    assert!(matches!(view, View::Document(_)));
    assert_eq!(checked.wall, start.wall + body_time);
    let resumed = Checked {
        wall: checked.wall + RECHECK,
        ..checked
    };
    assert_eq!(checked.age(resumed), Ok(RECHECK));
    assert!(matches!(fetch(EXPIRE), Err(EXPIRED)));
}

#[test]
fn sleep_or_a_reversed_clock_hides_the_document_before_a_queued_recheck() {
    let item = publication(1, 4);
    for reversed in [false, true] {
        let mut h = window();
        deliver(
            &mut h,
            run(open(&item), |op| reply_for(op, &item, b"body")).unwrap(),
        );
        h.get_by_label("body");
        let (tx, wait) = pending();
        let app = h.state_mut();
        app.file = Some("unused".into());
        let reader = app.artifacts.as_mut().unwrap();
        reader.checking = Some(wait);
        // Leave monotonic time unchanged, as on a sleeping laptop.
        if reversed {
            reader.verified.wall += Duration::from_secs(3600);
        } else {
            reader.verified.wall -= EXPIRE;
        }
        assert!(
            tx.send(Ok((
                "pinned".into(),
                Display::Artifacts(Box::new(View::Current), Checked::now())
            )))
            .is_ok()
        );
        h.run_steps(4);
        h.get_by_label(EXPIRED);
        assert!(h.query_by_label("body").is_none());
        assert!(h.state().artifacts.as_ref().unwrap().checking.is_none());
    }
}

#[test]
fn a_delayed_success_cannot_restore_an_expired_preview() {
    let mut h = window();
    let item = publication(1, 4);
    let view = run(open(&item), |op| reply_for(op, &item, b"body")).unwrap();
    let (tx, wait) = pending();
    h.state_mut().file = Some("unused".into());
    h.state_mut().pending = Some(wait);
    let mut expired = Checked::now();
    expired.monotonic -= EXPIRE;
    assert!(
        tx.send(Ok((
            "pinned".into(),
            Display::Artifacts(Box::new(view), expired)
        )))
        .is_ok()
    );
    h.run_steps(4);
    assert!(h.query_by_label("body").is_none());
    h.get_by_label_contains("permission check expired");
}

#[test]
fn revocation_clears_a_visible_preview_and_cancellation_ignores_late_data() {
    let mut h = window();
    let item = publication(1, 4);
    deliver(
        &mut h,
        run(open(&item), |op| reply_for(op, &item, b"body")).unwrap(),
    );
    h.get_by_label("body");
    let (tx, wait) = pending();
    h.state_mut().file = Some("unused".into());
    h.state_mut().artifacts.as_mut().unwrap().checking = Some(wait);
    assert!(tx.send(Err("Access withdrawn")).is_ok());
    h.run_steps(4);
    h.get_by_label("Access withdrawn");
    assert!(h.query_by_label("body").is_none());
    let (tx, wait) = pending();
    h.state_mut().reply = None;
    h.state_mut().pending = Some(wait);
    h.run_steps(3);
    press(&mut h, "Cancel request");
    assert!(tx.is_closed());
    h.get_by_label("Refresh list");
}
