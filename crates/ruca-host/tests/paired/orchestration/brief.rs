use super::*;
use crate::run_worker::Worker;
use rusqlite::{Connection, params};

const BRIEF: &str = "orchestration.brief";
const FIND: &str = "orchestration.partyLocation";

#[tokio::test]
async fn one_saved_brief_is_bound_to_the_original_launch_and_location_is_revoked_on_release()
-> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let work = tmp.path().join("work");
    let other = tmp.path().join("other");
    let catalog = Store::new(profile.clone());
    for path in [&work, &other] {
        fs::create_dir(path)?;
        catalog.add_as(path, ProjectKind::Folder)?;
    }
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let worker = Worker::seed(&chats, &db, &work, true)?;
    let sibling = Worker::seed(&chats, &db, &work, true)?;
    let (run, task) = (worker.run, worker.task);
    let original = chats.runs(&work)?.worker(run, task)?;
    let chat = original.task.chat.unwrap();
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let grant = format!("{run}:{task}");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--manage-run-workers", &work),
            ("--share-runs", &other),
            ("--share-run-transcript", Path::new(&grant)),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let ids = json!({"worktree":work,"run":run,"dispatch":task});
    let locate = |address: String| json!({"worktree":work,"run":run,"address":address});
    let by_dispatch = locate(format!("dispatch:{task}"));
    for (method, body) in [(BRIEF, ids.clone()), (FIND, by_dispatch.clone())] {
        assert_eq!(
            phone.call(method, body).await?["error"]["code"],
            "permission_denied"
        );
    }
    for body in [
        json!({"worktree":work,"run":sibling.run,"dispatch":sibling.task}),
        json!({"worktree":other,"run":run,"dispatch":task}),
    ] {
        assert_eq!(
            peer.call(BRIEF, body).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        peer.call(FIND, locate(format!("dispatch:{}", sibling.task)))
            .await?["error"]["code"],
        "permission_denied"
    );
    let location = result(&mut peer, FIND, by_dispatch.clone()).await?;
    assert_eq!(location["location"]["sessionId"], chat);
    assert_eq!(location["location"]["kind"], "chat");
    assert!(!location.to_string().contains("private"));
    assert!(!location.to_string().contains(work.to_str().unwrap()));
    for address in [
        format!("chat:{chat}"),
        format!("session:{}", worker.session),
    ] {
        assert_eq!(result(&mut peer, FIND, locate(address)).await?, location);
    }
    let request = RuntimeRequest::Run(Box::new(Request {
        worktree: work.to_string_lossy().into_owned(),
        command: Run::Brief {
            run,
            dispatch: task,
        },
    }));
    let opened = inspect(Offer::read_file(&link)?, request).await?;
    let brief = &opened["result"];
    assert_eq!(brief["dispatchId"], task.to_string(), "{opened}");
    assert!(brief["fetchedAt"].is_null());
    assert!(
        brief["preamble"]
            .as_str()
            .unwrap()
            .ends_with("\n\nprivate instructions")
    );
    assert!(
        brief["preamble"]
            .as_str()
            .unwrap()
            .contains("project check")
    );
    assert!(!brief.to_string().contains("private result"));
    let bot = original.task.bot.parse()?;
    chats.save_prompt(bot, "check", "future instructions")?;
    assert_eq!(&result(&mut peer, BRIEF, ids.clone()).await?, brief);
    result(&mut peer, "orchestration.workerRelease", ids.clone()).await?;
    assert_eq!(
        result(&mut peer, FIND, by_dispatch).await?,
        json!({"location":null,"lost":"chat"})
    );
    assert_eq!(&result(&mut peer, BRIEF, ids.clone()).await?, brief);
    db.execute(
        "UPDATE local_runs SET objective=? WHERE id=?",
        params!["replacement", run.to_string()],
    )?;
    assert_eq!(
        peer.call(BRIEF, ids.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut transcript = ids;
    transcript["part"] = "prompt".into();
    assert_eq!(
        peer.call("orchestration.workerTranscript", transcript)
            .await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
