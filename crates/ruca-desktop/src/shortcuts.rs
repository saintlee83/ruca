//! Keyboard commands, named and bound as upstream does in `src/shared/keybindings`.

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// `tab.newTerminal`
    NewTerminal,
    /// `tab.close`, which closes the pane in focus first
    CloseTab,
    /// `terminal.splitRight`
    SplitRight,
    /// `terminal.splitDown`
    SplitDown,
}

/// The binding of each command on this platform. A pattern without Shift or Alt also matches
/// when they are held, so a binding must come before any broader one on the same key.
fn bindings() -> [(Command, Modifiers, Key); 4] {
    let mac = cfg!(target_os = "macos");
    let (command, shift, alt) = (Modifiers::COMMAND, Modifiers::SHIFT, Modifiers::ALT);
    [
        // Ctrl+D is end-of-input in a shell, so the other platforms add Shift.
        (
            Command::SplitDown,
            if mac { command | shift } else { alt | shift },
            Key::D,
        ),
        (
            Command::SplitRight,
            if mac { command } else { command | shift },
            Key::D,
        ),
        (Command::NewTerminal, command, Key::T),
        (Command::CloseTab, command, Key::W),
    ]
}

/// The command whose keys were pressed this frame. The key press is consumed, so the widget
/// in focus, a terminal included, does not see it.
pub fn pressed(ctx: &egui::Context) -> Option<Command> {
    ctx.input_mut(|input| {
        bindings()
            .into_iter()
            .find_map(|(command, modifiers, key)| {
                input
                    .consume_shortcut(&KeyboardShortcut::new(modifiers, key))
                    .then_some(command)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_binding_reaches_its_own_command() {
        for (command, modifiers, key) in bindings() {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            };
            let mut found = None;
            let _ = ctx.run(input, |ctx| found = pressed(ctx));
            assert_eq!(
                found,
                Some(command),
                "a broader binding shadows {command:?}"
            );
        }
    }
}
