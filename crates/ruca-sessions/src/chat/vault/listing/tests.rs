use super::*;

/// Chats of one message each, the first one the oldest.
fn chats(root: &Path, prompts: &[&str]) -> io::Result<(Chats, Vec<Uuid>)> {
    let chats = Store::at(&root.join("profile"))?.chats()?;
    let mut ids = Vec::new();
    for (at, prompt) in prompts.iter().enumerate() {
        let id = chats.create(root, Provider::Claude)?;
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'completed',?)",
                params![
                    id.to_string(),
                    Uuid::new_v4().to_string(),
                    prompt,
                    at as i64
                ],
            )
            .map_err(db_err)?;
        ids.push(id);
    }
    Ok((chats, ids))
}

fn found(listing: &Value) -> Vec<String> {
    let sessions = listing["sessions"].as_array().unwrap();
    let title = |item: &Value| item["title"].as_str().unwrap().to_owned();
    sessions.iter().map(title).collect()
}

#[test]
fn a_title_finds_the_chats_the_limit_leaves_out_and_the_rest_is_counted() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let prompts = [
        "Preis für 100% <b>",
        "<system-reminder>build</system-reminder>  PREIS   senken",
        "Fix the build",
        "Build again",
    ];
    let (chats, ids) = chats(root.path(), &prompts)?;
    let two = || json!({"limit": 2});
    let (listing, left_out) = chats.vault_titled(two(), None)?;
    assert_eq!(found(&listing), ["Build again", "Fix the build"]);
    assert_eq!(left_out, 2);
    assert_eq!(chats.vault_titled(json!({"limit": 4}), None)?.1, 0);
    assert_eq!(
        chats.vault_list(two(), None)?["sessions"],
        listing["sessions"]
    );

    // What is matched is the title as it is shown, in the order of the list.
    let titled = |words: &str| chats.vault_titled(two(), Some(words));
    assert_eq!(
        found(&titled(" preis ")?.0),
        ["PREIS senken", "Preis für 100% <b>"]
    );
    assert_eq!(found(&titled("Für 100% <B>")?.0), ["Preis für 100% <b>"]);
    assert!(found(&titled("%")?.0).len() == 1 && found(&titled("_")?.0).is_empty());
    assert_eq!(titled("build")?.1, 0);
    chats.change_title(ids[0], 0, titles::Change::Rename("The build of May".into()))?;
    let (listing, left_out) = titled("build")?;
    assert_eq!((found(&listing).len(), left_out), (2, 1));
    let every = json!({"limit": 2, "unlimited": true});
    let (listing, left_out) = chats.vault_titled(every, Some("build"))?;
    let expected = ["Build again", "Fix the build", "The build of May"];
    assert_eq!(
        (found(&listing), left_out),
        (expected.map(String::from).into(), 0)
    );
    assert!(found(&titled("preis für")?.0).is_empty());

    // The folder's own chats are never left out.
    let folder = root.path().canonicalize()?;
    let inside = json!({"limit": 1, "scopePaths": [folder], "scopeOnly": true});
    let (listing, left_out) = chats.vault_titled(inside, None)?;
    assert_eq!((found(&listing).len(), left_out), (4, 0));
    Ok(())
}

#[test]
fn messages_are_counted_and_the_search_generation_moves_with_the_index() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (chats, ids) = chats(root.path(), &["one", "two"])?;
    let count = |answer: &str| -> io::Result<Value> {
        chats
            .db
            .execute(
                "UPDATE turns SET answer=? WHERE chat=?",
                [answer, &ids[1].to_string()],
            )
            .map_err(db_err)?;
        Ok(chats.vault_list(json!({}), None)?["sessions"][0]["messageCount"].clone())
    };
    assert_eq!((count("")?, count("réponse")?), (json!(1), json!(2)));

    assert_eq!(chats.vault_search_generation()?, None);
    chats.configure_vault_search(true)?;
    let first = chats.vault_search_generation()?;
    assert_eq!(first, chats.vault_search_status()?["generation"].as_u64());
    count("other")?;
    let query = serde_json::from_value(json!({"query": "other"}))?;
    chats.local_vault_search(query)?;
    assert!(chats.vault_search_generation()? > first);
    chats.configure_vault_search(false)?;
    assert_eq!(chats.vault_search_generation()?, None);
    Ok(())
}
