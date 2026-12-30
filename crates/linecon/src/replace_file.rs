//! Writing over a file the user chose without losing it when the write fails.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

/// Writes `text` to `path`. A file already there is replaced only once the new one is whole, so
/// a full disk leaves the old one as it was. A link is written through, and the file keeps its
/// permissions.
pub(crate) fn replace_file(path: &Path, text: &str) -> io::Result<()> {
    // Nothing to lose when the file is new, and a pipe or a device can only be written to.
    if !fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return fs::write(path, text);
    }
    // Some Windows drives (RAM disks, some mapped ones) can't say where a file really is.
    let Ok(real) = fs::canonicalize(path) else {
        return fs::write(path, text);
    };
    // Swapping a file in needs no right to write the old one, so ask for it here.
    drop(OpenOptions::new().write(true).open(&real)?);
    let permissions = fs::metadata(&real)?.permissions();
    let (tmp, mut file) = match new_file_beside(&real) {
        Ok(new) => new,
        Err(e) if meaning(&e) == Meaning::Failed => return Err(e),
        // The folder takes no new files, but the file itself can be written.
        Err(_) => return fs::write(&real, text),
    };
    if let Err(e) = fill(&mut file, text) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let same_permissions = file.set_permissions(permissions).is_ok();
    // Windows doesn't move a file that is still open.
    drop(file);
    if same_permissions {
        match fs::rename(&tmp, &real) {
            Ok(()) => return Ok(()),
            Err(e) if meaning(&e) == Meaning::Failed => {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
            Err(_) => {}
        }
    }
    // The drive doesn't do permissions or the swap, or another program has the file open on
    // Windows. The text did fit on the disk, so write it in place.
    let _ = fs::remove_file(&tmp);
    fs::write(&real, text)
}

/// Writes `text` and waits until the drive has it. A drive that can't be asked to is taken at
/// its word.
fn fill(file: &mut File, text: &str) -> io::Result<()> {
    file.write_all(text.as_bytes())?;
    match sync(file) {
        Err(e) if meaning(&e) == Meaning::NotSupported => Ok(()),
        done => done,
    }
}

#[cfg(not(target_os = "macos"))]
fn sync(file: &File) -> io::Result<()> {
    file.sync_all()
}

/// `sync_all` on macOS asks for a full flush, which network shares may not have. A plain fsync
/// still reports a share that turned out to be full.
#[cfg(target_os = "macos")]
fn sync(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    match file.sync_all() {
        Err(e) if meaning(&e) == Meaning::NotSupported => {
            // SAFETY: the descriptor is open for as long as `file` is borrowed.
            match unsafe { libc::fsync(file.as_raw_fd()) } {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        }
        done => done,
    }
}

/// What an error from one of the steps around the write says about the drive.
#[derive(Debug, PartialEq)]
enum Meaning {
    /// The drive doesn't have this step.
    NotSupported,
    /// It has the step, but not for this file or folder now.
    Refused,
    /// Something is wrong: the disk is full, a quota is reached, the drive is failing.
    Failed,
}

fn meaning(e: &io::Error) -> Meaning {
    // Codes the standard library has no kind for.
    #[cfg(windows)]
    const NOT_SUPPORTED: &[i32] = &[1, 50]; // ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED
    #[cfg(target_os = "macos")]
    const NOT_SUPPORTED: &[i32] = &[25, 45]; // ENOTTY, ENOTSUP
    #[cfg(not(any(windows, target_os = "macos")))]
    const NOT_SUPPORTED: &[i32] = &[25]; // ENOTTY
    #[cfg(windows)]
    const REFUSED: &[i32] = &[32]; // ERROR_SHARING_VIOLATION
    #[cfg(not(windows))]
    const REFUSED: &[i32] = &[];

    let is = |codes: &[i32]| e.raw_os_error().is_some_and(|code| codes.contains(&code));
    match e.kind() {
        ErrorKind::Unsupported | ErrorKind::InvalidInput => Meaning::NotSupported,
        ErrorKind::PermissionDenied => Meaning::Refused,
        _ if is(NOT_SUPPORTED) => Meaning::NotSupported,
        _ if is(REFUSED) => Meaning::Refused,
        _ => Meaning::Failed,
    }
}

/// A new file in the same folder, under a name nothing has. Only its owner can read it until it
/// gets the old file's permissions.
fn new_file_beside(path: &Path) -> io::Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut n = 0;
    loop {
        let tmp = path.with_file_name(format!(".linecon-{}-{n}.tmp", std::process::id()));
        match options.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && n < 1000 => n += 1,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("linecon-replace-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn it_writes_a_new_file_and_replaces_an_old_one() {
        let dir = folder("plain");
        let file = dir.join("a.toml");
        replace_file(&file, "a much longer first text").unwrap();
        replace_file(&file, "second").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "second");
        assert_eq!(names(&dir), ["a.toml"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn it_never_takes_a_name_that_exists() {
        let dir = folder("taken");
        let file = dir.join("a.toml");
        fs::write(&file, "old").unwrap();
        let taken = format!(".linecon-{}-0.tmp", std::process::id());
        fs::write(dir.join(&taken), "someone else's").unwrap();
        replace_file(&file, "new").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(dir.join(&taken)).unwrap(),
            "someone else's"
        );
        assert_eq!(names(&dir), [taken.as_str(), "a.toml"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_drive_without_a_step_is_told_from_one_that_fails() {
        use Meaning::*;
        for (kind, expected) in [
            (ErrorKind::Unsupported, NotSupported),
            (ErrorKind::InvalidInput, NotSupported),
            (ErrorKind::PermissionDenied, Refused),
            (ErrorKind::StorageFull, Failed),
            (ErrorKind::QuotaExceeded, Failed),
            (ErrorKind::ReadOnlyFilesystem, Failed),
            (ErrorKind::TimedOut, Failed),
            (ErrorKind::Other, Failed),
        ] {
            assert_eq!(meaning(&io::Error::from(kind)), expected, "{kind:?}");
        }
        #[cfg(windows)]
        // Invalid function, not supported, invalid parameter, access denied, open in another
        // program, disk full, quota, I/O error, network name gone.
        let codes = [
            (1, NotSupported),
            (50, NotSupported),
            (87, NotSupported),
            (5, Refused),
            (32, Refused),
            (112, Failed),
            (1295, Failed),
            (1117, Failed),
            (64, Failed),
        ];
        #[cfg(unix)]
        let codes = [
            (libc::ENOTTY, NotSupported),
            (libc::ENOTSUP, NotSupported),
            (libc::EOPNOTSUPP, NotSupported),
            (libc::ENOSYS, NotSupported),
            (libc::EINVAL, NotSupported),
            (libc::EACCES, Refused),
            (libc::EPERM, Refused),
            (libc::ENOSPC, Failed),
            (libc::EDQUOT, Failed),
            (libc::EIO, Failed),
        ];
        for (code, expected) in codes {
            let e = io::Error::from_raw_os_error(code);
            assert_eq!(meaning(&e), expected, "{e}");
        }
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::os::unix::fs::{symlink, PermissionsExt};

        fn set_mode(path: &Path, mode: u32) {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }

        /// Root may write anywhere, so the tests about a refusal say nothing there.
        fn is_root() -> bool {
            // SAFETY: geteuid takes nothing and cannot fail.
            unsafe { libc::geteuid() == 0 }
        }

        #[test]
        fn a_link_is_written_through_and_permissions_stay() {
            let dir = folder("link");
            fs::create_dir(dir.join("real")).unwrap();
            let real = dir.join("real/a.toml");
            let link = dir.join("link.toml");
            fs::write(&real, "old").unwrap();
            set_mode(&real, 0o640);
            symlink("real/a.toml", &link).unwrap();
            replace_file(&link, "new").unwrap();
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(fs::read_to_string(&real).unwrap(), "new");
            let mode = fs::metadata(&real).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o640);
            fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn a_link_to_nothing_yet_makes_the_file_it_names() {
            let dir = folder("dangling");
            symlink("a.toml", dir.join("link.toml")).unwrap();
            replace_file(&dir.join("link.toml"), "new").unwrap();
            assert_eq!(fs::read_to_string(dir.join("a.toml")).unwrap(), "new");
            fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn a_folder_that_takes_no_new_file_still_gets_the_export() {
            if is_root() {
                return;
            }
            let dir = folder("closed");
            let file = dir.join("a.toml");
            fs::write(&file, "old").unwrap();
            set_mode(&dir, 0o500);
            let written = replace_file(&file, "new");
            set_mode(&dir, 0o700);
            written.unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), "new");
            fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn a_read_only_file_is_refused_and_kept() {
            if is_root() {
                return;
            }
            let dir = folder("readonly");
            let file = dir.join("a.toml");
            fs::write(&file, "old").unwrap();
            set_mode(&file, 0o440);
            let e = replace_file(&file, "new").unwrap_err();
            assert_eq!(e.kind(), ErrorKind::PermissionDenied);
            assert_eq!(fs::read_to_string(&file).unwrap(), "old");
            assert_eq!(names(&dir), ["a.toml"]);
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
