# arboard 3.7.0, patched

This is the arboard 3.7.0 crate as published on crates.io (MIT OR Apache-2.0), with one change to
`src/platform/linux/wayland.rs`. Reading the clipboard on Wayland waits at most 4 seconds for the program that owns it,
the limit arboard already has on X11. The published crate waits until that program answers. linecon reaches this code
when the clipboard holds a picture and no text.

Two things differ only in packaging. The `[[example]]` sections are gone from `Cargo.toml` and the examples aren't
copied.

The workspace `Cargo.toml` uses it through `[patch.crates-io]`. Remove both when linecon moves to a release with a time
limit of its own. `crates/linecon/tests/wayland_paste.rs` checks the behaviour. See docs/DECISIONS.md, 2026-12-30.
