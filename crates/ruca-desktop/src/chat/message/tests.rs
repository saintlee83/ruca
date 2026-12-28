use super::*;
use crate::{
    Desktop,
    tabs::{Tab, Tabs},
};
use egui::{OutputCommand, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Uuid, chat::Provider};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) type Window = Harness<'static, Desktop>;
pub(super) fn window(root: &Path, answer: &str) -> io::Result<(Window, PathBuf, Uuid)> {
    let mut h = crate::tests::window(root)?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.settings.autosave = false;
    app.settings.markdown_view = "preview".into();
    let id = app.sessions.chats()?.create(&path, Provider::Codex)?;
    let db =
        rusqlite::Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    db.execute("INSERT INTO turns(chat,session,state,prompt,answer,created) VALUES(?,?,'completed','Original prompt',?,1)",
        rusqlite::params![id.to_string(),Uuid::new_v4().to_string(),answer]).unwrap();
    let mut tabs = Tabs::new(
        vec![Tab::Browser, Tab::Conversation(id, "Answer".into())],
        0,
    );
    tabs.move_to_group(1, true, false, false);
    tabs.focus(0);
    app.benches.insert(path.clone(), tabs);
    h.set_size(egui::vec2(1400., 960.));
    h.run_steps(5);
    Ok((h, path, id))
}

pub(super) fn copied(h: &mut Window, expected: &str) {
    h.run_steps(1);
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&OutputCommand::CopyText(expected.to_owned())),
        "missing copy of {expected:?}: {:?}",
        h.output().platform_output.commands
    );
    h.run_steps(3);
}

#[test]
fn two_code_blocks_wrap_independently_and_copy_the_original_text() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let long = format!("let first = \"{}\";", "한글abcdef".repeat(26));
    let markdown =
        format!("Before\n\n````rust\n{long}\n````\n\n> ```text\n> second snippet\n> ```\n\nAfter");
    let (mut h, _, id) = window(temp.path(), &markdown)?;
    assert_eq!(h.get_all_by_label("Wrap lines").count(), 2);
    let code = |h: &Window| {
        let text = |value: Option<String>| value.is_some_and(|v| v.contains("let first"));
        let code = h.get_by(|n| n.role() == Role::Label && text(n.value()));
        code.rect().height()
    };
    let before = code(&h);
    h.get_all_by_label("Wrap lines").next().unwrap().click();
    h.run_steps(4);
    assert!(code(&h) > before);
    assert_eq!(h.get_all_by_label("Wrap lines").count(), 1);
    h.get_by_label("Disable line wrap");
    h.get_all_by_label("Copy code").next().unwrap().click();
    copied(
        &mut h,
        &format!("{long}{}", if cfg!(windows) { "\r\n" } else { "\n" }),
    );
    h.get_by_label("second snippet").click_secondary();
    h.run_steps(3);
    h.get_all_by_label("Copy code")
        .find(|n| n.rect().width() > 50.)
        .unwrap()
        .click();
    copied(
        &mut h,
        if cfg!(windows) {
            "second snippet\r\n"
        } else {
            "second snippet\n"
        },
    );
    let db =
        rusqlite::Connection::open(h.state().store.profile_dir().join("sessions/chats.sqlite3"))
            .unwrap();
    db.execute(
        "UPDATE turns SET answer=?",
        [format!("{markdown}\n\nstream continued")],
    )
    .unwrap();
    h.state_mut().conversations.get_mut(&id).unwrap().updated = None;
    h.run_steps(3);
    h.get_by_label("Disable line wrap").click();
    h.run_steps(3);
    assert_eq!(h.get_all_by_label("Wrap lines").count(), 2);
    assert_eq!(code(&h), before);
    Ok(())
}

#[test]
fn a_block_that_grows_keeps_its_colors_while_a_worker_reads_the_rest() {
    use crate::workbench::text_layout::colors::STARTED;
    use std::time::{Duration, Instant};
    let line = "def b(): return 'one'  # two\n";
    let started = STARTED.get();
    let mut h = Harness::builder().build_ui_state(
        |ui, code: &mut String| {
            let job = colored(ui, Id::new("block"), code, "py");
            ui.label(job);
        },
        line.to_owned(),
    );
    // How often the color changes, in the whole text.
    let changes = |h: &Harness<'_, String>| {
        let shapes = h.output().shapes.iter();
        let mut jobs = shapes.filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(&text.galley.job),
            _ => None,
        });
        let job = jobs.next().expect("the code");
        assert_eq!(job.text, *h.state());
        let mut colors: Vec<_> = job.sections.iter().map(|s| s.format.color).collect();
        colors.dedup();
        colors.len()
    };
    let read = |h: &mut Harness<'_, String>, most: usize| {
        let until = Instant::now() + Duration::from_secs(90);
        while changes(h) < most {
            assert!(Instant::now() < until, "no colors");
            std::thread::sleep(Duration::from_millis(5));
            h.run_steps(1);
        }
    };
    read(&mut h, 4);
    assert_eq!(STARTED.get(), started + 1);
    let one = changes(&h);
    for _ in 0..200 {
        h.state_mut().push_str(line);
        h.run_steps(1);
        assert!(changes(&h) >= one);
    }
    // A reply that is written is not read once for each piece that comes.
    assert!(STARTED.get() < started + 200);
    read(&mut h, 201 * (one - 1));
}

#[test]
fn identical_link_labels_retain_the_clicked_target_across_code_and_reference_definitions()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let text = "[same][web]\n\n```txt\n[web]: https://wrong.invalid\n```\n\n[same][file]\n\n[web]: https://example.invalid/docs?p=1#section\n[file]: src/%ED%95%9C%20%EA%B8%80.md#L2C3";
    let (mut h, path, _) = window(temp.path(), text)?;
    fs::create_dir(path.join("src"))?;
    // The Markdown link is a URL. Copy Path uses the platform's separator.
    let native = Path::new("src").join("한 글.md");
    let name = native.as_path();
    let original = "one\n한글z\nlast";
    fs::write(path.join(name), original)?;
    h.get_all_by_role_and_label(Role::Link, "same")
        .next()
        .unwrap()
        .click_secondary();
    h.run_steps(3);
    h.get_by_label("Copy link").click();
    copied(&mut h, "https://example.invalid/docs?p=1#section");
    h.get_all_by_role_and_label(Role::Link, "same")
        .nth(1)
        .unwrap()
        .click_secondary();
    h.run_steps(3);
    h.get_by_label("Copy Path").click();
    copied(&mut h, &path.join(name).display().to_string());
    assert!(h.state().explorer.as_ref().unwrap().documents.is_empty());
    h.get_all_by_role_and_label(Role::Link, "same")
        .nth(1)
        .unwrap()
        .click();
    h.run_steps(1);
    assert!(
        !h.output()
            .platform_output
            .commands
            .iter()
            .any(|c| matches!(c, OutputCommand::OpenUrl(_)))
    );
    h.run_steps(4);
    let tabs = &h.state().benches[&path];
    assert!(tabs.in_group(tabs.front));
    assert!(matches!(tabs.front(),Some(Tab::File(file)) if file==name));
    let editor = tabs.editor_id(&path, name).with("source");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(editor));
    assert!(!h.state().previews.contains(name));
    let cursor = egui::TextEdit::load_state(&h.ctx, editor)
        .unwrap()
        .cursor
        .char_range()
        .unwrap();
    assert_eq!(cursor.primary.index, 6);
    h.input_mut().events.push(egui::Event::Text("X".into()));
    h.run_steps(3);
    let explorer = h.state().explorer.as_ref().unwrap();
    assert_eq!(
        explorer.documents[explorer.active].text,
        "one\n한글Xz\nlast"
    );
    assert_eq!(fs::read_to_string(path.join(name))?, original);
    Ok(())
}

#[test]
fn rejected_local_targets_never_escape_to_browser_and_web_links_still_open() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, _, _) = window(
        temp.path(),
        "[outside](../no) [missing](src/missing.rs:7) [remote](file://other/hidden) [scheme](javascript:malicious) [web](https://example.invalid/docs)",
    )?;
    // The text of a link can name another address than it opens.
    h.get_by_role_and_label(Role::Link, "web").hover();
    h.run_steps(8);
    h.get_by_label("https://example.invalid/docs");
    for name in ["outside", "missing", "remote", "scheme"] {
        h.get_by_role_and_label(Role::Link, name).click();
        h.run_steps(1);
        assert!(
            !h.output()
                .platform_output
                .commands
                .iter()
                .any(|c| matches!(c, OutputCommand::OpenUrl(_)))
        );
        h.run_steps(3);
        assert!(h.state().explorer.as_ref().unwrap().documents.is_empty());
    }
    h.get_by_role_and_label(Role::Link, "web").click();
    h.run_steps(1);
    assert!(h.output().platform_output.commands.iter().any(
        |c| matches!(c,OutputCommand::OpenUrl(open) if open.url=="https://example.invalid/docs")
    ));
    // Pages that share the cache do not take over the chat's links and code blocks, which
    // would be plain text there.
    let cache = &h.state().markdown;
    assert!(cache.render_link.is_none() && cache.render_code_block.is_none());
    Ok(())
}

#[test]
fn find_reveals_offscreen_code_without_counting_fence_labels_or_reference_destinations()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let text = format!(
        "[documentation][more]\n\n```needle\n{}needle\n```\n\n[more]: https://example.invalid/needle",
        "한글abcdef".repeat(50)
    );
    let (mut h, _, _) = window(temp.path(), &text)?;
    h.get_by_label("Find in chat").click();
    h.run_steps(3);
    h.input_mut()
        .events
        .push(egui::Event::Text("needle".into()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    while h.query_by_label("1/1").is_none() {
        h.run_steps(2);
        assert!(
            std::time::Instant::now() < deadline,
            "expected a single visible hit"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.run_steps(6);
    let warning = theme::palette(&h.ctx).status_warning;
    let check = |h: &Window| {
        assert!(
            h.output().shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(rect) if rect.stroke.color==warning && rect.stroke.width==1.5
                    && shape.clip_rect.intersects(rect.rect)
                    && rect.rect.right()<1400.
                    && rect.rect.left()>600.
            )),
            "the hit should scroll into the code block's viewport"
        );
    };
    check(&h);
    h.get_by_label("Wrap lines").click();
    h.run_steps(3);
    check(&h);
    h.get_by_label("Disable line wrap").click();
    h.run_steps(3);
    check(&h);
    Ok(())
}

#[test]
fn a_second_view_of_the_same_turn_cannot_clear_the_first_views_menu() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, id) = window(temp.path(), "[site](https://example.invalid/same)")?;
    let app = h.state_mut();
    app.chat_panes
        .insert(path.clone(), crate::chat::Chat::of(id));
    let mut tabs = Tabs::new(vec![Tab::Chat, Tab::Conversation(id, "Copy".into())], 0);
    tabs.move_to_group(1, true, false, false);
    tabs.focus(0);
    app.benches.insert(path, tabs);
    h.run_steps(4);
    assert_eq!(h.get_all_by_role_and_label(Role::Link, "site").count(), 2);
    h.get_all_by_role_and_label(Role::Link, "site")
        .next()
        .unwrap()
        .click_secondary();
    h.run_steps(4);
    h.get_by_label("Copy link").click();
    copied(&mut h, "https://example.invalid/same");
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn explicit_workspace_previews_from_chat_stay_in_the_originating_group() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, _) = window(
        temp.path(),
        "[html](site%20preview.HTML) [md](guide.md#L1) [hidden](.hidden/page.html) [external](https://example.org/index.html)",
    )?;
    fs::write(path.join("site preview.HTML"), "<p>Hello</p>")?;
    fs::write(path.join("guide.md"), "# Hello")?;
    fs::create_dir(path.join(".hidden"))?;
    fs::write(path.join(".hidden/page.html"), "private")?;
    for label in ["hidden", "external"] {
        h.get_by_role_and_label(Role::Link, label).click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label("Open in Ruca Browser").is_none());
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
    }
    h.get_by_role_and_label(Role::Link, "html")
        .click_secondary();
    h.run_steps(3);
    h.get_by_label("Open in Ruca Browser").click();
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    let Some(Tab::BrowserPage(id)) = tabs.front() else {
        panic!("expected local browser")
    };
    assert!(tabs.in_group(tabs.front));
    assert_eq!(
        tabs.browser_pages.title(*id).as_deref(),
        Some("site preview.HTML · Preview")
    );
    assert!(tabs.browser_pages.saved_address(*id).is_none());
    assert!(h.state().browser.address().is_none());
    let at = tabs
        .list
        .iter()
        .position(|t| matches!(t, Tab::Conversation(..)))
        .unwrap();
    h.state_mut().benches.get_mut(&path).unwrap().focus(at);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Link, "md").click_secondary();
    h.run_steps(3);
    h.get_by_label("Open Markdown Preview").click();
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    assert!(tabs.in_group(tabs.front));
    assert!(matches!(tabs.front(),Some(Tab::File(file)) if file==Path::new("guide.md")));
    assert!(h.state().previews.contains(Path::new("guide.md")));
    Ok(())
}

#[test]
fn find_opens_a_folded_section_and_a_picture_waits_for_its_button() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let text = "<details><summary>Log</summary>\n\na needle\n\n</details>\n\n\
        ![shot](https://a.example/1.png) ![local](out/a.png)";
    // No fake web: asking for a picture would end the test.
    let (mut h, path, _) = window(temp.path(), text)?;
    let drawn = |h: &Window, wanted: &str| {
        h.output()
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == wanted))
    };
    assert!(!drawn(&h, "a needle"));
    h.get_by_label("Load image: shot");
    h.get_by_label("Find in chat").click();
    h.run_steps(3);
    h.input_mut()
        .events
        .push(egui::Event::Text("needle".into()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.query_by_label("1/1").is_none() {
        h.run_steps(2);
        assert!(
            std::time::Instant::now() < deadline,
            "no hit in the section"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.run_steps(4);
    assert!(drawn(&h, "a needle"));
    let warning = theme::palette(&h.ctx).status_warning;
    assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Rect(rect) if rect.stroke.color == warning && rect.stroke.width == 1.5)));
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(!drawn(&h, "a needle"));

    // A file that the reply names as a picture opens as a link to it does.
    fs::create_dir(path.join("out"))?;
    fs::write(path.join("out/a.png"), "")?;
    h.get_by_role_and_label(Role::Link, "local").click();
    h.run_steps(5);
    let front = h.state().benches[&path].front();
    assert!(matches!(front, Some(Tab::Image(file)) if file == Path::new("out/a.png")));
    Ok(())
}
