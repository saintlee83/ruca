//! What happens to review notes when they are cleared, and to the unfinished ones after a quit.
use super::*;
use crate::{Desktop, tabs::Tab, tests::window};
use egui_kittest::kittest::Queryable;

type Window = egui_kittest::Harness<'static, Desktop>;

fn note(path: &str, text: &str) -> Note {
    Note {
        path: path.into(),
        source: None,
        line: 1,
        start_line: None,
        selected_text: None,
        text: text.into(),
        sent: false,
    }
}

/// A modal's row takes pointer presses, not accessibility clicks.
fn press(h: &mut Window, pos: egui::Pos2) {
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    h.run_steps(3);
}

#[test]
fn clear_notes_asks_every_time() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let repo = root.path().join("repo");
    std::fs::create_dir(&repo)?;
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()?;
    assert!(init.success());
    let store = Store::new(root.path().join("state"));
    store.add(&repo)?;
    let mut h = egui_kittest::Harness::builder()
        .with_size(vec2(1280.0, 800.0))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
    crate::configure_style(&h.ctx);
    h.run_steps(2);
    let workspace = h.state().workspace.clone().unwrap();
    let app = h.state_mut();
    app.right_sidebar_open = false;
    app.activity = crate::right_sidebar::Activity::SourceControl;
    let notes = vec![note("a", "one"), note("b", "two")];
    app.review.notes.insert(workspace.clone(), notes);
    let tabs = app.benches.get_mut(&workspace).unwrap();
    tabs.reveal(Tab::Changes);
    h.run_steps(3);
    let question = "Clear 2 notes from this workspace?";
    for (answer, left) in [("Cancel", 2), ("Clear Notes", 0)] {
        let at = h.get_by_label("Clear Notes").rect().center();
        press(&mut h, at);
        h.get_by_label(question);
        assert!(h.query_by_label("Don't ask again").is_none());
        assert_eq!(h.state().review.notes[&workspace].len(), 2);
        // The dialog's button is drawn after the one behind it.
        let button = h.get_all_by_label(answer).last().unwrap().rect().center();
        press(&mut h, button);
        assert!(h.query_by_label(question).is_none());
        assert_eq!(h.state().review.notes[&workspace].len(), left, "{answer}");
    }

    // The same button of the sidebar's list.
    let app = h.state_mut();
    let notes = vec![note("a", "one")];
    app.review.notes.insert(workspace.clone(), notes);
    app.review.clearing_notes = true;
    app.right_sidebar_open = true;
    h.run_steps(3);
    h.get_by_label("Clear 1 note from this workspace?");
    assert!(h.query_by_label("Don't ask again").is_none());
    Ok(())
}

#[test]
fn a_note_being_written_is_back_after_a_quit_unless_its_workspace_went() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let workspace = h.state().workspace.clone().unwrap();
    let source = file::Source::Unstaged;
    let mut open = file::View::new(
        file::Target {
            path: "b".into(),
            old_path: None,
            source: source.clone(),
        },
        false,
    );
    open.begin(note("b", "in a file's tab"));
    let app = h.state_mut();
    app.review
        .notes
        .insert(workspace.clone(), vec![note("a", "added")]);
    let left = DiffView::noting_on(note("a", "in the changes"));
    app.review.noted.insert(workspace.clone(), left);
    let empty = DiffView::noting_on(note("a", " "));
    app.review.noted.insert("/elsewhere".into(), empty);
    let tabs = app.benches.get_mut(&workspace).unwrap();
    tabs.list.push(Tab::Diff(open));
    // What Command-Q reaches, without another frame.
    app.window_writes.remember_context(&ctx);
    app.finish_window_writes();
    // Nothing was added to the notes of the window itself.
    assert_eq!(app.review.notes[&workspace].len(), 1);

    let mut again = Desktop::new(app.store.clone())?;
    let texts = |app: &Desktop| -> Vec<String> {
        let notes = app.review.notes.values().flatten();
        notes.map(|note| note.text.clone()).collect()
    };
    assert_eq!(
        texts(&again),
        ["added", "in the changes", "in a file's tab"]
    );
    assert_eq!(again.review.notes[&workspace][2].source, Some(source));

    // One on the page, and one that waits for its worktree.
    let page = |text| {
        Some(DisplayedPatch {
            generation: 0,
            request: Default::default(),
            revision: None,
            truncated: false,
            view: DiffView::noting_on(note("a", text)),
        })
    };
    // A folder workspace puts the page away and drops the sections it does not have.
    let mut review = Review {
        worktree: Some(workspace.clone()),
        patch: page("in a folder's repository"),
        ..Default::default()
    };
    review.turn_to(None);
    review.keep_sections(&[]);
    assert_eq!(review.unfinished().count(), 1);

    again.review.worktree = Some(workspace.clone());
    again.review.patch = page("on the page");
    let waiting = DiffView::noting_on(note("a", "waiting"));
    again.review.noted.insert(workspace.clone(), waiting);
    assert_eq!(
        again.snapshot(&ctx).review_notes.values().flatten().count(),
        5
    );
    again.forget_workspace(&workspace);
    again.review.leave_note();
    assert!(again.review.noted.is_empty());
    assert!(again.snapshot(&ctx).review_notes.is_empty());
    Ok(())
}
