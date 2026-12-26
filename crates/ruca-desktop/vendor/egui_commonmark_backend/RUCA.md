# egui_commonmark_backend 0.21.0

Ruca uses the MIT license for [egui_commonmark_backend 0.21.0](https://github.com/lampsitter/egui_commonmark/tree/be855e7ff572232b49ef6c638da66465ba7e1335/egui_commonmark_backend).
The original Rust sources, manifests, VCS metadata, README and both license
files come from the crates.io package with SHA-256
`6e317aa4031f27be77d4c1c33cb038cdf02d77790c28e5cf1283a66cceb88695`.
The workspace lockfile covers this dependency.

The local patch in `src/misc.rs` lets a viewer supply optional renderers for
links, code blocks, pictures and the line that opens a `<details>` section.
The chat viewer needs the original link destination and styled text at the
clicked widget, and the language and exact contents of each code block
before layout. Keeping the full CommonMark parse preserves reference links,
lists, quotes and tables. The chat viewer also supplies a local
`commonmark.prose-line-height` UI tag for wrapped paragraphs and lists.
Headings, code and viewers without this tag keep their original spacing.
Text can be underlined, raised or lowered, which the HTML of GitHub comments
needs, and `src/pulldown.rs` keeps the lists of a `<details>` section together.
All caches borrow one copy of the default syntaxes and copy color themes that
are loaded once: each chat has a cache, and loading them took most of the time
to open one.

For an update, verify the new registry archive against Cargo.lock, replace
the upstream files, reapply the renderer hooks, text styles, prose spacing and shared syntaxes and update the
source revision and digest here. Run the desktop chat, preview and Find tests.
Remove the patch and workspace exclusion when upstream supports the hooks and configurable line height.
