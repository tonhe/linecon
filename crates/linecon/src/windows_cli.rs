//! `linecon.exe` is a window program, so a shell does not wait for it and it has no
//! console to read keys from. Command-line use belongs to `linecon-cli.exe` (#462).
//! When output is sent to a file or a pipe, as a script or the update check does, the
//! window program still runs the command, because nothing needs a console for that.

use std::ffi::c_void;
use std::io::Write;

extern "system" {
    fn GetStdHandle(which: u32) -> *mut c_void;
    fn GetFileType(handle: *mut c_void) -> u32;
    fn AttachConsole(process: u32) -> i32;
    fn FreeConsole() -> i32;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const FILE_TYPE_DISK: u32 = 1;
const FILE_TYPE_PIPE: u32 = 3;
const ATTACH_PARENT_PROCESS: u32 = u32::MAX;

/// True when standard output is a file or a pipe this program was handed.
pub(crate) fn output_is_redirected() -> bool {
    let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if handle.is_null() || handle as isize == -1 {
        return false;
    }
    matches!(
        unsafe { GetFileType(handle) },
        FILE_TYPE_DISK | FILE_TYPE_PIPE
    )
}

/// Says to use the console program: in the shell that started this one, or in a
/// message box when nothing did.
pub(crate) fn point_to_console_program() {
    let text = message();
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0 {
        if let Ok(mut console) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
            let _ = write!(console, "\r\n{text}\r\n");
        }
        unsafe { FreeConsole() };
    } else {
        super::message_box(&text);
    }
}

fn message() -> String {
    let cli = crate::update::program_path()
        .ok()
        .and_then(|exe| crate::update::companion_path(&exe))
        .and_then(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "linecon-cli.exe".to_string());
    format!(
        "This is the window program, which a shell does not wait for. \
         From a shell or a script, run {cli} with the same arguments. \
         It comes with every release, next to this one."
    )
}
