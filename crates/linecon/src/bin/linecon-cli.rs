//! `linecon-cli.exe`: the Windows console program, for shells and scripts. A shell
//! waits for it and shows its output. Other platforms have only `linecon`, which
//! already is a console program.

#[cfg(windows)]
fn main() {
    linecon::run(linecon::Build::Console)
}

#[cfg(not(windows))]
fn main() {
    eprintln!("linecon-cli is the Windows console program. Here, run linecon.");
    std::process::exit(2);
}
