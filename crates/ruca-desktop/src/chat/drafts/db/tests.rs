use super::*;
use std::{fs, path::PathBuf};

fn draft(text: &str, pieces: &[Piece]) -> Option<Draft> {
    Some(Draft {
        id: Uuid::new_v4(),
        text: text.into(),
        pieces: pieces.to_vec(),
    })
}

fn piece(about: &str, bytes: Option<Vec<u8>>) -> Piece {
    Piece {
        id: Uuid::new_v4(),
        about: about.into(),
        bytes: bytes.map(Into::into),
    }
}

/// Bytes that are no text, with `mark` all over them.
fn picture(mark: &str, size: usize) -> Vec<u8> {
    let mut bytes = vec![0xff];
    while bytes.len() < size {
        bytes.extend_from_slice(mark.as_bytes());
        bytes.push(0);
    }
    bytes
}

fn file(profile: &Path) -> PathBuf {
    profile.join(DIRECTORY).join(FILE)
}

fn has(profile: &Path, mark: &str) -> bool {
    let bytes = fs::read(file(profile)).unwrap();
    let mark = mark.as_bytes();
    bytes.windows(mark.len()).any(|part| part == mark)
}

#[test]
fn what_is_attached_is_gone_from_the_file_with_its_draft() {
    let mark = "private-picture";
    let key = Key([1; 32]);
    type End = fn(Database, &Path, Key, Option<String>, Option<Draft>);
    let ends: [(&str, End); 5] = [
        ("sent or emptied", |mut db, _, key, version, _| {
            db.change(key, version.as_deref(), None).unwrap();
        }),
        ("taken off", |mut db, _, key, version, draft| {
            let draft = Draft {
                pieces: vec![],
                ..draft.unwrap()
            };
            db.change(key, version.as_deref(), Some(&draft)).unwrap();
        }),
        ("switched off", |db, profile, _, _, _| {
            drop(db);
            Database::erase(profile).unwrap();
        }),
        ("too old", |db, profile, _, _, _| {
            db.db.execute("UPDATE drafts SET modified=0", []).unwrap();
            drop(db);
            Database::start(profile, false).unwrap();
        }),
        // An earlier Ruca keeps the row without its text.
        ("sent by an earlier Ruca", |db, _, _, _, _| {
            let sent = "INSERT OR REPLACE INTO drafts(scope,version,modified,body)
                SELECT scope,'other',modified,NULL FROM drafts";
            db.db.execute(sent, []).unwrap();
        }),
    ];
    for (how, end) in ends {
        let root = tempfile::tempdir().unwrap();
        let mut db = Database::start(root.path(), true).unwrap();
        let draft = draft("look", &[piece("{}", Some(picture(mark, 90_000)))]);
        let saved = db.change(key, None, draft.as_ref()).unwrap();
        assert!(!saved.left_out && has(root.path(), mark));
        assert_eq!(db.read(key).unwrap().draft, draft);
        end(db, root.path(), key, saved.version, draft);
        assert!(!has(root.path(), mark), "{how}");
        for extra in ["-journal", "-wal"] {
            let extra = root.path().join(DIRECTORY).join(format!("{FILE}{extra}"));
            assert!(!extra.exists(), "{how}");
        }
    }
}

#[test]
fn an_earlier_ruca_reads_and_writes_the_same_file() {
    let root = tempfile::tempdir().unwrap();
    let (old, new) = (Key([1; 32]), Key([2; 32]));
    // As it made the file.
    drop(open(root.path()).unwrap());
    let raw = Connection::open(file(root.path())).unwrap();
    raw.execute_batch(
        "DROP TABLE drafts; DROP TABLE attached;
        CREATE TABLE drafts(
          scope BLOB PRIMARY KEY NOT NULL, version TEXT NOT NULL, modified INTEGER NOT NULL, body TEXT
        );",
    )
    .unwrap();
    let write = "INSERT OR REPLACE INTO drafts(scope,version,modified,body) VALUES(?,?,?,?)";
    let version = Uuid::new_v4();
    let there = params![old.0.as_slice(), version.to_string(), now(), "from before"];
    raw.execute(write, there).unwrap();

    let mut db = Database::start(root.path(), false).unwrap();
    let read = db.read(old).unwrap();
    assert_eq!(read.version, Some(version.to_string()));
    let kept = read.draft.unwrap();
    // The ID is the same each time, or the draft could be sent twice.
    assert_eq!((kept.id, kept.text.as_str()), (version, "from before"));

    let picture = piece("{}", Some(picture("picture", 10)));
    let draft = draft("from now", std::slice::from_ref(&picture));
    db.change(new, None, draft.as_ref()).unwrap();
    let seen = "SELECT version,body FROM drafts WHERE scope=?";
    let seen: (String, String) = raw
        .query_row(seen, [new.0.as_slice()], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(seen.1, "from now");
    // It changes the text, and what it does not know of stays.
    let changed = params![new.0.as_slice(), "later", now(), "changed there"];
    raw.execute(write, changed).unwrap();
    let kept = db.read(new).unwrap().draft.unwrap();
    assert_eq!(kept.text, "changed there");
    assert_eq!(kept.pieces, [picture]);
    // A draft it sent is a row without a body, which is no draft and in nobody's way.
    let sent = params![new.0.as_slice(), "sent", now(), None::<String>];
    raw.execute(write, sent).unwrap();
    assert_eq!(db.read(new).unwrap().draft, None);
    db.change(new, None, draft.as_ref()).unwrap();
}

#[test]
fn what_has_no_room_or_is_private_is_left_out_and_said() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Database::start(root.path(), true).unwrap();
    let big = MAX_ATTACHED as usize * 2 / 3;
    let first = draft("first", &[piece("{}", Some(picture("one", big)))]);
    let one = db.change(Key([1; 32]), None, first.as_ref()).unwrap();
    assert!(!one.left_out);
    let small = piece("{}", Some(picture("small", 100)));
    let second = draft(
        "second",
        &[piece("{}", Some(picture("two", big))), small.clone()],
    );
    let two = db.change(Key([2; 32]), None, second.as_ref()).unwrap();
    assert!(two.left_out);
    // The first draft is whole, and of the second there is all that fits.
    assert_eq!(db.read(Key([1; 32])).unwrap().draft, first);
    let kept = db.read(Key([2; 32])).unwrap().draft.unwrap();
    assert_eq!((kept.text.as_str(), kept.pieces), ("second", vec![small]));
    db.change(Key([1; 32]), one.version.as_deref(), None)
        .unwrap();
    let two = db
        .change(Key([2; 32]), two.version.as_deref(), second.as_ref())
        .unwrap();
    assert!(!two.left_out);
    assert_eq!(db.read(Key([2; 32])).unwrap().draft, second);

    for private in [
        piece("{}", Some(b"OPENAI_API_KEY=synthetic".to_vec())),
        piece(r#"{"file":{"path":"/project/.env.local"}}"#, None),
        // JSON writes the quotes of a note with a backslash.
        piece(
            r#"{"picture":{"notes":[[[0,0,1,1],"\"api_key\": \"synthetic\""]]}}"#,
            None,
        ),
    ] {
        let draft = draft("third", &[private]);
        let saved = db.change(Key([3; 32]), None, draft.as_ref()).unwrap();
        assert!(saved.left_out);
        let kept = db.read(Key([3; 32])).unwrap();
        assert!(kept.draft.unwrap().pieces.is_empty());
        db.change(Key([3; 32]), saved.version.as_deref(), None)
            .unwrap();
    }
    assert!(!has(root.path(), "synthetic") && !has(root.path(), ".env.local"));
}

#[test]
fn words_that_move_take_their_pictures_along_and_leave_newer_ones_where_they_are() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Database::start(root.path(), true).unwrap();
    let [one, two, three] = [1, 2, 3].map(|n| Key([n; 32]));
    let big = MAX_ATTACHED as usize * 2 / 3;
    let first = draft("text", &[piece("{}", Some(picture("one", big)))]);
    let saved = db.change(one, None, first.as_ref()).unwrap();
    // There is no room for a second copy.
    let from = [(one, saved.version)];
    let saved = db.change_from(two, None, first.as_ref(), &from).unwrap();
    assert!(!saved.left_out);
    assert_eq!(db.read(two).unwrap().draft, first);
    assert_eq!(db.read(one).unwrap().draft, None);

    // Another window has written there since.
    let old = [(two, saved.version.clone())];
    let newer = draft("newer", &first.as_ref().unwrap().pieces);
    db.change(two, saved.version.as_deref(), newer.as_ref())
        .unwrap();
    let words = draft("text", &[]);
    db.change_from(three, None, words.as_ref(), &old).unwrap();
    assert_eq!(db.read(two).unwrap().draft, newer);
    assert_eq!(db.read(three).unwrap().draft, words);
}

#[test]
fn a_note_that_changes_does_not_write_the_picture_again() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Database::start(root.path(), true).unwrap();
    let mut piece = piece("before", Some(picture("one", 100)));
    let first = draft("text", std::slice::from_ref(&piece));
    let saved = db.change(Key([1; 32]), None, first.as_ref()).unwrap();
    piece.about = "after".into();
    let bytes = piece.bytes.take();
    let second = draft("text", std::slice::from_ref(&piece));
    db.change(Key([1; 32]), saved.version.as_deref(), second.as_ref())
        .unwrap();
    let kept = db.read(Key([1; 32])).unwrap().draft.unwrap();
    assert_eq!(kept.pieces[0].about, "after");
    assert_eq!(kept.pieces[0].bytes, bytes);
}

#[test]
fn how_a_new_chat_is_set_up_goes_with_its_words() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Database::start(root.path(), true).unwrap();
    let (key, other) = (Key([1; 32]), Key([2; 32]));
    let bot = piece(super::super::BOT, None);
    let choice = |model: &str| Piece {
        id: Uuid::nil(),
        about: format!(r#"{{"choice":{{"model":"{model}"}}}}"#),
        bytes: None,
    };
    let first = draft("words", &[bot.clone(), choice("model-one")]);
    let saved = db.change(key, None, first.as_ref()).unwrap();
    assert!(!saved.left_out);
    db.change(other, None, draft("", &[choice("alone")]).as_ref())
        .unwrap();
    // Each new chat has its own, and only the last choice is there.
    let second = draft("words", &[bot.clone(), choice("model-two")]);
    let version = saved.version.as_deref();
    db.change(key, version, second.as_ref()).unwrap();
    assert_eq!(db.read(key).unwrap().draft, second);
    assert!(!has(root.path(), "model-one") && has(root.path(), "alone"));
    // A window that did not see this one replaces nothing.
    let stale = db.change(key, version, first.as_ref());
    assert_eq!(stale, Err(Error::Changed));

    db.forget(key).unwrap();
    db.forget(other).unwrap();
    assert!(!has(root.path(), "model-two") && !has(root.path(), "alone"));
}

#[test]
fn new_chats_without_words_take_no_room_from_words() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Database::start(root.path(), true).unwrap();
    let choice = Piece {
        id: Uuid::nil(),
        about: "{}".into(),
        bytes: None,
    };
    let none = [choice.clone(), piece(super::super::BOT, None)];
    let mut add = |key: u8, text: &str, pieces: &[Piece]| {
        db.change(Key([key; 32]), None, draft(text, pieces).as_ref())
            .map(|_| ())
    };
    for key in 0..MAX_ROWS as u8 {
        add(key, "", &none).unwrap();
    }
    assert_eq!(add(200, "", &none), Err(Error::Full));
    for key in 0..MAX_ROWS as u8 - 1 {
        add(128 + key, "words", std::slice::from_ref(&choice)).unwrap();
    }
    let file = "a file alone counts as words";
    db.change(
        Key([255; 32]),
        None,
        draft("", &[piece(file, None)]).as_ref(),
    )
    .unwrap();
    let full = db.change(Key([99; 32]), None, draft("words", &[]).as_ref());
    assert_eq!(full, Err(Error::Changed), "its row is there");
    db.forget(Key([99; 32])).unwrap();
    let full = db.change(Key([99; 32]), None, draft("words", &[]).as_ref());
    assert_eq!(full, Err(Error::Full));
}

#[test]
fn a_clock_that_was_set_back_makes_no_draft_old() {
    let root = tempfile::tempdir().unwrap();
    let key = Key([1; 32]);
    let mut db = Database::start(root.path(), true).unwrap();
    db.change(key, None, draft("later", &[]).as_ref()).unwrap();
    db.db
        .execute("UPDATE drafts SET modified=modified+?", [KEEP * 100])
        .unwrap();
    let mut db = Database::start(root.path(), false).unwrap();
    assert!(db.read(key).unwrap().draft.is_some());
    let modified: i64 = db
        .db
        .query_row("SELECT modified FROM drafts", [], |r| r.get(0))
        .unwrap();
    assert!(modified <= now());
}

#[test]
fn reconnect_rebases_nested_file_picks_and_requires_fresh_consent() -> std::io::Result<()> {
    use crate::chat::drafts::{About, Way};
    use ruca_workspace::reconnect::WorkspaceMove;
    let temp = tempfile::tempdir()?;
    let profile = temp.path();
    let old = profile.join("old");
    let new = profile.join("new");
    let tab = Uuid::new_v4();
    let mut db = Database::start(profile, false).unwrap();
    let key = |path: &Path| Key::new(&path.join("nested"), None, Some(tab), None);
    let file = |path: PathBuf| {
        About::File {
            path: path.display().to_string(),
            way: Some((Way::Contents, "approval".into())),
        }
        .piece(Uuid::new_v4(), None)
    };
    let outside = file(profile.join("external.txt"));
    let saved = draft("write", &[file(old.join("README.md")), outside.clone()]);
    db.change(key(&old), None, saved.as_ref()).unwrap();
    let relocate = |to: &Path| {
        let paths = [
            WorkspaceMove {
                from: old.clone(),
                to: to.to_owned(),
            },
            WorkspaceMove {
                from: old.join("nested"),
                to: to.join("nested"),
            },
        ];
        reconnect_drafts(profile, &paths, &[(1, tab)], &[], false, |_| Ok(()))
    };
    assert!(relocate(&profile.join(".ssh/project")).is_err());
    assert_eq!(db.read(key(&old)).unwrap().draft, saved);
    relocate(&new)?;
    let restored = db.read(key(&new)).unwrap().draft.unwrap();
    match restored.pieces[0].read().unwrap() {
        About::File { path, way } => {
            assert_eq!(Path::new(&path), new.join("README.md"));
            assert!(way.is_none());
        }
        _ => panic!("missing file"),
    }
    assert_eq!(restored.pieces[1], outside);
    assert!(db.read(key(&old)).unwrap().draft.is_none());
    Ok(())
}
