use super::{bots::result, peer::Peer, run_worker::Worker, *};
use ruca_remote::{
    RuntimeRequest,
    run_mail::{self, Command as Mail},
};
use rusqlite::Connection;
use serde_json::json;
use uuid::Uuid;

const ASK: &str = "orchestration.ask";
const INBOX: &str = "orchestration.inbox";
const REPLY: &str = "orchestration.reply";
const CHECK: &str = "orchestration.check";

fn launch(
    profile: &Path,
    link: &Path,
    mobile: Option<&Path>,
    root: &Path,
    worker: &Worker,
    roles: &[&str],
) -> Result<Host> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for role in roles {
        cmd.arg(role).arg(root);
        if *role != "--share-runs" {
            cmd.arg(worker.run.to_string());
        }
        if *role == "--ask-run-mail" {
            cmd.arg(worker.task.to_string());
        }
    }
    start_command(cmd, profile, "127.0.0.1:0", link, mobile, &[])
}

#[tokio::test]
async fn run_mail_grants_separate_worker_coordinator_history_and_mobile() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path().join("work");
    let profile = tmp.path().join("profile");
    fs::create_dir(&root)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let worker = Worker::seed(&chats, &db, &root, true)?;
    let second = Worker::seed(&chats, &db, &root, true)?;
    let (run, task) = (worker.run, worker.task);
    let asker = format!("dispatch:{task}");
    let first = profile.join("ask");
    let mobile = profile.join("mobile");
    let _sender = launch(
        &profile,
        &first,
        Some(&mobile),
        &root,
        &worker,
        &["--ask-run-mail"],
    )?;
    let reader = profile.join("read");
    let _observer = launch(
        &profile,
        &reader,
        None,
        &root,
        &worker,
        &["--share-run-mail"],
    )?;
    let writer = profile.join("write");
    let _owner = launch(
        &profile,
        &writer,
        None,
        &root,
        &worker,
        &["--answer-run-mail"],
    )?;
    let list = profile.join("list");
    let _list = launch(&profile, &list, None, &root, &worker, &["--share-runs"])?;
    let mut ask = Peer::open(&first).await?;
    let mut history = Peer::open(&reader).await?;
    let mut answers = Peer::open(&writer).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let send = json!({"worktree":root,"run":run,"from":asker,"question":"Use the local fixture?","requestId":Uuid::new_v4(),"wait":false});
    let base = json!({"worktree":root,"run":run});
    for (mut host, method, params) in [
        (Peer::open(&list).await?, INBOX, base.clone()),
        (Peer::open(&writer).await?, ASK, send.clone()),
        (Peer::open(&reader).await?, ASK, send.clone()),
        (Peer::open(&first).await?, INBOX, base.clone()),
    ] {
        assert_eq!(
            host.call(method, params).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        phone.call(ASK, send.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut wrong = send.clone();
    wrong["from"] = format!("dispatch:{}", second.task).into();
    assert_eq!(
        ask.call(ASK, wrong).await?["error"]["code"],
        "permission_denied"
    );
    let mut wrong = send.clone();
    wrong["run"] = second.run.to_string().into();
    assert_eq!(
        ask.call(ASK, wrong).await?["error"]["code"],
        "permission_denied"
    );
    let mut invalid = send.clone();
    invalid["targetWorkspace"] = root.to_string_lossy().as_ref().into();
    assert_eq!(
        ask.call(ASK, invalid).await?["error"]["code"],
        "invalid_params"
    );
    let submitted = result(&mut ask, ASK, send.clone()).await?;
    assert_eq!(submitted, result(&mut ask, ASK, send).await?);
    let id = &submitted["messageId"];
    let recent = result(&mut history, INBOX, base.clone()).await?;
    assert_eq!(recent["count"], 1);
    assert_eq!(&recent["messages"][0]["id"], id);
    assert!(!recent.to_string().contains("private instructions"));
    assert_eq!(
        history.call(CHECK, base.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let reply = json!({"worktree":root,"run":run,"id":id,"body":"Yes, use the fixture."});
    assert_eq!(
        history.call(REPLY, reply.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        ask.call(REPLY, reply.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(result(&mut answers, CHECK, base.clone()).await?["count"], 1);
    let mut wrong = reply.clone();
    wrong["from"] = asker.clone().into();
    assert_eq!(
        answers.call(REPLY, wrong).await?["error"]["code"],
        "invalid_params"
    );
    let accepted = result(&mut answers, REPLY, reply.clone()).await?;
    assert_eq!(accepted["duplicate"], false);
    assert_eq!(
        result(&mut answers, REPLY, reply.clone()).await?["duplicate"],
        true
    );
    let mut different = reply;
    different["body"] = "No".into();
    assert_eq!(
        answers.call(REPLY, different).await?["error"]["code"],
        "answer_conflict"
    );
    let page = inspect(
        Offer::read_file(&first)?,
        RuntimeRequest::RunMail(Box::new(run_mail::Request {
            run,
            worktree: root.to_string_lossy().into_owned(),
            command: Mail::Check {
                terminal: Some(asker.clone()),
                peek: true,
                all: false,
                unread: None,
                types: None,
                limit: 5,
                ack: None,
                wait: false,
                timeout_ms: None,
            },
        })),
    )
    .await?;
    assert_eq!(
        page["result"]["messages"][0]["body"],
        "Yes, use the fixture."
    );
    drop(ask);
    drop(_sender);
    let again = profile.join("again");
    let _reopened = launch(&profile, &again, None, &root, &worker, &["--ask-run-mail"])?;
    let mut reopened = Peer::open(&again).await?;
    let resume = json!({"worktree":root,"run":run,"from":asker,"resume":id,"wait":false});
    let answer = result(&mut reopened, ASK, resume.clone()).await?;
    assert_eq!(answer["answerMessageId"], accepted["message"]["id"]);
    assert_eq!(answer["answer"], "Yes, use the fixture.");
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        reopened.call(ASK, resume).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        history.call(INBOX, base).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn waiting_for_an_answer_releases_the_same_hosts_mailbox() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path().join("work");
    let profile = tmp.path().join("profile");
    fs::create_dir(&root)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let worker = Worker::seed(&chats, &db, &root, true)?;
    let link = profile.join("live");
    let _host = launch(
        &profile,
        &link,
        None,
        &root,
        &worker,
        &["--ask-run-mail", "--answer-run-mail"],
    )?;
    let mut asking = Peer::open(&link).await?;
    let mut reading = Peer::open(&link).await?;
    let ask = json!({"worktree":root,"run":worker.run,"from":format!("dispatch:{}",worker.task),
        "question":"선택해 주세요","requestId":Uuid::new_v4(),"wait":true,"timeoutMs":3000});
    asking.send("pending-mail", ASK, ask).await?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let id = loop {
        let messages = result(
            &mut reading,
            INBOX,
            json!({"worktree":root,"run":worker.run}),
        )
        .await?;
        if let Some(id) = messages["messages"][0]["id"].as_str() {
            break id.to_owned();
        }
        anyhow::ensure!(Instant::now() < deadline, "question did not arrive");
        tokio::time::sleep(Duration::from_millis(15)).await;
    };
    result(
        &mut reading,
        REPLY,
        json!({"worktree":root,"run":worker.run,"id":id,"body":"로컬"}),
    )
    .await?;
    let received = asking.recv().await?;
    assert_eq!(received["result"]["answer"], "로컬", "{received}");
    assert_eq!(received["result"]["timedOut"], false);
    Ok(())
}
