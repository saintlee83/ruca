//! A line of one row, and the pane that scrolls sideways to show it.
use super::{
    brackets::{jump, select},
    changes_mode::git,
    *,
};
use crate::workbench::text_layout::Kept;
use egui::Vec2;
use std::time::{Duration, Instant};

pub(super) const NAME: &str = "code.rs";

pub(super) fn open(root: &Path, text: &str, wrap: bool) -> io::Result<Window> {
    let mut h = split(root, [("left.txt", "idle"), (NAME, text)], false)?;
    h.state_mut().settings.word_wrap = wrap;
    h.run_steps(2);
    click_source(&mut h, NAME);
    Ok(h)
}

fn id(h: &Window) -> egui::Id {
    editor_view::id(h.state().workspace.as_ref().unwrap(), Path::new(NAME))
}

pub(super) fn offset(h: &Window) -> Vec2 {
    let id = id(h).with("source-scroll");
    h.ctx.data(|d| d.get_temp(id).unwrap())
}

pub(super) fn scroll(h: &mut Window, to: Vec2) {
    let id = id(h).with("source-scroll");
    h.ctx.data_mut(|d| d.insert_temp(id, to));
    h.run_steps(2);
    assert_eq!(offset(h), to);
}

/// Where the lines of the file are shown, without what stands beside them.
pub(super) fn pane(h: &Window) -> Rect {
    source(h, NAME).interact_rect
}

pub(super) fn galley(h: &Window) -> std::sync::Arc<egui::Galley> {
    Kept::load(&h.ctx, id(h)).layout.unwrap().galley
}

fn selected(h: &Window) -> std::ops::Range<usize> {
    let state = egui::TextEdit::load_state(&h.ctx, source(h, NAME).id).unwrap();
    state.cursor.char_range().unwrap().as_sorted_char_range()
}

/// The numbers painted beside the lines, from the top down.
pub(super) fn numbers(h: &Window) -> Vec<(usize, Rect)> {
    let texts = h.output().shapes.iter().filter_map(|shape| {
        let egui::Shape::Text(text) = &shape.shape else {
            return None;
        };
        let place = text.visual_bounding_rect();
        let seen = place.left() > 780. && shape.clip_rect.contains_rect(place);
        Some((text.galley.text().parse().ok().filter(|_| seen)?, place))
    });
    texts.collect()
}

pub(super) fn number(h: &Window, line: usize) -> Rect {
    let found = numbers(h).into_iter().find(|(number, _)| *number == line);
    found.unwrap_or_else(|| panic!("no number {line}")).1
}

#[track_caller]
fn assert_cursor_in_view(h: &Window) {
    let ime = h.output().platform_output.ime.unwrap();
    let pane = pane(h);
    assert!(
        pane.expand(1.).contains_rect(ime.cursor_rect),
        "{:?} in {pane:?}",
        ime.cursor_rect
    );
    // The list of an input method opens beside it.
    assert_eq!(ime.rect, ime.cursor_rect);
}

fn point(h: &mut Window, pos: egui::Pos2, pressed: Option<bool>) {
    let events = &mut h.input_mut().events;
    events.push(Event::PointerMoved(pos));
    events.extend(pressed.map(|pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    }));
}

fn wheel(h: &mut Window, delta: Vec2, modifiers: Modifiers) {
    let pos = pane(h).center();
    h.input_mut().events.extend([
        Event::PointerMoved(pos),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            modifiers,
        },
    ]);
    h.run_steps(16);
}

#[track_caller]
fn assert_scrolled(h: &Window, x: f32, y: f32) {
    let now = offset(h);
    assert!((now - vec2(x, y)).length() < 0.1, "{now:?}");
}

fn words(count: usize) -> String {
    (0..count).map(|n| format!("w{n:03} ")).collect()
}

#[test]
fn a_line_stays_one_row_and_the_cursor_in_view_beside_the_numbers() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let text = format!("{}\n짧은 줄\n{}", words(200), "line\n".repeat(30));
    let mut h = open(dir.path(), &text, true)?;
    assert!(galley(&h).rows.len() > 40);
    h.key_press(Key::End);
    h.run_steps(3);
    assert_eq!(offset(&h), Vec2::ZERO);
    assert_cursor_in_view(&h);
    let right = pane(&h).right();

    h.state_mut().settings.word_wrap = false;
    h.run_steps(2);
    assert_eq!(galley(&h).rows.len(), 33);
    select(&mut h, NAME, 3, 3);
    let beside = numbers(&h);
    assert!(beside.len() > 20);
    // The text ends where the numbers begin, and at the edge of the pane.
    for x in [0., 900.] {
        scroll(&mut h, vec2(x, 0.));
        let clips = h.output().shapes.iter().filter_map(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == *texts(&h)[1])
                .then_some(shape.clip_rect)
        });
        let clips: Vec<_> = clips.collect();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].right(), right);
        assert!(
            beside
                .iter()
                .all(|(_, rect)| rect.right() < clips[0].left())
        );
        assert_eq!(numbers(&h), beside);
    }
    h.key_press(Key::End);
    h.run_steps(3);
    let far = offset(&h).x;
    assert!(far > 5000., "{far}");
    assert_cursor_in_view(&h);
    assert_eq!(numbers(&h), beside);
    // Typing, composing and undoing at the right edge.
    for _ in 0..6 {
        type_text(&mut h, "xyz");
        assert_cursor_in_view(&h);
    }
    h.input_mut()
        .events
        .push(Event::Ime(egui::ImeEvent::Enabled));
    for text in ["ㅎ", "하", "한"] {
        let preedit = egui::ImeEvent::Preedit(text.into());
        h.input_mut().events.push(Event::Ime(preedit));
        h.run_steps(2);
        assert_cursor_in_view(&h);
    }
    let commit = egui::ImeEvent::Commit("한".into());
    h.input_mut().events.push(Event::Ime(commit));
    h.run_steps(8);
    assert!(texts(&h)[1].contains("xyz한\n"));
    assert!(offset(&h).x > far);
    // The next line begins at the left, and undo goes back.
    h.key_press(Key::Enter);
    h.run_steps(8);
    assert_eq!(offset(&h).x, 0.);
    assert_cursor_in_view(&h);
    command(&mut h, Key::Z);
    h.run_steps(2);
    assert!(offset(&h).x > far);
    assert_cursor_in_view(&h);

    // The keys that move the cursor.
    for (key, scrolled) in [
        (Key::Home, 0.0..=0.0),
        (Key::End, far..=far + 500.),
        (Key::ArrowLeft, far..=far + 500.),
        (Key::ArrowDown, 0.0..=60.0),
        (Key::Home, 0.0..=0.0),
        (Key::ArrowLeft, far..=far + 500.),
        (Key::ArrowRight, 0.0..=0.0),
    ] {
        h.key_press(key);
        h.run_steps(3);
        assert!(scrolled.contains(&offset(&h).x), "{key:?}");
        assert_cursor_in_view(&h);
    }
    // Home shows the beginning also where the cursor is there and the text was scrolled.
    h.key_press(Key::Home);
    h.run_steps(3);
    scroll(&mut h, vec2(900., 0.));
    h.key_press(Key::Home);
    h.run_steps(3);
    assert_eq!(offset(&h).x, 0.);
    assert_cursor_in_view(&h);
    assert_eq!(numbers(&h), beside);
    Ok(())
}

#[test]
fn what_is_looked_for_is_shown_sideways_too() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let text = format!("first\n({}needle {})\n", words(150), words(50));
    let mut h = open(dir.path(), &text, false)?;
    let outline = |h: &Window| {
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
        outlines.next().unwrap()
    };
    command(&mut h, Key::F);
    type_text(&mut h, "needle");
    h.key_press(Key::Enter);
    h.run_steps(4);
    let far = offset(&h).x;
    assert!(far > 5000., "{far}");
    assert!(pane(&h).contains_rect(outline(&h)));
    // From where the pane is scrolled to by a fraction of a point, and with the switch.
    scroll(&mut h, vec2(37.3, 0.));
    h.key_press(Key::Enter);
    h.run_steps(8);
    assert!(pane(&h).contains_rect(outline(&h)), "{:?}", offset(&h));
    h.state_mut().settings.word_wrap = true;
    h.run_steps(2);
    assert_eq!(offset(&h).x, 0.);
    h.state_mut().settings.word_wrap = false;
    h.key_press(Key::Enter);
    h.run_steps(8);
    assert!(pane(&h).contains_rect(outline(&h)), "{:?}", offset(&h));
    // What is in view already stays where it is.
    scroll(&mut h, vec2(far + 100., 0.));
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(offset(&h).x, far + 100.);
    h.state_mut().find.as_mut().unwrap().query = "first".into();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(offset(&h).x, 0.);
    assert!(pane(&h).contains_rect(outline(&h)));
    h.key_press(Key::Escape);
    h.run_steps(3);

    for (query, left) in [("2:700", false), ("1:2", true), ("2:900", false)] {
        h.key_press_modifiers(Modifiers::CTRL, Key::G);
        h.run_steps(3);
        type_text(&mut h, query);
        h.key_press(Key::Enter);
        h.run_steps(5);
        assert_eq!(offset(&h).x == 0., left, "{query}");
        assert_cursor_in_view(&h);
    }

    select(&mut h, NAME, 6, 6);
    for left in [false, true] {
        jump(&mut h);
        assert_eq!(offset(&h).x == 0., left);
        assert_cursor_in_view(&h);
    }
    Ok(())
}

#[test]
fn the_wheel_scrolls_one_way_at_a_time() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), &format!("{}\n", words(150)).repeat(90), false)?;
    let beside = number(&h, 3);
    // A mouse wheel with Shift, then a trackpad moved sideways and up and down.
    wheel(&mut h, vec2(0., -120.), Modifiers::SHIFT);
    assert_scrolled(&h, 120., 0.);
    wheel(&mut h, vec2(-90., -7.), Modifiers::NONE);
    assert_scrolled(&h, 210., 0.);
    assert_eq!(number(&h, 3), beside);
    wheel(&mut h, vec2(-7., -160.), Modifiers::NONE);
    assert_scrolled(&h, 210., 160.);
    wheel(&mut h, vec2(5., -3000.), Modifiers::NONE);
    assert!(offset(&h).y > 400.);
    assert_scrolled(&h, 210., offset(&h).y);
    Ok(())
}

#[test]
fn the_pointer_selects_beyond_the_edge_and_a_click_hardly_moves_the_text() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let line = words(200);
    let text = format!("{line}\n{line}\n{line}\nshort\n{line}");
    let mut h = open(dir.path(), &text, false)?;
    let height = galley(&h).rows[0].height();
    // A double click at either edge takes the word under it.
    for (at, x) in [(1003., 2.), (1003., 6.), (1003., -3.), (1500.4, -9.)] {
        scroll(&mut h, vec2(at, 0.));
        let pane = pane(&h);
        let x = if x > 0. { pane.left() } else { pane.right() } + x;
        let pos = pos2(x, number(&h, 2).center().y);
        let inside = x - (pane.left() + 1.) + at;
        let galley = galley(&h);
        let under = galley.rows[1]
            .glyphs
            .iter()
            .position(|glyph| glyph.max_x() > inside);
        let word = under.unwrap() / 5;
        point(&mut h, pos, Some(true));
        point(&mut h, pos, Some(false));
        h.run_steps(8);
        assert!((offset(&h).x - at).abs() < 10., "{:?}", offset(&h));
        assert_cursor_in_view(&h);
        scroll(&mut h, vec2(at, 0.));
        point(&mut h, pos, Some(true));
        point(&mut h, pos, Some(false));
        h.step();
        point(&mut h, pos, Some(true));
        point(&mut h, pos, Some(false));
        h.run_steps(2);
        let start = line.len() + 1 + 5 * word;
        assert_eq!(selected(&h), start..start + 4);
        h.run_steps(4);
    }

    // A drag beyond the right edge goes on while the pointer rests there.
    scroll(&mut h, vec2(1000., 0.));
    let right = pane(&h).right();
    let mut pos = pos2(right - 200., number(&h, 2).center().y);
    point(&mut h, pos, Some(true));
    h.step();
    let from = selected(&h).start;
    pos.x = right + 60.;
    point(&mut h, pos, None);
    let mut reached = from;
    for _ in 0..12 {
        h.run_steps(2);
        assert!(selected(&h).start == from && selected(&h).end > reached);
        reached = selected(&h).end;
    }
    assert!(offset(&h).x > 1500.);
    // A short line on the way does not take the view back to its end.
    let far = offset(&h).x;
    let short = pos2(pane(&h).center().x, number(&h, 4).center().y);
    point(&mut h, short, None);
    h.run_steps(3);
    assert_eq!(selected(&h), from..3 * (line.len() + 1) + 5);
    assert_eq!(offset(&h).x, far);
    // Nor does it go beyond the longest one.
    point(&mut h, pos2(right + 300., pos.y), None);
    h.run_steps(20);
    assert!(offset(&h).x > far);
    assert!((source(&h, NAME).rect.right() - right).abs() < 1.);
    // And to the left, over the numbers.
    pos.x = pane(&h).left() - 200.;
    point(&mut h, pos, None);
    h.run_steps(80);
    assert_eq!(offset(&h).x, 0.);
    assert_eq!(selected(&h), line.len() + 1..from);
    point(&mut h, pos, Some(false));
    h.run_steps(4);

    // A press on a number takes the line from its beginning, a drag several of them.
    scroll(&mut h, vec2(1000., 0.));
    let pos = number(&h, 3).center();
    point(&mut h, pos, Some(true));
    h.step();
    point(&mut h, pos, Some(false));
    h.run_steps(4);
    let third = 2 * (line.len() + 1);
    assert_eq!(selected(&h), third..third);
    assert_eq!(offset(&h).x, 0.);
    assert!(source(&h, NAME).has_focus());
    // Also where the cursor is there already.
    scroll(&mut h, vec2(1000., 0.));
    point(&mut h, pos, Some(true));
    h.run_steps(2);
    assert_eq!(offset(&h).x, 0.);
    point(&mut h, pos - vec2(0., 2. * height), None);
    h.run_steps(2);
    point(&mut h, pos - vec2(0., 2. * height), Some(false));
    h.run_steps(2);
    assert_eq!(selected(&h), 0..third);

    // Its menu leaves the selection and the view alone. So does the one of the text, also far
    // behind the end of a short line.
    scroll(&mut h, vec2(1000., 0.));
    let short = pos2(pane(&h).center().x, number(&h, 4).center().y);
    for (pos, entry) in [(pos, "Copy Path to Line"), (short, "Add to chat")] {
        for pressed in [true, false] {
            h.input_mut().events.extend([
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
            h.run_steps(2);
        }
        h.get_by_label(entry);
        assert_eq!(selected(&h), 0..third);
        assert_eq!(offset(&h).x, 1000.);
        h.key_press(Key::Escape);
        h.run_steps(3);
    }
    Ok(())
}

#[test]
fn what_stands_behind_a_long_line_is_reached_and_what_stands_beside_it_stays() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("project");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    let text = format!("{}{{\n    body\n}}\n{}", words(200), "line\n".repeat(90));
    fs::write(repo.join(NAME), &text)?;
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "who wrote the line"]);
    let mut h = open(dir.path(), &text, false)?;
    let right = pane(&h).right();
    h.state_mut().settings.inline_blame = true;
    // The status bar below the pane names the author, too.
    let blame = |h: &Window| {
        let bottom = pane(h).bottom();
        let mut shapes = h.output().shapes.iter();
        shapes.find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text().starts_with("Test, ") => {
                Some(text.visual_bounding_rect()).filter(|rect| rect.top() < bottom)
            }
            _ => None,
        })
    };
    let deadline = Instant::now() + Duration::from_secs(90);
    while blame(&h).is_none() {
        assert!(Instant::now() < deadline, "no blame");
        std::thread::sleep(Duration::from_millis(12));
        h.run_steps(1);
    }
    let beside = number(&h, 1);
    wheel(&mut h, vec2(-20_000., 0.), Modifiers::NONE);
    let far = offset(&h);
    let shown = blame(&h).unwrap();
    assert!(
        shown.left() > beside.right() && shown.right() < right,
        "{shown:?}"
    );
    // The width stays the same while the line with the cursor is out of view.
    wheel(&mut h, vec2(0., -600.), Modifiers::NONE);
    assert!(blame(&h).is_none());
    assert_scrolled(&h, far.x, 600.);
    wheel(&mut h, vec2(0., 600.), Modifiers::NONE);
    assert_eq!(number(&h, 1), beside);

    // A fold is closed beside the text and opened behind it.
    h.state_mut().settings.inline_blame = false;
    h.run_steps(2);
    let far = offset(&h);
    h.get_by_label("Fold line 1").click();
    h.run_steps(4);
    let numbers: Vec<_> = numbers(&h).into_iter().map(|(line, _)| line).collect();
    assert_eq!(numbers[..2], [1, 3]);
    assert_eq!(offset(&h), far);
    let marker = h.get_by_label("Show lines hidden by line 1");
    assert!(marker.rect().width() > 17. && marker.rect().right() < right);
    marker.click();
    h.run_steps(4);
    assert!(h.query_by_label("Show lines hidden by line 1").is_none());
    Ok(())
}

#[test]
fn a_note_is_added_beside_a_line_scrolled_sideways() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let text = format!("# Title\n\n{}\n", words(200));
    let mut h = split(
        dir.path(),
        [("left.txt", "idle"), ("note.md", &text)],
        false,
    )?;
    h.state_mut().settings.word_wrap = false;
    click_source(&mut h, "note.md");
    select(&mut h, "note.md", 609, 613);
    let workspace = h.state().workspace.clone().unwrap();
    let id = editor_view::id(&workspace, Path::new("note.md")).with("source-scroll");
    h.ctx.data_mut(|d| d.insert_temp(id, vec2(4900., 0.)));
    h.run_steps(2);
    let add = h.get_by_label("Add note on selected text");
    assert!(add.rect().right() < source(&h, "note.md").interact_rect.left());
    assert!(add.rect().left() > 780.);
    add.click();
    h.run_steps(3);
    h.get_by_label("note.md:3");
    Ok(())
}

#[test]
fn a_switch_of_word_wrap_leaves_the_line_at_the_top() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let line = format!("{}\n    짧은 줄\n", words(60));
    let mut h = open(dir.path(), &line.repeat(100), true)?;
    let laid = Kept::load(&h.ctx, id(&h)).layout.unwrap();
    let top = laid.last_row(40) + 1;
    let at = laid.galley.rows[top].min_y() + 8.;
    // A line that is wrapped, at its beginning and, below, at its second row.
    scroll(&mut h, vec2(0., at));
    let place = number(&h, 41);
    assert_eq!(
        numbers(&h).iter().min_by_key(|(line, _)| *line).unwrap().0,
        41
    );
    for wrap in [false, true, false, true] {
        h.state_mut().settings.word_wrap = wrap;
        for _ in 0..3 {
            h.step();
            assert!((number(&h, 41).top() - place.top()).abs() < 1.5);
        }
        assert_eq!(galley(&h).rows.len() == 201, !wrap);
    }
    scroll(&mut h, vec2(0., at + laid.galley.rows[top].height()));
    h.state_mut().settings.word_wrap = false;
    h.step();
    assert!((number(&h, 41).top() - place.top()).abs() < 1.5);

    // From the end of the file, from a page that shows no editor, and scrolled sideways.
    wheel(&mut h, vec2(0., -100_000.), Modifiers::NONE);
    wheel(&mut h, vec2(-50., 0.), Modifiers::NONE);
    let last = numbers(&h).len();
    h.state_mut().page = Page::Settings;
    h.run_steps(3);
    h.state_mut().settings.word_wrap = true;
    h.run_steps(3);
    h.state_mut().page = Page::Workbench;
    h.run_steps(2);
    let before = offset(&h);
    assert_eq!(before.x, 0.);
    let shown = numbers(&h);
    assert_eq!(
        shown.iter().map(|(line, _)| *line).min(),
        Some(201 - last + 1)
    );
    h.state_mut().settings.word_wrap = false;
    h.run_steps(1);
    let ended = offset(&h);
    h.run_steps(4);
    assert_eq!(offset(&h), ended);
    Ok(())
}

#[test]
fn of_a_long_line_only_what_is_in_view_is_drawn() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), &"ab ".repeat(100_000), false)?;
    h.state_mut().settings.show_whitespace = true;
    command(&mut h, Key::F);
    type_text(&mut h, "ab");
    h.get_by_label("100000 found");
    h.key_press(Key::Escape);
    h.run_steps(3);
    command(&mut h, Key::F);
    type_text(&mut h, "ab");
    for x in [0., 1_000_000.] {
        scroll(&mut h, vec2(x, 0.));
        let (mut shapes, mut marks) = (0, 0);
        for shape in &h.output().shapes {
            match &shape.shape {
                egui::Shape::Vec(all) => marks += all.len(),
                egui::Shape::Text(text) => shapes += text.galley.rows.len(),
                _ => {}
            }
        }
        assert!((20..200).contains(&marks), "{marks}");
        assert!(shapes < 400, "{shapes}");
    }
    Ok(())
}

#[test]
fn a_text_replaced_or_typed_while_scrolled_away_is_shown() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let long = format!("{}\n", words(200)).repeat(90);
    let mut h = open(dir.path(), &long, false)?;
    let file = h.state().workspace.clone().unwrap().join(NAME);
    let reload = |h: &mut Window, text: &str| {
        fs::write(&file, text).unwrap();
        h.state_mut().explorer.as_mut().unwrap().refresh();
        crate::tests::documents_read(h);
        h.run_steps(2);
        assert_eq!(texts(h)[1], text);
    };
    scroll(&mut h, vec2(3000., 500.));
    reload(&mut h, "short\nlines\n");
    assert_eq!(offset(&h), Vec2::ZERO);
    number(&h, 3);

    reload(&mut h, &long);
    select(&mut h, NAME, 500, 500);
    // Without a bracket the cursor stays, but is shown beside the numbers, not below them.
    scroll(&mut h, vec2(6000., 0.));
    jump(&mut h);
    assert_eq!(selected(&h), 500..500);
    assert_cursor_in_view(&h);
    let away = [vec2(0., 0.), vec2(6000., 500.)];
    for (away, text) in away.iter().zip(["가", "😀\t"]) {
        scroll(&mut h, *away);
        for ime in [
            egui::ImeEvent::Enabled,
            egui::ImeEvent::Preedit(text.into()),
            egui::ImeEvent::Commit(text.into()),
        ] {
            h.input_mut().events.push(Event::Ime(ime));
            h.run_steps(8);
        }
        assert_cursor_in_view(&h);
    }
    let typed = |text: &str| format!("{}{text}{}", &long[..500], &long[500..]);
    assert_eq!(texts(&h)[1], typed("가😀\t"));
    scroll(&mut h, vec2(0., 500.));
    let paste = "가나다 ".repeat(3000);
    h.input_mut().events.push(Event::Paste(paste.clone()));
    h.run_steps(8);
    assert_eq!(texts(&h)[1], typed(&format!("가😀\t{paste}")));
    assert_cursor_in_view(&h);
    assert!(offset(&h).x > 50_000.);
    command(&mut h, Key::Z);
    h.run_steps(8);
    assert_eq!(texts(&h)[1], typed("가😀\t"));
    assert_cursor_in_view(&h);
    Ok(())
}

#[test]
fn a_pane_hardly_wider_than_its_numbers_shows_the_cursor_and_no_text_over_them() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let text = format!("{}\n{}", words(9), "line\n".repeat(5000));
    let mut h = open(dir.path(), &text, false)?;
    h.set_size(vec2(200., 900.));
    h.run_steps(4);
    assert!(pane(&h).width() < 30.);
    select(&mut h, NAME, 5, 5);
    for key in [Key::ArrowRight, Key::ArrowRight, Key::ArrowLeft] {
        h.key_press(key);
        h.run_steps(4);
        assert_cursor_in_view(&h);
    }
    // Wrapped, a little text is always wider than such a pane, and the numbers go with it.
    h.state_mut().settings.word_wrap = true;
    h.run_steps(3);
    let beside = |h: &Window| {
        let job = galley(h).job.clone();
        let mut texts = h.output().shapes.iter().filter_map(|shape| {
            let egui::Shape::Text(text) = &shape.shape else {
                return None;
            };
            Some((text, std::sync::Arc::ptr_eq(&text.galley.job, &job)))
        });
        let (field, _) = texts.clone().find(|(_, own)| *own).unwrap();
        let (number, _) = texts
            .find(|(text, own)| !own && text.galley.text() == "1" && text.pos.y > 80.)
            .unwrap();
        field.pos.x - number.visual_bounding_rect().right()
    };
    let before = beside(&h);
    scroll(&mut h, vec2(7., 0.));
    assert!((beside(&h) - before).abs() < 1.);
    Ok(())
}
