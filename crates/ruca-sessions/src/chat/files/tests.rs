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
    let odd = file(&chats, chat, &name(" 표 \"1\".`x "));
    assert_eq!(
        (pdf.about.as_str(), odd.name.as_str()),
        ("PDF, 6 B", "표 _1_._x")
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
    for cut in [10, 30, plain.len()] {
        assert_eq!(title(&plain[..cut]).as_deref(), Some("Read it"));
    }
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
    chats.discard_unused_attachment(chat, unused.id).unwrap();
    assert!(!Path::new(&unused.path).exists());
    assert!(Path::new(&used.path).exists());
    chats.remove_attachment(chat, used.id, false).unwrap();
    // With the chat's last file goes its folder.
    let of_chat = Path::new(&used.path).ancestors().nth(2).unwrap();
    assert!(of_chat.ends_with(chat.to_string()) && !of_chat.exists());
}

#[test]
fn going_back_takes_the_files_of_later_messages_only() {
    let root = tempfile::tempdir().unwrap();
    let (chats, chat) = chats(root.path());
    let [kept, back, later, steered] =
        ["kept", "back", "later", "steered"].map(|name| file(&chats, chat, name));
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
    // The conversation starts again, as Claude has nothing of it on disk.
    let clear = "INSERT INTO chat_context_clears VALUES('r',?,'v',?)";
    let table = "CREATE TABLE IF NOT EXISTS chat_context_clears(request TEXT PRIMARY KEY,
        chat TEXT NOT NULL,version TEXT NOT NULL,after_turn INTEGER NOT NULL)";
    chats.db.execute_batch(table).unwrap();
    chats
        .db
        .execute(clear, params![chat.to_string(), two - 1])
        .unwrap();

    let shown = chats.review_rewind(chat, two).unwrap();
    assert_eq!((shown.files, shown.pictures, shown.later), (2, 0, 2));
    chats.rewind(&shown).unwrap();
    assert_eq!(stored(&chats, chat), [kept.id]);
    assert!(Path::new(&kept.path).exists());
    for gone in [back, later, steered] {
        assert!(!Path::new(&gone.path).exists(), "{}", gone.name);
    }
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
    let others = [
        Provider::Gemini,
        Provider::Copilot,
        Provider::OpenCode,
        Provider::Codex,
    ];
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
    let rules = granted(Provider::OpenCode).pop().unwrap();
    let rules: Value = serde_json::from_str(&rules).unwrap();
    assert_eq!(
        rules,
        json!({"external_director?":{format!("{own}/*"):"allow"}})
    );

    // The user's own rules stay, before ours: the last one that fits decides.
    let rules = open_code(r#"{"external_directory":"ask","webfetch":"deny"}"#, "/f").unwrap();
    let mine = r#","external_director?":{"/f/*":"allow"}}"#;
    assert!(rules.ends_with(mine), "{rules}");
    let rules: Value = serde_json::from_str(&rules).unwrap();
    assert_eq!(
        (&rules["external_directory"], &rules["webfetch"]),
        (&json!("ask"), &json!("deny"))
    );
    assert_eq!(open_code("\"allow\"", "/f"), None);
}

#[test]
fn a_folder_that_no_option_can_name_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let odd = root.path().join("a [b]");
    fs::create_dir(&odd).unwrap();
    let (chats, chat) = chats(&odd);
    let id = attachments::store(&chats.db, chat, "a", b"a").unwrap();
    let error = chats.lay_file(chat, id).unwrap_err().to_string();
    assert!(error.contains("no file can be attached"), "{error}");
    let mut cmd = Command::new(OsStr::new("claude"));
    chats.grant_files(&mut cmd, Provider::Claude, chat);
    assert_eq!(cmd.get_args().len(), 0);
}
