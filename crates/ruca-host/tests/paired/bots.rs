use super::{peer::Peer, *};
use ruca_remote::{RuntimeRequest, bots::Command as Bot};
use ruca_sessions::chat::{Chats, Provider, bots::Role};
use serde_json::json;
use uuid::Uuid;

#[path = "bots/resend.rs"]
mod resend;

#[path = "bots/discussion.rs"]
mod discussion;
#[path = "bots/marks.rs"]
mod marks;
#[path = "bots/reads.rs"]
mod reads;
#[path = "bots/reassign.rs"]
mod reassign;

pub(super) fn register(chats: &Chats, root: &Path, name: &str) -> Result<Uuid> {
    Ok(chats.register_bot(
        root,
        Provider::Claude,
        Role {
            name: name.into(),
            purpose: "private role".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?)
}

pub(super) async fn result(peer: &mut Peer, method: &str, params: Value) -> Result<Value> {
    let response = peer.call(method, params).await?;
    anyhow::ensure!(response["ok"] == true, "{method}: {response}");
    Ok(response["result"].clone())
}

#[tokio::test]
async fn board_grants_are_scoped_and_writes_are_versioned_and_repeatable() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, temp.path(), "editor")?;
    let read = register(&chats, temp.path(), "reader")?;
    let private = register(&chats, temp.path(), "private")?;
    let other_chat = chats.open_bot_thread(private, "private thread")?;
    let runtime = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[
            ("--share-bot-board", Path::new(&read.to_string())),
            ("--edit-bot-board", Path::new(&bot.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let cards = result(&mut peer, "bots.list", json!({})).await?;
    assert_eq!(cards["bots"].as_array().unwrap().len(), 2);
    assert!(!cards.to_string().contains("private"));
    assert!(!cards.to_string().contains("cwd"));
    let caps = result(&mut peer, "status.get", json!({})).await?["capabilities"].clone();
    assert!(
        caps.as_array()
            .unwrap()
            .contains(&json!("ruca.bots.board.write.v1"))
    );
    assert!(!caps.to_string().contains("bots.memory"));
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call("bots.list", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    for (method, p) in [
        ("bots.items.list", json!({"botId":private})),
        (
            "bots.items.add",
            json!({"botId":read,"title":"no","requestId":Uuid::new_v4()}),
        ),
        ("bots.memory.history", json!({"botId":bot})),
        ("bots.groups.list", json!({})),
    ] {
        assert_eq!(
            peer.call(method, p).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        peer.call(
            "bots.items.add",
            json!({"botId":bot,"title":"no","requestId":Uuid::new_v4(),"chat":other_chat})
        )
        .await?["ok"],
        false
    );
    assert_eq!(
        peer.call("bots.items.list", json!({"botId":bot,"unknown":true}))
            .await?["error"]["code"],
        "invalid_params"
    );
    let chat = result(
        &mut peer,
        "bots.chat.open",
        json!({"botId":bot,"name":"planning"}),
    )
    .await?["chat"]
        .clone();
    assert_eq!(
        result(&mut peer, "bots.chats", json!({"botId":bot})).await?["chats"][0]["chat"],
        chat
    );
    let id = Uuid::new_v4();
    let add =
        json!({"botId":bot,"title":"첫 작업","requestId":id,"chat":chat,"doneMeans":"verified"});
    let receipt = result(&mut peer, "bots.items.add", add.clone()).await?;
    let item = receipt["number"].as_u64().unwrap();
    assert_eq!(receipt["revision"], 1);
    let mut comment = json!({"botId":bot,"item":item,"revision":1,"requestId":Uuid::new_v4(),"text":"check this"});
    let written = result(&mut peer, "bots.items.comment", comment.clone()).await?;
    assert_eq!(written["revision"], 2);
    let mut second = Peer::open(&runtime).await?;
    assert_eq!(
        result(&mut second, "bots.items.comment", comment.clone()).await?,
        written
    );
    comment["text"] = json!("changed");
    assert_eq!(
        peer.call("bots.items.comment", comment.clone()).await?["ok"],
        false
    );
    comment["requestId"] = json!(Uuid::new_v4());
    assert_eq!(peer.call("bots.items.comment", comment).await?["ok"], false);
    assert_eq!(result(&mut peer, "bots.items.add", add).await?, receipt);
    assert_eq!(
        peer.call("bots.items.show", json!({"botId":read,"item":item}))
            .await?["ok"],
        false
    );
    let link = json!({"botId":bot,"item":item,"revision":2,"requestId":Uuid::new_v4(),"kind":"url","reference":"https://example.org/work"});
    assert_eq!(
        result(&mut peer, "bots.items.link", link).await?["revision"],
        3
    );
    let snooze = json!({"botId":bot,"item":item,"revision":3,"requestId":Uuid::new_v4(),"until":4102444800000u64});
    result(&mut peer, "bots.items.owner.snooze", snooze).await?;
    assert_eq!(
        result(&mut peer, "bots.items.list", json!({"botId":bot})).await?["items"],
        json!([])
    );
    result(
        &mut peer,
        "bots.items.owner.snooze",
        json!({"botId":bot,"item":item,"revision":4,"requestId":Uuid::new_v4(),"clear":true}),
    )
    .await?;
    let cmd = Bot::Set {
        bot_id: bot,
        request_id: Uuid::new_v4(),
        item,
        revision: 5,
        status: Some(ruca_remote::bots::Status::Done),
        title: None,
        description: None,
        done_means: None,
        note: None,
        reason: None,
    };
    let reply = inspect(
        Offer::read(fs::File::open(&runtime)?)?,
        RuntimeRequest::Bot(Box::new(cmd)),
    )
    .await?;
    assert_eq!(reply["result"]["revision"], 6, "{reply}");
    let detail = result(
        &mut peer,
        "bots.items.show",
        json!({"botId":bot,"item":item,"after":1,"limit":1}),
    )
    .await?;
    assert_eq!(detail["item"]["status"], "done");
    assert_eq!(detail["events"][0]["revision"], 2);
    assert_eq!(detail["links"][0]["kind"], "url");
    assert_eq!(chats.item_detail(bot, item, 0, 20)?.events.len(), 6);
    assert_eq!(
        result(&mut peer, "bots.work.list", json!({"botId":bot})).await?["work"],
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn facts_and_discussions_have_independent_grants_and_do_not_dispatch() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, temp.path(), "editor")?;
    let reader = register(&chats, temp.path(), "reader")?;
    let group = chats.create_group("shared", &[bot])?;
    let private = chats.create_group("other", &[reader])?;
    let runtime = profile.join("runtime");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        None,
        false,
        &[
            ("--edit-bot-memory", Path::new(&bot.to_string())),
            ("--share-bot-memory", Path::new(&reader.to_string())),
            ("--annotate-bot-group", Path::new(&group.id)),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    for (method, p) in [
        ("bots.items.list", json!({"botId":bot})),
        ("bots.memory.edit", json!({"botId":reader,"text":"no"})),
        ("bots.groups.read", json!({"groupId":private.id})),
    ] {
        assert_eq!(
            peer.call(method, p).await?["error"]["code"],
            "permission_denied"
        );
    }
    let new = json!({"botId":bot,"text":"Use short names"});
    let first = result(&mut peer, "bots.memory.edit", new.clone()).await?["sequence"].clone();
    assert_eq!(
        result(&mut peer, "bots.memory.edit", new).await?["changed"],
        false
    );
    let edit =
        json!({"botId":bot,"fact":"Use short names","version":first,"text":"Use clear names"});
    let version = result(&mut peer, "bots.memory.edit", edit.clone()).await?["sequence"].clone();
    assert_eq!(peer.call("bots.memory.edit", edit).await?["ok"], false);
    assert_eq!(
        peer.call(
            "bots.memory.forget",
            json!({"botId":bot,"fact":"Use clear names","version":first})
        )
        .await?["ok"],
        false
    );
    let removal = result(
        &mut peer,
        "bots.memory.forget",
        json!({"botId":bot,"fact":"Use clear names","version":version}),
    )
    .await?["sequence"]
        .clone();
    assert!(chats.memory_facts(bot, None, 20)?.is_empty());
    let undo = json!({"botId":bot,"sequence":removal});
    assert_eq!(
        result(&mut peer, "bots.memory.undo", undo.clone()).await?["changed"],
        true
    );
    assert_eq!(
        result(&mut peer, "bots.memory.undo", undo).await?["changed"],
        false
    );
    assert_eq!(
        result(&mut peer, "ruca.bots.memory.list", json!({"botId":bot})).await?["facts"][0]["text"],
        "Use clear names"
    );
    assert_eq!(
        result(
            &mut peer,
            "bots.memory.history",
            json!({"botId":bot,"before":version})
        )
        .await?["history"][0]["seq"],
        first
    );
    assert_eq!(
        result(&mut peer, "bots.groups.list", json!({})).await?["groups"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let thread = result(
        &mut peer,
        "bots.groups.newThread",
        json!({"groupId":group.id,"title":"Design"}),
    )
    .await?["thread"]
        .clone();
    assert!(
        result(
            &mut peer,
            "ruca.bots.groups.threads",
            json!({"groupId":group.id})
        )
        .await?
        .to_string()
        .contains("Design")
    );
    let mut post = json!({"groupId":group.id,"thread":thread,"revision":group.revision,"requestId":Uuid::new_v4(),"text":"note"});
    let note = result(&mut peer, "bots.groups.send", post.clone()).await?;
    assert_eq!(
        result(&mut peer, "bots.groups.send", post.clone()).await?,
        note
    );
    post["audience"] = json!("all");
    assert_eq!(
        peer.call("bots.groups.send", post).await?["error"]["code"],
        "invalid_params"
    );
    let rows = result(
        &mut peer,
        "bots.groups.read",
        json!({"groupId":group.id,"thread":thread}),
    )
    .await?;
    assert_eq!(rows["posts"], json!([note]));
    assert!(chats.work(bot, 20)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn inbox_scopes_search_acknowledgements_and_unsent_suggestions() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, temp.path(), "editor")?;
    let read = register(&chats, temp.path(), "reader")?;
    let other = register(&chats, temp.path(), "unshared")?;
    chats.open_bot_thread(other, "private launch")?;
    let own = chats.open_bot_thread(bot, "Launch")?;
    let sibling = chats.open_bot_thread(read, "unrelated")?;
    chats.queue_add(own, "secret prompt".into())?;
    let runtime = profile.join("runtime");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        None,
        false,
        &[
            ("--share-bot-board", Path::new(&read.to_string())),
            ("--edit-bot-board", Path::new(&bot.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let base = json!({"botId":bot});
    let activity = result(
        &mut peer,
        "bots.chats.search",
        json!({"botId":bot,"query":"LAUNCH"}),
    )
    .await?;
    assert_eq!(activity["entries"].as_array().unwrap().len(), 1);
    let row = &activity["entries"][0];
    assert_eq!(row["sessionId"], json!(own));
    assert_eq!(row["unseen"], true);
    assert!(!activity.to_string().contains("secret"));
    assert_eq!(
        result(
            &mut peer,
            "bots.chats.search",
            json!({"botId":bot,"query":"secret"})
        )
        .await?["entries"],
        json!([])
    );
    let seen = "bots.chats.seen";
    assert_eq!(
        peer.call(
            seen,
            json!({"botId":read,"sessionId":sibling,"version":row["version"]})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            seen,
            json!({"botId":bot,"sessionId":sibling,"version":row["version"]})
        )
        .await?["ok"],
        false
    );
    let ack = json!({"botId":bot,"sessionId":own,"version":row["version"]});
    result(&mut peer, seen, ack.clone()).await?;
    assert_eq!(
        result(&mut peer, "bots.chats.unseen", base.clone()).await?["entries"],
        json!([])
    );
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    db.execute("INSERT INTO turns(chat,session,prompt,state,answer,created,finished) VALUES(?,?,'hidden prompt','complete','hidden result',100,101)",
        rusqlite::params![own.to_string(),Uuid::new_v4().to_string()])?;
    assert_eq!(peer.call(seen, ack).await?["ok"], false);
    let fresh = result(&mut peer, "bots.chats.unseen", base.clone()).await?;
    assert_eq!(fresh["entries"][0]["state"], "complete");
    assert!(!fresh.to_string().contains("hidden"));
    assert_eq!(
        peer.call("bots.activity", json!({"botId":other})).await?["error"]["code"],
        "permission_denied"
    );

    let look = "bots.lookAround.lookNow";
    assert_eq!(
        peer.call(look, json!({"botId":read})).await?["error"]["code"],
        "permission_denied"
    );
    let receipt=result(&mut peer,"bots.items.add",json!({"botId":bot,"title":"Check release","description":"Review changes","requestId":Uuid::new_v4()})).await?;
    let first = result(&mut peer, look, base.clone()).await?;
    assert_eq!(result(&mut peer, look, base.clone()).await?, first);
    let initial = first["suggestions"][0]["suggestionId"].clone();
    result(
        &mut peer,
        "bots.items.add",
        json!({"botId":bot,"title":"Second","requestId":Uuid::new_v4()}),
    )
    .await?;
    let next = result(&mut peer, look, base.clone()).await?;
    assert_eq!(next["suggestions"].as_array().unwrap().len(), 2);
    assert_eq!(
        result(
            &mut peer,
            "bots.upNext.seen",
            json!({"botId":bot,"through":initial})
        )
        .await?["marked"],
        1
    );
    assert_eq!(
        result(&mut peer, "bots.upNext.unseen", base.clone()).await?["unseen"],
        1
    );
    let choose = json!({"botId":bot,"suggestionId":initial});
    let start = "bots.suggestions.start";
    let draft = result(&mut peer, start, choose.clone()).await?;
    assert_eq!(draft["ask"], "Check release\n\nReview changes");
    assert_eq!(result(&mut peer, start, choose.clone()).await?, draft);
    assert_eq!(
        peer.call("bots.suggestions.dismiss", choose).await?["ok"],
        false
    );
    let second = next["suggestions"][1]["suggestionId"].clone();
    result(
        &mut peer,
        "bots.suggestions.dismiss",
        json!({"botId":bot,"suggestionId":second}),
    )
    .await?;
    assert_eq!(
        result(&mut peer, look, base.clone()).await?["suggestions"],
        json!([])
    );
    let item = receipt["number"].clone();
    result(
        &mut peer,
        "bots.items.comment",
        json!({"botId":bot,"item":item,"revision":1,"requestId":Uuid::new_v4(),"text":"recheck"}),
    )
    .await?;
    let revised = result(&mut peer, look, base.clone()).await?;
    let third = &revised["suggestions"][0];
    assert_eq!(third["revision"], 2);
    result(&mut peer,"bots.items.owner.snooze",json!({"botId":bot,"item":item,"revision":2,"until":4102444800000u64,"requestId":Uuid::new_v4()})).await?;
    assert_eq!(
        peer.call(
            start,
            json!({"botId":bot,"suggestionId":third["suggestionId"]})
        )
        .await?["ok"],
        false
    );
    assert_eq!(
        result(&mut peer, look, base.clone()).await?["suggestions"],
        json!([])
    );
    assert!(chats.work(bot, 10)?.is_empty());
    let page = result(&mut peer, "bots.chats.own", json!({"botId":bot,"limit":1})).await?;
    let other_page = result(
        &mut peer,
        "bots.chats.own",
        json!({"botId":bot,"limit":1,"after":page["nextAfter"]}),
    )
    .await?;
    assert_ne!(
        page["entries"][0]["sessionId"],
        other_page["entries"][0]["sessionId"]
    );
    assert!(other_page["nextAfter"].is_null());
    Ok(())
}

#[tokio::test]
async fn avatar_bytes_have_their_own_grant_and_cannot_revert_a_newer_clear() -> Result<()> {
    use ruca_sessions::chat::bots::avatar::{Portrait, load_file};
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let edit = register(&chats, tmp.path(), "editor")?;
    let board = register(&chats, tmp.path(), "board")?;
    let read = register(&chats, tmp.path(), "reader")?;
    let runtime = profile.join("link");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[
            ("--edit-bot-avatar", Path::new(&edit.to_string())),
            ("--share-bot-avatar", Path::new(&read.to_string())),
            ("--edit-bot-board", Path::new(&board.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let avatar = "bots.avatar.read";
    let upload = "bots.avatar.upload";
    let clear = "ruca.bots.avatar.clear";
    let selected = json!({"botId":edit});
    assert_eq!(
        result(&mut peer, avatar, selected.clone()).await?["version"],
        0
    );
    assert_eq!(
        phone.call(avatar, selected.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(avatar, json!({"botId":board})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("bots.activity", selected.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(upload, json!({"botId":read,"version":0,"png":"bad"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(upload, json!({"botId":edit,"version":0,"png":"bad"}))
            .await?["ok"],
        false
    );
    assert_eq!(
        peer.call(avatar, json!({"botId":edit,"output":"/tmp/path"}))
            .await?["ok"],
        false
    );
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/ruca-logo.png");
    let png = load_file(&fixture)?;
    let change = json!({"botId":edit,"version":0,"png":png});
    assert_eq!(
        result(&mut peer, upload, change.clone()).await?["version"],
        1
    );
    assert_eq!(
        result(&mut peer, upload, change.clone()).await?["version"],
        1
    );
    let request = RuntimeRequest::Bot(Box::new(Bot::Avatar {
        bot_id: edit,
        output: None,
    }));
    let reply = inspect(Offer::read_file(&runtime)?, request).await?;
    let picture: Portrait = serde_json::from_value(reply["result"].clone())?;
    assert_eq!(picture.version, 1);
    let saved = tmp.path().join("copy.png");
    picture.save_new(&saved)?;
    assert_eq!(fs::read(saved)?, fs::read(fixture)?);
    assert_eq!(
        result(&mut peer, clear, json!({"botId":edit,"version":1})).await?["version"],
        2
    );
    assert_eq!(peer.call(upload, change).await?["ok"], false);
    let empty = result(&mut peer, avatar, selected).await?;
    assert_eq!(empty["version"], 2);
    assert!(empty["png"].is_null());
    Ok(())
}

#[tokio::test]
async fn administration_grants_pin_bot_creation_and_revision_and_limit_group_members() -> Result<()>
{
    use ruca_remote::bot_admin::Command as Admin;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&root)?;
    let store = Store::new(profile.clone());
    store.add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let edit = register(&chats, &root, "edit")?;
    let view = register(&chats, &root, "view")?;
    let private = register(&chats, &root, "hidden")?;
    let group = chats.create_group("original", &[edit])?;
    let slot = Uuid::new_v4();
    let room = Uuid::new_v4();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--create-bot")
        .arg(slot.to_string())
        .arg("claude")
        .arg(&root)
        .arg("--share-bot-profile")
        .arg(view.to_string())
        .arg("--edit-bot-profile")
        .arg(edit.to_string())
        .arg("--manage-bot-group")
        .arg(&group.id)
        .arg("--allow-group-member")
        .arg(&group.id)
        .arg(view.to_string());
    for id in [edit, view] {
        cmd.arg("--create-bot-group")
            .arg(room.to_string())
            .arg(id.to_string());
    }
    let link = profile.join("admin");
    let mobile = profile.join("mobile");
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let first = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::BotAdmin(Box::new(Admin::Roster {})),
    )
    .await?;
    let profiles = first["result"]["bots"].as_array().unwrap();
    assert_eq!(profiles.len(), 2);
    assert!(
        !first.to_string().contains("hidden")
            && !first.to_string().contains(root.to_str().unwrap())
    );
    assert_eq!(
        phone.call("bots.roster", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("bots.memory.history", json!({"botId":edit}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let role = json!({"name":"worker","purpose":"review"});
    let create = json!({"slot":slot,"role":role});
    let receipt = result(&mut peer, "bots.create", create.clone()).await?;
    assert_eq!(
        result(&mut peer, "bots.create", create.clone()).await?,
        receipt
    );
    let created: Uuid = serde_json::from_value(receipt["botId"].clone())?;
    assert_eq!(chats.bot(created)?.cwd, root.canonicalize()?);
    assert_eq!(chats.bots()?.len(), 4);
    let mut bad = create.clone();
    bad["role"]["purpose"] = "changed".into();
    assert_eq!(peer.call("bots.create", bad).await?["ok"], false);
    let request = |id: Uuid| json!({"botId":id,"revision":profiles.iter().find(|v|v["botId"]==json!(id)).unwrap()["revision"],"role":role});
    assert_eq!(
        peer.call("bots.update", request(view)).await?["error"]["code"],
        "permission_denied"
    );
    chats.rename_bot(edit, "owner edit")?;
    assert_eq!(
        peer.call("bots.update", request(edit)).await?["error"]["code"],
        "profile_changed"
    );
    assert_eq!(chats.bot(edit)?.role.name, "owner edit");
    let updated = result(
        &mut peer,
        "bots.update",
        json!({"botId":edit,"revision":chats.bot(edit)?.role.revision()?,"role":role}),
    )
    .await?;
    assert_eq!(updated["role"]["purpose"], "review");
    let form = json!({"slot":room,"name":"planning"});
    let first = result(&mut peer, "bots.groups.create", form.clone()).await?;
    assert_eq!(result(&mut peer, "bots.groups.create", form).await?, first);
    assert_eq!(chats.groups(None, 10)?.len(), 2);
    let update = "bots.groups.update";
    let select = |id: Uuid| json!({"groupId":group.id,"revision":1,"members":[edit,id]});
    assert_eq!(
        peer.call(update, select(private)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        result(&mut peer, update, select(view)).await?["revision"],
        2
    );
    assert_eq!(peer.call(update, select(view)).await?["ok"], false);
    assert_eq!(
        peer.call("bots.groups.read", json!({"groupId":group.id}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("bots.groups.stop", json!({"groupId":group.id,"post":1}))
            .await?["error"]["code"],
        "permission_denied"
    );
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call("bots.create", create).await?["error"]["code"],
        "permission_denied"
    );
    assert!(chats.list()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn owner_summaries_and_batch_actions_respect_board_scope_and_never_dispatch() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, tmp.path(), "editor")?;
    let other = register(&chats, tmp.path(), "unshared")?;
    let view = register(&chats, tmp.path(), "reader")?;
    let selected = chats.open_bot_thread(bot, "selected")?;
    let foreign = chats.open_bot_thread(other, "outside")?;
    let runtime = profile.join("link");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        None,
        false,
        &[
            ("--edit-bot-board", Path::new(&bot.to_string())),
            ("--share-bot-board", Path::new(&view.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let board = "bots.items.owner.list";
    let opened = "bots.items.owner.opened";
    let batch = "bots.items.owner.status";
    let comment = "bots.items.owner.comment";
    for name in ["first", "second", "third"] {
        result(&mut peer,"bots.items.add",json!({"botId":bot,"requestId":Uuid::new_v4(),"title":name,"chat":selected,"description":"private item body"})).await?;
    }
    let page = result(&mut peer, board, json!({"botId":bot,"chatIds":[selected]})).await?;
    assert_eq!(page["counts"]["open"], 3);
    assert!(!page.to_string().contains("private item body"));
    assert_eq!(
        peer.call(board, json!({"botId":other})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(opened, json!({"botId":view,"boardRevision":0}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(board, json!({"botId":bot,"chatIds":[foreign]}))
            .await?["ok"],
        false
    );
    result(&mut peer, opened, json!({"botId":bot,"boardRevision":3})).await?;
    result(
        &mut peer,
        comment,
        json!({"botId":bot,"item":1,"revision":1,"requestId":Uuid::new_v4(),"text":"owner review"}),
    )
    .await?;
    assert_eq!(
        peer.call(opened, json!({"botId":bot,"boardRevision":3}))
            .await?["ok"],
        false
    );
    let recent = result(
        &mut peer,
        "bots.items.owner.show",
        json!({"botId":bot,"item":1,"limit":1}),
    )
    .await?;
    assert_eq!(
        recent["events"][0]["operation"]["change"]["kind"],
        "owner_comment"
    );
    let request_id = Uuid::new_v4();
    let stale =
        json!({"botId":bot,"requestId":request_id,"status":"working","items":["2:1","1:1"]});
    assert_eq!(peer.call(batch, stale).await?["ok"], false);
    let retry = || {
        RuntimeRequest::Bot(Box::new(Bot::BatchStatus {
            bot_id: bot,
            request_id,
            items: vec!["2:1".into(), "1:2".into()],
            status: ruca_remote::bots::Status::Working,
            note: None,
            reason: None,
        }))
    };
    let applied = inspect(Offer::read_file(&runtime)?, retry()).await?;
    assert_eq!(applied["result"]["boardRevision"], 6, "{applied}");
    assert_eq!(
        inspect(Offer::read_file(&runtime)?, retry()).await?["result"],
        applied["result"]
    );
    result(
        &mut peer,
        "bots.items.done",
        json!({"botId":bot,"item":1,"revision":3,"requestId":Uuid::new_v4()}),
    )
    .await?;
    result(
        &mut peer,
        "bots.items.cancel",
        json!({"botId":bot,"item":2,"revision":2,"requestId":Uuid::new_v4(),"reason":"duplicate"}),
    )
    .await?;
    let closed = result(&mut peer, board, json!({"botId":bot,"closedOnly":true})).await?;
    assert_eq!(closed["counts"]["closed"], 2);
    assert!(chats.history(selected, None, 2)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn group_order_and_empty_removal_preserve_history_and_ignore_delayed_edits() -> Result<()> {
    use ruca_remote::bot_admin::Command as Admin;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let member = register(&chats, tmp.path(), "team")?;
    let a = chats.create_group("first", &[member])?;
    let b = chats.create_group("second", &[member])?;
    let c = chats.create_group("third", &[member])?;
    let d = chats.create_group("fourth", &[member])?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for group in [&a, &b, &c, &d] {
        cmd.args(["--share-bot-group", &group.id]);
    }
    cmd.args(["--manage-bot-group", &b.id, "--annotate-bot-group", &c.id]);
    for group in [&a, &b, &c] {
        cmd.args(["--delete-empty-bot-group", &group.id, "1"]);
    }
    let runtime = profile.join("runtime");
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &runtime, None, &[])?;
    let mut peer = Peer::open(&runtime).await?;
    let order = "bots.groups.reorder";
    let remove = "bots.groups.delete";
    let approval = |id: &str| json!({"groupId":id,"revision":1});
    let ordered = RuntimeRequest::BotAdmin(Box::new(Admin::ReorderGroup {
        group_id: b.id.parse()?,
        revision: 1,
        sidebar_order: 0,
    }));
    let first = inspect(Offer::read_file(&runtime)?, ordered).await?;
    assert_eq!(first["result"]["sidebarOrder"], 0, "{first}");
    assert_eq!(first["result"]["revision"], 2);
    assert_eq!(
        result(&mut peer, "bots.groups.list", json!({})).await?["groups"][0]["id"],
        b.id
    );
    assert_eq!(chats.groups(None, 1)?[0].id, b.id);
    assert_eq!(chats.groups(Some(b.id.parse()?), 5)?.len(), 3);
    assert_eq!(
        peer.call(order, json!({"groupId":a.id,"revision":1,"sidebarOrder":2}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(peer.call(remove, approval(&b.id)).await?["ok"], false);
    assert_eq!(
        peer.call(remove, json!({"groupId":b.id,"revision":2}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(remove, approval(&d.id)).await?["error"]["code"],
        "permission_denied"
    );
    result(
        &mut peer,
        "bots.groups.send",
        json!({"groupId":c.id,"revision":1,"requestId":Uuid::new_v4(),"text":"keep this post"}),
    )
    .await?;
    assert_eq!(peer.call(remove, approval(&c.id)).await?["ok"], false);
    assert_eq!(
        chats.group_history(c.id.parse()?, None, None, 5)?[0].text,
        "keep this post"
    );
    let deleted = result(&mut peer, remove, approval(&a.id)).await?;
    assert_eq!(result(&mut peer, remove, approval(&a.id)).await?, deleted);
    assert_eq!(
        result(&mut peer, "bots.groups.list", json!({})).await?["groups"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(chats.new_group_room(a.id.parse()?, "no").is_err());
    assert!(chats.bot(member).is_ok());
    chats.new_group_room(d.id.parse()?, "empty but named")?;
    assert!(chats.delete_empty_group(d.id.parse()?, 1).is_err());
    Ok(())
}

#[tokio::test]
async fn session_start_and_removal_keep_independent_grants_and_recheck_usage_before_deleting()
-> Result<()> {
    use ruca_remote::bot_admin::Command as Admin;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let work = tmp.path().join("workspace");
    fs::create_dir(&work)?;
    fs::write(work.join("work.txt"), "keep my files")?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let owner = register(&chats, &work, "Owner")?;
    let board = register(&chats, &work, "Board")?;
    let unused = register(&chats, &work, "Unused")?;
    let newly_used = register(&chats, &work, "Changed")?;
    let reviewed = chats.review_bot_removal(unused)?;
    let changed = chats.review_bot_removal(newly_used)?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args([
        "--edit-bot-board",
        &owner.to_string(),
        "--share-bot-board",
        &board.to_string(),
        "--share-bot-board",
        &unused.to_string(),
        "--share-bot-profile",
        &unused.to_string(),
    ]);
    for approval in [&reviewed, &changed] {
        cmd.args([
            "--delete-empty-bot",
            &approval.bot_id.to_string(),
            &approval.revision,
        ]);
    }
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let new = "bots.session.start";
    let delete = "bots.delete";
    let key = Uuid::new_v4();
    let open = |bot| json!({"botId":bot,"requestId":key});
    let remove = json!({"botId":unused,"revision":reviewed.revision});
    assert_eq!(
        phone.call(new, open(owner)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        phone.call(delete, remove.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(new, open(board)).await?["error"]["code"],
        "permission_denied"
    );
    let new_session = || {
        RuntimeRequest::Bot(Box::new(Bot::NewSession {
            bot_id: owner,
            request_id: key,
        }))
    };
    let created = inspect(Offer::read_file(&link)?, new_session()).await?;
    assert_eq!(created["result"]["created"], true, "{created}");
    let id = serde_json::from_value(created["result"]["sessionId"].clone())?;
    assert!(chats.history(id, None, 1)?.is_empty());
    assert_eq!(chats.bot_threads(owner, None, 10)?.len(), 1);
    let retry = result(&mut peer, new, open(owner)).await?;
    assert_eq!(retry["replayed"], true);
    assert_eq!(retry["sessionId"], created["result"]["sessionId"]);
    assert_eq!(
        peer.call("agentSession.ensure", json!({"sessionId":id}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(delete, json!({"botId":owner,"revision":reviewed.revision}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            delete,
            json!({"botId":unused,"revision":reviewed.revision,"deleteFolder":true})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(delete, json!({"botId":unused,"revision":"wrong"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    chats.save_prompt(newly_used, "review", "preserve this")?;
    assert_eq!(
        peer.call(
            delete,
            json!({"botId":newly_used,"revision":changed.revision})
        )
        .await?["error"]["code"],
        "bot_changed"
    );
    assert_eq!(chats.prompts(newly_used)?.len(), 1);
    let removal = RuntimeRequest::BotAdmin(Box::new(Admin::DeleteEmptyBot {
        bot_id: unused,
        revision: reviewed.revision,
    }));
    let receipt = inspect(Offer::read_file(&link)?, removal).await?;
    assert_eq!(receipt["result"]["deleted"], true, "{receipt}");
    assert_eq!(receipt["result"]["folderDeleted"], false);
    assert_eq!(result(&mut peer, delete, remove).await?["replayed"], true);
    assert_eq!(
        result(&mut peer, "bots.roster", json!({})).await?["bots"],
        json!([])
    );
    assert_eq!(
        result(&mut peer, "bots.list", json!({})).await?["bots"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(fs::read_to_string(work.join("work.txt"))?, "keep my files");
    Ok(())
}
