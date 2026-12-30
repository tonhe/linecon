//! Test builds only (`--features update-test-feed`): runs a real update without the window,
//! and reports a start, so a script can prove a real program replaces itself and starts again.
//! Release builds have none of this.

use crate::update;
use std::io::Write;
use std::path::Path;

/// `--test-update <report>`: checks, installs and restarts through the same calls the update
/// prompt makes, writing one line per step. Exits 0 once the restart was started, 1 after any
/// error or when nothing is offered, 2 when the report cannot be written.
pub fn run_test_update(report: &Path) -> i32 {
    // Asked first: once the update has moved this file aside, the system names the old copy.
    let exe = match update::program_path() {
        Ok(exe) => exe,
        Err(e) => return write_report(report, |out| writeln!(out, "started error {e}"), 1),
    };
    let mut lines = Vec::new();
    let code = run_steps(
        linecon_engine::VERSION,
        &exe,
        || {
            let key = update::trusted_key()?;
            update::check(&update::feed(), &key, linecon_engine::VERSION, &exe)
        },
        |offer| {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            update::install_watched(
                offer,
                &exe,
                &mut update::Watch {
                    cancel: &cancel,
                    progress: &mut |_| {},
                },
            )
        },
        || update::restart(&exe).map_err(|e| e.to_string()),
        &mut lines,
    );
    write_report(report, |out| out.write_all(&lines), code)
}

/// The steps of `--test-update`, each given as a function so the report and exit code can be
/// tested without a real update. Stops at the first step that does not succeed.
fn run_steps(
    version: &str,
    exe: &Path,
    check: impl FnOnce() -> Result<Option<update::Offer>, String>,
    install: impl FnOnce(&update::Offer) -> Result<(), String>,
    restart: impl FnOnce() -> Result<(), String>,
    out: &mut Vec<u8>,
) -> i32 {
    let mut line = |text: String| {
        out.extend_from_slice(one_line(&text).as_bytes());
        out.push(b'\n');
    };
    line(format!("started {version} {}", exe.display()));
    let offer = match check() {
        Ok(Some(offer)) => offer,
        Ok(None) => {
            line("check none".to_string());
            return 1;
        }
        Err(e) => {
            line(format!("check error {e}"));
            return 1;
        }
    };
    line(format!("check offered {}", offer.version));
    if let Err(e) = install(&offer) {
        line(format!("install error {e}"));
        return 1;
    }
    line("install ok".to_string());
    if let Err(e) = restart() {
        line(format!("restart error {e}"));
        return 1;
    }
    line("restart ok".to_string());
    0
}

/// Keeps a message to the one line the script reads it from.
fn one_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

/// Writes the report, returning `code`, or 2 if it could not be written.
fn write_report(
    report: &Path,
    fill: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
    code: i32,
) -> i32 {
    let written = std::fs::File::create(report).and_then(|mut file| {
        fill(&mut file)?;
        file.flush()
    });
    match written {
        Ok(()) => code,
        Err(e) => {
            eprintln!("could not write {}: {e}", report.display());
            2
        }
    }
}

/// With `LINECON_TEST_START_REPORT` set and no arguments: tidies up after an update as a normal
/// start does, waits for that to finish, then records which program started, and the caller
/// exits before any window opens.
pub fn start_report(report: &Path) -> i32 {
    let _ = update::clean_up_after_update().join();
    let exe = update::program_path().unwrap_or_default();
    // Only a Windows pair has a companion beside it.
    let companion = update::companion_path(&exe).filter(|other| other.exists());
    let text = start_lines(
        linecon_engine::VERSION,
        &exe,
        std::process::id(),
        old_left(&exe),
        companion.as_deref().map(old_left),
    );
    write_report(report, |out| out.write_all(text.as_bytes()), 0)
}

fn old_left(exe: &Path) -> bool {
    update::old_path(exe).exists()
}

fn start_lines(
    version: &str,
    exe: &Path,
    pid: u32,
    old_left: bool,
    companion_old_left: Option<bool>,
) -> String {
    let yes_no = |b: bool| if b { "yes" } else { "no" };
    format!(
        "version {version}\npath {}\npid {pid}\nold-left {}\ncompanion-old-left {}\n",
        exe.display(),
        yes_no(old_left),
        companion_old_left.map_or("none", yes_no),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn offer(version: &str) -> update::Offer {
        update::Offer {
            version: version.to_string(),
            asset: update::Asset::Tarball,
            url: "http://127.0.0.1:1/files/linecon-linux-x64.tar.gz".to_string(),
            sha256: "00".repeat(32),
            can_install: true,
            winget: false,
            page: String::new(),
            companion: None,
        }
    }

    fn steps(
        check: impl FnOnce() -> Result<Option<update::Offer>, String>,
        install: impl FnOnce(&update::Offer) -> Result<(), String>,
        restart: impl FnOnce() -> Result<(), String>,
    ) -> (i32, String) {
        let mut out = Vec::new();
        let exe = PathBuf::from("/install/linecon");
        let code = run_steps("0.0.1-alpha.1", &exe, check, install, restart, &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn a_whole_update_reports_every_step_and_exits_0() {
        let (code, report) = steps(
            || Ok(Some(offer("0.0.1-alpha.2"))),
            |offer| {
                assert_eq!(offer.version, "0.0.1-alpha.2");
                Ok(())
            },
            || Ok(()),
        );
        assert_eq!(code, 0);
        assert_eq!(
            report,
            "started 0.0.1-alpha.1 /install/linecon\n\
             check offered 0.0.1-alpha.2\n\
             install ok\n\
             restart ok\n"
        );
    }

    #[test]
    fn nothing_offered_is_a_failure_and_nothing_is_installed() {
        let (code, report) = steps(
            || Ok(None),
            |_| panic!("installed with nothing offered"),
            || panic!("restarted with nothing offered"),
        );
        assert_eq!(code, 1);
        assert_eq!(
            report,
            "started 0.0.1-alpha.1 /install/linecon\ncheck none\n"
        );
    }

    #[test]
    fn a_refused_check_stops_there() {
        let (code, report) = steps(
            || Err("the update signature is not valid".to_string()),
            |_| panic!("installed after a refusal"),
            || panic!("restarted after a refusal"),
        );
        assert_eq!(code, 1);
        assert!(report.ends_with("check error the update signature is not valid\n"));
        assert_eq!(report.lines().count(), 2);
    }

    #[test]
    fn a_failed_install_stops_before_the_restart() {
        let (code, report) = steps(
            || Ok(Some(offer("0.0.1-alpha.2"))),
            |_| Err("the download does not match\nits signed checksum".to_string()),
            || panic!("restarted after a failed install"),
        );
        assert_eq!(code, 1);
        assert!(report.ends_with(
            "check offered 0.0.1-alpha.2\n\
             install error the download does not match its signed checksum\n"
        ));
    }

    #[test]
    fn a_failed_restart_is_reported() {
        let (code, report) = steps(
            || Ok(Some(offer("0.0.1-alpha.2"))),
            |_| Ok(()),
            || Err("no such file".to_string()),
        );
        assert_eq!(code, 1);
        assert!(report.ends_with("install ok\nrestart error no such file\n"));
    }

    #[test]
    fn an_unwritable_report_exits_2() {
        let dir =
            std::env::temp_dir().join(format!("linecon-update-report-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let report = dir.join("missing").join("report.txt");
        assert_eq!(write_report(&report, |_| Ok(()), 0), 2);
        let report = dir.join("report.txt");
        assert_eq!(write_report(&report, |out| out.write_all(b"x\n"), 1), 1);
        assert_eq!(std::fs::read_to_string(&report).unwrap(), "x\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_start_report_names_the_version_path_and_leftovers() {
        let exe = PathBuf::from("/install/linecon");
        assert_eq!(
            start_lines("0.0.1-alpha.2", &exe, 42, false, None),
            "version 0.0.1-alpha.2\npath /install/linecon\npid 42\n\
             old-left no\ncompanion-old-left none\n"
        );
        let text = start_lines("0.0.1-alpha.2", &exe, 42, true, Some(false));
        assert!(text.contains("old-left yes\ncompanion-old-left no\n"));
        let text = start_lines("0.0.1-alpha.2", &exe, 42, false, Some(true));
        assert!(text.ends_with("companion-old-left yes\n"));
    }
}
