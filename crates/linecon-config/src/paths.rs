//! Portable or normal mode: where the config and known-hosts files live.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// A file with this name next to the binary selects portable mode.
pub const PORTABLE_MARKER: &str = "linecon.portable";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Portable,
    Normal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLocation {
    pub mode: Mode,
    pub dir: PathBuf,
}

/// The folder a user thinks of as "next to the program". Inside a macOS bundle
/// that is the folder holding the .app, since the bundle itself is signed and
/// must not be written to.
fn portable_root(exe_dir: &Path) -> PathBuf {
    if exe_dir.ends_with("Contents/MacOS") {
        if let Some(bundle) = exe_dir.parent().and_then(Path::parent) {
            if bundle.extension().is_some_and(|e| e == "app") {
                if let Some(folder) = bundle.parent() {
                    return folder.to_path_buf();
                }
            }
        }
    }
    exe_dir.to_path_buf()
}

/// Why a winget copy will not start when the user has no folder to keep files in.
pub const NO_USER_FOLDER: &str = "linecon0 could not find your user folder. This copy was \
    installed with winget, which replaces the program's folder on every upgrade, so your \
    sessions, passwords and logs cannot be kept there. Nothing was written.";

/// Whether the note in `name` has yet to be seen. A different note counts as unseen.
pub fn note_unseen(location: &ConfigLocation, name: &str, note: &str) -> bool {
    std::fs::read_to_string(location.dir.join(name)).map_or(true, |seen| seen != note)
}

/// Remembers that the note was seen. If that cannot be written it is shown again.
pub fn note_seen(location: &ConfigLocation, name: &str, note: &str) {
    let _ = std::fs::create_dir_all(&location.dir);
    let _ = std::fs::write(location.dir.join(name), note);
}

/// The package folder winget unpacks into is `WinGet/Packages/<id>_<source>`, for a user
/// and for the whole machine alike. An install sent somewhere else looks like any copy.
fn in_winget_packages(exe: &Path) -> bool {
    let names: Vec<String> = exe
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .map(str::to_ascii_lowercase)
        .collect();
    names
        .windows(3)
        .any(|w| w[0] == "winget" && w[1] == "packages" && w[2].starts_with("tonhe.linecon0_"))
}

/// Where this run was started, and where that leads when it is a link.
struct WingetCopy {
    started: PathBuf,
    program: PathBuf,
}

/// Decided once, so updates and settings can never disagree. `None` when this is not a
/// winget copy, or when there is no telling.
fn winget_install() -> Option<&'static WingetCopy> {
    static COPY: OnceLock<Option<WingetCopy>> = OnceLock::new();
    COPY.get_or_init(|| {
        if !cfg!(windows) {
            return None;
        }
        let started = std::env::current_exe().ok()?;
        let program = std::fs::canonicalize(&started).ok()?;
        // Windows resolves to a `\\?\` path, which is not how anyone knows the folder.
        let program = match program.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
            Some(plain) if plain.as_bytes().get(1) == Some(&b':') => PathBuf::from(plain),
            _ => program,
        };
        in_winget_packages(&program).then_some(WingetCopy { started, program })
    })
    .as_ref()
}

/// Whether winget installed this program, so winget is what upgrades it.
pub fn winget_copy() -> bool {
    winget_install().is_some()
}

/// What a winget copy has to say about portable files it is not using. `None` for any
/// other copy, and when there are none.
pub fn winget_note(location: &ConfigLocation) -> Option<String> {
    let copy = winget_install()?;
    let folders: Vec<&Path> = [&copy.started, &copy.program]
        .into_iter()
        .filter_map(|p| p.parent())
        .collect();
    unused_portable_files(&folders, &location.dir)
}

/// Names the markers and data folders in `folders`, which a winget copy leaves alone.
fn unused_portable_files(folders: &[&Path], used: &Path) -> Option<String> {
    let mut markers = false;
    let mut data: Vec<PathBuf> = Vec::new();
    for folder in folders {
        markers |= folder.join(PORTABLE_MARKER).exists();
        let dir = folder.join("linecon-data");
        // The link's folder and the program's can be one folder under two spellings.
        let same = |other: &PathBuf| matches!((other.canonicalize(), dir.canonicalize()), (Ok(a), Ok(b)) if a == b);
        if dir.exists() && !data.iter().any(same) {
            data.push(dir);
        }
    }
    if !markers && data.is_empty() {
        return None;
    }
    let mut note = String::new();
    if markers {
        note.push_str(&format!(
            "{PORTABLE_MARKER} is not used by a copy installed with winget, because an upgrade \
             replaces the program's folder. "
        ));
    }
    note.push_str(&format!(
        "Your sessions, passwords and logs are in {}.",
        used.display()
    ));
    for dir in data {
        note.push_str(&format!(
            " {} is not read. It has not been moved or changed, but a winget upgrade may \
             remove it, so copy out anything you want to keep.",
            dir.display()
        ));
    }
    Some(note)
}

impl ConfigLocation {
    /// Works out the location for this run of the program. `None` only for a winget copy
    /// with no user folder, which has nowhere to keep anything: say [`NO_USER_FOLDER`].
    pub fn detect() -> Option<Self> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let user_dir =
            directories::ProjectDirs::from("", "", "linecon").map(|d| d.config_dir().to_path_buf());
        Self::choose_install(exe_dir.as_deref(), user_dir, winget_copy())
    }

    /// A winget copy has no folder of its own to be portable in, marker or not.
    fn choose_install(
        exe_dir: Option<&Path>,
        user_dir: Option<PathBuf>,
        winget: bool,
    ) -> Option<Self> {
        if !winget {
            return Some(Self::choose(exe_dir, user_dir));
        }
        user_dir.map(|dir| Self {
            mode: Mode::Normal,
            dir,
        })
    }

    fn choose(exe_dir: Option<&Path>, user_dir: Option<PathBuf>) -> Self {
        let beside = exe_dir.map(portable_root);
        let exe_dir = beside.as_deref();
        if let Some(dir) = exe_dir {
            if dir.join(PORTABLE_MARKER).exists() {
                return Self {
                    mode: Mode::Portable,
                    dir: dir.join("linecon-data"),
                };
            }
        }
        match (user_dir, exe_dir) {
            (Some(dir), _) => Self {
                mode: Mode::Normal,
                dir,
            },
            // No home directory to speak of: stay next to the binary.
            (None, Some(dir)) => Self {
                mode: Mode::Portable,
                dir: dir.join("linecon-data"),
            },
            (None, None) => Self {
                mode: Mode::Portable,
                dir: PathBuf::from("linecon-data"),
            },
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.dir.join("config.toml")
    }

    pub fn known_certs_file(&self) -> PathBuf {
        self.dir.join("known_certs")
    }

    pub fn known_hosts_file(&self) -> PathBuf {
        self.dir.join("known_hosts")
    }

    pub fn secrets_file(&self) -> PathBuf {
        self.dir.join("secrets.bin")
    }

    /// Where a running window tells `linecon mcp` how to reach it.
    pub fn mcp_rendezvous_file(&self) -> PathBuf {
        self.dir.join("mcp.token")
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.dir.join("themes")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.dir.join("logs")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_selects_portable_and_everything_travels_with_it() {
        let dir = std::env::temp_dir().join(format!("linecon-paths-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(PORTABLE_MARKER), "").unwrap();
        let loc = ConfigLocation::choose(Some(&dir), Some(PathBuf::from("/home/x/.config")));
        assert_eq!(loc.mode, Mode::Portable);
        assert!(loc.known_hosts_file().starts_with(&dir));
        assert!(loc.known_certs_file().starts_with(&dir));
        assert_eq!(loc.known_certs_file().file_name().unwrap(), "known_certs");
        assert!(loc.config_file().starts_with(&dir));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn portable_data_sits_beside_a_macos_bundle() {
        let exe = Path::new("/Volumes/USB/linecon0.app/Contents/MacOS");
        assert_eq!(portable_root(exe), Path::new("/Volumes/USB"));
        // Only a real bundle gets this treatment.
        let plain = Path::new("/opt/Contents/MacOS");
        assert_eq!(portable_root(plain), plain);
        assert_eq!(portable_root(Path::new("/usr/bin")), Path::new("/usr/bin"));
    }

    #[test]
    fn a_winget_package_folder_is_told_apart_from_its_neighbours() {
        let under = |parts: &[&str]| parts.iter().collect::<PathBuf>();
        let package = "tonhe.linecon0_Microsoft.Winget.Source_8wekyb3d8bbwe";
        for exe in [
            under(&[
                "Users",
                "x",
                "AppData",
                "Local",
                "Microsoft",
                "WinGet",
                "Packages",
                package,
                "linecon.exe",
            ]),
            under(&[
                "Program Files",
                "WinGet",
                "Packages",
                package,
                "linecon-cli.exe",
            ]),
            under(&[
                "winget",
                "packages",
                "TONHE.LINECON0__DefaultSource",
                "linecon.exe",
            ]),
        ] {
            assert!(in_winget_packages(&exe), "{}", exe.display());
        }
        for exe in [
            under(&[
                "WinGet",
                "Packages",
                "tonhe.linecon01_source",
                "linecon.exe",
            ]),
            under(&[
                "WinGet",
                "Packages",
                "tonhe.linecon0-test_source",
                "linecon.exe",
            ]),
            under(&["WinGet", "Packages", "tonhe.linecon0", "linecon.exe"]),
            under(&["WinGet", "Links", "linecon.exe"]),
            under(&["My WinGet", "Packages", package, "linecon.exe"]),
            under(&["Tools", "Packages", package, "linecon.exe"]),
        ] {
            assert!(!in_winget_packages(&exe), "{}", exe.display());
        }
    }

    /// A fresh folder for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("linecon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_winget_copy_names_each_marker_and_data_folder_and_touches_neither() {
        let root = scratch("winget-note");
        let (link, package) = (root.join("Links"), root.join("package"));
        for folder in [&link, &package] {
            std::fs::create_dir_all(folder.join("linecon-data")).unwrap();
            std::fs::write(folder.join("linecon-data").join("config.toml"), "kept").unwrap();
        }
        let user = root.join("user");
        let folders = [link.as_path(), package.as_path()];
        for marked in folders {
            std::fs::write(marked.join(PORTABLE_MARKER), "").unwrap();
            let note = unused_portable_files(&folders, &user).unwrap();
            assert!(note.contains(PORTABLE_MARKER), "{note}");
            assert!(note.contains(&user.display().to_string()), "{note}");
            for folder in folders {
                let data = folder.join("linecon-data");
                assert!(note.contains(&data.display().to_string()), "{note}");
                let kept = std::fs::read_to_string(data.join("config.toml")).unwrap();
                assert_eq!(kept, "kept");
            }
            std::fs::remove_file(marked.join(PORTABLE_MARKER)).unwrap();
        }
        assert!(!user.exists(), "writing the note must not create anything");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_winget_copy_with_nothing_portable_beside_it_says_nothing() {
        let dir = scratch("winget-quiet");
        assert_eq!(
            unused_portable_files(&[&dir, &dir], &dir.join("user")),
            None
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_winget_copy_ignores_the_marker_and_any_other_copy_honours_it() {
        let dir = scratch("winget-marker");
        std::fs::write(dir.join(PORTABLE_MARKER), "").unwrap();
        let user = dir.join("user");
        let winget = ConfigLocation::choose_install(Some(&dir), Some(user.clone()), true);
        assert_eq!(
            winget,
            Some(ConfigLocation {
                mode: Mode::Normal,
                dir: user.clone()
            })
        );
        let other = ConfigLocation::choose_install(Some(&dir), Some(user), false).unwrap();
        assert_eq!(other.mode, Mode::Portable);
        assert_eq!(other.dir, dir.join("linecon-data"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_winget_copy_with_no_user_folder_has_nowhere_to_keep_files() {
        let dir = scratch("winget-homeless");
        for marker in [false, true] {
            if marker {
                std::fs::write(dir.join(PORTABLE_MARKER), "").unwrap();
            }
            assert_eq!(ConfigLocation::choose_install(Some(&dir), None, true), None);
        }
        // Any other copy stays beside itself, as before.
        let other = ConfigLocation::choose_install(Some(&dir), None, false).unwrap();
        assert_eq!(other.dir, dir.join("linecon-data"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_note_is_unseen_until_marked_and_again_when_it_changes() {
        let dir = scratch("winget-seen");
        let location = ConfigLocation {
            mode: Mode::Normal,
            dir: dir.join("not-made-yet"),
        };
        assert!(note_unseen(&location, "note", "one"));
        note_seen(&location, "note", "one");
        assert!(!note_unseen(&location, "note", "one"));
        assert!(note_unseen(&location, "note", "two"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_marker_uses_the_user_directory() {
        let dir = std::env::temp_dir().join(format!("linecon-paths2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let user = PathBuf::from("/home/x/.config/linecon");
        let loc = ConfigLocation::choose(Some(&dir), Some(user.clone()));
        assert_eq!(
            loc,
            ConfigLocation {
                mode: Mode::Normal,
                dir: user
            }
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
