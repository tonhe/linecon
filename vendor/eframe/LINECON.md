# eframe 0.37.0, patched

This is the eframe 0.37.0 crate as published on crates.io (MIT OR Apache-2.0), with two changes. Nothing else differs.

1. Windows other than the main one get an AccessKit adapter, so they have an accessibility tree. The change is egui
   pull request 8810, applied to `src/native/wgpu_integration.rs` and `src/native/glow_integration.rs`. See
   docs/DECISIONS.md, 2026-12-05.
2. On macOS every resizable window says that it can go full screen when it is created (`allow_full_screen` in
   `src/native/macos.rs`, called from the same two files, twice in each: once for the main window and once for the
   others). AppKit otherwise works this out by itself, and can change its answer while it draws the title bar (#699).
   See docs/DECISIONS.md, 2026-12-30.

The workspace `Cargo.toml` uses this copy through `[patch.crates-io]`. When linecon moves to an eframe release that
includes the first change, keep the second one, or find another place to make it, before removing both.
