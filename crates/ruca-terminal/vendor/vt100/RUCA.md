# vt100 0.18.1

Ruca uses the MIT-licensed crate published from [doy/vt100-rust](https://github.com/doy/vt100-rust/tree/fb0f54ec7222f4805f33cd3ca530229e0a0fe6ad).
The SHA-256 digest of the crates.io archive is `eb05cdd19ae8707bf6a0a269972c07e6358103a7079faec749dec318a5b3dc23`.
The source files, license, README, changelog and original manifest come from
that archive. The original rustfmt width is 78. Rust 1.95 also reformats a
match arm in src/perform.rs without changing its behavior. Cargo excludes this dependency from the Ruca workspace.

Ruca carries these local changes to the parser.

- Adjust the normal grid’s retained row limit without losing decoder state, modes, cursor position or alternate screen contents.
- Expose a read-only cell on the live drawing grid so a preview can show the latest output while the source pane stays scrolled back.
- Read a bounded tail and live rows of either grid without moving the viewport. The capture path remembers the original wrap column, including continuations before wide characters. The wire formatter keeps its existing behavior.
- Reuse the wide-glyph wrap path when a presentation selector widens the last cell. Save that glyph before scrolling, including on one-row grids. When a pane is only one column wide, keep the text in that cell without a continuation.
- Notify the PTY and desktop when an application sends RIS (ESC c) so they can clear their keyboard mode stacks.
- Recognize raw and UTF-8 C1 string terminators inside OSC across reads. The live screen and plain history use the same normalization. Retained raw bytes stay unchanged.
- Preserve the distinction between the [kitty keyboard query](https://sw.kovidgoyal.net/kitty/keyboard-protocol/#progressive-enhancement) and a zero-flags reply. A child can echo the reply back to the terminal.
- Draw the DEC line-drawing set (`ESC ( 0`, `ESC ) 0`, SO and SI), which ncurses programs use for boxes with this terminal type. Save and restore the cursor with CSI s and CSI u.
- Name the active grid, its scroll region and the character sets in the formatted state, so a reader that missed the bytes that set them continues on the same screen. `CSI ? C` takes the cursor past the last column there, so that the next character wraps without a character drawn for it.
- Count the rows that left the active screen, so a reader can tell how far its content moved. Rows counted this way can be read and copied, and tell at which column they go on in the next one, without moving the viewport.
- Lay wrapped lines of the normal screen and its scrollback out again when the width changes, as xterm.js does. The line of the cursor and the alternate screen are left to their program. The scrollback offset stays on its text. A row that is cleared from its start, inserted or deleted is no longer joined to the row above.
- Take clipboard writes (OSC 52) of up to 1 MiB, base64 included, and report a longer one instead of passing on a part. This needs the std feature of vte. Other OSC strings stay at 1024 bytes, and the rest of a string that never ends is dropped.
- Keep the links that programs give their text (OSC 8), for `Screen::link`. A cell holds the number of its link, and 20 instead of 22 bytes of text to make room for that. The screen keeps the targets, up to 4 MiB of them; when they are full, the newest rows keep theirs. A target of more than 4 KiB, with more than 12 semicolons or with control characters is no link. The formatted state carries up to 256 KiB of links, and the state between two screens none.
- Name the cursor style in the formatted state also when it is the default one, for a reader that has another.
- Process a snapshot in the middle of a sequence of the program without ending it, and forget a sequence whose rest was missed.
- Take the data of pictures (Sixel, iTerm2's OSC 1337 and kitty's APC) out of the output before vte reads it, up to 8 MiB in base64, and hand it to `Callbacks::picture`. vte gets the start and the end of such a string, so that it leaves out the same as before, also of a broken one. From the first byte that cannot belong to the data, that is all. `Screen::put_picture` gives a picture its cells. Each row keeps the parts of the pictures in it, which move, scroll and are cleared with their cells. What the strings say is read by `ruca-terminal`. The formatted state names no pictures; a snapshot leaves those on the screen in place when it shows the same text and cursor.

When updating, compare src/grid.rs, src/row.rs, src/cell.rs, src/screen.rs, src/parser.rs, src/osc.rs, src/perform.rs, src/lib.rs and src/callbacks.rs against upstream. src/links.rs and src/picture.rs are Ruca’s own. Return to the registry when these features are available. The desktop and terminal tests cover both grids.
