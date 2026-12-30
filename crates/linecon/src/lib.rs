//! linecon0: a portable SSH, Telnet and serial client for network engineers.
//!
//! With no arguments this opens the window; with arguments it is a command-line
//! client, which is handy on a jump box or in a script. The programs themselves are
//! `src/main.rs` and, for Windows shells, `src/bin/linecon-cli.rs`.

mod app;
#[cfg(not(test))]
mod bell_sound;
mod caps_lock;
mod cli;
mod click_times;
#[cfg(not(target_os = "macos"))]
mod cpu_paint;
#[cfg(not(target_os = "macos"))]
mod cpu_window;
mod device_names;
mod fonts;
mod highlight;
mod key_passphrases;
mod keys;
mod log_writer;
mod mcp;
mod native_menu;
mod notify;
mod openssh_keys;
mod pane;
mod replace_file;
mod serial_ports;
mod session_log;
mod sftp_pane;
#[cfg(all(test, unix))]
mod ssh_drop_tests;
mod style;
mod telnet_login;
mod terminal;
mod terminal_view;
#[cfg(all(test, unix))]
#[path = "../../linecon-engine/tests/common/pipe.rs"]
mod test_pipe;
#[cfg(all(test, unix))]
mod test_ssh_server;
#[cfg(all(test, unix))]
mod test_sshd;
#[cfg(test)]
mod test_wait;
mod themes;
#[cfg(test)]
mod ui_tests;
mod update;
#[cfg(feature = "update-test-feed")]
mod update_test;
#[cfg(any(not(target_os = "macos"), test))]
mod window_place;
#[cfg(windows)]
mod windows_cli;

use app::startup::{Opening, Startup, HEAD_START};

/// Which program this is. Windows has two: `linecon.exe`, a window program, so that
/// starting it from Explorer or the Start menu shows no console (#462), and
/// `linecon-cli.exe`, a console program, so that a shell waits for it and shows its
/// output. Elsewhere there is one program, and it behaves as the console one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Build {
    Window,
    Console,
}

static BUILD: std::sync::OnceLock<Build> = std::sync::OnceLock::new();

/// The program running now. Tests and anything before `run` count as the console one.
pub(crate) fn build() -> Build {
    BUILD.get().copied().unwrap_or(Build::Console)
}

/// Runs the program and exits with its exit code.
pub fn run(build: Build) -> ! {
    let _ = BUILD.set(build);
    // Older macOS passes a process serial number when launching from Finder.
    let args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with("-psn_"))
        .collect();
    #[cfg(feature = "update-test-feed")]
    if let Some(code) = run_update_test(&args) {
        std::process::exit(code);
    }
    if let ["--smoke-test", file] = args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        std::process::exit(run_window(Some(file.into()), None));
    }
    // `--open <name or link>` starts the window with that session already open.
    if let ["--open", what] = args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        hide_own_console();
        std::process::exit(run_window(None, Some(what.to_string())));
    }
    if !args.is_empty() {
        #[cfg(windows)]
        if build == Build::Window && !windows_cli::output_is_redirected() {
            windows_cli::point_to_console_program();
            std::process::exit(2);
        }
        std::process::exit(cli::run(args));
    }
    hide_own_console();
    std::process::exit(run_window(None, None));
}

/// Test builds only: `--test-update <report>` runs a real update without the window, and a
/// start with `LINECON_TEST_START_REPORT` set reports itself and stops before the window.
#[cfg(feature = "update-test-feed")]
fn run_update_test(args: &[String]) -> Option<i32> {
    if let ["--test-update", report] = args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        return Some(update_test::run_test_update(std::path::Path::new(report)));
    }
    let report = std::env::var_os("LINECON_TEST_START_REPORT")?;
    if !args.is_empty() || report.is_empty() {
        return None;
    }
    Some(update_test::start_report(std::path::Path::new(&report)))
}

/// OpenGL is the lighter of the two and the usual default. Windows starts with
/// Direct3D, because it has a software adapter for machines with no GPU, like cloud
/// desktops and CI, where OpenGL may be missing or too old to use.
fn renderers() -> [eframe::Renderer; 2] {
    use eframe::Renderer::{Glow, Wgpu};
    match std::env::var("LINECON_RENDERER").as_deref() {
        Ok("wgpu") => return [Wgpu, Wgpu],
        Ok("glow") => return [Glow, Glow],
        _ => {}
    }
    if cfg!(windows) {
        [Wgpu, Glow]
    } else {
        [Glow, Wgpu]
    }
}

/// Tells macOS not to merge windows into a system tab bar under the title bar. linecon has its
/// own tabs, and the system bar would show a second row with a doubled name.
#[cfg(target_os = "macos")]
fn opt_out_of_system_window_tabs() {
    use objc2::runtime::Bool;
    use objc2::{class, msg_send};
    #[link(name = "AppKit", kind = "framework")]
    extern "C" {}
    // SAFETY: a class method on NSWindow that takes one BOOL and returns nothing.
    unsafe {
        let _: () = msg_send![class!(NSWindow), setAllowsAutomaticWindowTabbing: Bool::NO];
    }
}

#[cfg(all(test, target_os = "macos"))]
mod system_tabs_tests {
    use objc2::runtime::Bool;
    use objc2::{class, msg_send};

    fn allowed() -> bool {
        #[link(name = "AppKit", kind = "framework")]
        extern "C" {}
        // SAFETY: a class method on NSWindow that takes nothing and returns a BOOL.
        let allowed: Bool = unsafe { msg_send![class!(NSWindow), allowsAutomaticWindowTabbing] };
        allowed.as_bool()
    }

    #[test]
    fn opting_out_turns_off_the_system_tab_bar() {
        // The system default is on; turn it on first so the test fails if the opt-out does nothing.
        // SAFETY: a class method on NSWindow that takes one BOOL and returns nothing.
        unsafe {
            let _: () = msg_send![class!(NSWindow), setAllowsAutomaticWindowTabbing: Bool::YES];
        }
        assert!(allowed());
        super::opt_out_of_system_window_tabs();
        assert!(
            !allowed(),
            "windows would still merge into a system tab bar"
        );
    }
}

fn viewport() -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title("linecon0")
        .with_app_id("linecon")
        .with_inner_size([1100.0, 700.0])
        .with_min_inner_size([420.0, 260.0])
        .with_icon(
            eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
                .expect("the bundled icon is a valid PNG"),
        )
}

/// Whether to paint with the processor. A GPU emulated in software costs far more than doing
/// it directly, so that is what a machine with nothing else gets. macOS always has a GPU.
#[cfg(not(target_os = "macos"))]
fn use_processor() -> bool {
    match std::env::var("LINECON_RENDERER").as_deref() {
        Ok("cpu") => return true,
        Ok("wgpu" | "glow") => return false,
        _ => {}
    }
    if !cfg!(windows) {
        return false;
    }
    let instance = eframe::wgpu::Instance::default();
    let adapters = pollster::block_on(instance.enumerate_adapters(eframe::wgpu::Backends::PRIMARY));
    !adapters
        .iter()
        .any(|a| a.get_info().device_type != eframe::wgpu::DeviceType::Cpu)
}

/// Gives the settings folder a moment to answer before the window opens. True when all of it
/// has. Until then the window must not read or write its place there, as that would hang it.
fn head_start(startup: &Startup, smoke: Option<&std::path::Path>) -> bool {
    // A smoke test proves that the real window draws, so it waits for the settings.
    if let Some(file) = smoke {
        smoke_progress(file, "reading the settings");
    }
    startup.wait(smoke.is_none().then_some(HEAD_START))
}

#[cfg(not(target_os = "macos"))]
fn run_with_processor(
    startup: &Startup,
    place_file: std::path::PathBuf,
    smoke: Option<&std::path::Path>,
    open: Option<&str>,
) -> Result<(), String> {
    update::clean_up_after_update();
    let hold = std::env::var("LINECON_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    // Drawn without a GPU there is one window only, so tabs cannot tear off.
    let answered = head_start(startup, smoke);
    let mut app = Opening::new(startup.clone());
    let open = open.map(str::to_string);
    app.when_ready(move |app| {
        app.set_multi_window(false);
        if let Some(what) = open {
            app.set_start_open(&what);
        }
    });
    cpu_window::run(
        app,
        viewport(),
        smoke.map(|file| cpu_window::Smoke {
            file: file.to_path_buf(),
            frames: hold,
        }),
        (answered && smoke.is_none()).then_some(place_file),
    )
}

fn run_window(smoke: Option<std::path::PathBuf>, open: Option<String>) -> i32 {
    let Some(location) = linecon_config::ConfigLocation::detect() else {
        refuse_to_start(linecon_config::NO_USER_FOLDER, smoke.as_deref());
        return 1;
    };
    let error_log = location.dir.join("linecon-error.log");
    install_panic_report(error_log.clone(), smoke.clone());
    if let Some(file) = &smoke {
        smoke_progress(file, "started, no window yet");
    }
    let place_file = location.dir.join("window.ron");
    #[cfg(not(target_os = "macos"))]
    let cpu_place_file = location.dir.join("window-cpu.json");
    let startup = Startup::begin(
        location,
        vec![
            place_file.clone(),
            #[cfg(not(target_os = "macos"))]
            cpu_place_file.clone(),
        ],
    );
    let mut failures = Vec::new();
    #[cfg(not(target_os = "macos"))]
    if use_processor() {
        match run_with_processor(
            &startup,
            cpu_place_file.clone(),
            smoke.as_deref(),
            open.as_deref(),
        ) {
            Ok(()) => return 0,
            Err(e) => failures.push(format!("processor: {e}")),
        }
    }
    for renderer in renderers() {
        let answered = head_start(&startup, smoke.as_deref());
        let options = eframe::NativeOptions {
            renderer,
            // Flat colors have no banding to hide, and it costs every pixel on every frame.
            dithering: false,
            // Each queued frame is a frame of delay between a key and its echo.
            wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
                surface: eframe::egui_wgpu::SurfaceConfig::LOW_LATENCY,
                ..Default::default()
            },
            viewport: viewport(),
            // Size and place come back as they were, moved onto a monitor that is still there.
            // Kept with the settings, so a portable copy remembers its own.
            persist_window: answered && smoke.is_none(),
            // With none given, eframe would pick a folder of its own.
            persistence_path: Some(if answered {
                place_file.clone()
            } else {
                std::path::PathBuf::new()
            }),
            ..Default::default()
        };
        let startup = startup.clone();
        let smoke = smoke.clone();
        let open = open.clone();
        #[cfg(target_os = "macos")]
        opt_out_of_system_window_tabs();
        let result = eframe::run_native(
            "linecon",
            options,
            Box::new(move |cc| {
                update::clean_up_after_update();
                if let Some(file) = &smoke {
                    smoke_progress(file, "window and graphics created, building the app");
                }
                let wake = cc.egui_ctx.clone();
                let mut app = Opening::new(startup);
                #[cfg(target_os = "macos")]
                click_times::watch(&cc.egui_ctx);
                let drawn_by = match &cc.wgpu_render_state {
                    Some(state) => {
                        let info = state.adapter.get_info();
                        format!(
                            "Drawn by {:?} on {} ({:?})",
                            info.backend, info.name, info.device_type
                        )
                    }
                    None => "Drawn by OpenGL".to_string(),
                };
                app.when_ready(move |app| {
                    native_menu::install(move || wake.request_repaint(), app.vault_uses_file());
                    if let Some(what) = &open {
                        app.set_start_open(what);
                    }
                    app.set_renderer_info(drawn_by);
                });
                Ok(match smoke {
                    Some(file) => {
                        smoke_progress(&file, "app built, 0 frames drawn");
                        Box::new(SmokeTest {
                            app,
                            file,
                            renderer,
                            frames: 0,
                        })
                    }
                    None => Box::new(app),
                })
            }),
        );
        match result {
            Ok(()) => return 0,
            Err(e) => failures.push(format!("{renderer:?}: {e}")),
        }
    }
    // Nothing else worked, and this asks for nothing but a window.
    #[cfg(not(target_os = "macos"))]
    if !failures.iter().any(|f| f.starts_with("processor")) {
        match run_with_processor(
            &startup,
            cpu_place_file.clone(),
            smoke.as_deref(),
            open.as_deref(),
        ) {
            Ok(()) => return 0,
            Err(e) => failures.push(format!("processor: {e}")),
        }
    }
    report_fatal(
        &format!(
            "linecon0 could not open its window, because this computer offered no usable graphics.\n\n{}",
            failures.join("\n")
        ),
        &error_log,
        smoke.as_deref(),
    );
    1
}

/// Where a smoke test had got to, in `<file>.progress`, overwritten as it goes. When the
/// window never finishes opening, this says whether it stopped before the window, before
/// the first frame, or part way through drawing.
fn smoke_progress(file: &std::path::Path, what: &str) {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let secs = START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f32();
    let mut name = file.as_os_str().to_owned();
    name.push(".progress");
    let _ = std::fs::write(name, format!("{what}, {secs:.1}s after start\n"));
}

/// The collection behavior of each of the app's windows that can be resized.
#[cfg(target_os = "macos")]
fn resizable_windows() -> Vec<usize> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    const RESIZABLE: usize = 1 << 3;
    let mut found = Vec::new();
    // SAFETY: called while drawing, so on the main thread. The application and its list of
    // windows outlive this function, and the index stays below the list's count.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let windows: *mut AnyObject = msg_send![app, windows];
        let count: usize = msg_send![windows, count];
        for i in 0..count {
            let window: *mut AnyObject = msg_send![windows, objectAtIndex: i];
            let style: usize = msg_send![window, styleMask];
            if style & RESIZABLE != 0 {
                found.push(msg_send![window, collectionBehavior]);
            }
        }
    }
    found
}

/// Every resizable window has to say that it can go full screen (#699, docs/DECISIONS.md).
#[cfg(any(test, target_os = "macos"))]
fn check_full_screen_setting(behaviors: &[usize]) -> Result<(), String> {
    const FULL_SCREEN_PRIMARY: usize = 1 << 7;
    if behaviors.is_empty() {
        return Err("found no resizable window to check".to_owned());
    }
    match behaviors.iter().find(|b| *b & FULL_SCREEN_PRIMARY == 0) {
        Some(b) => Err(format!(
            "a resizable window does not say it can go full screen (collection behavior {b:#x})"
        )),
        None => Ok(()),
    }
}

/// `--smoke-test <file>`: opens the real window, draws a few frames, says how it
/// went in the file and exits. CI uses this to prove the window opens at all.
struct SmokeTest {
    app: Opening,
    file: std::path::PathBuf,
    renderer: eframe::Renderer,
    frames: u32,
}

impl eframe::App for SmokeTest {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        eframe::App::ui(&mut self.app, ui, frame);
        self.frames += 1;
        if self.frames % 10 == 1 {
            smoke_progress(&self.file, &format!("{} frames drawn", self.frames));
        }
        ui.ctx().request_repaint();
        // Keep drawing if the window gets covered or minimized, which eframe
        // would otherwise take as a reason to stop drawing (#564).
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        let hold: u32 = std::env::var("LINECON_SMOKE_FRAMES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5);
        if self.frames == hold {
            #[cfg(target_os = "macos")]
            let result = check_full_screen_setting(&resizable_windows());
            #[cfg(not(target_os = "macos"))]
            let result: Result<(), String> = Ok(());
            let result = match result {
                Ok(()) => format!("window opened with {:?}\n", self.renderer),
                Err(why) => format!("FAILED: {why}\n"),
            };
            let _ = std::fs::write(&self.file, result);
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// While the window is covered or minimized, eframe calls only this, not
    /// `ui`. A smoke run counts frames drawn, so a hidden window would never reach
    /// its count (#564). Ask for frames anyway, and say why in the progress file
    /// in case they still don't come.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().visible()) != Some(false) {
            return;
        }
        smoke_progress(
            &self.file,
            &format!(
                "window hidden (covered or minimized) after {} frames drawn",
                self.frames
            ),
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        ctx.request_repaint();
    }
}

/// Says why the program will not start, without writing a log: there is nowhere for one.
fn refuse_to_start(message: &str, smoke: Option<&std::path::Path>) {
    eprintln!("{message}");
    if let Some(file) = smoke {
        let _ = std::fs::write(file, format!("FAILED: {message}\n"));
    }
    #[cfg(windows)]
    if smoke.is_none() {
        message_box(message);
    }
}

/// With no console, a failure nobody can see looks like nothing happening. So it
/// goes to a file, and on Windows to a message box as well.
fn report_fatal(message: &str, log: &std::path::Path, smoke: Option<&std::path::Path>) {
    eprintln!("{message}");
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(log, message);
    if let Some(file) = smoke {
        let _ = std::fs::write(file, format!("FAILED: {message}\n"));
    }
    #[cfg(windows)]
    if smoke.is_none() {
        message_box(&format!("{message}\n\nThis is saved in {}", log.display()));
    }
}

fn install_panic_report(log: std::path::PathBuf, smoke: Option<std::path::PathBuf>) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        report_fatal(
            &format!("linecon0 stopped unexpectedly.\n\n{info}"),
            &log,
            smoke.as_deref(),
        );
    }));
}

#[cfg(windows)]
fn message_box(text: &str) {
    extern "system" {
        fn MessageBoxW(
            window: *mut std::ffi::c_void,
            text: *const u16,
            title: *const u16,
            kind: u32,
        ) -> i32;
    }
    const MB_ICONERROR: u32 = 0x10;
    let wide = |s: &str| {
        s.encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let (text, title) = (wide(text), wide("linecon0"));
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_ICONERROR,
        )
    };
}

/// For `linecon-cli.exe`, the console program. Started from Explorer, Windows gives it a
/// console of its own, which the window does not want. On build 26100 and later the
/// manifest (`assets/linecon.exe.manifest`) stops Windows making that console at all.
/// Older Windows ignores the manifest setting, so this closes the console as soon as it
/// can: a console with only this process in it is that case. Started from a shell it
/// stays attached, so any errors are visible there. `linecon.exe` has no console, so
/// this does nothing there.
#[cfg(windows)]
fn hide_own_console() {
    extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
        fn FreeConsole() -> i32;
    }
    let mut list = [0u32; 4];
    unsafe {
        if GetConsoleProcessList(list.as_mut_ptr(), list.len() as u32) == 1 {
            FreeConsole();
        }
    }
}

#[cfg(not(windows))]
fn hide_own_console() {}

#[cfg(test)]
mod full_screen_setting_tests {
    use super::check_full_screen_setting;

    #[test]
    fn every_resizable_window_has_to_say_it_can_go_full_screen() {
        assert!(check_full_screen_setting(&[0x80]).is_ok());
        assert!(check_full_screen_setting(&[0x80, 0x180]).is_ok());
        assert!(check_full_screen_setting(&[0x80, 0]).is_err());
        assert!(check_full_screen_setting(&[]).is_err());
    }
}
