# egui-winit 0.32.3

Ruca uses the MIT option for [egui-winit 0.32.3](https://github.com/emilk/egui/tree/af96e0373c18477b77236e2bfc89735af007b1c2/crates/egui-winit).
The SHA-256 digest of the crates.io archive is
`f95d0a91f9cb0dc2e732d49c2d521ac8948e1f0b758f306fb7b14d6f5db3927f`.
The original sources, manifests, README and VCS metadata came from that
archive. LICENSE-MIT and LICENSE-APACHE came from the same Git revision.

The registry build consumes Command+V and discards the key if the clipboard
contains no text. The application cannot reconstruct its position among
earlier and later keystrokes after the next frame starts. On macOS Ruca's
terminal can opt into an empty paste event in that position and verify its
target and pasteboard version before saving an image.

The local edits are the hook in src/clipboard.rs, its call in src/lib.rs and
the license paths in Cargo.toml. Cargo excludes this dependency from the
workspace. Remove the patch when upstream exposes ordered non-text pastes.
