//! Sections that open and close, and pictures, in the rendered document.
use super::*;

fn painted(h: &Window, text: &str) -> Option<egui::Pos2> {
    h.output()
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
            }
            _ => None,
        })
}

fn select(h: &mut Window, text: &str) {
    let middle = painted(h, text).unwrap_or_else(|| panic!("{text} is not drawn"));
    for pressed in [true, false, true, false] {
        h.input_mut().events.push(Event::PointerMoved(middle));
        h.input_mut().events.push(Event::PointerButton {
            pos: middle,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

#[test]
fn notes_and_find_keep_their_place_around_folded_sections_and_pictures() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let body = "# Plan\n\n![web](https://a.example/1.png) <img src=\"gone.png\" alt=\"gone\">\n\n\
        <details>\n<summary>Reasons</summary>\n\nburied treasure\n\n</details>\n\n\
        ## Next\n\n<details>\n\nno summary\n\n</details>\n\ntreasure\n";
    let mut h = split(
        temp.path(),
        [("left.txt", "other"), ("plan.md", body)],
        false,
    )?;
    click_source(&mut h, "plan.md");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
    h.run_steps(4);
    assert!(painted(&h, "buried treasure").is_none());

    // The folded text and the words Ruca adds are no part of what a note is matched against.
    select(&mut h, "treasure");
    h.get_by_role_and_label(Role::Button, "Add note").click();
    h.run_steps(4);
    h.get_by_label("plan.md:20");
    h.key_press(Key::Escape);
    h.run_steps(3);

    h.get_by_role_and_label(Role::Button, "Reasons").click();
    h.run_steps(4);
    // The first one below another heading is not the first of the document.
    assert!(painted(&h, "no summary").is_none());
    select(&mut h, "buried treasure");
    h.get_by_role_and_label(Role::Button, "Add note").click();
    h.run_steps(4);
    h.get_by_label("plan.md:8");
    h.key_press(Key::Escape);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Reasons").click();
    h.run_steps(4);
    assert!(painted(&h, "buried treasure").is_none());

    // Find looks into the folded sections and opens them while it does.
    command(&mut h, Key::F);
    type_text(&mut h, "treasure");
    h.run_steps(4);
    h.get_by_label("1/2");
    assert!(painted(&h, "buried treasure").is_some());
    type_text(&mut h, "example");
    h.run_steps(4);
    h.get_by_label("No results");
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(painted(&h, "buried treasure").is_none());
    Ok(())
}
