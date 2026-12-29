use super::*;
const FIELD: &str = "Find in markdown preview";

pub(super) fn toggle(h: &mut Window) {
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
    h.run_steps(4);
}

pub(super) fn text_query(h: &mut Window, text: &str) {
    command(h, Key::F);
    assert!(h.get_all_by_label(FIELD).any(|node| node.is_focused()));
    type_text(h, text);
    h.run_steps(3);
}

fn enter(h: &mut Window, shift: bool) {
    h.key_press_modifiers(
        if shift {
            Modifiers::SHIFT
        } else {
            Modifiers::NONE
        },
        Key::Enter,
    );
    h.run_steps(4);
}

#[test]
fn preview_find_counts_visible_occurrences_and_preserves_literal_backticks() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let body = "# Needle\n\n[**needle**](https://example.org/needle) and NEEDLE needle.\n\nUse [`key`](https://example.org)`` `value` ``.\n\n```js\nconst x = 'needle';\n```\n";
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("guide.md", body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    text_query(&mut h, "needle");
    h.get_by_label("1/5");
    assert!(h.state().find.is_none());
    enter(&mut h, true);
    h.get_by_label("5/5");
    h.key_press(Key::Enter);
    let said = crate::controls::spoken::tests::heard(&mut h, 6);
    assert_eq!(said, ["1/5"], "the count is read out");
    h.get_by_label("1/5");
    h.get_by_label("Next match").click();
    h.run_steps(3);
    h.get_by_label("2/5");
    h.get_by_label("Previous match").click();
    h.run_steps(3);
    h.get_by_label("1/5");
    text_query(&mut h, "example.org");
    h.get_by_label("No results");
    text_query(&mut h, "`value`");
    h.get_by_label("1/1");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label(FIELD).is_none());
    toggle(&mut h);
    assert!(source(&h, "guide.md").has_focus());
    assert_eq!(texts(&h)[1], body);
    assert!(h.state().find.is_none());
    Ok(())
}

#[test]
fn preview_find_marks_a_word_written_in_parts_in_its_place() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let apart = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}";
    let body = format!("한글\n\nx {apart}\n\ncafe\u{301}\n");
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("guide.md", &body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    text_query(&mut h, "한글");
    h.get_by_label("1/2");
    enter(&mut h, false);
    h.get_by_label("2/2");
    let line = h.get_by_label(&format!("x {apart}")).rect();
    let marks = selected(&h);
    assert_eq!(marks.len(), 1);
    assert!(line.y_range().contains(marks[0].center().y));
    assert!(marks[0].left() > line.left() + 4. && marks[0].right() <= line.right() + 2.);
    text_query(&mut h, "CAFÉ");
    h.get_by_label("1/1");
    Ok(())
}

fn file_id(h: &Window, name: &str) -> egui::Id {
    editor_view::id(h.state().workspace.as_ref().unwrap(), Path::new(name))
}

fn preview(h: &Window, name: &str) -> egui::Response {
    h.ctx
        .read_response(file_id(h, name).with("preview-body"))
        .expect("preview surface")
}

fn offset(h: &Window, name: &str) -> f32 {
    let id = file_id(h, name).with("preview-scroll");
    h.ctx.data(|d| d.get_temp::<egui::Vec2>(id)).unwrap().y
}

fn press_preview(h: &mut Window, name: &str) {
    let pos = preview(h, name).interact_rect.center();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerMoved(pos));
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    h.run_steps(2);
}

fn scroll(h: &mut Window, name: &str) {
    let pos = preview(h, name).interact_rect.center();
    h.input_mut().events.extend([
        Event::PointerMoved(pos),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., -740.),
            modifiers: Default::default(),
        },
    ]);
    h.run_steps(30);
}

fn selected(h: &Window) -> Vec<Rect> {
    let accent = theme::palette(&h.ctx).status_warning;
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| {
            if let egui::Shape::Rect(outline) = &shape.shape
                && outline.stroke.color == accent
                && outline.stroke.width == 1.5
                && shape.clip_rect.intersects(outline.rect)
            {
                Some(outline.rect)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn preview_find_scrolls_to_each_hit_and_returns_to_the_original_reading_position() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let body = format!(
        "# First needle\n\n{}\n## Last\n\nneedle needle\n",
        "A long paragraph here.\n\n".repeat(84)
    );
    let mut h = split(
        temp.path(),
        [("left.txt", "left"), ("guide.md", &body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    scroll(&mut h, "guide.md");
    let old = offset(&h, "guide.md");
    assert!(old > 400.);
    text_query(&mut h, "needle");
    h.get_by_label("1/3");
    assert!(offset(&h, "guide.md") < 20.);
    assert_eq!(selected(&h).len(), 1);
    enter(&mut h, false);
    h.get_by_label("2/3");
    assert!(offset(&h, "guide.md") > old + 200.);
    let first = selected(&h);
    assert_eq!(first.len(), 1);
    enter(&mut h, false);
    h.get_by_label("3/3");
    let second = selected(&h);
    assert_eq!(second.len(), 1);
    assert!(first[0].right() < second[0].left(), "{first:?} {second:?}");
    assert!((first[0].center().y - second[0].center().y).abs() < 1.);
    let gold = Color32::from_rgb(0xfa, 0xcc, 0x15).gamma_multiply(0.25);
    assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Rect(r) if r.fill == gold && r.rect.contains(first[0].center()))));
    h.key_press(Key::Escape);
    h.run_steps(5);
    assert!(selected(&h).is_empty());
    assert!((offset(&h, "guide.md") - old).abs() < 2.);
    assert!(preview(&h, "guide.md").has_focus());
    command(&mut h, Key::F);
    h.get_by_label("0/0");
    Ok(())
}

#[test]
fn preview_find_routes_only_the_clicked_half_and_keeps_the_source_selection() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let text = "abc [link](https://example.org/abc)";
    let mut h = split(
        temp.path(),
        [("left.txt", "left"), ("guide.md", text)],
        true,
    )?;
    h.state_mut().side_previews.insert("guide.md".into());
    h.run_steps(4);
    click_source(&mut h, "guide.md");
    command(&mut h, Key::A);
    press_preview(&mut h, "guide.md");
    text_query(&mut h, "abc");
    h.get_by_label("1/1");
    assert!(h.state().find.is_none());
    let id = file_id(&h, "guide.md").with("source");
    let selection = egui::TextEdit::load_state(&h.ctx, id)
        .unwrap()
        .cursor
        .char_range()
        .unwrap();
    assert_eq!(selection.as_sorted_char_range(), 0..text.chars().count());
    click_source(&mut h, "guide.md");
    command(&mut h, Key::F);
    type_text(&mut h, "abc");
    h.get_by_label("2 found");
    h.get_by_label("1/1");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().find.is_none());
    h.get_by_label(FIELD);
    press_preview(&mut h, "guide.md");
    command(&mut h, Key::F);
    h.get_by_label("Close search").click();
    h.run_steps(3);
    assert!(preview(&h, "guide.md").has_focus());
    assert_eq!(texts(&h)[1], text);
    Ok(())
}

#[test]
fn preview_find_ime_owns_escape_and_commit_enter_before_navigation() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("guide.md", "한글 한글")],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    command(&mut h, Key::F);
    h.input_mut().events.extend([
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ㅎ".into())),
    ]);
    h.run_steps(2);
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(h.get_by_label(FIELD).is_focused());
    h.input_mut()
        .events
        .push(Event::Ime(egui::ImeEvent::Commit("한".into())));
    h.key_press(Key::Enter);
    h.run_steps(4);
    h.get_by_label("1/2");
    assert!(h.get_by_label(FIELD).is_focused());
    enter(&mut h, false);
    h.get_by_label("2/2");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(preview(&h, "guide.md").has_focus());
    assert_eq!(texts(&h)[1], "한글 한글");
    Ok(())
}

#[test]
fn preview_find_is_independent_across_splits_and_survives_tab_switches() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [("one.md", "one one"), ("two.md", "two two two")],
        false,
    )?;
    let root = h.state().workspace.clone().unwrap();
    for name in ["one.md", "two.md"] {
        h.state_mut().previews.insert(name.into());
    }
    h.run_steps(3);
    press_preview(&mut h, "one.md");
    text_query(&mut h, "one");
    enter(&mut h, false);
    press_preview(&mut h, "two.md");
    text_query(&mut h, "two");
    h.get_by_label("2/2");
    h.get_by_label("1/3");
    assert_eq!(selected(&h).len(), 2);
    enter(&mut h, true);
    h.get_by_label("2/2");
    h.get_by_label("3/3");
    h.state_mut()
        .benches
        .get_mut(&root)
        .unwrap()
        .move_to_group(0, true, false, false);
    h.run_steps(4);
    h.get_by_label("2/2");
    assert!(h.query_by_label("3/3").is_none());
    h.get_by_role_and_label(Role::Button, "two.md").click();
    h.run_steps(3);
    h.get_by_label("3/3");
    press_preview(&mut h, "two.md");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label(FIELD).is_none());
    h.get_by_role_and_label(Role::Button, "one.md").click();
    h.run_steps(3);
    h.get_by_label("2/2");
    Ok(())
}

#[test]
fn preview_find_preserves_the_reading_anchor_when_the_toc_reflows_text() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let paragraph = format!("{}\n\n", "long words ".repeat(25));
    let body = format!(
        "# Before\n\n{}## Landmark\n\n{}",
        paragraph.repeat(27),
        paragraph.repeat(24)
    );
    let mut h = split(
        temp.path(),
        [("left.txt", "left"), ("guide.md", &body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    text_query(&mut h, "landmark");
    let here = selected(&h)[0].center().y;
    for _ in 0..2 {
        h.get_by_role_and_label(Role::Button, "Table of Contents")
            .click();
        h.run_steps(18);
        let marks = selected(&h);
        assert_eq!(marks.len(), 1);
        assert!(
            (marks[0].center().y - here).abs() < 36.,
            "landmark moved from {here} to {marks:?}"
        );
        h.get_by_label("1/1");
    }
    Ok(())
}

#[test]
fn preview_find_searches_visible_front_matter_and_wraps_long_code() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let body = format!(
        "---\nowner: visible-name\n---\n# Heading\n\n```\n{}wide-target\n```\n",
        "abc".repeat(180)
    );
    let mut h = split(
        temp.path(),
        [("left.txt", "left"), ("guide.md", &body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    text_query(&mut h, "visible-name");
    h.get_by_label("1/1");
    assert!(
        selected(&h)
            .iter()
            .any(|r| h.get_by_label("owner: visible-name").rect().intersects(*r))
    );
    h.get_by_label("Front Matter").click();
    h.run_steps(15);
    h.get_by_label("No results");
    text_query(&mut h, "wide-target");
    h.get_by_label("1/1");
    let pane = preview(&h, "guide.md").interact_rect;
    assert!(selected(&h).iter().any(|r| pane.contains(r.center())));
    Ok(())
}

#[test]
fn preview_find_matches_literal_markup_across_style_runs_and_protects_code() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let body = r#"# Guide

**한**글 [link](https://hidden.example)

`![demo](asset.png)`

````md
```
# not a heading
```
````
"#;
    let mut h = split(
        temp.path(),
        [("left.txt", "left"), ("guide.md", body)],
        false,
    )?;
    let path = h.state().workspace.clone().unwrap();
    fs::write(path.join("asset.png"), [1])?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    text_query(&mut h, "한글");
    h.get_by_label("1/1");
    text_query(&mut h, "![demo](asset.png)");
    h.get_by_label("1/1");
    text_query(&mut h, "# not a heading");
    h.get_by_label("1/1");
    Ok(())
}

#[test]
fn preview_find_honors_the_users_shortcut_and_refreshes_without_a_stale_scroll_target()
-> io::Result<()> {
    use crate::shortcuts::{Bound, Chord, Command};
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [("left.txt", "left"), ("guide.md", "A.B and axb")],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    h.state_mut().settings.shortcuts.insert(
        shortcuts::name(Command::Find),
        Bound::One(Chord::of(Command::Find, Modifiers::NONE, Key::F6).unwrap()),
    );
    command(&mut h, Key::F);
    assert!(h.query_by_label(FIELD).is_none());
    h.key_press(Key::F6);
    h.run_steps(3);
    type_text(&mut h, "a.b");
    h.get_by_label("1/1");
    let root = h.state().workspace.clone().unwrap();
    let replacement = format!("{}A.B and a.b", "paragraph\n\n".repeat(60));
    fs::write(root.join("guide.md"), &replacement)?;
    h.state_mut().explorer.as_mut().unwrap().refresh();
    crate::tests::documents_read(&mut h);
    h.run_steps(5);
    h.get_by_label("1/2");
    assert!(offset(&h, "guide.md") > 400.);
    assert_eq!(selected(&h).len(), 1);
    assert_eq!(texts(&h)[1], replacement);
    Ok(())
}

#[test]
fn preview_find_bounds_large_result_sets_and_query_bytes() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let body = "a".repeat(10_004);
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("guide.md", &body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    text_query(&mut h, "a");
    h.get_by_label("1/10000 +");
    enter(&mut h, true);
    h.get_by_label("10000/10000 +");
    assert_eq!(selected(&h).len(), 1);
    text_query(&mut h, &"a".repeat(2049));
    h.get_by_label("No results");
    assert!(selected(&h).is_empty());
    Ok(())
}

#[test]
fn preview_find_keeps_logical_runs_across_soft_wraps_but_not_block_boundaries() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut body = String::from("# prefix\nsuffix\n\nprefix\n\nsuffix\n\n");
    // Vary the distance to the margin so a style transition lands on the
    // wrap boundary at either supported font scale and both pane widths.
    for n in 0..80 {
        body.push_str(&format!("{}**prefix**suffix\n\n", "w".repeat(n)));
    }
    body.push_str("**prefix**[suffix](https://example.invalid)\n");
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("guide.md", &body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    text_query(&mut h, "prefixsuffix");
    h.get_by_label("1/81");
    h.get_by_role_and_label(Role::Button, "Table of Contents")
        .click();
    h.run_steps(16);
    h.get_by_label("1/81");
    // The toolbar click leaves the search field. Refocus its current query.
    command(&mut h, Key::F);
    enter(&mut h, true);
    h.get_by_label("81/81");
    assert!(!selected(&h).is_empty());
    Ok(())
}

#[test]
fn preview_find_includes_literal_copy_glyphs_but_not_code_copy_controls() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let body = "✔\n\n# ✔\n\n`✔`\n\n```\ntext\n```\n\n🗐\n\n# 🗐\n\n`🗐`\n\n```\n🗐\n```\n";
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("guide.md", body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    text_query(&mut h, "✔");
    h.get_by_label("1/3");
    text_query(&mut h, "🗐");
    h.get_by_label("1/4");
    Ok(())
}

#[test]
fn preview_table_keeps_inline_code_spacing_after_an_edit_in_the_previous_cell() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let body = "| 이름 | Code | More |\n|---|---|---|\n| old | `a  b\tc` | ``k ` x  y`` |\n";
    let mut h = split(
        dir.path(),
        [("left.txt", "other"), ("table.md", body)],
        false,
    )?;
    h.state_mut().settings.autosave = false;
    click_source(&mut h, "table.md");
    let start = body[..body.find("old").unwrap()].chars().count();
    brackets::select(&mut h, "table.md", start, start + 3);
    type_text(&mut h, "수정");
    let expected = body.replace("old", "수정");
    assert_eq!(texts(&h)[1], expected);
    toggle(&mut h);
    h.get_by_label("a  b\tc");
    h.get_by_label("k ` x  y");
    text_query(&mut h, "a  b");
    h.get_by_label("1/1");
    assert!(!selected(&h).is_empty());
    text_query(&mut h, "a b");
    h.get_by_label("No results");
    h.key_press(Key::Escape);
    h.run_steps(2);
    toggle(&mut h);
    command(&mut h, Key::S);
    assert_eq!(
        fs::read_to_string(dir.path().join("project/table.md"))?,
        expected
    );
    assert_eq!(texts(&h)[0], "other");
    Ok(())
}

#[test]
fn preview_find_table_cells_join_their_own_inline_runs_only() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let body = "| **prefix**suffix | [prefix](https://example.invalid)suffix |\n\
                |---|---|\n\
                | `prefix`suffix | prefix |\n\
                | suffix | **pre**[fix](https://example.invalid)`suffix` |\n\
                | prefix | suffix |\n";
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("guide.md", body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    text_query(&mut h, "prefixsuffix");
    h.get_by_label("1/4");
    for current in 2..=4 {
        enter(&mut h, false);
        h.get_by_label(&format!("{current}/4"));
        assert!(selected(&h).len() >= 2);
    }
    text_query(&mut h, "suffixprefix");
    h.get_by_label("No results");
    text_query(&mut h, "example.invalid");
    h.get_by_label("No results");
    Ok(())
}

#[test]
fn preview_find_reads_a_link_to_a_note_as_it_is_shown() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let body = "# On [[guide|the]] plan\n\nSee [[left#Part|the]] plan, `[[guide]]` and [[guide]].\n\n\
                | a |\n|---|\n| [[guide\\|the]] plan |\n";
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("guide.md", body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    text_query(&mut h, "the plan");
    h.get_by_label("1/3");
    for current in 2..=3 {
        enter(&mut h, false);
        h.get_by_label(&format!("{current}/3"));
        assert!(selected(&h).len() >= 2);
    }
    for (query, status) in [
        ("guide", "1/2"),
        ("[[guide]]", "1/1"),
        ("#Part", "No results"),
        ("ruca-note", "No results"),
    ] {
        text_query(&mut h, query);
        h.get_by_label(status);
    }
    Ok(())
}

#[test]
fn preview_find_keeps_reference_links_in_both_directions_across_headings() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let body = "See [guide][g].\n\nTitle\n=====\n\n[g]: https://example.org\n\n[before]: https://before.invalid\n\n## Later\n\n[back][BEFORE]\n\n```md\n[guide][g]\n[bogus]: https://code.invalid\n```\n\n[plain][bogus]\n";
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("guide.md", body)],
        false,
    )?;
    click_source(&mut h, "guide.md");
    toggle(&mut h);
    for (label, target) in [
        ("guide", "https://example.org"),
        ("back", "https://before.invalid"),
    ] {
        h.get_by_label(label).click();
        h.step();
        assert!(
            h.output().platform_output.commands.iter().any(
                |command| matches!(command, egui::OutputCommand::OpenUrl(url) if url.url == target)
            ),
            "expected the rendered {label} link to open {target}"
        );
    }
    for (query, status) in [
        ("guide", "1/2"),
        ("[guide][g]", "1/1"),
        ("[plain][bogus]", "1/1"),
        ("code.invalid", "1/1"),
        ("example.org", "No results"),
        ("before.invalid", "No results"),
    ] {
        text_query(&mut h, query);
        h.get_by_label(status);
    }
    assert_eq!(texts(&h)[1], body);
    Ok(())
}

#[test]
fn a_link_to_a_file_opens_it_from_the_document_s_folder() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    fs::create_dir_all(temp.path().join("project/docs/my notes"))?;
    let body = "[next](my%20notes/next.txt) [away](../../outside.txt) [web](https://example.org)\n";
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("docs/guide.md", body)],
        false,
    )?;
    let root = h.state().workspace.clone().unwrap();
    fs::write(root.join("docs/my notes/next.txt"), "found")?;
    fs::write(temp.path().join("outside.txt"), "private")?;
    click_source(&mut h, "docs/guide.md");
    toggle(&mut h);
    h.get_by_label("away").click();
    h.run_steps(3);
    let said = h.state().error.clone().unwrap();
    assert!(said.contains("does not identify a file"), "{said}");
    h.state_mut().error = None;
    h.run_steps(2);
    h.get_by_label("next").click();
    h.run_steps(4);
    let next = Path::new("docs/my notes/next.txt");
    assert!(matches!(h.state().front_tab(), Some(Tab::File(path)) if path == next));
    assert_eq!(h.state().error, None);
    Ok(())
}
