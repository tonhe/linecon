//! winget starts a portable program through a link in its `Links` folder. This runs the real
//! console program that way, from a folder laid out like winget's.
#![cfg(windows)]

use std::io::Write;
use std::path::Path;
use std::process::Command;

#[test]
fn a_copy_started_through_a_winget_link_ignores_the_portable_markers() {
    let root = std::env::temp_dir().join(format!("linecon-winget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let package = root
        .join("WinGet")
        .join("Packages")
        .join("tonhe.linecon0_Test");
    let links = root.join("WinGet").join("Links");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::create_dir_all(&links).unwrap();
    let program = package.join("linecon-cli.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_linecon-cli"), &program).unwrap();
    let link = links.join("linecon-cli.exe");
    if let Err(e) = std::os::windows::fs::symlink_file(&program, &link) {
        // Written to the stream itself, which the test runner does not swallow.
        let _ = writeln!(
            std::io::stdout(),
            "::warning::SKIPPED the winget link test: this machine cannot make a symlink ({e})"
        );
        std::fs::remove_dir_all(root).unwrap();
        return;
    }
    for folder in [&package, &links] {
        std::fs::write(folder.join("linecon.portable"), "").unwrap();
    }
    std::fs::create_dir(links.join("linecon-data")).unwrap();

    let user = directories::ProjectDirs::from("", "", "linecon")
        .unwrap()
        .config_dir()
        .to_path_buf();
    let seen = user.join("winget-note-cli");
    let _ = std::fs::remove_file(&seen);
    // Nothing listens on port 1: the program only has to get as far as its folders.
    let run = || {
        let out = Command::new(&link)
            .args(["raw", "127.0.0.1", "1"])
            .env(linecon_engine::own_servers::TURN_ON, "1")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let first = run();
    let second = run();
    let _ = std::fs::remove_file(&seen);

    assert!(first.contains("installed with winget"), "{first}");
    assert!(first.contains(&user.display().to_string()), "{first}");
    let beside_link = Path::new("Links").join("linecon-data");
    assert!(
        first.contains(&beside_link.display().to_string()),
        "{first}"
    );
    assert!(!second.contains("installed with winget"), "{second}");
    assert!(!package.join("linecon-data").exists());
    let kept = std::fs::read_dir(links.join("linecon-data")).unwrap();
    assert_eq!(kept.count(), 0);
    std::fs::remove_dir_all(root).unwrap();
}
