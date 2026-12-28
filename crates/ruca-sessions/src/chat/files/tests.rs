use super::*;
use crate::{Store, chat::mentions};
use rusqlite::params;
use std::ffi::OsStr;

fn chats(root: &Path) -> (Chats, Uuid) {
    let chats = Store::at(&root.join("profile")).unwrap().chats().unwrap();
    let chat = chats.create(root, Provider::Claude).unwrap();
    (chats, chat)
}

fn file(chats: &Chats, chat: Uuid, name: &str) -> Attached {
    let id = attachments::store(&chats.db, chat, name, b"%PDF\0\xff").unwrap();
    chats.lay_file(chat, id).unwrap()
}

fn asked(chats: &Chats, chat: Uuid, prompt: &str) -> u64 {
    let sql = "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'completed',1)";
    let session = Uuid::new_v4().to_string();
    let values = params![chat.to_string(), session, prompt];
    chats.db.execute(sql, values).unwrap();
    chats.db.last_insert_rowid() as u64
}

fn stored(chats: &Chats, chat: Uuid) -> Vec<Uuid> {
    let mut ids: Vec<_> = chats
        .attachments(chat)
        .unwrap()
        .iter()
        .map(|a| a.id)
        .collect();
    ids.sort();
    ids
}

#[test]
fn a_message_is_told_apart_from_the_lines_about_its_files() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let pdf = file(&chats, chat, "My (final) report.pdf");
    let given = " 표 \"1\".`x\u{2028}y\u{202e}z\u{e0041}\u{2029}a\nb\u{7} ";
    let odd = file(&chats, chat, &name(given));
    assert_eq!(
        (pdf.about.as_str(), odd.name.as_str()),
        ("PDF, 6 B", "표 _1_._x_y_z__a_b_")
    );
    assert_eq!(fs::read(&pdf.path).unwrap(), b"%PDF\0\xff");
    let target = mentions::Target::Chat(chat);
    let mention = mentions::Mention::new("X", target, "ruca-session").unwrap();
    let mention = [mention];
    let both = [pdf.clone(), odd];
    let body = "Read @\"X\"\n\nand this";
    let sent = format!("{body}{}{}", mentions::notes(&mention), notes(&both));
    assert_eq!(split(&sent).1, both);
    assert_eq!(mentions::split(&sent), (body, mention.to_vec()));
    assert_eq!(notes(&[]), "");

    // A title can be made from a part of the message, and a message can be only its files.
    let title = |text: &str| crate::chat::vault_titles::display_title(text);
    let plain = format!("Read it{}", notes(&both));
    for cut in [21, 30, plain.len()] {
        assert_eq!(title(&plain[..cut]).as_deref(), Some("Read it"));
    }
    // A link that names a skill for Codex, but no other text.
    let named = "Use [$a:b](/a long/way/SKILL.md) and [$c](x) for [$A],[b](c), [$a b](c) and [$d](";
    let told = "Use $a:b and $c for [$A],[b](c), [$a b](c) and [$d](";
    assert_eq!(title(named).as_deref(), Some(told));
    let only = notes(&both);
    for only in [&only, only.trim(), &only[..60]] {
        assert_eq!(title(only).as_deref(), Some("My (final) report.pdf"));
    }
    assert_eq!(split(&only), ("", both.to_vec()));
    assert_eq!(split(only.trim()), ("", both.to_vec()));

    // What Ruca did not write is shown as it stands.
    let other = plain.replace(DIRECTORY, "elsewhere");
    let more = format!("{plain}\nAnd this");
    for text in [body, "", "a\n\n", &other, &more] {
        assert_eq!(split(text), (text, vec![]));
    }
}

#[cfg(unix)]
#[test]
fn a_copy_is_private_and_goes_with_its_attachment() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let (used, unused) = (file(&chats, chat, "a.bin"), file(&chats, chat, "b.bin"));
    for path in Path::new(&used.path).ancestors().take(4) {
        let mode = path.metadata().unwrap().permissions().mode() & 0o777;
        let private = if path.is_file() { 0o600 } else { 0o700 };
        assert_eq!(mode, private, "{}", path.display());
    }
    chats.discard_unused_attachment(chat, unused.id).unwrap();
    assert!(!Path::new(&unused.path).exists());
    let text = format!("Read{}", notes(std::slice::from_ref(&used)));
    for sent in [true, false] {
        let queued = (!sent).then(|| chats.queue_add(chat, text.clone()).unwrap());
        let number = sent.then(|| asked(&chats, chat, &text));
        // The sender lets go of what a failed send left, but not of what was sent after all.
        chats.discard_unused_attachment(chat, used.id).unwrap();
        assert!(Path::new(&used.path).exists(), "{sent}");
        if let Some(number) = number {
            let sql = "DELETE FROM turns WHERE number=?";
            chats.db.execute(sql, [number]).unwrap();
        }
        if let Some(queued) = queued {
            let refused = chats.remove_attachment(chat, used.id, false).unwrap_err();
            assert!(refused.to_string().contains("queued prompt"), "{refused}");
            chats
                .queue_edit(chat, queued.id, queued.revision, None)
                .unwrap();
        }
    }
    // It went with the message that nobody sent.
    assert!(stored(&chats, chat).is_empty());
    // With the chat's last file goes its folder.
    let of_chat = Path::new(&used.path).ancestors().nth(2).unwrap();
    assert!(of_chat.ends_with(chat.to_string()) && !of_chat.exists());
}

#[test]
fn going_back_takes_the_files_of_later_messages_only() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let [kept, back, later, steered, answered] =
        ["kept", "back", "later", "steered", "answered"].map(|name| file(&chats, chat, name));
    let with = |files: &[&Attached]| {
        let files: Vec<_> = files.iter().map(|&file| file.clone()).collect();
        format!("Read{}", notes(&files))
    };
    asked(&chats, chat, &with(&[&kept]));
    let two = asked(&chats, chat, &with(&[&back]));
    let three = asked(&chats, chat, &with(&[&later, &kept]));
    let steps = json!([
        {"action":"Steered","target":with(&[&steered]),"steer":{"images":[],"after":0}},
        // The agent opened it: no message of this turn has it.
        {"action":"Read","target":kept.path}
    ]);
    let sql = "UPDATE turns SET steps=? WHERE number=?";
    chats
        .db
        .execute(sql, params![steps.to_string(), three])
        .unwrap();
    // One went with the answer to a question of the last turn.
    let sql = "INSERT INTO chat_asks(item,chat,session,created,label,state,said)
        SELECT 'i',chat,session,1,'Q?','done',? FROM turns WHERE number=?";
    let said = with(&[&answered]);
    chats.db.execute(sql, params![said, three]).unwrap();
    // The conversation starts again, as Claude has nothing of it on disk.
    let clear = "INSERT INTO chat_context_clears VALUES('r',?,'v',?)";
    let table = "CREATE TABLE IF NOT EXISTS chat_context_clears(request TEXT PRIMARY KEY,
        chat TEXT NOT NULL,version TEXT NOT NULL,after_turn INTEGER NOT NULL)";
    chats.db.execute_batch(table).unwrap();
    chats
        .db
        .execute(clear, params![chat.to_string(), two - 1])
        .unwrap();

    // The answer belongs to the message itself here, and to a later one below.
    let place = "UPDATE chat_context_clears SET after_turn=?";
    chats.db.execute(place, [two]).unwrap();
    let shown = chats.review_rewind(chat, three).unwrap();
    assert_eq!((shown.files, shown.answered, shown.later), (1, 1, 1));
    chats.db.execute(place, [two - 1]).unwrap();
    let shown = chats.review_rewind(chat, two).unwrap();
    assert_eq!((shown.files, shown.answered), (3, 0));
    assert_eq!((shown.pictures, shown.later), (0, 2));
    chats.rewind(&shown).unwrap();
    assert_eq!(stored(&chats, chat), [kept.id]);
    // The copies wait, also for days, until the rewind can't be undone any more.
    let old = "UPDATE chat_attachments SET updated=1";
    chats.db.execute(old, []).unwrap();
    chats.tidy_files();
    let undo = chats.rewind_undo(chat).unwrap().unwrap();
    chats.undo_rewind(&undo, None).unwrap();
    chats.tidy_files();
    assert_eq!(stored(&chats, chat).len(), 5);
    for back in [&kept, &back, &later, &steered, &answered] {
        assert!(Path::new(&back.path).exists(), "{}", back.name);
    }
    let shown = chats.review_rewind(chat, two).unwrap();
    chats.rewind(&shown).unwrap();
    super::super::rewind::end(&chats.db, &chat.to_string()).unwrap();
    chats.tidy_files();
    assert_eq!(stored(&chats, chat), [kept.id]);
    assert!(Path::new(&kept.path).exists());
    for gone in [back, later, steered, answered] {
        assert!(!Path::new(&gone.path).exists(), "{}", gone.name);
    }
}

#[test]
fn the_file_of_an_answer_is_found_without_going_through_the_turns() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let answered = file(&chats, chat, "a.pdf");
    let turn = asked(&chats, chat, "Go on");
    let sql = "INSERT INTO chat_asks(item,chat,session,created,label,state,said)
        SELECT 'i',chat,session,1,'Q?','done',? FROM turns WHERE number=?";
    let said = notes(std::slice::from_ref(&answered));
    chats.db.execute(sql, params![said, turn]).unwrap();
    // Whoever goes through the steps fails at these.
    let sql = "UPDATE turns SET steps='{' WHERE number=?";
    chats.db.execute(sql, [turn]).unwrap();
    let old = "UPDATE chat_attachments SET updated=1";
    chats.db.execute(old, []).unwrap();
    let (chat, id) = (chat.to_string(), answered.id.to_string());
    assert!(!chats.forget_unsent(&chat, &id).unwrap());
}

#[test]
fn what_was_stored_before_the_computer_slept_can_still_be_sent() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let [sent, gone] = ["sent", "gone"].map(|name| file(&chats, chat, name));
    let old = "UPDATE chat_attachments SET updated=1";
    chats.db.execute(old, []).unwrap();
    chats.renew_attachments(chat, &[sent.id]).unwrap();
    // A clean-up that found it old just before.
    let forget = |file: &Attached| chats.forget_unsent(&chat.to_string(), &file.id.to_string());
    assert!(!forget(&sent).unwrap() && forget(&gone).unwrap());
    assert_eq!(stored(&chats, chat), [sent.id]);
    // A message must not name a file that is not there.
    let both = [sent.id, gone.id];
    assert!(chats.renew_attachments(chat, &both).is_err());
}

#[test]
fn what_went_into_a_turn_is_found_without_reading_what_the_others_did() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let sent = file(&chats, chat, "a.pdf");
    let picture = attachments::store(&chats.db, chat, "a.png", b"a").unwrap();
    let steps = json!([{"action":"Steered","target":notes(std::slice::from_ref(&sent)),
        "steer":{"images":[picture],"after":0}}]);
    // Whoever goes through all of them fails at these.
    for steps in ["{", &steps.to_string(), "{"] {
        let turn = asked(&chats, chat, "Go on");
        let sql = "UPDATE turns SET steps=? WHERE number=?";
        chats.db.execute(sql, params![steps, turn]).unwrap();
    }
    for id in [sent.id, picture] {
        assert!(attachments::in_use(&chats.db, chat, id, true).unwrap());
        // To take a file out of the history, only what still waits keeps it.
        assert!(!attachments::in_use(&chats.db, chat, id, false).unwrap());
    }
    let unused = attachments::store(&chats.db, chat, "b", b"b").unwrap();
    assert!(!attachments::in_use(&chats.db, chat, unused, true).unwrap());
}

#[test]
fn a_file_stored_for_a_message_that_never_came_goes_after_a_day() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let store = |name: &str| {
        let id = chats.attachment_to_send(chat, name, 1).unwrap().id;
        chats.attachment_append(chat, id, 0, b"a").unwrap();
        chats.attachment_commit(chat, id).unwrap();
        id
    };
    let laid = |name: &str| chats.lay_file(chat, store(name)).unwrap();
    let with = |file: &Attached| notes(std::slice::from_ref(file));
    let [asks, back, queued, answered, steered, gone, copied] = [
        "asks", "back", "queued", "answered", "steered", "gone", "copied",
    ]
    .map(laid);
    let [pictured, waits, lost, new, text] = ["1.png", "2.png", "lost", "new", "text"].map(store);
    let first = asked(&chats, chat, &with(&asks));
    let sql = "INSERT INTO chat_asks(item,chat,session,created,label,state,said)
        SELECT 'i',chat,session,1,'Q?','done',? FROM turns WHERE number=?";
    chats
        .db
        .execute(sql, params![with(&answered), first])
        .unwrap();
    let steps =
        json!([{"action":"Steered","target":with(&steered),"steer":{"images":[],"after":0}}]);
    let sql = "UPDATE turns SET steps=?,image_ids=? WHERE number=?";
    let images = json!([pictured]).to_string();
    chats
        .db
        .execute(sql, params![steps.to_string(), images, first])
        .unwrap();
    // A rewind took this one away, and can still be undone.
    let last = asked(&chats, chat, &with(&back));
    let clear = "CREATE TABLE IF NOT EXISTS chat_context_clears(request TEXT PRIMARY KEY,
        chat TEXT NOT NULL,version TEXT NOT NULL,after_turn INTEGER NOT NULL)";
    chats.db.execute_batch(clear).unwrap();
    let clear = "INSERT INTO chat_context_clears VALUES('r',?,'v',?)";
    let place = params![chat.to_string(), first];
    chats.db.execute(clear, place).unwrap();
    let shown = chats.review_rewind(chat, last).unwrap();
    chats.rewind(&shown).unwrap();
    let waiting = chats.queue_add(chat, with(&queued)).unwrap();
    let sql = "UPDATE chat_prompts SET image_ids=?";
    chats.db.execute(sql, [json!([waits]).to_string()]).unwrap();
    // Drafts have these, one of which has its copy on the disk too.
    for id in [copied.id, text] {
        chats.attachment_drafted(chat, id).unwrap();
    }
    // What another program stores for a message of its own waits as long as it likes.
    let kept = attachments::store(&chats.db, chat, "kept", b"a").unwrap();
    let old = "UPDATE chat_attachments SET updated=1 WHERE id!=?";
    chats.db.execute(old, [new.to_string()]).unwrap();

    let marked = || -> u64 {
        let sql = "SELECT count(*) FROM chat_unsent_files";
        chats.db.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    assert_eq!(marked(), 12);
    chats.tidy_unsent_files().unwrap();
    let mut left = [
        asks.id,
        queued.id,
        answered.id,
        steered.id,
        pictured,
        waits,
        new,
        kept,
        copied.id,
        text,
    ];
    left.sort();
    assert_eq!(stored(&chats, chat), left);
    assert!(!left.contains(&lost) && !Path::new(&gone.path).exists());
    for kept in [&asks, &back, &queued, &answered, &steered, &copied] {
        assert!(Path::new(&kept.path).exists(), "{}", kept.name);
    }
    // What was sent is not looked for again.
    assert_eq!(marked(), 3);
    assert!(chats.attachment_drafted(chat, lost).is_err());
    chats
        .queue_delete(chat, waiting.id, waiting.revision)
        .unwrap();
    let undo = chats.rewind_undo(chat).unwrap().unwrap();
    chats.undo_rewind(&undo, None).unwrap();
    assert!(stored(&chats, chat).contains(&back.id));
}

#[test]
fn each_agent_gets_the_folder_of_the_chat_and_no_other() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let granted = |agent| {
        let mut cmd = Command::new("agent");
        chats.grant_files(&mut cmd, agent, chat);
        let words = cmd
            .get_args()
            .chain(cmd.get_envs().flat_map(|(_, value)| value));
        words
            .map(|word| word.to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let others = [Provider::Gemini, Provider::Copilot, Provider::Codex];
    for agent in others {
        assert!(granted(agent).is_empty(), "{agent:?}");
    }
    let early = granted(Provider::Claude);
    let path = file(&chats, chat, "a.pdf").path;
    let own = Path::new(&path)
        .ancestors()
        .nth(2)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(own.ends_with(&chat.to_string()));
    // A message sent into the turn can have the first file.
    assert_eq!(granted(Provider::Claude), early);
    #[cfg(unix)]
    assert_eq!(early, ["--allowedTools", &format!("Read(/{own}/**)")]);
    assert_eq!(granted(Provider::Gemini), ["--include-directories", own]);
    assert_eq!(granted(Provider::Copilot), ["--add-dir", own]);
    assert!(granted(Provider::Codex).is_empty());
}

#[test]
fn open_code_gets_the_folder_only_where_the_users_own_rules_are_no_stricter() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let granted = |own: Option<&OsStr>, config: &str| {
        let mut cmd = Command::new("opencode");
        // As the user's login shell gave it.
        match own {
            Some(own) => cmd.env("OPENCODE_PERMISSION", own),
            None => cmd.env_remove("OPENCODE_PERMISSION"),
        };
        chats.grant_open_code(&mut cmd, chat, || Ok(Some(config.to_owned())));
        let rules = cmd.get_envs().next().unwrap().1;
        rules.map(OsStr::to_owned)
    };
    // Not one with no file, which need not be asked for its settings either.
    assert_eq!(granted(None, "{}"), None);
    let path = file(&chats, chat, "a.pdf").path;
    let own = Path::new(&path).ancestors().nth(2).unwrap();
    let ours = json!({format!("{}/*", own.display()): "allow"});
    let ours = format!("\"external_director?\":{ours}}}");
    let rules = |own: &str, config: &str| {
        let rules = granted(Some(own.as_ref()), config);
        rules.unwrap().into_string().unwrap()
    };
    assert_eq!(granted(None, "{}").unwrap(), *format!("{{{ours}"));
    // The last rule that fits decides, so the user's stay in their order, and stay at all.
    let order = r#"{"bash":{"rm *":"ask","*":"deny"},"a":"deny"}"#;
    let open = order.strip_suffix('}').unwrap();
    assert_eq!(rules(order, "{}"), format!("{open},{ours}"));
    let allows = [
        r#"{"permission":"allow"}"#,
        r#"{"permission":{"external_directory":{"*":"allow"},"notes_*":"deny","bash":"ask"}}"#,
    ];
    for config in allows {
        assert_eq!(rules("{}", config), format!("{{{ours}"), "{config}");
    }
    let stricter = [
        r#"{"permission":"ask"}"#,
        r#"{"permission":{"*":"deny","read":"allow"}}"#,
        r#"{"permission":{"external_directory":"deny"}}"#,
        r#"{"permission":{"external_directory":{"*":"ask","/out/*":"allow"}}}"#,
        r#"{"permission":{"external_*":"ask"}}"#,
        "what it says of an error",
    ];
    for config in stricter {
        assert_eq!(rules(order, config), order, "{config}");
    }
    for odd in ["\"allow\"", "[1", r#"{"external_director?":"deny"}"#] {
        assert_eq!(rules(odd, "{}"), odd);
    }
    #[cfg(unix)]
    {
        let odd: &OsStr = std::os::unix::ffi::OsStrExt::from_bytes(b"{\"bash\":\"deny\"}\xff");
        assert_eq!(granted(Some(odd), "{}").unwrap(), odd);
    }
}

#[test]
fn a_copy_that_no_message_ever_had_goes_after_a_day() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let [sent, lost, new] = ["sent", "lost", "new"].map(|name| file(&chats, chat, name));
    asked(
        &chats,
        chat,
        &format!("Read{}", notes(std::slice::from_ref(&sent))),
    );
    // One that a client keeps for a later message has no copy.
    let kept = attachments::store(&chats.db, chat, "a", b"a").unwrap();
    for id in [sent.id, lost.id, kept] {
        let old = "UPDATE chat_attachments SET updated=1 WHERE id=?";
        chats.db.execute(old, [id.to_string()]).unwrap();
    }
    chats.tidy_files();
    let mut left = [sent.id, new.id, kept];
    left.sort();
    assert_eq!(stored(&chats, chat), left);
    assert!(Path::new(&sent.path).exists() && Path::new(&new.path).exists());
    assert!(!Path::new(&lost.path).exists());
}

#[test]
fn what_is_read_of_a_message_has_the_names_of_its_files_only_where_it_has_no_words() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let both = ["a.pdf", "b.zip"].map(|name| file(&chats, chat, name));
    let (told, only) = (format!("Read it{}", notes(&both)), notes(&both));
    for sent in [&told, &only] {
        asked(&chats, chat, sent);
        chats.queue_add(chat, sent.clone()).unwrap();
    }
    let hits = |query| {
        let found = chats.search(query, None, None, None, 9).unwrap();
        let request = crate::chat::find::Request {
            query: query.to_owned(),
            ..Default::default()
        };
        let in_chat = chats.find_messages(chat, &request).unwrap();
        (found.hits.len(), in_chat["totalMatches"].as_u64().unwrap())
    };
    assert_eq!((hits("own tools"), hits("b.zip")), ((0, 0), (1, 1)));
    let words = json!(["Read it", "a.pdf, b.zip"]);
    let prompts = |rows: Value| {
        let rows = rows.as_array().unwrap().iter();
        let mut prompts: Vec<_> = rows.map(|row| row["prompt"].clone()).collect();
        prompts.sort_by_key(|prompt| prompt != "Read it");
        json!(prompts)
    };
    let (history, queue) = (
        chats.history(chat, None, 9).unwrap(),
        chats.queue_list(chat).unwrap(),
    );
    assert_eq!(prompts(json!(history)), words);
    assert_eq!(prompts(json!(queue)), words);
    let paired = chats.paired_messages(chat, 9).unwrap();
    let paired: Vec<_> = paired
        .iter()
        .map(|turn| json!({"prompt": turn.prompt}))
        .collect();
    assert_eq!(prompts(json!(paired)), words);
    let scope = crate::chat::vault::HandoffScope::Full;
    let handoff = chats.handoff_snapshot(chat, scope).unwrap().snapshot;
    let handoff = fs::read_to_string(handoff).unwrap();
    assert!(
        handoff.contains("a.pdf, b.zip") && !handoff.contains("[Ruca "),
        "{handoff}"
    );
    // The agent still gets them.
    assert!(history.iter().all(|turn| split(&turn.prompt).1 == both));
}

#[test]
fn an_edit_by_who_was_not_shown_the_files_keeps_them() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let one = [file(&chats, chat, "a.pdf")];
    let target = mentions::Target::Chat(chat);
    let mention = [mentions::Mention::new("X", target, "ruca-session").unwrap()];
    let sent = format!("@\"X\"{}{}", mentions::notes(&mention), notes(&one));
    let id = chats.queue_add(chat, sent.clone()).unwrap().id;
    let edit = |revision, text: &str| {
        chats
            .queue_edit(chat, id, revision, Some(text.to_owned()))
            .unwrap();
        assert_eq!(stored(&chats, chat), [one[0].id]);
        chats.queue_list(chat).unwrap().remove(0).prompt
    };
    let more = format!("Ask @\"X\"{}{}", mentions::notes(&mention), notes(&one));
    assert_eq!(edit(1, "Ask @\"X\""), more);
    // As the desktop saves it.
    assert_eq!(edit(2, &sent), sent);
    let own = format!("Nobody{}", notes(&one));
    assert_eq!(edit(3, "Nobody"), own);
    // One of only files is shown by their names, and these are not its words.
    assert_eq!(edit(4, notes(&one).trim()), notes(&one).trim());
    assert_eq!(edit(5, "a.pdf"), notes(&one).trim());
    assert_eq!(edit(6, "Nobody"), own);
}

#[test]
fn a_file_goes_with_the_queued_message_that_had_it() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let [shared, own] = ["shared", "own"].map(|name| file(&chats, chat, name));
    let both = format!("One{}", notes(&[shared.clone(), own.clone()]));
    let first = chats.queue_add(chat, both).unwrap();
    let line = notes(std::slice::from_ref(&shared));
    let second = chats.queue_add(chat, format!("Two{line}")).unwrap();
    // An edit elsewhere can take the line about it out.
    let less = Some(format!("One{line}"));
    chats.queue_edit(chat, first.id, 1, less).unwrap();
    assert_eq!(stored(&chats, chat), [shared.id]);
    chats.queue_edit(chat, first.id, 2, None).unwrap();
    assert_eq!(stored(&chats, chat), [shared.id]);
    // One that is refused lets go of nothing.
    assert!(chats.queue_edit(chat, second.id, 9, None).is_err());
    assert_eq!(stored(&chats, chat), [shared.id]);

    let editor = Uuid::new_v4();
    let action = crate::chat::queued::EditAction::Acquire;
    chats
        .queue_hold(chat, second.id, 1, editor, action)
        .unwrap();
    chats
        .queue_edit_held(chat, second.id, 1, editor, None)
        .unwrap();
    assert!(stored(&chats, chat).is_empty());
    assert!(!Path::new(&shared.path).exists());
}

#[test]
fn a_folder_that_no_option_can_name_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let odd = root.path().join("a [b]");
    fs::create_dir(&odd).unwrap();
    let (chats, chat) = chats(&odd);
    let id = attachments::store(&chats.db, chat, "a", b"a").unwrap();
    // Said as the file is chosen, before a message makes a chat for it.
    let refused = [
        chats.attachment_room().unwrap_err(),
        chats.lay_file(chat, id).unwrap_err(),
    ];
    for error in refused {
        assert!(
            error.to_string().contains("no file can be attached"),
            "{error}"
        );
    }
    let mut cmd = Command::new(OsStr::new("claude"));
    chats.grant_files(&mut cmd, Provider::Claude, chat);
    assert_eq!(cmd.get_args().len(), 0);
}

#[cfg(unix)]
#[test]
fn the_clean_up_deletes_nothing_behind_a_link() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let laid = file(&chats, chat, "a.pdf");
    let mine = root.path().join("mine");
    fs::create_dir_all(mine.join("photos/2026")).unwrap();
    let folder = root.path().join("profile/sessions").join(DIRECTORY);
    symlink(&mine, folder.join("link")).unwrap();
    chats.discard_unused_attachment(chat, laid.id).unwrap();
    assert!(!Path::new(&laid.path).exists());
    assert!(mine.join("photos/2026").exists());

    fs::remove_dir_all(&folder).unwrap();
    symlink(&mine, &folder).unwrap();
    chats.tidy_files();
    assert!(mine.join("photos/2026").exists());
}

#[test]
fn a_stored_file_can_go_along_again_and_stays_when_it_does_not() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    // Another program stores under a name of its own.
    let id = attachments::store(&chats.db, chat, "a \"b\"`.pdf", b"%PDF").unwrap();
    let line = chats.with_stored_files(chat, "", &[id]).unwrap();
    let file = split(&line).1.remove(0);
    assert_eq!((file.name.as_str(), file.id), ("a _b__.pdf", id));
    // An agent that may write anywhere can have changed its copy.
    fs::write(&file.path, "changed").unwrap();
    assert_eq!(chats.with_stored_files(chat, "", &[id]).unwrap(), line);
    assert_eq!(fs::read(&file.path).unwrap(), b"%PDF");
    let place = Path::new(&file.path).parent().unwrap();
    assert_eq!(fs::read_dir(place).unwrap().count(), 1);
    // Two can have one name, also the longest there is.
    let long = format!("{}ab.pdf", "한".repeat(83));
    let same = ["1", "2"]
        .map(|bytes| attachments::store(&chats.db, chat, &long, bytes.as_bytes()).unwrap());
    let both = split(&chats.with_stored_files(chat, "", &same).unwrap()).1;
    for (file, bytes) in both.iter().zip(["1", "2"]) {
        assert_eq!(file.name, long);
        assert_eq!(fs::read_to_string(&file.path).unwrap(), bytes);
        chats.remove_attachment(chat, file.id, false).unwrap();
    }
    // The message was not sent. What the user stored is not cleaned up for that.
    let old = "UPDATE chat_attachments SET updated=1";
    chats.db.execute(old, []).unwrap();
    chats.tidy_unsent_files().unwrap();
    chats.tidy_files();
    assert_eq!(stored(&chats, chat), [id]);
    assert!(Path::new(&file.path).exists());

    let part = chats.attachment_start(chat, "part", 2, None).unwrap().id;
    let other = chats.create(root.path(), Provider::Claude).unwrap();
    let elsewhere = attachments::store(&chats.db, other, "c", b"c").unwrap();
    let next = attachments::store(&chats.db, chat, "d", b"four").unwrap();
    let many: Vec<_> = (0..=MAX).map(|_| Uuid::new_v4()).collect();
    for (ids, why) in [
        (&[next, id, next][..], "different files"),
        (&many, "up to 16"),
        (&[next, part], "Commit the upload"),
        (&[next, elsewhere], "Unknown attachment"),
    ] {
        let refused = chats
            .with_stored_files(chat, "", ids)
            .unwrap_err()
            .to_string();
        assert!(refused.contains(why), "{refused}");
    }
    let long = "a".repeat(super::super::PROMPT_LIMIT + 1);
    let refused = chats.with_stored_files(chat, &long, &[next]).unwrap_err();
    assert!(refused.to_string().contains("128 KiB"), "{refused}");
    // Two bytes are claimed by the upload that is not finished.
    attachments::DISK.set(Some(attachments::SPARE + 5));
    let refused = chats.with_stored_files(chat, "", &[next]).unwrap_err();
    attachments::DISK.set(None);
    assert!(refused.to_string().contains("nearly full"), "{refused}");
    let of_chat = place.parent().unwrap();
    assert_eq!(fs::read_dir(of_chat).unwrap().count(), 1);
}
