//! Windows has two programs (#462). `linecon.exe` is a window program, so Explorer
//! and the Start menu start it with no console window. `linecon-cli.exe` is a console
//! program for shells; its manifest asks Windows not to make a console when Explorer
//! starts it, and still to share the console of a shell that runs it.
#![cfg(windows)]

const WINDOW: &str = env!("CARGO_BIN_EXE_linecon");
const CONSOLE: &str = env!("CARGO_BIN_EXE_linecon-cli");

/// The manifest embedded in a program, as text.
fn embedded_manifest(path: &str) -> String {
    let bytes = std::fs::read(path).expect("read the built program");
    let text = String::from_utf8_lossy(&bytes);
    let start = text
        .find("<assembly")
        .expect("the program carries no manifest");
    let end = text[start..]
        .find("</assembly>")
        .expect("the embedded manifest is cut short");
    text[start..start + end + "</assembly>".len()].to_string()
}

/// The PE subsystem: 2 is a window program, 3 a console program.
fn subsystem(path: &str) -> u16 {
    let bytes = std::fs::read(path).expect("read the built program");
    let pe = u32::from_le_bytes(bytes[0x3C..0x40].try_into().unwrap()) as usize;
    u16::from_le_bytes(bytes[pe + 0x5C..pe + 0x5E].try_into().unwrap())
}

#[test]
fn linecon_is_a_window_program() {
    assert_eq!(subsystem(WINDOW), 2);
}

#[test]
fn linecon_cli_is_a_console_program() {
    assert_eq!(subsystem(CONSOLE), 3);
}

#[test]
fn explorer_launch_of_the_console_program_gets_no_console_window() {
    let manifest = embedded_manifest(CONSOLE);
    let policy = "<consoleAllocationPolicy xmlns=\"http://schemas.microsoft.com/SMI/2024/WindowsSettings\">detached</consoleAllocationPolicy>";
    assert!(
        manifest.contains(policy),
        "the manifest does not ask for a detached console:\n{manifest}"
    );
}

#[test]
fn both_programs_carry_their_own_name() {
    for (path, name) in [(WINDOW, "linecon.exe"), (CONSOLE, "linecon-cli.exe")] {
        let bytes = std::fs::read(path).expect("read the built program");
        let wide: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(
            bytes.windows(wide.len()).any(|w| w == wide.as_slice()),
            "{path} does not name itself {name} in its version details"
        );
    }
}
