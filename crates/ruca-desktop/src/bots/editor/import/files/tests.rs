//! The apps' folder layouts, made in a temporary folder. No test looks into the real home folder.
use super::*;

fn put(root: &Path, file: &str, text: impl AsRef<[u8]>) -> io::Result<()> {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, text)
}

fn facts(files: &Files) -> Vec<String> {
    files.facts().0.into_iter().map(|(_, fact)| fact).collect()
}

#[test]
fn each_app_s_bots_are_found_by_their_own_layout() -> io::Result<()> {
    assert!(
        roots().is_empty(),
        "a test must not search the real home folder"
    );
    let home = tempfile::tempdir()?;
    let home = home.path();
    fs::create_dir_all(home.join(".openclaw/agents/main"))?;
    fs::create_dir_all(home.join(".openclaw/agents/work"))?;
    fs::create_dir_all(home.join(".openclaw/agents/no-files"))?;
    // OpenClaw's own template, every field still blank.
    put(
        home,
        ".openclaw/workspace/IDENTITY.md",
        "# IDENTITY.md - Who Am I?\n\n- **Name:**\n- **Creature:**\n",
    )?;
    put(
        home,
        ".openclaw/workspace-work/IDENTITY.md",
        "- **Name:** Molty\n",
    )?;
    put(home, ".moltbot/workspace/SOUL.md", "An earlier install.")?;
    put(home, ".hermes/SOUL.md", "Kind.")?;
    put(home, ".hermes/profiles/research-desk/config.yaml", "")?;
    put(home, ".hermes/profiles/unrelated/notes.md", "")?;
    fs::create_dir_all(home.join("OpenBot/Agents/agent-release-notes"))?;
    fs::create_dir_all(home.join("OpenBot/Agents/0b5c9f3e-7a51-4c55-9d43-2f1f6f0f9a11"))?;
    let roots = [
        ("OpenClaw", home.join(".openclaw")),
        ("OpenClaw", home.join(".moltbot")),
        ("Hermes", home.join(".hermes")),
        ("OpenBot", home.join("OpenBot/Agents")),
    ];
    let found = find(&roots);
    let names: Vec<_> = found
        .iter()
        .map(|bot| (bot.app, bot.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("OpenClaw", "Main"),
            ("OpenClaw", "Molty"),
            ("Hermes", "Hermes"),
            ("Hermes", "Research desk"),
            ("OpenBot", "OpenBot agent"),
            ("OpenBot", "Release notes"),
        ]
    );
    assert_eq!(found[1].folder, home.join(".openclaw/workspace-work"));
    let profile = [("Hermes", home.join(".hermes/profiles/research-desk"))];
    assert_eq!(find(&profile).len(), 2, "HERMES_HOME can name a profile");
    Ok(())
}

#[test]
fn a_bot_s_notes_come_over_and_the_rest_is_named_without_being_opened() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let bot = root.path().join("workspace");
    put(
        &bot,
        "IDENTITY.md",
        "# IDENTITY.md\n- **Name:** Molty\n- **Vibe:** calm\n",
    )?;
    put(
        &bot,
        "SOUL.md",
        "# SOUL.md - Who You Are\n\nYou keep the release notes.\n\n## Never\n- Send mail\n",
    )?;
    put(&bot, "memory/2026-01-01.md", "Older day")?;
    put(&bot, "memory/2026-01-02.md", "Newer day")?;
    put(&bot, "HEARTBEAT.md", "Check the mail every hour")?;
    put(&bot, "README.md", "Not the bot's")?;
    put(&bot, "skills/mail/SKILL.md", "Ability")?;
    for private in [".env", "auth.json", "api-tokens.md", "credentials/slack.md"] {
        put(&bot, private, "hidden-value")?;
    }
    let files = read(&bot, Some("Molty"))?;
    assert_eq!(files.name, "Molty");
    assert_eq!(files.purpose, "You keep the release notes.");
    assert_eq!(
        facts(&files),
        [
            "You keep the release notes.",
            "Never: Send mail",
            "Vibe: calm",
            "Newer day",
            "Older day"
        ]
    );
    assert_eq!(
        files.left,
        [
            "May hold logins or chat history, not read: .env, api-tokens.md, auth.json, credentials",
            "Not taken over: HEARTBEAT.md, README.md, skills",
        ]
    );
    assert!(read(&bot.join("credentials"), None).is_err());
    for private in ["chat-history", "Cookies", "messages_export"] {
        put(&root.path().join(private), "0001.txt", "hidden-value")?;
        assert!(read(&root.path().join(private), None).is_err(), "{private}");
    }
    put(&root.path().join("chat-helper"), "about.txt", "Hello")?;
    assert!(read(&root.path().join("chat-helper"), None).is_ok());
    assert!(
        read(&bot.join("skills"), None).is_err(),
        "no notes of its own"
    );

    let export = root.path().join("sage-export");
    put(&export, "about.txt", "Sage plans trips.")?;
    put(
        &export,
        "memories/MEMORY.md",
        "Likes trains\n§\nLives by the sea\n",
    )?;
    let files = read(&export, None)?;
    assert_eq!(files.name, "Sage");
    assert_eq!(files.purpose, "Sage plans trips.");
    assert_eq!(
        facts(&files),
        ["Likes trains", "Lives by the sea", "Sage plans trips."]
    );

    // A part of a long opening would lose what restricts it, so the user writes the purpose.
    let long = format!(
        "Send updates to {}only after I approve.",
        "one, ".repeat(50)
    );
    put(&export, "about.txt", &long)?;
    // A name is judged as it is shown.
    put(&export, "cook\u{200b}ie.txt", "opaque")?;
    put(&export, "plan.md", "word ".repeat(FACT))?;
    let files = read(&export, None)?;
    assert_eq!(files.purpose, "");
    assert!(files.left[0].ends_with("not read: cookie.txt"));
    assert_eq!(
        files.left[1],
        "Too large, not plain text or unreadable: plan.md"
    );
    assert!(facts(&files).iter().any(|fact| **fact == long));
    Ok(())
}

#[test]
fn secrets_and_hidden_characters_never_reach_the_review() {
    let parsed = parse(concat!(
        "Keep\u{202e} this\u{1b}[31m\u{200b}\n\n",
        "The API key is abc123\n\n",
        "accessToken = abc123\n\n",
        "Password:\n\nabc123\n\n",
        "## Database password\n- abc123\n\n## Work\n",
        "- Login\n  password: abc123\n",
        "- xapp-abc123abc123\n",
        "-----BEGIN PRIVATE KEY-----\nabc123\n\nabc123\n-----END PRIVATE KEY-----\n",
        "- See https://user:abc123@example.com/a?key=abc123 daily\n",
        "- Last\n",
    ));
    let text = parsed.facts.join("\n");
    assert!(!text.contains("abc123"), "{text}");
    assert_eq!(
        parsed.facts,
        [
            "Keep this[31m",
            "Work: See https://example.com/a?… daily",
            "Work: Last"
        ]
    );
    assert_eq!(parsed.secrets, 7);
    assert!(
        parse("-----BEGIN RSA PRIVATE KEY-----\nabc123")
            .facts
            .is_empty()
    );
}

#[test]
fn a_line_keeps_the_heading_and_lead_that_give_it_its_meaning() {
    let parsed = parse(concat!(
        "# Rules\nIntro\ngoes on.\n\nI never:\n- send mail\n- delete\n  any file\n\nI am brief.\n",
        "1. Ask before:\n- a purchase\n- a trip\n2. Report\n",
        "### Style\nShort\n```sh\n# not a heading\n- run\n```\n",
        "# Later\n- **Empty:**\n- Rest\n",
    ));
    assert_eq!(
        parsed.facts,
        [
            "Rules: Intro goes on.",
            "Rules: I never: send mail",
            "Rules: I never: delete any file",
            "Rules: I am brief.",
            "Rules: Ask before: a purchase",
            "Rules: Ask before: a trip",
            "Rules: Report",
            "Rules: Style: Short # not a heading - run",
            "Later: Rest",
        ]
    );
    assert_eq!(parsed.opening.as_deref(), Some("Rules: Intro goes on."));
    // A part of a longer entry would not say what it forbids.
    let long = parse(&format!("Never: {}\n\nHi", "send it, ".repeat(300)));
    assert_eq!((long.facts, long.over), (vec!["Hi".to_owned()], 1));
}

#[test]
fn reading_is_bounded_and_unticked_files_make_room() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let bot = root.path();
    let lines = |word: &str| {
        (0..150)
            .map(|n| format!("- {word} {n}\n"))
            .collect::<String>()
    };
    put(bot, "SOUL.md", lines("soul"))?;
    put(bot, "MEMORY.md", format!("{}- soul 1\n", lines("memory")))?;
    put(bot, "huge.md", vec![b'a'; FILE_BYTES as usize + 1])?;
    put(bot, "binary.md", [0xff, 0xfe])?;
    for day in 0..70 {
        put(bot, &format!("memory/{day:03}.md"), "- soul 1")?;
    }
    let mut files = read(bot, None)?;
    let (kept, over) = files.facts();
    assert_eq!((kept.len(), over), (memory::MAX_CONTEXT_FACTS, 100));
    files.notes[0].take = false;
    // The line both files hold now counts for the second.
    let (kept, over) = files.facts();
    assert_eq!((kept.len(), over), (151, 0));
    assert_eq!(files.notes.len(), FILES);
    assert!(
        files.left.iter().any(|left| left.contains("10 more notes")),
        "{:?}",
        files.left
    );

    put(bot, "small/binary.md", [0xff, 0xfe])?;
    put(bot, "small/huge.md", vec![b'a'; FILE_BYTES as usize + 1])?;
    put(bot, "small/SOUL.md", "Kind")?;
    assert_eq!(
        read(&bot.join("small"), None)?.left,
        ["Too large, not plain text or unreadable: binary.md, huge.md"]
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn links_out_of_the_folder_are_not_followed() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir()?;
    let bot = root.path().join("bot");
    put(&bot, "SOUL.md", "Kind")?;
    put(root.path(), "outside/private.md", "Outside")?;
    symlink(
        root.path().join("outside/private.md"),
        bot.join("MEMORY.md"),
    )?;
    symlink(root.path().join("outside"), bot.join("memory"))?;
    let files = read(&bot, None)?;
    assert_eq!(facts(&files), ["Kind"]);
    assert_eq!(files.left, ["Links, not followed: MEMORY.md, memory"]);
    let apps = root.path().join(".openclaw");
    fs::create_dir(&apps)?;
    symlink(root.path().join("outside"), apps.join("workspace"))?;
    assert!(find(&[("OpenClaw", apps)]).is_empty());
    Ok(())
}

#[test]
fn a_purpose_keeps_its_heading_and_a_name_is_checked_as_shown() {
    let opening = |text| parse(text).opening;
    assert_eq!(
        opening("# SOUL.md\n\n## Never\n\nSend mail.").as_deref(),
        Some("Never: Send mail.")
    );
    assert_eq!(
        opening("# Never do this in MEMORY.md\n\nRemove a line.").as_deref(),
        Some("Never do this in MEMORY.md: Remove a line.")
    );
    assert_eq!(given_name("Name: Molty").as_deref(), Some("Molty"));
    let key = "Name: s\u{200b}k-proj\u{200b}ect1234567890abcdef";
    assert_eq!(given_name(key), None);
}

#[test]
fn a_secret_in_a_table_is_left_out_with_its_rows() {
    let parsed = parse(concat!(
        "| Password | abc123 |\n\n",
        "| Service | API key |\n|---|---|\n| Mail | abc123 |\n\n",
        "| Day | Task |\n|---|---|\n| Monday | Report |\n",
    ));
    assert_eq!(parsed.secrets, 2);
    assert_eq!(
        parsed.facts,
        ["| Day | Task | |---|---| | Monday | Report |"]
    );
}

#[test]
fn lines_under_a_heading_or_lead_too_long_to_repeat_are_left_out() {
    let long = "word ".repeat(20_000);
    for start in [
        format!("## Never {long}\n"),
        format!("Never {long}:\n"),
        format!("1. Never {long}:\n"),
    ] {
        let parsed = parse(&(start + &"- send mail\n".repeat(1000) + "# Later\nHi"));
        assert_eq!(parsed.over, 1000);
        assert!(parsed.facts[0].ends_with("Hi"));
    }
}

#[test]
fn a_note_of_tiny_entries_under_long_headings_is_not_read_to_the_end() {
    let heads = |count| -> String {
        let head = |level| format!("{} {}\n", "#".repeat(level), "한 ".repeat(62));
        (1..=count).map(head).collect()
    };
    // Paragraphs and leads under six headings, sections under five, secrets told by a lead.
    for (text, facts, over, secrets) in [
        (heads(6) + &"a\n\n".repeat(40_000), 200, 39_800, 0),
        (heads(6) + &"a:\n\n".repeat(10_000), 0, 0, 0),
        ("a\n".repeat(100_000), 0, 1, 0),
        (heads(5) + &"###### b\na\n".repeat(10_000), 200, 9_800, 0),
        (
            heads(5) + "my old password:\n" + &"- a\n".repeat(10_000),
            0,
            9_000,
            SECRETS,
        ),
    ] {
        let parsed = parse(&text);
        assert_eq!(
            (parsed.facts.len(), parsed.over, parsed.secrets),
            (facts, over, secrets)
        );
    }
}

#[test]
fn an_underlined_heading_is_a_heading() {
    let facts = |text| parse(text).facts;
    assert_eq!(
        facts("Rules\n=====\nIntro\n\nNever\ndo this\n---\n\n- Send mail\n\n---\n- Lie\n"),
        [
            "Rules: Intro",
            "Rules: Never do this: Send mail",
            "Rules: Never do this: Lie"
        ]
    );
    assert_eq!(
        facts("---\nvibe: calm\n---\nHello\n---\nThere"),
        ["vibe: calm", "Hello: There"]
    );
    assert_eq!(facts("- One\n---\nTwo"), ["One", "Two"]);
}

#[test]
fn a_secret_s_name_alone_takes_what_follows_with_it() {
    for text in [
        "**Password**\n\nhunter2\n\nHi",
        "Mail password\nhunter2\n\nHi",
        "API_KEY\n```\nhunter2\n```\n\nHi",
        "api.key = hunter2\n\nHi",
        "Passwords\n\n- hunter2\n- hunter3\n\nHi",
        "# MEMORY.md - Passwords\nhunter2\n# Rest\nHi",
        "## Tokens\n\n- hunter2\n## Rest\nHi",
        "## Password for production\nhunter2\n## Rest\nHi",
        "# MEMORY.md - <strong>Passwords</strong>\nhunter2\n# Rest\nHi",
        "<b>API key</b> for the shop\n\nhunter2\n\nHi",
    ] {
        let parsed = parse(text);
        let said = parsed.facts.join(" ");
        assert!(said.ends_with("Hi") && !said.contains("hunter"), "{said}");
        assert!(parsed.secrets > 0);
    }
    assert_eq!(parse("- Never share passwords\n- Be brief").facts.len(), 2);
}

#[test]
fn a_secret_in_a_heading_takes_its_lines_with_it() {
    for heading in [
        "## The password of the mail is abc123\n",
        "The password of the mail is abc123\n---\n",
    ] {
        let parsed = parse(&format!("{heading}- Read it\n\n# Work\n- Report\n"));
        assert_eq!(parsed.facts, ["Work: Report"], "{heading}");
        assert_eq!(parsed.secrets, 1);
    }
}

#[test]
fn a_login_s_or_a_chat_s_file_is_left_out() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // Only what is inside is judged by these names.
    let export = root.path().join("chat-bot");
    put(&export, "about-the-author.txt", "Sage plans trips.")?;
    for private in [
        "cookies.txt",
        "session.txt",
        "my auth 2.md",
        "Login notes.md",
        "api_key.txt",
        "chat-history.txt",
        "Chats 2026.md",
        "transcript.md",
    ] {
        put(&export, private, "opaque")?;
    }
    put(&export, "jar.txt", "# Netscape HTTP Cookie File\n\nopaque")?;
    let files = read(&export, None)?;
    assert_eq!(facts(&files), ["Sage plans trips."]);
    assert!(
        files.left[0].starts_with("May hold logins"),
        "{:?}",
        files.left
    );
    assert!(files.left[0].ends_with("and 3 more"), "{:?}", files.left);
    Ok(())
}
