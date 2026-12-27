use super::*;
use crate::Store;
use std::fs;

fn secret(key: &str, variable: &str) -> Secret {
    Secret {
        key: key.into(),
        variable: variable.into(),
    }
}

pub(super) fn web(name: &str, headers: &[(&str, &str)]) -> Tool {
    Tool {
        name: name.into(),
        server: Server::Url {
            url: "https://mcp.example.com/mcp".into(),
            headers: headers.iter().map(|(k, v)| secret(k, v)).collect(),
        },
    }
}

pub(super) fn program(name: &str, args: &[&str], env: &[(&str, &str)]) -> Tool {
    Tool {
        name: name.into(),
        server: Server::Command {
            command: "npx".into(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: env.iter().map(|(k, v)| secret(k, v)).collect(),
        },
    }
}

pub(in crate::chat::bots) fn fixture() -> io::Result<(tempfile::TempDir, Chats, Uuid)> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let role = Role {
        name: "Planner".into(),
        purpose: "Test".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = chats.register_bot(root.path(), Provider::Claude, role)?;
    Ok((root, chats, bot))
}

#[test]
fn a_tool_is_added_changed_and_removed_only_as_it_was_shown() -> io::Result<()> {
    let (_root, chats, bot) = fixture()?;
    let (notes, files) = (web("notes", &[]), program("files", &["-y", ""], &[]));
    chats.save_bot_tool(bot, None, &notes)?;
    chats.save_bot_tool(bot, None, &files)?;
    let taken = chats.save_bot_tool(bot, None, &web("files", &[]));
    assert!(taken.unwrap_err().to_string().contains("already exists"));
    let taken = chats.save_bot_tool(bot, Some(&notes), &web("files", &[]));
    assert!(taken.unwrap_err().to_string().contains("already exists"));

    let renamed = web("wiki", &[("X-Key", "WIKI_KEY")]);
    chats.save_bot_tool(bot, Some(&notes), &renamed)?;
    assert_eq!(chats.bot_tools(bot)?, [renamed.clone(), files.clone()]);
    // Another window still shows the earlier one.
    assert!(chats.save_bot_tool(bot, Some(&notes), &notes).is_err());
    assert!(chats.remove_bot_tool(bot, &web("wiki", &[])).is_err());
    assert_eq!(chats.bot_tools(bot)?.len(), 2);
    chats.remove_bot_tool(bot, &renamed)?;
    assert_eq!(chats.bot_tools(bot)?, [files]);

    let shown = chats.review_bot_deletion(bot)?;
    chats.delete_bot(bot, &shown)?;
    assert!(chats.bot_tools(bot)?.is_empty());
    assert!(chats.save_bot_tool(bot, None, &notes).is_err());
    Ok(())
}

#[test]
fn what_could_be_read_as_something_else_is_refused() {
    let ok = |tool: Tool| tool.problem().is_none();
    assert!(ok(program(
        "a_b-1",
        &["-x=\"1\"", "", "two\nlines ${HOME}"],
        &[("TOKEN", "MY_TOKEN")]
    )));
    assert!(ok(web(
        "web",
        &[("Authorization", "KEY"), ("X-A.b", "KEY")]
    )));
    for name in [
        "",
        "-a",
        "a.b",
        "a\"b",
        "a b",
        "a=b",
        "ä",
        "computer-use",
        &"a".repeat(65),
    ] {
        assert!(!ok(web(name, &[])), "{name}");
    }
    for row in [
        ("X Y", "KEY"),
        ("X", "sk-secret"),
        ("X", ""),
        ("X", "$KEY"),
        ("", "KEY"),
    ] {
        assert!(!ok(web("web", &[row])), "{row:?}");
        assert!(!ok(program("web", &[], &[row])), "{row:?}");
    }
    assert!(!ok(program("web", &[], &[("X-A", "KEY")])));
    assert!(!ok(web("web", &[("x-key", "A"), ("X-Key", "B")])));
    assert!(!ok(program("web", &["a\0"], &[])));
    for url in [
        "example.com",
        "file:///etc/passwd",
        "https://user:pass@example.com",
        "https://example.com/a\nb",
    ] {
        let server = Server::Url {
            url: url.into(),
            headers: vec![],
        };
        let name = "web".into();
        assert!(!ok(Tool { name, server }), "{url}");
    }
    for command in ["", " npx", "npx\n", "a\0"] {
        let server = Server::Command {
            command: command.into(),
            args: vec![],
            env: vec![],
        };
        let name = "web".into();
        assert!(!ok(Tool { name, server }), "{command:?}");
    }
}

#[test]
fn only_the_bot_s_own_turns_have_its_tools_and_skills() -> io::Result<()> {
    let (root, chats, bot) = fixture()?;
    let source = root.path().join("pdf");
    fs::create_dir(&source)?;
    fs::write(source.join("SKILL.md"), "")?;
    let skill = ruca_workspace::skill_copy::read(&source)?;
    chats.add_bot_skill(bot, "pdf", &skill)?;
    chats.save_bot_tool(bot, None, &web("notes", &[]))?;
    let sql = |sql: &str, params: &[&str]| {
        let params = rusqlite::params_from_iter(params);
        assert_eq!(chats.db.execute(sql, params).unwrap(), 1, "{sql}");
    };
    let turn = |chat: Uuid| {
        let session = Uuid::new_v4();
        sql(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Go','completed',1)",
            &[&chat.to_string(), &session.to_string()],
        );
        session
    };
    let has = |turn: Uuid| {
        let given = chats.tools_of_turn(turn).unwrap();
        let tools = chats.turn_tools(turn).unwrap();
        assert_eq!(given.skills.is_some(), tools.len() == 1);
        tools.len() == 1
    };

    // What the list of the message box asks for.
    let offered = |chat: Uuid| chats.skills_of_chat(chat).unwrap().is_some();

    let home = chats.open_bot_thread(bot, "home")?;
    assert!(has(turn(home)) && offered(home));
    // The login shell lends only what a tool of this turn names.
    chats.save_bot_tool(bot, None, &web("key", &[("X-Key", "KEY")]))?;
    let lent = chats.lent_to_tools(turn(home), |name| Some(name.to_owned()))?;
    assert_eq!(lent, [("RUCA_BOT_TOOL_SHELL_KEY".into(), "KEY".into())]);
    chats.remove_bot_tool(bot, &web("key", &[("X-Key", "KEY")]))?;
    let other = chats.create(root.path(), Provider::Claude)?;
    assert!(!has(turn(other)) && !offered(other));
    let group = chats.create(root.path(), Provider::Claude)?;
    sql(
        "INSERT INTO bot_group_chats VALUES('r','g',?,'x',?)",
        &[&bot.to_string(), &group.to_string()],
    );
    assert!(has(turn(group)));

    let task = |title: &str| {
        let chat = chats.create(root.path(), Provider::Claude).unwrap();
        sql(
            "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,?,1)",
            &[&chat.to_string(), &bot.to_string(), title],
        );
        chat
    };
    let work = task("Automation");
    let handed = turn(work);
    assert!(has(handed));
    sql(
        "INSERT INTO bot_handoffs SELECT 'h','other',?,'g','p',chat,number,'s' FROM turns WHERE session=?",
        &[&bot.to_string(), &handed.to_string()],
    );
    assert!(!has(handed));
    // The owner goes on in that chat.
    assert!(has(turn(work)) && offered(work));

    let look = task("Look around");
    sql("INSERT INTO bot_look_chats VALUES(?)", &[&look.to_string()]);
    chats.set_permission(look, Some("ask"))?;
    let looked = turn(look);
    assert!(!has(looked) && !offered(look));
    chats.set_permission(look, Some("accept-edits"))?;
    assert!(has(looked) && offered(look));
    Ok(())
}

#[test]
fn an_earlier_profile_gains_the_table() -> io::Result<()> {
    let (root, chats, bot) = fixture()?;
    chats
        .db
        .execute_batch("DROP TRIGGER bot_tools_removed; DROP TABLE bot_tools;")
        .map_err(db_err)?;
    drop(chats);
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    assert!(chats.bot_tools(bot)?.is_empty());
    chats.save_bot_tool(bot, None, &web("notes", &[]))
}
