# egui_commonmark 0.21.1

Ruca uses the MIT license for [egui_commonmark 0.21.1](https://github.com/lampsitter/egui_commonmark/tree/1511247b882bd3050680850c9263be5abf55a055/egui_commonmark).
The original Rust sources, manifests, VCS metadata, README and both license
files come from the crates.io package with SHA-256
`26c9caff9c964af1e3d913acd85e86d2170e3169a43cf4ff84eea3106691c14d`.
The workspace lockfile covers this dependency.

The local patch is in `src/lib.rs` and `src/parsers/pulldown.rs`:

- `CommonMarkViewer::show_events` draws events that Ruca has already taken from
  the parser. `src/markdown/html.rs` of the desktop turns the HTML people write
  on GitHub into such events, so no HTML from a document reaches the viewer.
- `CommonMarkViewer::show_blocks` does the same for a document that is drawn while
  it grows, and leaves out the blocks that are out of sight.
- `<details>` sections open and close, wherever they stand.
- Underlined, raised and lowered text, line breaks in a table's cell, room for
  the pictures in its columns, and the size a picture asks for.
- A picture in a link is told where the link leads.
- Quotes draw the lists, tables and quotes inside them as such.
- A paragraph, a quote, a table and a code block in a list start a line of their own.

For an update, verify the new registry archive against Cargo.lock, replace the
upstream files, reapply these changes and update the source revision and digest
here. Run the desktop chat, preview and Find tests. The backend has a patch of
its own.
