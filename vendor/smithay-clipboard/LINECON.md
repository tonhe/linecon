# smithay-clipboard 0.7.3, patched

This is the smithay-clipboard 0.7.3 crate as published on crates.io (MIT), with one change to `src/lib.rs`,
`src/worker.rs` and `src/state.rs`. `load` and `load_primary` wait at most 4 seconds for the program that owns the
selection. The published crate waits until that program answers, on the thread that draws every window.

A load that runs out of time returns an empty text and no error. After an error, egui-winit asks arboard for the same
text, which would wait another 4 seconds. Each load has a number, so an answer that comes too late is thrown away and
the next paste can't get it.

Two things differ only in packaging. The `[[example]]` sections are gone from `Cargo.toml` and the examples aren't
copied.

The workspace `Cargo.toml` uses it through `[patch.crates-io]`. Remove both when linecon moves to a release with a time
limit of its own. `crates/linecon/tests/wayland_paste.rs` checks the behaviour. See docs/DECISIONS.md, 2026-12-30.
