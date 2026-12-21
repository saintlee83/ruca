use super::*;
use std::sync::Barrier;

fn fixture() -> io::Result<(tempfile::TempDir, Chats, Uuid, Uuid, [Uuid; 2])> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let register = |name: &str| {
        chats.register_bot(
            root.path(),
            Provider::Claude,
            bots::Role {
                name: name.into(),
                purpose: "Test room".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )
    };
    let members = [register("A")?, register("B")?];
    let g = chats.create_group("Team", &members)?.id.parse().unwrap();
    let thread = chats.new_group_room(g, "Old")?;
    Ok((root, chats, g, thread, members))
}

fn delivery(
    chats: &Chats,
    g: Uuid,
    thread: Uuid,
    bot: Uuid,
    answer: &str,
) -> io::Result<(Uuid, Uuid)> {
    let tx = chats.db.unchecked_transaction().map_err(db_err)?;
    let member = chats.group_chat(&g.to_string(), &thread.to_string(), &chats.bot(bot)?)?;
    tx.execute(
        "INSERT INTO bot_group_posts(request,g,room,revision,audience,body,at)
        VALUES(?,?,?,?,?,'Owner post',?)",
        params![
            Uuid::new_v4().to_string(),
            g.to_string(),
            thread.to_string(),
            chats.group(g)?.revision,
            serde_json::to_string(&Audience::All)?,
            now()
        ],
    )
    .map_err(db_err)?;
    let post = tx.last_insert_rowid();
    let operation = Uuid::new_v4();
    tx.execute(
        "INSERT INTO turns(chat,session,prompt,state,created,answer,error,finished)
        VALUES(?,?,'PRIVATE_QUOTED_CONTEXT','completed',?,?, 'PRIVATE_ERROR',?)",
        params![
            member.to_string(),
            operation.to_string(),
            now(),
            answer,
            now()
        ],
    )
    .map_err(db_err)?;
    tx.execute(
        "INSERT INTO bot_group_deliveries VALUES(?,?,?,?)",
        params![
            post,
            bot.to_string(),
            member.to_string(),
            tx.last_insert_rowid()
        ],
    )
    .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    Ok((operation, member))
}

#[test]
fn a_title_change_keeps_roster_posts_and_concurrent_composers_current() -> io::Result<()> {
    let (root, chats, g, thread, members) = fixture()?;
    let roster = chats.group(g)?;
    assert_eq!(chats.group_thread(g, thread)?.revision, Some(1));
    let request = Uuid::new_v4();
    let post = |chats: &Chats| {
        chats.post_group(
            Message {
                group: g,
                room: Some(thread),
                revision: roster.revision,
                request,
                text: "Notes".into(),
                audience: Audience::OwnerNote,
                reply_to: None,
            },
            Path::new(""),
        )
    };
    let old = post(&chats)?;
    let updated = chats.rename_group_thread(g, thread, 1, "  One\n   🗺️    two ")?;
    assert_eq!(updated.thread.title, "One 🗺️ two");
    assert_eq!(updated.thread.revision, Some(2));
    assert_eq!(updated.group.revision, roster.revision);
    assert_eq!(updated.group.members, roster.members);
    assert_eq!(updated.group.name, roster.name);
    assert_eq!(post(&chats)?.sequence, old.sequence);
    assert!(chats.rename_group_thread(g, g, 1, "Wrong").is_err());
    assert!(chats.rename_group_thread(g, thread, 2, "  \n ").is_err());
    let other = chats.create_group("Other", &members)?.id.parse().unwrap();
    assert!(
        chats
            .rename_group_thread(other, thread, 2, "Wrong")
            .is_err()
    );
    drop(chats);
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    assert!(
        chats
            .rename_group_thread(g, thread, 1, "One 🗺️ two")?
            .replayed
    );
    assert!(chats.rename_group_thread(g, thread, 1, "Stale").is_err());
    let title = format!("{}🦀", "x".repeat(79));
    let renamed = chats.rename_group_thread(g, thread, 2, &title)?;
    assert_eq!(renamed.thread.title, "x".repeat(79));
    chats.update_group(g, roster.revision, Some("New group"), &[])?;
    let rooms = chats.group_rooms(g, None, 10)?;
    assert!(
        rooms.iter().any(|r| r.id == thread.to_string()
            && r.title == "x".repeat(79)
            && r.revision == Some(3))
    );
    assert!(
        rooms
            .iter()
            .any(|r| r.id == g.to_string() && r.title == "New group" && r.revision.is_none())
    );
    assert_eq!(chats.group_history(g, Some(thread), None, 10)?.len(), 1);
    Ok(())
}

#[test]
fn different_simultaneous_titles_at_one_revision_have_one_winner() -> io::Result<()> {
    let (root, chats, g, thread, _) = fixture()?;
    let first = Store::at(&root.path().join("profile"))?.chats()?;
    let second = Store::at(&root.path().join("profile"))?.chats()?;
    let sync = Barrier::new(2);
    let rename = |owner: Chats, name: &str| {
        sync.wait();
        owner.rename_group_thread(g, thread, 1, name).is_ok()
    };
    let ok = std::thread::scope(|scope| {
        let a = scope.spawn(|| rename(first, "Alpha"));
        let b = scope.spawn(|| rename(second, "Beta"));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(ok.iter().filter(|&&v| v).count(), 1);
    let row = chats.group_thread(g, thread)?;
    assert_eq!(row.revision, Some(2));
    assert_eq!(row.title, if ok[0] { "Alpha" } else { "Beta" });
    assert_eq!(chats.group(g)?.revision, 1);
    Ok(())
}

#[test]
fn turn_rows_resolve_the_original_member_and_room_even_after_rejoining() -> io::Result<()> {
    let (root, chats, g, thread, [a, b]) = fixture()?;
    let text = format!("{}🦀{}", "x".repeat(8191), "more".repeat(2000));
    let (operation, old_chat) = delivery(&chats, g, thread, a, &text)?;
    let other = chats.new_group_room(g, "Separate")?;
    let (foreign, _) = delivery(&chats, g, other, b, "PRIVATE_ROOM")?;
    let history = chats.group_history(g, Some(thread), None, 10)?;
    assert!(history[0].replies[0].truncated);
    assert_eq!(
        history[0].replies[0].operation_id,
        Some(operation.to_string())
    );
    chats.update_group(g, 1, None, &[b])?;
    chats.update_group(g, 2, None, &[a, b])?;
    let (_, new_chat) = delivery(&chats, g, thread, a, "LATER_REPLY")?;
    assert_ne!(old_chat, new_chat);
    drop(chats);
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let get = |op, after, limit| chats.group_turn_rows(g, Some(thread), op, after, limit);
    assert_eq!(get(foreign, None, 10)?["items"], json!([]));
    assert_eq!(
        chats.group_turn_rows(g, None, operation, None, 10)?["items"],
        json!([])
    );
    assert!(get(operation, None, 0).is_err());
    assert!(get(operation, None, 51).is_err());
    assert!(get(operation, Some(999), 1).is_err());
    let page = get(operation, None, 2)?;
    assert_eq!(page["botId"], json!(a));
    assert_eq!(page["items"][0]["body"]["role"], "user");
    assert_eq!(page["items"][0]["body"]["blocks"][0]["text"], "Owner post");
    assert_eq!(page["nextAfter"], 2);
    let rest = get(operation, Some(2), 10)?;
    let mut answer = String::new();
    for row in [&page, &rest] {
        let raw = row.to_string();
        assert!(!raw.contains("PRIVATE") && !raw.contains("LATER_REPLY"));
        for item in row["items"].as_array().unwrap() {
            if item["body"]["role"] == "assistant" {
                answer.push_str(item["body"]["blocks"][0]["text"].as_str().unwrap());
            }
        }
    }
    assert_eq!(answer, text);
    assert_eq!(
        rest["items"].as_array().unwrap().last().unwrap()["body"]["outcome"],
        "success"
    );
    // A damaged delivery must not let another member claim this turn.
    chats
        .db
        .execute(
            "UPDATE bot_group_deliveries SET bot=? WHERE chat=?",
            params![b.to_string(), old_chat.to_string()],
        )
        .map_err(db_err)?;
    assert_eq!(get(operation, None, 10)?["items"], json!([]));
    Ok(())
}

#[test]
fn a_live_turn_keeps_its_own_identity_when_the_answer_arrives() -> io::Result<()> {
    let operation = Uuid::new_v4();
    let bot = Uuid::new_v4();
    let page = |state: &str| {
        Delivery {
            bot: bot.to_string(),
            text: "owner".into(),
            posted: 1,
            state: state.into(),
            created: 2,
            finished: (state == "completed").then_some(3),
            answer: "member answer".into(),
        }
        .page(operation, None, 10)
    };
    let pending = page("running")?;
    let complete = page("completed")?;
    assert_eq!(
        pending["items"][1]["itemId"],
        complete["items"][2]["itemId"]
    );
    assert_ne!(
        pending["items"][1]["itemId"],
        complete["items"][1]["itemId"]
    );
    assert_eq!(
        complete["items"][2]["body"]["userItemId"],
        pending["items"][0]["itemId"]
    );
    assert_eq!(pending["items"][1]["revision"], 2);
    assert_eq!(complete["items"][2]["revision"], 3);
    Ok(())
}

#[test]
fn even_heavily_escaped_replies_stay_inside_the_transport_budget() -> io::Result<()> {
    let row = Delivery {
        bot: Uuid::new_v4().to_string(),
        text: "owner".into(),
        posted: 1,
        state: "failed".into(),
        created: 2,
        finished: Some(3),
        answer: "\u{1}".repeat(RESULT_LIMIT),
    };
    let page = row.page(Uuid::new_v4(), None, 50)?;
    assert_eq!(page["items"].as_array().unwrap().len(), 50);
    assert_eq!(page["nextAfter"], 50);
    assert!(serde_json::to_vec(&page)?.len() < 3 * 1024 * 1024);
    Ok(())
}
