use super::*;

fn query(chat_id: Option<Uuid>) -> TreeQuery {
    TreeQuery {
        chat_id,
        after: None,
        limit: 20,
        finished_after: None,
        running_after: None,
    }
}

fn fixture() -> io::Result<(tempfile::TempDir, Chats, Uuid, Uuid)> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let register = || {
        chats.register_bot(
            temp.path(),
            Provider::Claude,
            Role {
                name: "Twin".into(),
                purpose: "PRIVATE_ROLE".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )
    };
    let a = register()?;
    let b = register()?;
    Ok((temp, chats, a, b))
}

fn turn(chats: &Chats, chat: Uuid, state: &str) -> io::Result<u64> {
    let stamp = now();
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,finished)
         VALUES(?,?,'PRIVATE_PROMPT','PRIVATE_ANSWER',?,?,?)",
            params![
                chat.to_string(),
                Uuid::new_v4().to_string(),
                state,
                stamp,
                (state != "queued").then_some(stamp)
            ],
        )
        .map_err(db_err)?;
    Ok(chats.db.last_insert_rowid() as u64)
}

#[test]
fn home_and_waiting_threads_stay_ordered_and_use_the_activity_read_mark() -> io::Result<()> {
    let (temp, chats, a, b) = fixture()?;
    let home = chats.open_bot_thread(a, "home")?;
    let side = chats.open_bot_thread(a, "Reviews")?;
    let other = chats.open_bot_thread(b, "PRIVATE_THREAD")?;
    let task = chats.insert_task(&chats.bot(a)?, "Daily")?;
    chats
        .db
        .execute(
            "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,?,?)",
            params![Uuid::new_v4().to_string(), now(), task.to_string()],
        )
        .map_err(db_err)?;
    turn(&chats, side, "completed")?;
    turn(&chats, task, "queued")?;
    chats.db.execute("INSERT INTO bot_items(bot,chat,title,description,done_means,status,revision,created,updated)
        VALUES(?,?,'PRIVATE_ITEM','','','needs_you',1,1,1)",params![a.to_string(),side.to_string()]).map_err(db_err)?;
    let first = chats.bot_chat_tree(
        a,
        TreeQuery {
            limit: 2,
            ..query(None)
        },
        Some(&[a]),
    )?;
    assert_eq!(first["chats"][0]["chatId"], json!(home));
    assert_eq!(first["chats"][0]["origin"], "home");
    assert_eq!(first["chats"][1]["chatId"], json!(side));
    assert_eq!(first["chats"][1]["live"], "needs-you");
    assert_eq!(first["nextAfter"], json!(side));
    assert_eq!(first["chats"][1]["unread"], true);
    assert!(!first.to_string().contains("PRIVATE"));
    let tail = chats.bot_chat_tree(
        a,
        TreeQuery {
            after: Some(side),
            ..query(None)
        },
        None,
    )?;
    assert_eq!(tail["chats"].as_array().unwrap().len(), 1);
    assert_eq!(tail["chats"][0]["origin"], "automation");
    assert_eq!(tail["chats"][0]["live"], "replying");
    assert!(
        chats
            .bot_chat_tree(a, query(Some(other)), Some(&[a, b]))
            .is_err()
    );
    assert!(chats.bot_chat_tree(a, query(None), Some(&[b])).is_err());
    assert!(
        chats
            .bot_chat_tree(
                a,
                TreeQuery {
                    limit: 51,
                    ..query(None)
                },
                None
            )
            .is_err()
    );
    let version = first["chats"][1]["version"].as_str().unwrap();
    chats.mark_bot_chat_seen(a, side, version)?;
    drop(chats);
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let page = chats.bot_chat_tree(a, query(Some(side)), None)?;
    assert_eq!(page["chats"][0]["unread"], false);
    turn(&chats, side, "completed")?;
    let fresh = chats.bot_chat_tree(a, query(Some(side)), None)?;
    assert_eq!(fresh["chats"][0]["unread"], true);
    assert!(chats.mark_bot_chat_seen(a, side, version).is_err());
    Ok(())
}

#[test]
fn workers_use_the_exact_handoff_turn_and_only_the_permitted_edge_and_page() -> io::Result<()> {
    let (_temp, chats, source, target) = fixture()?;
    let parent = chats.insert_task(&chats.bot(source)?, "Plan")?;
    turn(&chats, parent, "completed")?;
    chats.allow_handoff(source, target)?;
    let mut keys = std::collections::BTreeSet::new();
    for i in 0..19 {
        let child = chats.insert_task(&chats.bot(target)?, &format!("Review {i}"))?;
        let op = turn(
            &chats,
            child,
            match i {
                0 => "failed",
                1..=11 => "completed",
                _ => "queued",
            },
        )?;
        if i == 0 {
            turn(&chats, child, "completed")?;
        }
        let key = Uuid::new_v4();
        if i < 12 {
            keys.insert(key.to_string());
        }
        chats.db.execute(
            "INSERT INTO bot_handoffs(id,sender,target,grant_generation,parent,child,turn,saved)
             SELECT ?,sender,target,generation,?,?,?,'PRIVATE_TASK' FROM bot_handoff_grants
              WHERE sender=? AND target=?",
            params![key.to_string(),parent.to_string(),child.to_string(),op,source.to_string(),target.to_string()],
        ).map_err(db_err)?;
    }
    let restricted = chats.bot_chat_tree(source, query(Some(parent)), Some(&[source]))?;
    assert_eq!(restricted["chats"][0]["finishedTotal"], 0);
    assert!(!restricted.to_string().contains("Review "));
    let rich = chats.bot_chat_tree(source, query(None), Some(&[source, target]))?;
    assert_eq!(rich["chats"][0]["runningTotal"], 7);
    let running = rich["chats"][0]["running"].as_array().unwrap();
    assert_eq!(running.len(), 5);
    let cursor = rich["chats"][0]["nextRunningAfter"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let next = chats.bot_chat_tree(
        source,
        TreeQuery {
            running_after: Some(cursor),
            ..query(Some(parent))
        },
        Some(&[source, target]),
    )?;
    let remaining = next["chats"][0]["running"].as_array().unwrap();
    assert_eq!(remaining.len(), 2);
    assert!(remaining.iter().all(|row| !running.contains(row)));
    assert_eq!(rich["chats"][0]["finishedTotal"], 12);
    assert_eq!(rich["chats"][0]["failedTotal"], 1);
    assert_eq!(rich["chats"][0]["finished"].as_array().unwrap().len(), 2);
    assert!(!rich.to_string().contains("PRIVATE"));
    let mut page = rich;
    loop {
        for worker in page["chats"][0]["finished"].as_array().unwrap() {
            assert!(keys.remove(worker["key"].as_str().unwrap()));
        }
        let next = &page["chats"][0]["nextFinishedAfter"];
        if next.is_null() {
            break;
        }
        let cursor = Some((
            next["at"].as_u64().unwrap(),
            next["key"].as_str().unwrap().parse().unwrap(),
        ));
        page = chats.bot_chat_tree(
            source,
            TreeQuery {
                finished_after: cursor,
                ..query(Some(parent))
            },
            Some(&[source, target]),
        )?;
    }
    assert!(keys.is_empty());
    let foreign = TreeQuery {
        finished_after: Some((1, Uuid::new_v4())),
        ..query(Some(parent))
    };
    assert!(chats.bot_chat_tree(source, foreign, None).is_err());
    chats.revoke_handoff(source, target)?;
    chats.allow_handoff(source, target)?;
    let stale = chats.bot_chat_tree(source, query(Some(parent)), Some(&[source, target]))?;
    assert_eq!(stale["chats"][0]["finishedTotal"], 0);
    let owner = chats.bot_chat_tree(source, query(Some(parent)), None)?;
    assert_eq!(owner["chats"][0]["finishedTotal"], 19);
    Ok(())
}
