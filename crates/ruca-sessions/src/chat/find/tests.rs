use super::*;
use crate::Store;

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    id: Uuid,
    other: Uuid,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let id = chats.create(root.path(), Provider::Codex)?;
        let other = chats.create(root.path(), Provider::Codex)?;
        Ok(Self {
            root,
            chats,
            id,
            other,
        })
    }
    fn row(&self, id: Uuid, prompt: &str, answer: &str, state: &str) -> io::Result<u64> {
        self.chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,?,?,1)",
                params![
                    id.to_string(),
                    Uuid::new_v4().to_string(),
                    prompt,
                    answer,
                    state
                ],
            )
            .map_err(db_err)?;
        Ok(self.chats.db.last_insert_rowid() as u64)
    }
    fn turn(&self, prompt: &str, answer: &str) -> io::Result<u64> {
        self.row(self.id, prompt, answer, "completed")
    }
    fn search(&self, request: &Request) -> io::Result<Value> {
        self.chats.find_messages(self.id, request)
    }
}

fn query(text: &str) -> Request {
    Request {
        query: text.into(),
        ..Default::default()
    }
}

#[test]
fn counts_and_navigates_stored_messages_across_sparse_turn_pages() -> io::Result<()> {
    let f = Fixture::new()?;
    f.chats.configure_vault_search(false)?;
    let first = f.turn("old NEEDLE", "a needle, then a Needle")?;
    f.row(f.other, "needle", "needle", "completed")?;
    let middle = f.turn("second prompt", "not a hit")?;
    let last = f.turn("final question", "needle")?;
    let mut request = query("needle");
    request.range = Some(middle..=last);
    request.anchor = Some(middle);
    let page = f.search(&request)?;
    assert_eq!(page["totalMatches"], 4);
    assert_eq!(page["before"], 3);
    assert_eq!(page["covered"].as_array().unwrap().len(), 4);
    assert_eq!(page["covered"][0]["count"], 0);
    assert_eq!(page["covered"][3]["count"], 1);
    assert_eq!(page["covered"][3]["startIndex"], 3);
    assert_eq!(page["match"]["sequence"], last);
    assert_eq!(page["match"]["index"], 3);
    assert_eq!(page["match"]["part"], "answer");
    request.anchor = Some(last + 1);
    assert_eq!(f.search(&request)?["match"]["turn"], first);
    request.index = Some(2);
    let pick = f.search(&request)?;
    assert_eq!(pick["match"]["itemId"], item_id(first, true));
    assert_eq!(pick["match"]["occurrence"], 1);
    assert_eq!(pick["match"]["index"], 2);
    assert_eq!(pick["match"]["historyBefore"], first + 1);
    request.index = Some(4);
    assert!(f.search(&request)?["match"].is_null());
    request.range = None;
    request.limit = Some(2);
    let page = f.search(&request)?;
    assert_eq!(page["nextBefore"], middle);
    assert_eq!(page["before"], 3);
    request.before = Some(middle);
    let older = f.search(&request)?;
    assert_eq!(older["covered"].as_array().unwrap().len(), 2);
    assert_eq!(older["covered"][0]["sequence"], first);
    assert_eq!(older["covered"][1]["startIndex"], 1);
    assert_eq!(older["totalMatches"], 4);
    assert_eq!(older["before"], 0);
    assert!(older["nextBefore"].is_null());
    assert!(!f.chats.search_status()?.initialized);
    Ok(())
}

#[test]
fn unicode_offsets_reopen_the_original_part_and_rendered_highlight() -> io::Result<()> {
    let f = Fixture::new()?;
    let answer = "앞😀 **한글** 그리고 [두 번째](https://never-find-this.invalid) `🙂`";
    f.turn("İ😀 한글", answer)?;
    let mut request = query("한글");
    let prompt = f.search(&request)?;
    assert_eq!(prompt["match"]["offset"], 7);
    assert_eq!(prompt["match"]["endOffset"], 13);
    assert_eq!(prompt["match"]["startUtf16"], 4);
    assert_eq!(prompt["match"]["endUtf16"], 6);
    request.index = Some(1);
    let reply = f.search(&request)?;
    let hit = &reply["match"];
    assert_eq!(hit["offset"], 10);
    assert_eq!(hit["endOffset"], 16);
    assert_eq!(hit["startUtf16"], 6);
    assert_eq!(hit["endUtf16"], 8);
    assert_eq!(hit["displayStartUtf16"], 4);
    assert_eq!(hit["displayEndUtf16"], 6);
    let emoji = f.search(&query("🙂"))?;
    let from = emoji["match"]["offset"].as_u64().unwrap() as usize;
    let to = emoji["match"]["endOffset"].as_u64().unwrap() as usize;
    assert_eq!(&answer[from..to], "🙂");
    assert_eq!(f.search(&query("i"))?["match"]["endOffset"], 2);
    assert_eq!(f.search(&query("never-find-this"))?["totalMatches"], 0);
    let phrase = f.search(&query("한글 그리고 두 번째"))?;
    assert_eq!(phrase["totalMatches"], 1);
    assert!(!phrase.to_string().contains("한글"));
    Ok(())
}

#[test]
fn folding_is_opt_in_literal_and_non_overlapping() -> io::Result<()> {
    let f = Fixture::new()?;
    f.turn("“ΟΣ” and it’s, aAaAa [.*]", "\"οσ\" and it's")?;
    for text in ["\"ος\"", "it's", "it’s"] {
        let mut req = query(text);
        assert!(f.search(&req)?["totalMatches"].as_u64().unwrap() <= 1);
        req.fold_search_variants = true;
        assert_eq!(f.search(&req)?["totalMatches"], 2, "{text}");
    }
    assert_eq!(f.search(&query("aa"))?["totalMatches"], 2);
    assert_eq!(f.search(&query("[.*]"))?["totalMatches"], 1);
    assert_eq!(f.search(&query("\0"))?["totalMatches"], 0);
    Ok(())
}

#[test]
fn clear_hides_old_context_and_excludes_drafts_active_turns_and_metadata() -> io::Result<()> {
    let f = Fixture::new()?;
    f.turn("token old", "token")?;
    f.chats
        .db
        .execute(
            "UPDATE chats SET thread=? WHERE id=?",
            params![Uuid::new_v4().to_string(), f.id.to_string()],
        )
        .map_err(db_err)?;
    let target = Target::capture(&f.chats, f.id)?;
    let version = f.chats.chat_context(f.id)?.version.unwrap();
    f.chats.clear_chat_context(f.id, &version, Uuid::new_v4())?;
    let after = f.turn(
        "new body",
        "[visible](https://token.invalid) ![token](hidden.png)\n\n<!-- token -->\n\n$token$",
    )?;
    f.chats.db.execute("UPDATE turns SET error='token',steps='do not decode token',image_ids='token' WHERE number=?",[after]).map_err(db_err)?;
    f.chats.queue_add(f.id, "token pending".into())?;
    f.row(f.id, "token new", "token live", "running")?;
    assert_eq!(target.find(&f.chats, &query("token"))?["totalMatches"], 0);
    let mut current = query("visible");
    current.range = Some(0..=after + 20);
    let output = f.search(&current)?;
    assert_eq!(output["totalMatches"], 1);
    assert_eq!(output["match"]["turn"], after);
    assert_eq!(output["covered"].as_array().unwrap().len(), 2);
    assert_eq!(output["before"], 0);
    assert!(!output.to_string().contains("token"));
    Ok(())
}

#[test]
fn first_only_wraps_and_never_certifies_an_incomplete_or_failed_scan() -> io::Result<()> {
    let f = Fixture::new()?;
    let first = f.turn("target", "irrelevant")?;
    let second = f.turn("other", "target")?;
    let mut request = query("target");
    request.anchor = Some(second + 1);
    request.first_only = true;
    let quick = f.search(&request)?;
    assert_eq!(quick["complete"], false);
    assert_eq!(quick["totalMatches"], 0);
    assert_eq!(quick["match"]["sequence"], first);
    assert_eq!(quick["match"]["index"], -1);
    assert_eq!(quick["covered"], json!([]));
    f.chats
        .db
        .execute(
            "UPDATE turns SET prompt=CAST(X'ff' AS TEXT) WHERE number=?",
            [first],
        )
        .map_err(db_err)?;
    request.anchor = Some(second);
    assert_eq!(f.search(&request)?["match"]["sequence"], second);
    request.first_only = false;
    assert!(f.search(&request).is_err());
    Ok(())
}

#[test]
fn covered_windows_are_bounded_while_hits_beyond_the_preview_remain_navigable() -> io::Result<()> {
    let f = Fixture::new()?;
    let long = "x".repeat(80 * 1024);
    f.turn("start", &format!("{long}needle"))?;
    for _ in 0..105 {
        f.turn("other", "")?;
    }
    let mut request = query("needle");
    request.range = Some(0..=500);
    let output = f.search(&request)?;
    assert_eq!(output["match"]["offset"], long.len());
    assert_eq!(output["before"], 1);
    assert_eq!(output["covered"].as_array().unwrap().len(), 100);
    request.before = output["nextBefore"].as_u64();
    let earlier = f.search(&request)?;
    assert_eq!(earlier["before"], 0);
    assert_eq!(earlier["covered"].as_array().unwrap().len(), 7);
    assert_eq!(earlier["covered"][1]["count"], 1);
    for limit in [0, 101] {
        request.limit = Some(limit);
        assert_eq!(
            f.search(&request).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    for text in ["".to_string(), "가".repeat(683)] {
        assert!(f.search(&query(&text)).is_err());
    }
    assert_eq!(f.search(&query(&"a".repeat(2048)))?["totalMatches"], 0);
    Ok(())
}

#[test]
fn find_target_does_not_move_to_another_account_or_workspace() -> io::Result<()> {
    let f = Fixture::new()?;
    f.chats.add_account(Provider::Codex, "work", None)?;
    let native = f
        .chats
        .create_with_account(f.root.path(), Provider::Codex, Some("work"))?;
    f.row(native, "selection", "", "completed")?;
    let grant = Target::capture(&f.chats, native)?;
    assert_eq!(
        grant.find(&f.chats, &query("selection"))?["totalMatches"],
        1
    );
    f.chats.remove_account(Provider::Codex, "work")?;
    f.chats.add_account(Provider::Codex, "work", None)?;
    assert!(grant.find(&f.chats, &query("selection")).is_err());
    let direct = Target::capture(&f.chats, f.id)?;
    let other = tempfile::tempdir()?;
    f.chats
        .db
        .execute(
            "UPDATE chats SET cwd=? WHERE id=?",
            params![
                serde_json::to_vec(other.path().as_os_str())?,
                f.id.to_string()
            ],
        )
        .map_err(db_err)?;
    assert!(direct.find(&f.chats, &query("selection")).is_err());
    Ok(())
}

#[test]
fn markdown_boundaries_block_matches_without_shifting_rendered_offsets() -> io::Result<()> {
    let f = Fixture::new()?;
    let body = "one\n\nneedle🙂![hidden](image.png)second<!--hidden-->third\nfourth";
    f.turn("prompt", body)?;
    for (needle, display) in [
        ("needle", 3usize),
        ("second", 11),
        ("third", 17),
        ("fourth", 23),
    ] {
        let reply = f.search(&query(needle))?;
        let hit = &reply["match"];
        let source = body.find(needle).unwrap();
        assert_eq!(reply["totalMatches"], 1, "{needle}");
        assert_eq!(hit["offset"], source);
        assert_eq!(hit["endOffset"], source + needle.len());
        assert_eq!(hit["startUtf16"], body[..source].encode_utf16().count());
        assert_eq!(hit["displayStartUtf16"], display, "{needle}");
        assert_eq!(
            hit["displayEndUtf16"],
            display + needle.encode_utf16().count()
        );
    }
    for query_text in ["oneneedle", "🙂second", "secondthird", "hidden"] {
        assert_eq!(
            f.search(&query(query_text))?["totalMatches"],
            0,
            "{query_text}"
        );
    }
    assert_eq!(f.search(&query("third fourth"))?["totalMatches"], 1);
    Ok(())
}

#[test]
fn inline_code_and_entities_map_back_to_their_original_byte_spans() -> io::Result<()> {
    let f = Fixture::new()?;
    let body = "앞말 `가\r\n나🙂` 뒤 &amp; 끝";
    f.turn("prompt", body)?;
    let mut rendered = String::new();
    for event in pulldown_cmark::Parser::new(body) {
        if let pulldown_cmark::Event::Text(text) | pulldown_cmark::Event::Code(text) = event {
            rendered.push_str(&text);
        }
    }
    for (needle, expected) in [("나🙂", "나🙂"), ("가 나", "가\r\n나"), ("&", "&amp;")] {
        let reply = f.search(&query(needle))?;
        let hit = &reply["match"];
        let start = hit["offset"].as_u64().unwrap() as usize;
        let end = hit["endOffset"].as_u64().unwrap() as usize;
        assert_eq!(&body[start..end], expected, "{reply}");
        assert_eq!(hit["startUtf16"], body[..start].encode_utf16().count());
        assert_eq!(hit["endUtf16"], body[..end].encode_utf16().count());
        if let Some(visible) = rendered.find(needle) {
            let position = rendered[..visible].encode_utf16().count();
            assert_eq!(hit["displayStartUtf16"], position);
            assert_eq!(
                hit["displayEndUtf16"],
                position + needle.encode_utf16().count()
            );
        }
    }
    Ok(())
}
