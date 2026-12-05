//! Helpers for starting Windows system programs safely.

/// The full path of a program in the Windows system folder, so a program of the same name
/// in the current folder or on a user-writable `PATH` entry is never started instead.
/// `root` is the Windows folder; `in_system32` is false for programs that live in it directly
/// (explorer).
pub fn windows_program_in(root: &str, name: &str, in_system32: bool) -> String {
    let root = root.trim_end_matches(['\\', '/']);
    if in_system32 {
        format!(r"{root}\System32\{name}.exe")
    } else {
        format!(r"{root}\{name}.exe")
    }
}

/// `windows_program_in` for this machine's Windows folder.
pub fn windows_program(name: &str, in_system32: bool) -> String {
    let root = std::env::var("SystemRoot")
        .ok()
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| r"C:\Windows".to_string());
    windows_program_in(&root, name, in_system32)
}

/// A temporary file name nobody can guess: 128 random bits in hex.
pub fn unguessable_name(prefix: &str, suffix: &str) -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{prefix}{hex}{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_started_by_full_system_path() {
        assert_eq!(
            windows_program_in(r"C:\Windows", "reg", true),
            r"C:\Windows\System32\reg.exe"
        );
        assert_eq!(
            windows_program_in(r"D:\WINNT\", "explorer", false),
            r"D:\WINNT\explorer.exe"
        );
    }

    #[test]
    fn temp_names_are_long_and_never_repeat() {
        let a = unguessable_name("linecon-reg-", ".reg").unwrap();
        let b = unguessable_name("linecon-reg-", ".reg").unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), "linecon-reg-".len() + 32 + ".reg".len());
    }
}
