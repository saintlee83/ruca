//! Large files: what a frame of the editor costs, and that what it keeps is never old.
use super::{brackets::select, *};
use crate::workbench::{HIGHLIGHT_LIMIT, text_layout::Kept};
use std::sync::Arc;
use std::time::Instant;

/// Rust source of about `bytes` bytes. As in most code, some lines are the same, others not.
fn code(bytes: usize) -> String {
    repeated(bytes, |n| {
        format!(
            "fn 이름{n}(value: u32) -> u32 {{\n    let next = value + {n};\n\n    // 😀 note {n}\n    \
             if next > {n} {{\n        call(\"text {n}\", [next]);\n    }}\n    next\n}}\n"
        )
    })
}

/// The same amount of JSON on a single line.
fn line(bytes: usize) -> String {
    let item = |n| format!("{{\"name\":\"value {n}\",\"list\":[1,2,{n}]}},");
    format!("[{}0]", repeated(bytes, item))
}

fn repeated(bytes: usize, part: impl Fn(usize) -> String) -> String {
    let mut text = String::new();
    let mut parts = (0..).map(part);
    while text.len() < bytes {
        text += &parts.next().unwrap();
    }
    text
}

struct Frames {
    ctx: egui::Context,
    app: Desktop,
    field: egui::Id,
    time: f64,
    width: f32,
}

impl Frames {
    fn open(root: &Path, name: &str, text: &str) -> io::Result<Self> {
        let project = root.join("project");
        fs::create_dir_all(&project)?;
        let store = ruca_workspace::Store::new(root.join("state"));
        store.add(&project)?;
        let mut app = Desktop::new(store)?;
        let path = app.workspace.clone().unwrap();
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        app.settings.autosave = false;
        fs::write(path.join(name), text)?;
        app.explorer.as_mut().unwrap().preview(name.into())?;
        let mut tabs = Tabs::default();
        tabs.reveal(Tab::File(name.into()));
        let field = tabs.editor_id(&path, Path::new(name)).with("source");
        app.benches.insert(path, tabs);
        let ctx = egui::Context::default();
        configure_style(&ctx);
        Ok(Self {
            ctx,
            app,
            field,
            time: 0.,
            width: 1200.,
        })
    }

    /// The time of a frame and of its triangles, in milliseconds, and how many those are.
    fn frame(&mut self, events: Vec<Event>) -> ([f64; 2], usize) {
        self.time += 1. / 60.;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(self.width, 900.),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let start = Instant::now();
        let output = self.ctx.run(input, |ctx| self.app.show(ctx));
        let ran = start.elapsed();
        let start = Instant::now();
        let drawn = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let triangles = drawn.iter().map(|drawn| match &drawn.primitive {
            egui::epaint::Primitive::Mesh(mesh) => mesh.indices.len() / 3,
            _ => 0,
        });
        let times = [ran, start.elapsed()].map(|time| time.as_secs_f64() * 1e3);
        (times, triangles.sum())
    }

    /// The shortest of `count` such frames.
    fn best(&mut self, what: &str, count: usize, events: impl Fn() -> Vec<Event>) {
        let mut best = ([f64::MAX; 2], 0);
        for _ in 0..count {
            let (times, triangles) = self.frame(events());
            let shorter = |index: usize| best.0[index].min(times[index]);
            best = ([shorter(0), shorter(1)], triangles);
        }
        let ([ran, drawn], triangles) = best;
        eprint!(" | {what} {ran:.1} + {drawn:.1} ({triangles})");
    }

    fn select(&mut self, range: [usize; 2]) {
        let mut state = egui::TextEdit::load_state(&self.ctx, self.field).unwrap();
        let [from, to] = range.map(egui::text::CCursor::new);
        let range = egui::text::CCursorRange::two(from, to);
        state.cursor.set_char_range(Some(range));
        state.store(&self.ctx, self.field);
        self.frame(vec![Event::PointerMoved(pos2(600., 500.))]);
    }
}

#[test]
#[ignore = "prints frame times and checks nothing"]
fn frame_times() -> io::Result<()> {
    eprintln!("milliseconds of a frame + of its triangles (how many)");
    let sizes = [
        (10 << 10, 12),
        (250 << 10, 8),
        (1 << 20, 6),
        (4090 << 10, 4),
    ];
    for ((size, count), wrap) in sizes
        .iter()
        .flat_map(|size| [(*size, true), (*size, false)])
    {
        for (name, text) in [("short.rs", code(size)), ("long.json", line(size))] {
            let dir = tempfile::tempdir()?;
            let mut f = Frames::open(dir.path(), name, &text)?;
            f.app.settings.word_wrap = wrap;
            let wrapped = if wrap { "wrapped" } else { "" };
            eprint!("\n{:>5} KB {name:<9} {wrapped:<7}", size >> 10);
            f.best("open", 1, Vec::new);
            f.ctx.memory_mut(|m| m.request_focus(f.field));
            f.frame(vec![]);
            let chars = text.chars().count();
            f.select([chars / 2; 2]);
            f.best("idle", count, Vec::new);
            // A word that is everywhere.
            let word = if name == "short.rs" { "next" } else { "name" };
            let places: Vec<_> = text.match_indices(word).map(|(at, _)| at).collect();
            let at = text[..places[places.len() / 2]].chars().count();
            eprint!(" | {word} is there {} times", places.len());
            for (what, end) in [("cursor in it", at), ("it selected", at + word.len())] {
                f.select([at, end]);
                f.best(what, count, Vec::new);
            }
            f.select([chars / 2; 2]);
            // Linux tells how much memory that is, others nothing.
            let memory = fs::read_to_string("/proc/self/status").unwrap_or_default();
            let memory = memory.lines().find(|line| line.starts_with("VmRSS"));
            eprint!(" | {}", memory.unwrap_or_default());
            f.best("scroll", count, || {
                vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -300.),
                    modifiers: Default::default(),
                }]
            });
            f.best("type", count, || vec![Event::Text("x".into())]);
            f.best("bracket", count, || vec![Event::Text("(".into())]);
            f.best("enter", count, || {
                vec![Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]
            });
            f.select([chars / 2, chars / 2 + 9]);
            f.best("a word selected", count, Vec::new);
            f.width = 1100.;
            f.best("another width", 1, Vec::new);
            f.select([0, chars]);
            f.best("all selected", 2, Vec::new);
            f.select([0, 0]);
            f.ctx.enable_accesskit();
            f.frame(vec![]);
            f.best("screen reader", 2, Vec::new);
        }
    }
    eprintln!();
    Ok(())
}

fn editor(h: &Window, name: &str) -> egui::Id {
    editor_view::id(h.state().workspace.as_ref().unwrap(), Path::new(name))
}

/// The lines painted for the file in the second pane, all of which are in view.
#[track_caller]
fn assert_shows_the_text(h: &Window) {
    let text = texts(h)[1];
    let laid = Kept::load(&h.ctx, editor(h, "code.rs")).layout.unwrap();
    assert_eq!(laid.text(), text);
    if text.is_empty() {
        return;
    }
    let painted = h
        .output()
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(shape) if Arc::ptr_eq(&shape.galley.job, &laid.galley.job) => {
                Some(shape.galley.clone())
            }
            _ => None,
        });
    let painted = painted.expect("the text is painted");
    let (above, rows) = painted.rows.split_last().unwrap();
    let mut lines = String::new();
    for row in rows {
        lines += &row.text();
        lines += if row.ends_with_newline { "\n" } else { "" };
    }
    assert_eq!(lines, text);
    let ink = text.chars().filter(|c| !c.is_whitespace()).count();
    assert_eq!(above.visuals.mesh.vertices.len(), 4 * ink);
}

#[test]
fn every_change_of_a_text_is_shown_at_once() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let code = "fn a() {\n\tlet 값 = \"text\";\n}\n\nlast";
    let mut h = split(dir.path(), [("left.txt", "idle"), ("code.rs", code)], false)?;
    let file = h.state().workspace.clone().unwrap().join("code.rs");
    click_source(&mut h, "code.rs");
    assert_shows_the_text(&h);
    // Typing, undo and redo.
    select(&mut h, "code.rs", 9, 9);
    h.run_steps(70);
    for typed in ["x", "한", "\n"] {
        h.input_mut().events.push(Event::Paste(typed.into()));
        h.step();
        assert_shows_the_text(&h);
        h.run_steps(70);
    }
    command(&mut h, Key::Z);
    assert_eq!(texts(&h)[1], code.replacen("\n", "\nx한", 1));
    assert_shows_the_text(&h);
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run_steps(2);
    assert_eq!(texts(&h)[1], code.replacen("\n", "\nx한\n", 1));
    assert_shows_the_text(&h);
    // Replace all.
    command(&mut h, Key::F);
    type_text(&mut h, "a");
    h.get_by_label("2 found");
    h.state_mut().find.as_mut().unwrap().replacement = "bc".into();
    h.step();
    h.get_by_role_and_label(Role::Button, "Replace all").click();
    h.run_steps(2);
    assert!(texts(&h)[1].ends_with("lbcst"));
    assert_shows_the_text(&h);
    h.get_by_label("No results");
    // An edit is searched once.
    click_source(&mut h, "code.rs");
    find::SEARCHES.set(0);
    type_text(&mut h, "a");
    h.get_by_label("1 found");
    assert_eq!(find::SEARCHES.get(), 1);
    // So is a text that something else changed.
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[1].text = "a\na\na".into();
    h.step();
    h.get_by_label("3 found");
    assert_shows_the_text(&h);
    h.key_press(Key::Escape);
    h.run_steps(2);
    // Saved, and written by another program with the line ends of Windows.
    command(&mut h, Key::S);
    for text in ["one\r\ntwo\r\n", "", "no last newline"] {
        fs::write(&file, text)?;
        h.state_mut().explorer.as_mut().unwrap().refresh();
        crate::tests::documents_read(&mut h);
        assert_eq!(texts(&h)[1], text.replace("\r\n", "\n"));
        assert_shows_the_text(&h);
        h.run_steps(2);
        assert_shows_the_text(&h);
    }
    // A formatter's answer replaces the text the same way.
    let formatted = "no\nlast\nnewline\n";
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[1].text = formatted.into();
    h.step();
    assert_shows_the_text(&h);
    // A syllable changes in its place while it is composed.
    use egui::ImeEvent::{Commit, Enabled, Preedit};
    let [part, whole] = ["하", "한"].map(|part| Preedit(part.into()));
    for step in [Enabled, part, whole, Commit("한".into())] {
        h.input_mut().events.push(Event::Ime(step));
        h.step();
        assert_shows_the_text(&h);
    }
    assert_eq!(texts(&h)[1].replacen("한", "", 1), formatted);
    Ok(())
}

#[test]
fn a_large_file_is_kept_while_it_is_in_view_and_let_go_with_its_tab() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let text = code(HIGHLIGHT_LIMIT + 1000);
    let mut h = split(
        dir.path(),
        [("left.txt", "idle"), ("code.rs", &text)],
        false,
    )?;
    let id = editor(&h, "code.rs");
    let kept = |h: &Window| Kept::load(&h.ctx, id).layout;
    click_source(&mut h, "code.rs");
    let before = kept(&h).unwrap();
    h.run_steps(3);
    assert!(Arc::ptr_eq(&before.galley, &kept(&h).unwrap().galley));

    // One letter lays out one row.
    let line = "    next\n";
    let (at, _) = text.match_indices(line).nth(700).unwrap();
    let at = text[..at].chars().count() + line.len() - 1;
    select(&mut h, "code.rs", at, at);
    type_text(&mut h, "x");
    let typed = kept(&h).unwrap();
    let rows = typed.galley.rows.iter().zip(&before.galley.rows);
    let new: Vec<_> = rows
        .filter(|(now, old)| !Arc::ptr_eq(&now.row, &old.row))
        .map(|(now, _)| now.text())
        .collect();
    assert_eq!(new, ["    nextx"]);
    assert_eq!(typed.text(), texts(&h)[1]);

    // A screen reader still gets the whole text, and its lines.
    let node = h.get_by_role_and_label(Role::MultilineTextInput, "code.rs");
    assert_eq!(node.value().as_deref(), Some(typed.text()));

    let galley = Arc::downgrade(&typed.galley);
    drop((before, typed));
    let history = || {
        let state = egui::TextEdit::load_state(&h.ctx, id.with("source")).unwrap();
        format!("{:?}", state.undoer())
    };
    assert!(!history().contains("undo count: 0"), "{}", history());
    let workspace = h.state().workspace.clone().unwrap();
    command(&mut h, Key::S);
    let tabs = &h.state().benches[&workspace];
    let index = tabs
        .list
        .iter()
        .position(|tab| matches!(tab, Tab::File(path) if path == Path::new("code.rs")))
        .unwrap();
    h.state_mut().close_or_ask(&workspace, index);
    h.run_steps(4);
    assert!(kept(&h).is_none() && galley.upgrade().is_none());
    let state = egui::TextEdit::load_state(&h.ctx, id.with("source")).unwrap();
    assert!(format!("{:?}", state.undoer()).contains("undo count: 0"));
    Ok(())
}
