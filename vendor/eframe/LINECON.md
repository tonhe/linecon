# eframe 0.37.0, patched

This is the eframe 0.37.0 crate as published on crates.io (MIT OR Apache-2.0), with one change: windows other than
the main one get an AccessKit adapter, so they have an accessibility tree. The change is egui pull request 8810,
applied to `src/native/wgpu_integration.rs` and `src/native/glow_integration.rs`. Nothing else differs.

The workspace `Cargo.toml` uses it through `[patch.crates-io]`. Remove both when linecon moves to an eframe release
that includes the change. See docs/DECISIONS.md, 2026-12-05.
