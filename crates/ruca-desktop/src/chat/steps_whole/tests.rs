use crate::chat::{
    edit_cards::tests::{Window, click, drawn, window},
    egui, file_link,
    outputs::tests::seen,
    steps::Step,
};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

type View = Harness<'static, Window>;

/// A chat of one finished turn whose steps the database has as `steps`, unfolded.
fn chat(root: &Path, steps: Value) -> io::Result<View> {
    let steps: Vec<Step> = serde_json::from_value(steps)?;
    let mut h = window(root, &[steps])?;
    click(&mut h, "Worked for 2s");
    Ok(h)
}

/// Whether the text shows once the pointer rests on what `label` names.
fn hovering(h: &mut View, label: &str, text: &str) -> bool {
    h.get_by_label(label).hover();
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < until {
        h.run_steps(4);
        if seen(h, text).is_some() {
            return true;
        }
    }
    false
}

fn copied(h: &View, text: &str) -> bool {
    let done = &h.output().platform_output.commands;
    done.iter()
        .any(|done| matches!(done, egui::OutputCommand::CopyText(copied) if copied == text))
}

#[test]
fn a_command_of_many_lines_is_one_in_its_row_and_whole_unfolded() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let script = "cat <<EOF > a\none\ntwo\nEOF";
    let mut h = chat(
        root.path(),
        json!([{"action": "Ran", "target": "cat <<EOF > a", "output": "done",
            "full": {"text": script}}]),
    )?;
    // The row shows a line; a screen reader has them all.
    assert!(seen(&h, "cat <<EOF > a").is_some() && seen(&h, "two").is_none());
    let row = h.get_by_label(script).rect();
    assert!(row.height() < 24., "{row:?}");
    assert!(hovering(&mut h, script, "two"));
    h.input_mut().events.push(egui::Event::PointerGone);
    h.run_steps(4);
    assert!(seen(&h, "two").is_none());

    click(&mut h, "Command and output");
    assert!(seen(&h, "two").is_some() && seen(&h, "done").is_some());
    assert!(!drawn(&h, "was not kept"));
    h.get_by_label("Copy command").click();
    h.run_steps(1);
    assert!(copied(&h, script));
    // Folded again, it is let go of.
    click(&mut h, "Command and output");
    h.run_steps(20);
    assert!(h.state().chat.outputs.1.is_empty());
    Ok(())
}

#[test]
fn a_command_that_was_cut_says_so_also_one_of_an_earlier_ruca() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let long = format!("{}the end", "a\n".repeat(30));
    let mut h = chat(
        root.path(),
        json!([{"action": "Ran", "target": "a", "full": {"text": long, "cut": true}}]),
    )?;
    // Under the pointer it is as much as fits.
    assert!(hovering(&mut h, &long, "Unfold the step to see more."));
    assert!(seen(&h, "the end").is_none());
    // Nothing was printed, but there is more to see.
    click(&mut h, "Command");
    h.get_by_label("The rest of the command was not kept.");

    let old = format!("{}…", "x".repeat(200));
    let root = tempfile::tempdir()?;
    let mut h = chat(
        root.path(),
        json!([{"action": "Ran", "target": old}, {"action": "Ran", "target": "ls"}]),
    )?;
    // The one with all of its words in its row has nothing to unfold.
    click(&mut h, "Command");
    h.get_by_label("The rest of the command was not kept.");
    Ok(())
}

#[test]
fn a_line_with_no_room_for_a_command_offers_all_of_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let long = format!("{} --last", "cargo test ".repeat(15));
    let step = json!([{"action": "Ran", "target": long}]);
    let mut h = chat(root.path(), step)?;
    assert!(seen(&h, "--last").is_none());
    click(&mut h, "Command");
    assert!(seen(&h, "--last").is_some());
    Ok(())
}

#[test]
fn a_file_opens_at_its_line_and_tells_its_path_from_the_workspace() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let folder = ruca_workspace::canonical_path(root.path())?;
    let read = |path: &Path| json!({"action": "Read", "target": "a b.rs", "path": path, "line": 3});
    let inside = read(&folder.join("src/a b.rs"));
    let agent = json!({"action": "Started agent", "target": "Look", "agent": {"name": "Look",
        "prompt": {"text": "Look"}, "state": "completed", "steps": [inside],
        "answer": {"text": "Seen"}}});
    std::fs::create_dir(folder.join("src"))?;
    std::fs::write(folder.join("src/a b.rs"), "1\n2\n3\n")?;
    let dir = cap_std::fs::Dir::open_ambient_dir(&folder, cap_std::ambient_authority())?;
    let scope = crate::terminal::LinkWorkspace {
        path: &folder,
        root: &dir,
    };
    // The same among the steps of a subagent.
    for steps in [json!([inside]), json!([agent])] {
        let mut h = chat(&folder, steps)?;
        if !drawn(&h, "a b.rs") {
            h.get_by_label_contains("Look, ").click();
            h.run_steps(4);
        }
        click(&mut h, "a b.rs");
        let link = "#orca-native-chat-file=src/a%20b.rs:3";
        assert_eq!(h.state().asked, [link]);
        let found = file_link(link, scope).unwrap();
        assert_eq!(found.path, Path::new("src/a b.rs"));
        assert_eq!(found.position.unwrap().byte("1\n2\n3\n"), 4);
        assert!(hovering(&mut h, "a b.rs", "src/a b.rs:3"));
        click(&mut h, "Details");
        h.get_by_label("Copy path").click();
        h.run_steps(1);
        assert!(copied(&h, "src/a b.rs:3"));
    }

    // One elsewhere is told by its whole path, and is no file of the workspace for the link.
    let outside = folder.parent().unwrap().join("a b.rs");
    let mut h = chat(&folder, json!([read(&outside)]))?;
    let node = h.get_by_label("a b.rs");
    let told = node.accesskit_node().description();
    assert_eq!(told, Some(format!("{}:3", outside.display())));
    click(&mut h, "a b.rs");
    assert_eq!(h.state().asked.len(), 1);
    assert!(file_link(&h.state().asked[0], scope).is_none());
    Ok(())
}

#[test]
fn a_search_says_what_it_looked_for_and_where() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let folder = ruca_workspace::canonical_path(root.path())?;
    let h = chat(
        &folder,
        json!([
            {"action": "Searched", "target": "foo", "path": folder.join("src")},
            {"action": "Searched", "target": "bar", "path": folder},
        ]),
    )?;
    for said in ["foo", "in", "src", "bar"] {
        h.get_by_label(said);
    }
    // All of it stands in the row.
    assert!(!drawn(&h, "Details"));
    Ok(())
}

#[test]
fn a_tool_of_an_mcp_server_is_told_with_its_server() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let h = chat(
        root.path(),
        json!([
            // As Claude names it, in chats of an earlier Ruca too, and as Codex does.
            {"action": "mcp__github__find", "target": "bugs"},
            {"action": "Called", "target": "send", "server": "mail", "failed": true, "started_ms": 1},
            {"action": "Called", "target": "old"},
        ]),
    )?;
    assert_eq!(h.get_all_by_label("Called").count(), 2);
    for said in [
        "find",
        "of the MCP server github",
        "bugs",
        "Tried to call",
        "send",
        "of the MCP server mail",
        "old",
    ] {
        h.get_by_label(said);
    }
    Ok(())
}

#[test]
fn hidden_characters_are_shown_as_their_codes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = chat(
        root.path(),
        json!([
            {"action": "Ran", "target": "rm \u{202e}a\u{7}", "full": {"text": "rm \u{202e}a\u{7}\nls"}},
            {"action": "Read", "target": "x\u{202e}y.rs", "path": "src/x\u{202e}y.rs"},
            {"action": "Edited", "target": "a.rs", "edit": {"path": "s\u{202e}c/a.rs",
                "kind": "edited", "landed": true, "added": 1, "patch": "@@ -0,0 +1,1 @@\n+a\n"}},
        ]),
    )?;
    h.get_by_label("rm ⟨U+202E⟩a⟨U+0007⟩\nls");
    h.get_by_label("x⟨U+202E⟩y.rs");
    // In the list of the turn's files too.
    h.get_by_label("s⟨U+202E⟩c/");
    click(&mut h, "Command");
    assert!(seen(&h, "ls").is_some() && !drawn(&h, "\u{202e}"));
    h.get_by_label("Copy command").click();
    h.run_steps(1);
    assert!(copied(&h, "rm ⟨U+202E⟩a⟨U+0007⟩\nls"));
    Ok(())
}
