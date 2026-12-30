//! Keeping the window's size and place without holding up the window: they are in the settings
//! folder, which may be on a drive that has stopped answering.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

/// How long closing waits for the size and place to be written.
#[cfg(not(target_os = "macos"))]
pub(crate) const EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Writes the window's size and place. The receiver disconnects once the file is written.
pub(crate) fn save(file: PathBuf, text: Vec<u8>) -> mpsc::Receiver<()> {
    let (done, saved) = mpsc::channel();
    std::thread::spawn(move || {
        write(&file, &text);
        drop(done);
    });
    saved
}

fn write(file: &Path, text: &[u8]) {
    if let Some(dir) = file.parent() {
        let _ = linecon_engine::private_files::create_dir(dir);
    }
    let tmp = file.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(tmp, file);
    }
}

/// A named pipe stands in for a file on a drive that doesn't answer: writing to it waits until
/// something reads it.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use eframe::Storage;
    use std::time::Duration;

    fn stuck_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("linecon-place-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("window.ron")
    }

    fn make_pipe(file: &Path) {
        let made = std::process::Command::new("mkfifo").arg(file).status();
        assert!(made.unwrap().success());
    }

    /// What a save writes to the pipe. That is little enough for one write, so one read gets all
    /// of it. Waiting for the end of the file could take for ever on macOS, see `test_pipe`.
    fn read_pipe(file: &Path) -> String {
        use std::io::Read as _;
        let mut text = [0; 4096];
        let got = std::fs::File::open(file).unwrap().read(&mut text).unwrap();
        String::from_utf8(text[..got].to_vec()).unwrap()
    }

    /// Runs `step` on its own thread and says whether it came back while the drive was stuck.
    fn comes_back<T: Send + 'static>(
        within: Duration,
        step: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let (done, back) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(step());
        });
        back.recv_timeout(within).ok()
    }

    #[test]
    fn moving_the_window_again_does_not_wait_for_a_stuck_save() {
        let file = stuck_file("again");
        let mut storage = eframe::FileStorage::from_ron_filepath(&file);
        make_pipe(&file);
        storage.set_string("window", "first".into());
        storage.flush();
        let storage = comes_back(Duration::from_secs(5), move || {
            storage.set_string("window", "second".into());
            storage.flush();
            storage
        });
        let mut storage = storage.expect("the window waited for the drive");

        // The drive answers. The place that had to wait is written by the next save.
        assert!(read_pipe(&file).contains("first"));
        std::fs::remove_file(&file).unwrap();
        let mut patience = crate::test_wait::Patience::new(Duration::from_secs(10));
        while !std::fs::read_to_string(&file).is_ok_and(|text| text.contains("second")) {
            assert!(patience.left(), "the second place was never saved");
            storage.flush();
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(storage);
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn closing_the_window_gives_up_on_a_stuck_save() {
        let file = stuck_file("close");
        let mut storage = eframe::FileStorage::from_ron_filepath(&file);
        make_pipe(&file);
        storage.set_string("window", "first".into());
        storage.flush();
        comes_back(Duration::from_secs(15), move || drop(storage))
            .expect("closing waited for the drive");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn closing_the_window_saves_a_place_that_had_to_wait() {
        let file = stuck_file("last");
        let mut storage = eframe::FileStorage::from_ron_filepath(&file);
        make_pipe(&file);
        storage.set_string("window", "first".into());
        storage.flush();
        let storage = comes_back(Duration::from_secs(5), move || {
            storage.set_string("window", "second".into());
            storage.flush();
            storage
        });
        let storage = storage.expect("the window waited for the drive");
        assert!(read_pipe(&file).contains("first"));
        std::fs::remove_file(&file).unwrap();
        drop(storage);
        assert!(std::fs::read_to_string(&file).unwrap().contains("second"));
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn the_window_drawn_by_the_processor_does_not_wait_for_a_stuck_save() {
        let file = stuck_file("cpu");
        let tmp = file.with_extension("json.tmp");
        make_pipe(&tmp);
        let place = file.clone();
        let saved = comes_back(Duration::from_secs(5), move || {
            save(place, b"here".to_vec())
        })
        .expect("the window waited for the drive");
        assert_eq!(saved.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert_eq!(read_pipe(&tmp), "here");
        assert_eq!(
            saved.recv_timeout(Duration::from_secs(20)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert!(file.exists());
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }
}
