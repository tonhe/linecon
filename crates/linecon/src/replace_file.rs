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
    let real = fs::canonicalize(path)?;
    // Swapping a file in needs no right to write the old one, so ask for it here.
    drop(OpenOptions::new().write(true).open(&real)?);
    let permissions = fs::metadata(&real)?.permissions();
    let (tmp, file) = match new_file_beside(&real) {
        Ok(new) => new,
        // The folder takes no new files, but the file itself can be written.
        Err(e) if e.kind() == ErrorKind::PermissionDenied => return fs::write(&real, text),
        Err(e) => return Err(e),
    };
    let swapped = fill(file, text, permissions).and_then(|()| fs::rename(&tmp, &real));
    let Err(e) = swapped else { return Ok(()) };
    let _ = fs::remove_file(&tmp);
    // The swap was refused, as it is for a file another program has open on Windows. The text
    // did fit on the disk, so write it in place.
    if e.kind() == ErrorKind::PermissionDenied {
        return fs::write(&real, text);
    }
    Err(e)
}

fn fill(mut file: File, text: &str, permissions: fs::Permissions) -> io::Result<()> {
    file.write_all(text.as_bytes())?;
    file.set_permissions(permissions)?;
    file.sync_all()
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
