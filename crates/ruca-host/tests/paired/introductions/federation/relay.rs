use super::*;
use ruca_sessions::chat::mailbox::Command as Mail;

fn transfer(f: &Fixture, session: &str, action: &str, fields: &[&str]) -> Result<Value> {
    let run = f.run.to_string();
    let mut args = vec!["--run", &run, "--session", session];
    args.extend_from_slice(fields);
    call(&f.home, action, f.task, &args)
}

fn question(f: &Fixture, text: &str) -> Result<String> {
    let request = Mail::Ask {
        from: format!("dispatch:{}", f.task),
        to: None,
        question: Some(text.into()),
        resume: None,
        request_id: Some(Uuid::new_v4()),
        options: Some("yes,no".into()),
        wait: false,
        timeout_ms: None,
    };
    let value = f.chats.run_mail(&f.root, f.run, &request)?;
    assert_eq!(value["pending"], true);
    Ok(value["messageId"].as_str().unwrap().to_owned())
}

fn resume(f: &Fixture, id: &str) -> Result<Value> {
    let request = Mail::Ask {
        from: format!("dispatch:{}", f.task),
        to: None,
        question: None,
        resume: Some(id.parse()?),
        request_id: None,
        options: None,
        wait: false,
        timeout_ms: None,
    };
    Ok(f.chats.run_mail(&f.root, f.run, &request)?)
}

#[test]
fn ordered_receipts_survive_restarts_without_launching_the_answer() -> Result<()> {
    let mut f = Fixture::new()?;
    f.serve(Permissions::Replies)?;
    let started = f.start(&uuid())?;
    let session = started["sessionId"].as_str().unwrap();
    f.began()?;
    let a = question(&f, "Which release?")?;
    let b = question(&f, "어떤 환경인가요?")?;
    let page = transfer(&f, session, "pull", &["--limit", "1"])?;
    f.metadata(&page);
    assert_eq!(page["items"][0]["messageId"], a);
    assert_eq!(page["items"][0]["sequence"], 1);
    assert_eq!(page["hasMore"], true);
    assert_eq!(page["stored"], 1);
    assert!(transfer(&f, session, "ack", &["--through-sequence", "2"]).is_err());
    let again = transfer(
        &f,
        session,
        "pull",
        &["--limit", "1", "--replay-unacknowledged"],
    )?;
    assert_eq!(again["items"], page["items"]);
    assert_eq!(again["stored"], 0);
    for _ in 0..2 {
        let ack = transfer(&f, session, "ack", &["--through-sequence", "1"])?;
        assert_eq!(ack["messageId"], a);
        assert_eq!(ack["acknowledgedThrough"], 1);
    }
    f.home.restart()?;
    f.serve(Permissions::Replies)?;
    let more = transfer(&f, session, "pull", &["--replay-unacknowledged"])?;
    assert_eq!(more["items"].as_array().unwrap().len(), 1);
    assert_eq!(more["items"][0]["messageId"], b);
    assert_eq!(more["items"][0]["sequence"], 2);
    let request = uuid();
    let body = "Plain text only.\n/start ; touch should-never-be-created 🙂";
    let receipt = transfer(
        &f,
        session,
        "import",
        &["--question", &a, "--request-id", &request, "--body", body],
    )?;
    assert_eq!(receipt["imported"], 1);
    assert_eq!(receipt["acknowledgedThrough"], 1);
    assert!(!receipt.to_string().contains(body));
    assert_eq!(resume(&f, &a)?["answer"], body);
    assert_eq!(resume(&f, &b)?["pending"], true);
    assert!(
        transfer(
            &f,
            session,
            "import",
            &[
                "--question",
                &a,
                "--request-id",
                &request,
                "--body",
                "changed"
            ]
        )
        .is_err()
    );
    f.home.restart()?;
    f.serve(Permissions::Replies)?;
    let retry = transfer(
        &f,
        session,
        "import",
        &["--question", &a, "--request-id", &request],
    )?;
    assert_eq!(retry["imported"], 0);
    assert_eq!(retry["messageId"], request);
    transfer(&f, session, "ack", &["--through-sequence", "2"])?;
    assert_eq!(
        transfer(&f, session, "pull", &["--replay-unacknowledged"])?["items"],
        json!([])
    );
    assert_eq!(
        transfer(&f, session, "pull", &["--after-sequence", "0"])?["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    f.complete()?;
    rejected(f.op("read-output"));
    rejected(f.op("release"));
    assert!(!f.root.join("should-never-be-created").exists());
    f.once()
}

#[test]
fn relay_grants_are_separate_and_scoped_to_the_original_home_and_session() -> Result<()> {
    let mut f = Fixture::new()?;
    f.serve(Permissions::Full)?;
    let started = f.start(&uuid())?;
    let session = started["sessionId"].as_str().unwrap();
    f.began()?;
    let id = question(&f, "May I continue?")?;
    assert!(transfer(&f, session, "pull", &[]).is_err());
    f.serve(Permissions::Questions)?;
    let alien = Peer::new()?;
    alien.save("away", &f.away)?;
    f.away.save("other", &alien)?;
    rejected(call(
        &alien,
        "pull",
        f.task,
        &["--run", &f.run.to_string(), "--session", session],
    ));
    rejected(transfer(&f, &uuid(), "pull", &[]));
    rejected(call(
        &f.home,
        "pull",
        f.task,
        &["--run", &uuid(), "--session", session],
    ));
    transfer(&f, session, "pull", &[])?;
    let request = uuid();
    rejected(transfer(
        &f,
        session,
        "import",
        &["--question", &id, "--request-id", &request, "--body", "yes"],
    ));
    assert_eq!(resume(&f, &id)?["pending"], true);
    f.serve(Permissions::Replies)?;
    let accepted = transfer(
        &f,
        session,
        "import",
        &["--question", &id, "--request-id", &request],
    )?;
    assert_eq!(accepted["imported"], 1);
    assert_eq!(resume(&f, &id)?["answerMessageId"], request);
    Store::new(f.away.home.path().to_owned()).remove_environment("home")?;
    rejected(transfer(&f, session, "pull", &[]));
    rejected(transfer(&f, session, "ack", &["--through-sequence", "1"]));
    rejected(transfer(
        &f,
        session,
        "import",
        &["--question", &id, "--request-id", &request],
    ));
    f.once()
}

#[test]
fn a_local_answer_survives_a_conflict_and_large_questions_fit_the_wire() -> Result<()> {
    let mut f = Fixture::new()?;
    f.serve(Permissions::Replies)?;
    let started = f.start(&uuid())?;
    let session = started["sessionId"].as_str().unwrap();
    f.began()?;
    let text = "\u{1}".repeat(8192);
    let first = question(&f, &text)?;
    let second = question(&f, &text)?;
    let page = transfer(&f, session, "pull", &[])?;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["body"], text);
    assert_eq!(page["hasMore"], true);
    transfer(&f, session, "pull", &["--after-sequence", "1"])?;
    let answer = Mail::Reply {
        id: first.parse()?,
        from: None,
        body: "Already decided locally".into(),
    };
    f.chats.run_mail(&f.root, f.run, &answer)?;
    refused(
        transfer(
            &f,
            session,
            "import",
            &[
                "--question",
                &first,
                "--request-id",
                &uuid(),
                "--body",
                "different",
            ],
        ),
        "already has an answer",
    );
    assert_eq!(resume(&f, &first)?["answer"], "Already decided locally");
    let file = f.home.home.path().join("reply.txt");
    fs::write(&file, &text)?;
    let done = transfer(
        &f,
        session,
        "import",
        &[
            "--question",
            &second,
            "--request-id",
            &uuid(),
            "--body-file",
            file.to_str().unwrap(),
        ],
    )?;
    assert_eq!(done["acknowledgedThrough"], 1);
    assert_eq!(resume(&f, &second)?["answer"], text);
    f.once()
}
