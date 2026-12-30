//! Pasting on Wayland when the program that owns the clipboard has hung. The window's own thread
//! asks for the clipboard, so a paste that waits for ever freezes every session. These tests run
//! the clipboard code the window uses against a small compositor of their own.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use egui_winit::clipboard::Clipboard;
use wayland_client::protocol::{
    wl_compositor as client_compositor, wl_registry, wl_surface as client_surface,
};
use wayland_protocols::wp::primary_selection::zv1::server::{
    zwp_primary_selection_device_manager_v1::{self as primary_manager},
    zwp_primary_selection_device_v1::{self as primary_device},
    zwp_primary_selection_offer_v1::{self as primary_offer},
    zwp_primary_selection_source_v1::{self as primary_source},
};
use wayland_protocols_wlr::data_control::v1::server::{
    zwlr_data_control_device_v1::{self as control_device},
    zwlr_data_control_manager_v1::{self as control_manager},
    zwlr_data_control_offer_v1::{self as control_offer},
    zwlr_data_control_source_v1::{self as control_source},
};
use wayland_server::protocol::{
    wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_keyboard, wl_region, wl_seat, wl_surface,
};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource,
};
use winit::raw_window_handle::{RawDisplayHandle, WaylandDisplayHandle};

const TEXT: &str = "text/plain;charset=utf-8";
const PNG: &str = "image/png";

/// Longer than a paste may take, and short enough to report a paste that never ends.
const STUCK: Duration = Duration::from_secs(15);

/// The program that owns the clipboard. With no answer it has hung: it keeps every pipe it was
/// asked to write to and writes nothing.
#[derive(Default)]
struct Owner {
    answer: Option<Vec<u8>>,
    /// Which of the ways to paste each pipe came by, and the pipe.
    unanswered: Vec<(&'static str, File)>,
}

/// The ways to paste: the clipboard and the middle click selection as a window with the keyboard
/// gets them, and the clipboard as a clipboard manager does.
const CLIPBOARD: &str = "clipboard";
const MIDDLE_CLICK: &str = "middle click";
const MANAGER: &str = "clipboard manager";

struct Compositor {
    mime: &'static str,
    owner: Arc<Mutex<Owner>>,
    /// Each client's surface, which its keyboard focus goes to.
    surfaces: HashMap<wayland_server::backend::ClientId, wl_surface::WlSurface>,
}

impl Compositor {
    fn asked(&self, by: &'static str, pipe: OwnedFd) {
        let mut owner = self.owner.lock().unwrap();
        let mut pipe = File::from(pipe);
        match &owner.answer {
            Some(answer) => pipe.write_all(answer).unwrap(),
            None => owner.unanswered.push((by, pipe)),
        }
    }
}

struct NoData;
impl wayland_server::backend::ClientData for NoData {}

/// Globals with nothing to say when a client binds them.
macro_rules! quiet_globals {
    ($($global:ty),*) => {$(
        impl GlobalDispatch<$global, ()> for Compositor {
            fn bind(
                _: &mut Self,
                _: &DisplayHandle,
                _: &Client,
                resource: New<$global>,
                _: &(),
                init: &mut DataInit<'_, Self>,
            ) {
                init.init(resource, ());
            }
        }
    )*};
}
quiet_globals!(
    wl_compositor::WlCompositor,
    wl_data_device_manager::WlDataDeviceManager,
    primary_manager::ZwpPrimarySelectionDeviceManagerV1,
    control_manager::ZwlrDataControlManagerV1
);

impl GlobalDispatch<wl_seat::WlSeat, ()> for Compositor {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<wl_seat::WlSeat>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let seat = init.init(resource, ());
        seat.capabilities(wl_seat::Capability::Keyboard);
        if seat.version() >= 2 {
            seat.name("seat0".into());
        }
    }
}

/// `requests!(Type, |state, client, resource, request, handle, init| body)`
macro_rules! requests {
    ($object:ty, |$state:ident, $client:ident, $resource:ident, $request:ident, $handle:ident, $init:ident| $body:expr) => {
        impl Dispatch<$object, ()> for Compositor {
            #[allow(unused_variables)]
            fn request(
                $state: &mut Self,
                $client: &Client,
                $resource: &$object,
                $request: <$object as Resource>::Request,
                _: &(),
                $handle: &DisplayHandle,
                $init: &mut DataInit<'_, Self>,
            ) {
                $body
            }
        }
    };
}

requests!(
    wl_compositor::WlCompositor,
    |state, client, resource, request, handle, init| match request {
        wl_compositor::Request::CreateSurface { id } => {
            let surface = init.init(id, ());
            state.surfaces.insert(client.id(), surface);
        }
        wl_compositor::Request::CreateRegion { id } => {
            init.init(id, ());
        }
        _ => {}
    }
);
requests!(
    wl_surface::WlSurface,
    |state, client, resource, request, handle, init| ()
);
requests!(wl_region::WlRegion, |state,
                                client,
                                resource,
                                request,
                                handle,
                                init| (
));
requests!(
    wl_keyboard::WlKeyboard,
    |state, client, resource, request, handle, init| ()
);
requests!(wl_seat::WlSeat, |state,
                            client,
                            resource,
                            request,
                            handle,
                            init| {
    if let wl_seat::Request::GetKeyboard { id } = request {
        let keyboard = init.init(id, ());
        if let Some(surface) = state.surfaces.get(&client.id()) {
            keyboard.enter(1, surface, Vec::new());
            keyboard.modifiers(2, 0, 0, 0, 0);
        }
    }
});

requests!(
    wl_data_device_manager::WlDataDeviceManager,
    |state, client, resource, request, handle, init| match request {
        wl_data_device_manager::Request::CreateDataSource { id } => {
            init.init(id, ());
        }
        wl_data_device_manager::Request::GetDataDevice { id, .. } => {
            let device = init.init(id, ());
            let offer = client
                .create_resource::<wl_data_offer::WlDataOffer, (), Self>(
                    handle,
                    device.version(),
                    (),
                )
                .unwrap();
            device.data_offer(&offer);
            offer.offer(state.mime.into());
            device.selection(Some(&offer));
        }
        _ => {}
    }
);
requests!(
    wl_data_source::WlDataSource,
    |state, client, resource, request, handle, init| ()
);
requests!(
    wl_data_device::WlDataDevice,
    |state, client, resource, request, handle, init| ()
);
requests!(
    wl_data_offer::WlDataOffer,
    |state, client, resource, request, handle, init| {
        if let wl_data_offer::Request::Receive { fd, .. } = request {
            state.asked(CLIPBOARD, fd);
        }
    }
);

requests!(
    primary_manager::ZwpPrimarySelectionDeviceManagerV1,
    |state, client, resource, request, handle, init| match request {
        primary_manager::Request::CreateSource { id } => {
            init.init(id, ());
        }
        primary_manager::Request::GetDevice { id, .. } => {
            let device = init.init(id, ());
            let offer = client
                .create_resource::<primary_offer::ZwpPrimarySelectionOfferV1, (), Self>(
                    handle,
                    device.version(),
                    (),
                )
                .unwrap();
            device.data_offer(&offer);
            offer.offer(state.mime.into());
            device.selection(Some(&offer));
        }
        _ => {}
    }
);
requests!(
    primary_source::ZwpPrimarySelectionSourceV1,
    |state, client, resource, request, handle, init| ()
);
requests!(
    primary_device::ZwpPrimarySelectionDeviceV1,
    |state, client, resource, request, handle, init| ()
);
requests!(
    primary_offer::ZwpPrimarySelectionOfferV1,
    |state, client, resource, request, handle, init| {
        if let primary_offer::Request::Receive { fd, .. } = request {
            state.asked(MIDDLE_CLICK, fd);
        }
    }
);

requests!(
    control_manager::ZwlrDataControlManagerV1,
    |state, client, resource, request, handle, init| match request {
        control_manager::Request::CreateDataSource { id } => {
            init.init(id, ());
        }
        control_manager::Request::GetDataDevice { id, .. } => {
            let device = init.init(id, ());
            let offer = client
                .create_resource::<control_offer::ZwlrDataControlOfferV1, (), Self>(
                    handle,
                    device.version(),
                    (),
                )
                .unwrap();
            device.data_offer(&offer);
            offer.offer(state.mime.into());
            device.selection(Some(&offer));
            if device.version() >= 2 {
                device.primary_selection(None);
            }
        }
        _ => {}
    }
);
requests!(
    control_source::ZwlrDataControlSourceV1,
    |state, client, resource, request, handle, init| ()
);
requests!(
    control_device::ZwlrDataControlDeviceV1,
    |state, client, resource, request, handle, init| ()
);
requests!(
    control_offer::ZwlrDataControlOfferV1,
    |state, client, resource, request, handle, init| {
        if let control_offer::Request::Receive { fd, .. } = request {
            state.asked(MANAGER, fd);
        }
    }
);

/// The window's side of the connection: it only needs a surface to have the keyboard on.
struct Window;
impl wayland_client::Dispatch<wl_registry::WlRegistry, wayland_client::globals::GlobalListContents>
    for Window
{
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &wayland_client::globals::GlobalListContents,
        _: &wayland_client::Connection,
        _: &wayland_client::QueueHandle<Self>,
    ) {
    }
}
wayland_client::delegate_noop!(Window: ignore client_compositor::WlCompositor);
wayland_client::delegate_noop!(Window: ignore client_surface::WlSurface);

type Ask = Box<dyn FnOnce(&mut Clipboard) + Send>;

struct Desktop {
    owner: Arc<Mutex<Owner>>,
    /// Questions for the thread that has the clipboard, the way the window's thread has it.
    window: Option<mpsc::Sender<Ask>>,
    window_thread: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    compositor: Option<JoinHandle<()>>,
    folder: std::path::PathBuf,
    /// The clipboard code finds the compositor through the environment, so one test at a time.
    _one_at_a_time: MutexGuard<'static, ()>,
}

impl Desktop {
    /// A desktop whose clipboard holds something of type `mime`, owned by a program that has hung.
    fn new(mime: &'static str) -> Self {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let one_at_a_time = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());

        let folder = std::env::temp_dir().join(format!("linecon-paste-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let socket_path = folder.join("wayland-test");
        let socket = ListeningSocket::bind_absolute(socket_path.clone()).unwrap();
        std::env::set_var("WAYLAND_DISPLAY", &socket_path);
        std::env::set_var("XDG_RUNTIME_DIR", &folder);

        let owner = Arc::new(Mutex::new(Owner::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let mut state = Compositor {
            mime,
            owner: owner.clone(),
            surfaces: HashMap::new(),
        };
        let stopping = stop.clone();
        let compositor = std::thread::spawn(move || {
            let mut display: Display<Compositor> = Display::new().unwrap();
            let mut handle = display.handle();
            handle.create_global::<Compositor, wl_compositor::WlCompositor, ()>(4, ());
            handle.create_global::<Compositor, wl_seat::WlSeat, ()>(5, ());
            handle.create_global::<Compositor, wl_data_device_manager::WlDataDeviceManager, ()>(
                3,
                (),
            );
            handle.create_global::<
                Compositor,
                primary_manager::ZwpPrimarySelectionDeviceManagerV1,
                (),
            >(1, ());
            handle
                .create_global::<Compositor, control_manager::ZwlrDataControlManagerV1, ()>(2, ());
            while !stopping.load(Ordering::SeqCst) {
                if let Some(stream) = socket.accept().unwrap() {
                    handle.insert_client(stream, Arc::new(NoData)).unwrap();
                }
                display.dispatch_clients(&mut state).unwrap();
                display.flush_clients().unwrap();
                std::thread::sleep(Duration::from_millis(2));
            }
        });

        let (window, questions) = mpsc::channel::<Ask>();
        let window_thread = std::thread::spawn(move || {
            let connection = wayland_client::Connection::connect_to_env().unwrap();
            let (globals, mut queue) =
                wayland_client::globals::registry_queue_init::<Window>(&connection).unwrap();
            let compositor: client_compositor::WlCompositor =
                globals.bind(&queue.handle(), 1..=4, ()).unwrap();
            let _surface = compositor.create_surface(&queue.handle(), ());
            queue.roundtrip(&mut Window).unwrap();

            let pointer = connection.backend().display_ptr().cast();
            let display = WaylandDisplayHandle::new(std::ptr::NonNull::new(pointer).unwrap());
            // SAFETY: the clipboard is dropped below, before the connection.
            let mut clipboard = unsafe { Clipboard::new(Some(RawDisplayHandle::Wayland(display))) };
            while let Ok(ask) = questions.recv() {
                ask(&mut clipboard);
            }
            drop(clipboard);
            drop(connection);
        });

        Self {
            owner,
            window: Some(window),
            window_thread: Some(window_thread),
            stop,
            compositor: Some(compositor),
            folder,
            _one_at_a_time: one_at_a_time,
        }
    }

    /// A desktop with text on the clipboard, whose owner hangs once the window can paste from it.
    /// The clipboard's own thread refuses a paste until it has the keyboard focus and both offers.
    /// The middle click offer is the last of those to come.
    fn with_text() -> Self {
        let desktop = Self::new(TEXT);
        desktop.owner.lock().unwrap().answer = Some(b"ready".to_vec());
        let started = Instant::now();
        while desktop.ask(Clipboard::get_primary_text).as_deref() != Some("ready") {
            assert!(started.elapsed() < STUCK, "the clipboard never got ready");
            std::thread::sleep(Duration::from_millis(5));
        }
        desktop.owner.lock().unwrap().answer = None;
        desktop
    }

    /// Asks the clipboard on the window's thread, and fails if that thread doesn't come back.
    fn ask<T: Send + 'static>(
        &self,
        question: impl FnOnce(&mut Clipboard) -> T + Send + 'static,
    ) -> T {
        let (answer, answered) = mpsc::channel();
        let ask: Ask = Box::new(move |clipboard| {
            let _ = answer.send(question(clipboard));
        });
        self.window.as_ref().unwrap().send(ask).unwrap();
        answered
            .recv_timeout(STUCK)
            .expect("the window's thread is still waiting for the program that owns the clipboard")
    }

    fn asked_and_unanswered(&self) -> Vec<&'static str> {
        let owner = self.owner.lock().unwrap();
        owner.unanswered.iter().map(|(by, _)| *by).collect()
    }

    /// The hung program carries on: it answers everything it was asked with `late`, and from
    /// now on answers at once with `now`.
    fn carry_on(&self, late: &[u8], now: &[u8]) {
        let mut owner = self.owner.lock().unwrap();
        for (_, mut pipe) in owner.unanswered.drain(..) {
            // Nobody may be reading any more.
            let _ = pipe.write_all(late);
        }
        owner.answer = Some(now.to_vec());
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // Lets a paste that is still waiting finish, so the threads can end.
        self.owner.lock().unwrap().unanswered.clear();
        self.window = None;
        let window = self.window_thread.take().unwrap().join();
        self.stop.store(true, Ordering::SeqCst);
        let compositor = self.compositor.take().unwrap().join();
        let _ = std::fs::remove_dir_all(&self.folder);
        if !std::thread::panicking() {
            window.unwrap();
            compositor.unwrap();
        }
    }
}

/// Nothing to paste: `Some("")` and `None` both paste nothing.
fn nothing(text: Option<String>) -> bool {
    text.unwrap_or_default().is_empty()
}

#[test]
fn a_paste_gives_up_on_a_hung_clipboard_owner_and_never_uses_its_late_answer() {
    let desktop = Desktop::with_text();
    let pasted = desktop.ask(Clipboard::get);
    assert_eq!(
        desktop.asked_and_unanswered(),
        [CLIPBOARD],
        "the paste asked the owner once"
    );
    assert!(nothing(pasted));

    desktop.carry_on(b"late", b"now");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(desktop.ask(Clipboard::get).as_deref(), Some("now"));
}

#[test]
fn a_middle_click_paste_gives_up_on_a_hung_owner_and_never_uses_its_late_answer() {
    let desktop = Desktop::with_text();
    let pasted = desktop.ask(Clipboard::get_primary_text);
    assert_eq!(
        desktop.asked_and_unanswered(),
        [MIDDLE_CLICK],
        "the paste asked the owner once"
    );
    assert!(nothing(pasted));

    desktop.carry_on(b"late", b"now");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        desktop.ask(Clipboard::get_primary_text).as_deref(),
        Some("now")
    );
}

#[test]
fn pasting_a_picture_gives_up_on_a_hung_clipboard_owner() {
    let desktop = Desktop::new(PNG);
    // The window asks for text first, and for a picture when there is none.
    assert_eq!(desktop.ask(Clipboard::get), None);
    let pasted = desktop.ask(Clipboard::get_image);
    assert_eq!(
        desktop.asked_and_unanswered(),
        [MANAGER],
        "the paste asked the owner once"
    );
    assert!(pasted.is_none());

    desktop.carry_on(b"", ONE_PIXEL);
    let picture = desktop
        .ask(Clipboard::get_image)
        .expect("an owner that answers");
    assert_eq!(picture.size, [1, 1]);
}

/// A PNG of one black pixel.
const ONE_PIXEL: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 96, 96, 96, 0, 0, 0, 4, 0,
    1, 246, 23, 56, 85, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
