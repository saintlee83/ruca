//! Follows places as a pane hands them over once a path was clicked.
use super::*;
use crate::{
    Tab,
    terminal::{Link, LinkClick, Source, SourcePosition},
    tests::{pair, tree_read, visit, window},
};
use eframe::egui::{Event, PointerButton};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

type Window = Harness<'static, Desktop>;

fn follow(h: &mut Window, workspace: &Path, path: &str, line: Option<usize>) {
    let place = LinkedPlace {
        workspace: workspace.to_owned(),
        source: Source {
            path: path.into(),
            position: line.and_then(|line| SourcePosition::from_one_based(line, None)),
        },
        folder: line.is_none(),
    };
    let ctx = h.ctx.clone();
    h.state_mut()
        .open_link(&ctx, Link::Place(place), LinkClick::Open);
    h.run_steps(4);
}

/// A button of a dialog, by the pointer: a row in a dialog does not get a `click()`.
fn press(h: &mut Window, label: &str) {
    let at = h.get_all_by_label(label).last().unwrap().rect().center();
    for pressed in [true, false] {
        h.input_mut().events.extend([
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
        h.step();
    }
    h.run_steps(5);
    assert!(h.query_by_label("Unsaved Changes").is_none());
}

fn open(h: &Window) -> &str {
    &h.state().project.as_ref().unwrap().name
}

/// The line of the cursor in the editor of `file`, which has the keyboard.
fn line(h: &Window, file: &str) -> usize {
    let app = h.state();
    let root = app.workspace.as_ref().unwrap();
    let id = app.benches[root]
        .editor_id(root, Path::new(file))
        .with("source");
    assert!(h.ctx.memory(|m| m.has_focus(id)));
    let state = eframe::egui::TextEdit::load_state(&h.ctx, id).unwrap();
    let at = state.cursor.char_range().unwrap().primary.index;
    let docs = &app.explorer.as_ref().unwrap().documents;
    let doc = docs.iter().find(|doc| doc.path == *file).unwrap();
    doc.text.chars().take(at).filter(|c| *c == '\n').count() + 1
}

#[test]
fn a_folder_is_selected_in_the_explorer_wherever_it_was_left() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let here = h.state().workspace.clone().unwrap();
    fs::create_dir_all(here.join("deep/er/inner"))?;
    fs::create_dir_all(here.join(".secret/kept"))?;
    fs::write(here.join("deep/er/inner/a.rs"), "")?;
    // Its row is far from the first, and from that of the file in front.
    for n in 0..80 {
        fs::create_dir(here.join(format!("a{n}")))?;
        fs::create_dir(here.join(format!("z{n}")))?;
    }
    // The Explorer is closed, and what is in front is new to it.
    let app = h.state_mut();
    app.right_sidebar_open = false;
    app.activity = Activity::Ports;
    app.settings.show_dotfiles = false;
    app.open_document_in_group("notes".into(), false, false, false);
    follow(&mut h, &here, "deep/er/inner", None);
    tree_read(&mut h);
    let app = h.state();
    assert!(app.right_sidebar_open && app.activity == Activity::Explorer);
    assert_eq!(app.tree_selection, [Path::new("deep/er/inner")]);
    assert!(app.error.is_none() && app.tree_scroll.is_none());
    // The list can have come with the last frame, which only asked to scroll.
    h.run_steps(5);
    h.get_by_label("inner");
    assert!(matches!(h.state().front_tab(), Some(Tab::File(file)) if file == Path::new("notes")));

    // One that the tree does not show is told of, once.
    let told = "has no row in the Explorer";
    let toasts = |h: &Window| h.query_all_by_label_contains(told).count();
    assert_eq!(toasts(&h), 0);
    follow(&mut h, &here, ".secret/kept", None);
    tree_read(&mut h);
    h.run_steps(5);
    assert_eq!(toasts(&h), 1);

    // The file in front says nothing, though it was picked before such files were hidden.
    fs::write(here.join(".secret/file"), "")?;
    let app = h.state_mut();
    app.tree_selection = vec![".secret/file".into()];
    app.open_document_in_group(".secret/file".into(), false, false, false);
    let mut quiet = 0;
    while quiet < 10 {
        h.step();
        assert!(h.query_by_label_contains("file has no row").is_none());
        if h.state().explorer.as_ref().unwrap().settled() {
            quiet += 1;
        } else {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    assert!(h.state().tree_scroll.is_none());
    h.state_mut().tree_selection = vec![".secret/kept".into()];

    // It went away between the click and the visit.
    follow(&mut h, &here, "deep/gone", None);
    let gone = "The linked folder is no longer available in this workspace.";
    assert_eq!(h.state().error.as_deref(), Some(gone));
    assert_eq!(h.state().tree_selection, [Path::new(".secret/kept")]);
    Ok(())
}

#[test]
fn a_path_in_another_workspace_opens_there_and_asks_about_unsaved_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = pair(root.path())?;
    visit(&mut h, 0);
    let roots: Vec<PathBuf> = h.state().projects.iter().map(|p| p.path.clone()).collect();
    let beta = &roots[1];
    fs::write(beta.join("read.md"), "# One\n\ntwo\n\nthree\n")?;
    fs::create_dir_all(beta.join("docs/more"))?;
    let app = h.state_mut();
    app.settings.markdown_view = "preview".into();
    app.settings.autosave = false;
    app.open_document_in_group("notes".into(), false, false, false);
    h.run_steps(3);
    h.state_mut().explorer.as_mut().unwrap().documents[0]
        .text
        .push('!');

    let tabs = |h: &Window, root: &Path| h.state().benches[root].list.len();
    let left = tabs(&h, &roots[0]);

    // Neither the page nor the text changes before the answer.
    follow(&mut h, beta, "read.md", Some(3));
    h.get_by_label("Unsaved Changes");
    assert_eq!(open(&h), "alpha");
    press(&mut h, "Cancel");
    assert!(open(&h) == "alpha" && h.state().has_edits());
    // A place in the workspace that is open asks nothing.
    fs::create_dir(roots[0].join("src"))?;
    follow(&mut h, &roots[0], "src", None);
    assert!(h.query_by_label("Unsaved Changes").is_none());
    assert!(h.state().has_edits());

    follow(&mut h, beta, "read.md", Some(3));
    press(&mut h, "Save");
    assert_eq!(open(&h), "beta");
    assert_eq!(
        fs::read_to_string(roots[0].join("notes"))?.trim_end(),
        "needle in alpha\n!"
    );
    assert!(h.state().error.is_none());
    // The setting shows Markdown as a preview, which has no lines.
    assert_eq!(line(&h, "read.md"), 3);
    // It is in preview already, and open.
    h.state_mut().previews.insert("read.md".into());
    h.run_steps(2);
    follow(&mut h, beta, "read.md", Some(5));
    assert_eq!(line(&h, "read.md"), 5);

    // The tabs of the workspace that was left are still there.
    follow(&mut h, &roots[0], "notes", Some(1));
    assert_eq!((open(&h), tabs(&h, &roots[0])), ("alpha", left));
    follow(&mut h, beta, "docs/more", None);
    tree_read(&mut h);
    assert_eq!(open(&h), "beta");
    assert_eq!(h.state().tree_selection, [Path::new("docs/more")]);
    h.get_by_label("more");

    // A workspace Ruca no longer has.
    h.state_mut().projects.remove(0);
    h.state_mut().listings.remove(&roots[0]);
    follow(&mut h, &roots[0], "notes", Some(1));
    let gone = "The linked workspace is no longer in Ruca.";
    assert_eq!((open(&h), h.state().error.as_deref()), ("beta", Some(gone)));
    Ok(())
}
