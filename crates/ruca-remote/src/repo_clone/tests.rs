use super::*;

#[tokio::test]
async fn a_signal_registration_error_is_never_a_user_cancellation() {
    let connect = std::future::pending::<Result<Connection<tokio::io::DuplexStream>>>();
    let signal = std::future::ready(Err(std::io::Error::other("private diagnostic")));
    let error = exchange(connect, Uuid::new_v4(), json!({}), None, signal)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("No clone was requested"));
    assert!(!error.contains("private diagnostic"));
}

fn options() -> Options {
    Options {
        url: "https://example.invalid/tools.git".into(),
        destination: "/work".into(),
        folder_name: Some("tools".into()),
        operation_id: Some(Uuid::new_v4()),
    }
}

#[test]
fn only_an_approved_source_shape_and_destination_are_sent() {
    let q = options();
    let id = q.operation_id.unwrap();
    assert!(q.valid());
    assert_eq!(
        q.request(),
        (
            id,
            json!({"operationId":id,"url":"https://example.invalid/tools.git",
        "destination":"/work","folderName":"tools"})
        )
    );
    for source in [
        "http://example.invalid/team/tools",
        "ssh://git@example.invalid/tools",
        "https://login:password@example.invalid/tools",
        "https://example.invalid/f?token=test",
        "file:///tmp/private",
        "../outside",
        "ext::helper",
        "https://example.invalid/tools#fragment",
    ] {
        assert!(
            !Options {
                url: source.into(),
                ..options()
            }
            .valid()
        );
    }
    assert!(
        Options {
            url: r"C:\projects\tools".into(),
            ..options()
        }
        .valid()
    );
    assert!(
        !Options {
            folder_name: Some("../other".into()),
            ..options()
        }
        .valid()
    );
    assert!(
        !Options {
            operation_id: Some(Uuid::nil()),
            ..options()
        }
        .valid()
    );
}

fn frame(id: &str, result: Value) -> Value {
    json!({"id":id,"ok":true,"_meta":{"runtimeId":"runtime"},"result":result})
}

#[test]
fn clone_cancellation_requires_both_receipts_in_either_order() -> Result<()> {
    let start = frame("start", json!({"cancelled":true}));
    let stop = frame("stop", json!({"outcome":"cancelled","cancelled":true}));
    for pair in [[&start, &stop], [&stop, &start]] {
        let mut replies = Replies {
            stopping: true,
            ..Default::default()
        };
        for f in pair {
            replies.accept(f, "runtime", "start", "stop")?;
            assert!(replies.accept(f, "runtime", "start", "stop").is_err());
        }
        assert_eq!(replies.finish()?, Outcome::Cancelled);
    }
    let mut aborted = Replies {
        stopping: true,
        ..Default::default()
    };
    aborted.accept(&start, "runtime", "start", "stop")?;
    assert_eq!(aborted.finish()?, Outcome::Unconfirmed);
    let mut idle = Replies::default();
    assert!(idle.accept(&start, "runtime", "start", "stop").is_err());
    assert!(idle.accept(&stop, "runtime", "start", "stop").is_err());
    Ok(())
}

#[test]
fn unrelated_or_late_receipts_do_not_hide_a_completed_clone() -> Result<()> {
    let key = "abcdefgh12345678abcdefgh12345678";
    let start = frame(
        "start",
        json!({"repo":{"kind":"git","id":key,"extra":"private"}}),
    );
    let mut replies = Replies {
        stopping: true,
        ..Default::default()
    };
    assert!(replies.accept(&start, "other", "start", "stop").is_err());
    assert!(replies.accept(&start, "runtime", "other", "stop").is_err());
    let mut progress = start.clone();
    progress["streaming"] = true.into();
    assert!(
        replies
            .accept(&progress, "runtime", "start", "stop")
            .is_err()
    );
    replies.accept(&start, "runtime", "start", "stop")?;
    let mut stopped = frame("stop", json!({"cancelled":true,"outcome":"finished"}));
    assert!(
        replies
            .accept(&stopped, "runtime", "start", "stop")
            .is_err()
    );
    stopped["result"]["cancelled"] = false.into();
    replies.accept(&stopped, "runtime", "start", "stop")?;
    let result = replies.finish()?;
    assert_eq!(json!(result), json!({"status":"cloned","repoId":key}));
    let mut failed = Replies::default();
    failed.accept(
        &json!({"id":"start","ok":false,"_meta":{"runtimeId":"runtime"},
        "error":{"code":"clone_failed","message":"private host path"}}),
        "runtime",
        "start",
        "stop",
    )?;
    assert_eq!(failed.finish().unwrap_err().to_string(), FAILED);
    Ok(())
}

#[test]
fn clone_review_accepts_only_a_complete_status_from_the_same_runtime() {
    let mut reply = json!({"_meta":{"runtimeId":"host"},"ok":true,
        "result":{"runtimeId":"host","deviceScope":"runtime",
        "capabilities":[CAPABILITY,ruca_transport::catalog::APPROVED_REPO_CLONE]}});
    assert_eq!(approved_runtime(&reply).unwrap(), "host");
    for field in [Value::Null, json!(true), json!(false)] {
        let mut streaming = reply.clone();
        streaming["streaming"] = field;
        assert!(approved_runtime(&streaming).is_err());
    }
    reply["result"]["runtimeId"] = json!("other");
    assert!(approved_runtime(&reply).is_err());
}
