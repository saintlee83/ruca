use super::*;
use egui::text::{CCursor, CCursorRange};

pub(super) fn select(h: &mut Window, name: &str, start: usize, end: usize) {
    let id = source(h, name).id;
    let mut state = egui::TextEdit::load_state(&h.ctx, id).unwrap();
    state.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(start),
        CCursor::new(end),
    )));
    state.store(&h.ctx, id);
    h.run_steps(2);
}

fn cursor(h: &Window, name: &str) -> CCursorRange {
    egui::TextEdit::load_state(&h.ctx, source(h, name).id)
        .unwrap()
        .cursor
        .char_range()
        .unwrap()
}

pub(super) fn jump(h: &mut Window) {
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Backslash);
    h.run_steps(3);
}

#[test]
fn bracket_jump_ignores_literals_and_comments_and_preserves_unicode_offsets() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let code = "한글🙂(중첩[0], \"가짜 )\", /* ) */값)";
    let mut h = split(dir.path(), [("left.txt", "idle"), ("code.rs", code)], false)?;
    click_source(&mut h, "code.rs");
    select(&mut h, "code.rs", 3, 3);
    jump(&mut h);
    assert_eq!(
        cursor(&h, "code.rs").primary.index,
        code.chars().count() - 1
    );
    jump(&mut h);
    assert_eq!(cursor(&h, "code.rs").primary.index, 3);
    assert!(source(&h, "code.rs").has_focus());
    assert_eq!(texts(&h)[1], code);
    assert!(!h.state().has_edits());
    Ok(())
}

pub(super) fn marks(h: &Window) -> Vec<Rect> {
    let edge = theme::palette(&h.ctx).ring.gamma_multiply(0.72);
    let mut marks = Vec::new();
    for shape in &h.output().shapes {
        if let egui::Shape::Vec(items) = &shape.shape {
            for item in items {
                if let egui::Shape::Rect(outline) = item
                    && outline.stroke.color == edge
                    && shape.clip_rect.intersects(outline.rect)
                {
                    marks.push(outline.rect);
                }
            }
        }
    }
    marks
}

#[test]
fn bracket_marks_follow_the_focused_split_and_hide_for_selection_find_and_modals() -> io::Result<()>
{
    let dir = tempfile::tempdir()?;
    let mut h = split(
        dir.path(),
        [("left.rs", "call(123)"), ("right.ts", "[두 번째]")],
        false,
    )?;
    for name in ["left.rs", "right.ts"] {
        click_source(&mut h, name);
        select(&mut h, name, 5, 5);
        let pane = source(&h, name).interact_rect;
        let pair = marks(&h);
        assert_eq!(pair.len(), 2, "{name}: {pair:?}");
        assert!(pair.iter().all(|mark| pane.contains(mark.center())));
    }
    let left = cursor(&h, "left.rs");
    select(&mut h, "right.ts", 0, 3);
    assert!(marks(&h).is_empty());
    // An explicit jump starts at the beginning of the selection and collapses it.
    jump(&mut h);
    assert_eq!(cursor(&h, "right.ts").as_sorted_char_range(), 5..5);
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Pipe);
    h.run_steps(3);
    assert_eq!(cursor(&h, "right.ts").primary.index, 0);
    command(&mut h, Key::F);
    type_text(&mut h, "두");
    assert!(marks(&h).is_empty());
    jump(&mut h);
    h.get_by_label("1 found");
    assert_eq!(cursor(&h, "right.ts").primary.index, 0);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert_eq!(marks(&h).len(), 2);
    h.state_mut().palette = Some(String::new());
    h.run_steps(3);
    jump(&mut h);
    assert!(marks(&h).is_empty());
    assert_eq!(cursor(&h, "right.ts").primary.index, 0);
    assert_eq!(cursor(&h, "left.rs"), left);
    assert!(!h.state().has_edits());
    Ok(())
}

#[test]
fn bracket_marks_update_after_edit_undo_and_follow_wrapped_glyphs() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = split(
        dir.path(),
        [("left.txt", "other"), ("right.rs", "call(안녕)")],
        false,
    )?;
    h.state_mut().settings.word_wrap = true;
    click_source(&mut h, "right.rs");
    select(&mut h, "right.rs", 6, 6);
    assert_eq!(marks(&h).len(), 2);
    select(&mut h, "right.rs", 7, 8);
    type_text(&mut h, "]");
    assert!(marks(&h).is_empty());
    command(&mut h, Key::Z);
    assert_eq!(texts(&h)[1], "call(안녕)");
    select(&mut h, "right.rs", 4, 4);
    assert_eq!(marks(&h).len(), 2);
    command(&mut h, Key::A);
    let replacement = format!("({})", "a".repeat(146));
    type_text(&mut h, &replacement);
    let marks = marks(&h);
    assert_eq!(marks.len(), 2);
    assert!(marks[0].bottom() < marks[1].top());
    assert!(marks.iter().all(|r| r.width() > 4. && r.width() < 20.));
    jump(&mut h);
    assert_eq!(cursor(&h, "right.rs").primary.index, 0);
    Ok(())
}

#[test]
fn bracket_jump_scrolls_to_an_offscreen_partner_then_back_without_editing() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let code = format!("start(\n{}\n)", "    value,\n".repeat(140));
    let mut h = split(
        dir.path(),
        [("left.txt", "other"), ("right.rs", &code)],
        true,
    )?;
    click_source(&mut h, "right.rs");
    select(&mut h, "right.rs", 5, 5);
    let scroll = |h: &Window| {
        let id = editor_view::id(h.state().workspace.as_ref().unwrap(), Path::new("right.rs"));
        h.ctx.data(|d| {
            d.get_temp::<egui::Vec2>(id.with("source-scroll"))
                .unwrap()
                .y
        })
    };
    let before = scroll(&h);
    jump(&mut h);
    h.run_steps(24);
    assert!(scroll(&h) > before + 200.);
    assert_eq!(marks(&h).len(), 1);
    assert_eq!(
        cursor(&h, "right.rs").primary.index,
        code.chars().count() - 1
    );
    jump(&mut h);
    h.run_steps(24);
    assert!(scroll(&h) < 20.);
    assert_eq!(cursor(&h, "right.rs").primary.index, 5);
    assert_eq!(texts(&h)[1], code);
    assert!(!h.state().has_edits());
    Ok(())
}

#[test]
fn bracket_shortcut_leaves_a_korean_preedit_and_commit_intact() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = split(
        dir.path(),
        [("left.txt", "other"), ("right.rs", "()")],
        false,
    )?;
    click_source(&mut h, "right.rs");
    select(&mut h, "right.rs", 1, 1);
    h.input_mut().events.extend([
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ㅎ".into())),
    ]);
    h.run_steps(2);
    let preedit = cursor(&h, "right.rs");
    jump(&mut h);
    assert_eq!(cursor(&h, "right.rs"), preedit);
    assert!(marks(&h).is_empty());
    // Put Commit and the shortcut in one native input batch. The harness's
    // key_press_modifiers helper normally delivers modifiers in a prior frame.
    h.input_mut().events.extend([
        Event::Ime(egui::ImeEvent::Commit("한".into())),
        Event::Key {
            key: Key::Backslash,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
        },
    ]);
    h.run_steps(3);
    assert_eq!(texts(&h)[1], "(한)");
    // The jump is from behind the syllable that the shortcut ended.
    assert_eq!(cursor(&h, "right.rs").primary.index, 0);
    jump(&mut h);
    assert_eq!(cursor(&h, "right.rs").primary.index, 2);
    Ok(())
}
