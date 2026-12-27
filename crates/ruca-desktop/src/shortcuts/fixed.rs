//! Keys that always do one thing where they apply, so no command may take them.
use super::{Chords, Command, Key, Modifiers, bindings, held, unshifted};

const COMMAND: Modifiers = Modifiers::COMMAND;
const SHIFTED: Modifiers = COMMAND.plus(Modifiers::SHIFT);
const ALT_SHIFT: Modifiers = Modifiers::ALT.plus(Modifiers::SHIFT);

/// What each does, with its usual keys first.
pub(crate) const FIXED: &[(&str, Modifiers, Key)] = &[
    ("Save file", COMMAND, Key::S),
    ("Preview Markdown", SHIFTED, Key::V),
    ("Send chat message", COMMAND, Key::Enter),
    (
        "Note on selected diff lines, or add selected chat text",
        SHIFTED,
        Key::A,
    ),
    ("Next change in a diff", Modifiers::NONE, Key::F7),
    ("Previous change in a diff", Modifiers::SHIFT, Key::F7),
    ("Delete the selected item", COMMAND, Key::Backspace),
    ("Zoom in", COMMAND, Key::Plus),
    ("Zoom in", SHIFTED, Key::Plus),
    ("Zoom in", COMMAND, Key::Equals),
    ("Zoom in", SHIFTED, Key::Equals),
    ("Zoom out", COMMAND, Key::Minus),
    ("Actual size", COMMAND, Key::Num0),
    ("Undo", COMMAND, Key::Z),
    ("Redo", SHIFTED, Key::Z),
    #[cfg(not(target_os = "macos"))]
    ("Redo", COMMAND, Key::Y),
    ("Cut", COMMAND, Key::X),
    ("Copy", COMMAND, Key::C),
    #[cfg(not(target_os = "macos"))]
    ("Copy", SHIFTED, Key::C),
    ("Paste", COMMAND, Key::V),
    ("Select all", COMMAND, Key::A),
    ("Toggle comment in the editor", COMMAND, Key::Slash),
    ("Move lines up in the editor", Modifiers::ALT, Key::ArrowUp),
    (
        "Move lines down in the editor",
        Modifiers::ALT,
        Key::ArrowDown,
    ),
    ("Duplicate lines up in the editor", ALT_SHIFT, Key::ArrowUp),
    (
        "Duplicate lines down in the editor",
        ALT_SHIFT,
        Key::ArrowDown,
    ),
    ("Delete lines in the editor", SHIFTED, Key::K),
    ("Open the context menu", Modifiers::SHIFT, Key::F10),
];

/// Monaco's keys for the matches of a search, Shift for the one before. They are listed with the
/// others, but a command can have them, which they give way to.
pub(crate) const STEPS: &[(&str, Modifiers, Key)] = &[
    ("Next match in the editor", Modifiers::NONE, Key::F3),
    #[cfg(target_os = "macos")]
    ("Next match in the editor", COMMAND, Key::G),
    ("Previous match in the editor", Modifiers::SHIFT, Key::F3),
    #[cfg(target_os = "macos")]
    ("Previous match in the editor", SHIFTED, Key::G),
];

/// Monaco's keys for lines, which `workbench/typing.rs` does. The commands for terminal panes have
/// them as well, and leave them to the editor while it has the keyboard. Other commands keep them.
pub(crate) const LINES: &[(&str, Modifiers, Key)] = &[
    ("Add a line below in the editor", COMMAND, Key::Enter),
    ("Add a line above in the editor", SHIFTED, Key::Enter),
    ("Indent lines in the editor", COMMAND, Key::CloseBracket),
    ("Outdent lines in the editor", COMMAND, Key::OpenBracket),
];

/// What these keys always do, if they are such keys.
pub(crate) fn fixed(modifiers: Modifiers, key: Option<Key>) -> Option<&'static str> {
    let key = unshifted(key?, modifiers);
    FIXED
        .iter()
        .find(|(_, bound, at)| *at == key && held(*bound) == held(modifiers))
        .map(|(title, ..)| *title)
}

/// The commands that have such keys, as an edited file or an earlier Ruca can give them.
pub(super) fn overlaps(
    chords: &Chords,
) -> impl Iterator<Item = (Command, Modifiers, Key, &'static str)> {
    bindings(chords)
        .into_iter()
        .filter_map(|(command, modifiers, key)| {
            Some((command, modifiers, key?, fixed(modifiers, key)?))
        })
}

#[cfg(test)]
mod tests {
    use super::super::{Chord, conflicts, name};
    use super::*;

    #[test]
    fn fixed_keys_conflict_with_a_command_and_no_usual_key_is_one() {
        assert_eq!(overlaps(&Chords::new()).count(), 0);
        let command = Command::ToggleSidebar;
        for (title, modifiers, key) in FIXED {
            assert_eq!(fixed(*modifiers, Some(*key)), Some(*title));
            let chord = Chord::of_binding(*modifiers, Some(*key));
            let chords = Chords::from([(name(command), chord.into())]);
            assert!(conflicts(&chords, command), "{title}");
        }
        assert_eq!(fixed(COMMAND | Modifiers::ALT, Some(Key::S)), None);
        assert_eq!(fixed(COMMAND, None), None);
    }
}
