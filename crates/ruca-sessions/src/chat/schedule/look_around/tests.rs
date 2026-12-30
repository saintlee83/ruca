//! No worker starts here. `tests/look_around.rs` runs a look with a fake agent.
use super::*;

pub(super) fn setup(provider: Provider) -> io::Result<(tempfile::TempDir, Chats, Uuid)> {
    let temp = tempfile::tempdir()?;
    let chats = crate::Store::at(&temp.path().join("profile"))?.chats()?;
    let bot = chats.register_bot(
        temp.path(),
        provider,
        bots::Role {
            name: "Scout".into(),
            purpose: "Watch this folder.".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    Ok((temp, chats, bot))
}

fn job(chats: &Chats, bot: Uuid) -> Schedule {
    chats.look_schedule(bot).unwrap().unwrap()
}

/// Claims the due look and ends its turn with `answer`, as its worker would.
fn looked(chats: &Chats, bot: Uuid, answer: &str) -> Uuid {
    let run = chats
        .claim_due(job(chats, bot).next_ms)
        .unwrap()
        .unwrap()
        .dispatch
        .chat
        .unwrap();
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,answer,created) VALUES(?,?,?,'completed',?,?)",
            params![run.to_string(), Uuid::new_v4().to_string(), PROMPT, answer, now()],
        )
        .unwrap();
    drop(
        chats
            .record_run_turn(run, run, chats.db.last_insert_rowid() as u64)
            .unwrap(),
    );
    run
}

fn reply(titles: &[&str]) -> String {
    let found: Vec<_> = titles
        .iter()
        .map(|title| serde_json::json!({"title":title,"why":"It is due.","ask":"Please do it."}))
        .collect();
    format!(
        "I read the notes.\n\n```json\n{}\n```",
        serde_json::json!({ "suggestions": found })
    )
}

fn titles(chats: &Chats, bot: Uuid) -> Vec<String> {
    let look = chats.look_around(bot).unwrap();
    look.suggestions.into_iter().map(|s| s.title).collect()
}

#[test]
fn looks_are_off_at_first_and_only_for_an_agent_that_can_be_held_to_reading() -> io::Result<()> {
    let (_temp, chats, bot) = setup(Provider::Codex)?;
    let look = chats.look_around(bot)?;
    assert!(look.schedule.is_none() && look.every.is_none() && look.last.is_none());
    let error = chats.look_now(bot, Path::new("/none")).unwrap_err();
    assert!(error.to_string().contains("Turn on"), "{error}");

    chats.set_look_around(bot, Some(Every::WhenAsked))?;
    assert_eq!(chats.look_around(bot)?.every, Some(Every::WhenAsked));
    // Ten years on, it still has not looked by itself.
    for years in [10, 11] {
        let at = now() + years * 366 * 86_400_000;
        assert!(chats.claim_due(at)?.is_none());
    }
    assert_eq!(chats.look_around(bot)?.every, Some(Every::WhenAsked));
    chats.set_look_around(bot, Some(Every::TwiceDaily))?;
    let look = chats.look_around(bot)?;
    assert_eq!(look.every, Some(Every::TwiceDaily));
    assert!(look.schedule.unwrap().next_ms < now() + 4 * 86_400_000);
    // It is no automation, and turned off unused it leaves the bot removable.
    assert!(chats.schedules(None)?.is_empty());
    chats.set_look_around(bot, None)?;
    assert!(chats.look_around(bot)?.every.is_none());
    assert!(chats.review_bot_removal(bot)?.empty);

    for provider in [Provider::Gemini, Provider::OpenCode, Provider::Copilot] {
        let (_temp, chats, bot) = setup(provider)?;
        assert!(chats.set_look_around(bot, Some(Every::Morning)).is_err());
        assert!(chats.look_schedule(bot)?.is_none());
    }
    Ok(())
}

#[test]
fn a_slot_starts_one_read_only_look_also_after_sleep_restart_and_off_and_on() -> io::Result<()> {
    let (temp, chats, bot) = setup(Provider::Codex)?;
    chats.set_look_around(bot, Some(Every::FourHours))?;
    let first = job(&chats, bot);
    // Woken days later: one look for all the missed times, and none in a second window.
    let at = first.next_ms + 8 * 86_400_000;
    let grace = Options {
        grace_minutes: None,
        ..Default::default()
    };
    assert!(chats.propose_schedule_options(first.id, &grace).is_err());
    assert!(job(&chats, bot).enabled);
    chats.set_schedule_options(first.id, &grace)?;
    let run = chats.claim_due(at)?.unwrap().dispatch.chat.unwrap();
    let other = crate::Store::at(&temp.path().join("profile"))?.chats()?;
    assert!(other.claim_due(at)?.is_none());
    assert_eq!(
        chats.stored_options(run)?.permission.as_deref(),
        Some("ask")
    );

    // It counts as running, so neither off and on again nor a click starts another.
    assert!(chats.look_around(bot)?.running());
    chats.set_look_around(bot, None)?;
    assert!(chats.look_around(bot)?.every.is_none());
    chats.set_look_around(bot, Some(Every::WhenAsked))?;
    assert_eq!(job(&chats, bot).id, first.id);
    let error = other.look_now(bot, Path::new("/none")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert!(error.to_string().contains("already running"), "{error}");
    assert!(chats.stop_look(bot, Uuid::new_v4()).is_err());
    Ok(())
}

#[test]
fn stopping_a_look_leaves_a_follow_up_in_its_chat_alone() -> io::Result<()> {
    let (_temp, chats, bot) = setup(Provider::Codex)?;
    chats.set_look_around(bot, Some(Every::Morning))?;
    let run = looked(&chats, bot, "");
    let set = |sql: &str| chats.db.execute(sql, []).unwrap();
    let states = || -> io::Result<Vec<String>> {
        let turns = chats.history(run, None, 9)?.into_iter();
        Ok(turns.map(|turn| turn.state).collect())
    };
    set("UPDATE turns SET state='queued'");
    chats.stop_look(bot, run)?;
    assert_eq!(states()?, ["canceled"]);
    // It ended after it was seen running, and the owner went on in its chat.
    set(
        "INSERT INTO turns(chat,session,prompt,state,created)
         SELECT chat,'8a6e0804-2bd0-4672-b79d-d97027f9071a','And now?','queued',created FROM turns",
    );
    assert!(chats.stop_look_turn(run).is_err());
    assert_eq!(states()?, ["canceled", "queued"]);
    assert!(chats.stop_look(bot, run).is_err());
    Ok(())
}

#[test]
fn a_look_replaces_open_suggestions_and_never_repeats_an_answered_one() -> io::Result<()> {
    let (_temp, chats, bot) = setup(Provider::Codex)?;
    chats.set_look_around(bot, Some(Every::Morning))?;
    looked(&chats, bot, &reply(&["Fix the test", "Answer Ann", "Tidy"]));
    let look = chats.look_around(bot)?;
    let ids: Vec<_> = look.suggestions.iter().map(|s| s.id).collect();
    assert_eq!(titles(&chats, bot), ["Fix the test", "Answer Ann", "Tidy"]);

    let number = chats.resolve_look_suggestion(bot, ids[0], true)?.unwrap();
    assert_eq!(chats.resolve_look_suggestion(bot, ids[1], false)?, None);
    let item = chats.item_detail(bot, number, 0, 10)?.item;
    assert_eq!(
        (item.title.as_str(), item.status.as_str()),
        ("Fix the test", "planned")
    );
    assert_eq!(item.description, "It is due.\n\nPlease do it.");
    // No agent was asked anything: the only turn is the look's own.
    let turns: u64 = chats
        .db
        .query_row("SELECT count(*) FROM turns", [], |r| r.get(0))
        .unwrap();
    assert_eq!(turns, 1);
    // A second click, or another window, adds nothing.
    for accept in [true, false] {
        assert!(chats.resolve_look_suggestion(bot, ids[0], accept).is_err());
    }
    assert_eq!(chats.items(bot, None, None, true, None, 10)?.items.len(), 1);

    let answer = reply(&["FIX the test", "Answer  Ann", "New"]);
    looked(&chats, bot, &answer);
    assert_eq!(titles(&chats, bot), ["New"]);
    // Repeated as it was, a suggestion stays the same one. New contents replace what is shown.
    let shown = chats.look_around(bot)?.suggestions;
    looked(&chats, bot, &answer);
    assert_eq!(chats.look_around(bot)?.suggestions, shown);
    looked(&chats, bot, &answer.replace("It is due.", "It is late."));
    let look = chats.look_around(bot)?;
    assert_eq!(look.suggestions.len(), 1);
    assert_eq!(look.suggestions[0].why, "It is late.");
    assert!(
        chats
            .resolve_look_suggestion(bot, shown[0].id, true)
            .is_err()
    );
    // A look whose answer cannot be read keeps what is listed.
    looked(&chats, bot, "Nothing to report.");
    let look = chats.look_around(bot)?;
    assert!(look.unreadable);
    assert_eq!(look.suggestions.len(), 1);
    looked(&chats, bot, &reply(&[]));
    assert!(titles(&chats, bot).is_empty());
    assert!(!chats.look_around(bot)?.unreadable);
    Ok(())
}

#[test]
fn an_answer_is_bounded_and_loses_its_hidden_characters() {
    let found = |title: &str, why: &str| {
        serde_json::json!({"suggestions":[{"title":title,"why":why,"ask":"Go"}]}).to_string()
    };
    let one = parse(&found("Ship\u{202e}\u{e0041} it\nnow\u{1b}[31m", "Due")).unwrap();
    assert_eq!(one[0].title, "Ship it now [31m");
    let told = parse(&format!("I'll look first.\n\n{}", found("Ship it", "Due"))).unwrap();
    assert_eq!(told[0].title, "Ship it");
    let long = parse(&found(&"é".repeat(300), "Due")).unwrap();
    assert_eq!(long[0].title.chars().count(), 80);
    assert_eq!(parse(&found("\u{200b}", "Due")), Some(vec![]));
    assert_eq!(parse(&reply(&["a"; 20])).unwrap().len(), PER_LOOK);
    assert_eq!(parse(&found("Big", &"x".repeat(MAX_REPLY_BYTES))), None);
    for wrong in [
        "",
        "Fix it",
        r#"{"suggestions":[{"title":"a","why":"b","ask":"c","run":"rm"}]}"#,
        r#"{"suggestions":[{"title":"a"}]}"#,
        "```json\n{\"suggestions\":[]}",
    ] {
        assert_eq!(parse(wrong), None, "{wrong}");
    }
}

#[test]
fn only_the_look_s_own_turn_gets_its_rules_and_never_without_the_read_only_mode() -> io::Result<()>
{
    let (temp, chats, bot) = setup(Provider::Codex)?;
    chats.set_look_around(bot, Some(Every::Morning))?;
    looked(&chats, bot, &reply(&["Fix the test", "Tidy"]));
    let fix = chats.look_around(bot)?.suggestions[0].id;
    chats.resolve_look_suggestion(bot, fix, false)?;
    let run = looked(&chats, bot, "");
    let turn = |chat: Uuid| -> Uuid {
        chats
            .db
            .query_row(
                "SELECT session FROM turns WHERE chat=? ORDER BY number DESC LIMIT 1",
                [chat.to_string()],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
            .parse()
            .unwrap()
    };
    let input = |turn, provider, mode| chats.look_around_input(turn, provider, mode, "Hi".into());
    let (asked, args) = input(turn(run), Provider::Codex, Some("ask"))?;
    assert_eq!(args, NO_OUTSIDE_TOOLS);
    assert!(
        asked.contains(r#"otherwise it is removed): ["Tidy"]"#),
        "{asked}"
    );
    assert!(
        asked.contains(r#"in any wording): ["Fix the test"]"#),
        "{asked}"
    );
    let (asked, args) = input(turn(run), Provider::Claude, Some("ask"))?;
    assert_eq!(args, CLAUDE_READS);
    assert!(asked.contains("no shell") && !asked.contains("git log"));
    for (provider, mode) in [
        (Provider::Codex, None),
        (Provider::Codex, Some("full-access")),
        (Provider::Claude, None),
        (Provider::Claude, Some("full-access")),
        (Provider::Gemini, Some("ask")),
    ] {
        assert!(input(turn(run), provider, mode).is_err());
    }
    // The owner goes on in that conversation with a message of their own.
    let next = Uuid::new_v4();
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Hi','queued',1)",
            [run.to_string(), next.to_string()],
        )
        .unwrap();
    let (asked, args) = input(next, Provider::Codex, Some("full-access"))?;
    assert_eq!(asked, "Hi");
    assert!(args.is_empty());
    // Ruca itself can go on there after a usage limit. Codex's `ask` is a sandbox, Claude's is not.
    assert!(input(next, Provider::Codex, Some("ask"))?.1.is_empty());
    let (asked, args) = input(next, Provider::Claude, Some("ask"))?;
    assert_eq!((asked.as_str(), args), ("Hi", CLAUDE_READS));
    assert!(input(next, Provider::Claude, None)?.1.is_empty());
    // It stays a look's chat when the look is gone.
    chats.db.execute("DELETE FROM bot_schedules", []).unwrap();
    assert_eq!(input(next, Provider::Claude, Some("ask"))?.1, CLAUDE_READS);
    // Another chat of the bot is not a look's.
    let other = chats.create(temp.path(), Provider::Claude)?;
    chats
        .db
        .execute(
            "UPDATE turns SET chat=? WHERE session=?",
            [other.to_string(), next.to_string()],
        )
        .unwrap();
    assert!(input(next, Provider::Claude, Some("ask"))?.1.is_empty());
    Ok(())
}

fn linked(links: serde_json::Value) -> String {
    serde_json::json!({"suggestions":[
        {"title":"Fix the test","why":"It is due.","ask":"Please do it.","links":links}]})
    .to_string()
}

#[test]
fn links_are_bounded_and_a_bad_one_never_costs_the_suggestion() {
    let of = |links| parse(&linked(links)).unwrap().remove(0).links;
    assert_eq!(
        of(serde_json::json!([
            "src/\u{202e}main.rs:12",
            "src/\nmain.rs",
            7,
            "javascript:alert(1)",
            "mailto:a@example.invalid",
            "https://github.com@example.invalid/a",
            "x".repeat(LINK_CHARS + 1),
            "",
            "HTTPS:\\\\Example.invalid\\pull/1",
            " src/main.rs:12 ",
            "my  own\u{a0}notes.md:3",
            "one/too/many"
        ])),
        [
            "https://example.invalid/pull/1",
            "src/main.rs:12",
            "my  own\u{a0}notes.md:3"
        ]
    );
    // A look-alike host is stored as the one that opens.
    assert_eq!(
        of(serde_json::json!(["https://gith\u{443}b.com/a"])),
        ["https://xn--githb-hze.com/a"]
    );
    for none in [
        serde_json::json!(null),
        serde_json::json!("a.rs"),
        serde_json::json!({"a": 1}),
    ] {
        assert_eq!(of(none), Vec::<String>::new());
    }
    assert!(
        parse(&reply(&["Fix the test"])).unwrap()[0]
            .links
            .is_empty()
    );
}

#[test]
fn a_suggestion_stays_seen_over_a_restart_until_its_contents_change() -> io::Result<()> {
    let (temp, chats, bot) = setup(Provider::Codex)?;
    chats.set_look_around(bot, Some(Every::Morning))?;
    looked(&chats, bot, &linked(serde_json::json!(["src/a.rs"])));
    // The count takes a finished look in by itself: no page of the bot has to be open.
    assert_eq!(chats.unseen_look_suggestions(bot)?, 1);
    let first = chats.look_around(bot)?.suggestions.remove(0);
    assert!(first.unseen);
    assert_eq!(first.links, ["src/a.rs"]);
    chats.mark_look_suggestions_seen(bot, &[first.id])?;
    drop(chats);

    let chats = crate::Store::at(&temp.path().join("profile"))?.chats()?;
    assert_eq!(chats.unseen_look_suggestions(bot)?, 0);
    // The same again is the same one.
    looked(&chats, bot, &linked(serde_json::json!(["src/a.rs"])));
    let same = chats.look_around(bot)?.suggestions.remove(0);
    assert_eq!((same.id, same.unseen), (first.id, false));
    // Another link is another content, and so is none.
    let mut last = first.id;
    for links in [serde_json::json!(["src/b.rs"]), serde_json::json!([])] {
        looked(&chats, bot, &linked(links.clone()));
        let next = chats.look_around(bot)?.suggestions.remove(0);
        assert!(next.unseen && next.id != last);
        assert_eq!(serde_json::json!(next.links), links);
        assert!(chats.resolve_look_suggestion(bot, last, true).is_err());
        // Marking the one that was on show says nothing about its successor.
        chats.mark_look_suggestions_seen(bot, &[last])?;
        assert_eq!(chats.unseen_look_suggestions(bot)?, 1);
        chats.mark_look_suggestions_seen(bot, &[next.id])?;
        last = next.id;
    }
    looked(
        &chats,
        bot,
        &linked(serde_json::json!(["src/b.rs", "https://example.invalid/1"])),
    );
    let next = chats.look_around(bot)?.suggestions.remove(0);
    let number = chats.resolve_look_suggestion(bot, next.id, true)?.unwrap();
    assert_eq!(
        chats.item_detail(bot, number, 0, 1)?.item.description,
        "It is due.\n\nPlease do it.\n\nsrc/b.rs\nhttps://example.invalid/1"
    );
    assert_eq!(chats.unseen_look_suggestions(bot)?, 0);
    // Nothing is kept for suggestions that are gone.
    looked(&chats, bot, &reply(&["Tidy"]));
    looked(&chats, bot, &reply(&[]));
    assert_eq!(chats.unseen_look_suggestions(bot)?, 0);
    let kept: (u64, u64) = chats
        .db
        .query_row(
            "SELECT (SELECT count(*) FROM bot_look_links),(SELECT count(*) FROM bot_look_seen)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(kept, (1, 0));
    Ok(())
}

#[test]
fn a_profile_from_before_links_and_marks_gains_them_with_its_suggestions_kept() -> io::Result<()> {
    let (temp, chats, bot) = setup(Provider::Codex)?;
    chats.set_look_around(bot, Some(Every::Morning))?;
    looked(&chats, bot, &reply(&["Tidy"]));
    let id = chats.look_around(bot)?.suggestions[0].id;
    chats
        .db
        .execute_batch(
            "DROP TRIGGER bot_look_focus_removed; DROP TRIGGER look_suggestion_removed;
             DROP TRIGGER look_suggestion_changed; DROP TABLE bot_look_focus;
             DROP TABLE bot_look_links; DROP TABLE bot_look_seen;",
        )
        .unwrap();
    drop(chats);
    let store = crate::Store::at(&temp.path().join("profile"))?;
    let opened: Vec<_> = std::thread::scope(|scope| {
        let all: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| store.chats()?.look_around(bot)))
            .collect();
        all.into_iter().map(|one| one.join().unwrap()).collect()
    });
    for look in opened {
        let look = look?;
        assert_eq!(look.suggestions[0].id, id);
        assert!(look.suggestions[0].unseen && look.suggestions[0].links.is_empty());
    }
    Ok(())
}

#[test]
fn the_owner_s_focus_is_bounded_kept_while_off_and_asked_in_the_look() -> io::Result<()> {
    let (_temp, chats, bot) = setup(Provider::Codex)?;
    chats.set_look_focus(bot, " Failing\n checks\u{202e} on main ")?;
    assert!(
        chats
            .set_look_focus(bot, &"x".repeat(FOCUS_CHARS + 1))
            .is_err()
    );
    assert!(chats.set_look_focus(Uuid::new_v4(), "Anything").is_err());
    chats.set_look_around(bot, Some(Every::Morning))?;
    chats.set_look_around(bot, None)?;
    assert_eq!(chats.look_around(bot)?.focus, "Failing checks on main");
    chats.set_look_around(bot, Some(Every::Morning))?;
    let asked = |chats: &Chats| {
        let run = looked(chats, bot, "");
        let turn: String = chats
            .db
            .query_row(
                "SELECT session FROM turns WHERE chat=?",
                [run.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        chats.look_around_input(
            turn.parse().unwrap(),
            Provider::Codex,
            Some("ask"),
            "Hi".into(),
        )
    };
    let (prompt, args) = asked(&chats)?;
    assert!(prompt.contains("in their words: Failing checks on main\n"));
    assert!(prompt.contains("This run only reads."));
    assert_eq!(args, NO_OUTSIDE_TOOLS);
    chats.set_look_focus(bot, "")?;
    assert!(
        asked(&chats)?
            .0
            .contains("Look for anything waiting on your owner")
    );

    // It never keeps an unused bot from being removed, and goes with it.
    let (_temp, chats, bot) = setup(Provider::Codex)?;
    chats.set_look_focus(bot, "Failing checks")?;
    let review = chats.review_bot_removal(bot)?;
    assert!(review.empty && chats.remove_empty_bot(bot, &review.revision)?);
    assert_eq!(chats.look_focus(bot)?, "");
    Ok(())
}
