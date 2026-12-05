//! `linecon`. On Windows this is a window program, so starting it from Explorer or the
//! Start menu shows no console; shells use `linecon-cli.exe` (`src/bin/linecon-cli.rs`).
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    linecon::run(linecon::Build::Window)
}
