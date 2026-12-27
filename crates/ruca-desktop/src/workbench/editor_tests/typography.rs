//! The editor's text in other sizes, line heights and fonts, and what is laid over it.
use super::{
    brackets::{marks, select},
    changes_mode::{fixture, toggle, wait},
    word_wrap::{NAME, galley, number, numbers, offset, open, pane, scroll},
    *,
};
use crate::{fonts, terminal::Ligatures};

fn size(h: &Window) -> f32 {
    h.state().settings.editor_font_size
}

/// The cursor's place in the window.
fn cursor(h: &Window) -> Rect {
    h.output().platform_output.ime.unwrap().cursor_rect
}

#[test]
fn the_zoom_keys_are_for_the_text_while_an_editor_has_the_keyboard() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "one\ntwo\n", true)?;
    let zoom = h.ctx.zoom_factor();
    let height = galley(&h).rows[0].height();
    command(&mut h, Key::Plus);
    command(&mut h, Key::Equals);
    assert_eq!((size(&h), h.ctx.zoom_factor()), (15., zoom));
    h.get_by_label("Editor text 15px");
    assert!(galley(&h).rows[0].height() > height);
    command(&mut h, Key::Num0);
    command(&mut h, Key::Minus);
    assert_eq!(size(&h), 12.);
    assert!(galley(&h).rows[0].height() < height);
    assert_eq!(texts(&h)[1], "one\ntwo\n");
    // The search of the editor belongs to it.
    command(&mut h, Key::F);
    command(&mut h, Key::Num0);
    assert_eq!((size(&h), h.ctx.zoom_factor()), (13., zoom));
    h.key_press(Key::Escape);
    h.run_steps(3);

    // It is drawn, but the keyboard is elsewhere.
    let field = h.ctx.memory(|memory| memory.focused()).unwrap();
    h.ctx.memory_mut(|memory| memory.surrender_focus(field));
    h.run_steps(2);
    command(&mut h, Key::Plus);
    assert_eq!(size(&h), 13.);
    assert!(h.ctx.zoom_factor() > zoom);

    // To the ends and no further, also from a number that no slider gives.
    for (from, key, to) in [
        (31.5, Key::Plus, 32.),
        (900., Key::Plus, 32.),
        (8.5, Key::Minus, 8.),
        (-3., Key::Minus, 8.),
    ] {
        click_source(&mut h, NAME);
        h.state_mut().settings.editor_font_size = from;
        h.run_steps(2);
        command(&mut h, key);
        assert_eq!(size(&h), to);
    }
    Ok(())
}

#[test]
fn another_size_keeps_the_place_the_folds_and_the_marks() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let words = "word ".repeat(60);
    let lines = (1..=300).map(|n| format!("call{n}({words})\n"));
    let text = format!("fn a() {{\n    b();\n}}\n{}", lines.collect::<String>());
    for wrap in [false, true] {
        let folder = dir.path().join(wrap.to_string());
        let mut h = open(&folder, &text, wrap)?;
        h.get_by_role_and_label(Role::Button, "Fold line 1").click();
        h.run_steps(4);
        let to = galley(&h).rect.height() / 2.;
        scroll(&mut h, vec2(0., to.round()));
        let top = numbers(&h)[1].0;
        assert!(top > 100, "{top}");
        let before = offset(&h);
        for (size, height) in [(22., 1.), (22., 1.7), (9., 1.7), (13., 1.)] {
            let settings = &mut h.state_mut().settings;
            settings.editor_font_size = size;
            settings.editor_line_height = height;
            h.run_steps(4);
            let now = numbers(&h);
            let near = now[0].0.abs_diff(top).min(now[1].0.abs_diff(top));
            assert!(
                near <= 1,
                "{} instead of {top} at {size}, {height}",
                now[0].0
            );

            // The cursor, the number and the mark of a bracket stand in the same row.
            let (line, place) = now[2];
            let start = text[..text.find(&format!("call{}(", line - 3)).unwrap()].len();
            let bracket = start + text[start..].find('(').unwrap();
            select(&mut h, NAME, bracket, bracket);
            h.run_steps(2);
            let (cursor, place) = (cursor(&h), number(&h, line).union(place));
            assert!(
                (cursor.center().y - place.center().y).abs() < 2.,
                "{cursor:?} at {place:?}"
            );
            assert!(wrap || place.right() < pane(&h).left());
            let row = galley(&h).rows[0].height();
            let marked = marks(&h);
            let mark = marked
                .iter()
                .find(|mark| (mark.left() - cursor.left()).abs() < 2.);
            let mark = mark.unwrap_or_else(|| panic!("no mark at {cursor:?} in {marked:?}"));
            assert!((mark.center().y - cursor.center().y).abs() < 2. && mark.height() <= row + 1.);
        }
        assert!(
            (offset(&h) - before).length() < 40.,
            "{:?} from {before:?}",
            offset(&h)
        );
        h.state_mut().settings.editor_font_size = 20.;
        h.run_steps(3);
        scroll(&mut h, vec2(0., 0.));
        h.get_by_role_and_label(Role::Button, "Unfold line 1");
        let lines: Vec<usize> = numbers(&h).into_iter().take(3).map(|(n, _)| n).collect();
        assert_eq!(lines, [1, 3, 4], "still folded");
    }
    Ok(())
}

#[test]
fn a_find_mark_covers_its_word_in_a_high_line() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "first\n한글 needle 끝\n", true)?;
    h.state_mut().settings.editor_line_height = 2.;
    h.state_mut().settings.editor_font_size = 20.;
    command(&mut h, Key::F);
    type_text(&mut h, "needle");
    h.key_press(Key::Enter);
    h.run_steps(4);
    let yellow = Color32::from_rgb(0xfa, 0xcc, 0x15);
    let shapes = h.output().shapes.iter();
    let marks = shapes.filter_map(|shape| match &shape.shape {
        egui::Shape::Vec(marks) => Some(marks),
        _ => None,
    });
    let mut outlines = marks.flatten().filter_map(|mark| match mark {
        egui::Shape::Rect(mark) if mark.stroke.color == yellow => Some(mark.rect),
        _ => None,
    });
    let outline = outlines.next().unwrap();
    let kept = galley(&h);
    let row = &kept.rows[1];
    let word = row.glyphs[3].pos.x..row.glyphs[8].max_x();
    assert!((outline.width() - (word.end - word.start)).abs() < 3.);
    assert!((outline.center().y - number(&h, 2).center().y).abs() < 2.);
    // The text itself is in the middle of its row.
    let text = h
        .output()
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.rows.len() > 2 => {
                let bounds = text.galley.rows.last()?.visuals.mesh.calc_bounds();
                Some(bounds.translate(text.pos.to_vec2() + text.galley.rows.last()?.pos.to_vec2()))
            }
            _ => None,
        });
    let text = text.unwrap();
    let rows = number(&h, 1).union(number(&h, 2));
    assert!(
        (text.center().y - rows.center().y).abs() < 6.,
        "{text:?} beside {rows:?}"
    );
    Ok(())
}

#[test]
fn long_line_numbers_stay_beside_large_text() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), &"x\n".repeat(12_345), false)?;
    h.state_mut().settings.editor_font_size = 32.;
    h.run_steps(3);
    let height = galley(&h).rect.height();
    scroll(&mut h, vec2(0., height - 900.));
    h.run_steps(2);
    // `numbers` leaves out those that are cut off.
    let last = numbers(&h);
    assert!(last.len() > 5 && last[0].0 > 12_000, "{last:?}");
    assert!(
        last.iter()
            .all(|(_, place)| place.right() < pane(&h).left())
    );
    Ok(())
}

fn signs(h: &Window) -> usize {
    let pane = source(h, "right.txt").interact_rect;
    let shapes = h.output().shapes.iter();
    let shapes = shapes.filter(|shape| pane.contains_rect(shape.shape.visual_bounding_rect()));
    let meshes = shapes.filter_map(|shape| match &shape.shape {
        egui::Shape::Mesh(mesh) => Some(mesh.texture_id),
        _ => None,
    });
    meshes
        .filter(|texture| *texture != egui::TextureId::default())
        .count()
}

#[test]
fn ligatures_join_operators_in_an_editor_and_not_in_its_diff() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = fixture(dir.path())?;
    let folder = dir.path().join("fonts");
    fs::create_dir(&folder)?;
    let code = fonts::tests::font(&[(1, 0x409, "Code Font")], 400);
    fs::write(folder.join("code.ttf"), code)?;
    fonts::tests::install(&h.ctx, &folder);
    click_source(&mut h, "right.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "a => b != c\n한글 -> = >\n");
    let before = signs(&h);
    h.state_mut().settings.editor_ligatures = Ligatures::On;
    h.run_steps(3);
    assert_eq!(signs(&h), before, "egui's own font has none");
    h.state_mut().settings.editor_font_family = "Code Font".into();
    fonts::tests::wait(&mut h);
    assert_eq!(signs(&h), before + 3);
    // The characters are those of the file, whatever is painted.
    assert_eq!(texts(&h)[1], "a => b != c\n한글 -> = >\n");
    h.state_mut().settings.editor_ligatures = Ligatures::Auto;
    h.run_steps(3);
    assert_eq!(signs(&h), before, "not known as a font for code");
    h.state_mut().settings.editor_ligatures = Ligatures::On;
    toggle(&mut h);
    wait(&mut h, "removed");
    assert_eq!(signs(&h), before);
    Ok(())
}

#[test]
fn the_comparison_with_the_last_commit_follows_the_text() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = fixture(dir.path())?;
    click_source(&mut h, "right.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "first after\nshared\nlast before\n");
    toggle(&mut h);
    wait(&mut h, "removed");
    let painted = |h: &Window, wanted: &str| {
        let mut shapes = h
            .output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == wanted => {
                    Some(text.pos.y + text.galley.rows[0].visuals.mesh.calc_bounds().center().y)
                }
                _ => None,
            });
        shapes
            .next()
            .unwrap_or_else(|| panic!("{wanted} is not painted"))
    };
    for (size, height) in [(13., 1.), (21., 1.), (21., 1.9), (9., 1.4)] {
        let settings = &mut h.state_mut().settings;
        settings.editor_font_size = size;
        settings.editor_line_height = height;
        h.run_steps(4);
        let id = editor_view::id(
            h.state().workspace.as_ref().unwrap(),
            Path::new("right.txt"),
        );
        let kept = crate::workbench::text_layout::Kept::load(&h.ctx, id);
        let row = kept.layout.unwrap().row_height();
        let (first, second) = (painted(&h, "1 −"), painted(&h, "2 −"));
        assert!((second - first - row).abs() < 1.5, "{size}, {height}");
        // The old lines beside their numbers, and the row of the text after them.
        let old = h.get_by_label("removed").rect();
        assert!(
            (old.center().y - second).abs() < row / 3.,
            "{old:?} at {second}"
        );
        let (added, first) = (painted(&h, "+"), painted(&h, "1"));
        assert!((added - first).abs() < row / 3., "{added} beside {first}");
    }
    Ok(())
}
