//! Reading the settings folder at startup, away from the thread that draws. A folder on a
//! network drive that has stopped answering would otherwise leave the program with no window
//! at all (#882).

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use egui::{RichText, Ui};
use linecon_config::{Config, ConfigLocation};
use linecon_engine::certs::{CertStore, CertsFile, MemoryCerts};
use linecon_engine::hostkeys::KnownHostsFile;

use super::remembered::{self, Remembered};
use super::{take_instance_lock, App, ConfigProblem, InstanceLock, Vault, LOCK_TRIES};
use crate::style::{self, Chrome};
use crate::themes::{self, Theme};

/// How long the settings get before the window opens without them. A drive that is only slow
/// would otherwise flash the waiting page and lose the window's place for that run.
pub const HEAD_START: Duration = Duration::from_secs(2);

/// Everything the app reads from its folder before it starts.
pub(super) struct Loaded {
    pub location: ConfigLocation,
    pub config: Config,
    pub config_error: Option<ConfigProblem>,
    /// `None` when another window holds the folder.
    pub instance_lock: Option<Option<InstanceLock>>,
    pub known_hosts: Option<Arc<KnownHostsFile>>,
    pub cert_store: Arc<dyn CertStore>,
    /// What to say about known hosts or certificates that could not be read.
    pub error: Option<String>,
    pub vault: Vault,
    pub themes: Vec<Theme>,
    pub remembered: Remembered,
}

impl Loaded {
    pub fn read(location: ConfigLocation) -> Self {
        let (config, config_error) = match linecon_config::load(&location.config_file()) {
            Ok(config) => (config, None),
            Err(e) => (Config::default(), Some(ConfigProblem::from_error(&e))),
        };
        let instance_lock = take_instance_lock(&location, LOCK_TRIES);
        crate::openssh_keys::set_cache_dir(location.config_file().with_file_name("converted-keys"));
        // Without this file a changed host key looks like a new one, so that gets said.
        let (known_hosts, known_hosts_error) = match KnownHostsFile::open(
            &location.known_hosts_file(),
        ) {
            Ok(store) => (Some(Arc::new(store)), None),
            Err(e) => (
                None,
                Some(format!(
                    "Could not read known hosts, so changed host keys cannot be detected and every host key will be asked about: {e}"
                )),
            ),
        };
        let (cert_store, cert_error): (Arc<dyn CertStore>, Option<String>) =
            match CertsFile::open(&location.known_certs_file()) {
                Ok(file) => (Arc::new(file), None),
                Err(e) => (
                    Arc::new(MemoryCerts::default()),
                    Some(format!(
                        "Could not read the trusted certificates, so every telnet over TLS certificate will be asked about: {e}"
                    )),
                ),
            };
        let vault = Vault::new(
            location.mode == linecon_config::Mode::Portable,
            location.secrets_file(),
        );
        let mut themes = themes::builtin();
        themes.extend(themes::load_dir(&location.themes_dir()));
        let remembered = remembered::load(&location);
        Self {
            location,
            config,
            config_error,
            instance_lock,
            known_hosts,
            cert_store,
            error: known_hosts_error.or(cert_error),
            vault,
            themes,
            remembered,
        }
    }
}

/// The settings being read. What was read is kept until an app takes it, so graphics that
/// fail to open a window leave it for the next kind that is tried.
#[derive(Clone)]
pub struct Startup(Arc<Shared>);

struct Shared {
    location: ConfigLocation,
    /// Where the window's place is kept. The window reads these itself, on its own thread,
    /// so they are read here first to see whether the drive answers.
    place_files: Vec<PathBuf>,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    reading: bool,
    /// An error is a crash while reading, passed on to whoever takes it.
    loaded: Option<std::thread::Result<Loaded>>,
    places_answered: bool,
    wake: Option<Box<dyn Fn() + Send>>,
}

impl Startup {
    /// Starts reading.
    pub fn begin(location: ConfigLocation, place_files: Vec<PathBuf>) -> Self {
        let startup = Self(Arc::new(Shared {
            location,
            place_files,
            state: Mutex::default(),
            changed: Condvar::new(),
        }));
        startup.read_again();
        startup
    }

    /// Reads the settings unless they are here or on their way. An app that took them and is
    /// gone may have changed them, so the next one reads them for itself.
    fn read_again(&self) {
        let mut state = self.0.lock();
        if state.reading || state.loaded.is_some() {
            return;
        }
        state.reading = true;
        drop(state);
        let shared = self.0.clone();
        let spawned = std::thread::Builder::new()
            .name("startup".into())
            .spawn(move || shared.read());
        if spawned.is_err() {
            self.0.read();
        }
    }

    /// Waits until everything in the folder has answered, for as long as `limit`, or without
    /// a limit. False when it has not.
    pub fn wait(&self, limit: Option<Duration>) -> bool {
        self.read_again();
        let until = limit.map(|limit| Instant::now() + limit);
        let mut state = self.0.lock();
        while state.loaded.is_none() || !state.places_answered {
            state = match until {
                None => self.0.changed.wait(state).unwrap(),
                Some(until) => {
                    let left = until.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return false;
                    }
                    self.0.changed.wait_timeout(state, left).unwrap().0
                }
            };
        }
        true
    }

    fn take(&self) -> Option<Loaded> {
        let loaded = self.0.lock().loaded.take()?;
        Some(loaded.unwrap_or_else(|crash| std::panic::resume_unwind(crash)))
    }

    /// Calls `wake` once the settings are here, at once if they are already.
    fn wake_with(&self, wake: impl Fn() + Send + 'static) {
        let mut state = self.0.lock();
        if state.loaded.is_some() {
            drop(state);
            wake();
        } else {
            state.wake = Some(Box::new(wake));
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn read(&self) {
        let location = self.location.clone();
        let loaded = std::panic::catch_unwind(move || Loaded::read(location));
        let mut state = self.lock();
        state.loaded = Some(loaded);
        state.reading = false;
        let wake = state.wake.take();
        drop(state);
        self.changed.notify_all();
        if let Some(wake) = wake {
            wake();
        }
        for file in &self.place_files {
            let _ = std::fs::read(file);
        }
        self.lock().places_answered = true;
        self.changed.notify_all();
    }
}

type Setup = Box<dyn FnOnce(&mut App)>;

/// What a window draws from its first frame: the app, or until the settings folder answers,
/// a page saying what it is waiting for. Nothing is saved or connected before then.
pub struct Opening(Stage);

enum Stage {
    Waiting {
        startup: Startup,
        /// What to do to the app once there is one.
        setup: Vec<Setup>,
        styled: bool,
    },
    Ready(Box<App>),
}

impl Opening {
    pub fn new(startup: Startup) -> Self {
        let mut opening = Self(Stage::Waiting {
            startup,
            setup: Vec::new(),
            styled: false,
        });
        opening.app();
        opening
    }

    /// Does `setup` to the app, now or as soon as there is one.
    pub fn when_ready(&mut self, setup: impl FnOnce(&mut App) + 'static) {
        match &mut self.0 {
            Stage::Ready(app) => setup(app),
            Stage::Waiting { setup: later, .. } => later.push(Box::new(setup)),
        }
    }

    /// The app, built here if the settings have come since the last call.
    fn app(&mut self) -> Option<&mut App> {
        if let Stage::Waiting { startup, setup, .. } = &mut self.0 {
            let mut app = Box::new(App::from_loaded(startup.take()?));
            for step in std::mem::take(setup) {
                step(&mut app);
            }
            self.0 = Stage::Ready(app);
        }
        match &mut self.0 {
            Stage::Ready(app) => Some(app),
            Stage::Waiting { .. } => None,
        }
    }

    /// For the window painted by the processor, which macOS never uses.
    #[cfg(any(test, not(target_os = "macos")))]
    pub fn show(&mut self, ui: &mut Ui) {
        match self.app() {
            Some(app) => app.show(ui),
            None => self.show_waiting(ui),
        }
    }

    /// Before the app is there, there is nothing to save or log, and the folder is not answering.
    pub fn finish_before_exit(&mut self) {
        if let Stage::Ready(app) = &mut self.0 {
            app.finish_before_exit();
        }
    }

    fn show_waiting(&mut self, ui: &mut Ui) {
        let Stage::Waiting {
            startup, styled, ..
        } = &mut self.0
        else {
            return;
        };
        // The chosen theme is in the settings, so this is the one a new install has.
        let theme = &themes::builtin()[0];
        if !std::mem::replace(styled, true) {
            style::install_fonts(ui.ctx(), None);
            style::apply(ui.ctx(), theme);
            let ctx = ui.ctx().clone();
            startup.wake_with(move || ctx.request_repaint());
        }
        let chrome = Chrome::from_theme(theme);
        ui.painter().rect_filled(ui.max_rect(), 0.0, chrome.sidebar);
        let folder = startup.0.location.dir.display().to_string();
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.35).max(8.0));
            ui.set_max_width((ui.available_width() - 48.0).min(560.0));
            ui.label(
                RichText::new("Waiting for the settings folder")
                    .size(18.0)
                    .color(chrome.text),
            );
            ui.add_space(8.0);
            ui.label(RichText::new(folder).color(chrome.text));
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "The drive it is on has not answered yet. Your sessions appear here as soon as it does.",
                )
                .color(chrome.muted),
            );
        });
    }
}

impl eframe::App for Opening {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(app) = self.app() {
            app.logic(ctx, frame);
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        match self.app() {
            Some(app) => eframe::App::ui(app, ui, frame),
            None => self.show_waiting(ui),
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.finish_before_exit();
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use linecon_config::Target;

    use crate::ui_tests::location;

    fn settings_with_a_session() -> String {
        let mut config = Config::default();
        let target = Target {
            host: "192.0.2.1".into(),
            ..Target::default()
        };
        config.add_session(None, "core-sw1", target).unwrap();
        let place = location().config_file();
        linecon_config::save(&place, &config).unwrap();
        std::fs::read_to_string(place).unwrap()
    }

    #[test]
    fn settings_that_answer_in_time_open_the_app_at_once() {
        let startup = Startup::begin(location(), vec![location().dir.join("window.ron")]);
        assert!(startup.wait(Some(Duration::from_secs(60))));
        let mut opening = Opening::new(startup);
        opening.when_ready(|app| app.set_renderer_info("Drawn by a test".into()));
        let Stage::Ready(app) = &opening.0 else {
            panic!("the settings are here and the app is not");
        };
        assert_eq!(app.renderer_info, "Drawn by a test");
    }

    /// Graphics that fail to open a window leave the settings for the next kind, and an app
    /// that was built and dropped leaves the folder free for the one after it.
    #[test]
    fn the_settings_are_kept_until_an_app_takes_them_and_read_again_after() {
        let place = location();
        let startup = Startup::begin(place.clone(), Vec::new());
        assert!(startup.wait(None));
        std::fs::create_dir_all(&place.dir).unwrap();
        std::fs::write(place.config_file(), settings_with_a_session()).unwrap();

        assert!(startup.wait(None), "still there for the second window");
        let first = startup.take().unwrap();
        assert!(
            first.config.nodes.is_empty(),
            "read again though nobody had taken it"
        );
        let first = App::from_loaded(first);
        assert!(!first.held_elsewhere);
        drop(first);

        assert!(startup.wait(None));
        let second = startup.take().unwrap();
        assert_eq!(second.config.nodes.len(), 1, "not read again");
        assert!(second.instance_lock.is_some(), "it found its own lock");
    }

    #[test]
    fn a_crash_while_reading_reaches_the_window() {
        let startup = Startup::begin(location(), Vec::new());
        assert!(startup.wait(None));
        startup.0.lock().loaded = Some(Err(Box::new("the reader crashed")));
        let crash = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Opening::new(startup);
        }));
        assert_eq!(
            crash.unwrap_err().downcast_ref::<&str>(),
            Some(&"the reader crashed")
        );
    }

    /// A drive that does not answer, stood in for by a named pipe with nobody at the other
    /// end. Opening it waits until `answer`, or gives up so that a test can fail.
    #[cfg(unix)]
    mod stuck {
        use super::*;
        use egui_kittest::kittest::Queryable as _;
        use egui_kittest::Harness;
        use std::path::Path;
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use std::sync::mpsc;

        fn window(opening: Opening) -> Harness<'static, Opening> {
            Harness::builder()
                .with_size(egui::vec2(1100.0, 700.0))
                .with_max_steps(8)
                .build_ui_state(|ui, opening: &mut Opening| opening.show(ui), opening)
        }

        fn step_until(
            h: &mut Harness<'static, Opening>,
            what: &str,
            mut done: impl FnMut(&Harness<'static, Opening>) -> bool,
        ) {
            let mut patience = crate::test_wait::Patience::new(Duration::from_secs(20));
            while !done(h) {
                assert!(patience.left(), "{what}");
                h.step();
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn ready(h: &Harness<'static, Opening>) -> bool {
            matches!(h.state().0, Stage::Ready(_))
        }

        /// More than a pipe holds. macOS can leave a reader waiting for good when the other end
        /// opens and closes before it has woken, so every answer is padded with this many blank
        /// lines: writing them all takes a reader that is through its open.
        const MORE_THAN_A_PIPE_HOLDS: usize = 256 * 1024;

        struct Drive {
            answer: mpsc::Sender<()>,
            gave_up: Arc<AtomicBool>,
        }

        impl Drive {
            fn new(file: &Path, contents: String) -> Self {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                let made = std::process::Command::new("mkfifo").arg(file).status();
                assert!(made.unwrap().success());
                let (answer, wait) = mpsc::channel::<()>();
                let gave_up = Arc::new(AtomicBool::new(false));
                let (file, late) = (file.to_path_buf(), gave_up.clone());
                let contents = contents + &"\n".repeat(MORE_THAN_A_PIPE_HOLDS);
                std::thread::spawn(move || {
                    if wait.recv_timeout(Duration::from_secs(10)).is_err() {
                        late.store(true, SeqCst);
                    }
                    // Readers after the first find an ordinary file.
                    use std::io::Write as _;
                    let mut pipe = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
                    let _ = std::fs::remove_file(&file);
                    let _ = std::fs::write(&file, &contents);
                    let _ = pipe.write_all(contents.as_bytes());
                });
                Self { answer, gave_up }
            }

            fn answer(&self) {
                self.answer.send(()).unwrap();
            }

            #[track_caller]
            fn nobody_waited(&self) {
                assert!(
                    !self.gave_up.load(SeqCst),
                    "the window waited for the drive"
                );
            }
        }

        /// Opens a window on `place`, whose `file` is stuck, sees the waiting page, lets the
        /// drive answer and gives back the window with the app in it.
        fn opens_while_stuck(
            place: ConfigLocation,
            file: &Path,
            contents: String,
        ) -> Harness<'static, Opening> {
            let drive = Drive::new(file, contents);
            let startup = Startup::begin(place.clone(), Vec::new());
            assert!(!startup.wait(Some(Duration::from_millis(50))));
            let mut opening = Opening::new(startup);
            opening.when_ready(|app| app.set_renderer_info("Drawn by a test".into()));
            let mut h = window(opening);
            h.run_steps(5);
            drive.nobody_waited();
            assert!(!ready(&h));
            h.get_by_label("Waiting for the settings folder");
            h.get_by_label(&place.dir.display().to_string());

            drive.answer();
            step_until(&mut h, "the app never opened", ready);
            h.run_steps(3);
            drive.nobody_waited();
            assert!(h
                .query_by_label("Waiting for the settings folder")
                .is_none());
            let Stage::Ready(app) = &h.state().0 else {
                unreachable!()
            };
            assert_eq!(app.renderer_info, "Drawn by a test");
            h
        }

        #[test]
        fn a_stuck_settings_file_does_not_hold_up_the_window() {
            let place = location();
            let file = place.config_file();
            let h = opens_while_stuck(place, &file, settings_with_a_session());
            assert!(h.query_all_by_label_contains("core-sw1").count() > 0);
        }

        #[test]
        fn a_stuck_known_hosts_file_does_not_hold_up_the_window() {
            let place = location();
            let file = place.known_hosts_file();
            let h = opens_while_stuck(place, &file, String::new());
            let Stage::Ready(app) = &h.state().0 else {
                unreachable!()
            };
            assert!(app.known_hosts.is_some());
        }

        #[test]
        fn a_stuck_theme_does_not_hold_up_the_window() {
            let place = location();
            let file = place.themes_dir().join("slow.toml");
            opens_while_stuck(place, &file, String::new());
        }

        #[test]
        fn a_stuck_place_file_is_not_left_to_the_window() {
            let place = location();
            let file = place.dir.join("window.ron");
            let drive = Drive::new(&file, String::new());
            let startup = Startup::begin(place, vec![file]);
            assert!(!startup.wait(Some(Duration::from_millis(300))));
            drive.nobody_waited();
            drive.answer();
            assert!(startup.wait(Some(Duration::from_secs(60))));
        }

        #[test]
        fn closing_the_window_while_waiting_writes_nothing() {
            let place = location();
            let drive = Drive::new(&place.config_file(), settings_with_a_session());
            let startup = Startup::begin(place.clone(), Vec::new());
            let mut h = window(Opening::new(startup));
            h.run_steps(3);
            h.state_mut().finish_before_exit();
            drop(h);
            drive.nobody_waited();
            let found: Vec<_> = std::fs::read_dir(&place.dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(found, ["config.toml"], "something was written");
            drive.answer();
        }
    }
}
