//! A bot's tools in the real Settings page, on scratch profiles. No agent starts.
use super::*;
use crate::{
    bots::tests::{Window, setup, wait},
    focus::undo_tests::{typed, undo_keeps},
};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::Uuid;

#[track_caller]
fn shown(h: &mut Window, label: &str) {
    wait(h, |h| h.query_by_label(label).is_some());
}

#[track_caller]
fn click(h: &mut Window, label: &str) {
    wait(h, |h| {
        h.query_by_role_and_label(Role::Button, label).is_some()
    });
    h.get_by_role_and_label(Role::Button, label)
        .click_accesskit();
    h.run_steps(3);
}

#[track_caller]
fn retype(h: &mut Window, label: &str, text: &str) {
    wait(h, |h| {
        h.query_by_role_and_label(Role::TextInput, label).is_some()
    });
    h.get_by_role_and_label(Role::TextInput, label).focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(3);
}

fn open(h: &mut Window, bot: Uuid) -> Bot {
    let ctx = h.ctx.clone();
    let bot = h.state().sessions.chats().unwrap().bot(bot).unwrap();
    let app = h.state_mut();
    app.open_settings(&ctx, Some(crate::settings::Pane::Bots));
    let tools = app.bot_list.panel.tools.entry(bot.id).or_default();
    tools.show(&ctx, &app.sessions, &bot);
    shown(h, "Hide tools");
    bot
}

fn disabled(h: &Window, label: &str) -> bool {
    let node = h.get_by_role_and_label(Role::Button, label);
    node.accesskit_node().is_disabled()
}

#[test]
fn a_tool_is_added_edited_and_removed_after_a_question() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, alpha, _, one, two) = setup(root.path())?;
    // The project's own settings for Codex, which this bot uses.
    fs::create_dir(alpha.join(".codex"))?;
    let own = "[mcp_servers.notes]\nurl = \"https://example.com\"\n";
    fs::write(alpha.join(".codex/config.toml"), own)?;
    let chats = h.state().sessions.chats()?;
    open(&mut h, one);
    shown(&mut h, "No tools yet.");
    click(&mut h, "Add a tool");
    let asked = crate::unsent::tests::asked;
    assert!(asked(&h).is_empty(), "nothing is typed");
    retype(&mut h, "Server name", "notes");
    assert_eq!(asked(&h), ["Tool of a bot"]);
    let url = "https://mcp.example.com/mcp";
    retype(&mut h, "Server URL", url);
    shown(
        &mut h,
        "A tool named notes already exists. Choose another name.",
    );
    assert!(disabled(&h, "Add"));
    click(&mut h, "Use notes-2");
    click(&mut h, "+ Add header");
    retype(&mut h, "Header 1 name", "X-Key");
    let from = "Header 1 environment variable";
    retype(&mut h, from, "sk-pasted");
    assert!(disabled(&h, "Add"));
    retype(&mut h, from, "BOT_TOOL_TEST_NOT_SET");
    shown(&mut h, &not_set("BOT_TOOL_TEST_NOT_SET"));
    click(&mut h, "Add");
    wait(&mut h, |h| h.query_by_label("Edit notes-2").is_some());
    assert!(asked(&h).is_empty(), "it is saved");
    let row = Secret {
        key: "X-Key".into(),
        variable: "BOT_TOOL_TEST_NOT_SET".into(),
    };
    let saved = Tool {
        name: "notes-2".into(),
        server: Server::Url {
            url: url.into(),
            headers: vec![row],
        },
    };
    assert_eq!(chats.bot_tools(one)?, [saved]);
    assert!(chats.bot_tools(two)?.is_empty());

    click(&mut h, "Edit notes-2");
    h.get_by_label("Run a command").click_accesskit();
    h.run_steps(3);
    retype(&mut h, "Executable", "npx");
    click(&mut h, "+ Add argument");
    retype(&mut h, "Argument 1", " -y \"a\"");
    click(&mut h, "+ Add argument");
    click(&mut h, "Save changes");
    wait(&mut h, |h| h.query_by_label("npx").is_some());
    let saved = Tool {
        name: "notes-2".into(),
        server: Server::Command {
            command: "npx".into(),
            args: vec![" -y \"a\"".into(), String::new()],
            env: vec![],
        },
    };
    assert_eq!(chats.bot_tools(one)?, std::slice::from_ref(&saved));

    click(&mut h, "Remove… notes-2");
    shown(
        &mut h,
        "Zebra can no longer use notes-2. You can add it again any time.",
    );
    click(&mut h, "Cancel");
    assert_eq!(chats.bot_tools(one)?, [saved]);
    click(&mut h, "Remove… notes-2");
    click(&mut h, "Remove");
    shown(&mut h, "No tools yet.");
    assert!(chats.bot_tools(one)?.is_empty());
    Ok(())
}

#[test]
fn undo_stays_with_the_tool_and_the_row_it_was_typed_for() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, _) = setup(root.path())?;
    let line = Role::TextInput;
    open(&mut h, one);
    click(&mut h, "Add a tool");
    typed(&mut h, line, "Server name", "notes");
    typed(&mut h, line, "Server URL", "https://example.com");
    // Another field in the same place.
    h.get_by_label("Run a command").click_accesskit();
    h.run_steps(3);
    undo_keeps(&mut h, line, "Executable", "");
    for (add, row, field) in [
        ("+ Add argument", "argument", "Argument #"),
        ("+ Add variable", "variable", "Variable # name"),
    ] {
        for (n, text) in [("1", "one"), ("2", "two")] {
            click(&mut h, add);
            typed(&mut h, line, &field.replace('#', n), text);
        }
        click(&mut h, &format!("Remove {row} 1"));
        undo_keeps(&mut h, line, &field.replace('#', "1"), "two");
    }
    typed(&mut h, line, "Server name", "-2");
    click(&mut h, "Cancel");
    click(&mut h, "Add a tool");
    undo_keeps(&mut h, line, "Server name", "");
    Ok(())
}

#[test]
fn gemini_has_session_only_tools() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, alpha, ..) = setup(root.path())?;
    let role = ruca_sessions::chat::bots::Role {
        name: "Gem".into(),
        purpose: "Test".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let chats = h.state().sessions.chats()?;
    let bot = chats.register_bot(&alpha, Provider::Gemini, role)?;
    h.state_mut().bot_list.invalidate();
    open(&mut h, bot);
    shown(
        &mut h,
        "Bot tools require Gemini CLI 0.68.0 or later with ACP enabled. A turn that cannot open the tools through ACP stops before sending.",
    );
    assert!(h.query_by_label("Add a tool").is_some());
    Ok(())
}

#[test]
fn oauth_sign_in_requires_a_separate_review_and_cancel_keeps_the_tool() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, bot, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let tool = Tool {
        name: "docs".into(),
        server: Server::Url {
            url: "https://mcp.example.org/docs".into(),
            headers: vec![],
        },
    };
    chats.save_bot_tool(bot, None, &tool)?;
    open(&mut h, bot);
    click(&mut h, "Sign in…");
    shown(&mut h, "Sign in to docs?");
    assert!(h.query_by_label("Start sign-in").is_some());
    click(&mut h, "Cancel");
    assert!(!h.state().bot_list.panel.tools[&bot].sign_in.busy());
    assert_eq!(chats.bot_tools(bot)?, [tool]);
    Ok(())
}

#[test]
fn hiding_tools_and_closing_the_window_cancel_an_active_sign_in() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, id, _) = setup(root.path())?;
    let bot = open(&mut h, id);
    shown(&mut h, "No tools yet.");
    for shutdown in [false, true] {
        let (pending, canceled) = sign_in::pending(&h.ctx, &bot);
        let app = h.state_mut();
        let tools = app.bot_list.panel.tools.get_mut(&id).unwrap();
        tools.sign_in = pending;
        assert!(tools.editing_or_busy());
        if shutdown {
            app.finish_bot_sign_ins();
        } else {
            click(&mut h, "Hide tools");
            crate::job::calm::settle(&mut h);
        }
        assert!(canceled.try_recv().is_ok());
        assert!(!h.state().bot_list.panel.tools[&id].editing_or_busy());
    }
    Ok(())
}

#[test]
fn a_late_project_collision_refuses_login_before_provider_discovery() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, alpha, _, bot, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let tool = Tool {
        name: "docs".into(),
        server: Server::Url {
            url: "https://mcp.example.org/docs".into(),
            headers: vec![],
        },
    };
    chats.save_bot_tool(bot, None, &tool)?;
    open(&mut h, bot);
    click(&mut h, "Sign in…");
    shown(&mut h, "Sign in to docs?");
    fs::create_dir_all(alpha.join(".codex"))?;
    fs::write(alpha.join(".codex/config.toml"), "[mcp_servers.docs]\n")?;
    // Guarantee the fixture cannot ask the system for a real provider.
    let selected = chats.bot(bot)?;
    assert!(sign_in::configured_names(selected.provider, &selected.cwd)?.contains("docs"));
    click(&mut h, "Start sign-in");
    shown(
        &mut h,
        "This server name is already in your agent or project settings. Choose a different name and review the tool again.",
    );
    assert_eq!(chats.bot_tools(bot)?, [tool]);
    assert!(!h.state().bot_list.panel.tools[&bot].editing_or_busy());
    Ok(())
}
