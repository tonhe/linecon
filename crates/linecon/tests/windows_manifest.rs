//! Started from Explorer, a console program gets a console window of its own,
//! which flashes up before the main window (#462). The program's manifest asks
//! Windows not to make one, and still to share the console of a shell that runs it.
#![cfg(windows)]

const BINARY: &str = env!("CARGO_BIN_EXE_linecon");

/// The manifest embedded in the program, as text.
fn embedded_manifest() -> String {
    let bytes = std::fs::read(BINARY).expect("read the built program");
    let text = String::from_utf8_lossy(&bytes);
    let start = text
        .find("<assembly")
        .expect("the program carries no manifest");
    let end = text[start..]
        .find("</assembly>")
        .expect("the embedded manifest is cut short");
    text[start..start + end + "</assembly>".len()].to_string()
}

#[test]
fn explorer_launch_gets_no_console_window() {
    let manifest = embedded_manifest();
    let policy = "<consoleAllocationPolicy xmlns=\"http://schemas.microsoft.com/SMI/2024/WindowsSettings\">detached</consoleAllocationPolicy>";
    assert!(
        manifest.contains(policy),
        "the manifest does not ask for a detached console:\n{manifest}"
    );
}
