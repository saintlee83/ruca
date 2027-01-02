use super::*;
use tokio::sync::oneshot;

fn fixture(operation: Uuid) -> (Connection, Arc<Control>, oneshot::Sender<Answer>) {
    let control = Arc::new(Control::default());
    let (tx, rx) = oneshot::channel();
    let pending = Pending {
        request: "start".to_owned(),
        operation,
        cancel: None,
        control: control.clone(),
        deadline: Instant::now() + Duration::from_secs(60),
        job: tokio::spawn(async move { rx.await.unwrap_or(Err(UNCONFIRMED)) }),
    };
    (
        Connection {
            pending: Some(pending),
            ..Connection::default()
        },
        control,
        tx,
    )
}

#[test]
fn operation_requires_a_canonical_non_nil_uuid() {
    let id = Uuid::new_v4();
    let mut params = json!({"operationId":id,"url":"source"});
    assert_eq!(operation(&mut params), Ok(id));
    assert_eq!(params, json!({"url":"source"}));
    for mut invalid in [
        params,
        json!({"operationId":Uuid::nil()}),
        json!({"operationId":id.simple().to_string()}),
        json!({"operationId":2}),
        json!([]),
    ] {
        assert_eq!(operation(&mut invalid), Err(INVALID));
    }
}

#[tokio::test]
async fn a_stop_is_scoped_to_the_connection_and_waits_for_cleanup() {
    let operation = Uuid::new_v4();
    let (mut left, first, ready) = fixture(operation);
    let (right, second, _other) = fixture(operation);
    assert_eq!(left.cancel("stop", Uuid::new_v4()), Err(DENIED));
    assert_eq!(left.cancel("start", operation), Err(INVALID));
    assert_eq!(left.cancel("stop", operation), Ok(None));
    assert_eq!(left.cancel("duplicate", operation), Err(BUSY));
    assert!(first.cancelled() && !first.seal() && !second.cancelled());
    assert!(
        tokio::time::timeout(Duration::from_millis(5), left.next())
            .await
            .is_err()
    );
    ready.send(Ok(json!({"cancelled":true}))).unwrap();
    assert_eq!(
        left.next().await,
        vec![
            ("start".to_owned(), Ok(json!({"cancelled":true}))),
            ("stop".to_owned(), Ok(outcome("cancelled")))
        ]
    );
    assert_eq!(
        left.cancel("late", operation),
        Ok(Some(outcome("finished")))
    );
    assert!(!second.cancelled());
    drop(right);
    assert!(second.cancelled());
}

#[tokio::test]
async fn cancellation_cannot_overwrite_a_publication_or_a_git_failure() {
    let id = Uuid::new_v4();
    for result in [
        Ok(json!({"repo":{"kind":"git"}})),
        Err(super::super::FAILED),
    ] {
        let (mut conn, control, ready) = fixture(id);
        assert!(control.seal());
        assert_eq!(conn.cancel("late", id), Ok(None));
        ready.send(result.clone()).unwrap();
        let replies = conn.next().await;
        assert_eq!(replies[0].1, result);
        assert_eq!(replies[1].1, Ok(outcome("finished")));
        assert!(!control.cancelled());
    }
}

#[tokio::test]
async fn a_timeout_never_claims_that_git_stopped() {
    let id = Uuid::new_v4();
    let (mut conn, control, _delayed) = fixture(id);
    conn.cancel("stop", id).unwrap();
    conn.pending.as_mut().unwrap().deadline = Instant::now();
    let replies = conn.next().await;
    assert!(control.cancelled());
    assert_eq!(replies[0].1, Err(UNCONFIRMED));
    assert_eq!(replies[1].1, Ok(outcome("unconfirmed")));
    assert_eq!(conn.cancel("again", id), Ok(Some(outcome("unconfirmed"))));
}
