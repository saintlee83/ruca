//! Links between sections, followed with the pointer in the rendered document.
use super::*;

/// The heading `title` is at the top of its document's view, not only somewhere in it.
#[track_caller]
fn at_the_top(h: &Window, title: &str) {
    let top = h.get_by_label(title).rect().top();
    assert!((0.0..260.0).contains(&top), "{title} is drawn at {top}");
}

#[test]
fn a_link_to_a_section_scrolls_to_its_heading_here_and_in_another_document() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let filler = "A paragraph.\n\n".repeat(60);
    let guide = format!(
        "[again](#%EC%84%A4%EC%B9%98-1)\n\n[lost](#nowhere)\n\n\
         [other](notes.md#second-part)\n\n# 설치\n\n{filler}# 설치\n\nThe second one.\n\n{filler}"
    );
    let notes = format!("---\ntitle: Notes\n---\n# First\n\n{filler}# Second *part*\n\n{filler}");
    let mut h = split(
        temp.path(),
        [("other.txt", "other"), ("guide.md", &guide)],
        false,
    )?;
    let folder = h.state().workspace.clone().unwrap();
    fs::write(folder.join("notes.md"), &notes)?;
    click_source(&mut h, "guide.md");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
    h.run_steps(4);

    h.get_by_label("lost").click();
    h.run_steps(4);
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("#nowhere"), "{said}");

    h.get_by_label("again").click();
    h.run_steps(30);
    assert_eq!(h.state().error, None);
    at_the_top(&h, "The second one.");

    // The link is out of view now: the document is drawn from its start again.
    h.ctx.data_mut(|d| {
        let id = editor_view::id(&folder, Path::new("guide.md"));
        d.insert_temp(id.with("preview-scroll"), egui::Vec2::ZERO);
    });
    h.run_steps(4);
    let follow = |h: &mut Window| {
        h.get_by_label("other").click();
        h.run_steps(30);
        let explorer = h.state().explorer.as_ref().unwrap();
        assert_eq!(
            explorer.documents[explorer.active].path,
            Path::new("notes.md")
        );
        assert_eq!(h.state().error, None);
    };
    // Opened as source, the caret is on the heading's line.
    follow(&mut h);
    let id = editor_view::id(&folder, Path::new("notes.md")).with("source");
    let state = egui::TextEdit::load_state(&h.ctx, id).unwrap();
    let caret = state.cursor.char_range().unwrap().primary.index;
    assert_eq!(caret, notes.find("# Second").unwrap());

    // Opened rendered, the heading is what the view starts with.
    // A click on the other tab takes the keyboard from the source first.
    h.ctx.memory_mut(|m| m.surrender_focus(id));
    let tabs = h.state_mut().benches.get_mut(&folder).unwrap();
    let guide = tabs.index_of(&Tab::File("guide.md".into()).key()).unwrap();
    tabs.focus(guide);
    h.state_mut().previews.insert("notes.md".into());
    h.run_steps(4);
    follow(&mut h);
    h.get_by_label("Second ");
    at_the_top(&h, "Second ");
    Ok(())
}
