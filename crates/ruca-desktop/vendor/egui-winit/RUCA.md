# egui-winit 0.32.3

Ruca uses the MIT option for [egui-winit 0.32.3](https://github.com/emilk/egui/tree/af96e0373c18477b77236e2bfc89735af007b1c2/crates/egui-winit).
The SHA-256 digest of the crates.io archive is
`f95d0a91f9cb0dc2e732d49c2d521ac8948e1f0b758f306fb7b14d6f5db3927f`.
The original sources, manifests, README and VCS metadata came from that
archive. LICENSE-MIT and LICENSE-APACHE came from the same Git revision.

The registry build consumes Command+V and discards the key if the clipboard
contains no text. The application cannot reconstruct its position among
earlier and later keystrokes after the next frame starts. On macOS, Linux
and Windows, Ruca's terminal can opt into an empty paste event in that
position and verify its target and clipboard ownership before saving an
image. The hook also sees the text: a file manager puts the names of copied
files there, and a widget that takes files gets the same empty event in
their place. A paste that a menu requests goes the same way. The hook
records whether a viewport uses Wayland so mixed Linux sessions select the
renderer’s backend. No native handle is retained.

Copy and Cut also lose their original key and modifiers during translation.
An opted-in terminal can consume the matching physical key, repeat flag and
event-time modifiers for one frame. Editors still receive ordinary Copy/Cut
events. No clipboard contents are captured by this hook.

Command+Option+C, or Ctrl+Alt+C elsewhere, is no Copy command but a key press
like any other: the editor and Explorer have a shortcut on it, and Settings
could not record it as long as it arrived without its key. The same goes for X:
Ctrl+Alt+X writes a letter on a Polish keyboard, and Cut takes a whole line in
the editor when nothing is selected.

If Wayland has no native file clipboard backend, an explicit Explorer
copy requests a single keyed fingerprint of the text already on the
clipboard. Only the fingerprint survives the platform frame. A later
text paste can invalidate the in-window file reference without retaining
the previous text or polling the clipboard. On every platform, opening a
text field's menu asks for the same single read, to tell whether there is
text to paste.

The desktop can register a one-time window initializer for its application
ID. It runs on the window thread after the standard viewport attributes are
applied. Ruca checks the saved bounds against the connected displays before
the first frame. Other windows keep their normal initialization.

The Menu key of Windows and Linux keyboards has no egui key. It arrives as
Shift+F10, which opens the menu of the widget with the keyboard. A terminal,
whose program would take that for F10, says so and gets nothing.

The Enter or Escape that ends a syllable is dropped here (`keys.rs`), so that
it submits and closes nothing, whichever widget has the keyboard. The window
gets it on Linux right after the text, in the same frame or a later one. On
Windows winit reports the physical key before the text, and the real one may
follow. On macOS winit withholds it, and a key that comes in the middle of a
syllable is one the input method has no use for, so nothing is dropped there.
A field with several lines still gets the Enter that comes after the text,
because it writes a line there: the application names that field. A terminal
is left alone, as it sends the text and the key to its program.

On macOS winit reports three things about an input method in a way that a
text field of egui 0.32 gets wrong. The space or full stop that ends a
Korean syllable comes as a second commit, which the field drops: it is now
announced first. Backspace on the last letter empties the composition with
no commit after it, and the field kept that letter: it now gets the empty
composition. A click, or a change of focus, is not told to the input method,
which went on with the same syllable in the new place: it now has to forget
it, and the text stays and is no longer selected. This needs one message to
winit's view, hence objc2, which arboard already brings in. What was begun
while nothing had the focus is taken to go on in the field that gets it. All
of it is limited to macOS, and there to a focused TextEdit or no focus at all. A terminal, Windows and Linux get
the events of the original. winit also swallows Enter, Tab and the arrow
keys that end a syllable, and leaves nothing here that would tell them from
the Enter that only confirms Japanese or Chinese text.

macOS and X11 tell when other windows cover all of a window. egui has no
place for that, so `occluded` tells it: Ruca then asks for no frames of its
animations, which would be drawn in full though nobody sees them.

The local edits are in src/clipboard.rs, src/keys.rs, src/lib.rs, and the
license paths and objc2 in Cargo.toml. Cargo excludes this dependency from
the workspace.
The hooks can be retired when upstream exposes ordered non-text pastes, the
keys behind clipboard commands and access to window placement before display,
and the input method part when egui takes commits that follow no composition.
