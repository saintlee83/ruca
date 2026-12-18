# vt100 0.18.1

Ruca uses the MIT-licensed crate published from [doy/vt100-rust](https://github.com/doy/vt100-rust/tree/fb0f54ec7222f4805f33cd3ca530229e0a0fe6ad).
The SHA-256 digest of the crates.io archive is `eb05cdd19ae8707bf6a0a269972c07e6358103a7079faec749dec318a5b3dc23`.
The source files, license, README, changelog and original manifest come from
that archive. The original rustfmt width is 78. Rust 1.95 also reformats a
match arm in src/perform.rs without changing its behavior. Cargo excludes this dependency from the Ruca workspace.

Ruca adds operations to read retained rows and change the normal grid's retained row limit in place.
The parser keeps its partial input, active modes, normal and alternate screens,
and cursor state. Dropping old rows does not reprocess terminal output.
The retained-row iterator reads a bounded tail and live rows of either buffer
without changing the viewport. A separate flag records soft wraps before a wide
character for text capture while preserving the original wire formatter.

When updating, compare src/grid.rs, src/row.rs and src/screen.rs for the local changes.
Return to the registry version when it supports these operations. The desktop's terminal session tests exercise both grids during a change.
