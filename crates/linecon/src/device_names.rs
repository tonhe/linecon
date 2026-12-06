//! Names Windows treats as devices.

/// True when Windows would open `name` as a device (`COM1`, `NUL`, ...) rather than a file.
/// On Windows 10 and earlier that holds in any folder and with any extension, so only the text
/// before the first dot counts, ignoring case and spaces around it. Checked on every platform,
/// as session files and server file names travel between them.
pub fn is_windows_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim().to_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            let mut chars = n.chars();
            matches!(
                (chars.next(), chars.next()),
                (Some('1'..='9' | '¹' | '²' | '³'), None)
            )
        })
    };
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || numbered("COM")
        || numbered("LPT")
}

#[cfg(test)]
mod tests {
    use super::is_windows_device;

    #[test]
    fn device_names_are_found_in_any_case_with_any_extension() {
        for name in [
            "CON",
            "con",
            "Prn",
            "AUX",
            "nul",
            "NUL.log",
            "con.txt",
            "Aux .log",
            " nul",
            "COM1",
            "com9.log",
            "LPT1",
            "lpt9.x.y",
            "COM¹",
            "lpt²",
            "COM³.txt",
            "CONIN$",
            "conout$",
            "CONIN$.log",
        ] {
            assert!(is_windows_device(name), "missed {name:?}");
        }
    }

    #[test]
    fn ordinary_names_are_not_devices() {
        for name in [
            "console.log",
            "COM",
            "COM0",
            "COM10",
            "LPT0",
            "LPT10",
            "COMX",
            "nulls",
            "conin",
            "a.con",
            "",
            ".nul",
            "session",
            "ccon",
        ] {
            assert!(!is_windows_device(name), "flagged {name:?}");
        }
    }
}
