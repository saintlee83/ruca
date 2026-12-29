use super::*;

/// A profile with the search on, and the copy with it.
fn profile() -> io::Result<(tempfile::TempDir, Store, Chats)> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    chats.configure_vault_search(true)?;
    chats.search_outside(true)?;
    Ok((root, store, chats))
}

fn session(id: &str, updated_ms: u64, said: &[(bool, &str)]) -> Session {
    let said = said.iter().map(|(user, text)| (*user, (*text).to_owned()));
    Session {
        path: format!("/agent/{id}.jsonl"),
        stamp: (1, updated_ms as i64),
        agent: "claude".into(),
        session: id.into(),
        cwd: "/work".into(),
        held: false,
        updated_ms,
        modified_ms: updated_ms,
        about: id.to_uppercase(),
        said: Some(said.collect()),
    }
}

fn copy(chats: &Chats) -> Outside {
    chats.outside().unwrap().unwrap()
}

fn sessions(copy: &Outside, query: &str, newest: bool) -> Vec<String> {
    let found = copy.find(query, newest).unwrap();
    found.into_iter().map(|found| found.session).collect()
}

/// Whether any file of the profile has the text.
fn on_disk(store: &Store, text: &str) -> bool {
    fs::read_dir(&store.root).unwrap().flatten().any(|entry| {
        let bytes = fs::read(entry.path()).unwrap_or_default();
        bytes
            .windows(text.len())
            .any(|part| part.eq_ignore_ascii_case(text.as_bytes()))
    })
}

#[test]
fn a_session_is_found_by_what_was_said_in_it() -> io::Result<()> {
    let (_root, store, chats) = profile()?;
    let mut copy = copy(&chats);
    let sizes = copy.add(vec![
        session("a", 1, &[(true, "A discount of ten"), (false, "Noted")]),
        session(
            "b",
            2,
            &[(false, "No \"discount\" OR other rule here, discount")],
        ),
        session("c", 3, &[(true, "Something else")]),
    ])?;
    assert_eq!(sizes.unwrap()[0], 22);
    assert_eq!(chats.outside_messages()?, Some(4));
    assert_eq!(sessions(&copy, "discount", true), ["b", "a"]);
    // Nothing of the words is an operator.
    assert_eq!(sessions(&copy, "\"discount\" OR other", false), ["b"]);
    assert!(sessions(&copy, "discount OR else", false).is_empty());
    let found = &copy.find("discount", true)?[1];
    let shown = copy.show(found, "discount")?.unwrap();
    assert_eq!((shown.user, shown.about.as_str()), (true, "A"));
    assert_eq!(shown.excerpt, "A discount of ten");
    assert_eq!(shown.place, "/work");
    assert!(copy.place([("/work", "/real")])?);
    assert_eq!(copy.find("discount", true)?[1].place, "/real");

    // The search of the chats, which hosts and an earlier Ruca have, knows nothing of it.
    let request = serde_json::from_value(serde_json::json!({"query":"discount"}))?;
    assert_eq!(
        chats.runtime_search(request, None)?["hits"],
        serde_json::json!([])
    );
    assert_eq!(chats.vault_search_status()?["messagesIndexed"], 0);
    let file = fs::metadata(store.root.join(FILE))?;
    assert!(file.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(file.permissions().mode() & 0o077, 0);
    }
    Ok(())
}

#[test]
fn credentials_are_not_copied() -> io::Result<()> {
    let (_root, store, chats) = profile()?;
    let text = "Deploy with ghp_abcdefghijklmnopqrstuvwxyz0123456789 today";
    copy(&chats).add(vec![session("a", 1, &[(true, text)])])?;
    assert_eq!(sessions(&copy(&chats), "deploy", true), ["a"]);
    assert!(!on_disk(&store, "ghp_"));
    Ok(())
}

#[test]
fn a_file_that_changed_has_only_its_new_text() -> io::Result<()> {
    let (_root, store, chats) = profile()?;
    let mut copy = copy(&chats);
    let changes = "SELECT total_changes()";
    let mut said = vec![(true, "first"); 100];
    copy.add(vec![session("a", 1, &said)])?;
    let before: u64 = copy.db.query_row(changes, [], |r| r.get(0)).unwrap();
    said.push((false, "third party"));
    copy.add(vec![session("a", 2, &said)])?;
    let after: u64 = copy.db.query_row(changes, [], |r| r.get(0)).unwrap();
    assert!(after - before < 50, "{}", after - before);
    assert_eq!(sessions(&copy, "third", true), ["a"]);

    // Taken back, and gone on another way.
    copy.add(vec![session(
        "a",
        3,
        &[(true, "first"), (true, "second"), (false, "zebra")],
    )])?;
    assert!(sessions(&copy, "third", true).is_empty());
    assert!(!on_disk(&store, "third party"));
    let shown = copy.show(&copy.find("second", true)?[0], "second")?;
    assert!(shown.unwrap().user);
    // A damaged file leaves what is here.
    let mut damaged = session("a", 4, &[]);
    damaged.said = None;
    assert_eq!(copy.add(vec![damaged])?, Some(vec![16]));
    assert_eq!(copy.files()?["/agent/a.jsonl"].stamp, (1, 4));
    assert_eq!(sessions(&copy, "zebra", true), ["a"]);

    // Of a little, nothing is left at once, and nothing waits for the index to be written anew.
    assert!(!on_disk(&store, "third"));
    copy.place([("/work", "/real")])?;
    let known = copy.files()?;
    assert!(copy.remove(known.values())?);
    assert!(copy.files()?.is_empty() && sessions(&copy, "first", true).is_empty());
    assert!(!marked(&copy.db).unwrap());
    assert!(!on_disk(&store, "zebra") && !on_disk(&store, "/real"));
    check(&copy);
    Ok(())
}

fn check(copy: &Outside) {
    copy.db
        .execute_batch("INSERT INTO said(said) VALUES('integrity-check')")
        .unwrap();
}

#[test]
fn the_words_of_much_text_go_too_when_ruca_was_closed_before_that() -> io::Result<()> {
    let (_root, store, chats) = profile()?;
    let long = |word: &str| format!("{word} {}", "word ".repeat(LITTLE as usize / 4));
    let (zebra, quagga) = (long("zebra"), long("quagga"));
    let mut open = copy(&chats);
    open.add(vec![
        session("a", 1, &[(true, &zebra)]),
        session("b", 1, &[(true, &quagga)]),
        session("c", 1, &[(true, "okapi")]),
    ])?;
    // One is deleted, and another is taken back or is Ruca's now.
    open.remove([&open.files()?["/agent/a.jsonl"]])?;
    open.add(vec![session("b", 2, &[])])?;
    assert!(on_disk(&store, "zebra") && on_disk(&store, "quagga"));
    drop(open);
    // The next one goes on with it, and ends it.
    let mut open = copy(&chats);
    assert!(open.forget()?);
    assert!(!on_disk(&store, "zebra") && !on_disk(&store, "quagga"));
    assert!(!marked(&open.db).unwrap());
    assert_eq!(sessions(&open, "okapi", true), ["c"]);
    // From there on, little goes at once again.
    open.remove(open.files()?.values())?;
    assert!(!on_disk(&store, "okapi"));
    check(&open);
    Ok(())
}

#[test]
fn a_terminal_hit_opens_on_the_same_word_prefix() -> io::Result<()> {
    let (_root, _store, chats) = profile()?;
    let mut copy = copy(&chats);
    copy.add(vec![
        session(
            "a",
            1,
            &[(true, "여름날 할인을"), (false, "여름 할인을 적용")],
        ),
        session("b", 2, &[(true, "여름 추가할인")]),
    ])?;
    let query = "여름 할인";
    assert_eq!(sessions(&copy, query, false), ["a"]);
    let found = &copy.find(query, true)?[0];
    let hit = copy.show(found, query)?.unwrap();
    assert!(!hit.user);
    assert_eq!(hit.excerpt, "여름 할인을 적용");
    assert!(sessions(&copy, "여름 OR 할인", true).is_empty());
    Ok(())
}

#[test]
fn hangul_is_found_in_whichever_form_it_was_written() -> io::Result<()> {
    let (_root, _store, chats) = profile()?;
    let mut copy = copy(&chats);
    // As a Mac's disk has the name, and as it is typed.
    let (parts, whole) = ("\u{1112}\u{116c}\u{110b}\u{1174}", "\u{d68c}\u{c758}");
    copy.add(vec![
        session("a", 1, &[(true, &format!("Read {parts}.md"))]),
        session("b", 2, &[(true, &format!("Read {whole}.md"))]),
    ])?;
    for query in [parts, whole] {
        assert_eq!(sessions(&copy, query, true), ["b", "a"]);
    }
    Ok(())
}

#[test]
fn of_two_files_of_a_session_the_one_written_last_counts() -> io::Result<()> {
    let (_root, _store, chats) = profile()?;
    let mut copy = copy(&chats);
    let mut second = session("a", 2, &[(true, "discount")]);
    second.path += ".new";
    second.about = "new".into();
    copy.add(vec![session("a", 1, &[(true, "discount")]), second])?;
    let found = copy.find("discount", false)?;
    assert_eq!(found.len(), 1);
    assert_eq!(copy.show(&found[0], "discount")?.unwrap().about, "new");

    // The session does not have the words any more, whatever became of the other file.
    let mut third = session("a", 3, &[(true, "zebra")]);
    third.path += ".newer";
    third.modified_ms = 1;
    copy.add(vec![third])?;
    assert!(copy.find("discount", false)?.is_empty());
    assert_eq!(sessions(&copy, "zebra", true), ["a"]);
    Ok(())
}

#[test]
fn a_match_is_shown_as_its_session_is_by_then() -> io::Result<()> {
    let (_root, _store, chats) = profile()?;
    let mut copy = copy(&chats);
    copy.add(vec![session("a", 1, &[(true, "a discount"), (true, "x")])])?;
    let found = copy.find("discount", false)?.remove(0);
    let shown = |copy: &Outside| {
        let shown = copy.show(&found, "discount").unwrap();
        shown.map(|shown| (shown.user, shown.excerpt))
    };
    assert_eq!(shown(&copy), Some((true, "a discount".into())));
    // Said elsewhere now, then not at all.
    copy.add(vec![session(
        "a",
        2,
        &[(true, "x"), (false, "no discount")],
    )])?;
    assert_eq!(shown(&copy), Some((false, "no discount".into())));
    copy.add(vec![session("a", 3, &[(true, "x"), (false, "y")])])?;
    assert_eq!(shown(&copy), None);
    // Another file of it is the last one by now.
    let mut second = session("a", 4, &[(true, "the discount")]);
    second.path += ".new";
    copy.add(vec![second])?;
    assert_eq!(shown(&copy), Some((true, "the discount".into())));
    copy.remove(copy.files()?.values())?;
    assert_eq!(shown(&copy), None);
    Ok(())
}

#[test]
fn it_leaves_the_disk_with_the_search_and_ends_the_work_on_it() -> io::Result<()> {
    let (_root, store, chats) = profile()?;
    let long = "zebra ".repeat(200_000);
    type Way = fn(&Chats) -> io::Result<()>;
    let ways: [Way; 3] = [
        |chats| chats.search_outside(false),
        |chats| chats.clear_search_index(),
        |chats| chats.configure_vault_search(false).map(|_| ()),
    ];
    for way in ways {
        chats.configure_vault_search(true)?;
        chats.search_outside(true)?;
        let mut working = copy(&chats);
        assert!(working.begin(&store)?);
        assert!(!copy(&chats).begin(&store)?, "two at once");
        working.add(vec![session("a", 1, &[(true, &long)])])?;
        assert!(on_disk(&store, "zebra"));
        way(&store.chats()?)?;
        assert!(!on_disk(&store, "zebra"));
        assert!(fs::metadata(store.root.join(FILE))?.len() < 64 << 10);
        assert!(chats.outside()?.is_none());
        // Also when the user wants another one at once.
        chats.configure_vault_search(true)?;
        chats.search_outside(true)?;
        assert_eq!(working.add(vec![session("a", 1, &[(true, "x")])])?, None);
        assert_eq!(chats.outside_messages()?, Some(0));
        chats.search_outside(false)?;
    }
    Ok(())
}

#[test]
fn it_is_there_only_with_the_search_and_a_damaged_one_can_be_cleared() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    assert!(chats.search_outside(true).is_err());
    chats.configure_vault_search(true)?;
    // The search alone does not begin it.
    assert!(chats.outside()?.is_none() && !store.root.join(FILE).exists());
    chats.search_outside(true)?;
    copy(&chats).add(vec![session("a", 1, &[(true, "zebra")])])?;

    // An earlier Ruca turns the search off and knows nothing of the copy.
    chats
        .db
        .execute("UPDATE chat_search_control SET enabled=0", [])
        .map_err(db_err)?;
    assert!(chats.outside()?.is_none());
    assert!(!on_disk(&store, "zebra"));

    // Ruca was closed, or a search still read, when the file was to be cut.
    let end = "PRAGMA secure_delete=OFF; UPDATE consent SET epoch=NULL; DROP TABLE said";
    for again in [false, true] {
        chats.configure_vault_search(true)?;
        chats.search_outside(true)?;
        let mut copy = copy(&chats);
        copy.add(vec![session("a", 1, &[(true, &"zebra ".repeat(2000))])])?;
        copy.db.execute_batch(end).unwrap();
        assert!(on_disk(&store, "zebra"));
        if again {
            chats.search_outside(true)?;
        } else {
            assert!(chats.outside()?.is_none());
        }
        assert!(!on_disk(&store, "zebra"));
    }

    chats.configure_vault_search(true)?;
    fs::write(store.root.join(FILE), "zebra ".repeat(2000))?;
    let error = chats.outside().err().unwrap();
    assert!(damaged(&error), "{error}");
    chats.clear_search_index()?;
    assert!(!on_disk(&store, "zebra") && chats.outside()?.is_none());
    chats.search_outside(true)?;
    assert_eq!(chats.outside_messages()?, Some(0));
    Ok(())
}
