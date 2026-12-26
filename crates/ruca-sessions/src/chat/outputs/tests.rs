use super::*;
use crate::{Store, chat::steps::LIMIT};
use serde_json::json;
use std::fs;

fn long(first: &str, last: &str) -> String {
    format!("{first}\n{}{last}", "a line of the build\n".repeat(1000))
}

fn turn(chats: &Chats, root: &Path) -> io::Result<Uuid> {
    let chat = chats.create(root, Provider::Claude)?;
    let turn = Uuid::new_v4();
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'go','running',1)",
            [chat.to_string(), turn.to_string()],
        )
        .map_err(db_err)?;
    Ok(turn)
}

fn count(chats: &Chats) -> usize {
    let sql = "SELECT count(*) FROM chat_tool_outputs";
    chats.db.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// The steps as a chat reads them again.
fn read(chats: &Chats, turn: Uuid) -> Vec<Step> {
    let sql = "SELECT steps FROM turns WHERE session=?";
    let steps: String = (chats.db)
        .query_row(sql, [turn.to_string()], |r| r.get(0))
        .unwrap();
    serde_json::from_str(&steps).unwrap()
}

#[test]
fn a_terminal_s_own_signs_go_and_all_words_stay() {
    for (raw, shown) in [
        (
            "\u{1b}[1;31merror\u{1b}[0m: no\tway\r\n",
            "error: no\tway\n",
        ),
        ("10%\r100%\r\n", "10%\n100%\n"),
        (
            "\u{1b}]8;;https://a.test/x\u{1b}\\link\u{1b}]8;;\u{7} \u{1b}]0;title\u{7}end",
            "link end",
        ),
        // One that never ends does not take the lines that follow.
        ("\u{1b}]0;never\nkept\u{1b}[31", "\nkept"),
        ("\u{1b}(B\u{1b}7a\u{1b}8\u{1b}=b\u{1b}한", "ab한"),
        ("nul\0 bell\u{7} del\u{7f} c1\u{9b}x", "nul bell del c1x"),
        ("\u{1b}", ""),
    ] {
        assert_eq!(plain(raw), shown, "{raw:?}");
    }
}

#[test]
fn a_very_long_output_keeps_both_ends_and_whole_characters() {
    let text = format!("{}{}", "한".repeat(500_000), "끝".repeat(700_000));
    let all = Output::of(&text);
    assert!(all.start.len() <= START && all.start.len() > START - 4);
    assert!(all.end.len() <= END && all.end.len() > END - 4);
    assert!(text.starts_with(&all.start) && text.ends_with(&all.end));
    let kept = (all.start.len() + all.end.len()) as u64;
    assert_eq!(kept + all.left_out, text.len() as u64);

    let exact = "x".repeat(START + END);
    assert_eq!(Output::of(&exact).left_out, 0);
    assert_eq!(Output::of(&exact).start, exact);
}

#[test]
fn a_long_output_is_kept_beside_the_steps_and_read_by_the_id_of_its_step() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(root.path())?.chats()?;
    let turn = turn(&chats, root.path())?;
    let mut steps = vec![];
    let call = |id: &str, of: Value| {
        json!({"type":"assistant","parent_tool_use_id":of,"message":{"content":[
            {"type":"tool_use","id":id,"name":"Bash","input":{"command":"make"}}]}})
    };
    let result = |id: &str, of: Value, text: &str| {
        json!({"type":"user","parent_tool_use_id":of,"message":{"content":[
            {"type":"tool_result","tool_use_id":id,"is_error":true,"content":text}]}})
    };
    let start = json!({"type":"assistant","message":{"content":[
        {"type":"tool_use","id":"agent","name":"Agent","input":{"description":"Look"}}]}});
    let said = long("\u{1b}[1mBuilding\u{1b}[0m", "error: the last line\n\n");
    let inner = long("Inside", "the end");
    for event in [
        call("short", Value::Null),
        result("short", Value::Null, "fine"),
        call("long", Value::Null),
        result("long", Value::Null, &said),
        start,
        call("inner", json!("agent")),
        result("inner", json!("agent"), &inner),
    ] {
        steps::observe(&mut steps, Provider::Claude, &event, 1);
        chats.store_steps(turn, &mut steps)?;
    }
    assert_eq!(count(&chats), 2);
    let kept = read(&chats, turn);
    assert_eq!(
        (kept[0].output.as_deref(), kept[0].whole),
        (Some("fine"), false)
    );
    // The steps themselves stay small, and read well in an earlier Ruca.
    let shown = kept[1].output.as_deref().unwrap();
    assert!(steps::cut(shown) && shown.starts_with("Building\na line"));
    assert!(kept[1].whole);
    let all = chats.tool_output(turn, "long")?.unwrap();
    assert!(all.start.starts_with("Building\na line"));
    assert!(all.start.ends_with("build\nerror: the last line"));
    assert_eq!((all.end.as_str(), all.left_out), ("", 0));
    let within = &kept[2].agent.as_ref().unwrap().steps[0];
    assert!(within.whole);
    assert_eq!(chats.tool_output(turn, "inner")?.unwrap().start, inner);
    assert_eq!(chats.tool_output(turn, "short")?, None);
    assert_eq!(chats.tool_output(Uuid::new_v4(), "long")?, None);

    // Whoever removes the turn removes them, also an earlier Ruca.
    let gone = "DELETE FROM turns WHERE session=?";
    chats.db.execute(gone, [turn.to_string()]).map_err(db_err)?;
    assert_eq!(count(&chats), 0);
    Ok(())
}

#[test]
fn each_agent_s_long_output_is_taken_whole() {
    let text = long("first", "last");
    let codex = |item: Value| json!({"type":"item.completed","item":item});
    let part =
        |state: Value| json!({"type":"tool_use","part":{"tool":"bash","callID":"a","state":state}});
    for (provider, event) in [
        (
            Provider::Codex,
            codex(json!({"type":"command_execution","id":"a","command":"make",
                "aggregated_output":text,"exit_code":1,"status":"failed"})),
        ),
        (
            Provider::Codex,
            codex(
                json!({"type":"mcp_tool_call","id":"a","tool":"log","status":"completed",
                "result":{"content":[{"type":"text","text":text}]},"error":null}),
            ),
        ),
        (
            Provider::Codex,
            codex(
                json!({"type":"mcp_tool_call","id":"a","tool":"log","status":"failed",
                "result":null,"error":{"message":text}}),
            ),
        ),
        (
            Provider::OpenCode,
            part(json!({"status":"completed","input":{},"output":text})),
        ),
        (
            Provider::OpenCode,
            part(json!({"status":"error","input":{},"error":text})),
        ),
    ] {
        let step = steps::of(provider, &event).pop().unwrap();
        assert!(steps::cut(step.output.as_deref().unwrap()), "{event}");
        assert_eq!(step.all.unwrap().start, text, "{event}");
    }
    let call = json!({"type":"tool_use","tool_id":"a","tool_name":"glob","parameters":{}});
    let result = json!({"type":"tool_result","tool_id":"a","status":"success","output":text});
    let mut kept = vec![];
    for event in [call, result] {
        steps::observe(&mut kept, Provider::Gemini, &event, 1);
    }
    assert_eq!(kept[0].all.as_ref().unwrap().start, text);
}

#[test]
fn an_output_the_agent_put_in_a_file_is_read_from_its_own_folder_only() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("claude");
    let session = "841d3a0c-d002-4d65-8ba1-4301df2cd4f5";
    let folder = home
        .join("projects/-work")
        .join(session)
        .join("tool-results");
    fs::create_dir_all(&folder)?;
    let whole = long("first", "THE END");
    fs::write(folder.join("b1.txt"), &whole)?;
    let secret = root.path().join("secret.txt");
    fs::write(&secret, long("secret", "secret"))?;
    let other = home.join("projects/-work/other/tool-results");
    fs::create_dir_all(&other)?;
    fs::write(other.join("b2.txt"), long("other", "other"))?;
    #[cfg(unix)]
    for (file, link) in [
        (&secret, folder.join("link.txt")),
        (&folder.join("b1.txt"), root.path().join("in.txt")),
    ] {
        std::os::unix::fs::symlink(file, link)?;
    }

    let told = |path: &Path| {
        let mut steps = vec![];
        // As Claude 2.1.358 says it, with the first 2 KB behind it.
        let said = format!(
            "<persisted-output>\nOutput too large (223.5KB). Full output saved to: {}\n\nPreview (first 2KB):\nfirst\n...\n</persisted-output>",
            path.display()
        );
        for event in [
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"a","name":"Bash","input":{"command":"make"}}]}}),
            json!({"type":"user","session_id":session,"message":{"content":[
                {"type":"tool_result","tool_use_id":"a","content":said,"is_error":false}]}}),
        ] {
            steps::observe(&mut steps, Provider::Claude, &event, 1);
            let projects = home.join("projects");
            saved(&mut steps, Provider::Claude, &event, Some(&projects));
        }
        steps.remove(0)
    };
    let step = told(&folder.join("b1.txt"));
    assert_eq!(step.all.unwrap().start, whole);
    assert!(step.output.unwrap().starts_with("first\na line"));
    for elsewhere in [
        secret.clone(),
        other.join("b2.txt"),
        folder.join("link.txt"),
        // Nothing but its name is looked at, wherever it leads.
        root.path().join("in.txt"),
        folder.join("../../../../../secret.txt"),
        folder.join("gone.txt"),
        folder.clone(),
    ] {
        let step = told(&elsewhere);
        assert_eq!(step.all, None, "{}", elsewhere.display());
        assert!(step.output.unwrap().starts_with("<persisted-output>"));
    }

    let mcp = format!(
        "Error: result (223,500 characters) exceeds maximum allowed tokens. Output has been saved to {}.\nFormat: Plain text",
        folder.join("b1.txt").display()
    );
    assert_eq!(claude_s(&mcp).map(Path::new), Some(&*folder.join("b1.txt")));
    // A tool may print such words about anything.
    assert_eq!(claude_s("log: Full output saved to: /tmp/a"), None);

    // As OpenCode 1.19.6 says it, and version 2 one level further in.
    let folder = root.path().join("share/opencode/tool-output");
    fs::create_dir_all(&folder)?;
    let file = folder.join("tool_2ad572258001Xwy2ivVRZiJOF2");
    fs::write(&file, &whole)?;
    let like = root.path().join("repository/opencode/tool-output/tool_1");
    fs::create_dir_all(like.parent().unwrap())?;
    fs::write(&like, &whole)?;
    let taken = |steps: &mut Vec<Step>, event: &Value| {
        steps::observe(steps, Provider::OpenCode, event, 1);
        saved(steps, Provider::OpenCode, event, Some(&folder))
    };
    for (path, read) in [(&file, true), (&secret, false), (&like, false)] {
        for metadata in [
            json!({"outputPath":path}),
            json!({"metadata":{"outputPath":path}}),
        ] {
            let event = json!({"type":"tool_use","part":{"tool":"bash","callID":"a","state":{
                "status":"completed","input":{},"output":"...output truncated...","metadata":metadata}}});
            let mut steps = vec![];
            assert_eq!(taken(&mut steps, &event), read);
            assert_eq!(steps[0].all.is_some(), read);
        }
    }
    // Why it ended a command stands only in what it reports.
    let why = "<shell_metadata>\nended after 120000 ms\n</shell_metadata>";
    for shown in ["the end".to_owned(), "a line\n".repeat(1000)] {
        let event = json!({"type":"tool_use","part":{"tool":"bash","callID":"a","state":{
            "status":"completed","input":{},"output":format!("{shown}\n\n{why}"),
            "metadata":{"outputPath":file}}}});
        let mut steps = vec![];
        assert!(taken(&mut steps, &event));
        let all = steps[0].all.take().unwrap();
        assert_eq!(all.start, format!("{whole}\n\n{why}"));
    }
    // Of one that begins with what is no text, the end is kept, and what the agent said of it.
    fs::write(&file, [vec![0; START + END], b"the end".to_vec()].concat())?;
    let event = json!({"type":"tool_use","part":{"tool":"bash","callID":"a","state":{
        "status":"completed","input":{},"output":"the end","metadata":{"outputPath":file}}}});
    let mut steps = vec![];
    assert!(taken(&mut steps, &event));
    assert_eq!(steps[0].output.as_deref(), Some("the end"));
    assert_eq!(steps[0].all.take().unwrap().end, "the end");
    Ok(())
}

#[test]
fn a_turn_of_long_commands_stays_small_enough_to_be_written_with_each_event() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let turn = turn(&chats, root.path())?;
    let script = format!("cat <<EOF\n{}EOF", "a line\n".repeat(1100));
    let mut steps = vec![steps::step("Ran", &script); LIMIT];
    chats.store_steps(turn, &mut steps)?;
    let kept = read(&chats, turn);
    assert_eq!(kept[LIMIT - 1].told(), (&*script, false));
    assert!(kept[0].told().1 && script.starts_with(kept[0].told().0));
    assert!(serde_json::to_string(&kept)?.len() < 900 * 1024);
    Ok(())
}

#[test]
fn long_outputs_are_looked_for_where_the_agent_was_told_to_keep_its_files() {
    let mut cmd = Command::new("agent");
    let of = |cmd: &Command, provider| folder(provider, cmd, Path::new("/w"));
    cmd.env("CLAUDE_CONFIG_DIR", "/c")
        .env("XDG_DATA_HOME", "data");
    assert_eq!(of(&cmd, Provider::Claude), Some("/c/projects".into()));
    let data = "/w/data/opencode/tool-output";
    assert_eq!(of(&cmd, Provider::OpenCode), Some(data.into()));
    assert_eq!(of(&cmd, Provider::Codex), None);
    cmd.env_remove("CLAUDE_CONFIG_DIR").env("XDG_DATA_HOME", "");
    let home = |path: &str| Some(dirs::home_dir().unwrap().join(path));
    assert_eq!(of(&cmd, Provider::Claude), home(".claude/projects"));
    let data = ".local/share/opencode/tool-output";
    assert_eq!(of(&cmd, Provider::OpenCode), home(data));
}

#[test]
fn a_huge_file_is_read_at_its_ends() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("huge");
    // The cut falls inside a character on both sides.
    let text = format!("x{}\u{1b}[31mdone\u{1b}[0m\n", "한".repeat(1_000_000));
    fs::write(&path, &text)?;
    let all = Output::read(&path)?;
    assert!(all.start.starts_with("x한") && all.start.ends_with('한'));
    assert!(all.end.starts_with('한') && all.end.ends_with("한done"));
    assert_eq!(all.left_out, (text.len() - START - END) as u64);
    // What is no text is shown as such, not refused.
    fs::write(&path, b"a\xff\xfeb")?;
    assert_eq!(Output::read(&path)?.start, "a\u{fffd}\u{fffd}b");
    // It does not take more room than text.
    fs::write(&path, b"\xff\xff\xffa".repeat(END))?;
    let all = Output::read(&path)?;
    assert!(all.start.len() <= START && all.end.len() <= END);
    // Nobody waits for what another program put in the file's place.
    #[cfg(unix)]
    {
        let (pipe, link) = (root.path().join("pipe"), root.path().join("link"));
        assert!(Command::new("mkfifo").arg(&pipe).status()?.success());
        std::os::unix::fs::symlink(&path, &link)?;
        assert!(Output::read(&pipe).is_err() && Output::read(&link).is_err());
    }
    Ok(())
}

#[test]
fn the_oldest_make_room_and_a_full_disk_costs_the_turn_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(root.path())?.chats()?;
    let turn = turn(&chats, root.path())?;
    let all = Output::of(&"x".repeat(100));
    for id in 0..10 {
        store(&chats.db, turn, &id.to_string(), &all, 800)?;
    }
    let left: Vec<_> = (0..10)
        .filter(|id| chats.tool_output(turn, &id.to_string()).unwrap().is_some())
        .collect();
    // Down to seven eighths each time that the room is used up.
    assert_eq!(left, [2, 3, 4, 5, 6, 7, 8, 9]);

    let step = || Step {
        output: steps::output(&"x".repeat(5000)),
        all: Some(all.clone()),
        ..Step::default()
    };
    let mut steps = vec![step()];
    attachments::DISK.set(Some(attachments::SPARE + images::LEFT_FREE));
    chats.store_steps(turn, &mut steps)?;
    attachments::DISK.set(None);
    let kept = read(&chats, turn);
    assert!(!kept[0].whole && steps::cut(kept[0].output.as_deref().unwrap()));

    // One without an id of its agent's gets one.
    let mut steps = vec![step()];
    chats.store_steps(turn, &mut steps)?;
    let kept = read(&chats, turn);
    let id = kept[0].id.as_deref().unwrap();
    assert!(kept[0].whole && chats.tool_output(turn, id)?.is_some());
    Ok(())
}

#[test]
fn an_edit_that_landed_and_a_step_too_many_leave_nothing_behind() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(root.path())?.chats()?;
    let turn = turn(&chats, root.path())?;
    let mut steps = vec![Step::default(); LIMIT];
    steps[0] = Step {
        id: Some("e".into()),
        edit: Some(Default::default()),
        ..Step::default()
    };
    for id in ["e", "late"] {
        let event = json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":id,"content":long("a", "b")}]}});
        steps::observe(&mut steps, Provider::Claude, &event, 1);
    }
    chats.store_steps(turn, &mut steps)?;
    assert_eq!((count(&chats), steps[0].output.is_none()), (0, true));
    Ok(())
}
