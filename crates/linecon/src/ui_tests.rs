//! Drives the real UI headlessly. Structural checks run everywhere. Set
//! LINECON_SCREENSHOT_DIR to also render PNGs, which needs a GPU or a software
//! Vulkan driver, and is how the README images are produced.

use crate::app::App;
use crate::pane::Pending;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use linecon_config::{ConfigLocation, Id, Mode, Protocol, Target};
use linecon_engine::algorithms::AlgorithmPolicy;
use linecon_engine::negotiation::{NegotiationFailure, ServerOffer};
use linecon_engine::{HostKeyPrompt, HostKeyVerdict, Prompt, PromptField};
use std::path::PathBuf;

const SHOW_VERSION: &[u8] = b"\x1b[1;32mcore-sw1#\x1b[0m show version\r\n\
Cisco IOS Software, C3750E Software (C3750E-UNIVERSALK9-M), Version 15.2(4)E10\r\n\
Copyright (c) 1986-2020 by Cisco Systems, Inc.\r\n\r\n\
core-sw1 uptime is 3 years, 12 weeks, 2 days, 4 hours, 11 minutes\r\n\
System image file is \"flash:c3750e-universalk9-mz.152-4.E10.bin\"\r\n\r\n\
\x1b[1;32mcore-sw1#\x1b[0m show ip interface brief\r\n\
Interface              IP-Address      OK? Method Status                Protocol\r\n\
Vlan1                  10.20.0.2       YES NVRAM  \x1b[32mup\x1b[0m                    \x1b[32mup\x1b[0m\r\n\
GigabitEthernet1/0/1   unassigned      YES unset  \x1b[32mup\x1b[0m                    \x1b[32mup\x1b[0m\r\n\
GigabitEthernet1/0/2   unassigned      YES unset  \x1b[31mdown\x1b[0m                  \x1b[31mdown\x1b[0m\r\n\
GigabitEthernet1/0/3   unassigned      YES unset  \x1b[33madministratively down\x1b[0m \x1b[31mdown\x1b[0m\r\n\
Port-channel1          unassigned      YES unset  \x1b[32mup\x1b[0m                    \x1b[32mup\x1b[0m\r\n\r\n\
\x1b[1;32mcore-sw1#\x1b[0m ";

const TOP: &[u8] = b"\x1b[7m  PID USER      PR  NI    VIRT    RES  %CPU %MEM COMMAND       \x1b[0m\r\n\
  812 root      20   0  114.2m   9.1m   2.3  0.2 \x1b[1mbgpd\x1b[0m\r\n\
  640 root      20   0   88.4m   7.7m   1.1  0.2 \x1b[1mospfd\x1b[0m\r\n\
\r\n\x1b[38;2;255;150;50mtrue color\x1b[0m \x1b[38;5;45m256 color\x1b[0m \x1b[4munderline\x1b[0m\r\n";

/// One folder for converted keys for the whole test run, which no test removes. The first
/// window would otherwise put them in its own folder, and some tests remove theirs when they
/// end, so a key could vanish between its conversion and the connection reading it.
pub(crate) fn share_key_cache() {
    crate::openssh_keys::set_cache_dir(
        std::env::temp_dir().join(format!("linecon-key-cache-{}", std::process::id())),
    );
}

pub(crate) fn location() -> ConfigLocation {
    share_key_cache();
    // One folder per app: tests run in parallel, and a shared config file would
    // let one test load the tree another just saved.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("linecon-ui-{}-{n}", std::process::id()));
    ConfigLocation {
        mode: Mode::Portable,
        dir,
    }
}

fn target(host: &str) -> Target {
    Target {
        host: host.into(),
        ..Default::default()
    }
}

struct Sample {
    app: App,
    core_sw: Id,
    bench: Id,
}

fn sample() -> Sample {
    let mut app = App::new(location());
    let c = &mut app.config;
    let dc = c.add_folder(None, "Datacenter").unwrap();
    c.overrides_mut(dc).unwrap().theme = Some("Tokyo Night".into());
    let core = c.add_folder(Some(dc), "Core switches").unwrap();
    c.overrides_mut(core).unwrap().legacy_algorithms = Some(true);
    let core_sw = c
        .add_session(Some(core), "core-sw1", target("10.20.0.2"))
        .unwrap();
    c.add_session(Some(core), "core-sw2", target("10.20.0.3"))
        .unwrap();
    let edge = c.add_folder(Some(dc), "Edge").unwrap();
    c.add_session(Some(edge), "edge-rtr1", target("10.20.1.1"))
        .unwrap();
    let branch = c.add_folder(None, "Branch office").unwrap();
    c.add_session(Some(branch), "br-sw1", target("172.16.4.2"))
        .unwrap();
    c.add_session(
        Some(branch),
        "console-server",
        Target {
            protocol: Protocol::Telnet,
            host: "172.16.4.9".into(),
            port: Some(2003),
            line: String::new(),
        },
    )
    .unwrap();
    let bench = c
        .add_session(
            None,
            "Bench console",
            Target {
                protocol: Protocol::Serial,
                line: "/dev/ttyUSB0".into(),
                ..Default::default()
            },
        )
        .unwrap();
    Sample {
        app,
        core_sw,
        bench,
    }
}

/// Toggled and disabled state of the one menu item whose label starts with
/// `start` (labels carry the shortcut after the name).
fn menu_item_state(h: &Harness<'_, App>, start: &str) -> (bool, bool) {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut found = h.query_all_by_label_contains(start).filter(|n| {
        n.accesskit_node()
            .label()
            .is_some_and(|l| l.starts_with(start))
    });
    let n = found.next().expect("no menu item with that label");
    assert!(
        found.next().is_none(),
        "two menu items start with {start:?}"
    );
    let node = n.accesskit_node();
    (
        node.toggled() == Some(egui::accesskit::Toggled::True),
        node.is_disabled(),
    )
}

fn harness(app: App) -> Harness<'static, App> {
    Harness::builder()
        .with_size(egui::vec2(1180.0, 720.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app)
}

/// The one node matching `by` that is not on the main window's tab row. The row shows from
/// the first tab (#106) and names each tab with its state, and has its own "+" and "×".
fn off_tab_row<'h>(
    h: &'h Harness<'static, App>,
    by: egui_kittest::kittest::By<'h>,
) -> egui_kittest::Node<'h> {
    let row = h
        .query_all_by_label("All tabs")
        .map(|n| n.rect().center().y)
        .reduce(f32::min);
    let mut found: Vec<_> = h
        .query_all(by)
        .filter(|n| row.is_none_or(|y| (n.rect().center().y - y).abs() > 17.0))
        .collect();
    assert_eq!(found.len(), 1, "matches off the tab row");
    found.pop().unwrap()
}

fn screenshot(harness: &mut Harness<'_, App>, name: &str) {
    let Some(dir) = std::env::var_os("LINECON_SCREENSHOT_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let image = harness.render().expect("render");
    image.save(dir.join(format!("{name}.png"))).unwrap();
}

#[test]
fn default_view_is_terminal_and_sidebar_only() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(3);
    // The tree is there, and nothing else asks for attention.
    assert!(h.query_by_label("core-sw2").is_some());
    assert!(h.query_by_label("Global settings").is_none());
    screenshot(&mut h, "main");
}

#[test]
fn empty_state() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    screenshot(&mut h, "empty");
}

#[test]
fn inspector_shows_where_values_come_from() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.inspect(s.core_sw);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    assert!(h.query_by_label("from Datacenter").is_some());
    assert!(h.query_all_by_label("default").count() > 1);
    h.get_by_label("SSH").click();
    h.run_steps(3);
    assert!(h.query_by_label("from Core switches").is_some());
}

#[test]
fn clearing_an_override_returns_to_inheriting() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.config.overrides_mut(id).unwrap().theme = Some("Nord".into());
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    assert!(h.query_by_label("set here").is_some());
    clear_button_of_row(&h, "Theme").click();
    h.run_steps(3);
    let overrides = h.state_mut().config.overrides_mut(id).unwrap().clone();
    assert_eq!(overrides.theme, None);
    assert!(h.query_by_label("set here").is_none());
}

#[test]
fn split_panes_and_tabs() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.split_demo(TOP);
    s.app.add_demo_tab("edge-rtr1", None, TOP);
    assert_eq!(s.app.tab_count(), 2);
    assert_eq!(s.app.pane_count(), 3);
    let mut h = harness(s.app);
    h.run_steps(3);
    screenshot(&mut h, "tabs");
    h.state_mut().close_focused();
    assert_eq!(h.state().tab_count(), 1);
    h.run_steps(3);
    screenshot(&mut h, "split");
}

/// Each pane of a split names its session in a strip along its top, above the terminal, so
/// two sessions side by side can be told apart, and a click on the strip moves the keyboard
/// there. A pane alone in its tab has no strip: the tab names it (#123).
#[test]
fn split_panes_name_their_sessions_above_the_terminal() {
    let mut app = App::new(location());
    app.add_demo_tab("alpha", None, b"AAAA");
    let mut h = harness(app);
    h.run_steps(3);
    let alone = h.state().window_pane_rects_for_test(0)[0].1;
    assert!(
        !h.query_all_by_label("alpha pane")
            .any(|n| alone.contains_rect(n.rect())),
        "a pane alone in its tab has no strip"
    );

    h.state_mut().split_demo_named("beta", b"BBBB");
    h.run_steps(3);
    let rects = h.state().window_pane_rects_for_test(0);
    assert_eq!(rects.len(), 2);
    let mut owners = Vec::new();
    for name in ["alpha pane", "beta pane"] {
        let (label, pane, rect) = h
            .query_all_by_label(name)
            .find_map(|n| {
                let at = n.rect();
                rects
                    .iter()
                    .find(|(_, r)| r.contains_rect(at))
                    .map(|(p, r)| (at, *p, *r))
            })
            .unwrap_or_else(|| panic!("{name} is named inside its pane"));
        let terminal = h
            .state()
            .terminal_rect_for_test(&h.ctx, pane)
            .expect("the pane draws a terminal");
        assert!(
            terminal.top() >= label.bottom() && terminal.bottom() <= rect.bottom(),
            "{name}: the terminal {terminal:?} starts below the strip {label:?}"
        );
        owners.push((pane, label));
    }
    assert_ne!(owners[0].0, owners[1].0, "each pane names its own session");

    // A click on the strip of the pane without the keyboard gives it the keyboard.
    let focused = h.state().focused_pane_for_test();
    let (other, strip) = *owners.iter().find(|(p, _)| Some(*p) != focused).unwrap();
    h.get_all_by_label(if owners[0].0 == other {
        "alpha pane"
    } else {
        "beta pane"
    })
    .find(|n| n.rect() == strip)
    .unwrap()
    .click();
    h.run_steps(3);
    assert_eq!(h.state().focused_pane_for_test(), Some(other));
}

#[test]
fn palette_filters() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.open_palette("theme");
    let mut h = harness(s.app);
    h.run_steps(3);
    screenshot(&mut h, "palette");
}

fn failure() -> NegotiationFailure {
    let offer = ServerOffer {
        banner: "SSH-2.0-Cisco-1.25".into(),
        kex: vec!["diffie-hellman-group1-sha1".into()],
        host_keys: vec!["ssh-rsa".into()],
        ciphers_c2s: vec!["aes128-cbc".into(), "3des-cbc".into()],
        ciphers_s2c: vec!["aes128-cbc".into(), "3des-cbc".into()],
        macs_c2s: vec!["hmac-sha1".into(), "hmac-sha1-96".into()],
        macs_s2c: vec!["hmac-sha1".into()],
    };
    NegotiationFailure::new(
        "The first key exchange algorithm supported by the server is diffie-hellman-group1-sha1, \
         which is below the configured warning threshold.",
        &AlgorithmPolicy::modern(),
        Some(offer),
    )
}

#[test]
fn negotiation_failure_card_shows_both_sides() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_failure(failure());
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h.query_by_label("Could not agree on algorithms").is_some());
    assert!(h
        .query_by_label("Allow for this session and retry")
        .is_some());
    screenshot(&mut h, "failure");
}

/// The failure card leads with the one thing the user needs: what the device wants that
/// is not used by default. PuTTY's own wording and the full lists sit behind Details.
#[test]
fn a_failed_negotiation_says_what_the_device_wants_in_plain_words() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_failure(failure());
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("core-sw1 only offers older encryption that linecon0 does not use by default.");
    h.get_by_label("Key exchange: diffie-hellman-group1-sha1");
    assert!(h.query_by_label_contains("threshold").is_none());
    h.get_by_label("Allow for this session and retry");
    h.get_by_label_contains("turns on Legacy algorithms in this session's saved settings");
    // The lists are still there for whoever wants them.
    h.get_by_label("Details").click();
    h.run_steps(3);
    h.get_by_label_contains("threshold");
}

/// The tab and the sidebar say why a session ended in the card's plain words, not PuTTY's
/// (#106: the tab row now shows for one tab, so its name is always on screen).
#[test]
fn a_failed_tab_names_its_state_in_plain_words() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_failure(failure());
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("core-sw1, Couldn't connect: the device only offers older encryption");
    drop(h);
    crate::serial_ports::set_ports_for_test(Some(Vec::new()));
    let mut s = sample();
    s.app.add_demo_tab("console", None, b"");
    s.app.demo_closed_reason(
        "unable to open connection: Opening serial port '/dev/ttyUSB0': Permission denied",
    );
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("console, Couldn't connect: no access to /dev/ttyUSB0");
}

/// A connection that is not a saved session has no setting to change.
#[test]
fn allowing_legacy_algorithms_on_an_unsaved_connection_says_it_is_this_time_only() {
    let mut s = sample();
    s.app.add_demo_tab("10.20.0.2", None, b"");
    s.app.demo_failure(failure());
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Allow for this session and retry");
    h.get_by_label_contains("this connection only");
    assert!(h.query_by_label_contains("saved settings").is_none());
}

/// With several tabs connecting at once, the question says which one is asking, and the
/// fingerprint stands on its own line where it can be read and copied.
#[test]
fn a_host_key_question_names_the_session_and_shows_the_fingerprint() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::HostKey(HostKeyPrompt {
        host: "10.20.0.2".into(),
        // PuTTY's own name for it, as the engine hands it over.
        key_type: "rsa2".into(),
        key: "0x10001,0xabc".into(),
        port: 22,
        description: "The host key is not cached for this server:\n  10.20.0.2 (port 22)\n\
             You have no guarantee that the server is the computer you think it is.\n\
             The server's rsa2 key fingerprint is:\n  ssh-rsa 1024 SHA256:Qm1t9V0mB2Xk7eQe1n3Y"
            .into(),
        known_types: Vec::new(),
        changed: false,
        forgotten: false,
        unread: false,
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("New host key for core-sw1 (10.20.0.2)");
    h.get_by_label_contains("first connection to this host");
    h.get_by_label("RSA");
    h.get_by_label("SHA256:Qm1t9V0mB2Xk7eQe1n3Y");
    // The engine's own text is kept, folded away.
    assert!(h.query_by_label_contains("no guarantee").is_none());
    h.get_by_label("Copy fingerprint").click();
    h.step();
    let copied = h.output().platform_output.commands.iter().any(
        |c| matches!(c, egui::OutputCommand::CopyText(t) if t == "SHA256:Qm1t9V0mB2Xk7eQe1n3Y"),
    );
    assert!(copied, "the fingerprint alone goes on the clipboard");
    h.run_steps(2);
    // Copying answers nothing.
    h.get_by_label("Trust and remember");
}

/// A changed key names the session too, and keeps the engine's warning in view.
#[test]
fn a_changed_host_key_names_the_session_and_keeps_its_warning() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::HostKey(HostKeyPrompt {
        description: "WARNING - POTENTIAL SECURITY BREACH!\n  ssh-ed25519 255 SHA256:abcdef".into(),
        ..host_key_prompt(Vec::new(), true)
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Host key has CHANGED for core-sw1 (10.20.0.2)");
    h.get_by_label_contains("POTENTIAL SECURITY BREACH");
    assert!(has_keyboard(&h, "Cancel"));
}

#[test]
fn prompts_and_host_keys_appear_as_cards() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::HostKey(HostKeyPrompt {
        host: "10.20.0.2".into(),
        key_type: "ssh-rsa".into(),
        key: "0x10001,0xabc".into(),
        port: 22,
        description: "The host key is not cached for this server:\n  10.20.0.2 (port 22)\n\
             You have no guarantee that the server is the computer you think it is.\n\
             The server's rsa2 key fingerprint is:\n  ssh-rsa 1024 SHA256:Qm1t9V0mB2Xk7eQe1n3Y"
            .into(),
        known_types: Vec::new(),
        changed: false,
        forgotten: false,
        unread: false,
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h.query_by_label("Trust and remember").is_some());
    screenshot(&mut h, "hostkey");
    h.state_mut().demo_pending(Pending::Prompt(Prompt {
        name: Some("SSH password".into()),
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "admin@10.20.0.2's password: ".into(),
            echo: false,
            hover: None,
        }],
    }));
    h.run_steps(3);
    assert!(h.query_by_label("Continue").is_some());
    screenshot(&mut h, "password");
}

#[test]
fn two_panes_asking_for_a_host_key_at_once_do_not_clash() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.split_demo(b"");
    s.app.demo_pending_everywhere(|| {
        Pending::HostKey(HostKeyPrompt {
            host: "10.20.0.2".into(),
            key_type: "ssh-rsa".into(),
            key: "0x10001,0xabc".into(),
            port: 22,
            description: "The host key is not cached for this server:\n  10.20.0.2 (port 22)"
                .into(),
            known_types: Vec::new(),
            changed: false,
            forgotten: false,
            unread: false,
        })
    });
    let mut h = harness(s.app);
    // egui draws its widget-id clash warning as text with a glyph the test fonts lack, so a
    // clash panics here.
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("Trust and remember").count(), 2);
}

#[test]
fn every_builtin_theme_renders() {
    for theme in crate::themes::builtin() {
        let mut s = sample();
        s.app.config.settings.theme = Some(theme.name.clone());
        s.app.config.remove(1);
        s.app.add_demo_tab("core-sw1", None, SHOW_VERSION);
        let mut h = harness(s.app);
        h.run_steps(2);
        screenshot(
            &mut h,
            &format!("theme-{}", theme.name.replace(' ', "-").to_lowercase()),
        );
    }
}

/// Steps `h` until the focused terminal shows `text`. Every session in the process shares
/// one engine thread, and time it spends on other tests' work does not count against
/// `patience`.
fn wait_for_screen(h: &mut Harness<'_, App>, text: &str, patience: std::time::Duration) {
    let mut patience = crate::test_wait::Patience::new(patience);
    while !h.state().focused_screen_contains(text) {
        assert!(patience.left(), "never showed {text}");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Output still reaches the screen in time while another test holds the engine thread.
#[test]
fn waiting_for_output_outlasts_a_held_engine() {
    use std::io::Write;
    use std::time::Duration;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (accepted, go) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        accepted.0.send(()).unwrap();
        go.1.recv().unwrap();
        stream.write_all(b"ready\r\n").unwrap();
        std::thread::sleep(Duration::from_secs(30));
    });
    let mut app = App::new(location());
    app.quick_open(&format!("raw://127.0.0.1:{port}"));
    let mut h = harness(app);
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(20));
    while accepted.1.try_recv().is_err() {
        assert!(patience.left(), "never connected");
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    // The output arrives while the engine is busy elsewhere, so it waits for the hold.
    hold_the_engine(Duration::from_secs(6));
    go.0.send(()).unwrap();
    wait_for_screen(&mut h, "ready", Duration::from_secs(5));
}

/// Keys pressed in the window reach a real connection, and its output reaches
/// the grid. This goes through the whole stack, PuTTY included.
#[test]
fn typing_reaches_the_peer_and_output_reaches_the_screen() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"ready\r\n").unwrap();
        let mut buf = [0u8; 256];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            tx.send(buf[..n].to_vec()).unwrap();
        }
    });

    let mut app = App::new(location());
    app.quick_open(&format!("raw://127.0.0.1:{port}"));
    let mut h = harness(app);
    wait_for_screen(&mut h, "ready", std::time::Duration::from_secs(20));
    h.step();
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::Z);
    h.key_press(egui::Key::ArrowUp);
    h.step();
    let mut seen = Vec::new();
    while seen.len() < 4 {
        seen.extend(
            rx.recv_timeout(std::time::Duration::from_secs(20))
                .expect("peer got input"),
        );
    }
    assert_eq!(seen, [0x1a, 0x1b, b'[', b'A']);
}

/// A saved identity logs in to the legacy server with nothing asked of the user
/// but the host key, and a wrong one falls back to asking instead of retrying.
#[test]
fn saved_password_logs_in_without_asking() {
    use crate::pane::{Pane, PaneSpec, Status};
    use linecon_engine::HostKeyVerdict;
    use std::process::Command;
    use std::sync::Arc;
    use std::time::Duration;
    use zeroize::Zeroizing;

    let docker = |args: &[&str]| -> Option<String> {
        let out = Command::new("docker").args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let context = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/docker/legacy-sshd"
    );
    let name = format!("linecon-identity-{}", std::process::id());
    let started = docker(&["build", "-q", "-t", "linecon-legacy-sshd", context]).and_then(|_| {
        docker(&[
            "run",
            "-d",
            "--rm",
            "--name",
            &name,
            "-P",
            "linecon-legacy-sshd",
        ])
    });
    if started.is_none() {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "Docker is required here"
        );
        eprintln!("SKIPPED: no container runtime");
        return;
    }
    struct Stop<'a>(&'a str);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = Command::new("docker").args(["rm", "-f", self.0]).output();
        }
    }
    let _stop = Stop(&name);
    let port: u16 = docker(&["port", &name, "2201"])
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));

    let mut config = linecon_config::Config::default();
    let who = config.add_identity("lab", "lab");
    config.identity_mut(who).unwrap().has_password = true;
    config.settings.identity = Some(who);
    config.settings.legacy_algorithms = Some(true);
    let target = Target {
        host: "127.0.0.1".into(),
        port: Some(port),
        ..Default::default()
    };
    let resolved = config.resolve_root();
    let settings = resolved.engine_settings_for(&config, &target, "");

    let run = |password: &'static str| {
        let spec = PaneSpec {
            cert_store: None,
            key_passphrase: None,
            telnet_login: None,
            name: "lab".into(),
            session_id: None,
            settings: settings.clone(),
            policy: resolved.algorithm_policy(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            encoding: linecon_config::Encoding::Utf8,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: true,
            trust_new_host_keys: false,
            password: Some(Arc::new(move || Some(Zeroizing::new(password.to_string())))),
        };
        Pane::new(spec, Arc::new(|| {}))
    };

    // Right password: only the host key is asked.
    let pane = run("lab-password");
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(30));
    loop {
        assert!(patience.left(), "never went live");
        let pending = pane.shared.pending.lock().unwrap().clone();
        match pending {
            Some(Pending::HostKey(_)) => pane.answer_hostkey(HostKeyVerdict::AcceptOnce),
            Some(Pending::Cert(_)) => panic!("unexpected certificate prompt"),
            Some(Pending::Prompt(p)) => panic!("asked the user anyway: {p:?}"),
            None => {}
        }
        if pane.status() == Status::Live {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(pane);

    // Wrong password: tried once, then the user is asked.
    let pane = run("wrong-password");
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(30));
    loop {
        assert!(patience.left(), "the user was never asked");
        let pending = pane.shared.pending.lock().unwrap().clone();
        match pending {
            Some(Pending::HostKey(_)) => pane.answer_hostkey(HostKeyVerdict::AcceptOnce),
            Some(Pending::Cert(_)) => panic!("unexpected certificate prompt"),
            Some(Pending::Prompt(p)) => {
                assert!(p.fields[0].text.contains("password"), "{p:?}");
                break;
            }
            None => {}
        }
        assert_ne!(pane.status(), Status::Live);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn snippets_are_offered_only_within_their_scope() {
    let mut s = sample();
    let folder = s.app.config.ancestors(s.core_sw).unwrap()[1].id;
    if let Some(linecon_config::Node::Folder(f)) = s.app.config.find_mut(folder) {
        f.snippets.push(linecon_config::Snippet {
            name: "core health".into(),
            text: "show env\n".into(),
        });
    }
    s.app.add_demo_tab("elsewhere", None, b"");
    s.app.open_palette("run:");
    let mut h = harness(s.app);
    h.run_steps(2);
    assert!(
        h.query_by_label("Run: core health").is_none(),
        "offered outside its folder"
    );
    let id = s_core(&h);
    h.state_mut().add_demo_tab("core-sw1", Some(id), b"");
    h.state_mut().open_palette("run:");
    h.run_steps(2);
    assert!(
        h.query_by_label("Run: core health").is_some(),
        "not offered inside its folder"
    );
    screenshot(&mut h, "snippet");
}

fn s_core(h: &Harness<'_, App>) -> Id {
    fn walk(nodes: &[linecon_config::Node]) -> Option<Id> {
        nodes.iter().find_map(|n| match n {
            linecon_config::Node::Session(s) if s.name == "core-sw1" => Some(s.id),
            linecon_config::Node::Folder(f) => walk(&f.children),
            _ => None,
        })
    }
    walk(&h.state().config.nodes).unwrap()
}

#[test]
fn dropping_session_files_imports_them() {
    let dir = std::env::temp_dir().join(format!("linecon-drop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config");
    std::fs::write(&file, "Host sw7\n  HostName 10.7.7.7\n  User ops\n").unwrap();
    let mut app = App::new(location());
    app.import_for_test(&file);
    let imported = app
        .config
        .nodes
        .iter()
        .find(|n| n.name() == "Imported from SSH config");
    assert!(imported.is_some());
    assert_eq!(app.config.identities[0].username, "ops");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A countdown to reconnect can be stopped without closing the tab and its scrollback.
#[test]
fn stop_retrying_keeps_the_tab_and_ends_the_countdown() {
    use std::io::Write;
    use std::time::{Duration, Instant};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut first, _) = listener.accept().unwrap();
        first.write_all(b"last words\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        drop(first);
        // Any later connection means it kept retrying.
        while let Ok((stream, _)) = listener.accept() {
            let _ = tx.send(());
            std::mem::forget(stream);
        }
    });
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    h.state_mut().set_focused_auto_reconnect_for_test();
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(20));
    while !h.state().focused_retry_pending_for_test() {
        assert!(patience.left(), "no retry was ever scheduled");
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    // As in `dropped_with_countdown`: the card must not start retrying before it is clicked.
    h.state_mut().hold_focused_retry_for_test();
    std::thread::sleep(Duration::from_millis(1500));
    h.run_steps(2);
    h.get_by_label("Stop retrying").click();
    h.run_steps(3);
    assert!(!h.state().focused_retry_pending_for_test());
    assert!(h.query_by_label_contains("Reconnecting in").is_none());
    assert!(h.query_by_label("Stop retrying").is_none());
    // Wait well past the first retry delay.
    let until = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < until {
        h.step();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        rx.try_recv().is_err(),
        "it reconnected after being told to stop"
    );
    assert_eq!(h.state().tab_count_for_test(), 1);
    assert!(h.state().focused_screen_contains("last words"));
    // Reconnecting by hand turns retrying back on.
    h.get_by_label("Reconnect").click();
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(10));
    while rx.try_recv().is_err() {
        assert!(patience.left(), "Reconnect did not connect");
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// While the window is minimized or covered, eframe calls only `App::logic`. A dropped
/// connection must still come back then, not wait for the window to be shown again.
#[test]
fn a_dropped_connection_reconnects_while_the_window_is_hidden() {
    reconnects_while_hidden(
        std::time::Duration::from_secs(20),
        std::time::Duration::ZERO,
    );
}

/// Every session in the process shares one engine thread, and other tests hold it. Time it
/// spends on their work must not count against the wait for the reconnect.
#[test]
fn a_dropped_connection_reconnects_while_hidden_and_the_engine_is_held() {
    use std::time::Duration;
    reconnects_while_hidden(Duration::from_secs(5), Duration::from_secs(6));
}

fn reconnects_while_hidden(patience: std::time::Duration, engine_held: std::time::Duration) {
    use std::io::Write;
    use std::time::Duration;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut first, _) = listener.accept().unwrap();
        first.write_all(b"first\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        drop(first);
        while let Ok((stream, _)) = listener.accept() {
            let _ = tx.send(());
            std::mem::forget(stream);
        }
    });
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    h.state_mut().set_focused_auto_reconnect_for_test();
    h.run_steps(2);
    // From here on the window is covered: no more ui passes, only logic.
    let ctx = h.ctx.clone();
    let mut input = egui::RawInput::default();
    let root = input.viewports.entry(egui::ViewportId::ROOT).or_default();
    root.minimized = Some(false);
    root.occluded = Some(true);
    let h = std::cell::RefCell::new(h);
    let frame = std::cell::RefCell::new(eframe::Frame::_new_kittest());
    let held = std::cell::Cell::new(false);
    crate::test_wait::wait_for(
        patience,
        &|| "never reconnected while hidden".to_string(),
        &|| {
            if rx.try_recv().is_ok() {
                return true;
            }
            let mut h = h.borrow_mut();
            // The hold starts once the drop is seen, so the reconnect queues behind it.
            if !held.get() && h.state().focused_retry_pending_for_test() {
                held.set(true);
                hold_the_engine(engine_held);
            }
            let _ = ctx.run_logic(&input, |ctx| {
                eframe::App::logic(h.state_mut(), ctx, &mut frame.borrow_mut());
            });
            std::thread::sleep(Duration::from_millis(20));
            false
        },
    );
}

/// Holds the shared engine thread from another thread, as a test running alongside does.
fn hold_the_engine(time: std::time::Duration) {
    if time.is_zero() {
        return;
    }
    std::thread::spawn(move || linecon_engine::stall_for_test(time));
    std::thread::sleep(std::time::Duration::from_millis(100));
}

/// A console server dropping the connection comes back by itself.
#[test]
fn a_dropped_connection_reconnects_when_asked_to() {
    reconnects_when_asked_to(
        std::time::Duration::from_secs(20),
        std::time::Duration::ZERO,
    );
}

/// As above, while another test holds the engine thread.
#[test]
fn a_dropped_connection_reconnects_while_the_engine_is_held() {
    use std::time::Duration;
    reconnects_when_asked_to(Duration::from_secs(5), Duration::from_secs(6));
}

fn reconnects_when_asked_to(patience: std::time::Duration, engine_held: std::time::Duration) {
    use crate::pane::{Pane, PaneSpec, Status};
    use linecon_engine::algorithms::AlgorithmPolicy;
    use linecon_engine::settings::Settings;
    use std::io::Write;
    use std::sync::Arc;
    use std::time::Duration;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        // First connection is dropped straight away, the second stays up.
        let (mut first, _) = listener.accept().unwrap();
        first.write_all(b"first\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        drop(first);
        let (mut second, _) = listener.accept().unwrap();
        second.write_all(b"second\r\n").unwrap();
        std::thread::sleep(Duration::from_secs(30));
    });
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "console".into(),
        session_id: None,
        settings: Settings::raw("127.0.0.1", port),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 1000,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: true,
        auto_reconnect: true,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = std::cell::RefCell::new(Pane::new(spec, Arc::new(|| {})));
    let sees = |pane: &Pane, text: &str| {
        pane.shared
            .core
            .lock()
            .unwrap()
            .visible_lines()
            .iter()
            .any(|l| l.contains(text))
    };
    // The hold starts once the drop is seen, so the reconnect queues behind it.
    let held = std::cell::Cell::new(false);
    crate::test_wait::wait_for(
        patience,
        &|| format!("never reconnected: {:?}", pane.borrow().status()),
        &|| {
            if sees(&pane.borrow(), "second") {
                return true;
            }
            if !held.get() && matches!(pane.borrow().status(), Status::Closed { .. }) {
                held.set(true);
                hold_the_engine(engine_held);
            }
            pane.borrow_mut().tick_reconnect();
            std::thread::sleep(Duration::from_millis(50));
            false
        },
    );
    let pane = pane.into_inner();
    // What came before the drop is still on screen.
    assert!(sees(&pane, "first"));
    assert_eq!(pane.status(), Status::Live);
}

/// The legacy toggle alone gets a user onto an SSH-1-only device.
#[test]
fn legacy_toggle_reaches_an_ssh1_only_device() {
    use crate::pane::{Pane, PaneSpec, Status};
    use linecon_engine::HostKeyVerdict;
    use std::process::Command;
    use std::sync::Arc;
    use std::time::Duration;
    use zeroize::Zeroizing;

    let docker = |args: &[&str]| -> Option<String> {
        let out = Command::new("docker").args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let context = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/docker/legacy-sshd"
    );
    let name = format!("linecon-ssh1-{}", std::process::id());
    let started = docker(&["build", "-q", "-t", "linecon-legacy-sshd", context]).and_then(|_| {
        docker(&[
            "run",
            "-d",
            "--rm",
            "--name",
            &name,
            "-P",
            "linecon-legacy-sshd",
        ])
    });
    if started.is_none() {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "Docker is required here"
        );
        eprintln!("SKIPPED: no container runtime");
        return;
    }
    struct Stop<'a>(&'a str);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = Command::new("docker").args(["rm", "-f", self.0]).output();
        }
    }
    let _stop = Stop(&name);
    let port: u16 = docker(&["port", &name, "2203"])
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));

    let mut config = linecon_config::Config::default();
    config.settings.legacy_algorithms = Some(true);
    let resolved = config.resolve_root();
    let target = Target {
        host: "127.0.0.1".into(),
        port: Some(port),
        ..Default::default()
    };
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "ancient".into(),
        session_id: None,
        settings: resolved.engine_settings(&target, "lab"),
        policy: resolved.algorithm_policy(),
        log: None,
        log_at_start: false,
        scrollback: 1000,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: true,
        auto_reconnect: false,
        accept_weak: true,
        trust_new_host_keys: false,
        password: Some(Arc::new(|| {
            Some(Zeroizing::new("lab-password".to_string()))
        })),
    };
    let mut pane = Pane::new(spec, Arc::new(|| {}));
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(30));
    while pane.status() != Status::Live {
        assert!(patience.left(), "never connected: {:?}", pane.status());
        let pending = pane.shared.pending.lock().unwrap().clone();
        if let Some(Pending::HostKey(_)) = pending {
            pane.answer_hostkey(HostKeyVerdict::AcceptOnce);
        }
        pane.tick_reconnect();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        pane.spec.policy.version,
        linecon_engine::algorithms::SshVersion::V1
    );
}

#[test]
fn search_finds_scrollback_and_steps_between_matches() {
    use crate::pane::{Pane, PaneSpec};
    use crate::terminal_view::{search_step, Search};
    use alacritty_terminal::grid::Dimensions;
    use std::sync::Arc;

    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "s".into(),
        session_id: None,
        settings: linecon_engine::settings::Settings::raw("demo", 1),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 10_000,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: true,
        auto_reconnect: false,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = Pane::offline(spec, Arc::new(|| {}));
    {
        let mut core = pane.shared.core.lock().unwrap();
        for i in 0..500 {
            let line = if i == 20 || i == 300 {
                format!("interface Gi{i}\r\n")
            } else {
                format!("line {i}\r\n")
            };
            core.feed(line.as_bytes());
        }
    }
    let line_of = |search: &Search| search.current.expect("a match").0.line.0;
    let shown = |search: &Search| {
        let core = pane.shared.core.lock().unwrap();
        let offset = core.term.grid().display_offset() as i32;
        let row = line_of(search) + offset;
        row >= 0 && row < core.term.screen_lines() as i32
    };

    let mut search = Search {
        query: "interface".into(),
        ..Default::default()
    };
    // Backwards from the live screen reaches the newer match first.
    search_step(&pane, &mut search, false);
    let newer = line_of(&search);
    assert!(shown(&search), "the match was not scrolled into view");
    search_step(&pane, &mut search, false);
    let older = line_of(&search);
    assert!(
        older < newer,
        "stepping back did not move: {older} vs {newer}"
    );
    assert!(shown(&search));
    search_step(&pane, &mut search, true);
    assert_eq!(line_of(&search), newer, "stepping forward did not return");

    let mut search = Search {
        query: "no-such-text".into(),
        ..Default::default()
    };
    search_step(&pane, &mut search, false);
    assert!(search.no_match && search.current.is_none());
    let mut search = Search {
        query: "(unclosed".into(),
        ..Default::default()
    };
    search_step(&pane, &mut search, false);
    assert!(
        search.no_match,
        "unclosed bracket is plain text now and is not found"
    );
}

/// A pane holding a few lines of device output, for the search tests.
fn pane_with_output(lines: &[&str]) -> crate::pane::Pane {
    use crate::pane::{Pane, PaneSpec};
    use std::sync::Arc;
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "s".into(),
        session_id: None,
        settings: linecon_engine::settings::Settings::raw("demo", 1),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 1000,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: true,
        auto_reconnect: false,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = Pane::offline(spec, Arc::new(|| {}));
    {
        let mut core = pane.shared.core.lock().unwrap();
        for line in lines {
            core.feed(format!("{line}\r\n").as_bytes());
        }
    }
    pane
}

#[test]
fn search_reads_the_text_as_typed_and_ignores_case_unless_asked() {
    use crate::terminal_view::{search_step, Search};
    let pane = pane_with_output(&["Version 15.2(4)E10", "Gi1/0/1 unassigned"]);
    let found = |query: &str| {
        let mut search = Search {
            query: query.into(),
            ..Default::default()
        };
        search_step(&pane, &mut search, false);
        search.current.is_some()
    };
    assert!(found("15.2("), "an open bracket is just a character");
    assert!(found("15.2(4)"), "brackets are just characters");
    assert!(!found("Gi1.0.1"), "a dot must not match a slash");
    assert!(
        found("Unassigned"),
        "a capital must not make it case-sensitive"
    );
    assert!(found("e10"));

    let with = |query: &str, regex: bool, match_case: bool| {
        let mut search = Search {
            query: query.into(),
            regex,
            match_case,
            ..Default::default()
        };
        search_step(&pane, &mut search, false);
        search
    };
    assert!(with("Gi1.0.1", true, false).current.is_some(), "pattern on");
    assert!(with("Unassigned", false, true).no_match, "match case on");
    assert!(with("unassigned", false, true).current.is_some());
    assert!(with("UNASSIGNED", true, false).current.is_some());
    // A pattern that cannot be read says so, not "none".
    let bad = with("(", true, false);
    assert!(bad.bad_pattern && !bad.no_match && bad.current.is_none());
    assert!(
        !with("(", false, false).bad_pattern,
        "plain text is never a bad pattern"
    );
}

#[test]
fn the_search_bar_keeps_its_buttons_inside_whatever_it_says() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab("s", None, b"hello\r\n");
    h.run_steps(3);
    h.state_mut().search_for_test("zzz");
    h.run_steps(3);
    let (bar, _) = h.state().search_rects_for_test();
    let bar = bar.expect("the bar was drawn");
    let close = h.get_by_label("Close search (Esc)").rect();
    assert!(
        bar.contains_rect(close),
        "the close button {close:?} is outside the bar {bar:?}"
    );
    assert!(bar.max.x <= 1180.0, "the bar runs off the window: {bar:?}");
}

/// The disconnected bar's buttons are the way on from a dropped session, so however long
/// the reason is and however small the window, all of them stay inside it.
#[test]
fn the_disconnected_bar_keeps_its_buttons_in_the_window_whatever_the_reason() {
    let long = "Network error: Software caused connection abort while reading from \
                very-long-hostname.distribution.building4.example.internal port 22; the \
                remote end may have closed the connection or a firewall dropped it";
    let lines = "Unable to open connection:\n".to_string() + &"Host does not exist\n".repeat(30);
    let reasons = [
        "Unable to open connection:\nHost does not exist",
        long,
        lines.as_str(),
    ];
    for (width, height) in [(1180.0, 720.0), (420.0, 260.0)] {
        for scale in [1.0, 2.0] {
            for split in [false, true] {
                for reason in reasons {
                    let mut s = sample();
                    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
                    if split {
                        s.app.split_demo(b"");
                    }
                    s.app.demo_closed_reason(reason);
                    let mut h = Harness::builder()
                        .with_size(egui::vec2(width, height))
                        .with_pixels_per_point(scale)
                        .with_max_steps(8)
                        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
                    h.run_steps(6);
                    let window =
                        egui::Rect::from_min_size(egui::Pos2::ZERO, h.ctx.content_rect().size());
                    for name in ["Reconnect", "Try again", "Edit…", "Stop retrying", "Close"] {
                        for button in
                            h.query_all_by_role_and_label(egui::accesskit::Role::Button, name)
                        {
                            assert!(
                                window.contains_rect(button.rect()),
                                "{name} {:?} is outside {window:?} (scale {scale}, split {split}, \
                                 reason of {} bytes)",
                                button.rect(),
                                reason.len()
                            );
                        }
                    }
                    assert!(
                        h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Close")
                            .next()
                            .is_some(),
                        "no Close button (scale {scale}, split {split})"
                    );
                }
            }
        }
    }
}

#[test]
fn every_match_on_screen_is_marked_not_only_the_current_one() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab(
        "s",
        None,
        b"Gi1 unset\r\nGi2 up\r\nGi3 unset\r\nGi4 UNSET\r\n",
    );
    h.run_steps(3);
    h.state_mut().search_for_test("unset");
    assert_eq!(h.state().marked_matches_for_test(), 3);
}

/// The search bar says which match it is on and how many there are, says so when there are
/// none, and its buttons carry names.
#[test]
fn the_search_bar_counts_matches_and_names_its_buttons() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut()
        .add_demo_tab("s", None, b"up\r\ndown\r\nup\r\nup\r\n");
    h.run_steps(3);
    h.state_mut().search_for_test("up");
    h.run_steps(3);
    // Search starts from the newest output, so the last match comes first.
    h.get_by_label("3 of 3");
    h.get_by_label("Close search (Esc)");
    h.get_by_label("Previous match (Shift+Enter)").click();
    h.run_steps(3);
    h.get_by_label("2 of 3");
    h.get_by_label("Next match (Enter)").click();
    h.run_steps(3);
    h.get_by_label("3 of 3");
    h.get_by_label("Next match (Enter)").click();
    h.run_steps(3);
    h.get_by_label("1 of 3");
    h.state_mut().search_for_test("zzz");
    h.run_steps(3);
    h.get_by_label("No matches");
}

#[test]
fn the_search_shortcut_with_the_bar_open_keeps_it_open_and_takes_the_keyboard() {
    use egui_kittest::kittest::NodeT;
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab("s", None, b"up\r\n");
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut().search_for_test("up");
    h.run_steps(3);
    h.state().blur_search_for_test(&ctx);
    h.run_steps(2);
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::Search);
    h.run_steps(3);
    assert!(
        h.state().search_open_for_test(),
        "the shortcut closed the bar"
    );
    let field = h.get_by_label("Search scrollback");
    assert!(
        field.accesskit_node().is_focused(),
        "the box has no keyboard"
    );
}

#[test]
fn the_search_bar_never_covers_the_current_match() {
    use crate::terminal_view::search_bar_rect;
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab("s", None, b"");
    h.run_steps(3);
    // Text on the top row, out near the right edge of the window.
    h.state_mut().feed_focused_for_test(b"\x1b[1;100HE10");
    h.state_mut().search_for_test("E10");
    h.run_steps(3);
    let (bar, found) = h.state().search_rects_for_test();
    let (bar, found) = (bar.unwrap(), found.expect("a match on screen"));
    assert!(
        found.max.x > 864.0,
        "setup: the match is not at the right edge: {found:?}"
    );
    assert!(!bar.intersects(found), "bar {bar:?} covers match {found:?}");

    // In a pane narrower than the bar, the bar shrinks to fit inside it.
    let pane = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(200.0, 300.0));
    let narrow = search_bar_rect(pane, None);
    assert!(
        pane.contains_rect(narrow),
        "{narrow:?} spills out of {pane:?}"
    );
    // A match under the top bar sends it to the bottom of the pane.
    let top = search_bar_rect(pane, None);
    let moved = search_bar_rect(pane, Some(top));
    assert!(moved.min.y > top.min.y && pane.contains_rect(moved));
}

#[test]
fn file_browser_lists_entries_only_when_opened() {
    use crate::sftp_pane::SftpPane;
    use linecon_engine::sftp::{Attrs, DirEntry};
    let entry = |name: &str, permissions: u32, size: u64| DirEntry {
        name: name.into(),
        attrs: Attrs {
            size: Some(size),
            permissions: Some(permissions),
            modified: None,
        },
    };
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(2);
    assert!(
        h.query_by_label("Files").is_none(),
        "the browser must not show by default"
    );
    h.state_mut().demo_files(SftpPane::demo(
        "/home/netops",
        vec![
            entry("backups", 0o040755, 4096),
            entry("running-config.txt", 0o100644, 18_204),
            entry("c3750e-universalk9-mz.152-4.E10.bin", 0o100644, 26_214_400),
        ],
    ));
    h.run_steps(3);
    assert!(h.query_by_label("Files").is_some());
    assert!(h.query_by_label("running-config.txt").is_some());
    assert_eq!(
        h.get_by_label("Path").value().as_deref(),
        Some("/home/netops")
    );
    screenshot(&mut h, "files");
}

/// The legacy SSH server in a container of its own, removed on drop.
struct FilesServer {
    name: String,
    port: u16,
}

impl Drop for FilesServer {
    fn drop(&mut self) {
        let _ = std::process::Command::new("docker")
            .args(["rm", "-f", &self.name])
            .output();
    }
}

impl FilesServer {
    /// `None`, with a line saying so, where there is no container runtime.
    fn start(tag: &str) -> Option<Self> {
        let docker = |args: &[&str]| -> Option<String> {
            let out = std::process::Command::new("docker")
                .args(args)
                .output()
                .ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        };
        let context = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/docker/legacy-sshd"
        );
        let name = format!("linecon-{tag}-{}", std::process::id());
        let started =
            docker(&["build", "-q", "-t", "linecon-legacy-sshd", context]).and_then(|_| {
                docker(&[
                    "run",
                    "-d",
                    "--rm",
                    "--name",
                    &name,
                    "-P",
                    "linecon-legacy-sshd",
                ])
            });
        if started.is_none() {
            assert!(
                std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
                "Docker is required here"
            );
            eprintln!("SKIPPED: no container runtime");
            return None;
        }
        let mut server = Self { name, port: 0 };
        server.port = docker(&["port", &server.name, "2201"])
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .rsplit(':')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(1));
        Some(server)
    }

    /// A file browser on this server, connected and showing the home folder.
    fn browser(&self) -> crate::sftp_pane::SftpPane {
        let mut settings = linecon_engine::settings::Settings::ssh("127.0.0.1", self.port, "lab");
        settings.algorithms(&AlgorithmPolicy::legacy());
        let mut pane = crate::sftp_pane::SftpPane::open(
            settings,
            Some(std::sync::Arc::new(|| {
                Some(zeroize::Zeroizing::new("lab-password".to_string()))
            })),
            None,
            true,
            false,
            std::sync::Arc::new(|| {}),
        );
        browser_settles(&mut pane);
        assert_eq!(pane.current_path(), "/home/lab");
        pane
    }
}

/// Waits until the file browser has nothing left to do, accepting the host key on the way.
fn browser_settles(pane: &mut crate::sftp_pane::SftpPane) {
    use crate::sftp_pane::Question;
    let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(30));
    loop {
        assert!(patience.left(), "the browser never settled");
        let question = pane.state.lock().unwrap().question.clone();
        match question {
            Some(Question::HostKey(_)) => pane.answer_host_key(HostKeyVerdict::AcceptOnce),
            Some(Question::Prompt(p)) => panic!("asked despite a saved password: {p:?}"),
            None => {}
        }
        let s = pane.state.lock().unwrap();
        if !s.busy && (s.connected || s.error.is_some()) {
            assert_eq!(s.error, None);
            return;
        }
        drop(s);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Two tabs fetching files of the same name at the same time each keep their own.
#[test]
fn two_tabs_downloading_the_same_name_keep_both_files() {
    let Some(server) = FilesServer::start("two-tabs") else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("linecon-two-tabs-{}", std::process::id()));
    let into = dir.join("downloads");
    std::fs::create_dir_all(&into).unwrap();
    // Big enough that the first is still running when the second starts.
    let content = |byte: u8| vec![byte; 24 * 1024 * 1024];
    let mut tabs: Vec<_> = b"ab"
        .iter()
        .map(|&byte| {
            let mut pane = server.browser();
            let folder = char::from(byte).to_string();
            pane.mkdir(&folder);
            browser_settles(&mut pane);
            pane.list(&format!("/home/lab/{folder}"));
            browser_settles(&mut pane);
            let local = dir.join("startup.cfg");
            std::fs::write(&local, content(byte)).unwrap();
            pane.upload(&local);
            browser_settles(&mut pane);
            pane
        })
        .collect();
    for pane in &tabs {
        pane.download("startup.cfg", &into);
    }
    for pane in &mut tabs {
        browser_settles(pane);
    }
    let mut saved: Vec<Vec<u8>> = std::fs::read_dir(&into)
        .unwrap()
        .map(|f| std::fs::read(f.unwrap().path()).unwrap())
        .collect();
    saved.sort();
    assert_eq!(saved.len(), 2, "a download was lost");
    assert!(saved[0] == content(b'a'), "the first file is not whole");
    assert!(saved[1] == content(b'b'), "the second file is not whole");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The worker end to end: connect on the session's settings, then move a file
/// each way using the same calls the panel makes.
#[test]
fn file_browser_moves_files_against_the_legacy_server() {
    let Some(server) = FilesServer::start("files") else {
        return;
    };
    let mut pane = server.browser();
    let wait_idle = browser_settles;

    let dir = std::env::temp_dir().join(format!("linecon-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let local = dir.join("config.bin");
    let content: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&local, &content).unwrap();
    pane.upload(&local);
    wait_idle(&mut pane);
    assert!(pane.would_overwrite(&local));

    let downloads = dir.join("downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    // Twice, so the second gets a fresh name rather than replacing the first.
    pane.download("config.bin", &downloads);
    wait_idle(&mut pane);
    pane.download("config.bin", &downloads);
    wait_idle(&mut pane);
    assert!(std::fs::read(downloads.join("config.bin")).unwrap() == content);
    assert!(std::fs::read(downloads.join("config (1).bin")).unwrap() == content);
    assert!(!downloads.join("config.bin.part").exists());

    // Asked for twice before the first has started, both are kept.
    let both = dir.join("both");
    std::fs::create_dir_all(&both).unwrap();
    pane.download("config.bin", &both);
    pane.download("config.bin", &both);
    // The browser shows as idle between the two, so wait for what comes after them.
    pane.mkdir("after");
    let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(30));
    while !pane
        .state
        .lock()
        .unwrap()
        .entries
        .iter()
        .any(|e| e.name == "after")
    {
        assert!(patience.left(), "the downloads never finished");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    wait_idle(&mut pane);
    assert!(std::fs::read(both.join("config.bin")).unwrap() == content);
    assert!(
        both.join("config (1).bin").exists(),
        "the second download replaced the first"
    );

    // A folder with a file and a nested folder with a file comes down whole.
    pane.mkdir("tree");
    wait_idle(&mut pane);
    pane.list("/home/lab/tree");
    wait_idle(&mut pane);
    pane.upload(&local);
    wait_idle(&mut pane);
    pane.mkdir("sub");
    wait_idle(&mut pane);
    pane.list("/home/lab/tree/sub");
    wait_idle(&mut pane);
    pane.upload(&local);
    wait_idle(&mut pane);
    pane.list("/home/lab");
    wait_idle(&mut pane);
    pane.download_folder("tree", &downloads);
    wait_idle(&mut pane);
    assert!(std::fs::read(downloads.join("tree/config.bin")).unwrap() == content);
    assert!(std::fs::read(downloads.join("tree/sub/config.bin")).unwrap() == content);
    assert_eq!(
        pane.state
            .lock()
            .unwrap()
            .info
            .as_deref()
            .map(|i| i.starts_with("Saved 2 files")),
        Some(true)
    );

    pane.delete("config.bin", false);
    wait_idle(&mut pane);
    assert!(!pane.would_overwrite(&local));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Access set in the window is what the agent server enforces, and it is off
/// until granted.
#[test]
fn agent_access_is_off_until_granted_pane_by_pane() {
    use crate::mcp::{handle, Access};
    use serde_json::json;
    let mut s = sample();
    assert!(
        !s.app.config.mcp_enabled,
        "the server must be off by default"
    );
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let host = s.app.agent_host();
    let mut h = harness(s.app);
    h.run_steps(2);
    let call = |host: &dyn crate::mcp::Host, name: &str, arguments: serde_json::Value| {
        handle(
            host,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments } }),
        )
        .unwrap()["result"]
            .clone()
    };
    // Off: nothing is shared with the server at all.
    assert_eq!(
        call(host.as_ref(), "list_sessions", json!({}))["content"][0]["text"],
        "[]"
    );

    h.state_mut().config.mcp_enabled = true;
    h.run_steps(2);
    // On, but this pane has not been granted.
    assert_eq!(
        call(host.as_ref(), "list_sessions", json!({}))["content"][0]["text"],
        "[]"
    );

    h.state_mut().set_focused_agent_access(Access::Read);
    h.run_steps(2);
    let listed = call(host.as_ref(), "list_sessions", json!({}));
    let text = listed["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("core-sw1") && text.contains("read"), "{text}");
    let id = serde_json::from_str::<serde_json::Value>(text).unwrap()[0]["session"]
        .as_u64()
        .unwrap();
    let screen = call(host.as_ref(), "read_screen", json!({ "session": id }));
    assert!(screen["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("show version"));
    screenshot(&mut h, "agent");

    // Withdrawing access takes effect, and stopping the server clears everything.
    h.state_mut().set_focused_agent_access(Access::None);
    h.run_steps(2);
    assert_eq!(
        call(host.as_ref(), "list_sessions", json!({}))["content"][0]["text"],
        "[]"
    );
    h.state_mut().set_focused_agent_access(Access::Control);
    h.state_mut().config.mcp_enabled = false;
    h.run_steps(2);
    assert_eq!(
        call(host.as_ref(), "list_sessions", json!({}))["content"][0]["text"],
        "[]"
    );
}

/// Agent access has a switch in Settings, shows a steady mark while it is on, and no
/// pane claims an agent can see it once it is off (#257, #258, #261).
#[test]
fn agent_access_has_a_switch_a_mark_and_no_stale_pane_label() {
    use crate::mcp::Access;
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.inspect_root_for_test();
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h.query_by_label("Agent access on").is_none());
    let switch = h.get_by_label("Allow agent access");
    switch.scroll_to_me();
    h.run_steps(2);
    h.get_by_label("Allow agent access").click();
    h.run_steps(3);
    assert!(h.state().config.mcp_enabled);
    h.get_by_label("Agent access on");
    h.state_mut().set_focused_agent_access(Access::Read);
    assert_eq!(
        h.state().focused_agent_mark_for_test(),
        Some("agent can read this")
    );

    // The mark offers to turn it off again, and the pane stops claiming anything.
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().settings_open_for_test().is_none());
    h.get_by_label("Agent access on").click();
    h.run_steps(5);
    h.get_by_label("Turn off").click();
    h.run_steps(3);
    assert!(!h.state().config.mcp_enabled);
    assert!(h.query_by_label("Agent access on").is_none());
    assert_eq!(h.state().focused_agent_mark_for_test(), None);
}

/// The palette entry says whether agent access is on (#257).
#[test]
fn the_agent_access_palette_entry_says_whether_it_is_on() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let hint = |app: &crate::app::App| {
        app.palette_hints_for_test()
            .into_iter()
            .find(|(label, _)| label.starts_with("Agent access: "))
            .unwrap()
            .1
    };
    assert_eq!(hint(&s.app), "off");
    s.app.config.mcp_enabled = true;
    assert_eq!(hint(&s.app), "on");
}

/// The agent notice is a marker on the tab, and nothing is painted over the terminal's text.
#[test]
fn the_agent_notice_never_covers_terminal_text() {
    fn painted(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| painted(s, out)),
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            _ => {}
        }
    }
    use crate::mcp::Access;
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app
        .add_demo_tab("edge-rtr1", Some(s.core_sw), SHOW_VERSION);
    s.app.config.mcp_enabled = true;
    let mut h = harness(s.app);
    h.state_mut().set_focused_agent_access(Access::Read);
    h.run_steps(3);
    let mut texts = Vec::new();
    for clipped in &h.output().shapes {
        painted(&clipped.shape, &mut texts);
    }
    assert!(
        !texts.iter().any(|t| t.starts_with("agent can")),
        "the notice is painted in the pane: {texts:?}"
    );
    // It stays visible, in the tab.
    h.get_by_label("agent");
}

/// A tab says an agent can read or type in it, and the palette marks the pane's level
/// (#259, #262).
#[test]
fn tabs_and_the_palette_show_the_agent_access_level() {
    use crate::mcp::Access;
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app
        .add_demo_tab("edge-rtr1", Some(s.core_sw), SHOW_VERSION);
    s.app.config.mcp_enabled = true;
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h.query_by_label("agent").is_none());
    // Tab 0 is not the one in front, and still carries the mark.
    h.state_mut().set_active_tab_for_test(0);
    h.state_mut().set_focused_agent_access(Access::Control);
    h.state_mut().set_active_tab_for_test(1);
    h.run_steps(3);
    assert_eq!(h.state().tab_agent_level_for_test(0), Access::Control);
    assert_eq!(h.state().tab_agent_level_for_test(1), Access::None);
    h.get_by_label("agent");
    // This pane has none, and the list says so.
    let current = |h: &Harness<'_, App>| -> Vec<String> {
        h.state()
            .palette_hints_for_test()
            .into_iter()
            .filter(|(l, hint)| l.starts_with("Agent access for") && hint.starts_with("current"))
            .map(|(l, _)| l)
            .collect()
    };
    assert_eq!(current(&h), ["Agent access for this pane: none"]);
    h.state_mut().set_focused_agent_access(Access::Ask);
    assert_eq!(current(&h), ["Agent access for this pane: ask"]);
    // Off, nothing is marked.
    h.state_mut().config.mcp_enabled = false;
    h.run_steps(3);
    assert_eq!(h.state().tab_agent_level_for_test(0), Access::None);
}

/// Window chrome meets WCAG AA on every theme it can appear on.
#[test]
fn chrome_text_meets_contrast_minimums_on_every_theme() {
    use crate::style::{color, contrast, Chrome};
    for t in crate::themes::builtin() {
        let c = Chrome::from_theme(&t);
        let plain = [
            ("terminal", color(t.background)),
            ("sidebar", c.sidebar),
            ("card", c.raised),
            ("hover", c.hover),
        ];
        for (bg_name, bg) in plain {
            for (name, fg) in [
                ("text", c.text),
                ("muted", c.muted),
                ("accent", c.accent),
                ("danger", c.danger),
                ("success", c.success),
                ("warning", c.warning),
            ] {
                let ratio = contrast(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{}: {name} on {bg_name} is {ratio:.1}:1",
                    t.name
                );
            }
        }
        for (bg_name, bg) in [("button", c.control), ("selected row", c.selected)] {
            let ratio = contrast(c.text, bg);
            assert!(
                ratio >= 4.5,
                "{}: text on {bg_name} is {ratio:.1}:1",
                t.name
            );
        }
    }
}

/// Every control is big enough to hit, by the WCAG 2.2 AA minimum of 24 points.
#[test]
fn controls_meet_the_minimum_target_size() {
    use egui_kittest::kittest::NodeT;
    let mut s = sample();
    let folder = s.app.config.ancestors(s.core_sw).unwrap()[0].id;
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.add_demo_tab("second", None, TOP);
    s.app.inspect(s.core_sw);
    let _ = folder;
    let mut h = harness(s.app);
    h.run_steps(3);
    // The harness renders at 2x and reports physical pixels.
    const MINIMUM: f64 = 24.0 * 2.0;
    let mut small = Vec::new();
    let mut checked = 0;
    for node in h.root().children_recursive() {
        let n = node.accesskit_node();
        let Some(r) = n.bounding_box() else { continue };
        let role = format!("{:?}", n.role());
        if !matches!(
            role.as_str(),
            "Button" | "TextInput" | "CheckBox" | "ComboBox" | "SpinButton"
        ) {
            continue;
        }
        checked += 1;
        if r.width() < MINIMUM || r.height() < MINIMUM {
            small.push(format!(
                "{role} {:?} {:.0}x{:.0}",
                n.label().unwrap_or_default(),
                r.width() / 2.0,
                r.height() / 2.0
            ));
        }
    }
    assert!(checked > 10, "only found {checked} controls");
    assert!(small.is_empty(), "too small:\n{}", small.join("\n"));
}

#[test]
fn moving_to_a_field_selects_its_text_so_typing_replaces_it() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    let host = h
        .query_all_by_role(egui::accesskit::Role::TextInput)
        .find(|n| n.value().as_deref() == Some("10.20.0.2"));
    host.expect("the host field").focus();
    h.run_steps(3);
    let target = h
        .query_all_by_role(egui::accesskit::Role::TextInput)
        .find(|n| n.value().as_deref() == Some("10.20.0.2"));
    target.expect("the host field").type_text("sw9");
    h.run_steps(3);
    let session = h.state().config.session(id).unwrap();
    assert_eq!(
        session.target.host, "sw9",
        "typing should replace, not add to, the old value"
    );
}

#[derive(Default)]
struct MemoryStore(std::collections::HashMap<String, String>);

impl linecon_config::secrets::SecretStore for MemoryStore {
    fn get(
        &self,
        key: &str,
    ) -> Result<Option<zeroize::Zeroizing<String>>, linecon_config::secrets::SecretError> {
        Ok(self.0.get(key).map(|v| zeroize::Zeroizing::new(v.clone())))
    }
    fn set(&mut self, key: &str, value: &str) -> Result<(), linecon_config::secrets::SecretError> {
        self.0.insert(key.to_string(), value.to_string());
        Ok(())
    }
    fn remove(&mut self, key: &str) -> Result<(), linecon_config::secrets::SecretError> {
        self.0.remove(key);
        Ok(())
    }
}

#[test]
fn a_login_is_saved_once_the_device_accepts_it() {
    let mut s = sample();
    s.app.use_vault(Box::<MemoryStore>::default());
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_remember(Some("netops"), Some("hunter2"));
    let id = s.core_sw;
    let mut h = harness(s.app);
    h.run_steps(2);
    let app = h.state();
    let identity = app
        .config
        .resolve(id)
        .unwrap()
        .identity(&app.config)
        .unwrap()
        .clone();
    assert_eq!(identity.username, "netops");
    assert!(identity.has_password);
    assert_eq!(
        app.vault_get(&identity.secret_key()).as_deref(),
        Some("hunter2")
    );
    // The secret must not reach the config file.
    assert!(!toml_of(app).contains("hunter2"));
}

fn toml_of(app: &App) -> String {
    let dir = std::env::temp_dir().join(format!(
        "linecon-toml-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let path = dir.join("c.toml");
    linecon_config::save(&path, &app.config).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    text
}

#[test]
fn a_rejected_login_is_not_saved() {
    let mut s = sample();
    s.app.use_vault(Box::<MemoryStore>::default());
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_remember(Some("netops"), Some("wrong"));
    s.app.demo_close_focused_connection();
    let id = s.core_sw;
    let identities = s.app.config.identities.len();
    let mut h = harness(s.app);
    h.run_steps(2);
    let app = h.state();
    assert_eq!(app.config.identities.len(), identities);
    assert!(app
        .config
        .resolve(id)
        .unwrap()
        .identity(&app.config)
        .is_none());
}

#[test]
fn remembering_a_quick_connection_saves_it_as_a_session() {
    let mut s = sample();
    s.app.use_vault(Box::<MemoryStore>::default());
    s.app.add_demo_tab("kaiju", None, b"");
    s.app
        .demo_set_settings(linecon_engine::settings::Settings::ssh(
            "kaiju", 22, "tonhe",
        ));
    s.app.demo_remember(None, Some("pw"));
    let mut h = harness(s.app);
    h.run_steps(2);
    let app = h.state();
    let id = app
        .focused_session()
        .expect("the pane now belongs to a saved session");
    assert_eq!(app.config.session(id).unwrap().target.host, "kaiju");
    let identity = app
        .config
        .resolve(id)
        .unwrap()
        .identity(&app.config)
        .unwrap()
        .clone();
    assert_eq!(identity.username, "tonhe");
    assert_eq!(app.vault_get(&identity.secret_key()).as_deref(), Some("pw"));
}

#[test]
fn logins_can_be_made_and_edited_from_the_session_itself() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(
        h.query_by_label("Connect").is_some(),
        "no way to connect from the editor"
    );
    h.get_by_label("Add login").click();
    h.run_steps(3);
    assert!(h
        .state()
        .config
        .resolve(id)
        .unwrap()
        .identity(&h.state().config)
        .is_some());
    assert!(h.query_by_label("Username").is_some());
    assert!(h.query_by_label("Save password").is_some());
    screenshot(&mut h, "login");
}

#[test]
fn deleting_asks_first() {
    let mut s = sample();
    s.app.ask_delete_first_folder();
    let folder = s.app.config.nodes[0].id();
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(
        h.state().config.find(folder).is_some(),
        "deleted without asking"
    );
    assert!(h.query_by_label("Keep").is_some());
    h.get_by_label("Keep").click();
    h.run_steps(3);
    assert!(h.state().config.find(folder).is_some());
}

/// Closing a dead session from its card used to overwrite another tab's layout
/// with the closed pane, leaving a blank tab that could not be closed.
#[test]
fn closing_a_disconnected_tab_leaves_the_others_intact() {
    let mut s = sample();
    s.app.add_demo_tab("first", None, b"first tab text");
    s.app.add_demo_tab("second", None, b"second tab text");
    s.app.add_demo_tab("third", None, b"third tab text");
    s.app.demo_close_focused_connection();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 2);
    assert_eq!(h.state().pane_count(), 2);
    h.state().assert_tabs_consistent();
    assert!(h.state().focused_screen_contains("tab text"));

    // Closing everything that is left also works, down to none.
    h.state_mut().close_focused();
    h.run_steps(2);
    h.state().assert_tabs_consistent();
    h.state_mut().close_focused();
    h.run_steps(2);
    assert_eq!(h.state().tab_count(), 0);
}

#[test]
fn a_tab_pointing_at_a_missing_pane_repairs_itself() {
    let mut s = sample();
    s.app.add_demo_tab("first", None, b"");
    s.app.add_demo_tab("second", None, b"");
    s.app.break_a_tab_for_test();
    let mut h = harness(s.app);
    h.run_steps(2);
    assert_eq!(h.state().tab_count(), 1);
}

fn password_prompt_harness(jump: bool) -> Harness<'static, App> {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    if jump {
        s.app.set_focused_jump_host_for_test();
    }
    s.app.demo_pending(Pending::Prompt(Prompt {
        name: None,
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "admin@sw1's password: ".into(),
            echo: false,
            hover: None,
        }],
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    h
}

#[test]
fn a_hidden_prompt_field_has_a_show_button_that_flips() {
    let mut h = password_prompt_harness(false);
    h.get_by_label("Show password").click();
    h.run_steps(3);
    assert!(h.query_by_label("Show password").is_none());
    h.get_by_label("Hide password").click();
    h.run_steps(3);
    h.get_by_label("Show password");
}

/// A hidden field says so when Caps Lock is on while it has the keyboard, and not otherwise (#469).
#[test]
fn a_hidden_prompt_field_warns_when_caps_lock_is_on() {
    let mut h = password_prompt_harness(false);
    h.run_steps(3);
    assert!(h.query_by_label("Caps Lock is on").is_none());
    let _caps = crate::caps_lock::Forced::on();
    h.run_steps(3);
    let warned = h.query_by_label("Caps Lock is on").is_some();
    // Shown text is not hidden, so it needs no warning.
    h.get_by_label("Show password").click();
    h.run_steps(3);
    let warned_shown = h.query_by_label("Caps Lock is on").is_some();
    assert!(warned, "no warning with Caps Lock on");
    assert!(!warned_shown, "a warning over text that is on show");
}

#[test]
fn the_show_button_goes_back_to_hidden_after_the_prompt_closes() {
    let mut h = password_prompt_harness(false);
    h.get_by_label("Show password").click();
    h.run_steps(3);
    h.get_by_label("Hide password");
    h.state_mut().clear_focused_pending_for_test();
    h.run_steps(3);
    assert!(h.query_by_label("Hide password").is_none());
    h.state_mut().demo_pending(Pending::Prompt(Prompt {
        name: None,
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "admin@sw1's password: ".into(),
            echo: false,
            hover: None,
        }],
    }));
    h.run_steps(3);
    h.get_by_label("Show password");
}

#[test]
fn an_echoed_prompt_field_has_no_show_button() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::Prompt(Prompt {
        name: None,
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "login: ".into(),
            echo: true,
            hover: None,
        }],
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h.query_by_label("Show password").is_none());
}

#[test]
fn a_wrong_key_passphrase_is_an_error_apart_from_the_help_text() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::Prompt(Prompt {
        name: Some("SSH key passphrase".into()),
        instruction: Some("This key is protected by a passphrase.".into()),
        from_server: false,
        error: Some("That passphrase does not open this key.".into()),
        fields: vec![PromptField {
            text: "Passphrase".into(),
            echo: false,
            hover: None,
        }],
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label_contains("This key is protected by a passphrase.");
    h.get_by_label_contains("That passphrase does not open this key.");
}

#[test]
fn a_prompt_through_a_jump_host_says_why_the_saved_password_is_not_used() {
    let h = password_prompt_harness(true);
    h.get_by_label_contains("Saved passwords are not used through a jump host");
    assert!(h.query_by_label("Remember this login").is_none());
}

#[test]
fn a_prompt_without_a_jump_host_has_no_jump_host_line() {
    let h = password_prompt_harness(false);
    assert!(h.query_by_label_contains("through a jump host").is_none());
    h.get_by_label("Remember this login");
}

/// core-sw1 with a saved login that uses a key file, its pane open on a prompt.
fn key_login_harness(
    prompt: Prompt,
    key_file: &str,
    setup: impl FnOnce(&mut App),
) -> Harness<'static, App> {
    let mut s = sample();
    let who = s.app.config.add_identity("lab", "lab");
    s.app.config.identity_mut(who).unwrap().key_file = key_file.into();
    s.app.config.settings.identity = Some(who);
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    setup(&mut s.app);
    s.app.demo_pending(Pending::Prompt(prompt));
    let mut h = harness(s.app);
    h.run_steps(3);
    h
}

fn converted_key_prompt() -> Prompt {
    Prompt {
        name: Some("SSH key passphrase".into()),
        instruction: Some(
            "The key id_ed25519 for lab@10.20.0.2 is protected by a passphrase.".into(),
        ),
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "Passphrase".into(),
            echo: false,
            hover: None,
        }],
    }
}

fn putty_key_prompt() -> Prompt {
    Prompt {
        name: Some("SSH key passphrase".into()),
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "Passphrase for key \"lab@bench\": ".into(),
            echo: false,
            hover: None,
        }],
    }
}

/// The key prompt's label is short; hovering it shows the whole path (#468).
#[test]
fn the_key_prompt_label_shows_the_full_key_path_on_hover() {
    let mut prompt = converted_key_prompt();
    prompt.fields[0].hover = Some("/home/sam/.ssh/keys/lab/id_ed25519".into());
    let mut h = key_login_harness(prompt, "/keys/id_ed25519", |_| {});
    assert!(h
        .query_by_label_contains("/home/sam/.ssh/keys/lab/id_ed25519")
        .is_none());
    // The label is the one node with this value that is not the field itself.
    h.get_all_by_value("Passphrase").next().unwrap().hover();
    h.run_steps(8);
    h.get_by_label_contains("/home/sam/.ssh/keys/lab/id_ed25519");
}

/// PuTTY's own wording puts the whole path in the label. The card shows "Passphrase" and keeps
/// the path for hover, in the terminal and in the file browser alike (#312).
#[test]
fn a_putty_key_prompt_gets_the_short_label_and_the_path_on_hover() {
    let mut h = key_login_harness(putty_key_prompt(), "/keys/id_ed25519", |_| {});
    assert!(h.query_by_label_contains("Passphrase for key").is_none());
    assert!(h.query_by_label_contains("lab@bench").is_none());
    h.get_all_by_value("Passphrase").next().unwrap().hover();
    h.run_steps(8);
    h.get_by_label("lab@bench");
}

fn is_ticked(h: &Harness<'_, App>, label: &str) -> bool {
    use egui_kittest::kittest::NodeT;
    h.get_by_label(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

#[test]
fn a_key_prompt_offers_to_remember_the_passphrase_unticked() {
    for prompt in [converted_key_prompt(), putty_key_prompt()] {
        let h = key_login_harness(prompt, "/keys/id_ed25519", |_| {});
        assert!(!is_ticked(&h, "Remember this passphrase"));
        assert!(h.query_by_label("Remember this login").is_none());
    }
}

#[test]
fn a_key_prompt_through_a_jump_host_does_not_offer_to_remember() {
    let h = key_login_harness(converted_key_prompt(), "/keys/id_ed25519", |app| {
        app.set_focused_jump_host_for_test()
    });
    assert!(h.query_by_label("Remember this passphrase").is_none());
}

#[test]
fn a_quick_connect_key_prompt_does_not_offer_to_remember() {
    let h = key_login_harness(converted_key_prompt(), "/keys/id_ed25519", |app| {
        app.mark_focused_quick_for_test()
    });
    assert!(h.query_by_label("Remember this passphrase").is_none());
}

#[test]
fn a_key_prompt_for_a_login_without_a_key_file_does_not_offer_to_remember() {
    let h = key_login_harness(putty_key_prompt(), "", |_| {});
    assert!(h.query_by_label("Remember this passphrase").is_none());
}

#[test]
fn a_password_prompt_offers_the_login_not_the_passphrase() {
    let password = Prompt {
        name: None,
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "lab@10.20.0.2's password: ".into(),
            echo: false,
            hover: None,
        }],
    };
    let h = key_login_harness(password, "/keys/id_ed25519", |_| {});
    h.get_by_label("Remember this login");
    assert!(h.query_by_label("Remember this passphrase").is_none());
}

fn lab_login(app: &App) -> linecon_config::Identity {
    app.config
        .identities
        .iter()
        .find(|i| i.name == "lab")
        .unwrap()
        .clone()
}

/// Answers the key prompt on screen, ticking the box first when asked to.
fn answer_key_prompt(h: &mut Harness<'static, App>, passphrase: &str, tick: bool) {
    if tick {
        h.get_by_label("Remember this passphrase").click();
        h.run_steps(2);
    }
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text(passphrase);
    h.run_steps(2);
    h.get_by_label("Continue").click();
    h.run_steps(3);
}

#[test]
fn a_ticked_key_passphrase_is_saved_once_the_session_connects() {
    let mut h = key_login_harness(converted_key_prompt(), "/keys/id_ed25519", |app| {
        app.use_vault(Box::<MemoryStore>::default())
    });
    answer_key_prompt(&mut h, "sesame", true);
    let app = h.state();
    let login = lab_login(app);
    assert!(login.has_key_passphrase);
    assert_eq!(
        app.vault_get(&login.key_passphrase_secret_key()).as_deref(),
        Some("sesame")
    );
    // The password entry is a separate thing and is left alone.
    assert!(!login.has_password);
    assert!(app.vault_get(&login.secret_key()).is_none());
    // Reconnecting this pane uses what was just saved.
    assert!(app.focused_spec_has_key_passphrase_for_test());
    assert!(!toml_of(app).contains("sesame"));
}

#[test]
fn an_unticked_key_passphrase_is_not_saved() {
    let mut h = key_login_harness(converted_key_prompt(), "/keys/id_ed25519", |app| {
        app.use_vault(Box::<MemoryStore>::default())
    });
    answer_key_prompt(&mut h, "sesame", false);
    let app = h.state();
    let login = lab_login(app);
    assert!(!login.has_key_passphrase);
    assert!(app.vault_get(&login.key_passphrase_secret_key()).is_none());
}

#[test]
fn a_key_passphrase_is_not_saved_when_the_session_fails_first() {
    let mut s = sample();
    s.app.use_vault(Box::<MemoryStore>::default());
    let who = s.app.config.add_identity("lab", "lab");
    s.app.config.identity_mut(who).unwrap().key_file = "/keys/id_ed25519".into();
    s.app.config.settings.identity = Some(who);
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_remember_key("wrong");
    s.app.demo_close_focused_connection();
    let mut h = harness(s.app);
    h.run_steps(3);
    // Reconnecting after the failure must not save the old answer either.
    h.state_mut().set_focused_live_for_test(true);
    h.run_steps(3);
    let app = h.state();
    let login = lab_login(app);
    assert!(!login.has_key_passphrase);
    assert!(app.vault_get(&login.key_passphrase_secret_key()).is_none());
}

/// A login whose saved key passphrase is "old", and a card asking again because it failed.
fn stale_key_harness() -> Harness<'static, App> {
    key_login_harness(converted_key_prompt(), "/keys/id_ed25519", |app| {
        use linecon_config::secrets::SecretStore;
        let who = app.config.settings.identity.unwrap();
        let login = app.config.identity_mut(who).unwrap();
        login.has_key_passphrase = true;
        let mut store = MemoryStore::default();
        store
            .set(&login.key_passphrase_secret_key(), "old")
            .unwrap();
        app.use_vault(Box::new(store));
        app.demo_saved_key_failed();
    })
}

#[test]
fn a_saved_key_passphrase_that_failed_asks_again_with_the_box_ticked() {
    use egui_kittest::kittest::NodeT;
    let h = stale_key_harness();
    h.get_by_label("The saved passphrase did not open the key.");
    assert_eq!(
        h.get_by_label("Remember this passphrase")
            .accesskit_node()
            .toggled(),
        Some(egui::accesskit::Toggled::True)
    );
}

#[test]
fn a_new_key_passphrase_replaces_the_one_that_failed() {
    let mut h = stale_key_harness();
    answer_key_prompt(&mut h, "new", false);
    let app = h.state();
    let login = lab_login(app);
    assert!(login.has_key_passphrase);
    assert_eq!(
        app.vault_get(&login.key_passphrase_secret_key()).as_deref(),
        Some("new")
    );
}

#[test]
fn unticking_after_a_failed_key_passphrase_keeps_the_old_one() {
    let mut h = stale_key_harness();
    answer_key_prompt(&mut h, "new", true);
    let app = h.state();
    let login = lab_login(app);
    assert!(login.has_key_passphrase);
    assert_eq!(
        app.vault_get(&login.key_passphrase_secret_key()).as_deref(),
        Some("old")
    );
}

#[test]
fn cancelling_after_a_failed_key_passphrase_keeps_the_old_one() {
    let mut h = stale_key_harness();
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    let app = h.state();
    let login = lab_login(app);
    assert!(login.has_key_passphrase);
    assert_eq!(
        app.vault_get(&login.key_passphrase_secret_key()).as_deref(),
        Some("old")
    );
}

/// A secret store that refuses every write.
#[derive(Default)]
struct ReadOnlyStore;

impl linecon_config::secrets::SecretStore for ReadOnlyStore {
    fn get(
        &self,
        _key: &str,
    ) -> Result<Option<zeroize::Zeroizing<String>>, linecon_config::secrets::SecretError> {
        Ok(None)
    }
    fn set(
        &mut self,
        _key: &str,
        _value: &str,
    ) -> Result<(), linecon_config::secrets::SecretError> {
        Err(linecon_config::secrets::SecretError::Unavailable(
            "the store is read-only".into(),
        ))
    }
    fn remove(&mut self, _key: &str) -> Result<(), linecon_config::secrets::SecretError> {
        Ok(())
    }
}

#[test]
fn a_key_passphrase_the_store_refuses_is_reported_and_not_marked() {
    let mut h = key_login_harness(converted_key_prompt(), "/keys/id_ed25519", |app| {
        app.use_vault(Box::<ReadOnlyStore>::default())
    });
    answer_key_prompt(&mut h, "sesame", true);
    let app = h.state();
    assert!(!lab_login(app).has_key_passphrase);
    let error = app.error_for_test().expect("the failure is shown");
    assert!(
        error.starts_with("Could not save the passphrase:"),
        "{error}"
    );
}

#[test]
fn enter_answers_the_password_prompt() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::Prompt(Prompt {
        name: None,
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "admin@sw1's password: ".into(),
            echo: false,
            hover: None,
        }],
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("secret");
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(
        h.state().focused_pending_is_none(),
        "Enter did not answer the prompt"
    );
}

/// An Enter that arrives with the question is held back; the next one answers (#800).
#[test]
fn an_enter_pressed_as_the_password_prompt_appears_keeps_what_was_typed() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    // Each queued event takes a step, so short steps keep the typing inside the first moment.
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 720.0))
        .with_step_dt(0.05)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(3);
    h.state_mut().demo_pending(Pending::Prompt(Prompt {
        name: None,
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "admin@sw1's password: ".into(),
            echo: false,
            hover: None,
        }],
    }));
    h.run_steps(1);
    let typed = |h: &Harness<'_, App>| {
        h.get_by_role(egui::accesskit::Role::PasswordInput)
            .value()
            .map_or(0, |value| value.chars().count())
    };
    h.event(egui::Event::Text("secret".into()));
    h.key_press(egui::Key::Enter);
    h.run_steps(1);
    assert!(
        !h.state().focused_pending_is_none(),
        "an Enter in the first moment answered the prompt"
    );
    assert_eq!(typed(&h), 6, "the typed password left the field");

    h.run_steps(12);
    assert!(!h.state().focused_pending_is_none());
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(
        h.state().focused_pending_is_none(),
        "a later Enter did not answer the prompt"
    );
}

/// A prompt in a narrow split pane fits the pane or the window, and can be answered (#212).
#[test]
fn a_prompt_in_a_narrow_split_pane_fits_the_window() {
    for left in [true, false] {
        let mut s = sample();
        s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
        s.app.split_demo(b"");
        let mut h = Harness::builder()
            .with_size(egui::vec2(560.0, 380.0))
            .with_pixels_per_point(2.0)
            .with_max_steps(8)
            .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
        h.run_steps(3);
        let mut panes = h.state().window_pane_rects_for_test(0);
        panes.sort_by(|a, b| a.1.min.x.total_cmp(&b.1.min.x));
        let (id, pane) = if left { panes[0] } else { panes[1] };
        h.state_mut().demo_pending_on(
            id,
            Pending::Prompt(Prompt {
                name: None,
                instruction: None,
                from_server: false,
                error: None,
                fields: vec![PromptField {
                    text: "admin@sw1's password: ".into(),
                    echo: false,
                    hover: None,
                }],
            }),
        );
        h.run_steps(3);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560.0, 380.0));
        let field = h.get_by_role(egui::accesskit::Role::PasswordInput).rect();
        let button = h.get_by_label("Continue").rect();
        let card = field.union(button);
        assert!(
            pane.contains_rect(card) || screen.shrink(10.0).contains_rect(card),
            "card {card:?} is neither inside its pane {pane:?} nor inside the window with a margin"
        );
        h.get_by_role(egui::accesskit::Role::PasswordInput)
            .type_text("secret");
        h.run_steps(1);
        h.get_by_label("Continue").click();
        h.run_steps(3);
        assert!(
            h.state().pane_pending_is_none_for_test(id),
            "Continue could not be clicked (left pane: {left})"
        );
    }
}

/// Two narrow split panes asking at once draw their cards on the same spot of the window.
/// Both questions can still be answered, one after the other (#212).
#[test]
fn two_narrow_panes_asking_at_once_can_both_be_answered() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.split_demo(b"");
    let mut h = Harness::builder()
        .with_size(egui::vec2(560.0, 380.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(3);
    let mut panes = h.state().window_pane_rects_for_test(0);
    panes.sort_by(|a, b| a.1.min.x.total_cmp(&b.1.min.x));
    let ids = [panes[0].0, panes[1].0];
    for id in ids {
        h.state_mut().demo_pending_on(
            id,
            Pending::Prompt(Prompt {
                name: None,
                instruction: None,
                from_server: false,
                error: None,
                fields: vec![PromptField {
                    text: "admin@sw1's password: ".into(),
                    echo: false,
                    hover: None,
                }],
            }),
        );
    }
    h.run_steps(3);
    for round in 0..2 {
        let open = ids
            .iter()
            .filter(|id| !h.state().pane_pending_is_none_for_test(**id))
            .count();
        assert_eq!(open, 2 - round, "round {round}");
        let buttons = h.query_all_by_label("Continue").count();
        assert!(buttons >= 1, "no Continue button in round {round}");
        let button = h
            .query_all_by_label("Continue")
            .last()
            .expect("a button")
            .rect();
        // The card drawn last is the one in front, so it is the one a click reaches.
        h.hover_at(button.center());
        h.run_steps(1);
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: button.center(),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: button.center(),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(3);
        let left = ids
            .iter()
            .filter(|id| !h.state().pane_pending_is_none_for_test(**id))
            .count();
        assert_eq!(
            left,
            1 - round,
            "a click answered one question (round {round})"
        );
    }
}

fn listening_peer() -> u16 {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            std::thread::spawn(move || {
                let mut buf = [0u8; 64];
                while matches!(stream.read(&mut buf), Ok(n) if n > 0) {}
            });
        }
    });
    port
}

/// Steps until `done`, for about 3 s of an idle engine. Every session in the test run
/// shares one engine thread, so while another test holds it the patience starts again.
fn settle(h: &mut Harness<'_, App>, done: impl Fn(&App) -> bool) -> bool {
    let mut steps = 0;
    let mut probed = std::time::Instant::now();
    while steps < 300 {
        h.step();
        if done(h.state()) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        steps += 1;
        if probed.elapsed() >= std::time::Duration::from_millis(100) {
            if crate::test_wait::engine_was_busy() {
                steps = 0;
            }
            probed = std::time::Instant::now();
        }
    }
    false
}

#[test]
fn settle_waits_while_another_test_holds_the_engine() {
    // PuTTY seeds its random pool on the shared engine thread at the first SSH connect
    // in a run, and with a large /tmp that takes seconds, longer than settle's patience.
    let s = sample();
    let mut h = harness(s.app);
    let answered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = answered.clone();
    std::thread::spawn(move || {
        linecon_engine::stall_for_test(std::time::Duration::from_secs(6));
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(
        settle(&mut h, |_| answered
            .load(std::sync::atomic::Ordering::SeqCst)),
        "gave up while the engine was busy"
    );
}

#[test]
fn quick_connections_are_kept_once_they_work_without_duplicates() {
    let port = listening_peer();
    let address = format!("raw://127.0.0.1:{port}");
    let mut app = App::new(location());
    app.quick_open_like_the_sidebar(&address);
    let mut h = harness(app);
    assert!(
        settle(&mut h, |a| a.quick_folder_sessions().len() == 1),
        "never saved"
    );
    assert_eq!(h.state().quick_folder_sessions(), ["127.0.0.1"]);

    // Same place again: one entry, not two.
    h.state_mut().quick_open_like_the_sidebar(&address);
    assert!(
        settle(&mut h, |a| a.focused_session().is_some()),
        "second connection not filed"
    );
    assert_eq!(h.state().quick_folder_sessions().len(), 1);
    assert!(h.query_by_label("Quick sessions").is_some());
}

#[test]
fn a_quick_connection_that_fails_is_not_saved() {
    let mut app = App::new(location());
    // Nothing listens on port 1. A port that was just freed could be given to another test.
    app.quick_open_like_the_sidebar("raw://127.0.0.1:1");
    let mut h = harness(app);
    for _ in 0..50 {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(h.state().quick_folder_sessions().is_empty());
}

#[test]
fn the_sidebar_can_be_hidden_and_brought_back() {
    let s = sample();
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h.query_by_label("Bench console").is_some());
    h.get_by_label("‹").click();
    h.run_steps(3);
    assert!(h.query_by_label("Bench console").is_none(), "still showing");
    h.get_by_label("›").click();
    h.run_steps(3);
    assert!(
        h.query_by_label("Bench console").is_some(),
        "did not come back"
    );
}

#[test]
fn a_session_bundle_moves_between_installs_through_the_app() {
    let s = sample();
    let text = linecon_config::import::export_bundle(&s.app.config, None, true).unwrap();
    let mut other = App::new(location());
    other.import_bundle_for_test(&text);
    let mut h = harness(other);
    h.run_steps(3);
    assert!(h.query_by_label("Imported sessions").is_some());
    assert!(
        h.query_by_label("core-sw1").is_some(),
        "the tree did not arrive"
    );
    assert!(
        h.query_by_label("Core switches").is_some(),
        "folders did not arrive"
    );
}

/// Real devices through the window's own code path, which decides about RSA
/// separately from the command line. Run by tests/lab/README.md; needs the lab up.
#[test]
#[ignore = "needs the device lab"]
fn real_devices_through_the_window_path() {
    use crate::pane::{Pane, PaneSpec, Status};
    use linecon_engine::HostKeyVerdict;
    use std::sync::Arc;
    use std::time::Duration;
    use zeroize::Zeroizing;

    let lab = std::env::var("LINECON_LAB").expect("LINECON_LAB=name,host,user,password;...");
    for device in lab.split(';') {
        let parts: Vec<&str> = device.split(',').collect();
        let [name, host, user, password] = parts[..] else {
            panic!("bad entry: {device}")
        };
        let config = linecon_config::Config::default();
        let resolved = config.resolve_root();
        let target = Target {
            host: host.into(),
            ..Default::default()
        };
        let password = password.to_string();
        let spec = PaneSpec {
            cert_store: None,
            key_passphrase: None,
            telnet_login: None,
            name: name.into(),
            session_id: None,
            settings: resolved.engine_settings(&target, user),
            policy: resolved.algorithm_policy(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            encoding: linecon_config::Encoding::Utf8,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: resolved.legacy_algorithms.value,
            trust_new_host_keys: false,
            password: Some(Arc::new(move || Some(Zeroizing::new(password.clone())))),
        };
        assert!(!spec.accept_weak, "this must test default settings");
        let pane = Pane::new(spec, Arc::new(|| {}));
        let mut patience = crate::test_wait::Patience::new(Duration::from_secs(40));
        while pane.status() != Status::Live {
            assert!(patience.left(), "{name}: {:?}", pane.status());
            let pending = pane.shared.pending.lock().unwrap().clone();
            match pending {
                Some(Pending::HostKey(_)) => pane.answer_hostkey(HostKeyVerdict::AcceptOnce),
                Some(Pending::Cert(_)) => panic!("unexpected certificate prompt"),
                Some(Pending::Prompt(p)) => panic!("{name} asked despite a saved password: {p:?}"),
                None => {}
            }
            assert!(
                !matches!(pane.status(), Status::Closed { .. }),
                "{name}: {:?}",
                pane.status()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        pane.send(b"show version\r");
        let mut patience = crate::test_wait::Patience::new(Duration::from_secs(20));
        let shown = loop {
            let text = pane.shared.core.lock().unwrap().text_with_scrollback(500);
            if text.to_lowercase().contains("version") && text.lines().count() > 3 {
                break text;
            }
            assert!(patience.left(), "{name} showed: {text}");
            std::thread::sleep(Duration::from_millis(50));
        };
        println!(
            "PASS  {name}: {}",
            shown
                .lines()
                .find(|l| l.to_lowercase().contains("version"))
                .unwrap_or("")
        );
    }
}

/// The same username on two devices must not mean the same password. Sending one
/// device's password to another is the failure this guards against.
#[test]
fn a_saved_password_stays_with_its_own_session() {
    use linecon_engine::settings::Settings;
    let mut s = sample();
    s.app.use_vault(Box::<MemoryStore>::default());
    s.app.add_demo_tab("first", None, b"");
    s.app
        .demo_set_settings(Settings::ssh("10.0.0.1", 22, "admin"));
    s.app.demo_remember(None, Some("first-password"));
    let mut h = harness(s.app);
    h.run_steps(2);
    let first = h.state().focused_session().expect("first saved");

    h.state_mut().add_demo_tab("second", None, b"");
    h.state_mut()
        .demo_set_settings(Settings::ssh("10.0.0.2", 22, "admin"));
    h.state_mut().demo_remember(None, None);
    h.run_steps(2);
    let second = h.state().focused_session().expect("second saved");
    assert_ne!(first, second);
    assert_eq!(
        h.state().demo_session_login_password(second),
        None,
        "the second device would have been sent the first device's password"
    );

    h.state_mut().add_demo_tab("third", None, b"");
    h.state_mut()
        .demo_set_settings(Settings::ssh("10.0.0.2", 22, "admin"));
    h.state_mut().demo_remember(None, Some("second-password"));
    h.run_steps(2);
    assert_eq!(
        h.state().demo_session_login_password(first).as_deref(),
        Some("first-password")
    );
    assert_eq!(
        h.state().demo_session_login_password(second).as_deref(),
        Some("second-password")
    );
}

/// Enter in the quick connect box is for the box. It must not reach the device.
#[test]
fn the_enter_that_opens_a_quick_connection_is_not_sent_to_it() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 64];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.get_by_role(egui::accesskit::Role::TextInput).focus();
    h.run_steps(2);
    h.get_by_role(egui::accesskit::Role::TextInput)
        .type_text(&format!("raw://127.0.0.1:{port}"));
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(h.state().tab_count(), 1, "the connection did not open");
    let got: Vec<u8> = rx.try_iter().flatten().collect();
    assert!(got.is_empty(), "sent to the device on connect: {got:?}");
}

fn app_with_updates(checks: Option<bool>) -> App {
    let mut app = App::new(location());
    app.set_update_key([1; 32]);
    app.set_update_checks(checks);
    // The harness draws a frame as soon as it is built, which would start a real check.
    // Its answer could land in the middle of a test and clear the state the test set up.
    app.skip_startup_update_check_for_test();
    app
}

/// The update tests set up the update state themselves, so they send nothing to GitHub.
#[test]
fn update_tests_start_no_real_check() {
    let mut app = app_with_updates(Some(true));
    // Left unread, a check that did start is still seen however fast it failed.
    app.pause_update_results_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    assert!(!h.state().update_thread_running_for_test());
}

/// Builds without a key, including development builds, show no trace of updating.
#[test]
fn with_no_update_key_there_is_no_sign_of_updating() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    assert!(h
        .query_by_role_and_label(
            egui::accesskit::Role::Label,
            "Check for updates automatically?"
        )
        .is_none());
    h.state_mut().open_palette("updates");
    h.run_steps(3);
    assert!(h.query_by_label("Check for updates").is_none());
}

/// The question is asked once, and declining means no check is ever made.
#[test]
fn the_first_launch_asks_about_update_checks_and_remembers() {
    let mut h = harness(app_with_updates(None));
    h.run_steps(3);
    h.get_by_role_and_label(
        egui::accesskit::Role::Label,
        "Check for updates automatically?",
    );
    h.get_by_label("Don't check").click();
    h.run_steps(3);
    assert_eq!(h.state().update_checks(), Some(false));
    assert!(h
        .query_by_role_and_label(
            egui::accesskit::Role::Label,
            "Check for updates automatically?"
        )
        .is_none());
}

/// The startup check is a program-wide choice, so Global settings shows and changes it.
#[test]
fn global_settings_turns_the_update_check_on_and_off() {
    let mut app = app_with_updates(Some(true));
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    let label = "Check for updates when linecon0 starts";
    h.get_by_label(label).click();
    h.run_steps(3);
    assert_eq!(h.state().update_checks(), Some(false));
    h.get_by_label(label).click();
    h.run_steps(3);
    assert_eq!(h.state().update_checks(), Some(true));
}

/// Ticking the box before the first run question is answered answers it.
#[test]
fn the_update_check_box_answers_the_first_run_question() {
    let mut app = app_with_updates(None);
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Check for updates when linecon0 starts")
        .click();
    h.run_steps(3);
    assert_eq!(h.state().update_checks(), Some(true));
    assert!(h
        .query_by_role_and_label(
            egui::accesskit::Role::Label,
            "Check for updates automatically?"
        )
        .is_none());
}

/// The first run question points at the place the choice can be changed.
#[test]
fn the_first_run_question_says_where_to_change_it() {
    let mut h = harness(app_with_updates(None));
    h.run_steps(3);
    let place = if cfg!(target_os = "macos") {
        "Preferences"
    } else {
        "Global settings"
    };
    let text = format!("You can change this later in {place}.");
    assert!(
        h.query_by_label_contains(&text).is_some(),
        "the question does not say {text:?}"
    );
}

/// Without an update key, Global settings has no update check box.
#[test]
fn global_settings_has_no_update_box_without_a_key() {
    let mut app = App::new(location());
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h
        .query_by_label("Check for updates when linecon0 starts")
        .is_none());
}

#[test]
fn the_update_question_does_not_take_the_keyboard() {
    let mut h = harness(app_with_updates(None));
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().update_checks(), None);
}

#[test]
fn an_update_can_be_refused_and_nothing_happens() {
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut().offer_update("0.0.9", true);
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Label, "linecon0 0.0.9 is available");
    h.get_by_label("Update");
    h.get_by_label("Later").click();
    h.run_steps(3);
    assert!(h
        .query_by_role_and_label(egui::accesskit::Role::Label, "linecon0 0.0.9 is available")
        .is_none());
}

/// The update notice sits beside the terminal, never over its output.
#[test]
fn the_update_notice_leaves_the_terminal_uncovered() {
    for checks in [None, Some(false)] {
        let mut app = app_with_updates(checks);
        app.add_demo_tab("alpha", None, b"first line\r\nsecond line\r\n");
        app.offer_update("0.0.9", true);
        let mut h = harness(app);
        h.run_steps(3);
        let pane = h.state().window_pane_rects_for_test(0)[0].1;
        let title = if checks.is_none() {
            "Check for updates automatically?"
        } else {
            "linecon0 0.0.9 is available"
        };
        let notice = h
            .get_by_role_and_label(egui::accesskit::Role::Label, title)
            .rect();
        assert!(
            !notice.intersects(pane),
            "{title} at {notice:?} covers the terminal at {pane:?}"
        );
        assert!(h.state().focused_screen_contains("second line"));
        screenshot(&mut h, &format!("update-notice-{}", checks.is_none()));
    }
}

/// Each notice has one main button, the usual choice. The download page is the quiet
/// fallback when the update can also be installed in place.
#[test]
fn each_update_notice_has_one_main_button() {
    let mut app = app_with_updates(None);
    assert_eq!(
        app.update_buttons_for_test(),
        [("Check automatically", "main"), ("Don't check", "plain")]
    );
    app.set_update_checks(Some(false));
    app.offer_update("0.0.9", true);
    assert_eq!(
        app.update_buttons_for_test(),
        [
            ("Update", "main"),
            ("What's new", "quiet"),
            ("Open download page", "quiet"),
            ("Skip this version", "plain"),
            ("Later", "plain")
        ]
    );
    app.offer_update("0.0.9", false);
    assert_eq!(
        app.update_buttons_for_test(),
        [
            ("Open download page", "main"),
            ("What's new", "quiet"),
            ("Skip this version", "plain"),
            ("Later", "plain")
        ]
    );
    app.update_installed("0.0.9");
    assert_eq!(
        app.update_buttons_for_test(),
        [("Restart now", "main"), ("Later", "plain")]
    );
}

/// "Later" on a ready update leaves a marker, and the marker or Check for Updates brings
/// the ready card back rather than checking again.
#[test]
fn a_ready_update_put_off_stays_in_reach() {
    let mut h = harness(app_with_updates(Some(true)));
    h.state_mut().update_installed("0.0.2");
    h.run_steps(3);
    h.get_by_label("Later").click();
    h.run_steps(3);
    assert!(h.query_by_label("Restart now").is_none());
    // On macOS the marker heads the app menu, and runs the same command.
    assert!(crate::native_menu::shown_restart());
    assert!(
        crate::native_menu::command_for(crate::native_menu::RESTART_ID, &[])
            == Some(crate::app::Command::CheckForUpdates)
    );
    // macOS draws no menu row in the window, so there the native item's command stands in
    // for the click.
    if cfg!(target_os = "macos") {
        let ctx = h.ctx.clone();
        h.state_mut()
            .run_command_for_test(&ctx, crate::app::Command::CheckForUpdates);
    } else {
        h.get_by_label("Restart to Update").click();
    }
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Label, "linecon0 0.0.2 is ready");
    h.get_by_label("Restart now");
    assert!(h.query_by_label("Restart to Update").is_none());
    assert!(!crate::native_menu::shown_restart());

    h.get_by_label("Later").click();
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::CheckForUpdates);
    h.run_steps(3);
    h.get_by_label("Restart now");
}

/// The update notices never take the keyboard, so the palette lists their choices at the
/// top while one shows, and the notice is named for screen readers (#161).
#[test]
fn the_palette_answers_the_update_notice() {
    let top = |app: &App, n: usize| app.palette_labels_for_test()[..n].to_vec();
    let mut app = app_with_updates(None);
    assert_eq!(
        top(&app, 2),
        ["Updates: check automatically", "Updates: don't check"]
    );
    app.set_update_checks(Some(false));
    app.offer_update("0.0.2", true);
    assert_eq!(
        top(&app, 5),
        [
            "Update to linecon0 0.0.2",
            "Updates: what's new in linecon0 0.0.2",
            "Open the download page",
            "Updates: skip linecon0 0.0.2",
            "Updates: later"
        ]
    );
    app.update_installed("0.0.2");
    assert_eq!(
        top(&app, 2),
        ["Restart to finish updating", "Updates: later"]
    );

    let mut h = harness(app_with_updates(None));
    h.run_steps(3);
    h.get_by_role_and_label(
        egui::accesskit::Role::Region,
        "Check for updates automatically?",
    );
    h.state_mut().open_palette("don't check");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().update_checks(), Some(false));
    assert!(h
        .query_by_role_and_label(
            egui::accesskit::Role::Label,
            "Check for updates automatically?"
        )
        .is_none());
}

/// A skipped version is not offered again at startup, but a newer one is, and so is the
/// skipped one when the user asks.
#[test]
fn a_skipped_version_stays_quiet_at_startup_only() {
    let mut h = harness(app_with_updates(Some(true)));
    h.state_mut().offer_update("0.0.2", true);
    h.run_steps(3);
    h.get_by_label("Skip this version").click();
    h.run_steps(3);
    assert!(h
        .query_by_role_and_label(egui::accesskit::Role::Label, "linecon0 0.0.2 is available")
        .is_none());
    assert_eq!(
        h.state().skipped_update_for_test().as_deref(),
        Some("0.0.2")
    );

    h.state_mut().finish_update_found_for_test(false, "0.0.2");
    h.run_steps(3);
    assert!(h
        .query_by_role_and_label(egui::accesskit::Role::Label, "linecon0 0.0.2 is available")
        .is_none());

    h.state_mut().finish_update_found_for_test(false, "0.0.3");
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Label, "linecon0 0.0.3 is available");
    h.get_by_label("Later").click();
    h.run_steps(3);

    h.state_mut().finish_update_found_for_test(true, "0.0.2");
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Label, "linecon0 0.0.2 is available");
}

/// Reading what changed, or looking at the download page, leaves the offer open, so
/// Update is still there afterwards (#159).
#[test]
fn whats_new_and_the_download_page_leave_the_offer_open() {
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut().offer_update("0.0.9", true);
    h.run_steps(3);
    h.get_by_label("Open download page").click();
    h.run_steps(3);
    h.get_by_label("Update");
    h.get_by_label("What's new").click();
    h.run_steps(3);
    h.get_by_label("Update");
}

/// When the update has to be installed by hand, opening the download page is the answer,
/// so the card goes away. What's new still leaves it open.
#[test]
fn the_download_page_closes_an_offer_that_cannot_install() {
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut().offer_update("0.0.9", false);
    h.run_steps(3);
    h.get_by_label("What's new").click();
    h.run_steps(3);
    h.get_by_label("Open download page").click();
    h.run_steps(3);
    assert!(h.query_by_label("Skip this version").is_none());
}

/// An app that last ran `last` (from the window state file, `None` for no file) and is now
/// `running`, in a build that can update.
fn app_after_update(place: &ConfigLocation, last: Option<&str>, running: &str) -> App {
    if let Some(last) = last {
        std::fs::create_dir_all(&place.dir).unwrap();
        let body = format!("{{\"last_version\": \"{last}\"}}");
        std::fs::write(place.dir.join("window-state.json"), body).unwrap();
    }
    let mut app = App::new(place.clone());
    app.set_update_key([1; 32]);
    app.set_update_checks(Some(false));
    app.set_running_version_for_test(running);
    app
}

/// The first start of a newer version says so once, with a link to what changed (#160).
#[test]
fn the_first_start_after_an_update_says_so_once() {
    let place = location();
    let mut h = harness(app_after_update(&place, Some("0.0.1"), "0.0.2"));
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Label, "Updated to linecon0 0.0.2");
    h.get_by_label("What's new");
    h.state_mut().save_before_exit();
    drop(h);

    let mut app = App::new(place.clone());
    app.set_update_key([1; 32]);
    app.set_update_checks(Some(false));
    app.set_running_version_for_test("0.0.2");
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h.query_by_label_contains("Updated to").is_none());
}

/// A first install, a start with no remembered version, a downgrade and a development
/// build say nothing.
#[test]
fn no_update_notice_without_a_newer_version() {
    for (last, running) in [
        (None, "0.0.2"),
        (Some("0.0.2"), "0.0.1"),
        (Some("0.0.2"), "0.0.2"),
        (Some("0.0.1"), "0.0.2-dev"),
    ] {
        let mut h = harness(app_after_update(&location(), last, running));
        h.run_steps(3);
        assert!(
            h.query_by_label_contains("Updated to").is_none(),
            "{last:?} to {running}"
        );
    }
}

/// The notice needs no answer: Close puts it away, and so does time.
#[test]
fn the_update_notice_closes_and_goes_away_on_its_own() {
    let mut h = harness(app_after_update(&location(), Some("0.0.1"), "0.0.2"));
    h.run_steps(3);
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Updated to").is_none());

    let mut h = harness(app_after_update(&location(), Some("0.0.1"), "0.0.2"));
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Label, "Updated to linecon0 0.0.2");
    h.state_mut()
        .age_update_notice_for_test(std::time::Duration::from_secs(60));
    h.run_steps(3);
    assert!(h.query_by_label_contains("Updated to").is_none());
}

/// An install says how far the download has got, then that it is verifying (#158).
#[test]
fn an_install_shows_its_progress() {
    use crate::update::Progress;
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut()
        .report_install_progress_for_test(Progress::Downloading {
            done: 12_000_000,
            total: Some(31_000_000),
        });
    h.run_steps(3);
    h.get_by_label_contains("12 MB of 31 MB");
    h.state_mut()
        .report_install_progress_for_test(Progress::Verifying);
    h.run_steps(3);
    h.get_by_label_contains("Verifying");
}

#[test]
fn checking_for_updates_brings_a_hidden_install_card_back() {
    use crate::update::Progress;
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut()
        .report_install_progress_for_test(Progress::Downloading {
            done: 1_000_000,
            total: Some(31_000_000),
        });
    h.run_steps(3);
    h.get_by_label("Hide").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Installing").is_none());

    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::CheckForUpdates);
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Installing").count() > 0);
}

/// Cancel stops the install and closes the card, with no error, and Hide puts the card
/// away until the install is done (#158).
#[test]
fn an_install_can_be_cancelled_or_hidden() {
    use crate::update::Progress;
    let progress = Progress::Downloading {
        done: 1_000_000,
        total: Some(31_000_000),
    };
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut().report_install_progress_for_test(progress);
    h.run_steps(3);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().update_cancelled_for_test());
    assert!(h.query_by_label_contains("Installing").is_none());
    h.state_mut()
        .finish_update_install_for_test(Err(crate::update::CANCELLED.to_string()));
    h.run_steps(3);
    assert!(h.query_by_label_contains("not installed").is_none());
    assert!(h.query_by_label_contains("cancelled").is_none());

    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut().report_install_progress_for_test(progress);
    h.run_steps(3);
    h.get_by_label("Hide").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Installing").is_none());
    assert!(!h.state().update_cancelled_for_test());
    h.state_mut().finish_update_install_for_test(Ok(()));
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Label, "linecon0 0.0.2 is ready");
}

/// Un-notarized Mac releases, for one, can only be installed by hand.
#[test]
fn an_update_that_cannot_install_offers_only_the_download_page() {
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut().offer_update("0.0.9", false);
    h.run_steps(3);
    assert!(h.query_by_label("Update").is_none());
    h.get_by_label("Open download page");
}

/// A release that fails its signature check is refused, and the person is told why,
/// whether they asked for the check or it ran at startup.
#[test]
fn a_refused_signature_is_explained_on_a_manual_and_an_automatic_check() {
    for manual in [true, false] {
        let mut h = harness(app_with_updates(Some(false)));
        let error = crate::update::tests::error_for_a_wrong_key_release();
        h.state_mut()
            .finish_update_check_for_test(manual, Err(error));
        h.run_steps(3);
        h.get_by_label_contains("signature is not valid");
        assert!(
            h.query_by_label("Update").is_none(),
            "an update was offered"
        );
    }
}

#[test]
fn a_refused_download_is_explained_and_no_restart_is_offered() {
    let mut h = harness(app_with_updates(Some(false)));
    let error = crate::update::tests::error_for_a_tampered_archive();
    h.state_mut().finish_update_install_for_test(Err(error));
    h.run_steps(3);
    h.get_by_label_contains("nothing was installed");
    assert!(h.query_by_label("Restart now").is_none());
    assert!(h.query_by_label_contains("is ready").is_none());
}

#[test]
fn a_failed_install_keeps_the_card_open_with_what_to_do_next() {
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut().hide_sidebar_for_test();
    h.state_mut()
        .finish_update_install_for_test(Err("the download stopped halfway".to_string()));
    h.run_steps(3);
    h.get_by_label_contains("could not be installed");
    h.get_by_label_contains("the download stopped halfway");
    h.get_by_label_contains("Nothing was changed");
    h.get_by_label("Open download page");
    h.get_by_label("Close");
    h.get_by_label("Try again").click();
    h.run_steps(3);
    // The real install thread may already have failed again, so only the old text going
    // away says that Try again started a new attempt.
    assert!(
        h.query_by_label_contains("the download stopped halfway")
            .is_none(),
        "Try again did not start a new attempt"
    );
    h.state_mut()
        .finish_update_install_for_test(Err("still failing".to_string()));
    h.run_steps(3);
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert!(h
        .query_by_label_contains("could not be installed")
        .is_none());
}

/// A result delivered for a test replaces the real install thread's, even when that
/// thread reports first: its late answer once closed the card in the middle of a test.
#[test]
fn a_delivered_install_result_is_not_undone_by_the_real_thread() {
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut().hide_sidebar_for_test();
    h.state_mut()
        .finish_update_install_for_test(Err("the download stopped halfway".to_string()));
    h.run_steps(3);
    h.state_mut().pause_update_results_for_test();
    h.get_by_label("Try again").click();
    h.step();
    h.state_mut().hold_update_thread_result_for_test();
    h.state_mut()
        .finish_update_install_for_test(Err("still failing".to_string()));
    h.run_steps(3);
    h.get_by_label_contains("still failing");
    h.get_by_label("Close");
}

/// The same, when the real thread reports before the next frame. The thread fails at once,
/// so on a busy machine this is the usual order, and the test above once failed on it.
#[test]
fn a_delivered_install_result_holds_when_the_real_thread_reports_before_a_frame() {
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut().hide_sidebar_for_test();
    h.state_mut()
        .finish_update_install_for_test(Err("the download stopped halfway".to_string()));
    h.run_steps(3);
    h.state_mut().pause_update_results_for_test();
    h.get_by_label("Try again").click();
    h.step();
    std::thread::sleep(std::time::Duration::from_millis(500));
    h.step();
    h.state_mut().hold_update_thread_result_for_test();
    h.state_mut()
        .finish_update_install_for_test(Err("still failing".to_string()));
    h.run_steps(3);
    h.get_by_label_contains("still failing");
    h.get_by_label("Close");
}

#[test]
fn restarting_says_how_many_sessions_it_closes() {
    let mut h = harness(app_with_updates(Some(false)));
    h.state_mut().add_demo_tab("one", None, b"");
    h.state_mut().add_demo_tab("two", None, b"");
    h.state_mut().update_installed("0.0.9");
    h.run_steps(3);
    h.get_by_label_contains("closes your 2 open sessions");
    h.get_by_label("Restart now");
}

/// Writes a SecureCRT export whose passwords are the given encrypted values.
fn securecrt_export(name: &str, password: &str) -> std::path::PathBuf {
    let file =
        std::env::temp_dir().join(format!("linecon-crt-ui-{}-{name}.xml", std::process::id()));
    std::fs::write(
        &file,
        format!(
            r#"<VanDyke version="3.0"><key name="Sessions"><key name="sw1">
            <dword name="Is Session">1</dword><string name="Protocol Name">SSH2</string>
            <string name="Hostname">10.1.1.1</string><string name="Username">admin</string>
            <string name="Password V2">{password}</string></key></key></VanDyke>"#
        ),
    )
    .unwrap();
    file
}

fn run_until_passwords_settle(h: &mut Harness<'static, App>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    h.run_steps(2);
    while h.state().imported_passwords_busy() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.run_steps(1);
    }
    h.run_steps(3);
}

const CRT_NO_PASSPHRASE: &str = "02:a946feca74f2916b52e36e1458fa1a6647b1af207ac92ee8b3273d4f6e54f8c85d5a0dcd7431cd38b8cab7f85133bddf";

const CRT_WITH_PASSPHRASE: &str = "02:ada4e6e1709568d558ffc67a7cdd4d24b9e7187c7635b2550da50d6e6fb3acc72cd99789db9b703fd3e9daeb65dd161f";

#[test]
fn securecrt_passwords_land_in_the_secret_store() {
    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    let file = securecrt_export("plain", CRT_NO_PASSPHRASE);
    app.import_for_test(&file);
    let mut h = harness(app);
    run_until_passwords_settle(&mut h);
    let app = h.state();
    let identity = app.config_for_test().identities.first().unwrap().clone();
    assert!(identity.has_password);
    assert_eq!(
        app.vault_get(&identity.secret_key()).as_deref(),
        Some("hunter2")
    );
    let saved = std::fs::read_to_string(app.config_file_for_test()).unwrap_or_default();
    assert!(!saved.contains("hunter2"), "plain text in the config file");
    let _ = std::fs::remove_file(file);
}

#[test]
fn a_securecrt_passphrase_is_asked_for_and_can_be_retried() {
    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    let file = securecrt_export("phrase", CRT_WITH_PASSPHRASE);
    app.import_for_test(&file);
    let mut h = harness(app);
    run_until_passwords_settle(&mut h);
    h.get_by_label("SecureCRT configuration passphrase");
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("wrong");
    h.run_steps(1);
    h.get_by_label("Decrypt").click();
    run_until_passwords_settle(&mut h);
    h.get_by_label("⚠ That passphrase does not open them.");
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("config phrase");
    h.run_steps(1);
    h.get_by_label("Decrypt").click();
    run_until_passwords_settle(&mut h);
    assert!(h
        .query_by_label("SecureCRT configuration passphrase")
        .is_none());
    let app = h.state();
    let identity = app.config_for_test().identities.first().unwrap().clone();
    assert_eq!(
        app.vault_get(&identity.secret_key()).as_deref(),
        Some("hunter2")
    );
    let _ = std::fs::remove_file(file);
}

#[test]
fn skipping_the_securecrt_passphrase_keeps_the_sessions() {
    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    let file = securecrt_export("skip", CRT_WITH_PASSPHRASE);
    app.import_for_test(&file);
    let mut h = harness(app);
    run_until_passwords_settle(&mut h);
    h.get_by_label("Skip").click();
    h.run_steps(3);
    assert!(h
        .query_by_label("SecureCRT configuration passphrase")
        .is_none());
    let identity = h
        .state()
        .config_for_test()
        .identities
        .first()
        .unwrap()
        .clone();
    assert!(!identity.has_password);
    let _ = std::fs::remove_file(file);
}

/// Typing must stay with the device it was going to.
#[test]
fn closing_an_earlier_tab_keeps_the_same_tab_active() {
    let mut app = App::new(location());
    app.add_demo_tab("a", None, b"AAAA");
    app.add_demo_tab("b", None, b"BBBB");
    app.add_demo_tab("c", None, b"CCCC");
    app.set_active_tab_for_test(1);
    app.close_tab_for_test(0);
    assert_eq!(app.active_tab_for_test(), 0);
    assert!(app.focused_screen_contains("BBBB"));
    // Closing the last tab while it is active still lands somewhere valid.
    app.set_active_tab_for_test(1);
    app.close_tab_for_test(1);
    assert_eq!(app.active_tab_for_test(), 0);
    assert!(app.focused_screen_contains("BBBB"));
}

/// A login inherited from a folder is used by everything under that folder.
#[test]
fn remembering_on_an_inherited_login_does_not_share_the_password() {
    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    let folder = app.config.add_folder(None, "site").unwrap();
    let shared = app.config.add_identity("site login", "netops");
    app.config.overrides_mut(folder).unwrap().identity = Some(shared);
    let sw1 = app
        .config
        .add_session(Some(folder), "sw1", target("10.0.0.1"))
        .unwrap();
    let sw2 = app
        .config
        .add_session(Some(folder), "sw2", target("10.0.0.2"))
        .unwrap();
    app.add_demo_tab("sw1", Some(sw1), b"");
    app.demo_remember(Some("netops"), Some("hunter2"));
    let mut h = harness(app);
    h.run_steps(2);
    let app = h.state();
    assert!(
        !app.config.identity(shared).unwrap().has_password,
        "the password went on the login sw2 also uses"
    );
    let on_sw1 = app.config.resolve(sw1).unwrap();
    assert!(on_sw1.identity(&app.config).unwrap().has_password);
    let on_sw2 = app.config.resolve(sw2).unwrap();
    assert!(!on_sw2.identity(&app.config).unwrap().has_password);
}

/// A saved password belongs to its user, so a different typed user must not send it.
#[test]
fn quick_connect_as_another_user_does_not_use_the_global_password() {
    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    let global = app.config.add_identity("global", "root");
    app.config.identity_mut(global).unwrap().has_password = true;
    app.config.settings.identity = Some(global);
    assert!(!app.spec_has_password_for_test("bob"));
    assert!(app.spec_has_password_for_test("root"));
}

/// A new key type on a known host is not the same as a new host.
#[test]
fn a_host_known_with_a_different_key_says_so() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::HostKey(HostKeyPrompt {
        host: "10.20.0.2".into(),
        key_type: "ecdsa-sha2-nistp256".into(),
        key: "abc".into(),
        port: 22,
        description: "The host key is not cached for this server".into(),
        known_types: vec!["ssh-ed25519".into()],
        changed: false,
        forgotten: false,
        unread: false,
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label_contains("This host is known with a different key");
    assert!(h.query_by_label("New host key").is_none());
}

fn agent_call(
    host: &dyn crate::mcp::Host,
    name: &str,
    arguments: serde_json::Value,
) -> (bool, String) {
    let reply = crate::mcp::handle(
        host,
        &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments } }),
    )
    .unwrap();
    (
        reply["result"]["isError"].as_bool().unwrap_or(false),
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string(),
    )
}

fn live_agent_pane() -> (
    Harness<'static, App>,
    std::sync::Arc<dyn crate::mcp::Host>,
    u64,
) {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.config.mcp_enabled = true;
    s.app.set_focused_live_for_test(true);
    s.app.set_focused_agent_access(crate::mcp::Access::Ask);
    let host = s.app.agent_host();
    let mut h = harness(s.app);
    h.run_steps(3);
    let id = serde_json::from_str::<serde_json::Value>(
        &agent_call(host.as_ref(), "list_sessions", serde_json::json!({})).1,
    )
    .unwrap()[0]["session"]
        .as_u64()
        .unwrap();
    (h, host, id)
}

#[test]
fn an_asking_pane_waits_for_a_person_to_decide() {
    use serde_json::json;
    let (mut h, host, id) = live_agent_pane();
    let (error, text) = agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": "reload\n" }),
    );
    assert!(!error, "{text}");
    assert!(text.contains("Waiting"));
    h.run_steps(3);
    h.get_by_label("An agent wants to send this to core-sw1");
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 1 })).1,
        "pending"
    );
    h.get_by_label_contains("Deny").click();
    h.run_steps(3);
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 1 })).1,
        "denied"
    );

    agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": "show clock\n" }),
    );
    h.run_steps(3);
    h.get_by_label_contains("Approve").click();
    h.run_steps(3);
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 2 })).1,
        "sent"
    );
    assert!(h.query_by_label_contains("Approve").is_none());
}

#[test]
fn a_disconnect_ends_proposals_and_takes_back_full_control() {
    use crate::mcp::Access;
    use serde_json::json;
    let (mut h, host, id) = live_agent_pane();
    agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": "reload\n" }),
    );
    h.state_mut().set_focused_agent_access(Access::Control);
    h.run_steps(3);
    h.state_mut().set_focused_live_for_test(false);
    h.run_steps(3);
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 1 })).1,
        "expired"
    );
    assert_eq!(h.state().focused_agent_access_for_test(), Access::Ask);
    // Coming back does not restore it.
    h.state_mut().set_focused_live_for_test(true);
    h.run_steps(3);
    assert_eq!(h.state().focused_agent_access_for_test(), Access::Ask);
}

#[test]
fn proposal_keys_cannot_approve() {
    use serde_json::json;
    let (mut h, host, id) = live_agent_pane();
    agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": "reload\n" }),
    );
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 1 })).1,
        "pending"
    );
}

/// A key meant for a field must not also reach the device.
#[test]
fn closing_the_search_bar_does_not_send_escape_to_the_device() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 64];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    let settle = |h: &mut Harness<'static, App>| {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(600);
        while std::time::Instant::now() < until {
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    settle(&mut h);
    h.state_mut().open_search_for_test();
    h.run_steps(2);
    h.get_all_by_role(egui::accesskit::Role::TextInput)
        .last()
        .unwrap()
        .focus();
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert!(!h.state().search_open_for_test(), "the bar stayed open");
    let got: Vec<u8> = rx.try_iter().flatten().collect();
    assert!(got.is_empty(), "sent to the device: {got:?}");
}

/// A second window must not erase what the first one saves.
#[test]
fn a_second_window_cannot_overwrite_the_settings() {
    let shared = location();
    let mut first = App::new(shared.clone());
    first.config.add_folder(None, "from the first window");
    first.mark_dirty_for_test();
    first.save_for_test();
    let mut second = App::new(shared.clone());
    second.config.add_folder(None, "from the second window");
    second.mark_dirty_for_test();
    second.save_for_test();
    let saved = std::fs::read_to_string(shared.config_file()).unwrap();
    assert!(saved.contains("from the first window"));
    assert!(!saved.contains("from the second window"));
    // Once the first has gone, the next window owns it.
    drop(first);
    drop(second);
    let mut third = App::new(shared.clone());
    third.config.add_folder(None, "from the third window");
    third.mark_dirty_for_test();
    third.save_for_test();
    let saved = std::fs::read_to_string(shared.config_file()).unwrap();
    assert!(saved.contains("from the third window"));
}

/// A window that starts just after another one closed must own the settings, even while
/// other threads are starting programs: a forked child briefly holds a copy of the closed
/// window's lock file, and the lock is not free until the copy is gone.
#[test]
fn the_next_window_owns_the_settings_while_other_threads_fork() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let forkers: Vec<_> = (0..4)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = std::process::Command::new("true").status();
                }
            })
        })
        .collect();
    let mut failed = 0;
    for round in 0..100 {
        let shared = location();
        drop(App::new(shared.clone()));
        let mut next = App::new(shared.clone());
        next.config.add_folder(None, &format!("round {round}"));
        next.mark_dirty_for_test();
        next.save_for_test();
        let saved = std::fs::read_to_string(shared.config_file()).unwrap_or_default();
        if !saved.contains(&format!("round {round}")) {
            failed += 1;
        }
    }
    stop.store(true, Ordering::Relaxed);
    for f in forkers {
        f.join().unwrap();
    }
    assert_eq!(
        failed, 0,
        "{failed} of 100 windows did not own the settings"
    );
}

/// A program started on another thread just as a window closes holds a copy of that
/// window's lock file until it starts running, which can take a long time on a busy
/// machine. The closed window's lock must not outlive it through that copy.
#[test]
fn a_closed_window_frees_the_settings_while_a_started_program_holds_its_lock_file() {
    let shared = location();
    let first = App::new(shared.clone());
    assert!(first.can_save());
    // The same open file a forked child would hold.
    let child_copy = first.instance_lock_copy_for_test();
    drop(first);
    let next = App::new(shared.clone());
    assert!(
        next.can_save(),
        "the next window believed the closed one still owned the settings"
    );
    drop(child_copy);
}

/// Converted keys are kept outside every test's own settings folder, as some tests remove
/// theirs when they end, which took a key another test was connecting with.
#[test]
fn converted_keys_are_kept_outside_every_tests_own_folder() {
    let place = location();
    drop(App::new(place.clone()));
    let cache = crate::openssh_keys::cache_dir().expect("the window sets the key folder");
    let own = format!("linecon-ui-{}-", std::process::id());
    assert!(
        !cache
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with(&own)),
        "converted keys go in a test's own folder: {}",
        cache.display()
    );
}

/// A settings file that cannot be read is never overwritten, by autosave, by an edit or
/// by quitting: the sessions in it are still there for the user to repair.
#[test]
fn a_damaged_settings_file_is_never_overwritten() {
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    let broken = "[[folders\nname = \"keep me\"\n";
    std::fs::write(place.config_file(), broken).unwrap();
    let mut app = App::new(place.clone());
    app.config
        .add_folder(None, "edit made after the failed load");
    app.mark_dirty_for_test();
    app.save_for_test();
    app.save_now_for_test();
    drop(app);
    assert_eq!(
        std::fs::read_to_string(place.config_file()).unwrap(),
        broken
    );
}

/// A file that cannot be read gets a plain notice with the place of the mistake and the
/// ways forward, and Try again reads the repaired file without a restart.
#[test]
fn a_damaged_settings_file_gets_a_notice_with_actions() {
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    std::fs::write(place.config_file(), "[[folders\nname = \"x\"\n").unwrap();
    let mut h = harness(App::new(place.clone()));
    h.run_steps(3);
    h.get_by_label_contains("Your settings file could not be read");
    let name = place
        .config_file()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    h.get_by_label(&format!("{name}, line 1, column 10"));
    h.get_by_label("Open file");
    h.get_by_label("Show in folder");
    assert!(h.query_by_label("No saved sessions yet.").is_none());
    h.get_by_label("Open file").click();
    h.run_steps(2);
    assert_eq!(
        h.state().revealed_for_test().as_deref(),
        Some(place.config_file().as_path())
    );
    h.get_by_label("Show in folder").click();
    h.run_steps(2);
    assert_eq!(
        h.state().revealed_for_test().as_deref(),
        place.config_file().parent()
    );
    // Still broken: the notice stays.
    h.get_by_label("Try again").click();
    h.run_steps(2);
    h.get_by_label_contains("Your settings file could not be read");
    let mut fixed = linecon_config::Config::default();
    fixed.add_folder(None, "repaired");
    linecon_config::save(&place.config_file(), &fixed).unwrap();
    h.get_by_label("Try again").click();
    h.run_steps(3);
    assert!(h
        .query_by_label_contains("Your settings file could not be read")
        .is_none());
    h.get_by_label("repaired");
}

/// One failure must not lose every later edit.
#[test]
fn a_failed_save_is_tried_again() {
    let place = location();
    std::fs::create_dir_all(place.config_file()).unwrap(); // a folder in the way of the file
    let mut app = App::new(place.clone());
    app.config_error_clear_for_test();
    app.config.add_folder(None, "kept");
    app.mark_dirty_for_test();
    app.save_for_test();
    assert!(app.save_error_for_test().is_some());
    std::fs::remove_dir_all(place.config_file()).unwrap();
    app.forget_failed_save_for_test();
    app.save_for_test();
    assert!(app.save_error_for_test().is_none());
    let saved = std::fs::read_to_string(place.config_file()).unwrap();
    assert!(saved.contains("kept"));
}

/// With nothing happening in the window, the app itself has to ask for the frame that tries
/// the save again.
#[test]
fn a_failed_save_is_tried_again_while_the_window_is_idle() {
    use std::time::{Duration, Instant};
    let (mut app, place) = app_that_cannot_save();
    app.save_for_test();
    assert!(app.save_error_for_test().is_some());
    std::fs::remove_dir_all(place.config_file()).unwrap();
    let mut h = harness(app);
    let deadline = Instant::now() + Duration::from_secs(30);
    for frames in 0.. {
        assert!(frames < 100, "the window redraws nonstop while it waits");
        h.step();
        if !h.state().is_dirty_for_test() {
            break;
        }
        assert!(Instant::now() < deadline, "the save was never tried again");
        // Draws only when asked to, as a window left alone does.
        let next = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(
            next < Duration::from_secs(60),
            "the window went idle with a change that is not saved"
        );
        std::thread::sleep(next);
    }
    // The saver asks for a frame of its own once the file is written.
    while h.state().save_error_for_test().is_some() {
        assert!(Instant::now() < deadline, "the save did not finish");
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    let saved = std::fs::read_to_string(place.config_file()).unwrap();
    assert!(saved.contains("lab-sw9"));
}

/// The same with the window minimized, when only the app's logic runs.
#[test]
fn a_failed_save_is_tried_again_while_the_window_is_minimized() {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    let (mut app, place) = app_that_cannot_save();
    app.save_for_test();
    assert!(app.save_error_for_test().is_some());
    std::fs::remove_dir_all(place.config_file()).unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    let asked = Arc::new(Mutex::new(Duration::MAX));
    let heard = asked.clone();
    h.ctx.set_request_repaint_callback(move |info| {
        let mut soonest = heard.lock().unwrap();
        *soonest = info.delay.min(*soonest);
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    for ticks in 0.. {
        assert!(ticks < 100, "the window wakes nonstop while it waits");
        *asked.lock().unwrap() = Duration::MAX;
        tick_minimized(&mut h, Vec::new());
        if !h.state().is_dirty_for_test() {
            break;
        }
        assert!(Instant::now() < deadline, "the save was never tried again");
        let next = *asked.lock().unwrap();
        assert!(
            next < Duration::from_secs(60),
            "the window went idle with a change that is not saved"
        );
        std::thread::sleep(next);
    }
    h.state_mut().wait_for_save_for_test();
    let saved = std::fs::read_to_string(place.config_file()).unwrap();
    assert!(saved.contains("lab-sw9"));
}

/// An app whose settings cannot be written, with a change waiting to be saved.
fn app_that_cannot_save() -> (App, ConfigLocation) {
    let place = location();
    std::fs::create_dir_all(place.config_file()).unwrap(); // a folder in the way of the file
    let mut app = App::new(place.clone());
    app.config_error_clear_for_test();
    app.config.add_folder(None, "lab-sw9");
    app.mark_dirty_for_test();
    (app, place)
}

fn ask_to_close_window(h: &mut Harness<'_, App>) {
    h.input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    h.run_steps(3);
}

#[test]
fn closing_the_window_asks_when_the_settings_could_not_be_saved() {
    let (app, _place) = app_that_cannot_save();
    let mut h = harness(app);
    h.run_steps(2);
    ask_to_close_window(&mut h);
    assert!(h.state().unsaved_ask_pending_for_test());
    assert!(!h.state().quitting_for_test());
    h.get_by_label_contains("could not be saved");
    h.get_by_label("Quit anyway").click();
    h.run_steps(3);
    assert!(h.state().quitting_for_test());
}

#[test]
fn closing_the_window_does_not_ask_when_the_settings_are_saved() {
    let mut app = App::new(location());
    app.config.add_folder(None, "lab-sw9");
    app.mark_dirty_for_test();
    let mut h = harness(app);
    h.run_steps(2);
    ask_to_close_window(&mut h);
    assert!(!h.state().unsaved_ask_pending_for_test());
}

#[test]
fn closing_the_window_asks_when_the_settings_file_could_not_be_read() {
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    std::fs::write(place.config_file(), b"this is [not valid settings").unwrap();
    let mut app = App::new(place);
    app.config.add_folder(None, "lab-sw9");
    app.mark_dirty_for_test();
    let mut h = harness(app);
    h.run_steps(2);
    ask_to_close_window(&mut h);
    assert!(h.state().unsaved_ask_pending_for_test());
    assert!(!h.state().quitting_for_test());
    h.get_by_label_contains("nothing from this run is saved");
}

#[test]
fn the_unsaved_question_can_save_a_copy_and_try_again() {
    let (app, place) = app_that_cannot_save();
    let mut h = harness(app);
    h.run_steps(2);
    ask_to_close_window(&mut h);
    assert!(h.state().unsaved_ask_pending_for_test());
    let copy = place.dir.join("copy.toml");
    h.state_mut().set_unsaved_copy_path_for_test(&copy);
    h.run_steps(2);
    h.get_by_label("Save a copy").click();
    h.run_steps(3);
    assert!(std::fs::read_to_string(&copy).unwrap().contains("lab-sw9"));
    // The folder in the way is cleared, and trying again saves and leaves.
    std::fs::remove_dir_all(place.config_file()).unwrap();
    h.get_by_label("Try again").click();
    h.run_steps(3);
    assert!(h.state().quitting_for_test());
    assert!(std::fs::read_to_string(place.config_file())
        .unwrap()
        .contains("lab-sw9"));
}

/// An OpenSSH key asks for its passphrase through the same card as any other question.
#[test]
fn an_encrypted_openssh_key_asks_before_connecting() {
    use crate::pane::{Pane, Pending, Status};
    let dir = std::env::temp_dir().join(format!("linecon-key-card-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("id");
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "sesame", "-f"])
        .arg(&key)
        .status();
    if !made.is_ok_and(|s| s.success()) {
        eprintln!("SKIPPED: no ssh-keygen");
        return;
    }
    share_key_cache();
    let app = App::new(location());
    let target = Target {
        host: "127.0.0.1".to_string(),
        port: Some(1),
        ..Default::default()
    };
    let mut spec = app.spec_for_test("sw", &target);
    spec.settings
        .set("PublicKeyFile", key.display().to_string());
    let mut pane = Pane::new(spec, std::sync::Arc::new(|| {}));
    pane.connect();
    // The key file is read off the window's thread, so each answer takes a moment.
    let settle = |pane: &mut Pane, done: &dyn Fn(&Pane) -> bool| {
        let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(20));
        while !done(pane) && patience.left() {
            pane.tick_reconnect();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let question = |pane: &Pane| match &*pane.shared.pending.lock().unwrap() {
        Some(Pending::Prompt(p)) => Some(format!(
            "{} {}",
            p.instruction.clone().unwrap_or_default(),
            p.error.clone().unwrap_or_default()
        )),
        _ => None,
    };
    settle(&mut pane, &|pane| question(pane).is_some());
    assert!(question(&pane).expect("a question").contains("protected"));
    assert_eq!(pane.status(), Status::Connecting);

    pane.answer_prompt(&["wrong"]);
    settle(&mut pane, &|pane| question(pane).is_some());
    assert!(question(&pane)
        .expect("asks again")
        .contains("does not open"));

    pane.answer_prompt(&["sesame"]);
    // Nothing listens on that port, so getting as far as failing to connect shows the key opened.
    settle(&mut pane, &|pane| {
        question(pane).is_some() || pane.status() != Status::Connecting
    });
    assert!(question(&pane).is_none());
    assert!(
        matches!(pane.status(), Status::Closed { .. }),
        "{:?}",
        pane.status()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A key file on a share that has stopped answering holds up its own tab, not the window. The
/// tab can be closed meanwhile, and what the file says later is for a connection that is gone.
#[cfg(unix)]
#[test]
fn a_key_file_that_does_not_arrive_does_not_hold_up_the_window() {
    use crate::pane::{Pane, Pending, Status};
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    let dir = std::env::temp_dir().join(format!("linecon-key-stuck-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let real = dir.join("real");
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "sesame", "-f"])
        .arg(&real)
        .status();
    if !made.is_ok_and(|s| s.success()) {
        eprintln!("SKIPPED: no ssh-keygen");
        return;
    }
    let content = std::fs::read(&real).unwrap();
    // A pipe: whoever opens it to read waits for somebody to write.
    let key = dir.join("id");
    let made = std::process::Command::new("mkfifo").arg(&key).status();
    assert!(made.unwrap().success());
    let reader = || {
        let started = Instant::now();
        loop {
            let writer = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&key);
            match writer {
                Ok(writer) => return writer,
                Err(e) => assert!(
                    started.elapsed() < Duration::from_secs(20),
                    "nothing read the file: {e}"
                ),
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    share_key_cache();
    let app = App::new(location());
    let target = Target {
        host: "127.0.0.1".to_string(),
        port: Some(1),
        ..Default::default()
    };
    let mut spec = app.spec_for_test("sw", &target);
    spec.settings
        .set("PublicKeyFile", key.display().to_string());
    let repaints = std::sync::Arc::new(AtomicUsize::new(0));
    let count = repaints.clone();
    let repaint = std::sync::Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    let quickly = |what: &str, started: Instant| {
        let took = started.elapsed();
        assert!(
            took < Duration::from_secs(2),
            "{what} waited for the key file: {took:?}"
        );
    };

    let started = Instant::now();
    let mut pane = Pane::new(spec.clone(), repaint.clone());
    quickly("opening", started);
    let mut writer = reader();
    let started = Instant::now();
    pane.tick_reconnect();
    assert_eq!(pane.status(), Status::Connecting);
    pane.disconnect();
    quickly("disconnecting", started);
    let ended = pane.status();
    assert!(matches!(ended, Status::Closed { .. }), "{ended:?}");

    // The file arrives after all. The connection that asked for it is gone.
    let before = repaints.load(Ordering::SeqCst);
    writer.write_all(&content).unwrap();
    drop(writer);
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(20));
    while repaints.load(Ordering::SeqCst) == before {
        assert!(patience.left(), "the read never came back");
        std::thread::sleep(Duration::from_millis(5));
    }
    pane.tick_reconnect();
    assert_eq!(pane.status(), ended);
    assert!(pane.shared.pending.lock().unwrap().is_none());

    // Connecting again reads the file again, and this time its question is asked.
    pane.connect();
    let mut writer = reader();
    writer.write_all(&content).unwrap();
    drop(writer);
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(20));
    while pane.shared.pending.lock().unwrap().is_none() {
        assert!(patience.left(), "no question: {:?}", pane.status());
        pane.tick_reconnect();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(
        &*pane.shared.pending.lock().unwrap(),
        Some(Pending::Prompt(p)) if p.name.as_deref() == Some("SSH key passphrase")
    ));

    // Closing the tab in the middle of a read does not wait either.
    let other = Pane::new(spec, repaint);
    let writer = reader();
    let started = Instant::now();
    drop(other);
    quickly("closing", started);
    drop(writer);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A session held up by its key file names the file, in the pane and on its tab,
/// once the wait is long enough to notice (#899).
#[cfg(unix)]
#[test]
fn a_slow_key_file_is_named_while_the_session_waits() {
    use std::io::Write;
    use std::time::{Duration, Instant};

    const SAYS: &str = "Getting the key file id_slow ready\u{2026}";
    let dir = std::env::temp_dir().join(format!("linecon-key-slow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A pipe: whoever opens it to read waits for somebody to write.
    let key = dir.join("id_slow");
    let made = std::process::Command::new("mkfifo").arg(&key).status();
    assert!(made.unwrap().success());

    let mut app = App::new(location());
    let who = app.config.add_identity("lab", "lab");
    app.config.identity_mut(who).unwrap().key_file = key.display().to_string();
    app.config.settings.identity = Some(who);
    let mut to = target("127.0.0.1");
    to.port = Some(1);
    let id = app.config.add_session(None, "key-sw1", to).unwrap();
    let mut h = harness(app);
    h.run_steps(2);

    let started = Instant::now();
    h.state_mut().open_saved_for_test(id);
    let tab = format!("key-sw1, {SAYS}");
    while h.query_by_label(SAYS).is_none() || h.query_by_label(&tab).is_none() {
        let waited = started.elapsed();
        assert!(waited < Duration::from_secs(20), "never said what it reads");
        h.step();
        if started.elapsed() < Duration::from_millis(500) {
            assert!(h.query_by_label(SAYS).is_none(), "said so at once");
            h.get_by_label("key-sw1, Connecting\u{2026}");
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // The file arrives, and the session goes on to connect. Nothing listens on that port.
    let mut writer = std::fs::OpenOptions::new().write(true).open(&key).unwrap();
    writer.write_all(b"not a key\n").unwrap();
    drop(writer);
    let started = Instant::now();
    while !h.state().focused_pane_closed_for_test() {
        let waited = started.elapsed();
        assert!(waited < Duration::from_secs(60), "never went on");
        h.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    h.step();
    assert!(h.query_by_label(SAYS).is_none());
    assert!(h.query_by_label(&tab).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A name that will not resolve fails that session, without holding up the window.
#[test]
fn a_failed_lookup_closes_only_that_session() {
    use crate::pane::{Pane, Status};
    fn slow_failure(_: &str, _: u16) -> std::io::Result<Vec<std::net::IpAddr>> {
        std::thread::sleep(std::time::Duration::from_secs(2));
        Err(std::io::Error::other("no such host"))
    }
    let app = App::new(location());
    let target = Target {
        host: "sw1.example".to_string(),
        ..Default::default()
    };
    let spec = app.spec_for_test("sw", &target);
    let mut pane = Pane::new(spec, std::sync::Arc::new(|| {}));
    pane.look_up = slow_failure;
    let started = std::time::Instant::now();
    pane.connect();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "connect waited for the lookup"
    );
    assert_eq!(pane.status(), Status::Connecting);
    let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(20));
    while pane.status() == Status::Connecting && patience.left() {
        pane.tick_reconnect();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let Status::Closed { reason } = pane.status() else {
        panic!("still connecting");
    };
    let reason = reason.unwrap_or_default();
    assert!(reason.contains("sw1.example"), "{reason}");
}

#[test]
fn a_slow_old_lookup_does_not_replace_the_newest_answer() {
    use crate::pane::{Pane, Status};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn first_is_slow(_: &str, _: u16) -> std::io::Result<Vec<std::net::IpAddr>> {
        if CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
            std::thread::sleep(std::time::Duration::from_millis(800));
            return Err(std::io::Error::other("old answer"));
        }
        Err(std::io::Error::other("new answer"))
    }
    let app = App::new(location());
    let target = Target {
        host: "sw1.example".to_string(),
        ..Default::default()
    };
    let mut pane = Pane::new(app.spec_for_test("sw", &target), std::sync::Arc::new(|| {}));
    pane.look_up = first_is_slow;
    pane.connect();
    // The first connect's lookup has to be the slow one.
    while CALLS.load(Ordering::SeqCst) == 0 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    pane.connect();
    // Both answers are in before the window looks, the old one last.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    pane.tick_reconnect();
    let Status::Closed { reason } = pane.status() else {
        panic!("the newest answer was lost and the session waits forever");
    };
    let reason = reason.unwrap_or_default();
    assert!(reason.contains("new answer"), "{reason}");
}

#[test]
fn a_jump_host_is_looked_up_before_the_shared_thread_sees_it() {
    use crate::pane::{Pane, Status};
    static ASKED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    fn no_such_host(host: &str, _: u16) -> std::io::Result<Vec<std::net::IpAddr>> {
        ASKED.lock().unwrap().push(host.to_string());
        Err(std::io::Error::other("no such host"))
    }
    let app = App::new(location());
    let target = Target {
        host: "sw1.example".to_string(),
        ..Default::default()
    };
    let mut spec = app.spec_for_test("sw", &target);
    let hop = spec.settings.clone();
    spec.settings.via_jump_host(
        &linecon_engine::settings::JumpHost::parse("ops@bastion.example").unwrap(),
        &hop,
    );
    let mut pane = Pane::new(spec, std::sync::Arc::new(|| {}));
    pane.look_up = no_such_host;
    pane.connect();
    let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(20));
    while pane.status() == Status::Connecting && patience.left() {
        pane.tick_reconnect();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let Status::Closed { reason } = pane.status() else {
        panic!("still connecting");
    };
    let reason = reason.unwrap_or_default();
    assert!(
        reason.contains("could not look up bastion.example"),
        "{reason}"
    );
    assert_eq!(*ASKED.lock().unwrap(), ["bastion.example"]);
}

#[test]
fn the_finder_searches_sessions_by_name_address_and_folder() {
    let mut s = sample();
    let folder = s.app.config.add_folder(None, "Datacenter").unwrap();
    s.app
        .config
        .add_session(Some(folder), "edge-fw", target("172.16.9.9"))
        .unwrap();
    s.app.open_connection_finder_with("edge");
    let mut h = harness(s.app);
    h.run_steps(3);
    // The sidebar always shows it, so a match is a second one.
    let shown = |h: &Harness<'static, App>| h.get_all_by_label("edge-fw").count();
    assert_eq!(shown(&h), 2);
    // Only connections: commands are for the palette.
    assert!(h.query_by_label("Split right").is_none());
    for query in ["172.16", "datacenter", "EDGE-FW"] {
        h.state_mut().open_connection_finder_with(query);
        h.run_steps(3);
        assert_eq!(shown(&h), 2, "{query}");
    }
    h.state_mut()
        .open_connection_finder_with("nothing-like-this-here x");
    h.run_steps(3);
    assert_eq!(shown(&h), 1);
}

/// A saved match comes first, so Enter takes what was searched for.
#[test]
fn enter_in_the_finder_opens_the_saved_session_before_a_new_one() {
    let mut s = sample();
    let folder = s.app.config.add_folder(None, "Datacenter").unwrap();
    s.app
        .config
        .add_session(Some(folder), "edge-fw", target("127.0.0.1"))
        .unwrap();
    s.app.open_connection_finder_with("edge-fw");
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Connect to edge-fw");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 1);
    assert!(!h.state().focused_is_quick_for_test());
}

#[test]
fn the_finder_connects_to_something_new() {
    let app = App::new(location());
    let mut h = harness(app);
    h.state_mut()
        .open_connection_finder_with("admin@127.0.0.1:1");
    h.run_steps(3);
    h.get_by_label("Connect to admin@127.0.0.1:1");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 1);
    assert!(h.state().focused_is_quick_for_test());
}

/// On a slow frame the last typed characters and Enter arrive together. Enter must still
/// connect, to what was typed, and not be dropped.
#[test]
fn enter_typed_with_the_text_in_one_frame_still_connects() {
    let app = App::new(location());
    let mut h = harness(app);
    h.state_mut().open_connection_finder_with("");
    h.run_steps(2);
    // Straight into one frame's input: queued events would each get a frame of their own.
    let enter = |pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    h.input_mut().events.extend([
        egui::Event::Text("admin@127.0.0.1:1".into()),
        enter(true),
        enter(false),
    ]);
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 1, "the Enter was dropped");
    assert!(h.state().focused_is_quick_for_test());
}

#[test]
fn the_finder_shortcut_goes_to_the_app_and_not_the_device() {
    let mut h = harness(App::new(location()));
    h.run_steps(2);
    let shortcut = if cfg!(target_os = "macos") {
        egui::Modifiers::MAC_CMD
    } else {
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT
    };
    h.key_press_modifiers(shortcut, egui::Key::K);
    h.run_steps(2);
    assert!(h.state().palette_open_for_test());
    h.key_press_modifiers(shortcut, egui::Key::K);
    h.run_steps(2);
    assert!(!h.state().palette_open_for_test());
}

fn app_shortcut() -> egui::Modifiers {
    if cfg!(target_os = "macos") {
        egui::Modifiers::MAC_CMD
    } else {
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT
    }
}

/// One open session already gets the tab row, so the window names what it is connected to
/// and offers a new tab (#106). With nothing open the first screen keeps no row.
#[test]
fn a_single_open_session_shows_the_tab_row() {
    let mut s = sample();
    let mut h = harness(App::new(location()));
    h.run_steps(2);
    assert!(
        h.query_by_label("All tabs").is_none(),
        "no row with no tabs"
    );
    drop(h);
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"READY");
    let mut h = harness(s.app);
    h.run_steps(2);
    let list = h.get_by_label("All tabs").rect();
    assert!(
        h.query_all_by_label("core-sw1")
            .any(|n| (n.rect().center().y - list.center().y).abs() < 12.0),
        "the tab's name sits on the row"
    );
}

#[test]
fn a_new_tab_offers_saved_sessions_and_leaves_nothing_if_closed() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"BEFORE");
    let mut h = harness(s.app);
    h.run_steps(2);
    h.key_press_modifiers(app_shortcut(), egui::Key::T);
    h.run_steps(3);
    h.get_by_label("New tab");
    assert!(h.state().palette_open_for_test());
    assert_eq!(
        h.state().tab_count(),
        1,
        "not a real tab until something is chosen"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("New tab").is_none());
    assert!(!h.state().palette_open_for_test());
    assert_eq!(h.state().tab_count(), 1);
    assert!(h.state().focused_screen_contains("BEFORE"));
}

#[test]
fn choosing_in_a_new_tab_opens_it() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"BEFORE");
    s.app
        .config
        .add_session(None, "only-here", target("127.0.0.1"))
        .unwrap();
    let mut h = harness(s.app);
    h.run_steps(2);
    h.key_press_modifiers(app_shortcut(), egui::Key::T);
    h.run_steps(3);
    h.get_all_by_role(egui::accesskit::Role::TextInput)
        .last()
        .unwrap()
        .type_text("only-here");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 2);
    assert!(!h.state().palette_open_for_test());
}

/// Plain Ctrl+T means something to a device.
#[test]
fn only_the_app_shortcut_opens_a_new_tab() {
    let mut h = harness(App::new(location()));
    h.run_steps(2);
    if !cfg!(target_os = "macos") {
        h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::T);
        h.run_steps(2);
        assert!(!h.state().palette_open_for_test());
    }
}

#[test]
fn the_menus_run_the_same_commands_as_the_shortcuts() {
    if cfg!(target_os = "macos") {
        return; // native there, and the window has no menu row
    }
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.get_by_label("File").click();
    h.run_steps(3);
    h.get_by_label_contains("New Tab").click();
    h.run_steps(3);
    assert!(h.state().palette_open_for_test());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("File").click();
    h.run_steps(3);
    h.get_by_label_contains("Global settings").click();
    h.run_steps(3);
    // The sheet opened: its dialog is named after what it edits.
    h.get(
        egui_kittest::kittest::By::new()
            .role(egui::accesskit::Role::Dialog)
            .label("Global settings"),
    );
}

/// A demo session that holds the keyboard, for the menu bar keyboard tests.
fn terminal_with_keyboard() -> Harness<'static, App> {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.set_focused_live_for_test(true);
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
    h
}

/// True when the menu item whose label starts with `start` has the keyboard.
fn menu_item_has_keyboard(h: &Harness<'_, App>, start: &str) -> bool {
    use egui_kittest::kittest::{NodeT, Queryable};
    h.query_all_by_label_contains(start).any(|n| {
        let node = n.accesskit_node();
        node.label().is_some_and(|l| l.starts_with(start)) && node.is_focused()
    })
}

/// F10 takes the keyboard from the terminal to the menu bar, sends the device nothing, and
/// Esc gives it back (#147).
#[test]
fn f10_moves_the_keyboard_to_the_menu_bar_and_esc_gives_it_back() {
    if cfg!(target_os = "macos") {
        return; // the native menu bar has its own keyboard access
    }
    let mut h = terminal_with_keyboard();
    h.key_press(egui::Key::F10);
    h.run_steps(3);
    assert!(has_keyboard(&h, "File"), "F10 did not reach the menu bar");
    assert!(h.state().focused_sent_for_test().is_empty());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
    assert!(h.state().focused_sent_for_test().is_empty());
}

/// With no session open, F10 still reaches the menu bar.
#[test]
fn f10_reaches_the_menu_bar_with_no_session_open() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.key_press(egui::Key::F10);
    h.run_steps(3);
    assert!(has_keyboard(&h, "File"));
}

/// Pressing and releasing Alt with nothing between does what F10 does.
#[test]
fn tapping_alt_alone_moves_the_keyboard_to_the_menu_bar() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.run_steps(2);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "File"),
        "an Alt tap did not reach the menu bar"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

/// The system may report the same modifiers twice while Alt is down; that is still a tap.
#[test]
fn a_repeated_alt_report_is_still_a_tap() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.run_steps(2);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run_steps(3);
    assert!(has_keyboard(&h, "File"));
}

/// What a real keyboard sends for Alt: the key itself as well as the change of modifiers.
fn alt_key(h: &Harness<'static, App>, pressed: bool) {
    let held = if pressed {
        egui::Modifiers::ALT
    } else {
        egui::Modifiers::NONE
    };
    h.event(egui::Event::ModifiersChanged(held));
    h.event(egui::Event::Key {
        key: egui::Key::AltLeft,
        physical_key: Some(egui::Key::AltLeft),
        pressed,
        repeat: false,
        modifiers: held,
    });
}

/// The Alt key's own press and release are part of the tap, not something between.
#[test]
fn tapping_a_real_alt_key_moves_the_keyboard_to_the_menu_bar() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    alt_key(&h, true);
    h.run_steps(2);
    alt_key(&h, false);
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "File"),
        "an Alt tap did not reach the menu bar"
    );
    assert!(h.state().focused_sent_for_test().is_empty());
}

/// Alt+Tab away from the window releases Alt as the window loses the keyboard. That is not a
/// tap, so the terminal still has the keyboard on the way back.
#[test]
fn switching_windows_with_alt_leaves_the_keyboard_on_the_terminal() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    alt_key(&h, true);
    h.run_steps(2);
    // The release and the lost focus come together, so both belong in one frame.
    h.input_mut().events.extend([
        egui::Event::ModifiersChanged(egui::Modifiers::NONE),
        egui::Event::Key {
            key: egui::Key::AltLeft,
            physical_key: Some(egui::Key::AltLeft),
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::WindowFocused(false),
    ]);
    h.run_steps(3);
    h.event(egui::Event::WindowFocused(true));
    h.run_steps(3);
    assert!(!has_keyboard(&h, "File"), "Alt+Tab opened the menu bar");
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

/// A pointer left lying on another title doesn't take over the menu the keyboard opens. Moving
/// it to a title still switches to that menu.
#[test]
fn a_still_pointer_on_a_title_does_not_switch_the_menu_opened_by_keyboard() {
    if cfg!(target_os = "macos") {
        return;
    }
    use egui_kittest::kittest::Queryable;
    let mut h = terminal_with_keyboard();
    let help = off_tab_row(&h, egui_kittest::kittest::By::new().label("Help"))
        .rect()
        .center();
    h.event(egui::Event::PointerMoved(help));
    h.run_steps(3);
    h.key_press(egui::Key::F10);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(4);
    assert!(h.query_by_label("linecon0 Help").is_none());
    assert!(menu_item_has_keyboard(&h, "Global settings"));

    h.event(egui::Event::PointerMoved(help + egui::vec2(2.0, 0.0)));
    h.run_steps(4);
    assert!(h.query_by_label("linecon0 Help").is_some());
    assert!(h.query_by_label_contains("Global settings…").is_none());
}

/// Alt with a key is Meta for the device, not a trip to the menus.
#[test]
fn alt_with_a_key_stays_with_the_terminal() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    h.key_press_modifiers(egui::Modifiers::ALT, egui::Key::B);
    h.run_steps(3);
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
    assert!(!h.state().focused_sent_for_test().is_empty());
}

/// Shift+F10 and Alt+F10 are keys for the device, not the menu bar.
#[test]
fn f10_with_a_modifier_stays_with_the_terminal() {
    if cfg!(target_os = "macos") {
        return;
    }
    for modifiers in [egui::Modifiers::SHIFT, egui::Modifiers::ALT] {
        let mut h = terminal_with_keyboard();
        h.key_press_modifiers(modifiers, egui::Key::F10);
        h.run_steps(3);
        assert!(
            h.state().keyboard_on_terminal_for_test(&h.ctx),
            "{modifiers:?}"
        );
        assert!(
            !h.state().focused_sent_for_test().is_empty(),
            "{modifiers:?}"
        );
    }
}

/// With "Send F10 to the device" on, a plain F10 in the terminal goes to the device (htop and
/// mc quit on it) and the keyboard stays put; an Alt tap still reaches the menu bar (#617).
#[test]
fn f10_goes_to_the_device_when_chosen() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    h.state_mut().config.f10_to_device = true;
    h.key_press(egui::Key::F10);
    h.run_steps(3);
    assert!(
        h.state().keyboard_on_terminal_for_test(&h.ctx),
        "F10 took the keyboard to the menu bar"
    );
    assert_eq!(h.state().focused_sent_for_test(), b"\x1b[21~".to_vec());
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.run_steps(2);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "File"),
        "an Alt tap did not reach the menu bar"
    );
}

/// The F10 choice is in Settings on Windows and Linux, and off until ticked.
#[test]
fn f10_to_device_is_a_setting() {
    let mut app = App::new(location());
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    let label = "Send F10 to the device instead of opening the menu bar";
    if cfg!(target_os = "macos") {
        assert!(h.query_by_label(label).is_none());
        return;
    }
    assert!(!h.state().config.f10_to_device);
    h.get_by_label(label).click();
    h.run_steps(3);
    assert!(h.state().config.f10_to_device);
}

/// With the option on but no terminal holding the keyboard, F10 still opens the menu bar, so
/// it is never a dead key.
#[test]
fn f10_still_reaches_the_menu_bar_with_no_terminal_when_sent_to_the_device() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut app = App::new(location());
    app.config.f10_to_device = true;
    let mut h = harness(app);
    h.run_steps(3);
    h.key_press(egui::Key::F10);
    h.run_steps(3);
    assert!(has_keyboard(&h, "File"));
}

/// Left and Right walk the titles and wrap, Down opens a menu on its first item, and Enter
/// runs it.
#[test]
fn the_arrows_walk_the_menu_bar_and_enter_runs_an_item() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    h.key_press(egui::Key::F10);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(3);
    assert!(has_keyboard(&h, "Edit"));
    h.key_press(egui::Key::ArrowLeft);
    h.run_steps(3);
    assert!(has_keyboard(&h, "File"));
    h.key_press(egui::Key::ArrowLeft);
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "Help"),
        "Left from the first menu wraps to the last"
    );
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(4);
    assert!(
        menu_item_has_keyboard(&h, "Global settings"),
        "Down did not open File on its first item"
    );
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(
        h.state().settings_open_for_test(),
        Some(None),
        "Enter on Global settings did not open the global settings"
    );
    assert!(h.state().focused_sent_for_test().is_empty());
}

/// Left and Right go from a menu opened with the mouse to the one beside it, as they do from
/// one opened with the keyboard.
#[test]
fn left_and_right_change_menus_after_a_click_on_a_title() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    h.get_by_label("Edit").click();
    h.run_steps(3);
    let popup = |h: &Harness<'_, App>, item: &str| h.query_by_label_contains(item).is_some();
    assert!(popup(&h, "Copy"), "the click opened Edit");
    h.key_press(egui::Key::ArrowLeft);
    h.run_steps(4);
    assert!(popup(&h, "Global settings"), "Left opens File");
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(4);
    assert!(popup(&h, "Copy"), "Right opens Edit again");
    assert!(!popup(&h, "Global settings"), "and File has closed");
    // From an item, the keyboard goes to the first item of the next menu.
    h.key_press(egui::Key::ArrowLeft);
    h.run_steps(4);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    assert!(menu_item_has_keyboard(&h, "Global settings"));
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(4);
    assert!(popup(&h, "Copy"), "Right on an item opens Edit");
    assert!(
        h.state().other_widget_has_focus_for_test(&h.ctx),
        "on an item"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(!popup(&h, "Copy"));
    assert!(h.state().focused_sent_for_test().is_empty());
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

/// The Window menu's list of windows has the arrows to itself: Right goes into it and Left
/// comes back out, and only then does Left go on to the menu beside.
#[test]
fn left_and_right_work_the_menu_inside_the_window_menu() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    h.state_mut().add_demo_tab("core-sw2", None, b"");
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::MoveTabToNewWindow);
    h.run_steps(3);
    h.state_mut().set_current_window_for_test(0);
    h.run_steps(3);
    h.get_by_label("Window").click();
    h.run_steps(3);
    for _ in 0..20 {
        if menu_item_has_keyboard(&h, "Move Tab to Window") {
            break;
        }
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(3);
    }
    assert!(menu_item_has_keyboard(&h, "Move Tab to Window"));
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(4);
    assert!(
        !menu_item_has_keyboard(&h, "Move Tab to Window"),
        "Right goes into the list"
    );
    assert!(h.query_by_label_contains("Move Tab to Window").is_some());
    h.key_press(egui::Key::ArrowLeft);
    h.run_steps(4);
    assert!(
        menu_item_has_keyboard(&h, "Move Tab to Window"),
        "Left comes back out"
    );
    h.key_press(egui::Key::ArrowLeft);
    h.run_steps(4);
    assert!(
        h.query_by_label_contains("Move Tab to Window").is_none(),
        "Left goes on to the Session menu"
    );
}

/// Enter on a menu title opens the menu on its first item, as Down does.
#[test]
fn enter_on_a_menu_title_opens_it_on_its_first_item() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    h.key_press(egui::Key::F10);
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(menu_item_has_keyboard(&h, "Global settings"));
    assert!(h.state().focused_sent_for_test().is_empty());
}

/// Esc from an open menu closes it and puts the keyboard back in the terminal.
#[test]
fn esc_from_an_open_menu_gives_the_keyboard_back() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = terminal_with_keyboard();
    h.key_press(egui::Key::F10);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(4);
    assert!(h.query_by_label_contains("New Tab").is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(h.query_by_label_contains("New Tab").is_none());
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

#[test]
fn check_for_updates_is_only_on_builds_that_can() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.get_by_label("File").click();
    h.run_steps(3);
    assert!(h.query_by_label("Check for Updates…").is_none());
    h.key_press(egui::Key::Escape);
    h.state_mut().set_update_key([1; 32]);
    h.state_mut().set_update_checks(Some(false));
    h.run_steps(3);
    h.get_by_label("File").click();
    h.run_steps(3);
    assert!(h.query_by_label("Check for Updates…").is_some());
}

#[test]
fn about_shows_the_version_and_closes() {
    let mut h = harness(App::new(location()));
    h.state_mut().open_about_for_test();
    h.run_steps(3);
    // The welcome text behind the dialog also says the version.
    assert_eq!(h.query_all_by_label_contains("Version ").count(), 2);
    h.get_by_label("By Tony Mattke");
    assert!(h.query_by_label("line con 0").is_none());
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert_eq!(h.query_all_by_label_contains("Version ").count(), 1);
}

/// The frame timing is for bug reports, so About keeps it behind a closed "Diagnostics" heading.
#[test]
fn about_keeps_frame_timing_behind_a_diagnostics_heading() {
    use egui_kittest::kittest::NodeT;
    let drawing = |h: &Harness<'_, App>| {
        h.root().children_recursive().any(|n| {
            let n = n.accesskit_node();
            n.value()
                .or_else(|| n.label())
                .is_some_and(|t| t.starts_with("Drawing"))
        })
    };
    let mut h = harness(App::new(location()));
    h.state_mut().open_about_for_test();
    h.run_steps(3);
    h.get_by_label("Diagnostics");
    assert!(
        !drawing(&h),
        "frame timing shown before Diagnostics is opened"
    );
    h.get_by_label("Diagnostics").click();
    h.run_steps(3);
    assert!(
        drawing(&h),
        "frame timing missing after Diagnostics is opened"
    );
}

#[test]
fn the_session_manager_lists_searches_and_edits() {
    let mut s = sample();
    let folder = s.app.config.add_folder(None, "Datacenter").unwrap();
    s.app
        .config
        .add_session(Some(folder), "edge-fw", target("172.16.9.9"))
        .unwrap();
    let mut h = harness(s.app);
    h.run_steps(2);
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    assert!(h.state().manager_open_for_test());
    h.get_by_label("New session");
    let boxes =
        |h: &Harness<'static, App>| h.get_all_by_role(egui::accesskit::Role::TextInput).count();
    assert!(boxes(&h) >= 2);
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert!(!h.state().manager_open_for_test());
}

/// The size each piece of painted text containing `part` was laid out at.
fn painted_sizes(h: &Harness<'static, App>, part: &str) -> Vec<f32> {
    fn walk(shape: &egui::Shape, part: &str, out: &mut Vec<f32>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, part, out)),
            egui::Shape::Text(text) if text.galley.text().contains(part) => {
                out.push(text.galley.job.sections[0].format.font_id.size);
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in &h.output().shapes {
        walk(&clipped.shape, part, &mut out);
    }
    out
}

/// A search result in the manager is one row: the whole width picks it, and where it is
/// reads nearly as large as its name (#768).
#[test]
fn a_manager_search_result_is_one_full_width_row() {
    let mut s = sample();
    let folder = s.app.config.add_folder(None, "Datacenter").unwrap();
    s.app
        .config
        .add_session(Some(folder), "edge-fw", target("172.16.9.9"))
        .unwrap();
    let mut h = harness(s.app);
    h.run_steps(2);
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    h.get_by_label("Search sessions").type_text("edge");
    h.run_steps(3);
    screenshot(&mut h, "manager-search");
    let search = h.get_by_label("Search sessions").rect();
    // The sidebar lists the session too; the result is the one in the window.
    let row = h
        .get_all_by_label("edge-fw")
        .max_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x))
        .unwrap()
        .rect();
    assert!(
        row.max.x >= search.max.x - 1.0,
        "the row stops short: {row:?} against {search:?}"
    );
    let detail = painted_sizes(&h, "172.16.9.9");
    let [detail] = detail[..] else {
        panic!("the folder and address are painted once: {detail:?}");
    };
    let name = painted_sizes(&h, "edge-fw").into_iter().fold(0.0, f32::max);
    assert!(name - detail <= 1.0, "name {name}, detail {detail}");
}

/// Hovering a session row says where it connects, in the sidebar and in the manager.
#[test]
fn hovering_a_session_row_shows_its_address() {
    let mut s = sample();
    let ops = s.app.config.add_identity("ops", "netadmin");
    // Set on a folder above the session, so it has to be inherited.
    let dc = s.app.config.nodes[0].id();
    s.app.config.overrides_mut(dc).unwrap().identity = Some(ops);
    let mut h = harness(s.app);
    h.run_steps(2);
    h.get_by_label("console-server").hover();
    h.run_steps(8);
    h.get_by_label("172.16.4.9:2003");
    h.get_by_label("core-sw1").hover();
    h.run_steps(8);
    h.get_by_label("netadmin@10.20.0.2");
    h.get_by_label("Bench console").hover();
    h.run_steps(8);
    h.get_by_label("/dev/ttyUSB0 9600");

    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    assert!(h.state().manager_open_for_test());
    // The sidebar still has its own row; the manager's is the later one.
    h.get_all_by_label("core-sw2").last().unwrap().hover();
    h.run_steps(8);
    h.get_by_label("netadmin@10.20.0.3");
}

/// Choosing the manager means no sidebar at all, not a hidden one.
#[test]
fn choosing_the_session_manager_removes_the_sidebar_and_stays() {
    use crate::app::Command;
    let place = location();
    let app = App::new(place.clone());
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h.query_by_label("‹").is_some(), "the sidebar starts on");
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, Command::ToggleSessionManagerPreference);
    h.run_steps(3);
    assert!(h.state().manager_open_for_test());
    h.get_by_label("Close").click();
    h.run_steps(3);
    // No sidebar, no strip, and Cmd+B cannot bring it back.
    assert!(h.query_by_label("‹").is_none());
    assert!(h.query_by_label("›").is_none());
    h.key_press_modifiers(app_shortcut(), egui::Key::B);
    h.run_steps(3);
    assert!(h.query_by_label("‹").is_none());
    h.state_mut().save_for_test();
    drop(h);
    // Across a restart too. The lock went with the first window.
    let mut h = harness(App::new(place));
    h.run_steps(3);
    assert!(h.query_by_label("‹").is_none());
    assert!(h.query_by_label("›").is_none());
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, Command::ToggleSessionManagerPreference);
    h.run_steps(3);
    h.get_by_label("‹");
}

#[test]
fn messages_are_still_seen_with_no_sidebar() {
    let mut s = sample();
    s.app.config.use_session_manager = true;
    s.app.show_info_for_test("Saved the thing");
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Saved the thing");
}

/// A notice has a place of its own: the session list stays where it is, and with the sidebar
/// hidden the notice is still shown.
#[test]
fn a_notice_does_not_move_the_session_list() {
    let long = "Logging to /home/someone/.config/linecon/logs/core-sw1-2026-03-02-140509.log";
    let mut s = sample();
    let mut h = {
        s.app.config.use_session_manager = false;
        harness(s.app)
    };
    h.run_steps(3);
    let before = h.get_by_label("core-sw1").rect();
    h.state_mut().show_info_for_test(long);
    h.run_steps(3);
    h.get_by_label(long);
    let after = h.get_by_label("core-sw1").rect();
    assert_eq!(before, after, "the notice moved the session list");

    let mut s = sample();
    s.app.show_info_for_test(long);
    s.app.hide_sidebar_for_test();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label(long);
}

/// While About is up, keys are for it, including the Esc that closes it.
#[test]
fn the_about_box_keeps_keys_from_the_device() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 64];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    let settle = |h: &mut Harness<'static, App>| {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(600);
        while std::time::Instant::now() < until {
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    settle(&mut h);
    h.state_mut().open_about_for_test();
    h.run_steps(3);
    h.key_press(egui::Key::A);
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert!(
        h.query_by_label_contains("Version ").is_none(),
        "still open"
    );
    let got: Vec<u8> = rx.try_iter().flatten().collect();
    assert!(got.is_empty(), "sent to the device: {got:?}");
}

fn has_keyboard(h: &Harness<'static, App>, label: &str) -> bool {
    use egui_kittest::kittest::NodeT;
    off_tab_row(h, egui_kittest::kittest::By::new().label(label))
        .accesskit_node()
        .is_focused()
}

fn host_key_prompt(known_types: Vec<String>, changed: bool) -> HostKeyPrompt {
    HostKeyPrompt {
        host: "10.20.0.2".into(),
        key_type: "ssh-ed25519".into(),
        key: "abc".into(),
        port: 22,
        description: "The fingerprint is:\n  ssh-ed25519 255 SHA256:abcdef".into(),
        known_types,
        changed,
        forgotten: false,
        unread: false,
    }
}

/// Enter takes a key the first time a host is seen, and nothing has to be clicked.
#[test]
fn enter_trusts_a_new_host() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app
        .demo_pending(Pending::HostKey(host_key_prompt(Vec::new(), false)));
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(has_keyboard(&h, "Trust and remember"));
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.query_by_label("Trust and remember").is_none());
}

/// A contradicted key must never be one keystroke from being trusted.
#[test]
fn enter_never_trusts_a_changed_key() {
    for (known, changed) in [(Vec::new(), true), (vec!["ssh-rsa".to_string()], false)] {
        let mut s = sample();
        s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
        s.app
            .demo_pending(Pending::HostKey(host_key_prompt(known, changed)));
        let mut h = harness(s.app);
        h.run_steps(3);
        assert!(has_keyboard(&h, "Cancel"));
        assert!(!has_keyboard(&h, "Trust and remember"));
    }
}

fn cert_decision(
    reason: linecon_engine::tls::Reason,
    previous: Option<&str>,
) -> linecon_engine::tls::CertDecision {
    linecon_engine::tls::CertDecision {
        reason,
        spki: "ab".repeat(32),
        cert: "cd".repeat(32),
        previous: previous.map(str::to_string),
    }
}

/// A certificate seen for the first time shows both fingerprints, and Enter trusts it.
#[test]
fn a_new_certificate_card_shows_the_fingerprints_and_enter_trusts_it() {
    use linecon_engine::tls::Reason;
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app
        .demo_pending(Pending::Cert(cert_decision(Reason::Unknown, None)));
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h.query_by_label_contains("New certificate").is_some());
    assert!(h.query_by_label_contains(&"ab".repeat(32)).is_some());
    assert!(h.query_by_label_contains(&"cd".repeat(32)).is_some());
    assert!(has_keyboard(&h, "Trust and remember"));
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.query_by_label("Trust and remember").is_none());
}

/// A certificate that is not the remembered one is shown as a warning with the old pin, and
/// no single keystroke trusts it.
#[test]
fn a_changed_certificate_card_warns_and_enter_never_trusts_it() {
    use linecon_engine::tls::Reason;
    for reason in [
        Reason::Changed,
        Reason::NameMismatch,
        Reason::Expired,
        Reason::UntrustedAuthority,
    ] {
        let mut s = sample();
        s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
        let previous = (reason == Reason::Changed).then(|| "ef".repeat(32));
        s.app
            .demo_pending(Pending::Cert(cert_decision(reason, previous.as_deref())));
        let mut h = harness(s.app);
        h.run_steps(3);
        if reason == Reason::Changed {
            assert!(h.query_by_label_contains("CHANGED").is_some());
            assert!(h.query_by_label_contains(&"ef".repeat(32)).is_some());
        }
        assert!(has_keyboard(&h, "Cancel"));
        assert!(!has_keyboard(&h, "Trust and remember"));
    }
}

/// A key made with ssh-keygen, as PuTTY stores it, and the fingerprint ssh-keygen gives it.
const ED25519_KEY: &str = "0x2ed6c25c3d564cbff378acc2643f961ada289a2477c656ad17bfa9b4614f6a5a,0x20a7667929119282d116f059fa3097e5f44f6bcbfd81fdb8d9fb9d219dc746d1";

const ED25519_FINGERPRINT: &str = "SHA256:9LDzacnRwJvKZWDJqqrYNKYmVtzR7XQp0mJs+E702vc";

fn remember_keys(app: &App, lines: &str) -> std::path::PathBuf {
    let path = app.known_hosts_file_for_test();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, lines).unwrap();
    path
}

fn reopened(path: &std::path::Path) -> linecon_engine::hostkeys::KnownHostsFile {
    linecon_engine::hostkeys::KnownHostsFile::open(path).unwrap()
}

/// With trust for new host keys on, a known hosts file that cannot be read must not make
/// every host look new: a changed key would then be trusted without a question.
#[test]
fn an_unreadable_known_hosts_file_turns_off_trust_for_new_hosts() {
    let target = Target {
        host: "10.20.0.2".to_string(),
        ..Default::default()
    };

    let mut app = App::new(location());
    app.config_mut_for_test().trust_new_host_keys = true;
    assert!(app.spec_for_test("sw", &target).trust_new_host_keys);

    let location = location();
    // A folder where the file should be: it is there, and it cannot be read as one.
    std::fs::create_dir_all(location.known_hosts_file()).unwrap();
    let mut app = App::new(location);
    app.config_mut_for_test().trust_new_host_keys = true;
    assert!(!app.spec_for_test("sw", &target).trust_new_host_keys);
}

/// The global SSH settings list every remembered key with its fingerprint, find one by
/// host, and forget it only once the question is answered.
#[test]
fn remembered_host_keys_are_listed_searched_and_forgotten() {
    use linecon_engine::hostkeys::HostKeyStore;
    let mut app = App::new(location());
    let path = remember_keys(
        &app,
        &format!("10.20.0.2 22 ssh-ed25519 {ED25519_KEY}\nedge-rtr1 2222 ssh-ed25519 0x1,0x2\n"),
    );
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("SSH").click();
    h.run_steps(3);
    h.get_by_label("Remembered host keys");
    wait_for_label(&mut h, "10.20.0.2:22");
    h.get_by_label("edge-rtr1:2222");
    h.get_by_label_contains(ED25519_FINGERPRINT);
    // Where the file is, and a way to it.
    h.get_by_label_contains(&path.display().to_string());
    // The help lines above push this below the fold on a short window.
    h.get_by_label("Show in folder").scroll_to_me();
    h.run_steps(6);
    h.get_by_label("Show in folder").click();
    h.run_steps(2);
    assert_eq!(
        h.state().revealed_for_test().as_deref(),
        Some(path.as_path())
    );

    h.get_by_label("Search host keys").focus();
    h.run_steps(1);
    h.get_by_label("Search host keys").type_text("10.20");
    h.run_steps(3);
    assert!(h.query_by_label("edge-rtr1:2222").is_none());
    assert_eq!(h.get_all_by_label("Forget").count(), 1);

    // Cancel keeps it.
    h.get_by_label("Forget").scroll_to_me();
    h.run();
    h.get_by_label("Forget").click();
    h.run_steps(3);
    h.get_by_label_contains("Forget the host key for 10.20.0.2:22?");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Forget the host key").is_none());
    assert_eq!(
        reopened(&path).check("10.20.0.2", 22, "ssh-ed25519", ED25519_KEY),
        linecon_engine::hostkeys::HostKeyLookup::Match
    );

    h.get_by_label("Forget").scroll_to_me();
    h.run();
    h.get_by_label("Forget").click();
    h.run_steps(3);
    h.get_by_label("Forget key").click();
    wait_for_forget(&mut h, "Forgot the host key for 10.20.0.2:22.");
    h.run_steps(3);
    let store = reopened(&path);
    assert_eq!(
        store.check("10.20.0.2", 22, "ssh-ed25519", ED25519_KEY),
        linecon_engine::hostkeys::HostKeyLookup::Unknown
    );
    assert!(store.forgotten("10.20.0.2", 22));
    assert_eq!(
        store.check("edge-rtr1", 2222, "ssh-ed25519", "0x1,0x2"),
        linecon_engine::hostkeys::HostKeyLookup::Match
    );
    assert!(h.query_by_label("10.20.0.2:22").is_none());
}

/// The writing end of a pipe, once somebody has opened the pipe to read it.
#[cfg(unix)]
fn open_once_read(pipe: &std::path::Path) -> std::fs::File {
    use std::os::unix::fs::OpenOptionsExt;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        // Without this flag it would wait for a reader for ever. With it, having none is an error.
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(pipe);
        match opened {
            Ok(opened) => return opened,
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => {}
            Err(e) => panic!("could not open {}: {e}", pipe.display()),
        }
        assert!(
            std::time::Instant::now() < end,
            "nobody opened {} to read it",
            pipe.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The list is read from a file that can be slow to answer. The window must not wait for it.
#[cfg(unix)]
#[test]
fn the_window_keeps_drawing_while_the_remembered_host_keys_are_read() {
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut app = App::new(location());
    let path = remember_keys(&app, "");
    // A pipe: whoever opens it to read waits for somebody to write.
    std::fs::remove_file(&path).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&path).status();
    assert!(made.unwrap().success());
    // The file answers when the test says so. If the window is waiting for it, the test can't,
    // so it answers by itself in the end and that is what fails.
    let (answer, told) = std::sync::mpsc::channel::<()>();
    let gave_up = std::sync::Arc::new(AtomicBool::new(false));
    let disk = std::thread::spawn({
        let (path, gave_up) = (path.clone(), gave_up.clone());
        move || {
            if told
                .recv_timeout(std::time::Duration::from_secs(20))
                .is_err()
            {
                gave_up.store(true, Ordering::SeqCst);
            }
            let line = format!("10.20.0.2 22 ssh-ed25519 {ED25519_KEY}\n");
            // Only once it is being read. Whoever came after the change would find the file, and
            // nobody would read the pipe. Later reads get the same from the file.
            let mut pipe = open_once_read(&path);
            let file = path.with_extension("new");
            std::fs::write(&file, &line).unwrap();
            std::fs::rename(&file, &path).unwrap();
            pipe.write_all(line.as_bytes()).unwrap();
        }
    });

    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("SSH").click();
    h.run_steps(3);
    assert!(
        !gave_up.load(Ordering::SeqCst),
        "the window waited for the known hosts file"
    );
    h.get_by_label("Remembered host keys");
    // Not known yet, so it must not say there are none.
    h.get_by_label("Reading the known hosts file.");
    assert!(h
        .query_by_label("No host keys are remembered yet.")
        .is_none());
    answer.send(()).unwrap();
    disk.join().unwrap();
    wait_for_label(&mut h, "10.20.0.2:22");
    assert!(h.query_by_label("Reading the known hosts file.").is_none());
}

/// A session's SSH settings show the key remembered for its own host, with a way to forget it.
#[test]
fn a_session_can_forget_its_own_host_key() {
    use linecon_engine::hostkeys::HostKeyStore;
    let mut s = sample();
    let path = remember_keys(
        &s.app,
        &format!("10.20.0.2 22 ssh-ed25519 {ED25519_KEY}\n10.20.0.3 22 ssh-ed25519 0x1,0x2\n"),
    );
    s.app.inspect(s.core_sw);
    let mut h = harness(s.app);
    h.run_steps(3);
    // The first is the section; the protocol picker has one too.
    h.get_all_by_label("SSH").next().unwrap().click();
    h.run_steps(3);
    wait_for_label(&mut h, "Forget host key");
    h.get_by_label_contains(ED25519_FINGERPRINT);
    // Only this session's host.
    assert!(h.query_by_label("10.20.0.3:22").is_none());
    h.get_by_label("Forget host key").scroll_to_me();
    h.run();
    h.get_by_label("Forget host key").click();
    h.run_steps(3);
    h.get_by_label("Forget key").click();
    wait_for_forget(&mut h, "Forgot the host key for 10.20.0.2:22.");
    h.run_steps(3);
    h.get_by_label_contains("No host key is remembered for 10.20.0.2:22");
    let store = reopened(&path);
    assert!(store.forgotten("10.20.0.2", 22));
    assert_eq!(
        store.check("10.20.0.3", 22, "ssh-ed25519", "0x1,0x2"),
        linecon_engine::hostkeys::HostKeyLookup::Match
    );
}

/// The connection goes on with the key it was given, so the window has to say it is not kept.
#[test]
fn a_host_key_that_could_not_be_saved_is_reported() {
    use linecon_engine::hostkeys::HostKeyStore;
    let app = App::new(location());
    let path = remember_keys(&app, &format!("10.20.0.2 22 ssh-ed25519 {ED25519_KEY}\n"));
    let store = app.host_key_store_for_test();
    store.refresh();
    std::fs::remove_file(&path).unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    let notice = "The host key for 10.20.0.3:22 was not saved";
    assert!(h.query_by_label_contains(notice).is_none());
    store.store("10.20.0.3", 22, "ssh-ed25519", "0x1,0x2");
    h.run_steps(3);
    assert!(h.query_by_label_contains(notice).is_some());
    assert!(!path.exists());
}

/// Forgetting a key waits for the lock other copies of linecon share. The window must not.
#[test]
fn the_window_keeps_drawing_while_a_forget_waits_for_the_lock() {
    use linecon_engine::hostkeys::HostKeyStore;
    let mut s = sample();
    let path = remember_keys(&s.app, &format!("10.20.0.2 22 ssh-ed25519 {ED25519_KEY}\n"));
    s.app.inspect(s.core_sw);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_label("SSH").next().unwrap().click();
    h.run_steps(3);
    wait_for_label(&mut h, "Forget host key");
    h.get_by_label("Forget host key").scroll_to_me();
    h.run();
    h.get_by_label("Forget host key").click();
    h.run_steps(3);

    let lock = std::fs::File::create(path.with_extension("lock")).unwrap();
    lock.lock().unwrap();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let told = released
            .recv_timeout(std::time::Duration::from_secs(5))
            .is_ok();
        drop(lock);
        told
    });
    h.get_by_label("Forget key").click();
    h.run_steps(3);
    let _ = release.send(());
    assert!(holder.join().unwrap(), "the window waited for the lock");

    wait_for_forget(&mut h, "Forgot the host key for 10.20.0.2:22.");
    assert!(reopened(&path).forgotten("10.20.0.2", 22));
}

/// Quitting straight after a forget still forgets the key.
#[test]
fn a_forget_under_way_is_finished_before_linecon_quits() {
    use linecon_engine::hostkeys::HostKeyStore;
    let mut s = sample();
    let path = remember_keys(&s.app, &format!("10.20.0.2 22 ssh-ed25519 {ED25519_KEY}\n"));
    s.app.inspect(s.core_sw);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_label("SSH").next().unwrap().click();
    h.run_steps(3);
    wait_for_label(&mut h, "Forget host key");
    h.get_by_label("Forget host key").scroll_to_me();
    h.run();
    h.get_by_label("Forget host key").click();
    h.run_steps(3);

    let lock = std::fs::File::create(path.with_extension("lock")).unwrap();
    lock.lock().unwrap();
    h.get_by_label("Forget key").click();
    h.run_steps(2);
    let holder = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(lock);
    });
    h.state_mut().finish_before_exit();
    assert!(reopened(&path).forgotten("10.20.0.2", 22));
    holder.join().unwrap();
}

/// Steps the window until it says what became of a forget.
fn wait_for_forget(h: &mut Harness<'_, App>, message: &str) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while h.query_by_label_contains(message).is_none() {
        assert!(std::time::Instant::now() < end, "never said {message:?}");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run_steps(1);
    }
}

/// Waits for something that is read away from the window.
fn wait_for_label(h: &mut Harness<'_, App>, label: &str) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while h.query_all_by_label_contains(label).next().is_none() {
        assert!(std::time::Instant::now() < end, "never showed {label:?}");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run_steps(1);
    }
}

/// After a forget, the question says why it is asked, and Enter does not trust the key.
#[test]
fn a_forgotten_host_is_asked_about_with_cancel_first() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::HostKey(HostKeyPrompt {
        forgotten: true,
        ..host_key_prompt(Vec::new(), false)
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Forgotten host key for core-sw1 (10.20.0.2)");
    assert!(has_keyboard(&h, "Cancel"));
    assert!(!has_keyboard(&h, "Trust and remember"));
}

/// Without the remembered keys nothing says that the host is new, and Enter does not trust it.
#[test]
fn a_host_is_not_called_new_when_the_remembered_keys_cannot_be_read() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::HostKey(HostKeyPrompt {
        unread: true,
        ..host_key_prompt(Vec::new(), false)
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Unchecked host key for core-sw1 (10.20.0.2)");
    h.get_by_label_contains("could not be read");
    assert!(h.query_by_label_contains("first connection").is_none());
    assert!(has_keyboard(&h, "Cancel"));
    assert!(!has_keyboard(&h, "Trust and remember"));
}

/// Typing in a field stays in that field when a question arrives.
#[test]
fn a_host_key_question_does_not_take_a_field_from_the_user() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let mut h = harness(s.app);
    h.run_steps(3);
    let field = egui::Id::unique("some-field");
    h.ctx.memory_mut(|m| m.request_focus(field));
    h.state_mut()
        .demo_pending(Pending::HostKey(host_key_prompt(Vec::new(), false)));
    h.run_steps(1);
    assert!(!has_keyboard(&h, "Trust and remember"));
}

/// Escape cancels a question only when the keyboard is on that question or its own pane.
#[test]
fn escape_in_the_other_pane_leaves_a_host_key_question() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.split_demo(b"");
    s.app
        .demo_pending(Pending::HostKey(host_key_prompt(Vec::new(), false)));
    let mut h = harness(s.app);
    h.run_steps(3);
    let (panes, asking) = h.state().window_panes_for_test(0).remove(0);
    let other = panes.into_iter().find(|p| *p != asking).unwrap();
    let terminal = h.state().terminal_rect_for_test(&h.ctx, other).unwrap();
    // Near the foot of the pane, below any card.
    let at = terminal.center_bottom() - egui::vec2(0.0, 12.0);
    h.hover_at(at);
    h.run_steps(1);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(2);
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.query_by_label("Trust and remember").is_some());
}

/// A pane at a host key question with the keyboard nowhere, as it is when the question
/// arrives with no terminal typing.
fn asking_with_the_keyboard_nowhere() -> Harness<'static, App> {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app
        .demo_pending(Pending::HostKey(host_key_prompt(Vec::new(), false)));
    let mut h = harness(s.app);
    h.run_steps(3);
    h.ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
    h.run_steps(2);
    h
}

/// Escape goes to what lies over the pane, and the question behind it stays.
fn escape_closes_only_what_is_on_top(h: &mut Harness<'static, App>, on_top: &str) {
    assert!(h.query_by_label(on_top).is_some(), "{on_top} is up");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label(on_top).is_none(), "{on_top} closed");
    assert!(
        h.query_by_label("Trust and remember").is_some(),
        "the question under {on_top} stays"
    );
}

// macOS shows its menus outside the window; the row menu test covers the rule there.
#[cfg(not(target_os = "macos"))]
#[test]
fn escape_on_a_menu_over_a_question_closes_only_the_menu() {
    let mut h = asking_with_the_keyboard_nowhere();
    h.get_by_label("View").click();
    h.run_steps(3);
    assert!(egui::Popup::is_any_open(&h.ctx));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert!(h.query_by_label("Trust and remember").is_some());
    // With the menu gone, the next Escape is for the question.
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Trust and remember").is_none());
}

#[test]
fn escape_on_a_row_menu_over_a_question_closes_only_the_menu() {
    let mut h = asking_with_the_keyboard_nowhere();
    h.get_by_label("edge-rtr1").click_secondary();
    h.run_steps(3);
    assert!(egui::Popup::is_any_open(&h.ctx));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert!(h.query_by_label("Trust and remember").is_some());
}

/// With the settings open the question is drawn over them, so Escape is its own.
#[test]
fn escape_on_a_question_over_the_settings_answers_only_the_question() {
    let mut h = asking_with_the_keyboard_nowhere();
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::GlobalSettings);
    h.run_steps(3);
    assert!(h.query_by_label("Trust and remember").is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Trust and remember").is_none());
    assert!(h.state().settings_open_for_test().is_some());
}

#[test]
fn escape_on_about_over_a_question_closes_only_about() {
    let mut h = asking_with_the_keyboard_nowhere();
    h.state_mut().open_about_for_test();
    h.run_steps(3);
    escape_closes_only_what_is_on_top(&mut h, "By Tony Mattke");
}

#[test]
fn escape_on_the_close_question_leaves_the_question_under_it() {
    let mut h = asking_with_the_keyboard_nowhere();
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::ClosePane);
    h.run_steps(3);
    escape_closes_only_what_is_on_top(&mut h, "Don't ask again");
}

#[test]
fn escape_in_the_palette_over_a_question_closes_only_the_palette() {
    let mut h = asking_with_the_keyboard_nowhere();
    h.state_mut().open_palette("");
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!h.state().palette_open_for_test());
    assert!(h.query_by_label("Trust and remember").is_some());
}

#[test]
fn escape_in_a_field_outside_a_password_prompt_leaves_it() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let mut h = harness(s.app);
    h.run_steps(3);
    h.state_mut().open_search_for_test();
    h.run_steps(3);
    h.get_by_label("Search scrollback").focus();
    h.run_steps(2);
    let field = h.ctx.memory(|m| m.focused()).expect("the find bar has it");
    h.state_mut().demo_pending(Pending::Prompt(Prompt {
        name: Some("SSH password".into()),
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "admin@10.20.0.2's password: ".into(),
            echo: false,
            hover: None,
        }],
    }));
    h.run_steps(2);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(
        h.query_by_label("Cancel").is_some(),
        "the prompt is still up"
    );
}

#[test]
fn only_a_host_with_nothing_remembered_counts_as_new() {
    assert!(host_key_prompt(Vec::new(), false).is_new_host());
    assert!(!host_key_prompt(Vec::new(), true).is_new_host());
    assert!(!host_key_prompt(vec!["ssh-rsa".into()], false).is_new_host());
    let forgotten = HostKeyPrompt {
        forgotten: true,
        ..host_key_prompt(Vec::new(), false)
    };
    assert!(!forgotten.is_new_host(), "a forgotten host asks again");
    assert_eq!(
        host_key_prompt(Vec::new(), false).fingerprint(),
        "ssh-ed25519 255 SHA256:abcdef"
    );
}

#[test]
fn the_session_manager_opens_with_the_keyboard_in_its_search() {
    let mut h = harness(App::new(location()));
    h.run_steps(2);
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(egui::Id::unique("linecon-manager-search"))
    );
}

/// The manager open over a demo session whose terminal had the keyboard.
fn manager_over_a_session() -> Harness<'static, App> {
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.add_demo_tab("core-sw1", Some(core_sw), b"core-sw1#");
    let mut h = harness(app);
    h.run_steps(3);
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    assert!(h.state().manager_open_for_test());
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(egui::Id::unique("linecon-manager-search"))
    );
    h
}

#[test]
fn esc_closes_the_session_manager_and_gives_the_terminal_the_keyboard() {
    let mut h = manager_over_a_session();
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(!h.state().manager_open_for_test(), "still open");
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

#[test]
fn the_first_esc_clears_the_manager_search_and_the_second_closes() {
    let mut h = manager_over_a_session();
    h.event(egui::Event::Text("core".into()));
    h.run_steps(3);
    assert_eq!(h.state().manager_search_for_test(), "core");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(
        h.state().manager_open_for_test(),
        "closed with text in the search"
    );
    assert_eq!(h.state().manager_search_for_test(), "");
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(egui::Id::unique("linecon-manager-search"))
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(!h.state().manager_open_for_test(), "still open");
}

#[test]
fn the_close_window_key_closes_the_session_manager_and_no_pane() {
    let mut h = manager_over_a_session();
    let close_window = if cfg!(target_os = "macos") {
        egui::Modifiers::MAC_CMD
    } else {
        egui::Modifiers::CTRL
    };
    h.key_press_modifiers(close_window, egui::Key::W);
    h.run_steps(4);
    assert!(!h.state().manager_open_for_test(), "still open");
    assert_eq!(h.state().tab_count_for_test(), 1);
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
    // The app's own close chord means the window in front too, not the pane behind it.
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    assert!(h.state().manager_open_for_test());
    h.key_press_modifiers(app_shortcut(), egui::Key::W);
    h.run_steps(4);
    assert!(!h.state().manager_open_for_test(), "still open");
    assert_eq!(h.state().tab_count_for_test(), 1);
}

#[test]
fn the_manager_shortcut_closes_the_manager_too() {
    let mut h = manager_over_a_session();
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(4);
    assert!(!h.state().manager_open_for_test(), "still open");
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

#[test]
fn esc_leaves_the_manager_open_while_a_row_is_renamed() {
    let mut h = manager_over_a_session();
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    h.key_press(egui::Key::F2);
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(
        h.state().manager_open_for_test(),
        "the rename's Esc closed the window"
    );
}

#[test]
fn down_from_the_empty_manager_search_moves_into_the_tree_and_up_comes_back() {
    let mut h = manager_over_a_session();
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    // The sidebar has its own row; the manager's is the later one.
    {
        use egui_kittest::kittest::NodeT;
        let row = h.get_all_by_label("Datacenter").last().unwrap();
        assert!(
            row.accesskit_node().is_focused(),
            "Down did not reach the tree"
        );
    }
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowUp);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowUp);
    h.run_steps(3);
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(egui::Id::unique("linecon-manager-search"))
    );
}

/// The tree, with the box to name the folder in, is not on screen during a search, so the
/// search is cleared to show it.
#[test]
fn a_new_folder_made_during_a_manager_search_can_be_named() {
    let mut h = manager_over_a_session();
    h.event(egui::Event::Text("core".into()));
    h.run_steps(3);
    h.get_by_label("New folder").click();
    h.run_steps(3);
    assert_eq!(h.state().manager_search_for_test(), "");
    assert!(
        h.get_all_by_label("Name").count() > 0,
        "no box to name it in"
    );
}

#[test]
fn enter_on_a_manager_search_with_no_match_keeps_the_keyboard_there() {
    let mut h = manager_over_a_session();
    h.event(egui::Event::Text("zzz".into()));
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(egui::Id::unique("linecon-manager-search"))
    );
}

#[test]
fn the_managers_close_button_drops_the_search_and_returns_the_keyboard() {
    let mut h = manager_over_a_session();
    h.event(egui::Event::Text("core".into()));
    h.run_steps(3);
    h.get_by_label("Close").click();
    h.run_steps(4);
    assert!(!h.state().manager_open_for_test(), "still open");
    assert_eq!(h.state().manager_search_for_test(), "");
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

#[test]
fn the_wheel_scrolls_the_manager_search_results() {
    let mut s = sample();
    for n in 0..60 {
        s.app
            .config
            .add_session(None, &format!("lab-{n:02}"), target("192.0.2.1"))
            .unwrap();
    }
    let mut h = harness(s.app);
    h.run_steps(3);
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    h.get_by_label("Search sessions").type_text("lab-");
    h.run_steps(3);
    // The sidebar lists them too; the result is the one further right.
    let first = |h: &Harness<'static, App>| {
        h.get_all_by_label("lab-00")
            .map(|n| n.rect())
            .max_by(|a, b| a.min.x.total_cmp(&b.min.x))
            .unwrap()
    };
    let before = first(&h);
    h.event(egui::Event::PointerMoved(
        before.center() + egui::vec2(0.0, 60.0),
    ));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(30);
    let after = first(&h);
    assert!(
        after.min.y < before.min.y - 100.0,
        "snapped back: {before:?} to {after:?}"
    );
}

/// Sixty matches, searched for and then wheeled away from the picked first one.
fn manager_search_scrolled_away() -> (Harness<'static, App>, egui::Rect) {
    let mut s = sample();
    for n in 0..60 {
        s.app
            .config
            .add_session(None, &format!("lab-{n:02}"), target("192.0.2.1"))
            .unwrap();
    }
    let mut h = harness(s.app);
    h.run_steps(3);
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    h.get_by_label("Search sessions").type_text("lab-");
    h.run_steps(3);
    let first = first_manager_result(&h);
    h.event(egui::Event::PointerMoved(
        first.center() + egui::vec2(0.0, 60.0),
    ));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(30);
    assert!(first_manager_result(&h).min.y < first.min.y - 100.0);
    (h, first)
}

/// Where the manager lists `lab-00`. The sidebar lists it too, further left.
fn first_manager_result(h: &Harness<'static, App>) -> egui::Rect {
    h.get_all_by_label("lab-00")
        .map(|n| n.rect())
        .max_by(|a, b| a.min.x.total_cmp(&b.min.x))
        .unwrap()
}

#[test]
fn the_same_manager_search_made_again_shows_its_pick() {
    let (mut h, first) = manager_search_scrolled_away();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run_steps(3);
    h.get_by_label("Search sessions").type_text("lab-");
    h.run_steps(30);
    let again = first_manager_result(&h);
    assert!(
        (again.min.y - first.min.y).abs() < 1.0,
        "{first:?} {again:?}"
    );

    let (mut h, first) = manager_search_scrolled_away();
    h.get_by_label("Close").click();
    h.run_steps(4);
    assert!(!h.state().manager_open_for_test());
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    h.get_by_label("Search sessions").type_text("lab-");
    h.run_steps(30);
    let again = first_manager_result(&h);
    assert!(
        (again.min.y - first.min.y).abs() < 1.0,
        "{first:?} {again:?}"
    );
}

#[test]
fn an_arrow_in_the_manager_search_shows_the_pick_even_when_it_cannot_move() {
    let (mut h, first) = manager_search_scrolled_away();
    h.key_press(egui::Key::ArrowUp);
    h.run_steps(30);
    let again = first_manager_result(&h);
    assert!(
        (again.min.y - first.min.y).abs() < 1.0,
        "{first:?} {again:?}"
    );
}

#[test]
fn enter_in_the_empty_manager_search_keeps_the_keyboard_there() {
    let mut h = manager_over_a_session();
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().manager_open_for_test());
    assert_eq!(h.state().tab_count_for_test(), 1);
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(egui::Id::unique("linecon-manager-search"))
    );
}

/// On real SSH: a new host connects without asking and is remembered, and a contradicted key
/// still stops and asks, with the setting on.
#[test]
fn the_trust_setting_only_covers_new_hosts() {
    use crate::pane::{Pane, PaneSpec, Status};
    use linecon_engine::hostkeys::{HostKeyLookup, HostKeyStore, MemoryHostKeys};
    use linecon_engine::HostKeyVerdict;
    use std::process::Command;
    use std::sync::Arc;
    use std::time::Duration;
    use zeroize::Zeroizing;

    /// Remembers keys, and claims anything at this address has changed.
    #[derive(Default)]
    struct Store(MemoryHostKeys);
    impl HostKeyStore for Store {
        fn check(&self, host: &str, port: i32, key_type: &str, key: &str) -> HostKeyLookup {
            if host == "127.0.0.2" {
                HostKeyLookup::Changed
            } else {
                self.0.check(host, port, key_type, key)
            }
        }
        fn store(&self, host: &str, port: i32, key_type: &str, key: &str) {
            self.0.store(host, port, key_type, key);
        }
    }

    let docker = |args: &[&str]| -> Option<String> {
        let out = Command::new("docker").args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let context = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/docker/legacy-sshd"
    );
    let name = format!("linecon-trust-{}", std::process::id());
    let started = docker(&["build", "-q", "-t", "linecon-legacy-sshd", context]).and_then(|_| {
        docker(&[
            "run",
            "-d",
            "--rm",
            "--name",
            &name,
            "-P",
            "linecon-legacy-sshd",
        ])
    });
    if started.is_none() {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "Docker is required here"
        );
        eprintln!("SKIPPED: no container runtime");
        return;
    }
    struct Stop<'a>(&'a str);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = Command::new("docker").args(["rm", "-f", self.0]).output();
        }
    }
    let _stop = Stop(&name);
    let port: u16 = docker(&["port", &name, "2201"])
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));

    let store = Arc::new(Store::default());
    linecon_engine::set_hostkey_store(store.clone());
    let run = |host: &str| {
        let mut settings = linecon_engine::settings::Settings::ssh(host, port, "lab");
        settings.algorithms(&AlgorithmPolicy::legacy());
        Pane::new(
            PaneSpec {
                cert_store: None,
                key_passphrase: None,
                telnet_login: None,
                name: "lab".into(),
                session_id: None,
                settings,
                policy: AlgorithmPolicy::legacy(),
                log: None,
                log_at_start: false,
                scrollback: 1000,
                encoding: linecon_config::Encoding::Utf8,
                copy_on_select: true,
                auto_reconnect: false,
                accept_weak: true,
                trust_new_host_keys: true,
                password: Some(Arc::new(|| {
                    Some(Zeroizing::new("lab-password".to_string()))
                })),
            },
            Arc::new(|| {}),
        )
    };

    let pane = run("127.0.0.1");
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(30));
    while pane.status() != Status::Live {
        assert!(patience.left(), "{:?}", pane.status());
        assert!(
            pane.shared.pending.lock().unwrap().is_none(),
            "a new host was asked about"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = pane.shared.core.lock().unwrap().text_with_scrollback(500);
    assert!(text.contains("remembered this new host's key"), "{text}");
    assert!(text.contains("SHA256:"), "{text}");
    assert!(!store.0.known_types("127.0.0.1", port as i32).is_empty());
    drop(pane);

    let pane = run("127.0.0.2");
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(30));
    loop {
        assert!(
            patience.left(),
            "never asked about a changed key: {:?}",
            pane.status()
        );
        assert_ne!(pane.status(), Status::Live, "connected past a changed key");
        let pending = pane.shared.pending.lock().unwrap().clone();
        if let Some(Pending::HostKey(key)) = pending {
            assert!(key.changed);
            pane.answer_hostkey(HostKeyVerdict::Reject);
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(store.0.known_types("127.0.0.2", port as i32).is_empty());
}

/// Shortcuts come from the menus, so the one in a menu is the one that runs.
#[test]
fn the_session_settings_shortcut_is_in_its_menu_and_works() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let mut h = harness(s.app);
    h.run_steps(3);
    // macOS shows its menus outside the window.
    if !cfg!(target_os = "macos") {
        h.get_by_label("View").click();
        h.run_steps(3);
        h.get_by_label_contains("Session Settings");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
    }
    assert!(h.query_by_label("Connect").is_none());
    h.key_press_modifiers(app_shortcut(), egui::Key::I);
    h.run_steps(3);
    h.get_by_label("Connect");
}

#[test]
fn the_first_screen_is_captured_for_review() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    screenshot(&mut h, "first-screen");
}

/// A field holding the keyboard, with a session open, once redrew flat out and took a whole
/// core for as long as it stayed there.
#[test]
fn a_focused_field_does_not_keep_the_window_redrawing() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_role(egui::accesskit::Role::TextInput)
        .next()
        .unwrap()
        .click();
    h.run_steps(5);
    assert!(h.ctx.memory(|m| m.focused()).is_some());
    h.run_steps(5);
    assert!(h.run_ok().is_some(), "never stopped redrawing");
}

/// Typing in a field writes once, after a pause.
#[test]
fn changes_save_after_a_pause() {
    let place = location();
    let mut h = harness(App::new(place.clone()));
    h.run_steps(3);
    h.state_mut().set_update_checks(Some(false));
    h.state_mut().mark_dirty_for_test();
    h.run_steps(2);
    let saved = |place: &linecon_config::ConfigLocation| {
        std::fs::read_to_string(place.config_file()).unwrap_or_default()
    };
    assert!(!saved(&place).contains("update_checks"), "saved at once");
    std::thread::sleep(std::time::Duration::from_millis(700));
    h.run_steps(2);
    // The write itself happens on the saver's thread.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !saved(&place).contains("update_checks") {
        assert!(std::time::Instant::now() < deadline, "never saved");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn saving_on_exit_waits_for_the_write() {
    let place = location();
    let mut app = App::new(place.clone());
    app.set_update_checks(Some(false));
    app.mark_dirty_for_test();
    let started = std::time::Instant::now();
    let mut h = harness(app);
    std::thread::sleep(std::time::Duration::from_millis(700));
    h.run_steps(2);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the window waited"
    );
    // Saving on exit still waits, so nothing is lost.
    h.state_mut().save_before_exit();
    let text = std::fs::read_to_string(place.config_file()).unwrap();
    assert!(text.contains("update_checks"));
}

fn open_new_session(h: &mut Harness<'static, App>) {
    // The tab row has a "+" too, for a new tab; the sidebar's is the left-most.
    h.get_all_by_label("+")
        .min_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x))
        .expect("the sidebar's + button")
        .click();
    h.run_steps(3);
    h.get_by_label("New session").click();
    h.run_steps(4);
}

fn session_named(app: &App, name: &str) -> Option<Id> {
    fn walk(nodes: &[linecon_config::Node], name: &str) -> Option<Id> {
        nodes.iter().find_map(|node| match node {
            linecon_config::Node::Session(s) if s.name == name => Some(s.id),
            linecon_config::Node::Folder(f) => walk(&f.children, name),
            _ => None,
        })
    }
    walk(&app.config.nodes, name)
}

/// The keyboard starts in the name, and Tab goes name, protocol, host, without leaving.
#[test]
fn a_new_session_starts_in_its_name_and_tabs_stay_in_the_dialog() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let mut h = harness(s.app);
    h.run_steps(3);
    open_new_session(&mut h);
    h.event(egui::Event::Text("lab-router".into()));
    h.run_steps(2);
    assert!(h.query_all_by_value("lab-router").next().is_some());
    let host_next = |h: &mut Harness<'static, App>| {
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
    };
    host_next(&mut h); // protocol
    assert!(has_keyboard(&h, "SSH"));
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(3);
    assert!(has_keyboard(&h, "Telnet"), "arrows change the protocol");
    h.key_press(egui::Key::ArrowLeft);
    h.run_steps(3);
    assert!(has_keyboard(&h, "SSH"));
    host_next(&mut h); // host
    h.event(egui::Event::Text("10.0.0.9".into()));
    h.run_steps(2);
    assert!(h.query_all_by_value("10.0.0.9").next().is_some());
    for _ in 0..12 {
        host_next(&mut h);
        assert!(!has_keyboard(&h, "core-sw1"), "Tab left the dialog");
    }
}

/// Nothing exists until it is saved, and a selected top-level session keeps it there.
#[test]
fn a_new_session_saves_at_the_top_level_and_cancel_leaves_nothing() {
    let mut s = sample();
    let bench = session_named(&s.app, "Bench console").unwrap();
    s.app.selected_node_for_test(bench);
    let before = s.app.config.nodes.len();
    let mut h = harness(s.app);
    h.run_steps(3);
    open_new_session(&mut h);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().config.nodes.len(), before);
    assert!(h.query_by_label("Save").is_none());

    open_new_session(&mut h);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.query_by_label("Save").is_some(), "saved with no host");

    // Enter moved to the host, the part that was missing, and the name defaults to it.
    h.event(egui::Event::Text("10.0.0.9".into()));
    h.run_steps(2);
    h.get_by_label("Save").click();
    h.run_steps(3);
    assert!(h.query_by_label("Save").is_none());
    assert_eq!(h.state().config.nodes.len(), before + 1);
    let id = session_named(h.state(), "10.0.0.9").expect("saved");
    assert!(h.state().config.nodes.iter().any(|node| node.id() == id));
    assert!(h.query_all_by_label("10.0.0.9").next().is_some());
    h.get_by_label_contains("Saved 10.0.0.9 to the top level.");
}

/// A selected folder is where it goes, and the folder opens so the result can be seen.
#[test]
fn a_session_made_in_a_collapsed_folder_is_shown() {
    let mut s = sample();
    let folder = s.app.config.add_folder(None, "Lab").unwrap();
    if let Some(linecon_config::Node::Folder(f)) = s.app.config.find_mut(folder) {
        f.collapsed = true;
    }
    s.app.selected_node_for_test(folder);
    s.app.start_new_session_in_selection_for_test();
    let mut h = harness(s.app);
    h.run_steps(4);
    h.get_by_label_contains("Lab");
    h.event(egui::Event::Text("inside".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
    h.event(egui::Event::Text("10.0.0.9".into()));
    h.run_steps(2);
    screenshot(&mut h, "new-session");
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    screenshot(&mut h, "new-session-saved");
    // In the sidebar: saving also opens the session in a tab, whose title is on the row.
    off_tab_row(&h, egui_kittest::kittest::By::new().label("inside"));
    let id = session_named(h.state(), "inside").unwrap();
    let path = h.state().config.ancestors(id).unwrap();
    assert_eq!(path.last().unwrap().id, folder);
}

/// Each part of the settings is reachable, and the panel opens on the short one.
#[test]
fn settings_are_split_into_sections() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Protocol");
    h.get_by_label("Changes are saved as you type");
    assert!(h.query_by_label("Theme").is_none());
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    h.get_by_label("Theme");
    h.get_by_label("Logging").click();
    h.run_steps(3);
    h.get_by_label("Log folder");
    h.get_by_label("SSH").click();
    h.run_steps(3);
    h.get_by_label("Jump host");
    assert!(h.query_by_label("Serial").is_none(), "this one is SSH");
    screenshot(&mut h, "settings-ssh");
}

#[test]
fn the_jump_host_field_offers_saved_ssh_sessions() {
    let mut s = sample();
    let ops = s.app.config.add_identity("ops login", "ops");
    let mut t = target("bastion.example");
    t.port = Some(2222);
    let bastion = s.app.config.add_session(None, "bastion", t).unwrap();
    s.app.config.overrides_mut(bastion).unwrap().identity = Some(ops);
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_label("SSH").next().unwrap().click();
    h.run_steps(3);
    let field = h.get_by_label("Jump host");
    field.click();
    h.run_steps(2);
    h.get_by_label("Jump host").type_text("bas");
    h.run_steps(3);
    h.get_by_label_contains("bastion (ops@bastion.example:2222)")
        .click();
    h.run_steps(3);
    assert_eq!(
        h.state()
            .config
            .session(id)
            .unwrap()
            .settings
            .jump_host
            .as_deref(),
        Some("ops@bastion.example:2222")
    );
}

#[test]
fn new_things_go_in_the_selected_folder_or_the_selected_sessions_folder() {
    let mut s = sample();
    let folder = s.app.config.add_folder(None, "Lab").unwrap();
    assert_eq!(s.app.selected_folder_for_test(), None);
    s.app.selected_node_for_test(s.core_sw);
    let core = s.app.config.parent_of(s.core_sw).unwrap();
    assert!(core.is_some());
    assert_eq!(
        s.app.selected_folder_for_test(),
        core,
        "the session's folder"
    );
    s.app.selected_node_for_test(folder);
    assert_eq!(s.app.selected_folder_for_test(), Some(folder));
    let bench = session_named(&s.app, "Bench console").unwrap();
    s.app.selected_node_for_test(bench);
    assert_eq!(s.app.selected_folder_for_test(), None, "top level");
}

/// Ctrl+C on a session row and Ctrl+V on a folder row make a copy there, and the copy has
/// its own id, so changing it leaves the original alone.
#[test]
fn sessions_copy_and_paste_with_the_keyboard() {
    let s = sample();
    let original = session_named(&s.app, "br-sw1").unwrap();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("br-sw1").click();
    h.run_steps(2);
    h.event(egui::Event::Copy);
    h.run_steps(2);
    // What Ctrl+V reports is what the copy put on the clipboard.
    let text = h.state().copied_text_for_test().expect("copied");
    assert_eq!(text, "br-sw1");
    h.get_by_label("Datacenter").click();
    h.run_steps(2);
    h.event(egui::Event::Paste(text.clone()));
    h.run_steps(3);
    let copy = session_named(h.state(), "br-sw1 (copy)");
    assert!(copy.is_none(), "another folder, so the name is free");
    let datacenter = h
        .state()
        .config
        .nodes
        .iter()
        .find(|n| n.name() == "Datacenter")
        .unwrap()
        .id();
    let ids: Vec<Id> = match h.state().config.find(datacenter).unwrap() {
        linecon_config::Node::Folder(f) => f
            .children
            .iter()
            .filter(|n| n.name() == "br-sw1")
            .map(|n| n.id())
            .collect(),
        _ => unreachable!(),
    };
    assert_eq!(ids.len(), 1, "pasted into Datacenter");
    assert_ne!(ids[0], original);

    // Something else on the clipboard is not a request to paste sessions again.
    h.event(egui::Event::Paste("show version".into()));
    h.run_steps(3);
    let count = |app: &App| {
        fn walk(nodes: &[linecon_config::Node]) -> usize {
            nodes
                .iter()
                .map(|n| match n {
                    linecon_config::Node::Folder(f) => walk(&f.children),
                    linecon_config::Node::Session(s) => usize::from(s.name.starts_with("br-sw1")),
                })
                .sum()
        }
        walk(&app.config.nodes)
    };
    assert_eq!(count(h.state()), 2);
    screenshot(&mut h, "tree-pasted");
}

/// The login can be chosen while making the session, including a new one.
/// An open dropdown list is as wide as its box, however long its entries are.
#[test]
fn a_dropdown_list_is_no_wider_than_its_box() {
    use egui_kittest::kittest::NodeT;
    let mut s = sample();
    let mut parent = None;
    for name in [
        "Northwind Traders Ltd",
        "Manufacturing plant 2",
        "Building C with a very long name",
    ] {
        parent = s.app.config.add_folder(parent, name);
    }
    s.app.start_new_session_in_selection_for_test();
    let mut h = harness(s.app);
    h.run_steps(4);
    let right_of = |n: &egui_kittest::Node<'_>| n.accesskit_node().bounding_box().unwrap().x1;
    let combo_right = right_of(
        &h.get(
            egui_kittest::kittest::By::new()
                .role(egui::accesskit::Role::ComboBox)
                .label("Folder"),
        ),
    );
    h.get_by_label("Folder").click();
    h.run_steps(4);
    let entries: Vec<_> = h.get_all_by_label_contains("Building C").collect();
    assert!(!entries.is_empty(), "the long folder is not in the list");
    for entry in entries {
        assert!(
            right_of(&entry) <= combo_right + 1.0,
            "an entry reaches {} but the box ends at {combo_right}",
            right_of(&entry)
        );
    }
}

#[test]
fn a_new_session_can_pick_its_login() {
    let mut s = sample();
    let ops = s.app.config.add_identity("ops", "admin");
    s.app.start_new_session_in_selection_for_test();
    let mut h = harness(s.app);
    h.run_steps(4);
    h.get_by_label("Login").click();
    h.run_steps(2);
    h.get_by_label("ops").click();
    h.run_steps(2);
    h.get_by_label("Host").click();
    h.run_steps(1);
    h.event(egui::Event::Text("10.0.0.7".into()));
    h.run_steps(2);
    screenshot(&mut h, "new-session-login");
    h.get_by_label("Save").click();
    h.run_steps(3);
    let id = session_named(h.state(), "10.0.0.7").unwrap();
    assert_eq!(
        h.state().config.session(id).unwrap().settings.identity,
        Some(ops)
    );

    // A login made here and then cancelled is not left behind.
    let before = h.state().config.identities.len();
    h.state_mut().start_new_session_in_selection_for_test();
    h.run_steps(3);
    h.get_by_label("Add login").click();
    h.run_steps(8);
    h.get_by_label("Username");
    assert_eq!(h.state().config.identities.len(), before + 1);
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    assert_eq!(h.state().config.identities.len(), before);
}

/// The first key after closing a field belongs to the device. Losing it turned `exit` into
/// `xit` on a real switch. That needed a window idling between frames, so the window checks
/// are what catch that case: here the harness always draws the frame that hid it.
#[test]
fn the_first_key_after_a_field_closes_reaches_the_device() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        tx.send(Vec::new()).unwrap();
        let mut buf = [0u8; 64];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    // A busy machine can take a while to connect, and typing before then proves nothing.
    let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(20));
    while rx.try_recv().is_err() {
        assert!(patience.left(), "never connected");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < until {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::GlobalSettings);
    h.run_steps(3);
    // A field in the settings, which are in front of the terminal.
    h.get_by_label("SSH").click();
    h.run_steps(3);
    row_control(
        &h,
        egui::accesskit::Role::MultilineTextInput,
        "Port forwards",
    )
    .click();
    h.run_steps(3);
    assert!(h.ctx.memory(|m| m.focused()).is_some(), "no field has it");
    h.get_by_label("Close settings").click();
    assert!(h.run_ok().is_some());
    assert!(h.query_by_label("Global settings").is_none(), "still open");
    h.event(egui::Event::Text("e".into()));
    h.step();
    let got = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the key never arrived");
    assert_eq!(got, b"e");
}

/// Deleting asks in a dialog, and Enter or Escape keep what was there.
#[test]
fn deleting_asks_and_the_keyboard_keeps_it() {
    let mut s = sample();
    let first = s.app.config.nodes[0].id();
    let count = s.app.config.nodes.len();
    s.app.ask_delete_first_folder();
    let mut h = harness(s.app);
    h.run_steps(4);
    h.get_by_label_contains("sessions in 2 folders?");
    assert!(has_keyboard(&h, "Keep"));
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().config.nodes.len(), count);
    assert!(h
        .query_by_label_contains("sessions in 2 folders?")
        .is_none());

    h.state_mut().ask_delete_first_folder();
    h.run_steps(4);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().config.nodes.len(), count);
    assert!(h
        .query_by_label_contains("sessions in 2 folders?")
        .is_none());

    h.state_mut().ask_delete_first_folder();
    h.run_steps(4);
    screenshot(&mut h, "confirm-delete");
    h.get_by_label("Delete").click();
    h.run_steps(3);
    assert_eq!(h.state().config.nodes.len(), count - 1);
    assert!(h.state().config.find(first).is_none());
}

/// Opening a session goes to it, however it was opened from the manager.
#[test]
fn opening_from_the_session_manager_closes_it_and_shows_the_session() {
    let s = sample();
    let mut h = harness(s.app);
    h.run_steps(2);
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    assert!(h.state().manager_open_for_test());
    // The search has the keyboard: type, take the second result with the arrow, press Enter.
    h.event(egui::Event::Text("core-sw".into()));
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(!h.state().manager_open_for_test(), "still open");
    assert_eq!(h.state().tab_count_for_test(), 1);
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("core-sw2"));

    // Clicking a result does the same.
    h.key_press_modifiers(app_shortcut(), egui::Key::O);
    h.run_steps(3);
    assert!(h.state().manager_open_for_test());
    h.event(egui::Event::Text("edge-rtr1".into()));
    h.run_steps(3);
    h.get_all_by_label("edge-rtr1").last().unwrap().click();
    h.run_steps(4);
    assert!(!h.state().manager_open_for_test(), "still open");
    assert_eq!(h.state().tab_count_for_test(), 2);
}

#[test]
fn the_window_comes_back_as_it_was_left_without_connecting() {
    let place = location();
    let (sw1, sw2);
    {
        let mut app = App::new(place.clone());
        let lab = app.config.add_folder(None, "Lab").unwrap();
        // A device that never answers: whatever listens on port 22 of the test machine would
        // answer at its own pace, and each answer wakes the window for more frames.
        let mut device = target("127.0.0.1");
        device.port = Some(silent_device());
        sw1 = app
            .config
            .add_session(Some(lab), "lab-sw1", device.clone())
            .unwrap();
        sw2 = app
            .config
            .add_session(Some(lab), "lab-sw2", device)
            .unwrap();
        app.mark_dirty_for_test();
        app.open_saved_for_test(sw1);
        app.open_saved_for_test(sw2);
        app.open_saved_for_test(sw1);
        app.selected_node_for_test(sw2);
        app.hide_sidebar_for_test();
        app.save_before_exit();
    }
    let app = App::new(place);
    assert_eq!(app.tab_count_for_test(), 0, "nothing reconnects on its own");
    assert_eq!(app.selected_for_test(), Some(sw2));
    assert!(!app.sidebar_open_for_test());
    let mut h = harness(app);
    h.run();
    h.get_by_label("Open lab-sw1 and lab-sw2 again").click();
    // Each of the three connections is reported by the engine thread, and each report wakes
    // the window for another frame. Every session in the test run shares that one thread, so
    // while another test holds it the reports arrive spread over more frames than `run` allows.
    // Run again until the window stops asking for frames, for as long as the engine is busy.
    let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(10));
    while h.run_ok().is_none() {
        assert!(patience.left(), "the window never stopped redrawing");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        h.state().tab_count_for_test(),
        3,
        "each tab comes back, the session open twice included"
    );
    assert!(
        h.query_by_label("Open lab-sw1 and lab-sw2 again").is_none(),
        "the offer goes once taken up"
    );
}

#[test]
fn the_reopen_offer_outlasts_opening_another_session() {
    let place = location();
    let (sw1, sw2);
    {
        let mut app = App::new(place.clone());
        sw1 = app
            .config
            .add_session(None, "lab-sw1", target("127.0.0.1"))
            .unwrap();
        sw2 = app
            .config
            .add_session(None, "lab-sw2", target("127.0.0.1"))
            .unwrap();
        app.mark_dirty_for_test();
        app.open_saved_for_test(sw1);
        app.open_saved_for_test(sw2);
        app.save_before_exit();
    }
    // A plain list, as an older version wrote it: with a layout the whole window comes back.
    std::fs::write(
        place.dir.join("window-state.json"),
        format!(r#"{{"open_sessions":[{sw1},{sw2}]}}"#),
    )
    .unwrap();
    let app = App::new(place);
    let mut h = harness(app);
    h.run();
    assert_eq!(
        h.state().reopen_offer_for_test().as_deref(),
        Some("Open lab-sw1 and lab-sw2 again")
    );
    h.state_mut().open_saved_for_test(sw1);
    h.run_steps(4);
    assert_eq!(
        h.state().reopen_offer_for_test().as_deref(),
        Some("Open lab-sw2 again"),
        "the offer keeps what is not open yet"
    );
    assert!(h
        .state()
        .palette_labels_for_test()
        .iter()
        .any(|l| l == "Reopen last sessions"));
    h.state_mut().open_saved_for_test(sw2);
    h.run_steps(4);
    assert_eq!(
        h.state().reopen_offer_for_test(),
        None,
        "nothing left to offer"
    );
}

#[test]
fn a_second_new_folder_takes_a_name_no_row_beside_it_has() {
    let mut app = App::new(location());
    let first = app.new_folder_for_test();
    app.finish_rename_for_test(first, "New folder");
    let second = app.new_folder_for_test();
    app.finish_rename_for_test(second, "New folder 2");
    let third = app.new_folder_for_test();
    let name = |app: &App, id| {
        app.config_for_test()
            .find(id)
            .map(|n| n.name().to_string())
            .unwrap()
    };
    assert_eq!(name(&app, first), "New folder");
    assert_eq!(name(&app, second), "New folder 2");
    assert_eq!(name(&app, third), "New folder 3");
}

#[test]
fn a_rename_to_a_name_beside_it_is_refused_and_the_box_stays_open() {
    let mut app = App::new(location());
    let lab = app.config.add_folder(None, "lab").unwrap();
    let site = app.config.add_folder(None, "site").unwrap();
    // The same name in another folder is fine.
    let inner = app.config.add_folder(Some(site), "inner").unwrap();
    app.start_rename_for_test(site);
    app.finish_rename_for_test(site, "lab");
    assert!(app.renaming_for_test(), "the box must stay open");
    assert_eq!(app.config_for_test().find(site).unwrap().name(), "site");
    assert_eq!(app.info_for_test(), Some("lab is already used here"));
    // Keeping its own name is not a clash.
    app.finish_rename_for_test(lab, "lab");
    assert!(app.config_for_test().find(lab).is_some());
    app.finish_rename_for_test(inner, "lab");
    assert_eq!(app.config_for_test().find(inner).unwrap().name(), "lab");
}

#[test]
fn a_damaged_window_state_is_ignored() {
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    std::fs::write(place.dir.join("window-state.json"), b"{ not json").unwrap();
    let app = App::new(place);
    assert!(app.sidebar_open_for_test());
    assert_eq!(app.tab_count_for_test(), 0);
}

#[test]
fn a_tabs_close_button_closes_all_of_its_splits() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.split_demo(TOP);
    s.app.add_demo_tab("edge-rtr1", None, TOP);
    s.app.set_active_tab_for_test(0);
    assert_eq!(s.app.pane_count(), 3);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_label("×")
        .next()
        .expect("a close button")
        .click();
    h.run_steps(3);
    // The demo sessions count as connected, so the close is asked about first.
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 1);
    assert_eq!(
        h.state().pane_count(),
        1,
        "both halves of the split are gone"
    );
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("edge-rtr1"));
}

/// With more tabs than fit, the new-tab button stays on screen and every tab can be reached
/// from a list.
#[test]
fn many_tabs_keep_the_new_tab_button_and_a_list_of_all_of_them() {
    let mut app = App::new(location());
    for n in 0..14 {
        app.add_demo_tab(&format!("core-switch-{n:02}.example.net"), None, b"");
    }
    app.set_active_tab_for_test(0);
    let mut h = harness(app);
    h.run_steps(3);
    // The sidebar has a "+" too; the tab bar's is the right-most.
    let plus = h
        .get_all_by_label("+")
        .map(|n| n.rect())
        .max_by(|a, b| a.max.x.total_cmp(&b.max.x))
        .expect("a new-tab button");
    assert!(
        plus.max.x <= 1180.0,
        "the new-tab button is off the window: {plus:?}"
    );
    h.get_by_label("All tabs").click();
    h.run_steps(3);
    for n in 0..14 {
        let name = format!("core-switch-{n:02}.example.net");
        assert!(
            h.get_all_by_label_contains(&name).next().is_some(),
            "{name} is not in the list"
        );
    }
    // The list row is below the tab row, so it is the lowest match.
    h.get_all_by_label_contains("core-switch-13.example.net")
        .max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .expect("a row for the last tab")
        .scroll_to_me();
    h.run_steps(3);
    // The list is capped to the window and scrolls, so the last row needed bringing into view.
    h.get_all_by_label_contains("core-switch-13.example.net")
        .max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .unwrap()
        .click();
    h.run_steps(3);
    h.run_steps(5);
    assert_eq!(h.state().active_tab_for_test(), 13);
}

/// Two connected sessions in one tab, and a second tab.
fn connected_pair() -> App {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.split_demo(b"");
    app.add_demo_tab("edge-rtr1", None, b"");
    app.set_all_live_for_test();
    app.set_active_tab_for_test(0);
    app
}

#[test]
fn closing_a_tab_with_connected_sessions_asks_first() {
    let mut h = harness(connected_pair());
    h.run_steps(3);
    h.get_all_by_label("×").next().unwrap().click();
    h.run_steps(3);
    assert!(h
        .query_by_label("Close this tab? 2 sessions are connected.")
        .is_some());
    assert_eq!(h.state().tab_count(), 2, "nothing closes before the answer");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 2);
    assert_eq!(h.state().pane_count(), 3);
    h.get_all_by_label("×").next().unwrap().click();
    h.run_steps(3);
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 1);
    assert_eq!(h.state().pane_count(), 1);
}

#[test]
fn a_session_that_has_ended_closes_without_asking() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_focused_live_for_test(false);
    app.add_demo_tab("edge-rtr1", None, b"");
    app.set_active_tab_for_test(0);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_all_by_label("×").next().unwrap().click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 1);
    assert!(!h.state().close_ask_pending_for_test());
}

#[test]
fn the_close_pane_command_asks_for_a_connected_session_and_can_be_turned_off() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::ClosePane);
    h.run_steps(3);
    assert!(h
        .query_by_label("Close core-sw1? The session is connected.")
        .is_some());
    h.get_by_label("Don't ask again").click();
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 0);
    assert!(h.state().config.skip_close_confirm);
    h.state_mut().add_demo_tab("core-sw2", None, b"");
    h.state_mut().set_all_live_for_test();
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::ClosePane);
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 0, "closed without a question");
}

/// The close question's buttons sit at the right edge of the dialog, in the order the
/// platform's users expect: Cancel then the action, except on Windows.
#[test]
fn the_close_question_has_its_buttons_at_the_right_in_the_platform_order() {
    use egui_kittest::kittest::NodeT;
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::ClosePane);
    h.run_steps(3);
    let bounds = |label: &str| {
        h.get_by_label(label)
            .accesskit_node()
            .bounding_box()
            .unwrap()
    };
    let (close, cancel) = (bounds("Close"), bounds("Cancel"));
    let text = bounds("Close core-sw1? The session is connected.");
    // The dialog's inner width is 340 points (the harness draws at 2 pixels per point), so a
    // right-aligned row ends 680 pixels after the text starts.
    let right = text.x0 + 340.0 * 2.0;
    let (first, second) = if cfg!(windows) {
        (close, cancel)
    } else {
        (cancel, close)
    };
    assert!(first.x1 < second.x0, "{first:?} {second:?}");
    assert!(
        (second.x1 - right).abs() < 2.0,
        "{second:?} should end at {right}, text {text:?}"
    );
}

/// "Don't ask again" says what it covers and where to turn the question back on.
#[test]
fn the_close_question_says_what_dont_ask_again_covers() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::ClosePane);
    h.run_steps(3);
    h.get_by_label(
        "Applies to quitting and to closing tabs and panes. Turn it back on in Settings, General.",
    );
}

/// The keyboard sits in the terminal when the question comes up. Return must take Cancel,
/// and Shift+Tab then Return must reach Close, with nothing going to the session.
#[test]
fn the_close_question_takes_the_keyboard_from_the_terminal() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::ClosePane);
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "Cancel"),
        "Cancel does not have the keyboard"
    );
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(
        !h.state().close_ask_pending_for_test(),
        "Return did not answer"
    );
    assert_eq!(h.state().tab_count(), 1, "Return closed the session");
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::ClosePane);
    h.run_steps(3);
    // Close comes before Cancel in the tab order on Linux and macOS, after it on Windows, where
    // the buttons are added the other way round so Close sits on the left.
    let modifiers = if cfg!(windows) {
        egui::Modifiers::NONE
    } else {
        egui::Modifiers::SHIFT
    };
    h.key_press_modifiers(modifiers, egui::Key::Tab);
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().tab_count(),
        0,
        "Tab to the Close button then Return did not close"
    );
}

#[test]
fn the_close_question_can_be_turned_back_on_in_settings() {
    let mut app = App::new(location());
    app.config.skip_close_confirm = true;
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Ask before closing connected sessions")
        .click();
    h.run_steps(3);
    assert!(!h.state().config.skip_close_confirm);
    h.get_by_label("Ask before closing connected sessions")
        .click();
    h.run_steps(3);
    assert!(h.state().config.skip_close_confirm);
}

#[test]
fn quitting_asks_only_while_sessions_are_connected() {
    let mut h = harness(connected_pair());
    h.run_steps(3);
    h.state_mut().quit_for_test();
    h.run_steps(3);
    assert!(h
        .query_by_label("Quit linecon0? 3 sessions are connected.")
        .is_some());
    assert!(!h.state().quitting_for_test());
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(!h.state().close_ask_pending_for_test());
    assert!(!h.state().quitting_for_test());
    h.state_mut().quit_for_test();
    h.run_steps(3);
    h.get_by_label("Quit").click();
    h.run_steps(3);
    assert!(h.state().quitting_for_test());

    let mut idle = App::new(location());
    idle.add_demo_tab("core-sw1", None, b"");
    idle.set_focused_live_for_test(false);
    idle.quit_for_test();
    assert!(idle.quitting_for_test(), "nothing connected: quits at once");
}

#[test]
fn the_window_close_button_asks_while_sessions_are_connected() {
    let mut h = harness(connected_pair());
    h.run_steps(2);
    h.input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    h.run_steps(3);
    assert!(h.state().close_ask_pending_for_test());
    assert!(!h.state().quitting_for_test());
}

#[test]
fn quitting_asks_about_sessions_first_and_then_about_unsaved_settings() {
    let (mut app, _place) = app_that_cannot_save();
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    let mut h = harness(app);
    h.run_steps(2);
    ask_to_close_window(&mut h);
    assert!(h.state().close_ask_pending_for_test());
    assert!(!h.state().unsaved_ask_pending_for_test());
    h.get_by_label("Quit").click();
    h.run_steps(3);
    assert!(!h.state().close_ask_pending_for_test());
    assert!(h.state().unsaved_ask_pending_for_test());
    assert!(!h.state().quitting_for_test());
    h.get_by_label("Quit anyway").click();
    h.run_steps(3);
    assert!(h.state().quitting_for_test());
}

#[test]
fn a_split_inside_a_split_can_be_dragged_on_its_own() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    // Both split side by side from the same pane, so they start at the same corner.
    s.app.split_demo(TOP);
    s.app.split_demo(TOP);
    let mut h = harness(s.app);
    h.run_steps(3);
    // Each pass adds its dividers; the last pass's two are what is on screen.
    let handles = |h: &Harness<'_, App>| {
        let all = h.ctx.data_mut(|d| {
            std::mem::take(
                d.get_temp_mut_or_default::<Vec<egui::Rect>>(egui::Id::unique("split-handles")),
            )
        });
        all[all.len().saturating_sub(2)..].to_vec()
    };
    h.run();
    let found = handles(&h);
    assert_eq!(found.len(), 2, "{found:?}");
    let (inner, outer) = if found[0].center().x < found[1].center().x {
        (found[0], found[1])
    } else {
        (found[1], found[0])
    };
    let from = inner.center();
    h.drag_at(from);
    h.run();
    h.hover_at(from - egui::vec2(60.0, 0.0));
    h.run();
    h.drop_at(from - egui::vec2(60.0, 0.0));
    h.run();
    handles(&h);
    h.run();
    let after = handles(&h);
    let moved = after
        .iter()
        .any(|r| (r.center().x - (from.x - 60.0)).abs() < 2.0);
    assert!(moved, "the inner divider did not follow: {after:?}");
    assert!(
        after
            .iter()
            .any(|r| (r.center().x - outer.center().x).abs() < 0.5),
        "the outer divider moved too: {after:?}"
    );
}

#[test]
fn alt_and_a_letter_reaches_the_peer_once() {
    use std::io::{Read, Write};
    if cfg!(target_os = "macos") {
        // Option types characters there, and is not sent as Escape.
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"ready\r\n").unwrap();
        let mut buf = [0u8; 256];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            tx.send(buf[..n].to_vec()).unwrap();
        }
    });
    let mut app = App::new(location());
    app.quick_open(&format!("raw://127.0.0.1:{port}"));
    let mut h = harness(app);
    wait_for_screen(&mut h, "ready", std::time::Duration::from_secs(20));
    h.step();
    // What egui-winit hands over for Alt+B: the key, then the letter as text.
    h.event(egui::Event::Key {
        key: egui::Key::B,
        physical_key: Some(egui::Key::B),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::ALT,
    });
    h.event(egui::Event::Text("b".into()));
    h.event(egui::Event::Text("x".into()));
    h.step();
    let mut seen = Vec::new();
    while seen.len() < 3 {
        seen.extend(
            rx.recv_timeout(std::time::Duration::from_secs(20))
                .expect("peer got input"),
        );
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    while let Ok(more) = rx.try_recv() {
        seen.extend(more);
    }
    assert_eq!(
        seen,
        [0x1b, b'b', b'x'],
        "{:?}",
        String::from_utf8_lossy(&seen)
    );
}

#[test]
fn unlocking_saved_passwords_keeps_the_window_drawing() {
    let place = location();
    // A vault file made earlier with a known passphrase.
    std::fs::create_dir_all(&place.dir).unwrap();
    let mut made = linecon_config::secrets::EncryptedFile::open(&place.secrets_file(), "right")
        .expect("create");
    use linecon_config::secrets::SecretStore;
    made.set("probe", "value").unwrap();
    drop(made);

    let mut app = App::new(place);
    assert!(app.vault_locked_for_test(), "portable mode starts locked");
    app.open_unlock_for_test();
    let mut h = harness(app);
    h.run_steps(2);

    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("wrong");
    h.run_steps(1);
    h.get_by_label("Unlock").click();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.state().unlock_error_for_test().is_none() {
        assert!(std::time::Instant::now() < deadline, "no error shown");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(h.state().vault_locked_for_test());

    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("right");
    h.run_steps(1);
    h.get_by_label("Unlock").click();
    h.step();
    let mut saw_working = false;
    while h.state().vault_locked_for_test() {
        assert!(std::time::Instant::now() < deadline, "never unlocked");
        saw_working |= h.query_by_label("Unlocking…").is_some();
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        saw_working,
        "the window did not draw while the key was derived"
    );
    h.run_steps(2);
    assert!(h.query_by_label("Unlock saved passwords").is_none());
}

#[test]
fn the_session_tree_works_from_the_keyboard() {
    let s = sample();
    let core_sw2 = session_named(&s.app, "core-sw2").unwrap();
    let edge_rtr1 = session_named(&s.app, "edge-rtr1").unwrap();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("core-sw1").click();
    h.run_steps(2);
    let press = |h: &mut Harness<'static, App>, key| {
        h.key_press(key);
        h.run_steps(3);
    };
    let selected = |h: &Harness<'static, App>| {
        let id = h.state().selected_for_test()?;
        let name = h.state().config_for_test().find(id)?.name().to_string();
        Some(name)
    };

    press(&mut h, egui::Key::ArrowDown);
    assert_eq!(h.state().selected_for_test(), Some(core_sw2));
    assert!(has_keyboard(&h, "core-sw2"), "the keyboard follows");
    press(&mut h, egui::Key::ArrowDown);
    assert_eq!(selected(&h).as_deref(), Some("Edge"));
    // Left closes an open folder, then goes up to the one holding it.
    press(&mut h, egui::Key::ArrowLeft);
    assert!(
        h.query_by_label("edge-rtr1").is_none(),
        "Edge did not close"
    );
    press(&mut h, egui::Key::ArrowLeft);
    assert_eq!(selected(&h).as_deref(), Some("Datacenter"));
    // Right on Edge opens it, and again steps inside.
    press(&mut h, egui::Key::End);
    press(&mut h, egui::Key::Home);
    assert_eq!(selected(&h).as_deref(), Some("Datacenter"));
    for _ in 0..4 {
        press(&mut h, egui::Key::ArrowDown);
    }
    assert_eq!(selected(&h).as_deref(), Some("Edge"));
    press(&mut h, egui::Key::ArrowRight);
    press(&mut h, egui::Key::ArrowRight);
    assert_eq!(h.state().selected_for_test(), Some(edge_rtr1));
    // Enter connects, F2 renames, Delete asks.
    press(&mut h, egui::Key::F2);
    assert!(h.state().renaming_for_test());
    press(&mut h, egui::Key::Escape);
    h.get_by_label("edge-rtr1").click();
    h.run_steps(2);
    press(&mut h, egui::Key::Delete);
    h.get_by_label("Delete edge-rtr1?");
    press(&mut h, egui::Key::Escape);
    assert!(
        h.state().config_for_test().find(edge_rtr1).is_some(),
        "Escape keeps it"
    );
    h.get_by_label("edge-rtr1").click();
    h.run_steps(2);
    press(&mut h, egui::Key::Enter);
    assert_eq!(h.state().tab_count_for_test(), 1, "Enter connects");
}

/// #691: the smallest window at 200% zoom is 210 points wide. Every top-level menu is still
/// inside the window and can be clicked, wrapping onto a second row when it has to.
#[cfg(not(target_os = "macos"))]
#[test]
fn at_200_percent_in_the_smallest_window_every_menu_is_reachable() {
    let s = sample();
    let mut h = Harness::builder()
        .with_size(egui::vec2(210.0, 130.0))
        .with_pixels_per_point(4.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(3);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(210.0, 130.0));
    let titles = h.state().menu_titles_for_test();
    assert!(titles.len() > 3);
    for title in &titles {
        let n = off_tab_row_menu(&h, title);
        let r = n.rect();
        assert!(
            screen.expand(1.0).contains_rect(r),
            "the {title} menu is outside the window: {r:?}"
        );
    }
    // Clicking a title that had to wrap opens its menu.
    let last = "Window";
    off_tab_row_menu(&h, last).click();
    h.run_steps(3);
    assert!(
        h.query_by_label_contains("Move Tab to New Window")
            .is_some(),
        "the {last} menu did not open"
    );
}

/// The menu bar button with this title.
fn off_tab_row_menu<'h>(h: &'h Harness<'static, App>, title: &'h str) -> egui_kittest::Node<'h> {
    h.get_by_role_and_label(egui::accesskit::Role::Button, title)
}

/// #10: the whole sidebar tree with no pointer at all. Tab reaches it, the arrows walk folders
/// and sessions, Left and Right close and open a folder, Enter connects.
#[test]
fn the_sidebar_tree_works_with_no_pointer_at_all() {
    let s = sample();
    let core_sw2 = session_named(&s.app, "core-sw2").unwrap();
    let edge_rtr1 = session_named(&s.app, "edge-rtr1").unwrap();
    let mut h = harness(s.app);
    h.run_steps(3);
    let press = |h: &mut Harness<'static, App>, key| {
        h.key_press(key);
        h.run_steps(3);
    };
    let selected = |h: &Harness<'static, App>| {
        let id = h.state().selected_for_test()?;
        Some(h.state().config_for_test().find(id)?.name().to_string())
    };

    // Tab from the start of the window until a row of the tree has the keyboard.
    let rows = [
        "Datacenter",
        "Core switches",
        "core-sw1",
        "core-sw2",
        "Edge",
        "Branch office",
    ];
    let mut reached = false;
    for _ in 0..40 {
        if rows
            .iter()
            .any(|r| h.query_by_label(r).is_some() && has_keyboard(&h, r))
        {
            reached = true;
            break;
        }
        press(&mut h, egui::Key::Tab);
    }
    assert!(reached, "Tab never reached the session tree");

    // Home goes to the first row, then the arrows walk down through folders and sessions.
    press(&mut h, egui::Key::Home);
    assert_eq!(selected(&h).as_deref(), Some("Datacenter"));
    assert!(has_keyboard(&h, "Datacenter"), "the keyboard follows");
    press(&mut h, egui::Key::ArrowDown);
    assert_eq!(selected(&h).as_deref(), Some("Core switches"));
    press(&mut h, egui::Key::ArrowDown);
    assert_eq!(selected(&h).as_deref(), Some("core-sw1"));
    press(&mut h, egui::Key::ArrowDown);
    assert_eq!(h.state().selected_for_test(), Some(core_sw2));
    press(&mut h, egui::Key::ArrowDown);
    assert_eq!(selected(&h).as_deref(), Some("Edge"));

    // Left closes an open folder, Right opens it again.
    press(&mut h, egui::Key::ArrowLeft);
    assert!(
        h.query_by_label("edge-rtr1").is_none(),
        "Left did not close Edge"
    );
    press(&mut h, egui::Key::ArrowRight);
    assert!(
        h.query_by_label("edge-rtr1").is_some(),
        "Right did not open Edge"
    );
    assert_eq!(selected(&h).as_deref(), Some("Edge"));

    // Right again steps inside, and Enter connects the session.
    press(&mut h, egui::Key::ArrowRight);
    assert_eq!(h.state().selected_for_test(), Some(edge_rtr1));
    assert_eq!(h.state().tab_count_for_test(), 0);
    press(&mut h, egui::Key::Enter);
    assert_eq!(h.state().tab_count_for_test(), 1, "Enter did not connect");
}

/// #10: at 200% (Ctrl/Cmd and + twice over, as a person with low vision would) the window,
/// the settings sheet and the session manager still lay out inside the screen.
#[test]
fn at_200_percent_zoom_the_main_window_settings_and_manager_fit() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let s = sample();
    // A 1100 x 700 window at 200% is 550 x 350 points.
    let mut h = Harness::builder()
        .with_size(egui::vec2(550.0, 350.0))
        .with_pixels_per_point(4.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(3);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(550.0, 350.0));
    // Scrolling lists run past the bottom on purpose, so only the sideways edge is held to
    // the screen, and no two visible controls overlap.
    let probe = |h: &Harness<'static, App>, what: &str, behind: &[(String, egui::Rect)]| {
        use egui::accesskit::Role;
        let mut seen: Vec<(String, egui::Rect)> = Vec::new();
        for n in h.query_all(egui_kittest::kittest::By::new()) {
            let node = n.accesskit_node();
            if node.raw_bounds().is_none() {
                continue;
            }
            let label = node.label().unwrap_or_default();
            let r = n.rect();
            if label.is_empty()
                || r.width() <= 0.0
                || r.height() <= 0.0
                || label.starts_with("Resize window")
            {
                continue;
            }
            assert!(
                r.left() >= -1.0 && r.right() <= screen.right() + 1.0,
                "{what}: {label:?} runs off the side: {r:?}"
            );
            let control = matches!(
                node.role(),
                Role::Button | Role::CheckBox | Role::TextInput | Role::ComboBox | Role::Switch
            );
            let behind = behind.iter().any(|(l, b)| *l == label && *b == r);
            if control && !behind && screen.expand(1.0).contains_rect(r) {
                seen.push((label.to_string(), r));
            }
        }
        for (i, (la, ra)) in seen.iter().enumerate() {
            for (lb, rb) in &seen[i + 1..] {
                let both = ra.intersect(*rb);
                assert!(
                    both.width() <= 1.0 || both.height() <= 1.0,
                    "{what}: {la:?} {ra:?} overlaps {lb:?} {rb:?}"
                );
            }
        }
        seen
    };
    // What the main window shows stays put behind a sheet or the manager, so it is not
    // compared with them.
    let main = probe(&h, "main", &[]);
    assert!(main.len() > 3, "the main window shows few controls");
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::GlobalSettings);
    h.run_steps(3);
    assert!(
        probe(&h, "settings", &main).len() > 3,
        "the settings sheet shows few controls"
    );
    h.get_by_label("Close settings").click();
    h.run_steps(3);
    h.state_mut().open_manager_for_test();
    h.run_steps(3);
    assert!(
        probe(&h, "manager", &main).len() > 3,
        "the session manager shows few controls"
    );
}

/// Rows marked from the bottom up still move in the order the list has them.
#[test]
fn marked_rows_move_in_list_order_not_click_order() {
    let s = sample();
    let sw1 = s.core_sw;
    let sw2 = session_named(&s.app, "core-sw2").unwrap();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("core-sw2").click();
    h.run_steps(2);
    h.get_by_label("core-sw1")
        .click_modifiers(egui::Modifiers::COMMAND);
    h.run_steps(2);
    let from = h.get_by_label("core-sw1").rect().center();
    let to = h.get_by_label("Branch office").rect().center();
    h.drag_at(from);
    h.run_steps(2);
    h.hover_at(to);
    h.run_steps(2);
    h.drop_at(to);
    h.run_steps(3);
    let config = h.state().config_for_test();
    let branch = config.ancestors(sw1).unwrap().last().unwrap().id;
    assert_eq!(config.ancestors(sw2).unwrap().last().unwrap().id, branch);
    let (first, second) = (config.index_in_parent(sw1), config.index_in_parent(sw2));
    assert!(first < second, "core-sw1 {first:?}, core-sw2 {second:?}");
}

/// Shift+click selects from the row first clicked, however many times the other end is moved.
#[test]
fn shift_click_again_ranges_from_the_same_row() {
    let s = sample();
    let sw2 = session_named(&s.app, "core-sw2").unwrap();
    let br = session_named(&s.app, "br-sw1").unwrap();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("core-sw2").click();
    h.run_steps(2);
    h.get_by_label("br-sw1")
        .click_modifiers(egui::Modifiers::SHIFT);
    h.run_steps(2);
    let far = h.state().marked_for_test();
    assert_eq!(far.first(), Some(&sw2), "{far:?}");
    assert_eq!(far.last(), Some(&br), "{far:?}");
    h.get_by_label("Edge")
        .click_modifiers(egui::Modifiers::SHIFT);
    h.run_steps(2);
    let near = h.state().marked_for_test();
    assert_eq!(near.first(), Some(&sw2), "{near:?}");
    assert_eq!(near.len(), 2, "{near:?}");
}

#[test]
fn several_sessions_move_and_delete_together() {
    let s = sample();
    let sw1 = s.core_sw;
    let sw2 = session_named(&s.app, "core-sw2").unwrap();
    let rtr = session_named(&s.app, "edge-rtr1").unwrap();
    let mut h = harness(s.app);
    h.run_steps(3);
    let parent_name = |h: &Harness<'static, App>, id| {
        let path = h.state().config_for_test().ancestors(id)?;
        Some(path.last()?.name.clone())
    };

    // Ctrl (Command on a Mac) adds to the selection, and a drag takes both.
    h.get_by_label("core-sw1").click();
    h.run_steps(2);
    h.get_by_label("edge-rtr1")
        .click_modifiers(egui::Modifiers::COMMAND);
    h.run_steps(2);
    let from = h.get_by_label("edge-rtr1").rect().center();
    let to = h.get_by_label("Branch office").rect().center();
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run_steps(3);
    assert_eq!(parent_name(&h, sw1).as_deref(), Some("Branch office"));
    assert_eq!(parent_name(&h, rtr).as_deref(), Some("Branch office"));
    assert_eq!(parent_name(&h, sw2).as_deref(), Some("Core switches"));

    // Shift takes a range, and one question covers it. The two moved here are last.
    h.get_by_label("br-sw1").click();
    h.run_steps(2);
    h.get_by_label("edge-rtr1")
        .click_modifiers(egui::Modifiers::SHIFT);
    h.run_steps(2);
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    h.get_by_label("Delete these 4 sessions?");
    h.get_by_label("Delete").click();
    h.run_steps(3);
    let config = h.state().config_for_test();
    for gone in [sw1, rtr] {
        assert!(config.find(gone).is_none());
    }
    assert!(config.find(sw2).is_some(), "outside the range");
}

/// A folder marked with a row inside it goes as a whole, so the question has to name the
/// folder, whichever of the two Delete was pressed on.
#[test]
fn the_delete_question_names_the_folder_a_marked_row_goes_with() {
    let s = sample();
    let mut h = harness(s.app);
    h.run_steps(3);
    // Twice, so the folder is selected and still open.
    for _ in 0..2 {
        h.get_by_label("Core switches").click();
        h.run_steps(30);
    }
    h.get_by_label("core-sw1")
        .click_modifiers(egui::Modifiers::SHIFT);
    h.run_steps(2);
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    h.get_by_label("Delete Core switches and the 2 sessions in it?");
}

#[test]
fn a_proposal_can_be_changed_before_it_is_sent_and_every_call_is_logged() {
    use serde_json::json;
    let (mut h, host, id) = live_agent_pane();
    agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": "reload\n" }),
    );
    agent_call(host.as_ref(), "read_screen", json!({ "session": id }));
    h.run_steps(3);
    h.get_by_label("Edit text").click();
    h.run_steps(2);
    let field = h.get_by_role(egui::accesskit::Role::MultilineTextInput);
    field.focus();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .type_text("show clock\n");
    h.run_steps(2);
    // Typing in the field must not approve it.
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 1 })).1,
        "pending"
    );
    h.get_by_label_contains("Send edited").click();
    h.run_steps(3);
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 1 })).1,
        "sent_edited"
    );

    let log = std::fs::read_to_string(h.state().agent_log_for_test()).unwrap();
    let entries: Vec<serde_json::Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let events: Vec<&str> = entries
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    for wanted in [
        "access_on",
        "list_sessions",
        "propose",
        "read_screen",
        "answer",
    ] {
        assert!(events.contains(&wanted), "{wanted} missing from {events:?}");
    }
    let answer = entries.iter().find(|e| e["event"] == "answer").unwrap();
    assert_eq!(answer["answer"], "sent_edited");
    assert_eq!(answer["text"], "show clock\n");
    let proposed = entries.iter().find(|e| e["event"] == "propose").unwrap();
    assert_eq!(proposed["text"], "reload\n");
    assert!(entries.iter().all(|e| e["time"].is_string()));
    // What the agent read is not copied into the log, only that it read.
    let read = entries
        .iter()
        .find(|e| e["event"] == "read_screen")
        .unwrap();
    assert_eq!(read["session"], id);
    assert!(read.get("text").is_none(), "{read}");
}

/// The approval box shows about ten lines. A proposal longer than that must not be sent on
/// a click made before the rest of it has been on screen.
#[test]
fn a_proposal_too_long_to_show_is_not_sent_on_the_first_click() {
    use serde_json::json;
    let (mut h, host, id) = live_agent_pane();
    let text = format!("show clock\n{}reload\n", "\n".repeat(60));
    let (error, answer) = agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": text }),
    );
    assert!(!error, "{answer}");
    h.run_steps(3);
    // The whole text is one label, far taller than the 160 points the box gives it, so
    // the last line is below what the person can see.
    let shown = h.get_by_label_contains("reload").rect();
    assert!(shown.height() > 160.0, "{shown:?}");
    h.get_by_label_contains("Approve").click();
    h.run_steps(3);
    assert_ne!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 1 })).1,
        "sent",
        "sent with most of the text never shown"
    );
    // Once the end has been scrolled into view, it can be approved.
    let over = h.get_by_label_contains("reload").rect().left_top() + egui::vec2(20.0, 20.0);
    h.hover_at(over);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -2000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Default::default(),
    });
    h.run_steps(3);
    h.get_by_label_contains("Approve").click();
    h.run_steps(3);
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 1 })).1,
        "sent"
    );
}

/// The text of a proposal is shown in an area as wide as the card, so its scroll bar sits at the
/// card's edge in the reading view as well as the editing view.
#[test]
fn the_proposal_scroll_area_fills_the_card_width() {
    use serde_json::json;
    let (mut h, host, id) = live_agent_pane();
    let text = (0..80)
        .map(|i| format!("interface Gi1/0/{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (error, answer) = agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": text }),
    );
    assert!(!error, "{answer}");
    h.run_steps(3);
    let edge = |h: &Harness<'static, App>| {
        let (area, card_right) = h.state().proposal_area_for_test();
        assert!(
            (area.right() - card_right).abs() < 1.0,
            "scroll area {area:?} should end at the card's right edge {card_right}"
        );
    };
    edge(&h);
    h.get_by_label("Edit text").click();
    h.run_steps(3);
    edge(&h);
}

/// Editing a long proposal: the warning names the button that is off, the count follows the
/// edited text, and switching to the edit view after reading to the end keeps the end in view.
#[test]
fn editing_a_long_proposal_keeps_its_warning_count_and_scroll_honest() {
    use serde_json::json;
    let long = format!("show clock\n{}reload\n", "\n".repeat(60));
    // Opening the editor before reading anything: the warning says "send", not "approve".
    let (mut h, host, id) = live_agent_pane();
    let (error, answer) = agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": long }),
    );
    assert!(!error, "{answer}");
    h.run_steps(3);
    h.get_by_label("Edit text").click();
    h.run_steps(3);
    h.get_by_label_contains("Scroll to the end to send");
    // The count under the title follows the edited text.
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .focus();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .type_text("show clock");
    h.run_steps(3);
    h.get_by_label_contains("1 line");

    // Reading to the end first, then Edit text: Send edited is on straight away.
    let (mut h, host, id) = live_agent_pane();
    let long = format!("show clock\n{}reload\n", "\n".repeat(60));
    let (error, answer) = agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": long }),
    );
    assert!(!error, "{answer}");
    h.run_steps(3);
    let over = h.get_by_label_contains("reload").rect().left_top() + egui::vec2(20.0, 20.0);
    h.hover_at(over);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -2000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Default::default(),
    });
    h.run_steps(3);
    h.get_by_label("Edit text").click();
    h.run_steps(4);
    h.get_by_label_contains("Send edited").click();
    h.run_steps(3);
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 1 })).1,
        "sent"
    );
}

/// A click meant for one proposal must not approve the next one that takes its place.
#[test]
fn a_proposal_that_takes_the_place_of_another_is_not_approved_by_a_quick_click() {
    use serde_json::json;
    let (mut h, host, id) = live_agent_pane();
    for text in ["show clock\n", "reload\n"] {
        let (error, answer) = agent_call(
            host.as_ref(),
            "send_text",
            json!({ "session": id, "text": text }),
        );
        assert!(!error, "{answer}");
    }
    // The test decides what counts as "within the hold": an hour, then none.
    h.state_mut()
        .set_approve_hold_for_test(std::time::Duration::from_secs(3600));
    h.run_steps(3);
    h.get_by_label_contains("Approve").click();
    h.run_steps(1);
    // The second proposal is in the box now, under the same pointer.
    h.get_by_label_contains("Approve").click();
    h.run_steps(2);
    assert_ne!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 2 })).1,
        "sent",
        "the second proposal was approved by the click meant for the first"
    );
    h.state_mut()
        .set_approve_hold_for_test(std::time::Duration::ZERO);
    h.run_steps(3);
    h.get_by_label_contains("Approve").click();
    h.run_steps(3);
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 2 })).1,
        "sent"
    );
}

/// What a person types into a proposal at a password prompt is an answer to that prompt.
/// The agent's own text is kept out of the log there, and the person's must be too.
#[test]
fn an_edited_answer_at_a_password_prompt_stays_out_of_the_agent_log() {
    use serde_json::json;
    let mut s = sample();
    s.app.add_demo_tab(
        "core-sw1",
        Some(s.core_sw),
        b"core-sw1>enable\r\nPassword: ",
    );
    s.app.config.mcp_enabled = true;
    s.app.set_focused_live_for_test(true);
    s.app.set_focused_agent_access(crate::mcp::Access::Ask);
    let host = s.app.agent_host();
    let mut h = harness(s.app);
    h.run_steps(3);
    let id = serde_json::from_str::<serde_json::Value>(
        &agent_call(host.as_ref(), "list_sessions", json!({})).1,
    )
    .unwrap()[0]["session"]
        .as_u64()
        .unwrap();
    agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": "\n" }),
    );
    h.run_steps(3);
    h.get_by_label("Edit text").click();
    h.run_steps(2);
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .focus();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .type_text("made-up-enable-word\n");
    h.run_steps(2);
    h.get_by_label_contains("Send edited").click();
    h.run_steps(3);
    assert_eq!(
        agent_call(host.as_ref(), "get_proposal", json!({ "proposal": 1 })).1,
        "sent_edited"
    );

    let log = std::fs::read_to_string(h.state().agent_log_for_test()).unwrap();
    assert!(
        !log.contains("made-up-enable-word"),
        "the answer typed at the password prompt is in the agent log"
    );
}

/// Every control a screen reader can land on says what it is. Walks the accessibility tree
/// of the main screens and fails on any button, field or choice with no name.
#[test]
fn every_control_has_a_name_for_screen_readers() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::By;
    fn unnamed(h: &Harness<'static, App>, screen: &str) -> Vec<String> {
        let interactive = [
            Role::Button,
            Role::CheckBox,
            Role::RadioButton,
            Role::TextInput,
            Role::MultilineTextInput,
            Role::PasswordInput,
            Role::ComboBox,
            Role::Slider,
            Role::SpinButton,
            Role::Link,
            Role::Tab,
        ];
        h.query_all(By::new().predicate(move |node| {
            interactive.contains(&node.role())
                && node.label().is_none_or(|l| l.trim().is_empty())
                && node.value().is_none_or(|v| v.trim().is_empty())
        }))
        .map(|node| {
            use egui_kittest::kittest::NodeT;
            let n = node.accesskit_node();
            format!("{screen}: {:?} at {:?}", n.role(), n.bounding_box())
        })
        .collect()
    }
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.add_demo_tab("core-sw1", Some(core_sw), SHOW_VERSION);
    let mut h = harness(app);
    h.run_steps(3);
    let mut found = unnamed(&h, "main window");

    h.state_mut().inspect(core_sw);
    h.run_steps(3);
    found.extend(unnamed(&h, "session settings"));
    for section in ["Terminal", "Logging", "SSH"] {
        if let Some(tab) = h.query_by_label(section) {
            tab.click();
            h.run_steps(3);
            found.extend(unnamed(&h, section));
        }
    }

    h.state_mut().open_about_for_test();
    h.run_steps(3);
    found.extend(unnamed(&h, "about"));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    h.state_mut().start_new_session_in_selection_for_test();
    h.run_steps(3);
    found.extend(unnamed(&h, "new session"));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    h.state_mut().open_manager_for_test();
    h.run_steps(4);
    found.extend(unnamed(&h, "session manager"));
    assert!(
        found.is_empty(),
        "controls with no name:\n{}",
        found.join("\n")
    );
}

#[test]
fn highlighting_is_a_terminal_setting_that_applies_at_once() {
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.add_demo_tab(
        "core-sw1",
        Some(core_sw),
        b"GigabitEthernet1/0/1 is up, line protocol is up\r\n\
          GigabitEthernet1/0/2 is administratively down, line protocol is down\r\n\
          Internet address is 10.20.0.2/24, MAC 0011.2233.4455\r\n",
    );
    app.inspect(core_sw);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    let resolved = |h: &Harness<'static, App>| {
        h.state()
            .config_for_test()
            .resolve(core_sw)
            .unwrap()
            .highlight_keywords
            .value
    };
    assert!(!resolved(&h), "off unless asked for");
    h.get_by_label("Highlight states and addresses")
        .scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Highlight states and addresses").click();
    h.run_steps(3);
    assert!(resolved(&h));
    screenshot(&mut h, "highlighting");
}

#[test]
fn the_highlight_word_list_can_be_changed_and_reset() {
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.add_demo_tab(
        "core-sw1",
        Some(core_sw),
        b"GigabitEthernet1/0/1 is up, line protocol is down\r\n",
    );
    app.inspect(core_sw);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    let words = |h: &Harness<'static, App>| {
        h.state()
            .config_for_test()
            .resolve(core_sw)
            .unwrap()
            .highlight_words
            .value
    };
    let own = |h: &Harness<'static, App>| match h.state().config_for_test().find(core_sw) {
        Some(linecon_config::Node::Session(s)) => s.settings.highlight_words.clone(),
        _ => panic!("not a session"),
    };
    assert_eq!(words(&h), linecon_config::Keywords::default());
    h.get_by_label("Customize\u{2026}").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Customize\u{2026}").click();
    h.run_steps(3);
    // The built-in words are listed, each with a box, and a line shows the result.
    h.get_by_label("Gi1/0/1 is up, line protocol is down");
    h.get_by_label("administratively down");
    // Switch one off.
    h.get_by_label("up").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("up").click();
    h.run_steps(3);
    assert_eq!(words(&h).off, ["up"]);
    // Address kinds are separate boxes.
    h.get_by_label("MAC addresses").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("MAC addresses").click();
    h.run_steps(3);
    assert!(words(&h).no_mac && !words(&h).no_ip);
    // Add a word of your own, in a group.
    h.get_by_label("Word or phrase to add").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Word or phrase to add").click();
    h.get_by_label("Word or phrase to add")
        .type_text("flapping");
    h.run_steps(3);
    h.get_by_label("Warning").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Warning").click();
    h.run_steps(3);
    h.get_by_label("Add word").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Add word").click();
    h.run_steps(3);
    assert_eq!(
        words(&h).added,
        [linecon_config::CustomKeyword {
            word: "flapping".into(),
            group: linecon_config::KeywordGroup::Warn
        }]
    );
    // And take it away again.
    h.get_by_label("Remove flapping").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Remove flapping").click();
    h.run_steps(3);
    assert!(words(&h).added.is_empty());
    // Reset puts the whole list back, and stops overriding it.
    h.get_by_label("Reset to defaults").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Reset to defaults").click();
    h.run_steps(3);
    assert_eq!(words(&h), linecon_config::Keywords::default());
    assert_eq!(own(&h), None);
    screenshot(&mut h, "highlight-words");
}

/// Right-clicks the middle of the first pane of the first window.
fn right_click_terminal(h: &mut Harness<'static, App>) {
    right_click_terminal_with(h, egui::Modifiers::NONE);
}

/// Presses and releases the right button one frame apart. egui takes a press held longer
/// than `max_click_duration` (0.8 s) for a long press, not a click, and each frame is 0.25 s
/// here, so the release must not wait on `run()`: a repaint asked for by a background thread
/// adds frames to it.
fn secondary_click_at(h: &mut Harness<'static, App>, at: egui::Pos2, modifiers: egui::Modifiers) {
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers,
        });
        h.step();
    }
    h.run();
}

fn right_click_terminal_with(h: &mut Harness<'static, App>, modifiers: egui::Modifiers) {
    let at = h.state().window_pane_rects_for_test(0)[0].1.center();
    h.hover_at(at);
    h.run();
    // The keys are held down for the whole click, as a person's would be.
    h.event(egui::Event::ModifiersChanged(modifiers));
    secondary_click_at(h, at, modifiers);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run_steps(2);
}

#[test]
fn right_click_menu_is_an_option_and_paste_stays_the_default() {
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.add_demo_tab("core-sw1", Some(core_sw), b"hello\r\n");
    let mut h = harness(app);
    h.run_steps(3);
    assert_eq!(
        h.state()
            .config_for_test()
            .resolve(core_sw)
            .unwrap()
            .right_click
            .value,
        linecon_config::RightClick::Paste
    );
    right_click_terminal(&mut h);
    assert!(
        h.query_by_label("Copy").is_none(),
        "no menu while right-click pastes"
    );
    h.state_mut()
        .config
        .overrides_mut(core_sw)
        .unwrap()
        .right_click = Some(linecon_config::RightClick::Menu);
    h.run_steps(3);
    right_click_terminal(&mut h);
    assert!(h.query_by_label("Copy").is_some(), "the menu has Copy");
    assert!(h.query_by_label("Paste").is_some(), "the menu has Paste");
}

/// The pane's own right-click menu moves that pane out of a split into a tab of its own
/// (#488), and has nothing to move with one pane.
#[test]
fn the_pane_menu_moves_the_right_clicked_pane_to_a_new_tab() {
    use egui_kittest::kittest::NodeT;
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.config.overrides_mut(core_sw).unwrap().right_click = Some(linecon_config::RightClick::Menu);
    app.add_demo_tab("core-sw1", Some(core_sw), b"hello\r\n");
    let mut h = harness(app);
    h.run_steps(3);
    right_click_terminal(&mut h);
    assert!(
        h.get_by_label("Move Pane to New Tab")
            .accesskit_node()
            .is_disabled(),
        "one pane: nothing to move out"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(2);

    h.state_mut().split_demo(b"second\r\n");
    h.run_steps(3);
    let rects = h.state().window_pane_rects_for_test(0);
    assert_eq!(rects.len(), 2);
    // The pane that is not focused, so the move has to follow the click, not the focus.
    let focused = h.state().focused_pane_for_test();
    let (clicked, rect) = *rects.iter().find(|(id, _)| Some(*id) != focused).unwrap();
    let at = rect.center();
    h.hover_at(at);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(2);
    h.get_by_label("Move Pane to New Tab").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count_for_test(), 2, "a tab of its own");
    assert_eq!(
        h.state().window_pane_rects_for_test(0).len(),
        1,
        "the new tab holds one pane"
    );
    assert_eq!(
        h.state().focused_pane_for_test(),
        Some(clicked),
        "the pane that was right-clicked moved"
    );
}

#[test]
fn backspace_key_is_a_terminal_setting_that_applies_to_the_session() {
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.inspect(core_sw);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    let resolved = |h: &Harness<'static, App>| {
        h.state()
            .config_for_test()
            .resolve(core_sw)
            .unwrap()
            .backspace_key
            .value
    };
    assert_eq!(resolved(&h), linecon_config::BackspaceKey::Delete);
    let choice = h.get_by_label("Ctrl+H (^H)");
    choice.scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Ctrl+H (^H)").click();
    h.run_steps(3);
    assert_eq!(resolved(&h), linecon_config::BackspaceKey::CtrlH);
}

#[test]
fn window_appearance_is_in_global_settings_and_the_palette_marks_it() {
    let mut app = sample().app;
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    let marked = |h: &Harness<'static, App>| -> Vec<String> {
        h.state()
            .palette_labels_for_test()
            .into_iter()
            .filter(|l| l.starts_with("Appearance: ") && l.ends_with("(in use)"))
            .collect()
    };
    assert_eq!(marked(&h), ["Appearance: follow theme (in use)"]);
    let dark = h.get_by_label("Dark");
    dark.scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Dark").click();
    h.run_steps(3);
    assert_eq!(
        h.state().config_for_test().appearance,
        linecon_config::Appearance::Dark
    );
    assert_eq!(marked(&h), ["Appearance: dark (in use)"]);
}

#[test]
fn quick_ctrl_insert_copies_and_ctrl_v_with_a_picture_still_reaches_the_peer() {
    use std::io::{Read, Write};
    if cfg!(target_os = "macos") {
        // Command copies and pastes there; neither ever reaches the device.
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"ready\r\n").unwrap();
        let mut buf = [0u8; 256];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            tx.send(buf[..n].to_vec()).unwrap();
        }
    });
    let mut app = App::new(location());
    app.quick_open(&format!("raw://127.0.0.1:{port}"));
    let mut h = harness(app);
    wait_for_screen(&mut h, "ready", std::time::Duration::from_secs(20));
    h.step();
    // Ctrl as egui-winit reports it off macOS: also the command key.
    let ctrl = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
    // A fast Ctrl+Insert: the copy and the release of Insert land in one frame.
    let input = h.input_mut();
    input.events.push(egui::Event::ModifiersChanged(ctrl));
    input.events.push(egui::Event::Copy);
    input.events.push(egui::Event::Key {
        key: egui::Key::Insert,
        physical_key: Some(egui::Key::Insert),
        pressed: false,
        repeat: false,
        modifiers: ctrl,
    });
    h.step();
    // Ctrl+V with only a picture on the clipboard.
    let input = h.input_mut();
    input.events.push(egui::Event::ModifiersChanged(ctrl));
    input
        .events
        .push(egui::Event::PasteImage(std::sync::Arc::new(
            egui::ColorImage::filled([1, 1], egui::Color32::BLACK),
        )));
    h.step();
    h.input_mut()
        .events
        .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
    h.event(egui::Event::Text("x".into()));
    h.step();
    let mut seen = Vec::new();
    while !seen.ends_with(b"x") {
        seen.extend(
            rx.recv_timeout(std::time::Duration::from_secs(20))
                .expect("peer got input"),
        );
    }
    assert_eq!(seen, [0x16, b'x'], "{:?}", String::from_utf8_lossy(&seen));
}

/// egui-winit drops the press of Ctrl+V when the clipboard has nothing it can paste, so the
/// device would get nothing. The release of V still arrives, and stands in for the press.
#[test]
fn ctrl_v_with_an_empty_clipboard_still_reaches_the_peer_once() {
    use std::io::{Read, Write};
    if cfg!(target_os = "macos") {
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"ready\r\n").unwrap();
        let mut buf = [0u8; 256];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            tx.send(buf[..n].to_vec()).unwrap();
        }
    });
    let mut app = App::new(location());
    app.quick_open(&format!("raw://127.0.0.1:{port}"));
    let h = std::cell::RefCell::new(harness(app));
    // The engine runs every session in the process on one thread, so this waits out a busy one.
    crate::test_wait::wait_for(
        std::time::Duration::from_secs(20),
        &|| "never connected".to_string(),
        &|| {
            let mut h = h.borrow_mut();
            let connected = h.state().focused_screen_contains("ready");
            if !connected {
                h.step();
            }
            connected
        },
    );
    let mut h = h.into_inner();
    h.step();
    let ctrl = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
    let v_up = |modifiers| egui::Event::Key {
        key: egui::Key::V,
        physical_key: Some(egui::Key::V),
        pressed: false,
        repeat: false,
        modifiers,
    };
    // An empty clipboard: no paste event at all, only the release of V.
    let input = h.input_mut();
    input.events.push(egui::Event::ModifiersChanged(ctrl));
    input.events.push(v_up(ctrl));
    h.step();
    // A clipboard with text: the paste event stands for the press, and the release after it
    // must not send a second one.
    let input = h.input_mut();
    input.events.push(egui::Event::Paste("abc".into()));
    h.step();
    let input = h.input_mut();
    input.events.push(v_up(ctrl));
    h.step();
    // A release of V without Ctrl is just a key coming up.
    let input = h.input_mut();
    input
        .events
        .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    input.events.push(v_up(egui::Modifiers::NONE));
    h.step();
    h.event(egui::Event::Text("x".into()));
    h.step();
    let mut seen = Vec::new();
    while !seen.ends_with(b"x") {
        seen.extend(
            rx.recv_timeout(std::time::Duration::from_secs(20))
                .expect("peer got input"),
        );
    }
    assert_eq!(
        seen,
        [0x16, 0x16, b'x'],
        "{:?}",
        String::from_utf8_lossy(&seen)
    );
}

/// Ctrl+Shift+V asks for the clipboard, and the text can arrive a frame or two later, after
/// Shift has been let go. It is still a paste then, not Ctrl+V for the device.
#[test]
fn ctrl_shift_v_pastes_when_the_text_arrives_a_frame_late() {
    use std::io::{Read, Write};
    if cfg!(target_os = "macos") {
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"ready\r\n").unwrap();
        let mut buf = [0u8; 256];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            tx.send(buf[..n].to_vec()).unwrap();
        }
    });
    let mut app = App::new(location());
    app.quick_open(&format!("raw://127.0.0.1:{port}"));
    let mut h = harness(app);
    wait_for_screen(&mut h, "ready", std::time::Duration::from_secs(20));
    h.step();
    let ctrl = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
    let ctrl_shift = ctrl | egui::Modifiers::SHIFT;
    let input = h.input_mut();
    input.events.push(egui::Event::ModifiersChanged(ctrl_shift));
    input.events.push(egui::Event::Key {
        key: egui::Key::V,
        physical_key: Some(egui::Key::V),
        pressed: true,
        repeat: false,
        modifiers: ctrl_shift,
    });
    h.step();
    // Shift goes up, and a frame or two pass before the clipboard answers.
    h.input_mut()
        .events
        .push(egui::Event::ModifiersChanged(ctrl));
    h.step();
    h.step();
    h.step();
    h.input_mut()
        .events
        .push(egui::Event::Paste("pasted-line".into()));
    h.step();
    h.input_mut()
        .events
        .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
    h.event(egui::Event::Text("x".into()));
    h.step();
    let mut seen = Vec::new();
    while !seen.ends_with(b"x") {
        seen.extend(
            rx.recv_timeout(std::time::Duration::from_secs(20))
                .expect("peer got input"),
        );
    }
    assert_eq!(
        String::from_utf8_lossy(&seen),
        "pasted-linex",
        "the paste, not a Ctrl+V"
    );
}

/// Log Session starts a log on an open tab with the settings' name and lines, and stops it
/// with the disconnect line written. Open Current Log and Open Log Folder point at them.
#[test]
fn logging_starts_and_stops_on_an_open_tab() {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        while let Ok(data) = rx.recv() {
            if stream.write_all(&data).is_err() {
                break;
            }
        }
    });
    let mut app = App::new(location());
    app.config.settings.log_name = Some("%H/test-%P".into());
    app.config.settings.log_line_prefix = Some(String::new());
    app.config.settings.log_on_connect = Some("== start %S".into());
    app.config.settings.log_on_disconnect = Some("== stop".into());
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut()
        .quick_open_unlogged(&format!("raw://127.0.0.1:{port}"));
    let wait = |h: &mut Harness<'_, App>, text: &str| {
        wait_for_screen(h, text, std::time::Duration::from_secs(20));
    };
    tx.send(b"before\r\n".to_vec()).unwrap();
    wait(&mut h, "before");
    assert_eq!(h.state().focused_log_for_test(), (false, None));

    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ToggleLogging);
    h.state().wait_for_logs_for_test();
    let (logging, path) = h.state().focused_log_for_test();
    assert!(logging);
    let path = path.unwrap();
    assert!(
        path.ends_with(format!("127_0_0_1/test-{port}.log")),
        "{path:?}"
    );
    tx.send(b"\x1b[32mshown\x1b[0m\r\nsw1#".to_vec()).unwrap();
    wait(&mut h, "sw1#");
    h.run_steps(2);
    screenshot(&mut h, "logging-started");

    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ToggleLogging);
    assert!(!h.state().focused_log_for_test().0);
    tx.send(b"after\r\n".to_vec()).unwrap();
    wait(&mut h, "after");
    h.state().wait_for_logs_for_test();
    let text = std::fs::read_to_string(&path).unwrap();
    let host = "127.0.0.1";
    assert_eq!(text, format!("== start {host}\nshown\nsw1#\n== stop\n"));

    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::OpenCurrentLog);
    assert_eq!(
        h.state().revealed_for_test().as_deref(),
        Some(path.as_path())
    );
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::OpenLogFolder);
    let folder = h.state().revealed_for_test().unwrap();
    assert!(
        path.starts_with(&folder) && folder.ends_with("logs"),
        "{folder:?}"
    );
}

/// A harness that logs as the settings say from the start, and its log folder.
fn logged_harness() -> (Harness<'static, App>, std::path::PathBuf) {
    let location = location();
    let logs = location.logs_dir();
    let mut h = harness(App::new(location));
    h.run_steps(3);
    (h, logs)
}

/// Opens a logged raw session to a device that sends what comes down the channel.
fn connect_logged_device(h: &mut Harness<'static, App>) -> std::sync::mpsc::Sender<Vec<u8>> {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        while let Ok(data) = rx.recv() {
            if stream.write_all(&data).is_err() {
                break;
            }
        }
    });
    h.state_mut()
        .quick_open_logged(&format!("raw://127.0.0.1:{port}"));
    tx
}

/// The log's drive stops answering while the log is opened. The session shows its output, the
/// window draws and the tab closes, all with the drive still silent (#851).
#[test]
fn a_log_that_never_opens_does_not_hold_up_the_session_or_the_window() {
    use crate::session_log::gate;
    let (mut h, logs) = logged_harness();
    let drive = gate::stall(&logs, gate::Step::Open);
    let device = connect_logged_device(&mut h);
    device.send(b"sw1#".to_vec()).unwrap();
    wait_for_screen(&mut h, "sw1#", std::time::Duration::from_secs(20));
    h.run_steps(3);
    assert!(drive.holds_someone(), "the session waited for the drive");
    h.state_mut().close_tab_for_test(0);
    h.run_steps(3);
    assert!(
        drive.holds_someone(),
        "closing the tab waited for the drive"
    );
}

/// The same when the drive stops answering in the middle of the session.
#[test]
fn a_log_that_cannot_be_written_to_does_not_hold_up_the_session_or_the_window() {
    use crate::session_log::gate;
    let (mut h, logs) = logged_harness();
    let device = connect_logged_device(&mut h);
    device.send(b"before\r\n".to_vec()).unwrap();
    wait_for_screen(&mut h, "before", std::time::Duration::from_secs(20));
    let drive = gate::stall(&logs, gate::Step::Write);
    device.send(b"during\r\n".to_vec()).unwrap();
    assert!(drive.holds_someone());
    h.run_steps(3);
    assert!(drive.holds_someone(), "the window waited for the drive");
    device.send(b"sw1#".to_vec()).unwrap();
    wait_for_screen(&mut h, "sw1#", std::time::Duration::from_secs(20));
    assert!(drive.holds_someone(), "the session waited for the drive");
    h.state_mut().close_tab_for_test(0);
    h.run_steps(3);
    assert!(
        drive.holds_someone(),
        "closing the tab waited for the drive"
    );
}

/// The same when the drive stops answering as the log is closed, by Log Session or by closing
/// the tab.
#[test]
fn a_log_that_never_closes_does_not_hold_up_the_session_or_the_window() {
    use crate::session_log::gate;
    for stop_first in [true, false] {
        let (mut h, logs) = logged_harness();
        let device = connect_logged_device(&mut h);
        device.send(b"before\r\n".to_vec()).unwrap();
        wait_for_screen(&mut h, "before", std::time::Duration::from_secs(20));
        let drive = gate::stall(&logs, gate::Step::Close);
        if stop_first {
            let ctx = h.ctx.clone();
            h.state_mut()
                .run_command_for_test(&ctx, crate::app::Command::ToggleLogging);
            h.run_steps(3);
            assert!(drive.holds_someone(), "Log Session waited for the drive");
            device.send(b"sw1#".to_vec()).unwrap();
            wait_for_screen(&mut h, "sw1#", std::time::Duration::from_secs(20));
        }
        h.state_mut().close_tab_for_test(0);
        h.run_steps(3);
        assert!(
            drive.holds_someone(),
            "closing the tab waited for the drive"
        );
    }
}

/// Until the file is open the log is starting: it does not count as logging, Log Session stops
/// it, and once it is open the window says where it is.
#[test]
fn a_log_that_is_still_starting_can_be_stopped_and_is_said_once_it_is_on() {
    use crate::session_log::gate;
    let (mut h, logs) = logged_harness();
    let drive = gate::stall(&logs, gate::Step::Open);
    let device = connect_logged_device(&mut h);
    device.send(b"sw1#".to_vec()).unwrap();
    wait_for_screen(&mut h, "sw1#", std::time::Duration::from_secs(20));
    assert!(drive.holds_someone());
    assert_eq!(h.state().focused_log_for_test(), (false, None));
    let ctx = h.ctx.clone();
    let log_session_is_marked = |h: &Harness<'_, App>| {
        h.state()
            .menu_checked_for_test(&crate::app::Command::ToggleLogging)
    };
    assert!(
        log_session_is_marked(&h),
        "choosing it stops the log, so it carries the mark"
    );
    let palette_has = |h: &Harness<'_, App>, label: &str| {
        h.state()
            .palette_labels_for_test()
            .iter()
            .any(|l| l == label)
    };
    assert!(palette_has(&h, "Stop logging this pane"));
    assert!(drive.holds_someone());
    let toggle = |h: &mut Harness<'static, App>| {
        h.state_mut()
            .run_command_for_test(&ctx, crate::app::Command::ToggleLogging);
        h.run_steps(3);
    };
    toggle(&mut h);
    h.get_by_label_contains("Stopped logging this pane.");
    assert!(!log_session_is_marked(&h));
    assert!(palette_has(&h, "Start logging this pane"));
    toggle(&mut h);
    assert!(h.query_by_label_contains("Logging to").is_none());
    drop(drive);
    h.state().wait_for_logs_for_test();
    h.run_steps(3);
    assert!(h.state().focused_log_for_test().0);
    h.get_by_label_contains("Logging to");
}

/// Quitting waits for logs that are only slow, so nothing is lost.
#[test]
fn quitting_waits_for_a_slow_log() {
    use crate::session_log::gate;
    let (mut h, logs) = logged_harness();
    let device = connect_logged_device(&mut h);
    device.send(b"before\r\n".to_vec()).unwrap();
    wait_for_screen(&mut h, "before", std::time::Duration::from_secs(20));
    h.state().wait_for_logs_for_test();
    let path = h.state().focused_log_for_test().1.unwrap();
    let slow = std::time::Duration::from_millis(300);
    let _write = gate::slow(&logs, gate::Step::Write, slow);
    let _close = gate::slow(&logs, gate::Step::Close, slow);
    device.send(b"the end\r\n".to_vec()).unwrap();
    wait_for_screen(&mut h, "the end", std::time::Duration::from_secs(20));
    h.state_mut()
        .quit_within_for_test(std::time::Duration::from_secs(20));
    let text = std::fs::read_to_string(path).unwrap();
    assert!(
        text.contains("before") && text.contains("the end"),
        "{text}"
    );
}

/// Quitting gives up on a drive that does not answer, once for every tab together.
#[test]
fn quitting_does_not_wait_long_for_logs_that_never_close() {
    use crate::session_log::gate;
    let (mut h, logs) = logged_harness();
    let mut devices = Vec::new();
    for text in ["sw1#", "sw2#", "sw3#"] {
        let device = connect_logged_device(&mut h);
        device.send(text.as_bytes().to_vec()).unwrap();
        wait_for_screen(&mut h, text, std::time::Duration::from_secs(20));
        devices.push(device);
    }
    h.state().wait_for_logs_for_test();
    let drive = gate::stall(&logs, gate::Step::Close);
    let started = std::time::Instant::now();
    h.state_mut()
        .quit_within_for_test(std::time::Duration::from_secs(1));
    let took = started.elapsed();
    assert!(drive.holds_someone(), "quitting waited for the drive");
    assert!(took >= std::time::Duration::from_secs(1), "{took:?}");
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
}

/// A log that fails after its tab closed has no tab to say it on, so the window does.
#[test]
fn a_log_that_fails_after_its_tab_closed_is_said_in_the_window() {
    use crate::session_log::gate;
    let (mut h, logs) = logged_harness();
    let device = connect_logged_device(&mut h);
    device.send(b"sw1#".to_vec()).unwrap();
    wait_for_screen(&mut h, "sw1#", std::time::Duration::from_secs(20));
    h.state().wait_for_logs_for_test();
    let drive = gate::fail(&logs, gate::Step::Close, std::io::ErrorKind::StorageFull);
    h.state_mut().close_tab_for_test(0);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h
        .query_by_label_contains("The session log of a closed tab was not saved in full")
        .is_none()
    {
        assert!(std::time::Instant::now() < end, "the failure is never said");
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(drive.reached() > 0);
}

/// A harness whose log folder is under a plain file, so no log can start. Returns the file.
fn log_blocked() -> (Harness<'static, App>, std::path::PathBuf) {
    let location = location();
    std::fs::create_dir_all(&location.dir).unwrap();
    let blocker = location.dir.join("not-a-folder");
    std::fs::write(&blocker, b"").unwrap();
    let mut app = App::new(location);
    app.config.settings.log_dir = Some(blocker.join("logs").to_string_lossy().into_owned());
    let mut h = harness(app);
    h.run_steps(3);
    (h, blocker)
}

/// Opens a logged raw session to a listener that says `banner`, and waits for the banner.
fn connect_logged(h: &mut Harness<'static, App>, banner: &'static str) {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.write_all(banner.as_bytes());
        std::thread::sleep(std::time::Duration::from_secs(30));
    });
    h.state_mut()
        .quick_open_logged(&format!("raw://127.0.0.1:{port}"));
    wait_for_screen(h, banner, std::time::Duration::from_secs(20));
    h.state().wait_for_logs_for_test();
    h.run_steps(3);
}

/// Logging is on by default, so a log that cannot start must be said in the window: a
/// GUI has no terminal for a line on stderr, and the user would believe the session was
/// being kept. It is shown on the pane it is about, in plain words.
#[test]
fn a_log_that_cannot_start_at_connect_is_reported_on_its_pane() {
    let (mut h, _blocker) = log_blocked();
    connect_logged(&mut h, "sw1#");
    assert!(
        !h.state().focused_log_for_test().0,
        "the log cannot be written under a file"
    );
    h.get_by_label_contains("Not logging this session");
    h.get_by_label_contains("not a folder");
    h.get_by_label_contains("not-a-folder");
    assert!(
        h.query_by_label_contains("could not start the log")
            .is_none(),
        "the old one-line message is still shown"
    );
    // The sidebar and the bottom strip no longer carry it, so hiding the sidebar changes
    // nothing: the bar is on the pane.
    h.state_mut().hide_sidebar_for_test();
    h.run_steps(3);
    h.get_by_label_contains("Not logging this session");
}

/// The bar is the pane's own: it is dismissed with its x, Log settings opens the Logging
/// settings, and it goes for good once logging starts.
#[test]
fn the_log_bar_can_be_dismissed_opens_log_settings_and_clears_when_logging_starts() {
    let (mut h, blocker) = log_blocked();
    connect_logged(&mut h, "sw1#");
    h.get_by_label("Log settings").click();
    h.run_steps(3);
    assert_eq!(
        h.state().settings_section_for_test(),
        "Logging",
        "Log settings should open the Logging settings"
    );
    // The settings sheet is modal: it is open over the pane, and closes before the bar's x
    // can be reached.
    assert_eq!(
        h.state().settings_open_for_test(),
        Some(None),
        "Log settings should open the settings sheet"
    );
    h.get_by_label("Close settings").click();
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None);
    h.get_by_label("Dismiss log warning").click();
    h.run_steps(3);
    assert!(
        h.query_by_label_contains("Not logging this session")
            .is_none(),
        "the x did not dismiss the bar"
    );
    // Fix the folder and start logging: no bar, and a dismissed one does not come back.
    std::fs::remove_file(&blocker).unwrap();
    std::fs::create_dir_all(&blocker).unwrap();
    h.state_mut().start_focused_log_for_test().unwrap();
    h.run_steps(3);
    assert!(h.state().focused_log_for_test().0);
    assert!(h
        .query_by_label_contains("Not logging this session")
        .is_none());
}

/// Each failing session has its own bar, and a closed tab takes its bar with it.
#[test]
fn each_session_has_its_own_log_bar_and_closing_the_tab_removes_it() {
    let (mut h, _blocker) = log_blocked();
    connect_logged(&mut h, "sw1#");
    h.get_by_label_contains("Not logging this session");
    connect_logged(&mut h, "sw2#");
    h.get_by_label_contains("Not logging this session");
    assert_eq!(h.state().tab_count_for_test(), 2);
    // The first tab's bar is on its own pane, not on the second.
    h.state_mut().set_active_tab_for_test(0);
    h.run_steps(3);
    h.get_by_label_contains("Not logging this session");
    h.state_mut().close_tab_for_test(1);
    h.state_mut().close_tab_for_test(0);
    h.run_steps(3);
    assert!(
        h.query_by_label_contains("Not logging this session")
            .is_none()
            && h.query_by_label_contains("could not start").is_none(),
        "a message outlived its tab"
    );
}

/// On a short window the last Logging rows start below the fold. They must still be
/// reachable by scrolling, and a change made there must stick.
#[test]
fn logging_rows_below_the_fold_can_be_reached_and_changed() {
    let mut app = App::new(location());
    app.inspect_root_for_test();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 420.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    h.run_steps(3);
    h.get_by_label("Logging").click();
    h.run_steps(3);
    let screen = h.ctx.content_rect();
    let hourly = h.get_by_label("Each hour");
    assert!(
        hourly.rect().min.y >= screen.max.y,
        "the window is tall enough that this is not below the fold: {:?}",
        hourly.rect()
    );
    hourly.scroll_to_me();
    h.run_steps(3);
    let hourly = h.get_by_label("Each hour");
    assert!(hourly.rect().max.y <= screen.max.y, "{:?}", hourly.rect());
    hourly.click();
    h.run_steps(3);
    use egui_kittest::kittest::NodeT;
    let on = |h: &Harness<'_, App>, label: &str| {
        h.get_by_label(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    assert!(on(&h, "Each hour"));
    assert!(!on(&h, "Never"));
    h.get_by_label("Also past this many MB (0: no limit)");
}

/// The logging options are all in the Logging section.
#[test]
fn logging_settings_are_all_there() {
    let mut app = App::new(location());
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Logging").click();
    h.run_steps(3);
    for label in [
        "Session logging",
        "Log folder",
        "File name",
        "Add to a log with the same name",
        "Raw: keep escape sequences",
        "Start of each line",
        "On connect",
        "On disconnect",
        "New file",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
    // The rows at the bottom of the section, which the window may have to scroll to.
    for label in [
        "Never",
        "Each day",
        "Each hour",
        "Also past this many MB (0: no limit)",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
    screenshot(&mut h, "settings-logging");
}

/// Whoever cannot use a mouse starts from nothing but Tab. Every sidebar action has to be
/// reachable from there: the "+" menu, a row, rename, delete and connect.
#[test]
fn every_sidebar_action_is_reachable_with_keys_alone() {
    let s = sample();
    let core_sw = s.core_sw;
    let mut h = harness(s.app);
    h.run_steps(3);
    let press = |h: &mut Harness<'static, App>, key| {
        h.key_press(key);
        h.run_steps(3);
    };
    // Tab until the wanted control has the keyboard, never touching the mouse.
    let tab_to = |h: &mut Harness<'static, App>, label: &str| {
        for _ in 0..40 {
            if h.query_by_label(label).is_some() && has_keyboard(h, label) {
                return;
            }
            press(h, egui::Key::Tab);
        }
        panic!("Tab never reached {label}");
    };
    let type_text = |h: &mut Harness<'static, App>, text: &str| {
        h.event(egui::Event::Text(text.to_string()));
        h.run_steps(3);
    };

    // New folder, through the "+" menu.
    tab_to(&mut h, "+");
    press(&mut h, egui::Key::Enter);
    tab_to(&mut h, "New folder");
    press(&mut h, egui::Key::Enter);
    assert!(
        h.state().renaming_for_test(),
        "New folder did not start a rename"
    );
    type_text(&mut h, "Lab");
    press(&mut h, egui::Key::Enter);
    assert!(
        !h.state().renaming_for_test(),
        "Enter did not finish the rename"
    );
    let lab = h
        .state()
        .config_for_test()
        .nodes
        .iter()
        .any(|n| n.name().ends_with("Lab"));
    assert!(lab, "the new folder was not named");

    // The list is one Tab stop and the arrows move inside it. A session row takes the
    // keyboard, then rename and connect work from it.
    tab_to(&mut h, "Lab");
    press(&mut h, egui::Key::Home);
    for _ in 0..10 {
        if has_keyboard(&h, "core-sw1") {
            break;
        }
        press(&mut h, egui::Key::ArrowDown);
    }
    assert!(
        has_keyboard(&h, "core-sw1"),
        "the keys never reached core-sw1"
    );
    assert_eq!(
        h.state().selected_for_test().or(Some(core_sw)),
        Some(core_sw)
    );
    press(&mut h, egui::Key::F2);
    assert!(h.state().renaming_for_test(), "F2 did not rename");
    type_text(&mut h, "core-sw1-renamed");
    press(&mut h, egui::Key::Enter);
    let name = h
        .state()
        .config_for_test()
        .find(core_sw)
        .map(|n| n.name().to_string());
    assert_eq!(name.as_deref(), Some("core-sw1-renamed"));
    tab_to(&mut h, "core-sw1-renamed");
    press(&mut h, egui::Key::Enter);
    assert_eq!(h.state().tab_count_for_test(), 1, "Enter did not connect");

    // The terminal has the keyboard now and keeps Tab for the device. One chord hands it
    // back, to the open session's row, and the quick connect box is just before the list.
    h.key_press_modifiers(app_shortcut(), egui::Key::L);
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "core-sw1-renamed"),
        "Focus Sidebar did not reach the open session's row"
    );
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "Quick connect"),
        "Shift+Tab from the list did not reach the box"
    );
    type_text(&mut h, "admin@192.0.2.9");
    press(&mut h, egui::Key::Enter);
    assert_eq!(
        h.state().tab_count_for_test(),
        2,
        "quick connect did not open a tab"
    );
}

/// In a window shorter than the dialog, the form scrolls and Save stays on screen.
#[test]
fn a_new_session_can_be_saved_in_a_short_window() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let mut h = Harness::builder()
        .with_size(egui::vec2(900.0, 300.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(3);
    open_new_session(&mut h);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 300.0));
    for name in ["Save", "Save and Connect", "Cancel"] {
        let rect = h.get_by_label(name).rect();
        assert!(
            screen.contains_rect(rect),
            "{name} is off screen: {rect:?} in {screen:?}"
        );
    }
}

/// A session file from someone else sets the font size, and the window has to survive it.
#[test]
fn a_session_file_with_an_absurd_font_size_still_draws() {
    for size in [65535, 4000, 0] {
        let mut app = App::new(location());
        app.import_bundle_for_test(&format!(
            r#"format = "linecon-sessions-1"

[settings]
font_size = {size}

[[nodes]]
kind = "session"
id = 2
name = "sw1"
[nodes.target]
protocol = "ssh"
host = "sw1.example"
"#
        ));
        fn find(nodes: &[linecon_config::Node]) -> Option<Id> {
            nodes.iter().find_map(|node| match node {
                linecon_config::Node::Session(s) if s.name == "sw1" => Some(s.id),
                linecon_config::Node::Session(_) => None,
                linecon_config::Node::Folder(f) => find(&f.children),
            })
        }
        let sw1 = find(&app.config_for_test().nodes).expect("imported");
        app.add_demo_tab("sw1", Some(sw1), SHOW_VERSION);
        let mut h = harness(app);
        h.run_steps(3);
    }
}

#[test]
fn a_token_file_left_by_an_earlier_run_is_removed_when_agent_access_is_off() {
    let s = sample();
    let file = s.app.agent_log_for_test().with_file_name("mcp.token");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "4000 stale").unwrap();
    assert!(!s.app.config.mcp_enabled);
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(!file.exists(), "the leftover token file is still there");
}

#[test]
fn a_password_an_agent_types_at_a_prompt_is_not_kept_in_the_agent_log() {
    use serde_json::json;
    let mut s = sample();
    s.app.add_demo_tab(
        "core-sw1",
        Some(s.core_sw),
        b"core-sw1>enable\r\nPassword: ",
    );
    s.app.config.mcp_enabled = true;
    s.app.set_focused_live_for_test(true);
    s.app.set_focused_agent_access(crate::mcp::Access::Control);
    let host = s.app.agent_host();
    let mut h = harness(s.app);
    h.run_steps(3);
    let id = serde_json::from_str::<serde_json::Value>(
        &agent_call(host.as_ref(), "list_sessions", json!({})).1,
    )
    .unwrap()[0]["session"]
        .as_u64()
        .unwrap();
    let (error, text) = agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": "Zx9-enable-pw\n" }),
    );
    assert!(!error, "{text}");
    h.run_steps(3);
    let log = std::fs::read_to_string(h.state().agent_log_for_test()).unwrap();
    assert!(log.contains("\"send_text\""), "the call is missing: {log}");
    assert!(
        !log.contains("Zx9-enable-pw"),
        "the agent log kept the password: {log}"
    );
}

#[test]
fn a_password_sent_to_a_read_only_pane_is_not_kept_in_the_agent_log() {
    use serde_json::json;
    let mut s = sample();
    s.app.add_demo_tab(
        "core-sw1",
        Some(s.core_sw),
        b"core-sw1>enable\r\nPassword: ",
    );
    s.app.config.mcp_enabled = true;
    s.app.set_focused_live_for_test(true);
    s.app.set_focused_agent_access(crate::mcp::Access::Read);
    let host = s.app.agent_host();
    let mut h = harness(s.app);
    h.run_steps(3);
    let id = serde_json::from_str::<serde_json::Value>(
        &agent_call(host.as_ref(), "list_sessions", json!({})).1,
    )
    .unwrap()[0]["session"]
        .as_u64()
        .unwrap();
    let (error, _) = agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": "Zx9-enable-pw\n" }),
    );
    assert!(error, "a read-only pane took input");
    h.run_steps(3);
    let log = std::fs::read_to_string(h.state().agent_log_for_test()).unwrap();
    assert!(
        log.contains("\"send_text\""),
        "the refusal is missing: {log}"
    );
    assert!(
        !log.contains("Zx9-enable-pw"),
        "the agent log kept the password: {log}"
    );
}

#[test]
fn a_dropped_file_over_the_import_limit_is_refused_unread() {
    let dir = std::env::temp_dir().join(format!("linecon-drop-size-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("huge.toml");
    // It starts like a session bundle, so only its size can turn it away.
    let mut text = String::from("format = \"linecon-sessions-1\"\n");
    let line = format!("# {}\n", "x".repeat(1021));
    while text.len() as u64 <= linecon_config::import::MAX_IMPORT_FILE {
        text.push_str(&line);
    }
    std::fs::write(&path, text).unwrap();

    let mut h = harness(App::new(location()));
    h.run();
    h.input_mut()
        .dropped_files
        .push(std::sync::Arc::new(Dropped(path)));
    h.run();
    let refused = h.query_by_label_contains("larger than 32 MB").is_some();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(refused, "the oversized file was read instead of refused");
}

/// A folder of its own for one drop test, emptied first.
fn drop_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("linecon-dropmsg-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Drops `paths` together on a fresh window and gives back the error and notice it shows.
fn drop_together(paths: &[PathBuf]) -> (Harness<'static, App>, Option<String>, Option<String>) {
    let mut h = harness(App::new(location()));
    h.run();
    for path in paths {
        h.input_mut()
            .dropped_files
            .push(std::sync::Arc::new(Dropped(path.clone())));
    }
    h.run();
    let error = h.state().error_for_test();
    let info = h.state().info_for_test().map(str::to_owned);
    (h, error, info)
}

/// An import error gives the reason and the file's name, not its whole path, which wraps over
/// several lines of the narrow sidebar. The path is kept for the tooltip (#190).
#[test]
fn an_import_error_names_the_file_not_its_path() {
    let dir = drop_dir("path");
    let nested = dir
        .join("network")
        .join("exports")
        .join("2026")
        .join("site-b");
    std::fs::create_dir_all(&nested).unwrap();
    let path = nested.join("notes-from-the-migration.txt");
    std::fs::write(&path, "just some notes\n").unwrap();
    let (h, error, _) = drop_together(std::slice::from_ref(&path));
    let detail = h.state().error_detail_for_test();
    let _ = std::fs::remove_dir_all(&dir);
    let error = error.expect("no error shown");
    assert!(
        error.starts_with("Can't import notes-from-the-migration.txt"),
        "{error}"
    );
    assert!(
        !error.contains("site-b"),
        "the folder path is in the message: {error}"
    );
    assert!(
        detail.is_some_and(|d| d.contains(&path.display().to_string())),
        "the full path is not kept for the tooltip"
    );
}

/// A very long file name is cut short, so the message stays at a line or two (#190).
#[test]
fn a_long_file_name_is_cut_short_in_an_import_error() {
    let dir = drop_dir("longname");
    let name = format!("{}.txt", "a-very-long-file-name-".repeat(6));
    let path = dir.join(&name);
    std::fs::write(&path, "nothing to see\n").unwrap();
    let (_, error, _) = drop_together(&[path]);
    let _ = std::fs::remove_dir_all(&dir);
    let error = error.expect("no error shown");
    assert!(
        !error.contains(&name),
        "the whole name is in the message: {error}"
    );
    assert!(error.contains("..."), "the name was not cut: {error}");
    assert!(error.contains(".txt"), "the extension was cut off: {error}");
}

/// A file nothing can import says what linecon0 does import (#191).
#[test]
fn an_unrecognised_file_says_what_can_be_imported() {
    let dir = drop_dir("unknown");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "just some notes\n").unwrap();
    let (_, error, _) = drop_together(&[path]);
    let _ = std::fs::remove_dir_all(&dir);
    let error = error.expect("no error shown");
    assert!(error.starts_with("Can't import notes.txt."), "{error}");
    for kind in [
        "SSH config",
        "PuTTY",
        "SecureCRT",
        "snippet",
        ".itermcolors",
    ] {
        assert!(error.contains(kind), "{kind} is not named: {error}");
    }
}

/// A folder with nothing importable in it says so, and does not call it "not a file" (#191).
#[test]
fn a_folder_with_nothing_to_import_says_so() {
    let dir = drop_dir("emptyfolder");
    let folder = dir.join("old-configs");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("readme.txt"), "hello\n").unwrap();
    let (_, error, _) = drop_together(&[folder]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        error.as_deref(),
        Some("Nothing to import in \"old-configs\"")
    );
}

/// A .json file that is not a colour scheme says it was read as one, and which colour was
/// missing, not the parser's bare "missing or bad color" (#192).
#[test]
fn a_json_file_that_is_not_a_scheme_says_what_was_tried() {
    let dir = drop_dir("json");
    let path = dir.join("package.json");
    std::fs::write(&path, r#"{"name":"demo","version":"1.0.0"}"#).unwrap();
    let broken = dir.join("broken.json");
    std::fs::write(&broken, "{ not json").unwrap();
    let (_, error, _) = drop_together(&[path]);
    let (_, broken_error, _) = drop_together(&[broken]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        error.as_deref(),
        Some("package.json is not a colour scheme linecon0 can read (no \"black\" colour).")
    );
    assert_eq!(
        broken_error.as_deref(),
        Some("broken.json is not a colour scheme linecon0 can read (it is not valid JSON).")
    );
}

/// Several files dropped together get one report that accounts for every file, whichever
/// order the system hands them over in (#193).
#[test]
fn a_drop_of_several_files_reports_every_file() {
    let dir = drop_dir("several");
    let config = dir.join("ssh_config");
    std::fs::write(
        &config,
        "Host a1\n  HostName 10.0.0.1\nHost a2\n  HostName 10.0.0.2\n",
    )
    .unwrap();
    let notes = dir.join("notes.txt");
    std::fs::write(&notes, "just some notes\n").unwrap();
    let logo = dir.join("logo.png");
    std::fs::write(&logo, [0x89u8, b'P', b'N', b'G']).unwrap();

    let (_, bad_first, bad_first_info) = drop_together(&[notes.clone(), config.clone()]);
    let (_, good_first, good_first_info) = drop_together(&[config.clone(), notes.clone()]);
    let (_, two_bad, _) = drop_together(&[notes.clone(), logo.clone()]);
    let _ = std::fs::remove_dir_all(&dir);

    for (error, info) in [(bad_first, bad_first_info), (good_first, good_first_info)] {
        assert!(
            error.as_deref().is_some_and(|e| e.contains("notes.txt")),
            "the bad file was not named: {error:?}"
        );
        assert_eq!(info.as_deref(), Some("Imported 2 sessions from SSH config"));
    }
    let two_bad = two_bad.expect("no error shown");
    assert!(
        two_bad.contains("notes.txt") && two_bad.contains("logo.png"),
        "both bad files are not named: {two_bad}"
    );
}

/// An import error can be dismissed, and goes by itself once it is stale (#194).
#[test]
fn an_import_error_can_be_dismissed_and_goes_by_itself() {
    let dir = drop_dir("dismiss");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "just some notes\n").unwrap();
    let (mut h, error, _) = drop_together(std::slice::from_ref(&path));
    assert!(error.is_some());
    h.get_by_label("Dismiss").click();
    h.run();
    assert_eq!(h.state().error_for_test(), None, "Dismiss left the error");

    h.input_mut()
        .dropped_files
        .push(std::sync::Arc::new(Dropped(path)));
    h.run();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(h.state().error_for_test().is_some());
    h.state_mut()
        .age_error_for_test(std::time::Duration::from_secs(10));
    h.run();
    assert!(
        h.state().error_for_test().is_some(),
        "the error went before it could be read"
    );
    h.state_mut()
        .age_error_for_test(std::time::Duration::from_secs(60));
    h.run();
    assert_eq!(h.state().error_for_test(), None, "the stale error stayed");
}

/// An SSH config with only wildcard entries names the file and says why nothing came of it
/// (#196).
#[test]
fn an_ssh_config_with_only_wildcards_says_why_nothing_was_imported() {
    let dir = drop_dir("wildcards");
    let path = dir.join("config");
    std::fs::write(&path, "Host *\n  ServerAliveInterval 30\n").unwrap();
    let (_, error, _) = drop_together(&[path]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        error.as_deref(),
        Some("No hosts to import in config: it has only wildcard entries (Host *).")
    );
}

/// A file picked in the Import chooser comes in as the same file dropped would, with the same
/// notice, and several can be picked at once (#232).
#[test]
fn a_file_picked_to_import_comes_in_as_a_dropped_one_would() {
    let dir = drop_dir("picked");
    let config = dir.join("ssh_config");
    std::fs::write(
        &config,
        "Host a1\n  HostName 10.0.0.1\nHost a2\n  HostName 10.0.0.2\n",
    )
    .unwrap();
    let notes = dir.join("notes.txt");
    std::fs::write(&notes, "just some notes\n").unwrap();
    let paths = [config, notes];
    let (_, dropped_error, dropped_info) = drop_together(&paths);

    let mut h = harness(App::new(location()));
    h.run();
    h.state_mut().choose_import_paths_for_test(&paths);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ImportFiles);
    h.run();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        h.state().info_for_test(),
        Some("Imported 2 sessions from SSH config")
    );
    assert_eq!(h.state().info_for_test().map(str::to_owned), dropped_info);
    assert_eq!(h.state().error_for_test(), dropped_error);
}

/// Find or Connect offers the chooser too, for those who look there (#232).
#[test]
fn find_or_connect_offers_import_from_a_file() {
    let app = App::new(location());
    assert!(
        app.palette_labels_for_test()
            .iter()
            .any(|l| l == "Import from a file\u{2026}"),
        "Find or Connect has no import from a file"
    );
}

#[derive(Debug)]
struct Dropped(std::path::PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// The passphrase typed to convert an OpenSSH key opens that key and nothing else. A server
/// that refuses the key and asks for a password must not be handed it.
#[test]
fn a_key_passphrase_is_never_sent_as_a_password() {
    use crate::pane::{Pane, PaneSpec};
    use linecon_engine::HostKeyVerdict;
    use std::process::Command;
    use std::sync::Arc;
    use std::time::Duration;

    let dir = std::env::temp_dir().join(format!("linecon-key-pass-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("id");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "sesame", "-f"])
        .arg(&key)
        .status();
    if !made.is_ok_and(|s| s.success()) {
        eprintln!("SKIPPED: no ssh-keygen");
        return;
    }
    share_key_cache();

    let docker = |args: &[&str]| -> Option<String> {
        let out = Command::new("docker").args(args).output().ok()?;
        out.status.success().then(|| {
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
            .trim()
            .to_string()
        })
    };
    let context = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/docker/legacy-sshd"
    );
    let name = format!("linecon-key-pass-{}", std::process::id());
    let started = docker(&["build", "-q", "-t", "linecon-legacy-sshd", context]).and_then(|_| {
        docker(&[
            "run",
            "-d",
            "--rm",
            "--name",
            &name,
            "-P",
            "linecon-legacy-sshd",
            // In the foreground, so what the server saw can be read back.
            "/usr/sbin/sshd",
            "-D",
            "-e",
            "-f",
            "/etc/ssh/sshd-group1-3des.conf",
        ])
    });
    if started.is_none() {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "Docker is required here"
        );
        eprintln!("SKIPPED: no container runtime");
        return;
    }
    struct Stop<'a>(&'a str);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = Command::new("docker").args(["rm", "-f", self.0]).output();
        }
    }
    let _stop = Stop(&name);
    let port: u16 = Command::new("docker")
        .args(["port", &name, "2201"])
        .output()
        .ok()
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()?
                .rsplit(':')
                .next()?
                .trim()
                .parse()
                .ok()
        })
        .expect("the container's port");
    std::thread::sleep(Duration::from_secs(1));

    // The key is not one the server knows, so it refuses it and offers a password instead.
    let mut config = linecon_config::Config::default();
    let who = config.add_identity("lab", "lab");
    config.settings.identity = Some(who);
    config.settings.legacy_algorithms = Some(true);
    let target = Target {
        host: "127.0.0.1".into(),
        port: Some(port),
        ..Default::default()
    };
    let resolved = config.resolve_root();
    let mut settings = resolved.engine_settings_for(&config, &target, "");
    settings.set("PublicKeyFile", key.display().to_string());
    settings.set("TryAgent", 0);
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "lab".into(),
        session_id: None,
        settings,
        policy: resolved.algorithm_policy(),
        log: None,
        log_at_start: false,
        scrollback: 1000,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: true,
        auto_reconnect: false,
        accept_weak: true,
        trust_new_host_keys: false,
        password: None,
    };
    let mut pane = Pane::new(spec, Arc::new(|| {}));

    let mut converted = false;
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(30));
    loop {
        assert!(
            patience.left(),
            "never asked for the password: {:?}",
            pane.status()
        );
        pane.tick_reconnect();
        let pending = pane.shared.pending.lock().unwrap().clone();
        match pending {
            Some(Pending::HostKey(_)) => pane.answer_hostkey(HostKeyVerdict::AcceptOnce),
            Some(Pending::Cert(_)) => panic!("unexpected certificate prompt"),
            Some(Pending::Prompt(p)) if p.fields[0].text == "Passphrase" => {
                assert!(!converted, "asked for the passphrase twice: {p:?}");
                converted = true;
                pane.answer_prompt(&["sesame"]);
            }
            Some(Pending::Prompt(p)) => {
                assert!(p.fields[0].text.contains("password"), "{p:?}");
                break;
            }
            None => {}
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(converted, "the key was never converted");

    // The user has typed no password yet, so the server has seen no attempt at one.
    std::thread::sleep(Duration::from_millis(500));
    let seen = docker(&["logs", &name]).unwrap_or_default();
    let attempts: Vec<&str> = seen
        .lines()
        .filter(|line| line.contains("Failed password"))
        .collect();
    assert!(
        attempts.is_empty(),
        "the server was sent a password nobody typed: {attempts:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A key passphrase typed once opens that key for every later tab until linecon0 quits. A
/// second tab on the same key, OpenSSH or PuTTY format, connects without asking again, and so
/// does the file browser. A kept passphrase that no longer opens the key is asked for once,
/// and the new one is kept.
#[test]
fn a_second_tab_on_the_same_key_does_not_ask_again() {
    use crate::pane::{Pane, PaneSpec, Status};
    use crate::sftp_pane::{Question, SftpPane};
    use linecon_engine::HostKeyVerdict;
    use std::process::Command;
    use std::sync::Arc;
    use std::time::Duration;

    let dir = std::env::temp_dir().join(format!("linecon-key-again-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let openssh = dir.join("id");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "sesame", "-f"])
        .arg(&openssh)
        .status();
    if !made.is_ok_and(|s| s.success()) {
        eprintln!("SKIPPED: no ssh-keygen");
        return;
    }
    let ppk = dir.join("id.ppk");
    linecon_engine::convert_key(openssh.to_str().unwrap(), "sesame", ppk.to_str().unwrap())
        .expect("convert to ppk");
    let authorized = std::fs::read_to_string(dir.join("id.pub")).unwrap();
    share_key_cache();

    let docker = |args: &[&str]| -> Option<String> {
        let out = Command::new("docker").args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let context = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/docker/legacy-sshd"
    );
    let name = format!("linecon-key-again-{}", std::process::id());
    let started = docker(&["build", "-q", "-t", "linecon-legacy-sshd", context]).and_then(|_| {
        docker(&[
            "run",
            "-d",
            "--rm",
            "--name",
            &name,
            "-P",
            "linecon-legacy-sshd",
        ])
    });
    if started.is_none() {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "Docker is required here"
        );
        eprintln!("SKIPPED: no container runtime");
        return;
    }
    struct Stop<'a>(&'a str);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = Command::new("docker").args(["rm", "-f", self.0]).output();
        }
    }
    let _stop = Stop(&name);
    let install = format!(
        "mkdir -p ~lab/.ssh && printf '%s' '{authorized}' > ~lab/.ssh/authorized_keys && chown -R lab ~lab/.ssh && chmod 700 ~lab/.ssh && chmod 600 ~lab/.ssh/authorized_keys"
    );
    docker(&["exec", &name, "sh", "-c", &install]).expect("install the key");
    let port: u16 = docker(&["port", &name, "2201"])
        .and_then(|out| out.lines().next()?.rsplit(':').next()?.trim().parse().ok())
        .expect("the container's port");
    std::thread::sleep(Duration::from_secs(1));

    let mut config = linecon_config::Config::default();
    let who = config.add_identity("lab", "lab");
    config.settings.identity = Some(who);
    config.settings.legacy_algorithms = Some(true);
    let target = Target {
        host: "127.0.0.1".into(),
        port: Some(port),
        ..Default::default()
    };
    let resolved = config.resolve_root();
    // Opens a tab on the key and returns it once live, with how often it asked for the
    // passphrase.
    let settings_for = |key: &std::path::Path| {
        let mut settings = resolved.engine_settings_for(&config, &target, "");
        settings.set("PublicKeyFile", key.display().to_string());
        settings.set("TryAgent", 0);
        settings
    };
    let open = |key: &std::path::Path| -> (Pane, usize) {
        let settings = settings_for(key);
        let spec = PaneSpec {
            cert_store: None,
            key_passphrase: None,
            telnet_login: None,
            name: "lab".into(),
            session_id: None,
            settings,
            policy: resolved.algorithm_policy(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            encoding: linecon_config::Encoding::Utf8,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: true,
            trust_new_host_keys: false,
            password: None,
        };
        let mut pane = Pane::new(spec, Arc::new(|| {}));
        let mut asked = 0;
        let mut patience = crate::test_wait::Patience::new(Duration::from_secs(30));
        while pane.status() != Status::Live {
            assert!(
                patience.left(),
                "{} never went live: {:?}",
                key.display(),
                pane.status()
            );
            assert!(
                !matches!(pane.status(), Status::Closed { .. }),
                "{} closed: {:?}",
                key.display(),
                pane.status()
            );
            pane.tick_reconnect();
            let pending = pane.shared.pending.lock().unwrap().clone();
            match pending {
                Some(Pending::HostKey(_)) => pane.answer_hostkey(HostKeyVerdict::AcceptOnce),
                Some(Pending::Cert(_)) => panic!("unexpected certificate prompt"),
                Some(Pending::Prompt(p)) if p.name.as_deref() == Some("SSH key passphrase") => {
                    asked += 1;
                    assert!(asked < 3, "asked for the passphrase again and again: {p:?}");
                    pane.answer_prompt(&["sesame"]);
                }
                Some(Pending::Prompt(p)) => panic!("{}: unexpected prompt {p:?}", key.display()),
                None => {}
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        (pane, asked)
    };

    // Opens the file browser on the key and returns how often it asked for the passphrase
    // before it listed the home folder.
    let browse = |key: &std::path::Path| -> usize {
        let mut pane = SftpPane::open(settings_for(key), None, None, true, false, Arc::new(|| {}));
        let mut asked = 0;
        let mut patience = crate::test_wait::Patience::new(Duration::from_secs(30));
        loop {
            assert!(
                patience.left(),
                "{}: the file browser never connected",
                key.display()
            );
            let question = pane.state.lock().unwrap().question.clone();
            match question {
                Some(Question::HostKey(_)) => pane.answer_host_key(HostKeyVerdict::AcceptOnce),
                Some(Question::Prompt(p)) if crate::pane::is_key_passphrase_prompt(&p) => {
                    asked += 1;
                    assert!(asked < 3, "the file browser asked again and again: {p:?}");
                    pane.answer_prompt(Some(vec!["sesame".to_string()]));
                }
                Some(Question::Prompt(p)) => {
                    panic!("{}: unexpected prompt {p:?}", key.display())
                }
                None => {}
            }
            let s = pane.state.lock().unwrap();
            if !s.busy && (s.connected || s.error.is_some()) {
                assert_eq!(s.error, None, "{}: the file browser failed", key.display());
                break;
            }
            drop(s);
            std::thread::sleep(Duration::from_millis(20));
        }
        asked
    };

    for key in [&openssh, &ppk] {
        let (first, asked) = open(key);
        assert_eq!(asked, 1, "{}: the first tab asks once", key.display());
        let (_second, asked) = open(key);
        assert_eq!(asked, 0, "{}: the second tab asked again", key.display());
        assert_eq!(
            browse(key),
            0,
            "{}: the file browser asked again",
            key.display()
        );
        drop(first);

        // A kept passphrase that no longer opens the key: asked once, and the new one kept.
        let path = key.display().to_string();
        crate::key_passphrases::remember(&path, crate::key_passphrases::stamp(&path), "not it");
        assert_eq!(browse(key), 1, "{}: a wrong kept passphrase", key.display());
        assert_eq!(
            crate::key_passphrases::recall(&path, crate::key_passphrases::stamp(&path))
                .as_deref()
                .map(String::as_str),
            Some("sesame"),
            "{}: the passphrase typed in the file browser was not kept",
            key.display()
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A login's saved key passphrase opens the key with no prompt, and later tabs on that key
/// need none either. A saved one that no longer opens the key is sent once, then the prompt
/// comes back marked as a failed saved passphrase.
#[test]
fn a_saved_key_passphrase_connects_without_asking() {
    use crate::pane::{Pane, PaneSpec, PasswordLookup, Status};
    use linecon_engine::HostKeyVerdict;
    use std::process::Command;
    use std::sync::Arc;
    use std::time::Duration;
    use zeroize::Zeroizing;

    let dir = std::env::temp_dir().join(format!("linecon-key-saved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // One key for the good saved passphrase and one for the stale one, each in both formats.
    let mut keys = Vec::new();
    let mut authorized = String::new();
    for name in ["good", "stale"] {
        let openssh = dir.join(name);
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "sesame", "-f"])
            .arg(&openssh)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("SKIPPED: no ssh-keygen");
            return;
        }
        let ppk = dir.join(format!("{name}.ppk"));
        linecon_engine::convert_key(openssh.to_str().unwrap(), "sesame", ppk.to_str().unwrap())
            .expect("convert to ppk");
        authorized.push_str(&std::fs::read_to_string(dir.join(format!("{name}.pub"))).unwrap());
        keys.push((openssh, ppk));
    }
    share_key_cache();

    let docker = |args: &[&str]| -> Option<String> {
        let out = Command::new("docker").args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let context = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/docker/legacy-sshd"
    );
    let name = format!("linecon-key-saved-{}", std::process::id());
    let started = docker(&["build", "-q", "-t", "linecon-legacy-sshd", context]).and_then(|_| {
        docker(&[
            "run",
            "-d",
            "--rm",
            "--name",
            &name,
            "-P",
            "linecon-legacy-sshd",
        ])
    });
    if started.is_none() {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "Docker is required here"
        );
        eprintln!("SKIPPED: no container runtime");
        return;
    }
    struct Stop<'a>(&'a str);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = Command::new("docker").args(["rm", "-f", self.0]).output();
        }
    }
    let _stop = Stop(&name);
    let install = format!(
        "mkdir -p ~lab/.ssh && printf '%s' '{authorized}' > ~lab/.ssh/authorized_keys && chown -R lab ~lab/.ssh && chmod 700 ~lab/.ssh && chmod 600 ~lab/.ssh/authorized_keys"
    );
    docker(&["exec", &name, "sh", "-c", &install]).expect("install the keys");
    let port: u16 = docker(&["port", &name, "2201"])
        .and_then(|out| out.lines().next()?.rsplit(':').next()?.trim().parse().ok())
        .expect("the container's port");
    std::thread::sleep(Duration::from_secs(1));

    let mut config = linecon_config::Config::default();
    let who = config.add_identity("lab", "lab");
    config.settings.identity = Some(who);
    config.settings.legacy_algorithms = Some(true);
    let target = Target {
        host: "127.0.0.1".into(),
        port: Some(port),
        ..Default::default()
    };
    let resolved = config.resolve_root();
    let saved = |value: &'static str| -> PasswordLookup {
        Arc::new(move || Some(Zeroizing::new(value.to_string())))
    };
    // Opens a tab on the key and returns it once live, with how often it asked for the
    // passphrase and whether the prompt said the saved one failed.
    let open = |key: &std::path::Path, lookup: Option<PasswordLookup>| -> (Pane, usize, bool) {
        let mut settings = resolved.engine_settings_for(&config, &target, "");
        settings.set("PublicKeyFile", key.display().to_string());
        settings.set("TryAgent", 0);
        let spec = PaneSpec {
            cert_store: None,
            telnet_login: None,
            key_passphrase: lookup,
            name: "lab".into(),
            session_id: None,
            settings,
            policy: resolved.algorithm_policy(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            encoding: linecon_config::Encoding::Utf8,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: true,
            trust_new_host_keys: false,
            password: None,
        };
        let mut pane = Pane::new(spec, Arc::new(|| {}));
        let mut asked = 0;
        let mut failed_note = false;
        let mut patience = crate::test_wait::Patience::new(Duration::from_secs(30));
        while pane.status() != Status::Live {
            assert!(
                patience.left(),
                "{} never went live: {:?}",
                key.display(),
                pane.status()
            );
            assert!(
                !matches!(pane.status(), Status::Closed { .. }),
                "{} closed: {:?}",
                key.display(),
                pane.status()
            );
            pane.tick_reconnect();
            let pending = pane.shared.pending.lock().unwrap().clone();
            match pending {
                Some(Pending::HostKey(_)) => pane.answer_hostkey(HostKeyVerdict::AcceptOnce),
                Some(Pending::Cert(_)) => panic!("unexpected certificate prompt"),
                Some(Pending::Prompt(p)) if crate::pane::is_key_passphrase_prompt(&p) => {
                    asked += 1;
                    assert!(asked < 3, "asked for the passphrase again and again: {p:?}");
                    failed_note |= pane.saved_key_failed();
                    pane.answer_prompt(&["sesame"]);
                }
                Some(Pending::Prompt(p)) => panic!("{}: unexpected prompt {p:?}", key.display()),
                None => {}
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        (pane, asked, failed_note)
    };

    let (good, stale) = (&keys[0], &keys[1]);
    for key in [&good.0, &good.1] {
        let (first, asked, _) = open(key, Some(saved("sesame")));
        assert_eq!(
            asked,
            0,
            "{}: the saved passphrase was not used",
            key.display()
        );
        let (_second, asked, _) = open(key, None);
        assert_eq!(asked, 0, "{}: a later tab asked again", key.display());
        drop(first);
    }
    for key in [&stale.0, &stale.1] {
        let (_pane, asked, failed_note) = open(key, Some(saved("wrong")));
        assert_eq!(asked, 1, "{}: the stale saved passphrase", key.display());
        assert!(
            failed_note,
            "{}: the prompt did not say the saved one failed",
            key.display()
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pressing on the first letter of a word and dragging across it selects the whole word: the
/// selection starts at the press, not where egui decides the press has become a drag.
#[test]
fn a_drag_selects_from_the_press_point() {
    use crate::pane::{Pane, PaneSpec};
    use crate::terminal_view::{cell_size, PADDING};
    use alacritty_terminal::index::Point;
    use std::sync::Arc;
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "s".into(),
        session_id: None,
        settings: linecon_engine::settings::Settings::raw("demo", 1),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 100,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: false,
        auto_reconnect: false,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = Arc::new(Pane::offline(spec, Arc::new(|| {})));
    pane.shared.core.lock().unwrap().feed(b"beta gamma\r\n");
    let theme = crate::themes::builtin().remove(0);
    let cell = std::cell::Cell::new(egui::Vec2::ZERO);
    let rect = std::cell::Cell::new(egui::Rect::NOTHING);
    let mut anchor: Option<Point> = None;
    let shown = pane.clone();
    let pane_id = egui::Id::unique("pane");
    let fonts = std::cell::Cell::new(false);
    let mut h = Harness::new_ui(|ui| {
        // The terminal draws with the app's own fonts, which take effect from the next frame.
        if !fonts.replace(true) {
            crate::style::install_fonts(ui.ctx(), None);
            return;
        }
        let area = ui.max_rect();
        let font = egui::FontId::monospace(14.0);
        cell.set(cell_size(ui, &font));
        rect.set(area);
        crate::terminal_view::show(
            ui,
            area,
            pane_id,
            &shown,
            &theme,
            14.0,
            None,
            Default::default(),
            true,
            &Default::default(),
            &mut anchor,
        );
    });
    h.run_steps(3);
    let (cell, rect) = (cell.get(), rect.get());
    // One pixel inside the first letter, then across "beta" and into the space after it.
    let y = rect.top() + PADDING + cell.y / 2.0;
    let from = egui::pos2(rect.left() + PADDING + 1.0, y);
    let to = egui::pos2(rect.left() + PADDING + cell.x * 4.4, y);
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run_steps(2);
    h.drop_at(to);
    h.run_steps(2);
    let text = pane.shared.core.lock().unwrap().term.selection_to_string();
    assert_eq!(text.as_deref(), Some("beta"));
}

/// Holding the button with the pointer above the pane scrolls the history and keeps
/// extending the selection, so more than one screen can be selected by dragging.
#[test]
fn dragging_a_selection_above_the_pane_scrolls_and_extends_it() {
    use crate::pane::{Pane, PaneSpec};
    use crate::terminal_view::{cell_size, PADDING};
    use alacritty_terminal::index::Point;
    use std::sync::Arc;
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "s".into(),
        session_id: None,
        settings: linecon_engine::settings::Settings::raw("demo", 1),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 1000,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: false,
        auto_reconnect: false,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = Arc::new(Pane::offline(spec, Arc::new(|| {})));
    for n in 0..300 {
        pane.shared
            .core
            .lock()
            .unwrap()
            .feed(format!("line{n:03}\r\n").as_bytes());
    }
    let theme = crate::themes::builtin().remove(0);
    let cell = std::cell::Cell::new(egui::Vec2::ZERO);
    let rect = std::cell::Cell::new(egui::Rect::NOTHING);
    let mut anchor: Option<Point> = None;
    let shown = pane.clone();
    let pane_id = egui::Id::unique("pane");
    let fonts = std::cell::Cell::new(false);
    let mut h = Harness::new_ui(|ui| {
        if !fonts.replace(true) {
            crate::style::install_fonts(ui.ctx(), None);
            return;
        }
        // Leave room above the pane to drag into.
        let area = ui.max_rect().with_min_y(ui.max_rect().top() + 120.0);
        let font = egui::FontId::monospace(14.0);
        cell.set(cell_size(ui, &font));
        rect.set(area);
        crate::terminal_view::show(
            ui,
            area,
            pane_id,
            &shown,
            &theme,
            14.0,
            None,
            Default::default(),
            true,
            &Default::default(),
            &mut anchor,
        );
    });
    h.run_steps(3);
    let (cell, rect) = (cell.get(), rect.get());
    let x = rect.left() + PADDING + 1.0;
    let from = egui::pos2(x, rect.top() + PADDING + cell.y * 20.5);
    let above = egui::pos2(x, rect.top() - 60.0);
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    h.hover_at(above);
    // Time passes with the pointer held still outside the pane.
    for _ in 0..30 {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.drop_at(above);
    h.run_steps(2);
    let text = pane
        .shared
        .core
        .lock()
        .unwrap()
        .term
        .selection_to_string()
        .unwrap_or_default();
    // The screen shows about 24 lines, so the first line on it is near line276.
    assert!(
        text.lines().count() > 40,
        "the selection stopped at the top row: {} lines",
        text.lines().count()
    );
}

/// With the view scrolled back, holding the button below the pane moves it toward the live
/// end and the selection reaches the rows that come into view.
#[test]
fn dragging_a_selection_below_the_pane_scrolls_toward_the_live_end() {
    use crate::pane::{Pane, PaneSpec};
    use crate::terminal_view::{cell_size, PADDING};
    use alacritty_terminal::index::Point;
    use std::sync::Arc;
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "s".into(),
        session_id: None,
        settings: linecon_engine::settings::Settings::raw("demo", 1),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 1000,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: false,
        auto_reconnect: false,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = Arc::new(Pane::offline(spec, Arc::new(|| {})));
    for n in 0..300 {
        pane.shared
            .core
            .lock()
            .unwrap()
            .feed(format!("line{n:03}\r\n").as_bytes());
    }
    let theme = crate::themes::builtin().remove(0);
    let cell = std::cell::Cell::new(egui::Vec2::ZERO);
    let rect = std::cell::Cell::new(egui::Rect::NOTHING);
    let mut anchor: Option<Point> = None;
    let shown = pane.clone();
    let pane_id = egui::Id::unique("pane");
    let fonts = std::cell::Cell::new(false);
    let mut h = Harness::new_ui(|ui| {
        if !fonts.replace(true) {
            crate::style::install_fonts(ui.ctx(), None);
            return;
        }
        // Leave room below the pane to drag into.
        let area = ui.max_rect().with_max_y(ui.max_rect().bottom() - 120.0);
        let font = egui::FontId::monospace(14.0);
        cell.set(cell_size(ui, &font));
        rect.set(area);
        crate::terminal_view::show(
            ui,
            area,
            pane_id,
            &shown,
            &theme,
            14.0,
            None,
            Default::default(),
            true,
            &Default::default(),
            &mut anchor,
        );
    });
    h.run_steps(3);
    pane.shared
        .core
        .lock()
        .unwrap()
        .scroll(alacritty_terminal::grid::Scroll::Delta(100));
    h.run_steps(2);
    let (cell, rect) = (cell.get(), rect.get());
    let x = rect.left() + PADDING + 1.0;
    let from = egui::pos2(x, rect.top() + PADDING + cell.y * 2.5);
    let above = egui::pos2(x, rect.bottom() + 60.0);
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    h.hover_at(above);
    // Time passes with the pointer held still outside the pane.
    for _ in 0..30 {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.drop_at(above);
    h.run_steps(2);
    let (text, offset) = {
        let core = pane.shared.core.lock().unwrap();
        (
            core.term.selection_to_string().unwrap_or_default(),
            core.term.grid().display_offset(),
        )
    };
    assert!(
        offset < 100,
        "the view did not move toward the live end: {offset}"
    );
    // Pressing on the third row and stopping at the bottom row would select 22 lines.
    assert!(
        text.lines().count() > 40,
        "the selection stopped at the bottom row: {} lines",
        text.lines().count()
    );
}

/// A device that accepts the connection and then says nothing, so the session
/// stays connecting for as long as the test runs. (Nothing listening would
/// refuse at once, and a session that has already closed by its first frame
/// rightly does not take the keyboard: the test would then pass or fail with
/// the machine's speed.)
fn silent_device() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept() {
            held.push(stream);
        }
    });
    port
}

fn open_focus_app() -> (App, Id, &'static str) {
    let mut app = App::new(location());
    let mut t = target("127.0.0.1");
    t.port = Some(silent_device());
    let id = app.config.add_session(None, "focus-sw1", t).unwrap();
    (app, id, "focus-sw1")
}

/// The other half of the rule: a session that has already failed by the time
/// it is first drawn leaves the keyboard where it was.
#[test]
fn a_session_that_failed_at_once_leaves_the_keyboard_in_the_sidebar() {
    failed_at_once_leaves_the_keyboard_in_the_sidebar(
        std::time::Duration::from_secs(10),
        std::time::Duration::ZERO,
    );
}

/// The same, with the engine thread held for a while first, as it is when other sessions
/// in the process are loading keys (#607). The refusal is late, not lost.
#[test]
fn a_session_that_failed_at_once_waits_out_a_busy_engine() {
    failed_at_once_leaves_the_keyboard_in_the_sidebar(
        std::time::Duration::from_secs(1),
        std::time::Duration::from_secs(3),
    );
}

fn failed_at_once_leaves_the_keyboard_in_the_sidebar(
    patience: std::time::Duration,
    engine_held: std::time::Duration,
) {
    let free = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut app = App::new(location());
    let mut t = target("127.0.0.1");
    t.port = Some(free);
    let id = app.config.add_session(None, "focus-sw1", t).unwrap();
    let mut h = harness(app);
    h.run();
    h.get_by_label("focus-sw1").click();
    h.run();
    if !engine_held.is_zero() {
        // The engine runs what is queued for it in order, all of it, before it looks at
        // sockets again. Hold it briefly so that the open, then a long hold, queue up
        // behind; the refusal then waits out the long hold, after the open has returned.
        let ms = std::time::Duration::from_millis;
        std::thread::spawn(move || linecon_engine::stall_for_test(ms(1000)));
        std::thread::sleep(ms(100));
        std::thread::spawn(move || {
            std::thread::sleep(ms(300));
            linecon_engine::stall_for_test(engine_held);
        });
    }
    h.state_mut().open_saved_for_test(id);
    // Let the refusal land before the first frame that draws the new pane. The engine runs
    // every session in the process on one thread, so this waits out a busy one.
    crate::test_wait::wait_for(patience, &|| "never closed".to_string(), &|| {
        h.state().focused_pane_closed_for_test()
    });
    h.run_steps(4);
    assert!(!h.state().keyboard_on_terminal_for_test(&h.ctx));
}

#[test]
fn enter_on_a_sidebar_row_puts_the_keyboard_in_the_new_terminal() {
    let (app, _, name) = open_focus_app();
    let mut h = harness(app);
    h.run();
    h.get_by_label(name).click();
    h.run();
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(h.state().tab_count_for_test(), 1);
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

// Double click, the context menu and the session editor all end in the same call.
#[test]
fn opening_from_the_menu_with_a_row_focused_puts_the_keyboard_in_the_new_terminal() {
    let (app, id, name) = open_focus_app();
    let mut h = harness(app);
    h.run();
    h.get_by_label(name).click();
    h.run();
    h.state_mut().open_saved_for_test(id);
    h.run_steps(4);
    assert_eq!(h.state().tab_count_for_test(), 1);
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

#[test]
fn selecting_a_sidebar_row_keeps_the_keyboard_in_the_sidebar() {
    let (app, _, name) = open_focus_app();
    let mut h = harness(app);
    h.run();
    h.get_by_label(name).click();
    h.run_steps(4);
    assert_eq!(h.state().tab_count_for_test(), 0);
    assert!(!h.state().keyboard_on_terminal_for_test(&h.ctx));
}

// A tab closed before its prompt is answered must not leave a claim that takes the keyboard
// from wherever the user is later.
#[test]
fn closing_a_tab_before_it_gets_the_keyboard_leaves_no_claim() {
    let (app, id, name) = open_focus_app();
    let mut h = harness(app);
    h.run();
    h.state_mut().open_saved_for_test(id);
    h.state_mut().close_tab_for_test(0);
    h.run();
    assert_eq!(h.state().tab_count_for_test(), 0);
    h.get_by_label(name).click();
    h.run();
    h.state_mut().add_demo_tab("demo", None, b"hi");
    h.run_steps(4);
    // The sidebar row still holds the keyboard: nothing claimed it for the new terminal.
    assert!(h.ctx.memory(|m| m.focused()).is_some());
    assert!(!h.state().keyboard_on_terminal_for_test(&h.ctx));
}

// A prompt that clears by itself must not take the keyboard from a field the user moved to.
#[test]
fn a_prompt_that_clears_does_not_take_the_keyboard_from_the_quick_connect_box() {
    let (app, id, _) = open_focus_app();
    let mut h = harness(app);
    h.run();
    h.state_mut().open_saved_for_test(id);
    h.state_mut()
        .demo_pending(Pending::HostKey(host_key_prompt(Vec::new(), false)));
    h.run_steps(3);
    h.get_by_label("Quick connect").click();
    h.run_steps(2);
    h.state_mut().clear_pending_for_test();
    h.run_steps(4);
    assert!(
        has_keyboard(&h, "Quick connect"),
        "the box lost the keyboard when the prompt cleared"
    );
}

#[test]
fn splitting_a_pane_puts_the_keyboard_in_the_new_pane() {
    let (app, _, name) = open_focus_app();
    let mut h = harness(app);
    h.run();
    // A session that stays up: the split copies it, and a copy that ended at
    // once would (rightly) not take the keyboard.
    let port = silent_device();
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    h.run_steps(3);
    h.get_by_label("Quick connect").click();
    h.run_steps(2);
    h.state_mut().split_focused_for_test();
    h.run_steps(4);
    let _ = name;
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

/// A pane dropped into a split can be moved out again, still connected, in a tab of its own (#488).
#[test]
fn move_pane_to_new_tab_takes_the_split_pane_out_and_is_off_with_one_pane() {
    let (app, _, _) = open_focus_app();
    let mut h = harness(app);
    h.run();
    let port = silent_device();
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    h.run_steps(3);
    h.get_by_label("Quick connect").click();
    h.run_steps(2);
    let ctx = h.ctx.clone();
    assert!(!h
        .state()
        .menu_enabled_for_test(&crate::app::Command::MovePaneToNewTab));
    h.state_mut().split_focused_for_test();
    h.run_steps(4);
    assert!(h
        .state()
        .menu_enabled_for_test(&crate::app::Command::MovePaneToNewTab));
    let panes = h.state().pane_count();
    let tabs = h.state().window_tabs_for_test()[0].len();
    h.state_mut()
        .choose_native_menu_for_test(&ctx, 0, crate::app::Command::MovePaneToNewTab);
    h.run_steps(4);
    assert_eq!(h.state().pane_count(), panes, "the session stayed open");
    assert_eq!(h.state().window_tabs_for_test()[0].len(), tabs + 1);
    assert!(!h
        .state()
        .menu_enabled_for_test(&crate::app::Command::MovePaneToNewTab));
}

// A fast double click can put both presses in one frame: the press that opens the session
// must not cancel the claim it makes.
#[test]
fn a_fast_double_click_on_a_row_puts_the_keyboard_in_the_new_terminal() {
    let (app, _, name) = open_focus_app();
    let mut h = harness(app);
    h.run();
    let pos = h.get_by_label(name).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.step();
    for _ in 0..2 {
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.step();
    }
    h.run_steps(4);
    assert_eq!(h.state().tab_count_for_test(), 1);
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

/// A login used by sessions, with a saved password, and the settings open on its entry.
fn app_with_used_login() -> (App, Id) {
    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    let ops = app.config.add_identity("ops", "netops");
    app.config.identity_mut(ops).unwrap().has_password = true;
    let folder = app.config.add_folder(None, "site").unwrap();
    app.config.overrides_mut(folder).unwrap().identity = Some(ops);
    for name in ["sw1", "sw2"] {
        let s = app
            .config
            .add_session(Some(folder), name, target("10.0.0.1"))
            .unwrap();
        app.config.overrides_mut(s).unwrap().identity = Some(ops);
    }
    app.inspect_root_for_test();
    (app, ops)
}

#[test]
fn deleting_a_used_login_asks_and_names_what_is_affected() {
    let (app, ops) = app_with_used_login();
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Logins");
    h.get_by_label_contains("ops \u{b7} ").click();
    h.run_steps(3);
    h.get_by_label("Delete login").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Delete login").click();
    h.run_steps(3);
    h.get_by_label_contains("2 sessions and 1 folder use it");
    assert!(
        h.state().config.identity(ops).is_some(),
        "nothing is removed before the answer"
    );
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().config.identity(ops).is_some());
    h.get_by_label("Delete login").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Delete login").click();
    h.run_steps(3);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    assert!(h.state().config.identity(ops).is_none());
}

#[test]
fn a_login_nothing_uses_is_deleted_without_asking() {
    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    let spare = app.config.add_identity("spare", "x");
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Logins");
    h.get_by_label_contains("spare \u{b7} ").click();
    h.run_steps(3);
    h.get_by_label("Delete login").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Delete login").click();
    h.run_steps(3);
    assert!(h.state().config.identity(spare).is_none());
}

/// The settings can be closed while the log folder chooser is still open. The folder picked
/// after that is kept.
#[test]
fn a_log_folder_picked_after_the_settings_close_is_kept() {
    let mut app = App::new(location());
    let chooser = app.open_log_folder_chooser_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    chooser.send("picked-logs".into()).unwrap();
    h.run_steps(3);
    assert_eq!(
        h.state().config.settings.log_dir.as_deref(),
        Some("picked-logs")
    );
}

/// The Logging section has a Browse button for the log folder and an Open button for the
/// folder in use.
#[test]
fn log_folder_has_browse_and_open_buttons() {
    let mut app = App::new(location());
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Logging").click();
    h.run_steps(3);
    h.get_by_label("Browse...").click();
    h.run_steps(3);
    assert!(h.state().folder_pick_asked_for_test());
    h.get_by_label("Open").click();
    h.run_steps(3);
    let folder = h
        .state()
        .revealed_for_test()
        .expect("Open shows the folder");
    assert!(folder.ends_with("logs"), "{folder:?}");
    assert!(
        folder.is_dir(),
        "the folder is made so there is something to open"
    );
}

/// A folder chosen in the chooser lands in the field.
#[test]
fn a_chosen_log_folder_is_kept() {
    let mut app = App::new(location());
    app.set_root_log_dir_for_test("/somewhere/logs");
    assert_eq!(
        app.root_log_dir_for_test().as_deref(),
        Some("/somewhere/logs")
    );
}

/// A log folder that is a file, or that cannot be written, is reported under the field.
#[test]
fn a_log_folder_that_is_a_file_is_reported() {
    let dir = std::env::temp_dir().join(format!("linecon-logdir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("plain.txt");
    std::fs::write(&file, b"x").unwrap();
    let problem = crate::app::log_folder_problem_for_test(&file).expect("a file is no folder");
    assert!(problem.contains("not a folder"), "{problem}");
    assert!(crate::app::log_folder_problem_for_test(&dir.join("new/deeper")).is_none());
    assert!(crate::app::log_folder_problem_for_test(&dir).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder the user cannot write to is reported, whatever its read-only flag says: the check
/// writes and removes a probe file (mode 577 has write bits set, yet the owner cannot write). A new folder under it cannot be made either.
#[cfg(unix)]
#[test]
fn a_log_folder_without_write_permission_is_reported() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("linecon-logdir-perm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o577)).unwrap();
    let here = crate::app::log_folder_problem_for_test(&dir);
    let below = crate::app::log_folder_problem_for_test(&dir.join("new/deeper"));
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(here.expect("not writable").contains("cannot be written to"));
    assert!(below
        .expect("not writable")
        .contains("cannot be written to"));
}

/// Open reveals a folder only. If the typed path names a file, it is not handed to the
/// system's default handler.
#[test]
fn the_open_button_never_opens_a_file() {
    let dir = std::env::temp_dir().join(format!("linecon-open-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("plain.txt");
    std::fs::write(&file, b"x").unwrap();
    let mut app = App::new(location());
    app.inspect_root_for_test();
    app.set_root_log_dir_for_test(file.to_str().unwrap());
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Logging").click();
    h.run_steps(3);
    h.get_by_label("Open").click();
    h.run_steps(3);
    let revealed = h.state().revealed_for_test();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(revealed, None, "a file must not be opened");
}

/// The folder check touches the disk, so it runs off the UI thread and once per path.
#[test]
fn the_log_folder_check_runs_in_the_background_once_per_path() {
    use std::sync::{atomic::AtomicUsize, atomic::Ordering, Arc};
    let ctx = egui::Context::default();
    let runs = Arc::new(AtomicUsize::new(0));
    let ask = |path: &str| {
        for _ in 0..500 {
            if let Some(answer) = crate::app::cached_log_folder_problem_for_test(&ctx, path, &runs)
            {
                if answer.ends_with(path) {
                    return answer;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no answer for {path}");
    };
    // The first frame has no answer yet: the window did not wait.
    assert!(crate::app::cached_log_folder_problem_for_test(&ctx, "/a/b", &runs).is_none());
    ask("/a/b");
    for _ in 0..5 {
        crate::app::cached_log_folder_problem_for_test(&ctx, "/a/b", &runs);
    }
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    ask("/a/c");
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

/// Saved passwords in the encrypted file can be given a new passphrase. The OS stores
/// have none, so the command is not offered there.
#[test]
fn change_passphrase_is_offered_only_for_the_encrypted_file() {
    let mut app = App::new(location());
    assert!(
        app.vault_uses_file(),
        "portable mode keeps passwords in the file"
    );
    app.open_palette("passphrase");
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Change passphrase…");

    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    app.open_palette("passphrase");
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h.query_by_label("Change passphrase…").is_none());
}

#[test]
fn with_no_passphrase_yet_there_is_nothing_to_change() {
    let mut h = harness(App::new(location()));
    h.run_steps(2);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ChangePassphrase);
    h.run_steps(2);
    assert!(!h.state().change_passphrase_open_for_test());
    assert!(h
        .state()
        .info_for_test()
        .is_some_and(|i| i.contains("no passphrase yet")));
}

#[test]
fn changing_the_passphrase_keeps_saved_passwords() {
    let place = location();
    let file = place.secrets_file();
    std::fs::create_dir_all(&place.dir).unwrap();
    let mut made = linecon_config::secrets::EncryptedFile::open(&file, "old").expect("create");
    use linecon_config::secrets::SecretStore;
    made.set("probe", "value").unwrap();
    drop(made);

    let mut h = harness(App::new(place));
    h.run_steps(2);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ChangePassphrase);
    h.run_steps(2);
    let fill = |h: &mut Harness<'static, App>, texts: [&str; 3]| {
        for (label, text) in [
            "Current passphrase",
            "New passphrase",
            "New passphrase again",
        ]
        .into_iter()
        .zip(texts)
        {
            let field = h.get_by_role_and_label(egui::accesskit::Role::PasswordInput, label);
            field.click();
            h.run_steps(1);
            let field = h.get_by_role_and_label(egui::accesskit::Role::PasswordInput, label);
            field.type_text(text);
            h.run_steps(1);
        }
    };

    // The two new ones must match, and nothing is written until they do.
    let before = std::fs::read(&file).unwrap();
    fill(&mut h, ["old", "new", "typo"]);
    h.get_by_label("Change").click();
    h.run_steps(2);
    assert_eq!(
        h.state().change_passphrase_error_for_test().as_deref(),
        Some("The new passphrases do not match.")
    );
    assert_eq!(std::fs::read(&file).unwrap(), before);
    h.get_by_role_and_label(egui::accesskit::Role::PasswordInput, "New passphrase again")
        .click();
    h.run_steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::PasswordInput, "New passphrase again")
        .type_text("new");
    h.run_steps(1);
    h.get_by_label("Change").click();
    h.step();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.state().change_passphrase_open_for_test() {
        assert!(std::time::Instant::now() < deadline, "never finished");
        assert!(
            h.state().change_passphrase_error_for_test().is_none(),
            "{:?}",
            h.state().change_passphrase_error_for_test()
        );
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(h
        .state()
        .info_for_test()
        .is_some_and(|i| i.contains("was changed")));
    assert!(
        !h.state().vault_locked_for_test(),
        "left open with the new one"
    );

    let opened = linecon_config::secrets::EncryptedFile::open(&file, "new").expect("new opens");
    assert_eq!(opened.get("probe").unwrap().unwrap().as_str(), "value");
    assert!(matches!(
        linecon_config::secrets::EncryptedFile::open(&file, "old"),
        Err(linecon_config::secrets::SecretError::BadPassphrase)
    ));
}

fn import_twice_file(name: &str, hosts: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("linecon-twice-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config");
    std::fs::write(&file, hosts).unwrap();
    file
}

fn import_folders(app: &App) -> Vec<String> {
    app.config
        .nodes
        .iter()
        .map(|n| n.name().to_string())
        .filter(|n| n.starts_with("Imported from"))
        .collect()
}

/// Importing a file again asks first, and Skip existing adds only what is new.
#[test]
fn importing_a_file_again_asks_and_can_skip_what_is_here() {
    let file = import_twice_file(
        "skip",
        "Host sw7\n  HostName 10.7.7.7\nHost sw8\n  HostName 10.7.7.8\n",
    );
    let mut app = App::new(location());
    app.import_for_test(&file);
    std::fs::write(
        &file,
        "Host sw7\n  HostName 10.7.7.7\nHost sw8\n  HostName 10.7.7.8\nHost sw9\n  HostName 10.7.7.9\n",
    )
    .unwrap();
    app.import_for_test(&file);
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h
        .query_by_label("sw7 and sw8 are already here. Import them again?")
        .is_some());
    assert!(h.query_by_label("Skip existing").is_some());
    assert!(h.query_by_label("Import as copies").is_some());
    assert!(h.query_by_label("Cancel").is_some());
    assert_eq!(import_folders(h.state()).len(), 1, "added before asking");
    h.get_by_label("Skip existing").click();
    h.run_steps(3);
    assert_eq!(import_folders(h.state()).len(), 2);
    assert_eq!(
        h.state().info_for_test(),
        Some("Imported 1 session from SSH config, 2 already here")
    );
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

/// Cancel adds nothing, and copies go in a folder with a different name.
#[test]
fn importing_a_file_again_can_cancel_or_make_copies() {
    let file = import_twice_file("copies", "Host sw7\n  HostName 10.7.7.7\n");
    let mut app = App::new(location());
    app.import_for_test(&file);
    app.import_for_test(&file);
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h
        .query_by_label("sw7 is already here. Import it again?")
        .is_some());
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(import_folders(h.state()).len(), 1);
    h.state_mut().import_for_test(&file);
    h.run_steps(3);
    h.get_by_label("Import as copies").click();
    h.run_steps(3);
    assert_eq!(
        import_folders(h.state()),
        ["Imported from SSH config", "Imported from SSH config 2"]
    );
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

/// Right-click on empty sidebar space, below the last row.
fn right_click_empty_sidebar(h: &mut Harness<'static, App>) {
    // Well above the strip along the bottom that a notice takes.
    let at = egui::pos2(100.0, 640.0);
    h.hover_at(at);
    h.run();
    secondary_click_at(h, at, egui::Modifiers::NONE);
    h.run_steps(2);
}

/// The highlighted row is the one the menu belongs to: a right-click selects it, and drops
/// the marks unless the row is one of the marked.
#[test]
fn right_click_selects_the_row_and_keeps_a_marked_group() {
    let s = sample();
    let sw1 = s.core_sw;
    let sw2 = session_named(&s.app, "core-sw2").unwrap();
    let rtr = session_named(&s.app, "edge-rtr1").unwrap();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("core-sw1").click();
    h.run_steps(2);
    h.get_by_label("edge-rtr1").click_secondary();
    h.run_steps(3);
    assert_eq!(h.state().selected_for_test(), Some(rtr));
    assert!(h.state().marked_for_test().is_empty());

    // Two marked: a right-click on one of them leaves the group.
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    h.get_by_label("core-sw1").click();
    h.run_steps(2);
    h.get_by_label("core-sw2")
        .click_modifiers(egui::Modifiers::COMMAND);
    h.run_steps(2);
    h.get_by_label("core-sw1").click_secondary();
    h.run_steps(3);
    let mut marked = h.state().marked_for_test();
    marked.sort_by_key(|id| format!("{id:?}"));
    assert_eq!(marked.len(), 2, "the group stays marked");
    assert!(marked.contains(&sw1) && marked.contains(&sw2));

    // And on a row outside the group, the group gives way to that row.
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    h.get_by_label("edge-rtr1").click_secondary();
    h.run_steps(3);
    assert_eq!(h.state().selected_for_test(), Some(rtr));
    assert!(h.state().marked_for_test().is_empty());
}

/// With several rows marked the menu says how many each item takes, and leaves out what
/// only fits one row.
#[test]
fn the_menu_for_marked_rows_says_how_many_and_connects_them_all() {
    let s = sample();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("core-sw1").click();
    h.run_steps(2);
    h.get_by_label("core-sw2")
        .click_modifiers(egui::Modifiers::COMMAND);
    h.run_steps(2);
    h.get_by_label("core-sw2").click_secondary();
    h.run_steps(3);
    h.get_by_label("Copy 2");
    h.get_by_label("Duplicate 2");
    h.get_by_label("Delete 2…");
    assert!(h.query_by_label("Settings").is_none());
    assert!(h.query_by_label("Rename").is_none());
    h.get_by_label("Connect 2 sessions").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count_for_test(), 2, "one tab for each");
}

/// A single row keeps its short menu.
#[test]
fn the_menu_for_one_row_has_no_counts() {
    let s = sample();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("core-sw1").click_secondary();
    h.run_steps(3);
    h.get_by_label("Connect");
    h.get_by_label("Session Settings");
    h.get_by_label("Copy session");
    h.get_by_label("Delete Del");
}

/// The right-click menu names what each item does, and shows the keys that do it.
#[test]
fn the_sidebar_menu_names_its_items_and_shows_their_keys() {
    let s = sample();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("core-sw1").click_secondary();
    h.run_steps(3);
    for label in [
        "Session Settings",
        "Copy session",
        "Paste session",
        "Rename F2",
        "Delete Del",
    ] {
        h.get_by_label_contains(label);
    }
    assert!(h.query_by_label("Settings").is_none());
    assert!(h.query_by_label("Copy").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("Datacenter").click_secondary();
    h.run_steps(3);
    for label in [
        "Folder Settings",
        "Copy folder",
        "Paste here",
        "Export this folder…",
        "Export this folder with logins…",
    ] {
        h.get_by_label_contains(label);
    }
}

/// Empty sidebar space has a menu for the top level.
#[test]
fn right_click_on_empty_sidebar_space_has_a_top_level_menu() {
    use egui_kittest::kittest::NodeT;
    let mut s = sample();
    s.app.selected_node_for_test(s.core_sw);
    let mut h = harness(s.app);
    h.run_steps(3);
    let top = |h: &Harness<'static, App>| h.state().config_for_test().nodes.len();
    let before = top(&h);
    right_click_empty_sidebar(&mut h);
    h.get_by_label("New session");
    h.get_by_label("Import SSH config…");
    assert!(
        h.get_by_label("Paste").accesskit_node().is_disabled(),
        "nothing copied yet"
    );
    h.get_by_label("New folder").click();
    h.run_steps(3);
    assert_eq!(top(&h), before + 1, "a folder at the top level");

    // Paste puts a copy at the top level, even with a folder row selected.
    h.get_by_label("core-sw1").click_secondary();
    h.run_steps(2);
    h.get_by_label("Copy session").click();
    h.run_steps(2);
    let before = top(&h);
    right_click_empty_sidebar(&mut h);
    h.get_by_label("Paste").click();
    h.run_steps(3);
    assert_eq!(top(&h), before + 1, "the copy is at the top level");
}

/// Something else asking for frames while the button is down, a save finishing in the
/// background say, must not turn the right-click into a long press that opens no menu.
#[test]
fn a_right_click_on_empty_sidebar_space_opens_the_menu_while_other_frames_come_in() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    let s = sample();
    let extra = Arc::new(AtomicU32::new(2));
    let asks = extra.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 720.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(
            move |ui, app: &mut App| {
                app.show(ui);
                let left = asks.load(Ordering::SeqCst);
                if ui.input(|i| i.pointer.secondary_down()) && left > 0 {
                    asks.store(left - 1, Ordering::SeqCst);
                    ui.ctx().request_repaint();
                }
            },
            s.app,
        );
    h.run_steps(3);
    right_click_empty_sidebar(&mut h);
    assert!(
        extra.load(Ordering::SeqCst) < 2,
        "a frame was asked for while the button was down"
    );
    h.get_by_label("New session");
    h.get_by_label("New folder");
}

/// Deleting a folder says how much goes with it.
#[test]
fn deleting_a_folder_says_how_many_sessions_go() {
    let s = sample();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Datacenter").click_secondary();
    h.run_steps(2);
    h.get_by_label("Delete Del").click();
    h.run_steps(3);
    h.get_by_label("Delete Datacenter and the 3 sessions in 2 folders?");
    h.get_by_label("Keep").click();
    h.run_steps(3);

    h.get_by_label("Edge").click_secondary();
    h.run_steps(2);
    h.get_by_label("Delete Del").click();
    h.run_steps(3);
    h.get_by_label("Delete Edge and the 1 session in it?");
    h.get_by_label("Keep").click();
    h.run_steps(3);

    // Several rows with a folder among them: one total.
    h.get_by_label("Branch office").click();
    h.run_steps(2);
    h.get_by_label("Datacenter")
        .click_modifiers(egui::Modifiers::COMMAND);
    h.run_steps(2);
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    h.get_by_label("Delete these 2 items and the 5 sessions in them?");
}

/// An empty folder is asked about by name only.
#[test]
fn deleting_an_empty_folder_has_no_count() {
    let mut s = sample();
    s.app.config.add_folder(None, "Empty").unwrap();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Empty").click_secondary();
    h.run_steps(2);
    h.get_by_label("Delete Del").click();
    h.run_steps(3);
    h.get_by_label("Delete Empty?");
}

/// Sessions open in tabs are mentioned, and the tabs stay.
#[test]
fn deleting_a_folder_says_when_its_sessions_are_open() {
    let mut s = sample();
    s.app.open_saved_for_test(s.core_sw);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Datacenter").click_secondary();
    h.run_steps(2);
    h.get_by_label("Delete Del").click();
    h.run_steps(3);
    h.get_by_label("1 of them is open. Their tabs stay open.");
    h.get_by_label("Delete").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count_for_test(), 1, "the tab stays");
}

/// A folder's menu connects the sessions directly in it, and leaves the keyboard on the first.
#[test]
fn a_folder_menu_connects_all_its_sessions() {
    use egui_kittest::kittest::NodeT;
    let s = sample();
    let mut h = harness(s.app);
    h.run_steps(3);
    // Datacenter has only folders in it.
    h.get_by_label("Datacenter").click_secondary();
    h.run_steps(2);
    assert!(
        h.get_by_label("Connect all").accesskit_node().is_disabled(),
        "no sessions directly in it"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(2);

    h.get_by_label("Branch office").click_secondary();
    h.run_steps(2);
    h.get_by_label("Connect all").click();
    h.run_steps(4);
    assert_eq!(h.state().tab_count_for_test(), 2, "a tab for each");
    assert_eq!(h.state().active_tab_for_test(), 0, "the first one shows");
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

/// More than ten asks first, and Cancel is the default.
#[test]
fn connect_all_on_a_big_folder_asks_first() {
    let mut s = sample();
    let big = s.app.config.add_folder(None, "Big").unwrap();
    for n in 0..11 {
        s.app
            .config
            .add_session(Some(big), &format!("big-{n}"), target("10.99.0.1"))
            .unwrap();
    }
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Big").click_secondary();
    h.run_steps(2);
    h.get_by_label("Connect all").click();
    h.run_steps(3);
    h.get_by_label("Open 11 sessions?");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count_for_test(), 0);

    h.get_by_label("Big").click_secondary();
    h.run_steps(2);
    h.get_by_label("Connect all").click();
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().tab_count_for_test(), 0, "Enter takes Cancel");
    assert!(h.query_by_label("Open 11 sessions?").is_none(), "closed");

    h.get_by_label("Big").click_secondary();
    h.run_steps(2);
    h.get_by_label("Connect all").click();
    h.run_steps(3);
    h.get_by_label("Open").click();
    h.run_steps(4);
    assert_eq!(h.state().tab_count_for_test(), 11);
}

/// The delete question says what is going, from which device, and that it stays gone.
#[test]
fn deleting_in_the_file_browser_names_the_item_and_the_device() {
    let mut h = files_harness();
    h.get_by_label("vlan.dat").click_secondary();
    h.run_steps(3);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    h.get_by_label("Delete the file \"vlan.dat\" from core-sw1? This can't be undone.");
    h.get_by_label("Keep").click();
    h.run_steps(3);

    h.get_by_label("backups").click_secondary();
    h.run_steps(3);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    h.get_by_label(
        "Delete the folder \"backups\" from core-sw1? Only an empty folder can be deleted. This can't be undone.",
    );
}

/// A screen reader hears the baud rate box as "Baud rate", the list of usual rates as
/// "Common baud rates", and no list is left without a name.
#[test]
fn the_baud_rate_controls_are_named() {
    use egui_kittest::kittest::NodeT;
    let mut s = sample();
    let bench = session_named(&s.app, "Bench console").unwrap();
    s.app.inspect(bench);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_label("Serial").next().unwrap().click();
    h.run_steps(3);
    let labelled = |role: Option<egui::accesskit::Role>| -> Vec<String> {
        h.root()
            .children_recursive()
            .filter(|n| role.is_none_or(|r| n.accesskit_node().role() == r))
            .map(|n| n.accesskit_node().label().unwrap_or_default().to_string())
            .collect()
    };
    let all = labelled(None);
    let combos = labelled(Some(egui::accesskit::Role::ComboBox));
    assert!(all.iter().any(|l| l == "Baud rate"), "got {all:?}");
    assert!(
        combos.iter().any(|l| l == "Common baud rates"),
        "got {combos:?}"
    );
    assert!(combos.iter().all(|l| !l.is_empty()), "got {combos:?}");
    assert!(!combos.iter().any(|l| l == "Parity"), "got {combos:?}");
}

/// The passphrase dialog over a terminal, for a vault that exists unless `new`.
fn unlock_by_keyboard(new: bool) -> (Harness<'static, App>, ConfigLocation) {
    use linecon_config::secrets::SecretStore;
    let place = location();
    if !new {
        std::fs::create_dir_all(&place.dir).unwrap();
        linecon_config::secrets::EncryptedFile::open(&place.secrets_file(), "right")
            .expect("create")
            .set("probe", "value")
            .unwrap();
    }
    let mut app = App::new(place.clone());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    let mut h = harness(app);
    h.run_steps(4);
    h.state_mut().open_unlock_for_test();
    h.run_steps(4);
    (h, place)
}

fn press_with(h: &mut Harness<'static, App>, modifiers: egui::Modifiers, key: egui::Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(4);
}

fn focused_name(h: &Harness<'static, App>) -> String {
    focused_widget(h).map(|f| f.1).unwrap_or_default()
}

/// Presses Tab (or Shift+Tab) once for each name, and says where the keyboard went.
fn tab_through(h: &mut Harness<'static, App>, back: bool, steps: usize) -> Vec<String> {
    let modifiers = if back {
        egui::Modifiers::SHIFT
    } else {
        egui::Modifiers::NONE
    };
    (0..steps)
        .map(|_| {
            press_with(h, modifiers, egui::Key::Tab);
            focused_name(h)
        })
        .collect()
}

#[test]
fn tab_goes_round_the_passphrase_dialog_both_ways() {
    let (mut h, _) = unlock_by_keyboard(false);
    assert_eq!(focused_name(&h), "Passphrase");
    h.event(egui::Event::Text("abc".into()));
    h.run_steps(2);
    assert_eq!(
        tab_through(&mut h, false, 5),
        [
            "Show password",
            "Unlock",
            "Skip",
            "Passphrase",
            "Show password"
        ]
    );
    assert_eq!(
        tab_through(&mut h, true, 4),
        ["Passphrase", "Skip", "Unlock", "Show password"]
    );
}

#[test]
fn tab_reaches_both_fields_of_a_new_passphrase() {
    let (mut h, _) = unlock_by_keyboard(true);
    assert_eq!(focused_name(&h), "Passphrase");
    h.event(egui::Event::Text("abc".into()));
    h.run_steps(2);
    assert_eq!(
        tab_through(&mut h, false, 2),
        ["Show password", "Type it again"]
    );
    h.event(egui::Event::Text("abc".into()));
    h.run_steps(2);
    assert_eq!(
        tab_through(&mut h, false, 4),
        ["Show password", "Set passphrase", "Skip", "Passphrase"]
    );
}

#[test]
fn enter_on_skip_skips_instead_of_unlocking() {
    let (mut h, _) = unlock_by_keyboard(false);
    h.event(egui::Event::Text("right".into()));
    h.run_steps(2);
    assert_eq!(
        tab_through(&mut h, false, 3),
        ["Show password", "Unlock", "Skip"]
    );
    press_with(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert!(h.query_by_label("Skip").is_none(), "the dialog is gone");
    assert!(
        h.state().vault_locked_for_test(),
        "and nothing was unlocked"
    );
}

#[test]
fn a_forgotten_passphrase_can_be_reset_from_the_keyboard() {
    let (mut h, _) = unlock_by_keyboard(false);
    h.event(egui::Event::Text("wrong".into()));
    h.run_steps(2);
    press_with(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.state().unlock_error_for_test().is_none() {
        assert!(std::time::Instant::now() < deadline, "no error shown");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.run_steps(4);
    assert_eq!(focused_name(&h), "Passphrase", "ready to try again");
    assert_eq!(
        tab_through(&mut h, false, 2),
        ["Show password", "Forgot the passphrase?"]
    );
    press_with(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert!(h
        .query_by_label("Start again with no saved passwords?")
        .is_some());
    let seen = tab_through(&mut h, false, 3);
    assert!(
        seen.contains(&"Back".to_string()) && seen.contains(&"Remove saved passwords".to_string()),
        "got {seen:?}"
    );
}

/// After a wrong passphrase, "Forgot the passphrase?" offers to start again: the file is
/// moved aside (kept), no login says it has a saved password, and sessions stay.
#[test]
fn forgotten_passphrase_can_start_again_without_losing_sessions() {
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    let mut made = linecon_config::secrets::EncryptedFile::open(&place.secrets_file(), "right")
        .expect("create");
    use linecon_config::secrets::SecretStore;
    made.set("probe", "value").unwrap();
    drop(made);
    let before = std::fs::read(place.secrets_file()).unwrap();

    let mut app = App::new(place.clone());
    let who = app.config.add_identity("lab", "lab");
    app.config.identity_mut(who).unwrap().has_password = true;
    let sw1 = app
        .config
        .add_session(None, "sw1", target("10.0.0.1"))
        .unwrap();
    app.open_unlock_for_test();
    let mut h = harness(app);
    h.run_steps(2);
    assert!(h.query_by_label("Forgot the passphrase?").is_none());

    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("wrong");
    h.run_steps(1);
    h.get_by_label("Unlock").click();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.state().unlock_error_for_test().is_none() {
        assert!(std::time::Instant::now() < deadline, "no error shown");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.run_steps(2);
    h.get_by_label("Forgot the passphrase?").click();
    h.run_steps(2);
    assert!(h
        .query_by_label_contains("removes all 1 saved password.")
        .is_some());
    // Backing out changes nothing.
    h.get_by_label("Back").click();
    h.run_steps(2);
    assert!(place.secrets_file().exists());
    h.get_by_label("Forgot the passphrase?").click();
    h.run_steps(2);
    h.get_by_label("Remove saved passwords").click();
    h.run_steps(3);

    assert!(!place.secrets_file().exists());
    let kept = std::fs::read(place.dir.join("secrets.bin.old1")).unwrap();
    assert_eq!(kept, before, "the old file must be kept as it was");
    assert!(h.query_by_label("Unlock saved passwords").is_none());
    let app = h.state();
    assert!(app.config.identities.iter().all(|i| !i.has_password));
    assert!(app.config.session(sw1).is_some());
    let _ = std::fs::remove_dir_all(&place.dir);
}

/// A long file name is cut in the middle so it fits before the size column,
/// and the extension stays visible.
#[test]
fn a_long_file_name_is_cut_in_the_middle_to_fit() {
    let name = "cat9k_iosxe.17.09.04a.SPA.bin.partial-download-of-the-image.bin";
    assert!(name.chars().count() >= 60);
    let font = egui::FontId::proportional(13.0);
    let out = std::cell::RefCell::new((String::new(), 0.0_f32, 0.0_f32, String::new()));
    let mut harness = egui_kittest::Harness::new_ui(|ui| {
        let mut o = out.borrow_mut();
        let (shown, full_width, cut_width, short) = &mut *o;
        *full_width = ui
            .painter()
            .layout_no_wrap(name.to_owned(), font.clone(), egui::Color32::WHITE)
            .size()
            .x;
        *shown = crate::app::files::fit_name(ui, name, &font, 200.0);
        *cut_width = ui
            .painter()
            .layout_no_wrap(shown.clone(), font.clone(), egui::Color32::WHITE)
            .size()
            .x;
        *short = crate::app::files::fit_name(ui, "a.txt", &font, 200.0);
    });
    harness.run();
    drop(harness);
    let (shown, full_width, cut_width, short) = out.into_inner();
    assert!(
        full_width > 200.0,
        "test name must be too wide to start with"
    );
    assert!(cut_width <= 200.0, "cut name is {cut_width} wide");
    assert!(shown.contains('…') && shown.starts_with("cat9k") && shown.ends_with(".bin"));
    assert_eq!(short, "a.txt");
}

fn prompt_card_fits(instruction_lines: usize, fields: usize, size: egui::Vec2) {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let banner = (1..=instruction_lines)
        .map(|n| format!("Notice line {n}: use of this system is monitored."))
        .collect::<Vec<_>>()
        .join("\n");
    s.app.demo_pending(Pending::Prompt(Prompt {
        name: Some("Sign in".into()),
        instruction: (instruction_lines > 0).then_some(banner),
        from_server: true,
        fields: (1..=fields)
            .map(|n| PromptField {
                text: format!("Field {n}: "),
                echo: true,
                hover: None,
            })
            .collect(),
        error: None,
    }));
    let mut h = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(3);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    for name in ["Continue", "Cancel"] {
        let rect = h.get_by_label(name).rect();
        assert!(
            screen.contains_rect(rect),
            "{name} is outside the window ({instruction_lines} lines, {fields} fields): {rect:?}"
        );
    }
}

#[test]
fn the_prompt_card_keeps_its_buttons_with_a_long_banner() {
    prompt_card_fits(40, 1, egui::vec2(1180.0, 720.0));
}

#[test]
fn the_prompt_card_keeps_its_buttons_with_many_fields_in_a_small_window() {
    prompt_card_fits(0, 5, egui::vec2(560.0, 380.0));
}

#[test]
fn the_prompt_card_keeps_its_buttons_with_a_banner_in_a_small_window() {
    prompt_card_fits(12, 2, egui::vec2(560.0, 380.0));
}

/// The paste question says which session gets the text, and how many more with broadcast on.
#[test]
fn paste_confirmation_names_its_target_and_the_broadcast_panes() {
    // Panes that are live without dialling: a connecting one is left out of the count, so the
    // result would depend on how fast a dial fails.
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.add_demo_tab("core-sw2", None, b"");
    app.set_all_live_for_test();
    let name = app.tab_title_for_test().unwrap();
    app.ask_paste_for_test("a\nb\nc");
    let mut h = harness(app);
    h.step();
    h.get_by_label_contains(&format!("Paste 3 lines into {name}?"));
    // With broadcast on, the other pane is counted (and listed under the heading).
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::BroadcastAll);
    h.step();
    h.get_by_label_contains(&format!("Paste 3 lines into {name} and 1 other pane?"));
}

/// With a pause set, a confirmed paste goes a line at a time and Stop drops the rest. With no
/// pause (the default) it all goes at once.
#[test]
fn a_paste_with_a_pause_goes_a_line_at_a_time_and_can_be_stopped() {
    let sent = |h: &Harness<'_, App>| String::from_utf8(h.state().focused_sent_for_test()).unwrap();
    // Off: everything goes together.
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    app.ask_paste_for_test("a\nb\nc");
    let mut h = harness(app);
    h.step();
    h.get_by_label("Paste").click();
    h.step();
    assert_eq!(sent(&h), "a\rb\rc", "no pause: one go");

    // On: the first line now, the rest as they fall due.
    let mut app = App::new(location());
    app.config_mut_for_test().settings.paste_delay_ms = Some(5000);
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    app.ask_paste_for_test("a\nb\nc\nd");
    let mut h = harness(app);
    h.step();
    h.get_by_label("Paste").click();
    h.step();
    assert_eq!(sent(&h), "a\r", "the first line goes at once");
    assert!(h.state().paste_in_progress_for_test());
    h.step();
    h.step();
    h.get_by_label_contains("line 1 of 4");
    h.state_mut().paste_due_now_for_test();
    h.step();
    assert_eq!(sent(&h), "a\rb\r");
    // Stop leaves the rest unsent.
    h.get_by_label("Stop").click();
    h.step();
    assert!(!h.state().paste_in_progress_for_test());
    h.state_mut().paste_due_now_for_test();
    h.step();
    assert_eq!(sent(&h), "a\rb\r", "stopped: nothing more goes");
}

/// A paste made while another is still going out waits its turn instead of replacing it.
#[test]
fn a_second_paste_waits_behind_the_one_still_going_out() {
    let mut app = App::new(location());
    app.config_mut_for_test().settings.paste_delay_ms = Some(5000);
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    app.ask_paste_for_test("a\nb\nc\n");
    let mut h = harness(app);
    h.step();
    h.get_by_label("Paste").click();
    h.step();
    h.state_mut().ask_paste_for_test("x\ny");
    h.step();
    h.get_by_label("Paste").click();
    h.step();
    h.step();
    h.step();
    h.get_by_label_contains("line 1 of 5");
    for _ in 0..4 {
        assert!(h.state_mut().paste_due_now_for_test());
        h.step();
    }
    let sent = String::from_utf8(h.state().focused_sent_for_test()).unwrap();
    assert_eq!(sent, "a\rb\rc\rx\ry", "every line, in order");
    assert!(!h.state().paste_in_progress_for_test());
}

/// One line ending in Enter is counted as one line, and the question says why it asks.
#[test]
fn paste_confirmation_of_one_line_says_it_runs_at_once() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    let name = app.tab_title_for_test().unwrap();
    app.ask_paste_for_test("show version\n");
    let mut h = harness(app);
    h.step();
    h.get_by_label_contains(&format!("Paste 1 line into {name}?"));
    h.get_by_label_contains("It ends with Enter, so it runs as soon as it is pasted.");
}

/// Ctrl+Z is the reason to ask, so the question names it and the preview shows it as ^Z.
#[test]
fn paste_confirmation_names_ctrl_z_and_shows_it() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    app.ask_paste_for_test("no ip route 0.0.0.0 0.0.0.0\x1a");
    let mut h = harness(app);
    h.step();
    h.get_by_label_contains("This text contains Ctrl+Z, which ends config mode on some devices.");
    h.get_by_label_contains("no ip route 0.0.0.0 0.0.0.0^Z");
}

/// A long line in the paste preview stays on one row, so it can't pass for several commands.
#[test]
fn paste_preview_keeps_a_long_line_on_one_row() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    let long = format!(
        "access-list 101 permit tcp {}",
        "10.1.1.0 0.0.0.255 ".repeat(9)
    );
    assert!(long.len() > 180);
    app.ask_paste_for_test(&format!("conf t\n{long}\nend\n"));
    let mut h = harness(app);
    h.step();
    let one_row = h
        .ctx
        .fonts_mut(|f| f.row_height(&egui::FontId::monospace(12.0)));
    let row = h.get_by_label_contains("access-list 101").rect().height();
    assert!(
        row < one_row * 1.5,
        "the long line takes {row} points, one row is {one_row}"
    );
}

#[test]
fn the_host_key_card_fits_a_small_window() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::HostKey(HostKeyPrompt {
        host: "10.20.0.2".into(),
        key_type: "ssh-ed25519".into(),
        key: "0x10001,0xabc".into(),
        port: 22,
        description: "The host key is not cached for this server:\n  10.20.0.2 (port 22)\n\
             You have no guarantee that the server is the computer you think it is.\n\
             The server's ed25519 key fingerprint is:\n  ssh-ed25519 255 SHA256:Qm1t9V0mB2Xk7eQe1n3Y"
            .into(),
        known_types: vec!["ssh-rsa".into()],
        changed: true,
        forgotten: false,
        unread: false,
    }));
    let size = egui::vec2(560.0, 380.0);
    let mut h = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(3);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    for name in ["Trust and remember", "Connect once", "Cancel"] {
        let rect = h.get_by_label(name).rect();
        assert!(
            screen.contains_rect(rect),
            "{name} is outside the window: {rect:?}"
        );
    }
    // The fingerprint's own line, not the engine's text that also quotes it.
    let fingerprint = h.get_by_label("SHA256:Qm1t9V0mB2Xk7eQe1n3Y").rect();
    assert!(
        screen.contains_rect(fingerprint),
        "the fingerprint is outside the window: {fingerprint:?}"
    );
}

/// Typing after arrowing down must put the highlight back on the first match, so Enter
/// runs the top match and not a row the user scrolled past.
#[test]
fn typing_in_the_palette_moves_the_highlight_to_the_first_match() {
    let mut app = sample().app;
    app.open_palette("");
    let mut h = harness(app);
    h.run_steps(2);
    for _ in 0..6 {
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(1);
    }
    assert_eq!(h.state().palette_selected_for_test(), Some(6));
    h.event(egui::Event::Text("theme".into()));
    h.run_steps(3);
    assert_eq!(
        h.state().palette_selected_for_test(),
        Some(0),
        "the highlight stayed on a lower row"
    );
}

#[test]
fn the_palette_says_so_when_nothing_matches() {
    let mut app = sample().app;
    app.open_palette("zzzz");
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h.query_by_label("No commands or sessions match").is_some());
    // The line is not a row: Enter does nothing and the palette stays.
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(h.state().palette_open_for_test());

    let mut app = sample().app;
    app.open_connection_finder_with("two words");
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h
        .query_by_label("No saved session matches. Type user@host to connect.")
        .is_some());
}

#[test]
fn a_click_outside_the_palette_closes_it_and_does_nothing_else() {
    let mut app = sample().app;
    app.open_palette("");
    let mut h = harness(app);
    h.run_steps(3);
    let before = h.state().selected_for_test();
    // Well away from the palette, on a session row in the sidebar.
    h.get_by_label("Datacenter").click();
    h.run_steps(3);
    assert!(!h.state().palette_open_for_test(), "still open");
    assert_eq!(
        h.state().selected_for_test(),
        before,
        "the click also acted on what was under it"
    );
}

#[test]
fn the_row_under_the_mouse_becomes_the_highlighted_row() {
    let mut app = sample().app;
    app.open_palette("");
    let mut h = harness(app);
    h.run_steps(3);
    assert_eq!(h.state().palette_selected_for_test(), Some(0));
    h.get_by_label("Split down").hover();
    h.run_steps(3);
    assert_eq!(h.state().palette_selected_for_test(), Some(3));
}

#[test]
fn a_long_session_row_stays_inside_the_palette() {
    let mut app = App::new(location());
    let c = &mut app.config;
    let a = c
        .add_folder(None, "Customers and partners and more")
        .unwrap();
    let b = c.add_folder(Some(a), "Northern region sites list").unwrap();
    let d = c
        .add_folder(Some(b), "Warehouse 14 distribution centre")
        .unwrap();
    c.add_session(
        Some(d),
        "wh14-access-switch-floor2-rack-b-stack1",
        target("wh14-acc-f2-rb-s1.north.example.net"),
    )
    .unwrap();
    app.open_connection_finder_with("wh14-access");
    let mut h = harness(app);
    h.run_steps(3);
    // The sidebar lists the session too; the palette's row is the one at the right.
    let row = h
        .query_all_by_role_and_label(
            egui::accesskit::Role::Button,
            "wh14-access-switch-floor2-rack-b-stack1",
        )
        .max_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x))
        .unwrap();
    let row_rect = row.rect();
    assert!(row_rect.width() <= 500.0 + 1.0);
    row.hover();
    h.run_steps(8);
    assert!(
        h.query_by_label_contains("north.example.net").is_some(),
        "the full place is not shown on hover"
    );
}

#[test]
fn a_place_is_shortened_from_the_left_so_the_host_stays() {
    let measure = |s: &str| s.chars().count() as f32 * 7.0;
    let full = crate::app::fit_place_for_test(
        "A / B / Warehouse 14",
        "host.example.net",
        2000.0,
        &measure,
    );
    assert_eq!(full, "A / B / Warehouse 14 \u{b7} host.example.net");
    let cut = crate::app::fit_place_for_test(
        "Customers / Northern / Warehouse 14",
        "host.example.net",
        260.0,
        &measure,
    );
    assert!(cut.starts_with("\u{2026} / "), "{cut}");
    assert!(cut.ends_with("host.example.net"), "{cut}");
    assert!(measure(&cut) <= 260.0, "{cut}");
    let tiny = crate::app::fit_place_for_test("Customers", "host.example.net", 60.0, &measure);
    assert!(tiny.ends_with('\u{2026}'), "{tiny}");
    assert!(measure(&tiny) <= 60.0, "{tiny}");
}

fn three_tabs() -> App {
    let mut app = App::new(location());
    app.add_demo_tab("alpha", None, b"AAAA");
    app.add_demo_tab("bravo", None, b"BBBB");
    app.add_demo_tab("charlie", None, b"CCCC");
    app
}

fn press_pointer(h: &mut Harness<'static, App>, pos: egui::Pos2, pressed: bool) {
    h.input_mut().events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    });
    h.step();
}

/// Drags the tab named `from` to just past the left or right edge of the tab named `onto`.
fn drag_tab(h: &mut Harness<'static, App>, from: &str, onto: &str, right_side: bool) {
    let target = h.get_by_label(onto).rect();
    let end = if right_side {
        egui::pos2(target.right() - 2.0, target.center().y)
    } else {
        egui::pos2(target.left() + 2.0, target.center().y)
    };
    drag_tab_to(h, from, end);
}

/// Drags the tab named `from` to `end` and lets go there.
fn drag_tab_to(h: &mut Harness<'static, App>, from: &str, end: egui::Pos2) {
    start_tab_drag(h, from, end);
    press_pointer(h, end, false);
    h.run_steps(2);
}

/// Picks up the tab named `from` and moves it to `end` without letting go.
fn start_tab_drag(h: &mut Harness<'static, App>, from: &str, end: egui::Pos2) {
    let start = h.get_by_label(from).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(start));
    h.step();
    press_pointer(h, start, true);
    for step in 1..=8 {
        let t = step as f32 / 8.0;
        h.input_mut()
            .events
            .push(egui::Event::PointerMoved(start + (end - start) * t));
        h.step();
    }
}

#[test]
fn dragging_a_tab_moves_it_and_keeps_typing_on_the_active_tab() {
    let mut app = three_tabs();
    app.set_active_tab_for_test(1);
    let mut h = harness(app);
    h.run_steps(3);
    drag_tab(&mut h, "charlie", "alpha", false);
    assert_eq!(
        h.state().tab_names_for_test(),
        ["charlie", "alpha", "bravo"]
    );
    // bravo was active before the drag and still is.
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("bravo"));
    assert!(h.state().focused_screen_contains("BBBB"));
    drag_tab(&mut h, "charlie", "bravo", true);
    assert_eq!(
        h.state().tab_names_for_test(),
        ["alpha", "bravo", "charlie"]
    );
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("bravo"));
}

#[test]
fn dropping_a_tab_where_it_started_changes_nothing() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    drag_tab(&mut h, "bravo", "bravo", true);
    assert_eq!(
        h.state().tab_names_for_test(),
        ["alpha", "bravo", "charlie"]
    );
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("charlie"));
}

#[test]
fn a_click_on_a_tab_still_selects_it() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    h.get_by_label("alpha").click();
    h.run_steps(3);
    assert_eq!(
        h.state().tab_names_for_test(),
        ["alpha", "bravo", "charlie"]
    );
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("alpha"));
}

#[test]
fn move_tab_left_and_right_take_the_active_tab_with_them() {
    use crate::app::Command;
    let mut h = harness(three_tabs());
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, Command::MoveTabLeft);
    assert_eq!(
        h.state().tab_names_for_test(),
        ["alpha", "charlie", "bravo"]
    );
    h.state_mut()
        .run_command_for_test(&ctx, Command::MoveTabLeft);
    h.state_mut()
        .run_command_for_test(&ctx, Command::MoveTabLeft);
    // Already first: it stays put rather than wrapping round.
    assert_eq!(
        h.state().tab_names_for_test(),
        ["charlie", "alpha", "bravo"]
    );
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("charlie"));
    h.state_mut()
        .run_command_for_test(&ctx, Command::MoveTabRight);
    assert_eq!(
        h.state().tab_names_for_test(),
        ["alpha", "charlie", "bravo"]
    );
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("charlie"));
    // Next Tab follows the new order.
    h.state_mut().run_command_for_test(&ctx, Command::NextTab);
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("bravo"));
}

#[test]
fn ctrl_shift_page_up_moves_the_tab_left() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    let mods = if cfg!(target_os = "macos") {
        egui::Modifiers::MAC_CMD | egui::Modifiers::COMMAND
    } else {
        egui::Modifiers::CTRL | egui::Modifiers::COMMAND | egui::Modifiers::SHIFT
    };
    for key in [egui::Key::PageUp, egui::Key::PageUp, egui::Key::PageDown] {
        h.event(egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: mods,
        });
        h.step();
    }
    assert_eq!(
        h.state().tab_names_for_test(),
        ["alpha", "charlie", "bravo"]
    );
}

/// Previous Tab goes back one tab and round from the first to the last (#163).
#[test]
fn previous_tab_goes_back_and_wraps_round() {
    use crate::app::Command;
    let mut h = harness(three_tabs());
    h.run_steps(3);
    let ctx = h.ctx.clone();
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("charlie"));
    h.state_mut()
        .run_command_for_test(&ctx, Command::PreviousTab);
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("bravo"));
    h.state_mut()
        .run_command_for_test(&ctx, Command::PreviousTab);
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("alpha"));
    h.state_mut()
        .run_command_for_test(&ctx, Command::PreviousTab);
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("charlie"));
}

/// Ctrl+Shift+Tab is Previous Tab on every platform, and is not taken as Ctrl+Tab.
#[test]
fn ctrl_shift_tab_goes_to_the_previous_tab() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    let mods = if cfg!(target_os = "macos") {
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT
    } else {
        egui::Modifiers::CTRL | egui::Modifiers::COMMAND | egui::Modifiers::SHIFT
    };
    h.event(egui::Event::Key {
        key: egui::Key::Tab,
        physical_key: Some(egui::Key::Tab),
        pressed: true,
        repeat: false,
        modifiers: mods,
    });
    h.step();
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("bravo"));
}

#[test]
fn the_session_menu_and_palette_offer_moving_tabs() {
    let app = three_tabs();
    let labels = app.palette_labels_for_test();
    assert!(labels.iter().any(|l| l == "Move tab left"), "{labels:?}");
    assert!(labels.iter().any(|l| l == "Move tab right"), "{labels:?}");
    assert!(labels.iter().any(|l| l == "Previous tab"), "{labels:?}");
}

fn two_tabs() -> App {
    let mut app = App::new(location());
    app.add_demo_tab("alpha", None, b"AAAA");
    app.add_demo_tab("bravo", None, b"BBBB");
    app
}

/// Right-clicks the tab named `tab` and picks `Move Tab to New Window`.
fn tear_off_by_menu(h: &mut Harness<'static, App>, tab: &str) {
    h.get_by_label(tab).click_secondary();
    h.run_steps(2);
    h.get_by_label("Move Tab to New Window").click();
    h.run_steps(3);
}

fn is_disabled(h: &Harness<'static, App>, label: &str) -> bool {
    use egui_kittest::kittest::NodeT;
    h.get_by_label(label).accesskit_node().is_disabled()
}

#[test]
fn tab_window_menu_tear_off_keeps_pane() {
    let app = two_tabs();
    let moved = app.window_panes_for_test(0)[1].clone();
    let mut h = harness(app);
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["bravo"]]
    );
    assert_eq!(h.state().window_panes_for_test(1), [moved]);
    assert_eq!(h.state().front_window_for_test(), 1);
    assert!(h.state().focused_screen_contains("BBBB"));
    // The new window is drawn, with its tab row.
    assert!(h.query_by_label("bravo").is_some());
    h.state().assert_tabs_consistent();
    screenshot(&mut h, "tab-window");
}

#[test]
fn tab_window_split_tab_moves_whole_layout() {
    let mut app = two_tabs();
    app.split_demo(b"SPLIT");
    let moved = app.window_panes_for_test(0)[1].clone();
    assert_eq!(moved.0.len(), 2);
    let mut h = harness(app);
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    assert_eq!(h.state().window_panes_for_test(1), [moved]);
    assert_eq!(h.state().pane_count(), 3);
    h.state().assert_tabs_consistent();
}

#[test]
fn tab_window_lone_tab_cannot_tear_off() {
    let mut h = harness(two_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    // bravo is alone in its window now, and its window always shows the tab row.
    h.get_by_label("bravo").click_secondary();
    h.run_steps(2);
    assert!(is_disabled(&h, "Move Tab to New Window"));
    h.get_by_label("Move Tab to New Window").hover();
    h.run_steps(8);
    assert!(h.query_by_label("Only tab in this window").is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    let tab = h.get_by_label("bravo").rect().center();
    drag_tab_to(&mut h, "bravo", tab + egui::vec2(0.0, 2000.0));
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["bravo"]]
    );
}

#[test]
fn tab_window_no_gpu_turns_off_tear_off() {
    let mut app = two_tabs();
    app.set_multi_window(false);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("alpha").click_secondary();
    h.run_steps(2);
    assert!(is_disabled(&h, "Move Tab to New Window"));
    h.get_by_label("Move Tab to New Window").hover();
    h.run_steps(8);
    assert!(h.query_by_label("Needs the GPU window").is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    let labels = h.state().palette_labels_for_test();
    assert!(
        !labels.iter().any(|l| l == "Move tab to new window"),
        "{labels:?}"
    );
    drag_tab_to(&mut h, "alpha", egui::pos2(600.0, 2000.0));
    assert_eq!(h.state().window_tabs_for_test(), [vec!["alpha", "bravo"]]);
}

#[test]
fn tab_window_palette_and_menu_bar() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    // The Window menu moves the active tab, charlie. On macOS that menu is the native one,
    // outside the window, so run the command its item sends.
    if cfg!(target_os = "macos") {
        let ctx = h.ctx.clone();
        h.state_mut()
            .run_command_for_test(&ctx, crate::app::Command::MoveTabToNewWindow);
    } else {
        h.get_by_label("Window").click();
        h.run_steps(2);
        h.get_by_label("Move Tab to New Window").click();
    }
    h.run_steps(3);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha", "bravo"], vec!["charlie"]]
    );
    // charlie's window, alone, does not offer it.
    let labels = h.state().palette_labels_for_test();
    assert!(
        !labels.iter().any(|l| l == "Move tab to new window"),
        "{labels:?}"
    );
    // Back to the main window, where the palette moves its active tab.
    h.get_by_label("alpha").click();
    h.run_steps(3);
    assert_eq!(h.state().front_window_for_test(), 0);
    let labels = h.state().palette_labels_for_test();
    assert!(
        labels.iter().any(|l| l == "Move tab to new window"),
        "{labels:?}"
    );
    h.state_mut().open_palette("Move tab to new window");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["bravo"], vec!["charlie"], vec!["alpha"]]
    );
    assert_eq!(h.state().front_window_for_test(), 2);
}

#[test]
fn tab_window_new_window_has_focus() {
    let mut h = harness(two_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    h.run_steps(2);
    assert_eq!(h.state().front_window_for_test(), 1);
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("bravo"));
    assert!(h.state().keyboard_on_terminal_for_test(&h.ctx));
}

#[test]
fn tab_window_escape_cancels_drag() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    let end = egui::pos2(600.0, 2000.0);
    start_tab_drag(&mut h, "bravo", end);
    assert!(h.state().tab_dragging_for_test());
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    press_pointer(&mut h, end, false);
    h.run_steps(2);
    assert!(!h.state().tab_dragging_for_test());
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha", "bravo", "charlie"]]
    );
}

#[test]
fn tab_window_title_names_active_tab() {
    let mut h = harness(two_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    assert_eq!(h.state().window_title_for_test(1), "bravo - linecon0");
    assert!(h.query_by_label("bravo - linecon0").is_some());
}

#[test]
fn main_window_title_names_active_tab() {
    let mut h = harness(two_tabs());
    h.run_steps(3);
    assert_eq!(h.state().main_title_for_test(), "bravo - linecon0");
    click_tab(&mut h, "alpha");
    h.run_steps(3);
    assert_eq!(h.state().main_title_for_test(), "alpha - linecon0");
}

#[test]
fn tab_window_drag_out_opens_window() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    drag_tab_to(&mut h, "bravo", egui::pos2(600.0, 2000.0));
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha", "charlie"], vec!["bravo"]]
    );
    assert_eq!(h.state().front_window_for_test(), 1);
    assert!(!h.state().tab_dragging_for_test());
    h.state().assert_tabs_consistent();
}

#[test]
fn tab_window_dropped_inside_off_the_row_stays() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    drag_tab_to(&mut h, "bravo", egui::pos2(600.0, 400.0));
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha", "bravo", "charlie"]]
    );
}

/// Two tabs in the main window with `bravo` moved out to window 1, and a saved session that
/// stays connected.
fn two_windows_and_a_session() -> Harness<'static, App> {
    let mut app = two_tabs();
    let mut t = target("127.0.0.1");
    t.port = Some(silent_device());
    app.config.add_session(None, "focus-sw1", t).unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    h
}

/// Only the panes on screen in the window in front draw every change. The others, in the
/// window behind or in a tab behind, are marked to draw less often.
#[test]
fn tab_window_panes_out_of_view_are_marked() {
    let mut h = two_windows_and_a_session();
    let alpha = h.state().window_panes_for_test(0)[0].0[0];
    let bravo = h.state().window_panes_for_test(1)[0].0[0];
    h.state_mut().bring_to_front_for_test(1);
    h.run_steps(2);
    assert!(h.state().pane_out_of_view_for_test(alpha));
    assert!(!h.state().pane_out_of_view_for_test(bravo));
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    assert!(!h.state().pane_out_of_view_for_test(alpha));
    assert!(h.state().pane_out_of_view_for_test(bravo));
    // A second tab in the main window puts alpha behind it.
    h.state_mut().add_demo_tab("charlie", None, b"");
    h.run_steps(2);
    let charlie = h.state().window_panes_for_test(0)[1].0[0];
    assert_eq!(h.state().front_window_for_test(), 0);
    assert!(h.state().pane_out_of_view_for_test(alpha));
    assert!(!h.state().pane_out_of_view_for_test(charlie));
}

/// Brings a window to the front by clicking its tab, as a user would.
fn click_tab(h: &mut Harness<'static, App>, tab: &str) {
    h.get_all_by_label(tab).next().unwrap().click();
    h.run_steps(3);
}

/// Where new sessions open (FR-010): from the sidebar in the main window, from the palette
/// and quick connect in the window in front, from the session manager in the window with
/// tabs that was last in front.
#[test]
fn tab_window_new_sessions_land_in_right_window() {
    let mut h = two_windows_and_a_session();
    // The sidebar is in the main window.
    h.get_by_label("focus-sw1").click();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha", "focus-sw1"], vec!["bravo"]]
    );

    // The palette, with window 1 in front.
    click_tab(&mut h, "bravo");
    assert_eq!(h.state().front_window_for_test(), 1);
    h.state_mut().open_connection_finder_with("focus-sw1");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    // Quick connect from the palette, still in window 1.
    h.state_mut()
        .open_connection_finder_with("admin@127.0.0.1:1");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [
            vec!["alpha", "focus-sw1"],
            vec!["bravo", "focus-sw1", "127.0.0.1"]
        ]
    );
}

/// The session manager stays open while the user moves between windows that already had
/// their tabs, and what it opens lands in the window in front.
#[test]
fn tab_window_session_manager_opens_in_window_in_front() {
    let mut h = two_windows_and_a_session();
    // Window 1 gets a second tab, then the main window comes back to the front.
    click_tab(&mut h, "bravo");
    h.state_mut().open_connection_finder_with("focus-sw1");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    // With one tab the main window has no tab strip to click.
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    assert_eq!(h.state().front_window_for_test(), 0);
    h.state_mut().open_manager_for_test();
    h.run_steps(4);
    // Window 1, which has more tabs than the main one, comes to the front. Nothing was
    // opened, so the manager stays. (In the test the manager covers the tab strips.)
    h.state_mut().bring_to_front_for_test(1);
    h.run_steps(3);
    assert_eq!(h.state().front_window_for_test(), 1);
    assert!(h.state().manager_open_for_test());
    h.get_by_label("Search sessions").focus();
    h.run_steps(1);
    h.get_by_label("Search sessions").type_text("focus");
    h.run_steps(3);
    h.get_all_by_label("focus-sw1").last().unwrap().click();
    h.run_steps(4);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["bravo", "focus-sw1", "focus-sw1"]]
    );
    assert!(!h.state().manager_open_for_test());
}

/// The native menu bar acts on the window in front, whichever window is being drawn when the
/// choice arrives (T024).
#[test]
fn tab_window_native_menu_acts_on_window_in_front() {
    let mut h = two_windows_and_a_session();
    click_tab(&mut h, "bravo");
    h.state_mut().open_connection_finder_with("focus-sw1");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["bravo", "focus-sw1"]]
    );
    let ctx = h.ctx.clone();
    h.state_mut()
        .choose_native_menu_for_test(&ctx, 0, crate::app::Command::MoveTabToNewWindow);
    h.run_steps(3);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["bravo"], vec!["focus-sw1"]]
    );
}

/// The sessions to offer next time come from every window, main window first, in the same
/// file format as before (FR-016).
#[test]
fn tab_window_reopen_lists_every_window() {
    let mut app = two_tabs();
    let mut t = target("127.0.0.1");
    t.port = Some(silent_device());
    let first = app
        .config
        .add_session(None, "focus-sw1", t.clone())
        .unwrap();
    let second = app.config.add_session(None, "focus-sw2", t).unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    // Window 1 gets focus-sw2, the main window focus-sw1.
    click_tab(&mut h, "bravo");
    h.state_mut().open_connection_finder_with("focus-sw2");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    h.get_by_label("focus-sw1").click();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha", "focus-sw1"], vec!["bravo", "focus-sw2"]]
    );
    // Whichever window is in front.
    for front in [0, 1] {
        h.state_mut().bring_to_front_for_test(front);
        h.run_steps(2);
        assert_eq!(h.state().remembered_sessions_for_test(), [first, second]);
    }
}

/// Closing the main window ends the program for every window at once (FR-007): nothing is
/// asked, and no window drops its tabs before the exit save.
#[test]
fn tab_window_main_close_asks_once() {
    let mut app = two_tabs();
    let mut t = target("127.0.0.1");
    t.port = Some(silent_device());
    let session = app.config.add_session(None, "focus-sw1", t).unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    click_tab(&mut h, "bravo");
    h.state_mut().open_connection_finder_with("focus-sw1");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().front_window_for_test(), 1);

    // The main window's close request: every tab is still there for the exit save.
    h.input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    h.run_steps(2);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["bravo", "focus-sw1"]]
    );
    assert_eq!(h.state().remembered_sessions_for_test(), [session]);
    assert!(!h.state().palette_open_for_test());
}

/// A torn-off tab goes back with `Move Tab to Window` ▸ `main window`: it joins the end of
/// the main window's row, active, with the same panes, and the empty window closes.
#[test]
fn tab_window_move_to_main_closes_empty() {
    let mut h = harness(two_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    let moved = h.state().window_panes_for_test(1)[0].clone();
    h.get_by_label("bravo").click_secondary();
    h.run_steps(2);
    h.get_by_label("Move Tab to Window").hover();
    h.run_steps(2);
    h.get_by_label("main window").click();
    h.run_steps(3);
    assert_eq!(h.state().window_tabs_for_test(), [vec!["alpha", "bravo"]]);
    assert_eq!(h.state().window_panes_for_test(0)[1], moved);
    assert_eq!(h.state().front_window_for_test(), 0);
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("bravo"));
}

/// Moving the main window's last tab away leaves the main window open, empty.
#[test]
fn tab_window_main_window_never_closes() {
    let mut h = harness(two_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    h.state_mut().open_palette("Move tab to window: bravo");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec![], vec!["bravo", "alpha"]]
    );
    assert_eq!(h.state().front_window_for_test(), 1);
}

fn moves_listed(h: &Harness<'static, App>) -> Vec<String> {
    h.state()
        .palette_labels_for_test()
        .into_iter()
        .filter(|l| l.starts_with("Move tab to window"))
        .collect()
}

/// Windows are named so the user can tell them apart: `main window`, then the active tab's
/// title, with ` (2)` on a second window of the same title.
#[test]
fn tab_window_names_tell_apart() {
    let mut app = App::new(location());
    app.add_demo_tab("alpha", None, b"AAAA");
    app.add_demo_tab("core", None, b"1111");
    app.add_demo_tab("core", None, b"2222");
    let mut h = harness(app);
    h.run_steps(3);
    // Two tabs share a name, so tear them off from the menu bar route, one at a time.
    let ctx = h.ctx.clone();
    for _ in 0..2 {
        h.state_mut().bring_to_front_for_test(0);
        h.run_steps(2);
        h.state_mut()
            .choose_native_menu_for_test(&ctx, 0, crate::app::Command::MoveTabToNewWindow);
        h.run_steps(3);
    }
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["core"], vec!["core"]]
    );
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    h.state_mut().open_palette("Move tab to window");
    h.run_steps(2);
    assert_eq!(
        moves_listed(&h),
        ["Move tab to window: core", "Move tab to window: core (2)"]
    );
    // From window 2, the other two.
    h.state_mut().bring_to_front_for_test(2);
    h.run_steps(2);
    h.state_mut().open_palette("Move tab to window");
    h.run_steps(2);
    assert_eq!(
        moves_listed(&h),
        [
            "Move tab to window: main window",
            "Move tab to window: core"
        ]
    );
}

/// What the macOS menu bar's `Move Tab to Window` submenu lists after the last frame.
fn native_moves() -> Vec<(u64, String)> {
    crate::native_menu::shown_moves()
}

fn native_move_names() -> Vec<String> {
    native_moves().into_iter().map(|(_, name)| name).collect()
}

/// Chooses `name` from the native `Move Tab to Window` submenu with `front` in front, by the
/// id the menu item carries.
fn choose_native_move(h: &mut Harness<'static, App>, front: usize, name: &str) {
    h.state_mut().bring_to_front_for_test(front);
    h.run_steps(2);
    let (key, _) = native_moves()
        .into_iter()
        .find(|(_, n)| n == name)
        .unwrap_or_else(|| panic!("{name} is not in {:?}", native_move_names()));
    let command = crate::native_menu::command_for(&crate::native_menu::move_id(key), &[]).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut()
        .choose_native_menu_for_test(&ctx, front, command);
    h.run_steps(3);
}

/// The macOS Window menu lists the other windows by the same names as the other menus, for
/// the window in front, and keeps up as windows open, close and change their active tab.
#[test]
fn tab_window_native_menu_lists_other_windows() {
    let mut app = App::new(location());
    app.add_demo_tab("alpha", None, b"AAAA");
    app.add_demo_tab("bravo", None, b"BBBB");
    app.add_demo_tab("charlie", None, b"CCCC");
    let mut h = harness(app);
    h.run_steps(3);
    assert!(
        native_move_names().is_empty(),
        "one window, nowhere to move to"
    );

    tear_off_by_menu(&mut h, "bravo");
    assert_eq!(h.state().front_window_for_test(), 1);
    assert_eq!(native_move_names(), ["main window"]);
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    assert_eq!(native_move_names(), ["bravo"]);

    // charlie joins bravo's window and becomes its active tab, so the name follows.
    click_tab(&mut h, "charlie");
    choose_native_move(&mut h, 0, "bravo");
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["bravo", "charlie"]]
    );
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    assert_eq!(native_move_names(), ["charlie"]);

    // Both go back; the emptied window closes and the list is empty again.
    choose_native_move(&mut h, 1, "main window");
    choose_native_move(&mut h, 1, "main window");
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha", "charlie", "bravo"]]
    );
    assert!(native_move_names().is_empty());
}

/// A window with no tabs has nothing to move, so the native list is empty for it.
#[test]
fn tab_window_native_menu_empty_window_lists_nothing() {
    let mut h = harness(two_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    choose_native_move(&mut h, 0, "bravo");
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec![], vec!["bravo", "alpha"]]
    );
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    assert!(native_move_names().is_empty());
}

/// Native menu item ids: a number is a fixed item, `move-tab-to-<key>` a window.
#[test]
fn native_menu_ids_name_their_commands() {
    use crate::app::Command;
    use crate::native_menu::{command_for, move_id};
    let fixed = [Command::NewTab, Command::MoveTabToNewWindow];
    assert!(command_for("1", &fixed) == Some(Command::MoveTabToNewWindow));
    assert!(command_for("2", &fixed).is_none());
    assert!(command_for(&move_id(7), &fixed) == Some(Command::MoveTabToWindow(7)));
    assert!(command_for("move-tab-to-x", &fixed).is_none());
}

/// The menu row's Window menu lists the other windows too.
#[test]
fn tab_window_menu_row_moves_to_window() {
    if cfg!(target_os = "macos") {
        return; // native there, and the window has no menu row
    }
    let mut h = harness(three_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "charlie");
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    h.get_by_label("Window").click();
    h.run_steps(2);
    h.get_by_label("Move Tab to Window").hover();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "charlie")
        .click();
    h.run_steps(3);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["charlie", "bravo"]]
    );
    assert_eq!(h.state().front_window_for_test(), 1);
}

/// A tab let go over another window's tab row goes in at that place, active, and that window
/// comes to the front. Screen positions do not exist here, so the hook sets the target.
#[test]
fn tab_window_drop_on_other_row() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "charlie");
    let moved = h.state().window_panes_for_test(0)[0].clone();
    h.state_mut().drag_tab_onto_row_for_test(0, 0, 1, 0);
    h.run_steps(2);
    assert!(h.state().tab_dragging_for_test());
    h.state_mut().release_tab_drag_for_test();
    h.run_steps(3);
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["bravo"], vec!["alpha", "charlie"]]
    );
    assert_eq!(h.state().window_panes_for_test(1)[0], moved);
    assert_eq!(h.state().front_window_for_test(), 1);
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("alpha"));
    assert!(!h.state().tab_dragging_for_test());
}

/// A lone tab dragged back onto the main window's row goes in beside the one there, and the
/// emptied window closes. The row shows with one tab already (#106).
#[test]
fn tab_window_drag_back_to_main() {
    let mut h = harness(two_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    assert_eq!(h.query_all_by_label("alpha").count(), 1);
    h.state_mut().drag_tab_onto_row_for_test(1, 0, 0, 0);
    h.run_steps(2);
    assert_eq!(h.query_all_by_label("alpha").count(), 1);
    h.state_mut().release_tab_drag_for_test();
    h.run_steps(3);
    assert_eq!(h.state().window_tabs_for_test(), [vec!["bravo", "alpha"]]);
    assert_eq!(h.state().front_window_for_test(), 0);
}

/// Where window positions are not known, as on Wayland, a tab let go outside its window opens
/// a new one, even with another window open to merge into.
#[test]
fn tab_window_no_positions_opens_new() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "charlie");
    assert_eq!(
        h.state()
            .window_under_for_test(0, egui::pos2(600.0, 2000.0)),
        None
    );
    drag_tab_to(&mut h, "bravo", egui::pos2(600.0, 2000.0));
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["charlie"], vec!["bravo"]]
    );
}

/// The window under the pointer, from each window's place on screen: the one in front most
/// recently where they overlap, never the source.
#[test]
fn tab_window_hit_test_picks_window_in_front() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "charlie");
    tear_off_by_menu(&mut h, "bravo");
    let rect = |x: f32, y: f32| {
        Some(egui::Rect::from_min_size(
            egui::pos2(x, y),
            egui::vec2(400.0, 300.0),
        ))
    };
    // Main window at the top left; windows 1 and 2 overlap at (700, 300) to (800, 400).
    h.state_mut().set_window_screens_for_test(vec![
        rect(0.0, 0.0),
        rect(400.0, 100.0),
        rect(700.0, 300.0),
    ]);
    h.state_mut().bring_to_front_for_test(1);
    assert_eq!(
        h.state().window_under_for_test(0, egui::pos2(750.0, 50.0)),
        Some(None)
    );
    assert_eq!(
        h.state().window_under_for_test(0, egui::pos2(500.0, 150.0)),
        Some(Some(1))
    );
    assert_eq!(
        h.state().window_under_for_test(0, egui::pos2(750.0, 350.0)),
        Some(Some(1))
    );
    h.state_mut().bring_to_front_for_test(2);
    assert_eq!(
        h.state().window_under_for_test(0, egui::pos2(750.0, 350.0)),
        Some(Some(2))
    );
    // The source window is never the target, even under the pointer.
    assert_eq!(
        h.state().window_under_for_test(2, egui::pos2(750.0, 350.0)),
        Some(Some(1))
    );
    // One window's place unknown: no merging at all.
    h.state_mut()
        .set_window_screens_for_test(vec![rect(0.0, 0.0), None, rect(700.0, 300.0)]);
    assert_eq!(
        h.state().window_under_for_test(0, egui::pos2(750.0, 350.0)),
        None
    );
}

/// The pane's session is connected, so closing it asks first: answers Close.
fn answer_close_ask(h: &mut Harness<'static, App>) {
    assert!(h.state().close_ask_pending_for_test());
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert!(!h.state().close_ask_pending_for_test());
}

/// The target window closing during a drag cancels it, and so does the source window.
#[test]
fn tab_window_target_closes_mid_drag() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "charlie");
    h.state_mut().drag_tab_onto_row_for_test(0, 0, 1, 0);
    h.run_steps(2);
    let ctx = h.ctx.clone();
    h.state_mut().bring_to_front_for_test(1);
    h.state_mut()
        .choose_native_menu_for_test(&ctx, 0, crate::app::Command::ClosePane);
    h.run_steps(3);
    answer_close_ask(&mut h);
    assert!(!h.state().tab_dragging_for_test());
    h.state_mut().release_tab_drag_for_test();
    h.run_steps(3);
    assert_eq!(h.state().window_tabs_for_test(), [vec!["alpha", "bravo"]]);

    // Now the source: bravo goes out, and its window closes while bravo is dragged.
    tear_off_by_menu(&mut h, "bravo");
    h.state_mut().drag_tab_onto_row_for_test(1, 0, 0, 0);
    h.run_steps(2);
    h.state_mut().bring_to_front_for_test(1);
    h.state_mut()
        .choose_native_menu_for_test(&ctx, 0, crate::app::Command::ClosePane);
    h.run_steps(3);
    answer_close_ask(&mut h);
    assert!(!h.state().tab_dragging_for_test());
    assert_eq!(h.state().window_tabs_for_test(), [vec!["alpha"]]);
}

/// Moves the pointer from `start` to `end` in eight steps, as a hand would.
fn glide(h: &mut Harness<'static, App>, start: egui::Pos2, end: egui::Pos2) {
    for step in 1..=8 {
        let t = step as f32 / 8.0;
        h.input_mut()
            .events
            .push(egui::Event::PointerMoved(start + (end - start) * t));
        h.step();
    }
}

/// Where a pane's handle is: the middle of its top edge.
fn pane_handle(rect: egui::Rect) -> egui::Pos2 {
    egui::pos2(rect.center().x, rect.top() + 5.0)
}

/// A pane of a split dragged by the handle on its top edge and let go on the tab row goes
/// into a tab of its own, still the same pane. The row shows during the drag even when the
/// window has one tab, as somewhere to drop it. A pane alone in its tab has no handle.
#[test]
fn dragging_a_split_pane_by_its_handle_to_the_tab_row_gives_it_its_own_tab() {
    let mut app = App::new(location());
    app.add_demo_tab("alpha", None, b"AAAA");
    let mut h = harness(app);
    h.run_steps(3);

    // One pane: the same press and move is not a drag of the pane.
    let alone = h.state().window_pane_rects_for_test(0)[0].1;
    let at = pane_handle(alone);
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.step();
    press_pointer(&mut h, at, true);
    glide(&mut h, at, at + egui::vec2(0.0, 80.0));
    assert!(!h.state().tab_dragging_for_test(), "one pane has no handle");
    press_pointer(&mut h, at + egui::vec2(0.0, 80.0), false);
    h.run_steps(2);

    h.state_mut().split_demo(b"BBBB");
    h.run_steps(3);
    let rects = h.state().window_pane_rects_for_test(0);
    assert_eq!(rects.len(), 2);
    let focused = h.state().focused_pane_for_test();
    // The pane that is not focused, so the move has to follow the handle, not the focus.
    let (moving, rect) = *rects.iter().find(|(id, _)| Some(*id) != focused).unwrap();
    let staying = rects.iter().find(|(id, _)| *id != moving).unwrap().0;
    let start = pane_handle(rect);
    h.input_mut().events.push(egui::Event::PointerMoved(start));
    h.step();
    press_pointer(&mut h, start, true);
    let middle = start + egui::vec2(0.0, 40.0);
    glide(&mut h, start, middle);
    h.run_steps(2);
    assert!(
        h.state().tab_dragging_for_test(),
        "the handle picks the pane up"
    );
    // The row is up now: let go just past the right edge of the one tab.
    let tab = h.get_by_label("alpha").rect();
    let end = egui::pos2(tab.right() + 4.0, tab.center().y);
    glide(&mut h, middle, end);
    press_pointer(&mut h, end, false);
    h.run_steps(3);

    assert!(!h.state().tab_dragging_for_test());
    assert_eq!(
        h.state().window_panes_for_test(0),
        [(vec![staying], staying), (vec![moving], moving)],
        "the pane is alone in a new tab after the one it left"
    );
    assert_eq!(h.state().tab_title_for_test().as_deref(), Some("alpha"));
    assert_eq!(h.state().focused_pane_for_test(), Some(moving));
}

/// A split pane let go on its own window's row lands where it was let go, before or after
/// the tab it left, and that tab keeps its place.
#[test]
fn a_split_pane_dropped_on_its_own_row_lands_at_the_slot() {
    let mut app = three_tabs();
    app.set_active_tab_for_test(1);
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut().split_demo(b"DDDD");
    h.run_steps(3);
    let bravo = h.state().window_panes_for_test(0)[1].0.clone();
    let (stays, moves) = (bravo[0], bravo[1]);

    // The end of the row: past charlie, which the new tab would otherwise follow.
    h.state_mut().drag_tab_onto_row_for_test(0, 1, 0, 3);
    h.state_mut().hold_pane_for_test(moves);
    h.run_steps(2);
    h.state_mut().release_tab_drag_for_test();
    h.run_steps(3);
    let panes = h.state().window_panes_for_test(0);
    assert_eq!(panes.len(), 4);
    assert_eq!(panes[1], (vec![stays], stays), "bravo keeps its place");
    assert_eq!(panes[3], (vec![moves], moves), "the pane is last");
    assert_eq!(h.state().tab_names_for_test()[2], "charlie");

    // Into bravo's split again, then out to the front of the row.
    h.state_mut().set_active_tab_for_test(1);
    h.run_steps(2);
    let tabs = h.state().window_panes_for_test(0).len();
    h.state_mut()
        .drag_tab_onto_pane_for_test(0, 3, 0, stays, "right");
    h.run_steps(2);
    h.state_mut().release_tab_drag_for_test();
    h.run_steps(3);
    assert_eq!(h.state().window_panes_for_test(0).len(), tabs - 1);
    h.state_mut().drag_tab_onto_row_for_test(0, 1, 0, 0);
    h.state_mut().hold_pane_for_test(moves);
    h.run_steps(2);
    h.state_mut().release_tab_drag_for_test();
    h.run_steps(3);
    let panes = h.state().window_panes_for_test(0);
    assert_eq!(panes[0], (vec![moves], moves), "the pane is first");
    assert_eq!(panes[2], (vec![stays], stays), "bravo is still after alpha");
}

/// A split pane held by its handle and let go on another window moves just that pane: on the
/// edge of a pane there it splits that pane, on the row it becomes a tab there. The tab it
/// left keeps its other panes.
#[test]
fn a_split_pane_dropped_on_another_window_moves_alone() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "charlie");
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    h.state_mut().set_active_tab_for_test(0);
    h.run_steps(2);
    h.state_mut().split_demo(b"DDDD");
    h.run_steps(3);
    let (alpha, _) = h.state().window_panes_for_test(0)[0].clone();
    assert_eq!(alpha.len(), 2);
    let (first, second) = (alpha[0], alpha[1]);
    let charlie = h.state().window_panes_for_test(1)[0].0[0];

    h.state_mut()
        .drag_tab_onto_pane_for_test(0, 0, 1, charlie, "right");
    h.state_mut().hold_pane_for_test(second);
    h.run_steps(2);
    h.state_mut().release_tab_drag_for_test();
    h.run_steps(3);
    let panes = h.state().window_panes_for_test(0);
    assert_eq!(panes.len(), 2, "alpha and bravo stay");
    assert_eq!(panes[0], (vec![first], first), "alpha keeps its other pane");
    assert_eq!(
        h.state().window_panes_for_test(1)[0].0,
        [charlie, second],
        "only the held pane joined charlie"
    );

    // Back out of charlie's split onto window 0's row, at the end.
    h.state_mut().drag_tab_onto_row_for_test(1, 0, 0, 2);
    h.state_mut().hold_pane_for_test(second);
    h.run_steps(2);
    h.state_mut().release_tab_drag_for_test();
    h.run_steps(3);
    let panes = h.state().window_panes_for_test(0);
    assert_eq!(panes.len(), 3);
    assert_eq!(panes[2], (vec![second], second));
    assert_eq!(
        h.state().window_panes_for_test(1),
        [(vec![charlie], charlie)]
    );
}

/// A tab let go on the right edge of another window's pane splits that pane: the tab's
/// panes go to the right of it, the same panes, and the tab is gone from its row.
#[test]
fn tab_window_drop_on_pane_edge_splits() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "charlie");
    let (alpha, alpha_focus) = h.state().window_panes_for_test(0)[0].clone();
    let charlie = h.state().window_panes_for_test(1)[0].0.clone();
    h.state_mut()
        .drag_tab_onto_pane_for_test(0, 0, 1, charlie[0], "right");
    h.run_steps(2);
    assert!(h.state().tab_dragging_for_test());
    h.state_mut().release_tab_drag_for_test();
    h.run_steps(3);
    // One tab in window 1, named for its focused pane, which is the moved one.
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["bravo"], vec!["alpha"]]
    );
    let (panes, focused) = h.state().window_panes_for_test(1)[0].clone();
    assert_eq!(panes, [charlie.clone(), alpha.clone()].concat());
    assert_eq!(focused, alpha_focus);
    assert_eq!(h.state().front_window_for_test(), 1);
    assert!(!h.state().tab_dragging_for_test());

    // On the top edge, the tab goes above; its window, left empty, closes.
    let bravo = h.state().window_panes_for_test(0)[0].0.clone();
    h.state_mut()
        .drag_tab_onto_pane_for_test(1, 0, 0, bravo[0], "top");
    h.run_steps(2);
    h.state_mut().release_tab_drag_for_test();
    h.run_steps(3);
    assert_eq!(h.state().window_tabs_for_test(), [vec!["alpha"]]);
    let (panes, _) = h.state().window_panes_for_test(0)[0].clone();
    assert_eq!(panes, [charlie, alpha, bravo].concat());
}

/// Where a dragged tab lands over panes: the outer quarter of a pane in its own window splits
/// it, unless the pane is the dragged tab's own; the middle of another window's pane puts it
/// at the end of that window's row.
#[test]
fn tab_window_drop_on_own_pane_or_middle() {
    let mut h = harness(three_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "charlie");
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(3);
    let tabs = h.state().window_panes_for_test(0);
    let (bravo_pane, bravo_rect) = h.state().window_pane_rects_for_test(0)[0];
    assert_eq!(tabs[1].0, [bravo_pane], "bravo is the tab in front");
    let right_edge = egui::pos2(bravo_rect.right() - 4.0, bravo_rect.center().y);
    // Bravo's own pane: nowhere to go.
    assert_eq!(
        h.state_mut().drop_target_for_test(0, 1, right_edge),
        "Nothing"
    );
    // Alpha, not in front, over bravo's pane: a split.
    assert_eq!(
        h.state_mut().drop_target_for_test(0, 0, right_edge),
        format!("PaneEdge {{ window: 0, pane: {bravo_pane}, side: Right }}")
    );
    assert_eq!(
        h.state_mut()
            .drop_target_for_test(0, 0, bravo_rect.center()),
        "Nothing"
    );

    // Over the middle of window 1's pane, placed well to the right of the main window.
    let (_, charlie_rect) = h.state().window_pane_rects_for_test(1)[0];
    let main = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(3000.0, 2000.0));
    let offset = egui::vec2(4000.0, 0.0);
    h.state_mut().set_window_screens_for_test(vec![
        Some(main),
        Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO + offset,
            egui::vec2(3000.0, 2000.0),
        )),
    ]);
    assert_eq!(
        h.state_mut()
            .drop_target_for_test(0, 0, charlie_rect.center() + offset),
        "Row { window: 1, slot: 1 }"
    );
}

/// Half-typed answers on a login card stay with the pane when its tab moves, and the card
/// still answers from the new window.
#[test]
fn tab_window_move_keeps_prompt_card_text() {
    let mut app = two_tabs();
    app.demo_pending(Pending::Prompt(Prompt {
        name: None,
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "Username: ".into(),
            echo: true,
            hover: None,
        }],
    }));
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Username")
        .type_text("netops");
    h.run_steps(2);
    assert_eq!(h.state().focused_answers_for_test(), ["netops"]);
    tear_off_by_menu(&mut h, "bravo");
    assert_eq!(
        h.state().window_tabs_for_test(),
        [vec!["alpha"], vec!["bravo"]]
    );
    assert_eq!(h.state().front_window_for_test(), 1);
    assert_eq!(h.state().focused_answers_for_test(), ["netops"]);
    assert_eq!(
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Username")
            .value()
            .as_deref(),
        Some("netops")
    );
    h.get_by_label("Continue").click();
    h.run_steps(3);
    assert!(h.state().focused_pending_is_none());
}

/// A file browser, with a transfer running, moves with its pane and keeps going.
#[test]
fn tab_window_move_keeps_file_browser_and_transfer() {
    use crate::sftp_pane::{Progress, SftpPane};
    use linecon_engine::sftp::{Attrs, DirEntry};
    let mut app = two_tabs();
    app.demo_files(SftpPane::demo(
        "/home/netops",
        vec![DirEntry {
            name: "running-config.txt".into(),
            attrs: Attrs {
                size: Some(18_204),
                permissions: Some(0o100644),
                modified: None,
            },
        }],
    ));
    let state = app.focused_files_for_test().unwrap().state.clone();
    state.lock().unwrap().progress = Some(Progress {
        name: "image.bin".into(),
        done: 1024,
        total: Some(4096),
        ..Default::default()
    });
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h.query_by_label("running-config.txt").is_some());
    tear_off_by_menu(&mut h, "bravo");
    assert_eq!(h.state().front_window_for_test(), 1);
    let moved = h.state().focused_files_for_test().expect("browser moved");
    assert!(std::sync::Arc::ptr_eq(&moved.state, &state));
    assert!(h.query_by_label("running-config.txt").is_some());
    assert!(h.query_by_label("image.bin").is_some());
    // Still the same transfer: progress from the worker shows in the new window.
    state.lock().unwrap().progress.as_mut().unwrap().name = "image.bin (resumed)".into();
    h.run_steps(2);
    assert!(h.query_by_label("image.bin (resumed)").is_some());
    assert!(h.query_by_label("Cancel transfer").is_some());
}

/// The agent access chosen for a pane does not change when its tab moves.
#[test]
fn tab_window_move_keeps_agent_access() {
    use crate::mcp::Access;
    let mut app = two_tabs();
    app.set_focused_agent_access(Access::Read);
    let mut h = harness(app);
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    assert_eq!(h.state().front_window_for_test(), 1);
    assert_eq!(h.state().focused_agent_access_for_test(), Access::Read);
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    assert_eq!(h.state().focused_agent_access_for_test(), Access::None);
}

/// Broadcast reaches panes in every window, typed from either one.
#[test]
fn tab_window_broadcast_reaches_both_windows() {
    let app = two_tabs();
    let alpha = app.window_panes_for_test(0)[0].1;
    let bravo = app.window_panes_for_test(0)[1].1;
    let mut h = harness(app);
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::BroadcastAll);
    h.state().local_echo_everywhere_for_test();
    // Typed in the new window, it reaches the main one.
    h.run_steps(2);
    h.event(egui::Event::Text("zq".into()));
    h.run_steps(2);
    assert!(h.state().pane_screen_contains_for_test(alpha, "zq"));
    // And the other way.
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(2);
    h.event(egui::Event::Text("xw".into()));
    h.run_steps(2);
    assert!(h.state().pane_screen_contains_for_test(bravo, "xw"));
}

/// Broadcast is said in words, on the tab and in one place that counts the panes and turns it off.
#[test]
fn broadcast_is_named_on_the_tab_and_can_be_turned_off_from_one_place() {
    let mut app = App::new(location());
    app.quick_open("raw://127.0.0.1:1");
    app.quick_open("raw://127.0.0.2:1");
    let mut h = harness(app);
    h.run_steps(2);
    assert!(h.query_by_label_contains("Broadcasting to").is_none());
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::BroadcastAll);
    h.run_steps(2);
    assert_eq!(
        h.query_all_by_label("broadcast").count(),
        2,
        "a mark on each tab"
    );
    h.get_by_label("Broadcasting to 2 panes").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("Broadcasting to").is_none());
    assert!(h.query_by_label("broadcast").is_none());
}

/// A file browser with a few files, for the row-mark and list-position tests.
fn files_harness() -> Harness<'static, App> {
    use crate::sftp_pane::SftpPane;
    use linecon_engine::sftp::{Attrs, DirEntry};
    let entry = |name: &str| DirEntry {
        name: name.into(),
        attrs: Attrs {
            size: Some(100),
            permissions: Some(0o100644),
            modified: None,
        },
    };
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(2);
    h.state_mut().demo_files(SftpPane::demo(
        "/home/netops",
        vec![
            entry("running-config.txt"),
            entry("startup-config.txt"),
            entry("vlan.dat"),
            DirEntry {
                name: "backups".into(),
                attrs: Attrs {
                    size: None,
                    permissions: Some(0o040755),
                    modified: None,
                },
            },
        ],
    ));
    h.run_steps(3);
    h
}

/// The host key question in the file panel fits a small window: every button can be clicked.
#[test]
fn the_file_browser_host_key_question_fits_a_small_window() {
    use crate::sftp_pane::{Question, SftpPane};
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let pane = SftpPane::demo("/home/netops", Vec::new());
    pane.state.lock().unwrap().question = Some(Question::HostKey(HostKeyPrompt {
        host: "10.20.0.2".into(),
        key_type: "ssh-rsa".into(),
        key: "0x10001,0xabc".into(),
        port: 22,
        description: "The host key is not cached for this server:\n  10.20.0.2 (port 22)\n\
             You have no guarantee that the server is the computer you think it is.\n\
             The server's rsa2 key fingerprint is:\n  ssh-rsa 1024 SHA256:Qm1t9V0mB2Xk7eQe1n3Yp8Zr4Lw6Hc2Ud5Fa0Sg9Jk3\n\
             If you trust this host, press \"Trust and remember\" to add the key to the cache and carry on connecting.\n\
             If you want to carry on connecting just once, without adding the key to the cache, press \"Connect once\".\n\
             If you do not trust this host, press \"Cancel\" to abandon the connection."
            .into(),
        known_types: Vec::new(),
        changed: false,
        forgotten: false,
        unread: false,
    }));
    let mut h = Harness::builder()
        .with_size(egui::vec2(560.0, 380.0))
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(2);
    h.state_mut().demo_files(pane);
    h.run_steps(4);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560.0, 380.0));
    for name in ["Trust and remember", "Connect once", "Cancel"] {
        let rect = h.get_all_by_label(name).last().unwrap().rect();
        assert!(
            screen.contains_rect(rect),
            "{name} is off the window: {rect:?}"
        );
    }
}

/// The file browser's login question carries the same words as the terminal's login card.
#[test]
fn the_file_browser_login_prompt_shows_title_host_and_server_text() {
    use crate::sftp_pane::{Question, SftpPane};
    let mut pane = SftpPane::demo("/home/netops", Vec::new());
    pane.host = "10.20.0.2".into();
    pane.state.lock().unwrap().question = Some(Question::Prompt(linecon_engine::Prompt {
        name: Some("Token login".into()),
        instruction: Some("Use the blue token, not the red one.".into()),
        from_server: true,
        error: None,
        fields: vec![linecon_engine::PromptField {
            text: "Verification code: ".into(),
            echo: false,
            hover: None,
        }],
    }));
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(2);
    h.state_mut().demo_files(pane);
    h.run_steps(3);
    h.get_by_label("Token login");
    h.get_by_label_contains("Use the blue token");
    h.get_by_label_contains("This text came from the server");
    h.get_by_label_contains("10.20.0.2");
}

/// The file browser shows its actions and columns without a right-click, and marks folders
/// by more than colour.
#[test]
fn the_file_browser_shows_actions_columns_and_folder_marks() {
    use egui_kittest::kittest::NodeT;
    use linecon_engine::sftp::{Attrs, DirEntry};
    let mut h = files_harness();
    h.run_steps(2);
    h.get_by_label("Upload");
    h.get_by_label("Name");
    h.get_by_label("Size");
    assert!(
        h.get_by_label("Download").accesskit_node().is_disabled(),
        "Download is on with nothing selected"
    );
    h.get_by_label("vlan.dat").click();
    h.run_steps(3);
    assert!(
        !h.get_by_label("Download").accesskit_node().is_disabled(),
        "Download is off with a file selected"
    );
    h.get_by_label("Download").click();
    h.run_steps(3);
    assert!(h.state().files_pane_busy(), "Download did not start");
    let dir = DirEntry {
        name: "backups".into(),
        attrs: Attrs {
            size: None,
            permissions: Some(0o040755),
            modified: None,
        },
    };
    assert_eq!(crate::sftp_pane::shown_name(&dir), "backups/");
}

/// The Upload button uploads the file the chooser answers with.
#[test]
fn the_upload_button_uploads_the_chosen_file() {
    let mut h = files_harness();
    let file = std::env::temp_dir().join(format!("linecon-upload-{}.txt", std::process::id()));
    std::fs::write(&file, "hello").unwrap();
    h.state_mut().choose_upload_file(&file);
    h.get_by_label("Upload").click();
    h.run_steps(4);
    let busy = h.state().files_pane_busy();
    std::fs::remove_file(&file).unwrap();
    assert!(busy, "Upload did not start an upload");
}

/// One form at a time: the next one replaces a light form, and a delete question stays.
#[test]
fn the_file_browser_shows_one_form_at_a_time() {
    let mut h = files_harness();
    h.get_by_label("New folder").click();
    h.run_steps(3);
    assert_eq!(h.state().files_forms_open(), (true, false));
    h.get_by_label("vlan.dat").click_secondary();
    h.run_steps(3);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    assert_eq!(
        h.state().files_forms_open(),
        (false, true),
        "Rename did not close New folder"
    );

    h.get_by_label("backups").click_secondary();
    h.run_steps(3);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    assert_eq!(
        h.state().files_forms_open(),
        (false, false),
        "Delete did not close Rename"
    );
    h.get_by_label("Keep");

    // The question blocks the others until it is answered.
    h.get_by_label("New folder").click();
    h.run_steps(3);
    assert_eq!(h.state().files_forms_open(), (false, false));
    h.get_by_label("Keep");
    h.get_by_label("Keep").click();
    h.run_steps(3);
    h.get_by_label("New folder").click();
    h.run_steps(3);
    assert_eq!(h.state().files_forms_open(), (true, false));
}

/// A file dropped while a delete question is open is not uploaded, and the panel says so.
#[test]
fn a_file_dropped_during_a_delete_question_gets_a_notice() {
    let dir = std::env::temp_dir().join(format!("linecon-drop-q-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("new-config.txt");
    std::fs::write(&file, "x").unwrap();
    let mut h = files_harness();
    h.get_by_label("vlan.dat").click_secondary();
    h.run_steps(3);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    h.input_mut()
        .dropped_files
        .push(std::sync::Arc::new(Dropped(file)));
    h.run_steps(3);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        h.query_by_label_contains("Answer the question above first, then drop it again.")
            .is_some(),
        "the panel gave no notice"
    );
}

/// Upload during a delete question neither replaces the question nor uploads, and says so.
#[test]
fn an_upload_chosen_during_a_delete_question_gets_a_notice() {
    let dir = std::env::temp_dir().join(format!("linecon-upload-q-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("vlan.dat");
    std::fs::write(&file, "x").unwrap();
    let mut h = files_harness();
    h.get_by_label("backups").click_secondary();
    h.run_steps(3);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    h.state_mut().choose_upload_file(&file);
    h.get_by_label("Upload").click();
    h.run_steps(4);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        h.query_by_label_contains("Replace vlan.dat on the device?")
            .is_none(),
        "the delete question was replaced by the overwrite question"
    );
    assert!(
        h.query_by_label_contains("Answer the question above first, then upload it again.")
            .is_some(),
        "the panel gave no notice"
    );
}

/// In a small window the file browser gives way, so the terminal stays usable.
#[test]
fn the_file_browser_leaves_the_terminal_room_in_a_small_window() {
    use crate::sftp_pane::SftpPane;
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = Harness::builder()
        .with_size(egui::vec2(560.0, 380.0))
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(2);
    h.state_mut()
        .demo_files(SftpPane::demo("/home/netops", Vec::new()));
    h.run_steps(4);
    let widest = h
        .state()
        .window_pane_rects_for_test(0)
        .iter()
        .map(|(_, r)| r.width())
        .fold(0.0, f32::max);
    let panes = h.state().window_pane_rects_for_test(0);
    assert!(!panes.is_empty(), "no terminal was drawn at all");
    assert!(
        widest >= 200.0,
        "the terminal is only {widest} wide: {panes:?}"
    );
}

/// A folder's menu offers Open and Download; a file's offers Download.
#[test]
fn a_folder_menu_has_open_and_download() {
    let mut h = files_harness();
    h.get_by_label("backups").click_secondary();
    h.run_steps(3);
    h.get_by_label("Open");
    // The toolbar has one Download and the open menu a second.
    assert_eq!(h.get_all_by_label("Download").count(), 2);
    h.get_by_label("Open").click();
    h.run_steps(3);
    assert!(h.state().files_pane_busy(), "Open did not list the folder");
}

/// A screen reader hears the baud rate box as "Baud rate", not as the row under it.
#[test]
fn the_baud_rate_box_is_named_baud_rate() {
    use egui_kittest::kittest::NodeT;
    let (h, _) = baud_harness();
    let boxes: Vec<String> = h
        .root()
        .children_recursive()
        .filter(|n| n.accesskit_node().role() == egui::accesskit::Role::TextInput)
        .map(|n| n.accesskit_node().label().unwrap_or_default().to_string())
        .collect();
    assert!(boxes.iter().any(|l| l == "Baud rate"), "got {boxes:?}");
    assert!(!boxes.iter().any(|l| l == "Parity"), "got {boxes:?}");
}

fn baud_harness() -> (Harness<'static, App>, Id) {
    let mut s = sample();
    let bench = session_named(&s.app, "Bench console").unwrap();
    s.app.inspect(bench);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_label("Serial").next().unwrap().click();
    h.run_steps(3);
    (h, bench)
}

fn stored_baud(h: &Harness<'_, App>, id: Id) -> Option<u32> {
    h.state()
        .config_for_test()
        .session(id)
        .unwrap()
        .settings
        .serial_baud
}

/// What the Console preset box reads, found by the preset's wording or its prompt.
fn preset_box_text(h: &Harness<'_, App>) -> String {
    use egui_kittest::kittest::NodeT;
    h.root()
        .children_recursive()
        .filter(|n| n.accesskit_node().role() == egui::accesskit::Role::ComboBox)
        .filter(|n| n.accesskit_node().label().as_deref() == Some("Console preset"))
        .map(|n| n.accesskit_node().value().unwrap_or_default().to_string())
        .next()
        .expect("the Console preset box")
}

#[test]
fn the_console_preset_box_shows_the_preset_that_matches() {
    let (h, _) = baud_harness();
    // A new serial session is 9600 8N1, which is the first preset.
    assert_eq!(preset_box_text(&h), "9600 8N1: Cisco, Juniper, Arista, HP");
}

#[test]
fn the_console_preset_box_follows_a_picked_preset_and_reads_custom_otherwise() {
    let (mut h, id) = baud_harness();
    h.get_by_label("Console preset").click();
    h.run_steps(3);
    h.get_by_label("115200 8N1: MikroTik, Ubiquiti, Linux")
        .click();
    h.run_steps(4);
    assert_eq!(stored_baud(&h, id), Some(115_200));
    assert_eq!(preset_box_text(&h), "115200 8N1: MikroTik, Ubiquiti, Linux");
    h.get_by_label("Baud rate").click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Baud rate").type_text("74880");
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(preset_box_text(&h), "Custom");
}

fn stored_serial(h: &Harness<'_, App>, id: Id) -> (Option<u8>, Option<u8>) {
    let o = &h.state().config_for_test().session(id).unwrap().settings;
    (o.serial_data_bits, o.serial_stop_half_bits)
}

/// Data bits is a row of choices like Parity, so nothing but 5 to 8 can be set.
#[test]
fn data_bits_are_chosen_from_five_to_eight() {
    let (mut h, id) = baud_harness();
    for bits in [5u8, 6, 7, 8] {
        h.get_by_label(&bits.to_string()).click();
        h.run_steps(3);
        assert_eq!(stored_serial(&h, id).0, Some(bits));
    }
    assert!(
        h.query_all_by_role_and_label(egui::accesskit::Role::TextInput, "Data bits")
            .next()
            .is_none(),
        "Data bits is still a text box"
    );
}

/// Stop bits is a row of 1, 1.5 and 2, kept as half bits (2, 3, 4) the way the engine takes them.
#[test]
fn stop_bits_can_be_one_one_and_a_half_or_two() {
    let (mut h, id) = baud_harness();
    h.get_by_label("Stop bits");
    for (text, half) in [("2", 4u8), ("1.5", 3), ("1", 2)] {
        h.get_by_label(text).click();
        h.run_steps(3);
        assert_eq!(stored_serial(&h, id).1, Some(half), "{text} stop bits");
    }
}

/// A console preset says 1 stop bit, so two stop bits no longer match it.
#[test]
fn two_stop_bits_make_the_console_preset_read_custom() {
    let (mut h, _) = baud_harness();
    h.get_by_label("2").click();
    h.run_steps(3);
    assert_eq!(preset_box_text(&h), "Custom");
}

#[test]
fn a_baud_rate_can_be_typed() {
    let (mut h, id) = baud_harness();
    h.get_by_label("Baud rate").click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Baud rate").type_text("74880");
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(stored_baud(&h, id), Some(74880));
    assert!(h.query_by_label_contains("must be").is_none());
}

#[test]
fn a_baud_rate_that_is_not_a_number_is_refused_with_a_message() {
    let (mut h, id) = baud_harness();
    for (bad, message) in [
        ("0", "The baud rate must be above zero"),
        ("fast", "Type the baud rate as a whole number, like 9600"),
    ] {
        h.get_by_label("Baud rate").click();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_label("Baud rate").type_text(bad);
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
        assert_eq!(stored_baud(&h, id), None, "{bad} was stored");
        assert!(
            h.query_by_label(message).is_some(),
            "no message for {bad:?}"
        );
    }
}

/// Text typed into the baud box and not saved belongs to its session, not to the next one opened.
#[test]
fn an_unsaved_baud_entry_does_not_follow_to_another_session() {
    let mut s = sample();
    let bench = session_named(&s.app, "Bench console").unwrap();
    let other = s
        .app
        .config_mut_for_test()
        .add_session(
            None,
            "Rack console",
            Target {
                protocol: Protocol::Serial,
                line: "/dev/ttyUSB1".into(),
                ..Default::default()
            },
        )
        .unwrap();
    s.app.inspect(bench);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_label("Serial").next().unwrap().click();
    h.run_steps(3);
    let message = "Type the baud rate as a whole number, like 9600";
    h.get_by_label("Baud rate").click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Baud rate").type_text("abc");
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(h.query_by_label(message).is_some());
    h.state_mut().inspect(other);
    h.run_steps(4);
    assert!(
        h.query_by_label("Baud rate").is_some(),
        "the Serial section is not showing for the second session"
    );
    assert!(
        h.query_by_label(message).is_none(),
        "the error from the other session is still showing"
    );
}

fn files_form_harness() -> Harness<'static, App> {
    use crate::sftp_pane::SftpPane;
    use linecon_engine::sftp::{Attrs, DirEntry};
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(2);
    h.state_mut().demo_files(SftpPane::demo(
        "/home/netops",
        vec![DirEntry {
            name: "running-config.txt".into(),
            attrs: Attrs {
                size: Some(10),
                permissions: Some(0o100644),
                modified: None,
            },
        }],
    ));
    h.run_steps(3);
    h
}

/// The row a menu, the Rename form or the Delete question is about stays marked.
#[test]
fn the_file_row_a_menu_or_form_is_about_stays_marked() {
    use egui_kittest::kittest::NodeT;
    let marked = |h: &Harness<'static, App>, name: &str| {
        h.get_by_label(name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    let mut h = files_harness();
    h.get_by_label("startup-config.txt").click_secondary();
    h.run_steps(3);
    assert!(marked(&h, "startup-config.txt"), "menu open");
    assert!(!marked(&h, "running-config.txt"));
    h.get_by_label("Delete").click();
    h.run_steps(3);
    h.get_by_label("Delete the file \"startup-config.txt\" from core-sw1? This can't be undone.");
    assert!(marked(&h, "startup-config.txt"), "question open");
    h.get_by_label("Keep").click();
    h.run_steps(3);
    assert!(!marked(&h, "startup-config.txt"), "answered");

    h.get_by_label("vlan.dat").click_secondary();
    h.run_steps(2);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    assert!(marked(&h, "vlan.dat"), "rename form open");
}

/// Opening the Delete question or the Rename form does not move the list.
#[test]
fn opening_a_file_form_does_not_move_the_list() {
    let mut h = files_harness();
    let top = |h: &Harness<'static, App>| h.get_by_label("startup-config.txt").rect().top();
    let before = top(&h);
    h.get_by_label("startup-config.txt").click_secondary();
    h.run_steps(2);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    h.get_by_label("Delete the file \"startup-config.txt\" from core-sw1? This can't be undone.");
    assert_eq!(top(&h), before, "the list moved for the question");
    h.get_by_label("Keep").click();
    h.run_steps(3);
    h.get_by_label("startup-config.txt").click_secondary();
    h.run_steps(2);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    assert_eq!(top(&h), before, "the list moved for the form");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(top(&h), before, "the list moved back");
}

#[test]
fn file_browser_new_folder_takes_the_keyboard_enter_confirms_esc_cancels() {
    let mut h = files_form_harness();
    h.get_by_label("New folder").click();
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "Folder name"),
        "the folder name field must have the keyboard"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(
        h.state().files_forms_open(),
        (false, false),
        "Esc must cancel"
    );
    h.get_by_label("New folder").click();
    h.run_steps(3);
    h.get_by_label("Folder name").type_text("logs");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().files_forms_open(),
        (false, false),
        "Enter must create and close"
    );
}

#[test]
fn file_browser_form_takes_the_keyboard_in_each_pane_that_opens_one() {
    use crate::sftp_pane::SftpPane;
    let mut h = files_form_harness();
    h.state_mut().demo_start_rename("running-config.txt");
    h.run_steps(3);
    assert!(has_keyboard(&h, "Rename running-config.txt"));
    // A second tab with its own browser and a form already open: its field takes the
    // keyboard too, even though the first pane's form had been focused.
    h.ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
    h.state_mut().add_demo_tab("edge-rtr1", None, SHOW_VERSION);
    h.state_mut()
        .demo_files(SftpPane::demo("/home/netops", Vec::new()));
    h.state_mut().demo_start_rename("startup-config.txt");
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "Rename startup-config.txt"),
        "the second pane's rename field must have the keyboard"
    );
}

#[test]
fn file_browser_rename_takes_the_keyboard_enter_confirms_esc_cancels() {
    let mut h = files_form_harness();
    h.state_mut().demo_start_rename("running-config.txt");
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "Rename running-config.txt"),
        "the rename field must have the keyboard"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(
        h.state().files_forms_open(),
        (false, false),
        "Esc must cancel"
    );
    h.state_mut().demo_start_rename("running-config.txt");
    h.run_steps(3);
    h.get_by_label("Rename running-config.txt").type_text("x");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().files_forms_open(),
        (false, false),
        "Enter must rename and close"
    );
}

const OTHER_WINDOW_NOTICE: &str = "Another linecon0 window has these settings open";

/// A window that cannot save says so across the top, with the sidebar hidden as well, and
/// its settings panel does not claim that changes are saved.
#[test]
fn a_second_window_says_plainly_that_it_cannot_save() {
    let shared = location();
    let _first = App::new(shared.clone());
    let mut second = App::new(shared);
    second.hide_sidebar_for_test();
    let mut h = harness(second);
    h.run_steps(3);
    h.get_by_label_contains(OTHER_WINDOW_NOTICE);
    h.get_by_label("Try again");
    h.state_mut().inspect_root_for_test();
    h.run_steps(3);
    assert!(h.query_by_label("Changes are saved").is_none());
    h.get_by_label("Not saved: another window has the settings");
}

/// Once the other window has closed, the second one takes over and reads the file again.
#[test]
fn a_second_window_takes_over_when_the_first_closes() {
    let shared = location();
    let mut first = App::new(shared.clone());
    first.config.add_folder(None, "from the first window");
    first.mark_dirty_for_test();
    first.save_for_test();
    let mut second = App::new(shared.clone());
    second.config.add_folder(None, "lost in the second window");
    second.mark_dirty_for_test();
    let mut h = harness(second);
    h.run_steps(2);
    h.get_by_label("Try again").click();
    h.run_steps(2);
    // Still open, so still refused.
    h.get_by_label("Try again");
    drop(first);
    h.get_by_label("Try again").click();
    h.run_steps(3);
    // With edits here, nothing is dropped until the person asks.
    assert!(h.query_by_label("Try again").is_none());
    h.get_by_label_contains("Changes made here are not saved");
    assert!(h
        .state()
        .config_has_folder_for_test("lost in the second window"));
    h.get_by_label("Reload settings").click();
    h.run_steps(3);
    assert!(h.query_by_label("Reload settings").is_none());
    assert!(!h
        .state()
        .config_has_folder_for_test("lost in the second window"));
    h.state_mut().mark_dirty_for_test();
    h.state_mut().save_for_test();
    let saved = std::fs::read_to_string(shared.config_file()).unwrap();
    assert!(saved.contains("from the first window"));
    assert!(!saved.contains("lost in the second window"));
}

#[test]
fn notices_with_a_count_of_one_use_the_singular() {
    let bundle = r#"format = "linecon-sessions-1"

[[nodes]]
kind = "session"
id = 2
name = "sw1"
[nodes.target]
protocol = "ssh"
host = "sw1.example"
"#;
    let mut app = App::new(location());
    app.import_bundle_for_test(bundle);
    let info = app.info_for_test().unwrap().to_string();
    assert!(
        info.starts_with("Imported 1 session and 0 logins."),
        "{info}"
    );

    let mut app = App::new(location());
    app.import_snippets_for_test(vec![linecon_config::Snippet {
        name: "one".into(),
        text: "show version".into(),
    }]);
    assert_eq!(app.info_for_test(), Some("Added 1 snippet"));
}

fn snippet(name: &str) -> linecon_config::Snippet {
    linecon_config::Snippet {
        name: name.into(),
        text: "show version".into(),
    }
}

fn hover(h: &mut egui_kittest::Harness<'_, App>, path: Option<&str>) {
    h.input_mut().hovered_files.push(egui::HoveredFile {
        path: path.map(std::path::PathBuf::from),
        mime: String::new(),
    });
    h.run_steps(3);
}

#[test]
fn a_file_held_over_the_window_says_what_a_drop_will_do() {
    let mut h = harness(App::new(location()));
    h.run();
    assert!(h.query_by_label_contains("Drop").is_none());
    hover(&mut h, Some("/home/sam/notes.txt"));
    assert!(h.query_by_label("Can't use this file here").is_some());
    h.input_mut().hovered_files.clear();
    h.run_steps(3);
    assert!(
        h.query_by_label("Can't use this file here").is_none(),
        "the hint stayed after the drag left"
    );

    let mut h = harness(App::new(location()));
    h.run();
    hover(&mut h, Some("/home/sam/sessions.toml"));
    assert!(h
        .query_by_label("Import sessions or add snippets")
        .is_some());

    let mut h = harness(App::new(location()));
    h.run();
    hover(&mut h, Some("/home/sam/Dracula.itermcolors"));
    assert!(h.query_by_label("Use as colour scheme").is_some());

    let mut h = harness(App::new(location()));
    h.run();
    hover(&mut h, None);
    assert!(h.query_by_label("Drop to import or upload").is_some());
}

/// With nothing edited, the second window takes over on its own, and says so even with the
/// sidebar hidden.
#[test]
fn a_second_window_without_edits_takes_over_and_says_so() {
    let shared = location();
    let first = App::new(shared.clone());
    let mut second = App::new(shared);
    second.hide_sidebar_for_test();
    let mut h = harness(second);
    h.run_steps(2);
    drop(first);
    h.get_by_label("Try again").click();
    h.run_steps(3);
    h.get_by_label_contains("The other window has closed");
    h.get_by_label("Dismiss").click();
    h.run_steps(2);
    assert!(h
        .query_by_label_contains("The other window has closed")
        .is_none());
}

const DAMAGED: &str = "[[folders\nname = \"x\"\n";

fn damaged_location() -> ConfigLocation {
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    std::fs::write(place.config_file(), DAMAGED).unwrap();
    place
}

/// A file with a mistake in it must not look like a first run, and must say what to do.
#[test]
fn a_damaged_settings_file_is_explained_not_shown_as_a_first_run() {
    let place = damaged_location();
    let mut h = harness(App::new(place.clone()));
    h.run_steps(3);
    h.get_by_label_contains("Your settings file could not be read");
    h.get_by_label_contains("They are still in the file");
    let file = place.config_file();
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    h.get_by_label(&format!("{name}, line 1, column 10"));
    h.get_by_label_contains("unclosed array table");
    h.get_by_label("Open file");
    h.get_by_label("Show in folder");
    h.get_by_label("Try again");
    assert!(h.query_by_label("No saved sessions yet.").is_none());
    h.get_by_label("Show in folder").click();
    h.run_steps(2);
    assert_eq!(h.state().revealed_for_test(), Some(place.dir.clone()));
    h.get_by_label("Open file").click();
    h.run_steps(2);
    assert_eq!(h.state().revealed_for_test(), Some(place.config_file()));
}

#[test]
fn try_again_reads_a_repaired_settings_file() {
    let place = damaged_location();
    let mut h = harness(App::new(place.clone()));
    h.run_steps(3);
    let mut fixed = App::new(location());
    fixed.config.add_folder(None, "back");
    linecon_config::save(&place.config_file(), &fixed.config).unwrap();
    h.get_by_label("Try again").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("could not be read").is_none());
    assert!(h.state().config_has_folder_for_test("back"));
    // And saving works again.
    assert!(h.state().can_save_for_test());
}

#[test]
fn a_bad_jump_host_port_is_explained_in_a_sentence() {
    let s = sample();
    let id = s.core_sw;
    let mut app = s.app;
    app.inspect(id);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_all_by_label("SSH").next().unwrap().click();
    h.run_steps(3);
    h.get_by_label("Jump host").click();
    h.run_steps(2);
    h.get_by_label("Jump host").type_text("bastion.example:22x");
    h.run_steps(3);
    h.get_by_label("The port must be a number from 1 to 65535.");
}

fn serial_session(line: &str) -> (Sample, Id) {
    let mut s = sample();
    let id = s
        .app
        .config
        .add_session(
            None,
            "console",
            Target {
                protocol: linecon_config::Protocol::Serial,
                line: line.into(),
                ..Default::default()
            },
        )
        .unwrap();
    (s, id)
}

fn port(name: &str, label: &str) -> crate::serial_ports::PortInfo {
    crate::serial_ports::PortInfo {
        name: name.into(),
        label: label.into(),
    }
}

#[test]
fn a_snippet_export_says_what_was_counted_and_where_it_went() {
    let dir = std::env::temp_dir().join(format!("linecon-snipx-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = App::new(location());
    app.import_snippets_for_test(vec![snippet("a"), snippet("b"), snippet("c")]);
    app.export_snippets_to_for_test(&dir.join("linecon-snippets.toml"));
    let dir_name = dir.file_name().unwrap().to_str().unwrap().to_string();
    assert_eq!(
        app.info_for_test(),
        Some(format!("Exported 3 snippets to linecon-snippets.toml in {dir_name}").as_str())
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn exporting_sessions_writes_to_the_path_the_save_dialog_answers() {
    let dir = std::env::temp_dir().join(format!("linecon-sessx-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mine.toml");
    let mut app = App::new(location());
    app.choose_export_path_for_test(&path);
    app.export_sessions_for_test(false);
    assert!(path.is_file(), "the chosen file is written");
    assert_eq!(
        app.info_for_test(),
        Some(format!("Exported to {}", path.display()).as_str())
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancelling_the_export_dialog_writes_nothing_and_says_nothing() {
    let mut app = App::new(location());
    app.export_sessions_for_test(false);
    assert_eq!(app.info_for_test(), None);
    assert_eq!(app.error_for_test(), None);
    app.import_snippets_for_test(vec![snippet("a")]);
    let before = app.info_for_test().map(str::to_string);
    app.export_snippets_for_test();
    assert_eq!(app.info_for_test().map(str::to_string), before);
    assert_eq!(app.error_for_test(), None);
}

#[test]
fn a_failed_snippet_export_says_what_failed_and_where() {
    let dir = std::env::temp_dir().join(format!("linecon-snipx-missing-{}", std::process::id()));
    let mut app = App::new(location());
    app.import_snippets_for_test(vec![snippet("a")]);
    app.export_snippets_to_for_test(&dir.join("linecon-snippets.toml"));
    let error = app.error_for_test().unwrap().to_string();
    assert!(
        error.starts_with("Could not export snippets to "),
        "{error}"
    );
    assert!(error.contains("linecon-snippets.toml"), "{error}");
    assert!(!error.contains("os error"), "{error}");
}

#[test]
fn exporting_no_snippets_is_a_notice_and_the_menu_item_is_hidden() {
    let dir = std::env::temp_dir();
    let mut app = App::new(location());
    assert!(!app
        .palette_labels_for_test()
        .contains(&"Export snippets to a file".to_string()));
    app.export_snippets_to_for_test(&dir.join("linecon-snippets.toml"));
    assert_eq!(app.error_for_test(), None, "nothing went wrong");
    assert_eq!(app.info_for_test(), Some("No snippets here to export."));
    app.import_snippets_for_test(vec![snippet("a")]);
    assert!(app
        .palette_labels_for_test()
        .contains(&"Export snippets to a file".to_string()));
}

#[test]
fn an_import_from_another_program_says_what_was_counted() {
    let dir = std::env::temp_dir().join(format!("linecon-impcount-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config");
    std::fs::write(&file, "Host sw7\n  HostName 10.7.7.7\n  User ops\n").unwrap();
    let mut app = App::new(location());
    app.import_for_test(&file);
    assert_eq!(
        app.info_for_test(),
        Some("Imported 1 session from SSH config")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn serial_settings_say_when_no_adapter_is_found() {
    crate::serial_ports::set_ports_for_test(Some(Vec::new()));
    let (mut s, id) = serial_session("");
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("No serial adapters found. Plug one in, or type the device name.");
}

#[test]
fn serial_settings_do_not_call_an_adapter_missing_before_they_have_looked() {
    crate::serial_ports::set_ports_for_test(None);
    let (mut s, id) = serial_session("/dev/ttyUSB0");
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Looking for serial adapters…");
    for wrong in ["No serial adapters found", "is not plugged in"] {
        assert!(h.query_by_label_contains(wrong).is_none(), "{wrong}");
    }
}

#[test]
fn serial_settings_say_when_the_saved_adapter_is_unplugged() {
    crate::serial_ports::set_ports_for_test(Some(vec![port(
        "/dev/ttyUSB1",
        "FTDI FT232R, /dev/ttyUSB1",
    )]));
    let (mut s, id) = serial_session("/dev/ttyUSB0");
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("/dev/ttyUSB0 is not plugged in.");
    assert!(h
        .query_by_label("No serial adapters found. Plug one in, or type the device name.")
        .is_none());
    // Adapters stay offered, with what they are.
    h.get_by_label("FTDI FT232R, /dev/ttyUSB1");
}

#[test]
fn serial_settings_stay_quiet_when_the_adapter_is_there() {
    crate::serial_ports::set_ports_for_test(Some(vec![port("/dev/ttyUSB0", "/dev/ttyUSB0")]));
    let (mut s, id) = serial_session("/dev/ttyUSB0");
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h
        .query_by_label("/dev/ttyUSB0 is not plugged in.")
        .is_none());
}

#[test]
fn choosing_a_described_adapter_saves_the_device_name() {
    crate::serial_ports::set_ports_for_test(Some(vec![
        port("/dev/ttyUSB0", "FTDI FT232R, /dev/ttyUSB0"),
        port("/dev/ttyUSB1", "Prolific PL2303, /dev/ttyUSB1"),
    ]));
    let (mut s, id) = serial_session("");
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Prolific PL2303, /dev/ttyUSB1").click();
    h.run_steps(3);
    let saved = h
        .state_mut()
        .config
        .session(id)
        .unwrap()
        .target
        .line
        .clone();
    assert_eq!(saved, "/dev/ttyUSB1");
}

fn closed_serial_tab(app: &mut App, reason: &str) {
    app.add_demo_tab("console", None, b"");
    app.demo_closed_reason(reason);
}

#[test]
fn a_missing_serial_port_says_so_and_offers_the_others() {
    crate::serial_ports::set_ports_for_test(Some(vec![port("/dev/ttyUSB1", "FTDI, /dev/ttyUSB1")]));
    let mut s = sample();
    closed_serial_tab(
        &mut s.app,
        "unable to open connection: Opening serial port '/dev/ttyUSB7': No such file or directory",
    );
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("/dev/ttyUSB7 is not connected. Plug the adapter in and try again.");
    // The system text stays as a second line.
    h.get_by_label(
        "unable to open connection: Opening serial port '/dev/ttyUSB7': No such file or directory",
    );
    h.get_by_label("Try again");
    h.get_by_label("Use /dev/ttyUSB1 instead").click();
    h.run_steps(3);
    assert_eq!(
        h.state_mut().focused_serial_line_for_test().as_deref(),
        Some("/dev/ttyUSB1")
    );
}

#[test]
fn a_serial_port_without_access_or_in_use_says_what_to_do() {
    crate::serial_ports::set_ports_for_test(Some(Vec::new()));
    let mut s = sample();
    closed_serial_tab(
        &mut s.app,
        "unable to open connection: Opening serial port '/dev/ttyUSB0': Permission denied",
    );
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h
        .query_by_label_contains("You don't have access to /dev/ttyUSB0")
        .is_some());
    assert!(h.query_by_label_contains("dialout or uucp").is_some());
    h.state_mut()
        .demo_closed_reason("unable to open connection: Opening 'COM3': Access is denied.");
    h.run_steps(3);
    h.get_by_label("COM3 is in use by another program. Close it there and try again.");
}

/// The View menu says where the sessions are, and greys the sidebar items when it is the window.
#[test]
fn the_view_menu_shows_and_follows_where_sessions_live() {
    if cfg!(target_os = "macos") {
        return; // native there; the marks need the native menu work
    }
    use egui_kittest::kittest::NodeT;
    let mut s = sample();
    s.app.config.use_session_manager = true;
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("View").click();
    h.run_steps(3);
    let window = h.get_by_label_contains("Sessions in Separate Window");
    assert_eq!(
        window.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    let side = h.get_by_label_contains("Sessions in Sidebar");
    assert_ne!(
        side.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    assert!(menu_item_state(&h, "Sidebar ").1);
    assert!(h
        .get_by_label_contains("Focus Sidebar")
        .accesskit_node()
        .is_disabled());
    assert!(!h
        .get_by_label_contains("Session Manager")
        .accesskit_node()
        .is_disabled());
    h.get_by_label_contains("Sessions in Sidebar").click();
    h.run_steps(3);
    h.get_by_label("View").click();
    h.run_steps(3);
    assert!(!menu_item_state(&h, "Sidebar ").1);
    assert!(!h
        .get_by_label_contains("Focus Sidebar")
        .accesskit_node()
        .is_disabled());
    let side = h.get_by_label_contains("Sessions in Sidebar");
    assert_eq!(
        side.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
}

/// Next Tab, Next Pane, Previous Pane and Copy are greyed when they could do nothing (#173).
#[test]
fn navigation_and_copy_items_are_greyed_when_they_cannot_act() {
    if cfg!(target_os = "macos") {
        return; // native there
    }
    use egui_kittest::kittest::NodeT;
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let open = |h: &mut Harness<'_, App>, menu: &str| {
        h.get_by_label(menu).click();
        h.run_steps(3);
    };
    let close = |h: &mut Harness<'_, App>| {
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
    };
    let disabled = |h: &Harness<'_, App>, label: &str| {
        h.get_by_label_contains(label)
            .accesskit_node()
            .is_disabled()
    };
    open(&mut h, "Session");
    assert!(disabled(&h, "Next Tab"), "no tabs");
    close(&mut h);
    open(&mut h, "Edit");
    assert!(disabled(&h, "Copy"), "no session");
    close(&mut h);

    h.state_mut().add_demo_tab("lab", None, b"hello");
    h.run_steps(3);
    open(&mut h, "Session");
    assert!(disabled(&h, "Next Tab"), "one tab");
    assert!(disabled(&h, "Next Pane"), "one pane");
    assert!(disabled(&h, "Previous Pane"), "one pane");
    close(&mut h);
    open(&mut h, "Edit");
    assert!(!disabled(&h, "Copy"), "a session is open");
    close(&mut h);

    h.state_mut().add_demo_tab("lab2", None, b"hello");
    h.run_steps(3);
    open(&mut h, "Session");
    assert!(!disabled(&h, "Next Tab"), "two tabs");
    close(&mut h);

    h.state_mut().split_demo(b"hello");
    h.run_steps(3);
    open(&mut h, "Session");
    assert!(!disabled(&h, "Next Pane"), "two panes");
    assert!(!disabled(&h, "Previous Pane"), "two panes");
}

/// Menu items that need a session are greyed out until there is one, and the file browser
/// stays greyed for a session that is not SSH.
#[test]
fn session_menu_items_are_greyed_without_a_session() {
    if cfg!(target_os = "macos") {
        return; // native there
    }
    use egui_kittest::kittest::NodeT;
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let disabled = |h: &Harness<'_, App>, label: &str| {
        h.get_by_label_contains(label)
            .accesskit_node()
            .is_disabled()
    };
    h.get_by_label("Session").click();
    h.run_steps(3);
    for label in [
        "Reconnect",
        "Disconnect",
        "Send Break",
        "Log Session",
        "Split Right",
    ] {
        assert!(
            disabled(&h, label),
            "{label} should be greyed with no session"
        );
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("Edit").click();
    h.run_steps(3);
    assert!(disabled(&h, "Find"));
    assert!(disabled(&h, "Select All"));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("View").click();
    h.run_steps(3);
    assert!(disabled(&h, "File Browser"));
    assert!(!disabled(&h, "Session Settings"));
    h.key_press(egui::Key::Escape);
    h.state_mut().add_demo_tab("lab", None, b"hello");
    h.run_steps(3);
    h.get_by_label("Session").click();
    h.run_steps(3);
    for label in [
        "Reconnect",
        "Disconnect",
        "Send Break",
        "Log Session",
        "Split Right",
    ] {
        assert!(!disabled(&h, label), "{label} should work with a session");
    }

    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("Edit").click();
    h.run_steps(3);
    assert!(!disabled(&h, "Find"));
    assert!(!disabled(&h, "Select All"));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("View").click();
    h.run_steps(3);
    assert!(disabled(&h, "File Browser"), "the demo session is not SSH");
}

/// On and off items carry a mark while they are on.
#[test]
fn on_off_menu_items_show_their_state() {
    if cfg!(target_os = "macos") {
        return; // native there
    }
    use crate::app::Command;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        use std::io::Write;
        let (mut stream, _) = listener.accept().unwrap();
        while let Ok(data) = rx.recv() {
            if stream.write_all(&data).is_err() {
                break;
            }
        }
    });
    let mut app = App::new(location());
    app.config.settings.log_name = Some("%H/test-%P".into());
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut()
        .quick_open_unlogged(&format!("raw://127.0.0.1:{port}"));
    tx.send(b"hello\r\n".to_vec()).unwrap();
    wait_for_screen(&mut h, "hello", std::time::Duration::from_secs(20));
    let on = |h: &Harness<'_, App>, label: &str| menu_item_state(h, label).0;
    h.get_by_label("View").click();
    h.run_steps(3);
    assert!(on(&h, "Sidebar "), "the sidebar starts open");
    h.key_press(egui::Key::Escape);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, Command::ToggleSidebar);
    h.run_steps(3);
    h.get_by_label("View").click();
    h.run_steps(3);
    assert!(!on(&h, "Sidebar "), "closed now");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("Session").click();
    h.run_steps(3);
    assert!(!on(&h, "Log Session"), "not logging yet");
    h.key_press(egui::Key::Escape);
    h.state_mut()
        .run_command_for_test(&ctx, Command::ToggleLogging);
    h.run_steps(3);
    h.get_by_label("Session").click();
    h.run_steps(3);
    assert!(on(&h, "Log Session"), "logging now");
}

/// An item that is on gets a check mark in the left gutter, and its row is
/// not filled: a filled row never means "on". Both rows' text lines up.
#[test]
fn a_checked_menu_item_has_a_check_and_no_filled_row() {
    use egui_kittest::kittest::{NodeT, Queryable};
    if cfg!(target_os = "macos") {
        return; // native there
    }
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.get_by_label("View").click();
    h.run_steps(3);
    // Only look at the pointer-free state, so no row is hovered.
    h.input_mut().events.push(egui::Event::PointerGone);
    h.run_steps(2);
    let rect_of = |h: &Harness<'_, App>, label: &str| {
        let mut found = h.query_all_by_label_contains(label).filter(|n| {
            n.accesskit_node()
                .label()
                .is_some_and(|l| l.starts_with(label))
        });
        found.next().expect("no such item").rect()
    };
    let on = rect_of(&h, "Sessions in Sidebar");
    let off = rect_of(&h, "Sessions in Separate Window");
    assert!(menu_item_state(&h, "Sessions in Sidebar").0);
    assert!(!menu_item_state(&h, "Sessions in Separate Window").0);
    assert_eq!(on.left(), off.left(), "rows start at the same place");

    // What was painted this frame, read from the shapes (no GPU needed).
    fn flatten(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| flatten(s, out)),
            other => out.push(other.clone()),
        }
    }
    let mut shapes = Vec::new();
    for clipped in &h.output().shapes {
        flatten(&clipped.shape, &mut shapes);
    }
    // A filled box that is about one row tall and overlaps the row: a selected or hovered fill.
    let fills = |row: egui::Rect| {
        shapes
            .iter()
            .filter(|s| match s {
                egui::Shape::Rect(r) => {
                    r.fill != egui::Color32::TRANSPARENT
                        && r.rect.intersects(row)
                        && r.rect.height() < row.height() * 2.0
                }
                _ => false,
            })
            .count()
    };
    // A stroke inside the gutter, at the left end of the row.
    let marks = |row: egui::Rect| {
        let gutter =
            egui::Rect::from_min_size(row.left_top(), egui::vec2(row.height() + 8.0, row.height()));
        shapes
            .iter()
            .filter(|s| match s {
                egui::Shape::LineSegment { points, .. } => {
                    points.iter().all(|p| gutter.contains(*p))
                }
                _ => false,
            })
            .count()
    };
    assert_eq!(fills(on), fills(off), "the checked row is filled");
    assert_eq!(marks(off), 0, "the unchecked row has a mark");
    assert!(marks(on) >= 2, "no check mark in the gutter");
}

/// Every item of the native menus, in order.
fn native_items() -> Vec<crate::app::NativeItem> {
    crate::app::native_menu_items(true, true)
        .into_iter()
        .flat_map(|(_, items)| items)
        .flatten()
        .collect()
}

/// Current Macs call the ⌘, item "Settings…". Elsewhere it is "Global settings…", the name the
/// sidebar and the palette use (#139).
#[test]
fn the_global_settings_item_is_named_settings_on_macos() {
    let labels: Vec<String> = native_items().into_iter().map(|item| item.label).collect();
    let (wanted, old) = if cfg!(target_os = "macos") {
        ("Settings…", "Preferences…")
    } else {
        ("Global settings…", "Settings…")
    };
    assert!(
        labels.iter().any(|l| l == wanted),
        "no {wanted:?} in {labels:?}"
    );
    assert!(!labels.iter().any(|l| l == old), "{old:?} is still there");
}

/// Global settings has had two names, so the palette finds it by either.
#[test]
fn the_palette_finds_global_settings_as_settings_or_preferences() {
    for query in ["settings", "preferences", "prefer"] {
        let mut h = harness(App::new(location()));
        h.run_steps(3);
        h.state_mut().open_palette(query);
        h.run_steps(3);
        assert!(
            h.query_by_label("Global settings").is_some(),
            "{query:?} does not find Global settings"
        );
    }
}

/// The macOS menu makes check items of exactly those the window's menus can mark, so a mark
/// shown in one shows in the other.
#[test]
fn native_menu_makes_check_items_of_the_items_that_carry_a_mark() {
    let items = native_items();
    let check = |label: &str| {
        items
            .iter()
            .find(|item| item.label == label)
            .unwrap_or_else(|| panic!("no native item {label:?}"))
            .check
    };
    for label in [
        "Log Session",
        "Sidebar",
        "Sessions in Sidebar",
        "Sessions in Separate Window",
    ] {
        assert!(check(label), "{label} should be a check item");
    }
    // Send Break leaves its key to the window, so its item names the shortcut instead.
    let send_break = if cfg!(target_os = "macos") {
        "Send Break (⌘J)"
    } else {
        "Send Break (Ctrl+Shift+J)"
    };
    for label in [send_break, "Reconnect", "New Tab", "Session Manager"] {
        assert!(!check(label), "{label} should be a plain item");
    }
}

/// The macOS menu greys and marks its items from the same answers as the window's menus.
#[test]
fn native_menu_state_follows_the_app() {
    use crate::app::Command;
    // Building the items lists their commands, the same list each time.
    let items = native_items();
    let all = crate::native_menu::COMMANDS.lock().unwrap().clone();
    assert_eq!(all.len(), items.len());
    // Nothing the app marks may land on an item that cannot show a mark.
    let marks_fit = |app: &App| {
        for (command, item) in all.iter().zip(&items) {
            let state = app.native_item_state(command);
            assert!(
                item.check || !state.checked,
                "{} is marked but plain",
                item.label
            );
        }
    };

    let mut app = App::new(location());
    let state = |app: &App, command: Command| app.native_item_state(&command);
    assert!(!state(&app, Command::SendBreak).enabled, "no session yet");
    assert!(
        !state(&app, Command::ToggleLogging).enabled,
        "no session yet"
    );
    assert!(state(&app, Command::NewTab).enabled);
    assert!(
        state(&app, Command::ToggleSidebar).checked,
        "the sidebar starts open"
    );
    assert!(state(&app, Command::ShowSessionsInSidebar).checked);
    assert!(!state(&app, Command::ShowSessionsInWindow).checked);
    marks_fit(&app);

    app.add_demo_tab("lab", None, b"hello");
    assert!(state(&app, Command::SendBreak).enabled, "a session is open");
    assert!(
        state(&app, Command::ToggleLogging).enabled,
        "a session is open"
    );
    marks_fit(&app);

    app.config.use_session_manager = true;
    assert!(
        !state(&app, Command::ToggleSidebar).enabled,
        "sessions are in the window"
    );
    assert!(!state(&app, Command::ToggleSidebar).checked);
    assert!(state(&app, Command::ShowSessionsInWindow).checked);
    assert!(!state(&app, Command::ShowSessionsInSidebar).checked);
    marks_fit(&app);
}

#[test]
fn overlays_open_in_the_window_in_front() {
    let mut h = harness(two_tabs());
    h.run_steps(3);
    tear_off_by_menu(&mut h, "bravo");
    h.run_steps(2);
    assert_eq!(h.state().front_window_for_test(), 1);
    h.state_mut().open_palette("");
    h.run_steps(3);
    assert!(h.state().palette_open_for_test());
    assert_eq!(h.state().overlay_window_for_test(), Some(1));
    // Back in front, the main window draws them again.
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(3);
    assert_eq!(h.state().overlay_window_for_test(), Some(0));
}

/// The control a row's label names, found by its role.
fn row_control<'a>(
    h: &'a Harness<'static, App>,
    role: egui::accesskit::Role,
    label: &'a str,
) -> egui_kittest::Node<'a> {
    use egui_kittest::kittest::By;
    h.get(By::new().role(role).label(label))
}

/// The "×" on the same line as a row's label, which stops the override.
fn clear_button_of_row<'a>(h: &'a Harness<'static, App>, label: &'a str) -> egui_kittest::Node<'a> {
    use egui_kittest::kittest::NodeT;
    let y = |n: &egui_kittest::Node<'_>| {
        let r = n.accesskit_node().bounding_box().unwrap();
        (r.y0 + r.y1) / 2.0
    };
    let row = h.get(egui_kittest::kittest::By::new().predicate(move |n| {
        n.role() == egui::accesskit::Role::Label
            && (n.label().as_deref() == Some(label) || n.value().as_deref() == Some(label))
    }));
    let at = y(&row);
    h.get_all_by_label("×")
        .find(|n| (y(n) - at).abs() < 8.0)
        .expect("a × on the row")
}

/// The settings editor must write exactly the file today's editor writes. The expected
/// text here is fixed: a change to it means old versions may not read new files.
#[test]
fn sheet_edits_write_the_same_file() {
    use egui::accesskit::Role;
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);

    row_control(&h, Role::TextInput, "Name").focus();
    h.run_steps(2);
    row_control(&h, Role::TextInput, "Name").type_text("core-sw1-lab");
    h.run_steps(2);
    row_control(&h, Role::TextInput, "Host").focus();
    h.run_steps(2);
    row_control(&h, Role::TextInput, "Host").type_text("10.20.0.9");
    h.run_steps(2);

    h.get_by_label("Terminal").click();
    h.run_steps(3);
    row_control(&h, Role::ComboBox, "Theme").click();
    h.run_steps(3);
    h.get_by_label("Nord").click();
    h.run_steps(3);
    assert_eq!(
        h.state()
            .config
            .session(id)
            .unwrap()
            .settings
            .theme
            .as_deref(),
        Some("Nord")
    );

    h.get_by_label("Logging").click();
    h.run_steps(3);
    row_control(&h, Role::CheckBox, "Session logging").click();
    h.run_steps(3);

    h.get_by_label("SSH").click();
    h.run_steps(3);
    row_control(&h, Role::MultilineTextInput, "Port forwards").focus();
    h.run_steps(2);
    row_control(&h, Role::MultilineTextInput, "Port forwards").type_text("L8080 localhost:80");
    h.run_steps(3);

    h.get_by_label("Terminal").click();
    h.run_steps(3);
    clear_button_of_row(&h, "Theme").click();
    h.run_steps(3);
    assert_eq!(h.state().config.session(id).unwrap().settings.theme, None);

    h.state_mut().save_for_test();
    let saved = std::fs::read_to_string(h.state().config_file_for_test()).unwrap();
    let expected = r#"appearance = "auto"
next_id = 11

[settings]

[[nodes]]
kind = "folder"
id = 1
name = "Datacenter"
collapsed = false

[nodes.settings]
theme = "Tokyo Night"

[[nodes.children]]
kind = "folder"
id = 2
name = "Core switches"
collapsed = false

[nodes.children.settings]
legacy_algorithms = true

[[nodes.children.children]]
kind = "session"
id = 3
name = "core-sw1-lab"

[nodes.children.children.target]
protocol = "ssh"
host = "10.20.0.9"

[nodes.children.children.settings]
port_forwards = ["L8080 localhost:80"]
logging = false

[[nodes.children.children]]
kind = "session"
id = 4
name = "core-sw2"

[nodes.children.children.target]
protocol = "ssh"
host = "10.20.0.3"

[nodes.children.children.settings]

[[nodes.children]]
kind = "folder"
id = 5
name = "Edge"
collapsed = false

[nodes.children.settings]

[[nodes.children.children]]
kind = "session"
id = 6
name = "edge-rtr1"

[nodes.children.children.target]
protocol = "ssh"
host = "10.20.1.1"

[nodes.children.children.settings]

[[nodes]]
kind = "folder"
id = 7
name = "Branch office"
collapsed = false

[nodes.settings]

[[nodes.children]]
kind = "session"
id = 8
name = "br-sw1"

[nodes.children.target]
protocol = "ssh"
host = "172.16.4.2"

[nodes.children.settings]

[[nodes.children]]
kind = "session"
id = 9
name = "console-server"

[nodes.children.target]
protocol = "telnet"
host = "172.16.4.9"
port = 2003

[nodes.children.settings]

[[nodes]]
kind = "session"
id = 10
name = "Bench console"

[nodes.target]
protocol = "serial"
host = ""
line = "/dev/ttyUSB0"

[nodes.settings]
"#;
    assert_eq!(saved, expected, "the saved file changed:\n{saved}");
}

/// Opening the settings must not take room from the terminal, so the device never sees a
/// resize.
#[test]
fn sheet_does_not_resize_the_terminal() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(3);
    let before = h.state().focused_size_for_test();
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::SessionSettings);
    h.run_steps(4);
    assert!(h.state().settings_open_for_test().is_some(), "never opened");
    let open = h.state().focused_size_for_test();
    assert_eq!(before, open, "opening the settings resized the terminal");
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert_eq!(h.state().settings_open_for_test(), None, "never closed");
    let after = h.state().focused_size_for_test();
    assert_eq!(before, after, "closing the settings resized the terminal");
}

/// A device on a local port that hands back each read, after an empty one on connect.
fn recording_peer() -> (u16, std::sync::mpsc::Receiver<Vec<u8>>) {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        tx.send(Vec::new()).unwrap();
        let mut buf = [0u8; 64];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    (port, rx)
}

/// A saved raw session on a recording peer, opened in a tab and connected.
fn open_recorded_session() -> (
    Harness<'static, App>,
    Id,
    std::sync::mpsc::Receiver<Vec<u8>>,
) {
    let (port, rx) = recording_peer();
    let mut app = App::new(location());
    let id = app
        .config
        .add_session(
            None,
            "bench",
            Target {
                protocol: Protocol::Raw,
                host: "127.0.0.1".into(),
                port: Some(port),
                line: String::new(),
            },
        )
        .unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut().open_saved_for_test(id);
    let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(20));
    while rx.try_recv().is_err() {
        assert!(patience.left(), "never connected");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
    while std::time::Instant::now() < until {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    (h, id, rx)
}

/// Everything the device received in the next half second.
fn received(h: &mut Harness<'static, App>, rx: &std::sync::mpsc::Receiver<Vec<u8>>) -> Vec<u8> {
    let mut got = Vec::new();
    let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < until {
        h.step();
        while let Ok(bytes) = rx.try_recv() {
            got.extend(bytes);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    got
}

/// What the device gets, waiting as long as a busy machine needs for `want` bytes.
fn received_until(
    h: &mut Harness<'static, App>,
    rx: &std::sync::mpsc::Receiver<Vec<u8>>,
    want: usize,
) -> Vec<u8> {
    let mut got = Vec::new();
    let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(10));
    while got.len() < want && patience.left() {
        h.step();
        while let Ok(bytes) = rx.try_recv() {
            got.extend(bytes);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Anything more that was on its way, too.
    got.extend(received(h, rx));
    got
}

fn open_session_settings(h: &mut Harness<'static, App>) {
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::SessionSettings);
    h.run_steps(4);
}

#[test]
fn sheet_opens_over_the_window() {
    use egui::accesskit::Role;
    let mut s = sample();
    let id = s.core_sw;
    s.app.add_demo_tab("core-sw1", Some(id), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(3);
    open_session_settings(&mut h);
    assert_eq!(h.state().settings_open_for_test(), Some(Some(id)));
    {
        use egui_kittest::kittest::NodeT;
        let name = row_control(&h, Role::TextInput, "Name");
        assert_eq!(name.value().as_deref(), Some("core-sw1"));
        assert!(
            name.accesskit_node().is_focused(),
            "the Name field has no keyboard"
        );
    }
    let ctx = h.ctx.clone();
    let rect = h
        .state()
        .settings_sheet_rect_for_test(&ctx)
        .expect("no sheet");
    // Centred in the window below the menu bar (#108).
    let below = App::below_menus_for_test(&ctx);
    assert_eq!(below.width(), 1180.0);
    // macOS has no menu bar in the window.
    assert!(cfg!(target_os = "macos") || below.top() > 0.0, "{below:?}");
    assert!(
        (rect.center() - below.center()).length() <= 1.0,
        "not centred below the menus {below:?}: {rect:?}"
    );
    assert!(
        rect.width() <= 760.0 + 1.0 && rect.height() <= 560.0 + 1.0,
        "{rect:?}"
    );
    screenshot(&mut h, "settings-sheet");
}

#[test]
fn sheet_saves_as_you_type() {
    use egui::accesskit::Role;
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Changes are saved as you type");
    row_control(&h, Role::TextInput, "Name").focus();
    h.run_steps(2);
    row_control(&h, Role::TextInput, "Name").type_text("core-sw1-lab");
    h.run_steps(3);
    h.get_by_label("Saving…");
    assert_eq!(h.state().config.session(id).unwrap().name, "core-sw1-lab");
    // The sidebar row behind the sheet shows the new name too.
    assert!(h.query_all_by_label("core-sw1-lab").count() >= 2);
}

#[test]
fn sheet_closes_four_ways() {
    let s = sample();
    let id = s.core_sw;
    let mut h = harness(s.app);
    h.run_steps(3);
    let open = |h: &mut Harness<'static, App>| {
        h.state_mut().inspect(id);
        h.run_steps(4);
        assert_eq!(h.state().settings_open_for_test(), Some(Some(id)));
    };

    open(&mut h);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None, "Esc");

    open(&mut h);
    h.get_by_label("Done").click();
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None, "Done");

    open(&mut h);
    h.get_by_label("Close settings").click();
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None, "the close button");

    open(&mut h);
    let ctx = h.ctx.clone();
    let rect = h.state().settings_sheet_rect_for_test(&ctx).unwrap();
    let outside = egui::pos2(rect.left() / 2.0, rect.top() / 2.0);
    h.event(egui::Event::PointerMoved(outside));
    h.event(egui::Event::PointerButton {
        pos: outside,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.event(egui::Event::PointerButton {
        pos: outside,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None, "a click outside");
}

#[test]
fn sheet_esc_closes_an_open_list_first() {
    use egui::accesskit::Role;
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    row_control(&h, Role::ComboBox, "Theme").click();
    h.run_steps(3);
    h.get_by_label("Nord");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Nord").is_none(), "the list is still open");
    assert_eq!(h.state().settings_open_for_test(), Some(Some(id)));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None);
}

#[test]
fn sheet_connect_saves_closes_and_opens() {
    use egui::accesskit::Role;
    let port = listening_peer();
    let mut app = App::new(location());
    let id = app
        .config
        .add_session(
            None,
            "bench",
            Target {
                protocol: Protocol::Raw,
                host: "127.0.0.9".into(),
                port: Some(port),
                line: String::new(),
            },
        )
        .unwrap();
    app.inspect(id);
    let mut h = harness(app);
    h.run_steps(3);
    row_control(&h, Role::TextInput, "Host").focus();
    h.run_steps(2);
    row_control(&h, Role::TextInput, "Host").type_text("127.0.0.1");
    h.run_steps(2);
    h.get_by_label("Connect").click();
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None, "still open");
    assert_eq!(h.state().tab_count_for_test(), 1, "no tab opened");
    // Connect hands the file to the saver's thread; wait for that write, start no other.
    h.state_mut().wait_for_save_for_test();
    let saved = std::fs::read_to_string(h.state().config_file_for_test()).unwrap();
    assert!(saved.contains("host = \"127.0.0.1\""), "{saved}");
}

#[test]
fn sheet_enter_does_not_connect() {
    use egui::accesskit::Role;
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    row_control(&h, Role::TextInput, "Host").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), Some(Some(id)));
    assert_eq!(h.state().tab_count_for_test(), 0);
}

#[test]
fn sheet_keys_do_not_reach_the_device() {
    let (mut h, id, rx) = open_recorded_session();
    let core = h
        .state_mut()
        .config
        .add_session(None, "core-sw1", target("10.20.0.2"))
        .unwrap();
    h.run_steps(3);
    open_session_settings(&mut h);
    assert_eq!(h.state().settings_open_for_test(), Some(Some(id)));
    h.ctx.memory_mut(|m| {
        if let Some(f) = m.focused() {
            m.surrender_focus(f);
        }
    });
    h.event(egui::Event::Text("x".into()));
    h.run_steps(2);
    assert_eq!(received(&mut h, &rx), b"", "a key went through the sheet");

    // A click on a row behind the sheet only closes the sheet.
    let tabs = h.state().tab_count_for_test();
    h.get_by_label("core-sw1").click();
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None);
    assert_ne!(
        h.state().selected_for_test(),
        Some(core),
        "the row was selected"
    );
    assert_eq!(h.state().tab_count_for_test(), tabs, "the row was opened");
}

#[test]
fn sheet_terminal_keeps_drawing() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(3);
    open_session_settings(&mut h);
    h.state_mut()
        .feed_focused_for_test(b"\r\nlink state changed\r\n");
    h.run_steps(3);
    assert!(h.state().settings_open_for_test().is_some());
    assert!(h.state().focused_screen_contains("link state changed"));
}

#[test]
fn sheet_opens_over_the_session_manager() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.open_manager_for_test();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.state_mut().inspect(id);
    h.run_steps(4);
    let ctx = h.ctx.clone();
    assert!(
        h.state().settings_sheet_rect_for_test(&ctx).is_some(),
        "no sheet with the Session Manager open"
    );
}

#[test]
fn sheet_gives_the_keyboard_back() {
    let (mut h, _id, rx) = open_recorded_session();
    h.event(egui::Event::Text("a".into()));
    h.run_steps(2);
    open_session_settings(&mut h);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None);
    h.event(egui::Event::Text("b".into()));
    h.run_steps(2);
    assert_eq!(received_until(&mut h, &rx, 2), b"ab");
}

#[test]
fn sheet_gives_every_key_back_after_a_name_was_typed() {
    use egui::accesskit::Role;
    let (mut h, id, rx) = open_recorded_session();
    // A second session is open and in front. The sheet is for the first one, from its row.
    let (port2, rx2) = recording_peer();
    let other = h
        .state_mut()
        .config
        .add_session(
            None,
            "second",
            Target {
                protocol: Protocol::Raw,
                host: "127.0.0.1".into(),
                port: Some(port2),
                line: String::new(),
            },
        )
        .unwrap();
    h.run_steps(3);
    h.state_mut().open_saved_for_test(other);
    for _ in 0..30 {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    off_tab_row(&h, egui_kittest::kittest::By::new().label("bench")).click_secondary();
    h.run_steps(3);
    h.get_by_label("Session Settings").click();
    h.run_steps(4);
    assert_eq!(h.state().settings_open_for_test(), Some(Some(id)));
    row_control(&h, Role::TextInput, "Name").click();
    h.run_steps(2);
    row_control(&h, Role::TextInput, "Name").type_text("core-router");
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    // Only the frames the program asks for: a person types after an idle gap, so the first key
    // meets whatever the last asked-for frame left behind.
    h.run();
    assert_eq!(h.state().settings_open_for_test(), None);
    h.event(egui::Event::Text("show".into()));
    h.step();
    drop(rx);
    assert_eq!(received_until(&mut h, &rx2, 4), b"show", "a key was lost");
}

#[test]
fn sheet_gives_focus_back_to_the_sidebar_row() {
    let s = sample();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("core-sw1").click();
    h.run_steps(2);
    assert!(has_keyboard(&h, "core-sw1"));
    h.get_by_label("core-sw1").click_secondary();
    h.run_steps(3);
    h.get_by_label("Session Settings").click();
    h.run_steps(4);
    assert!(h.state().settings_open_for_test().is_some(), "never opened");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None);
    assert!(has_keyboard(&h, "core-sw1"), "the row lost the keyboard");
}

/// A node's place on screen, in points.
fn rect_of(h: &Harness<'static, App>, n: &egui_kittest::Node<'_>) -> egui::Rect {
    use egui_kittest::kittest::NodeT;
    let b = n.accesskit_node().bounding_box().expect("drawn");
    let ppp = h.ctx.pixels_per_point();
    egui::Rect::from_min_max(
        egui::pos2(b.x0 as f32, b.y0 as f32) / ppp,
        egui::pos2(b.x1 as f32, b.y1 as f32) / ppp,
    )
}

/// The sheet's own rect, from the last frame.
fn sheet_rect(h: &Harness<'static, App>) -> egui::Rect {
    let ctx = h.ctx.clone();
    h.state()
        .settings_sheet_rect_for_test(&ctx)
        .expect("no sheet")
}

/// Everything in the sheet left of this belongs to the section list or the header.
const SECTION_LIST_EDGE: f32 = 16.0 + 150.0;

/// The sheet's section list, top to bottom: each section's name, its rect and whether it
/// is the one shown.
fn sheet_sections(h: &Harness<'static, App>) -> Vec<(String, egui::Rect, bool)> {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let sheet = sheet_rect(h);
    let done = rect_of(h, &h.get_by_label("Done"));
    let mut found: Vec<(String, egui::Rect, bool)> = h
        .query_all(egui_kittest::kittest::By::new().role(Role::ListItem))
        .filter_map(|n| {
            let r = rect_of(h, &n);
            let in_list = sheet.contains(r.min)
                && r.min.x < sheet.left() + SECTION_LIST_EDGE
                && r.max.y < done.top()
                && n.accesskit_node()
                    .label()
                    .is_some_and(|l| l != "Close settings");
            in_list.then(|| {
                let a = n.accesskit_node();
                (
                    a.label().unwrap().to_string(),
                    r,
                    a.is_selected() == Some(true),
                )
            })
        })
        .collect();
    found.sort_by(|a, b| {
        (a.1.top(), a.1.left())
            .partial_cmp(&(b.1.top(), b.1.left()))
            .unwrap()
    });
    found
}

fn section_names(h: &Harness<'static, App>) -> Vec<String> {
    sheet_sections(h).into_iter().map(|s| s.0).collect()
}

/// The section the sheet shows now.
fn current_section(h: &Harness<'static, App>) -> String {
    let current: Vec<String> = sheet_sections(h)
        .into_iter()
        .filter(|s| s.2)
        .map(|s| s.0)
        .collect();
    assert_eq!(current.len(), 1, "one section is marked: {current:?}");
    current[0].clone()
}

fn choose_section(h: &mut Harness<'static, App>, name: &str) {
    use egui::accesskit::Role;
    let sheet = sheet_rect(h);
    let ppp = h.ctx.pixels_per_point() as f64;
    let edge = (sheet.left() + SECTION_LIST_EDGE) as f64 * ppp;
    h.get(
        egui_kittest::kittest::By::new()
            .role(Role::ListItem)
            .label(name)
            .predicate(move |n| n.bounding_box().is_some_and(|b| b.x0 < edge)),
    )
    .click();
    h.run_steps(3);
}

/// How many times each setting's name appears in the settings area of the sheet: as a
/// row label, or as the name of a checkbox or disclosure that has no separate label.
fn settings_shown(h: &Harness<'static, App>) -> std::collections::HashMap<String, usize> {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let sheet = sheet_rect(h);
    let mut labels = std::collections::HashMap::<String, usize>::new();
    let mut others = std::collections::HashMap::<String, usize>::new();
    for n in h.query_all(egui_kittest::kittest::By::new().predicate(|_| true)) {
        let a = n.accesskit_node();
        // A label's text is its value; a control's name is its label.
        let Some(name) = a.label().or_else(|| a.value()) else {
            continue;
        };
        if a.bounding_box().is_none() {
            continue;
        }
        let r = rect_of(h, &n);
        if r.min.x < sheet.left() + SECTION_LIST_EDGE || r.max.x > sheet.right() {
            continue;
        }
        match a.role() {
            Role::Label => *labels.entry(name.to_string()).or_default() += 1,
            Role::CheckBox | Role::DisclosureTriangle => {
                *others.entry(name.to_string()).or_default() += 1
            }
            _ => {}
        }
    }
    for (name, count) in others {
        labels.entry(name).or_insert(count);
    }
    labels
}

/// Every setting is in exactly one section, and each target has the sections it should,
/// in order (FR-006, SC-002).
#[test]
fn sheet_has_every_setting() {
    const TERMINAL: &[&str] = &[
        "Theme",
        "Font size",
        "Scrollback lines",
        "Copy on select",
        "Highlight states and addresses",
    ];
    const LOGGING: &[&str] = &[
        "Session logging",
        "Log folder",
        "File name",
        "Add to a log with the same name",
        "Raw: keep escape sequences",
        "Start of each line",
        "On connect",
        "On disconnect",
        "New file",
        "Also past this many MB (0: no limit)",
    ];
    const SSH: &[&str] = &[
        "Legacy algorithms",
        "Algorithm order",
        "Ciphers",
        "Key exchange",
        "Host keys",
        "Jump host",
        "Port forwards",
        "Keepalive seconds",
    ];
    const SERIAL: &[&str] = &[
        "Console preset",
        "Baud rate",
        "Data bits",
        "Stop bits",
        "Parity",
        "Flow control",
    ];
    // The empty-state help is the one label an empty list always shows.
    const SNIPPETS: &[&str] = &[if cfg!(target_os = "macos") {
        "A snippet is a command you run often, such as `show version`. Run one from the command palette (⌘P) by typing `run`."
    } else {
        "A snippet is a command you run often, such as `show version`. Run one from the command palette (Ctrl+Shift+P) by typing `run`."
    }];
    const LOGINS: &[&str] = &["All logins"];
    let sample_app = sample();
    let core_sw = sample_app.core_sw;
    let bench = session_named(&sample_app.app, "Bench console").unwrap();
    let datacenter = sample_app
        .app
        .config
        .nodes
        .iter()
        .find(|n| n.name() == "Datacenter")
        .unwrap()
        .id();
    type Sections<'a> = Vec<(&'a str, &'a [&'a str])>;
    let targets: Vec<(&str, Option<Id>, Sections)> = vec![
        (
            "an SSH session",
            Some(core_sw),
            vec![
                (
                    "Connection",
                    &[
                        "Name",
                        "Protocol",
                        "Host",
                        "Port",
                        "Login",
                        "Reconnect automatically",
                    ][..],
                ),
                ("Terminal", TERMINAL),
                ("Logging", LOGGING),
                ("SSH", SSH),
            ],
        ),
        (
            "a serial session",
            Some(bench),
            vec![
                (
                    "Connection",
                    &[
                        "Name",
                        "Protocol",
                        "Serial device",
                        "Reconnect automatically",
                    ][..],
                ),
                ("Terminal", TERMINAL),
                ("Logging", LOGGING),
                ("Serial", SERIAL),
            ],
        ),
        (
            "a folder",
            Some(datacenter),
            vec![
                (
                    "Connection",
                    &["Name", "Login", "Reconnect automatically"][..],
                ),
                ("Terminal", TERMINAL),
                ("Logging", LOGGING),
                ("SSH", SSH),
                ("Serial", SERIAL),
                ("Snippets", SNIPPETS),
            ],
        ),
        (
            "global settings",
            None,
            vec![
                (
                    "Connection",
                    &[
                        "Login",
                        "Always trust and remember new host keys",
                        "Reconnect automatically",
                    ][..],
                ),
                ("Terminal", TERMINAL),
                ("Logging", LOGGING),
                ("SSH", SSH),
                ("Serial", SERIAL),
                ("Snippets", SNIPPETS),
                ("Logins", LOGINS),
            ],
        ),
    ];
    for (what, target, sections) in targets {
        let mut app = sample().app;
        match target {
            Some(id) => app.inspect(id),
            None => app.inspect_root_for_test(),
        }
        let mut h = harness(app);
        h.run_steps(3);
        let names: Vec<&str> = sections.iter().map(|s| s.0).collect();
        assert_eq!(section_names(&h), names, "sections of {what}");
        let mut shown = Vec::new();
        for (section, _) in &sections {
            choose_section(&mut h, section);
            if *section == "SSH" && h.query_by_label("Ciphers").is_none() {
                h.get_by_label("Algorithm order").click();
                h.run_steps(3);
            }
            assert_eq!(current_section(&h), *section, "{what}");
            shown.push(settings_shown(&h));
        }
        for (i, (section, settings)) in sections.iter().enumerate() {
            for setting in *settings {
                for (j, (other, _)) in sections.iter().enumerate() {
                    let count = shown[j].get(*setting).copied().unwrap_or(0);
                    let want = usize::from(i == j);
                    assert_eq!(
                        count, want,
                        "{what}: \"{setting}\" belongs in {section}, found {count} times in {other}"
                    );
                }
            }
        }
    }
}

/// Each row says where its value comes from, and stopping an override goes back to it
/// (FR-008).
#[test]
fn sheet_shows_where_values_come_from() {
    let s = sample();
    let id = s.core_sw;
    let mut app = s.app;
    app.inspect(id);
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Terminal");
    let on_theme_row = |h: &Harness<'static, App>, tag: &str| {
        let theme = rect_of(h, &row_control(h, egui::accesskit::Role::Label, "Theme"));
        h.query_all_by_label(tag)
            .any(|n| (rect_of(h, &n).center().y - theme.center().y).abs() < 8.0)
    };
    assert!(on_theme_row(&h, "from Datacenter"));
    h.state_mut().config.overrides_mut(id).unwrap().theme = Some("Solarized Dark".into());
    h.run_steps(3);
    assert!(on_theme_row(&h, "set here"));
    clear_button_of_row(&h, "Theme").click();
    h.run_steps(3);
    assert_eq!(h.state_mut().config.overrides_mut(id).unwrap().theme, None);
    assert!(on_theme_row(&h, "from Datacenter"));
    assert!(!on_theme_row(&h, "set here"));
}

/// The sections are a list down the left, one per line (FR-006, #120).
#[test]
fn sheet_sections_are_one_per_line() {
    let mut app = App::new(location());
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    let sections = sheet_sections(&h);
    assert_eq!(sections.len(), 7, "{sections:?}");
    for pair in sections.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        assert!(
            b.1.top() >= a.1.bottom() - 0.5,
            "{} is not below {}",
            b.0,
            a.0
        );
        assert!(
            (b.1.left() - a.1.left()).abs() < 0.5,
            "{} and {} do not line up",
            a.0,
            b.0
        );
    }
    screenshot(&mut h, "settings-sections");
}

/// In a small window only the settings scroll: the header, the section list and Done
/// stay where they are, and the sheet keeps its margin (FR-005, SC-006).
#[test]
fn sheet_only_the_settings_scroll() {
    let s = sample();
    let id = s.core_sw;
    let mut app = s.app;
    app.inspect(id);
    let window = egui::vec2(640.0, 400.0);
    let mut h = Harness::builder()
        .with_size(window)
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    h.run_steps(3);
    choose_section(&mut h, "Logging");
    let sheet = sheet_rect(&h);
    // The margin is kept inside the window below the menu bar (#108).
    let below = App::below_menus_for_test(&h.ctx);
    assert_eq!(below.size().x, window.x);
    assert!(
        sheet.left() >= 24.0 - 0.5
            && sheet.top() >= below.top() + 24.0 - 0.5
            && sheet.right() <= window.x - 24.0 + 0.5
            && sheet.bottom() <= window.y - 24.0 + 0.5,
        "{sheet:?}"
    );
    let fixed = |h: &Harness<'static, App>| {
        let title = h
            .query_all_by_label("core-sw1")
            .map(|n| rect_of(h, &n))
            .find(|r| sheet.contains(r.min))
            .expect("the header title");
        (
            title,
            sheet_sections(h),
            rect_of(h, &h.get_by_label("Done")),
        )
    };
    let before = fixed(&h);
    let last = "Also past this many MB (0: no limit)";
    assert!(
        rect_of(&h, &h.get_by_label(last)).top() > sheet.bottom(),
        "the last row already fits, nothing to scroll"
    );
    h.get_by_label(last).scroll_to_me();
    h.run_steps(4);
    let row = rect_of(&h, &h.get_by_label(last));
    assert!(sheet.contains(row.center()), "{row:?} not in {sheet:?}");
    assert_eq!(fixed(&h), before, "something besides the settings moved");
}

/// The sheet reopens on the section it last showed when the target has it, and on
/// Connection when it does not (FR-010).
#[test]
fn sheet_reopens_on_the_last_section() {
    let mut s = sample();
    let id = s.core_sw;
    let bench = session_named(&s.app, "Bench console").unwrap();
    s.app.add_demo_tab("core-sw1", Some(id), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(3);
    open_session_settings(&mut h);
    assert_eq!(current_section(&h), "Connection");
    choose_section(&mut h, "Logging");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None);
    open_session_settings(&mut h);
    assert_eq!(current_section(&h), "Logging");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.state_mut().inspect(bench);
    h.run_steps(3);
    assert_eq!(current_section(&h), "Logging");
    choose_section(&mut h, "Serial");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    open_session_settings(&mut h);
    assert_eq!(h.state().settings_open_for_test(), Some(Some(id)));
    assert_eq!(
        current_section(&h),
        "Connection",
        "an SSH session has no Serial"
    );
}

/// A session that becomes serial gains the Serial section, and one that stops being
/// serial loses it; when the shown section goes, the sheet shows Connection.
#[test]
fn sheet_follows_a_protocol_change() {
    let s = sample();
    let bench = session_named(&s.app, "Bench console").unwrap();
    let mut app = s.app;
    app.inspect(bench);
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Serial");
    let set = |h: &mut Harness<'static, App>, protocol| {
        let Some(linecon_config::Node::Session(session)) = h.state_mut().config.find_mut(bench)
        else {
            panic!("no session");
        };
        session.target.protocol = protocol;
        h.run_steps(3);
    };
    set(&mut h, Protocol::Ssh);
    assert!(!section_names(&h).contains(&"Serial".to_string()));
    assert_eq!(current_section(&h), "Connection");
    h.get_by_label("Host");
    choose_section(&mut h, "Terminal");
    set(&mut h, Protocol::Serial);
    assert_eq!(section_names(&h).last().map(String::as_str), Some("Serial"));
    assert_eq!(current_section(&h), "Terminal", "still there, so it stays");
}

/// A session shows SSH only when it is an SSH session, and a serial session has no
/// Login (FR-006, #299, #360). Reconnect automatically is in Connection for every
/// protocol. When the shown section goes with a protocol change, the sheet shows
/// Connection (FR-010).
#[test]
fn sheet_sections_follow_the_protocol() {
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.inspect(core_sw);
    let mut h = harness(app);
    h.run_steps(3);
    let set = |h: &mut Harness<'static, App>, protocol| {
        let Some(linecon_config::Node::Session(session)) = h.state_mut().config.find_mut(core_sw)
        else {
            panic!("no session");
        };
        session.target.protocol = protocol;
        h.run_steps(3);
    };
    let connection = |h: &mut Harness<'static, App>| {
        choose_section(h, "Connection");
        settings_shown(h)
    };
    assert!(section_names(&h).contains(&"SSH".to_string()));
    let shown = connection(&mut h);
    assert!(shown.contains_key("Login"), "an SSH session has a login");
    assert!(shown.contains_key("Reconnect automatically"));
    for (protocol, what) in [
        (Protocol::Telnet, "Telnet"),
        (Protocol::Raw, "Raw"),
        (Protocol::Serial, "serial"),
    ] {
        set(&mut h, Protocol::Ssh);
        choose_section(&mut h, "SSH");
        set(&mut h, protocol);
        assert!(
            !section_names(&h).contains(&"SSH".to_string()),
            "a {what} session has no SSH section"
        );
        assert_eq!(current_section(&h), "Connection", "{what}: SSH went");
        let shown = connection(&mut h);
        assert!(
            shown.contains_key("Reconnect automatically"),
            "{what}: reconnect works for every protocol"
        );
        assert_eq!(
            shown.contains_key("Login"),
            protocol != Protocol::Serial,
            "{what}: a login only where one is sent"
        );
    }
}

fn folder_named(app: &App, name: &str) -> Option<Id> {
    fn walk(nodes: &[linecon_config::Node], name: &str) -> Option<Id> {
        nodes.iter().find_map(|node| match node {
            linecon_config::Node::Folder(f) if f.name == name => Some(f.id),
            linecon_config::Node::Folder(f) => walk(&f.children, name),
            _ => None,
        })
    }
    walk(&app.config.nodes, name)
}

/// The text of the sheet's header, top to bottom: every label above the section list.
fn sheet_header_lines(h: &Harness<'static, App>) -> Vec<String> {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let sheet = sheet_rect(h);
    let list_top = sheet_sections(h)
        .first()
        .map(|s| s.1.top())
        .expect("no sections");
    let mut lines: Vec<(f32, String)> = h
        .query_all(egui_kittest::kittest::By::new().role(Role::Label))
        .filter_map(|n| {
            n.accesskit_node().bounding_box()?;
            let r = rect_of(h, &n);
            let text = n.accesskit_node().value()?.to_string();
            (sheet.contains(r.min) && r.max.y <= list_top).then_some((r.top(), text))
        })
        .collect();
    lines.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    lines.into_iter().map(|l| l.1).collect()
}

fn open_sheet_on(target: Option<Id>) -> Harness<'static, App> {
    let mut app = sample().app;
    match target {
        Some(id) => app.inspect(id),
        None => app.inspect_root_for_test(),
    }
    let mut h = harness(app);
    h.run_steps(3);
    h
}

/// The header says what is edited and who it reaches (FR-011, #138).
#[test]
fn sheet_header_says_what_is_edited() {
    let app = sample().app;
    let core_sw = session_named(&app, "core-sw1").unwrap();
    let datacenter = folder_named(&app, "Datacenter").unwrap();
    let edge = folder_named(&app, "Edge").unwrap();

    let lines = sheet_header_lines(&open_sheet_on(Some(core_sw)));
    assert_eq!(
        lines.first().map(String::as_str),
        Some("core-sw1"),
        "{lines:?}"
    );
    let detail = lines.get(1).cloned().unwrap_or_default();
    for part in ["SSH", "10.20.0.2", "Datacenter / Core switches"] {
        assert!(detail.contains(part), "{part} missing from {lines:?}");
    }

    // Sessions in folders below count too.
    let lines = sheet_header_lines(&open_sheet_on(Some(datacenter)));
    assert_eq!(
        lines.first().map(String::as_str),
        Some("Datacenter"),
        "{lines:?}"
    );
    assert!(
        lines.get(1).is_some_and(|l| l.contains("3 sessions")),
        "{lines:?}"
    );

    let lines = sheet_header_lines(&open_sheet_on(Some(edge)));
    assert!(
        lines
            .get(1)
            .is_some_and(|l| l.contains("1 session ") && !l.contains("sessions")),
        "{lines:?}"
    );

    let lines = sheet_header_lines(&open_sheet_on(None));
    assert_eq!(
        lines.first().map(String::as_str),
        Some("Global settings"),
        "{lines:?}"
    );
    assert!(
        lines
            .get(1)
            .is_some_and(|l| l.contains("every session that does not set its own")),
        "{lines:?}"
    );
}

/// A folder's Connection section renames it, and has nothing about connecting (FR-022).
#[test]
fn sheet_renames_a_folder() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let app = sample().app;
    let datacenter = folder_named(&app, "Datacenter").unwrap();
    let mut h = open_sheet_on(Some(datacenter));
    assert_eq!(current_section(&h), "Connection");
    for absent in ["Protocol", "Host", "Port"] {
        assert!(h.query_by_label(absent).is_none(), "{absent} is shown");
    }
    row_control(&h, Role::TextInput, "Name").focus();
    h.run_steps(2);
    row_control(&h, Role::TextInput, "Name").type_text("DC East");
    h.run_steps(3);
    assert_eq!(
        h.state()
            .config
            .find(datacenter)
            .map(|n| n.name().to_string()),
        Some("DC East".to_string())
    );
    h.get_by_label("Saving…");
    let sheet = sheet_rect(&h);
    assert!(
        h.query_all(
            egui_kittest::kittest::By::new()
                .role(Role::Button)
                .label("DC East")
        )
        .any(|n| n.accesskit_node().bounding_box().is_some()
            && !sheet.contains(rect_of(&h, &n).center())),
        "the sidebar still shows the old name"
    );
    // A folder needs a name: while the box is empty the old one stays.
    row_control(&h, Role::TextInput, "Name").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    let typed = row_control(&h, Role::TextInput, "Name")
        .accesskit_node()
        .value();
    assert_eq!(typed.as_deref(), Some(""), "the field did not empty");
    assert_eq!(
        h.state()
            .config
            .find(datacenter)
            .map(|n| n.name().to_string()),
        Some("DC East".to_string())
    );
    row_control(&h, Role::TextInput, "Name").type_text("Core");
    h.run_steps(3);
    assert_eq!(
        h.state()
            .config
            .find(datacenter)
            .map(|n| n.name().to_string()),
        Some("Core".to_string())
    );
}

/// Global settings has nothing above it, so its rows carry no "default" tag (FR-009, #119).
#[test]
fn sheet_global_rows_have_no_tag() {
    let count_defaults = |h: &mut Harness<'static, App>| {
        let mut total = 0;
        for section in section_names(h) {
            choose_section(h, &section);
            if section == "SSH" && h.query_by_label("Ciphers").is_none() {
                h.get_by_label("Algorithm order").click();
                h.run_steps(3);
            }
            total += h.query_all_by_label("default").count();
        }
        total
    };
    let mut h = open_sheet_on(None);
    assert_eq!(count_defaults(&mut h), 0);
    let core_sw = session_named(&sample().app, "core-sw1").unwrap();
    let mut h = open_sheet_on(Some(core_sw));
    assert!(
        count_defaults(&mut h) > 1,
        "a session still shows its defaults"
    );
}

/// Only a session can be connected from the sheet (FR-012).
#[test]
fn sheet_connect_is_for_sessions_only() {
    let app = sample().app;
    let core_sw = session_named(&app, "core-sw1").unwrap();
    let datacenter = folder_named(&app, "Datacenter").unwrap();
    for target in [Some(datacenter), None] {
        let h = open_sheet_on(target);
        h.get_by_label("Done");
        assert!(h.query_by_label("Connect").is_none(), "{target:?}");
    }
    open_sheet_on(Some(core_sw)).get_by_label("Connect");
}

/// The widget that has the keyboard: its role, its name and its place on screen.
fn focused_widget(
    h: &Harness<'static, App>,
) -> Option<(egui::accesskit::Role, String, egui::Rect)> {
    use egui_kittest::kittest::NodeT;
    let n = h
        .query_all(egui_kittest::kittest::By::new().predicate(|n| n.is_focused()))
        .next()?;
    let a = n.accesskit_node();
    let name = a
        .label()
        .or_else(|| a.value())
        .map(|s| s.to_string())
        .unwrap_or_default();
    Some((a.role(), name, rect_of(h, &n)))
}

/// Opening the sheet moves the keyboard into it: the Name field when a session's settings
/// are opened by command, otherwise the current section in the list (FR-015).
#[test]
fn sheet_takes_focus_when_it_opens() {
    use egui::accesskit::Role;
    let mut s = sample();
    let id = s.core_sw;
    s.app.add_demo_tab("core-sw1", Some(id), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(3);
    open_session_settings(&mut h);
    let (role, name, _) = focused_widget(&h).expect("nothing has the keyboard");
    assert_eq!((role, name.as_str()), (Role::TextInput, "Name"));

    let app = sample().app;
    let datacenter = folder_named(&app, "Datacenter").unwrap();
    let core_sw = session_named(&app, "core-sw1").unwrap();
    for target in [Some(datacenter), None, Some(core_sw)] {
        let h = open_sheet_on(target);
        let (role, name, rect) = focused_widget(&h).expect("nothing has the keyboard");
        assert_eq!(role, Role::ListItem, "{target:?}: {name}");
        assert_eq!(name, current_section(&h), "{target:?}");
        assert!(sheet_rect(&h).contains(rect.center()), "{target:?}");
    }
}

/// Up and Down on the section list change the section and keep the keyboard on the list;
/// Tab moves on to the section's first control (FR-016).
#[test]
fn sheet_arrow_keys_change_section() {
    use egui::accesskit::Role;
    let core_sw = session_named(&sample().app, "core-sw1").unwrap();
    let mut h = open_sheet_on(Some(core_sw));
    assert_eq!(current_section(&h), "Connection");
    let on_list = |h: &Harness<'static, App>, section: &str| {
        let (role, name, _) = focused_widget(h).expect("nothing has the keyboard");
        assert_eq!((role, name.as_str()), (Role::ListItem, section));
    };
    on_list(&h, "Connection");
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    assert_eq!(current_section(&h), "Terminal");
    on_list(&h, "Terminal");
    h.key_press(egui::Key::ArrowUp);
    h.run_steps(3);
    assert_eq!(current_section(&h), "Connection");
    on_list(&h, "Connection");
    h.key_press(egui::Key::ArrowUp);
    h.run_steps(3);
    assert_eq!(current_section(&h), "Connection", "already the first");
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    let (role, name, rect) = focused_widget(&h).expect("nothing has the keyboard");
    assert_ne!(role, Role::ListItem, "{name}");
    assert!(
        rect.left() >= sheet_rect(&h).left() + SECTION_LIST_EDGE,
        "{name} is not in the settings: {rect:?}"
    );
    assert_eq!(current_section(&h), "Terminal");
}

/// Tab and Shift+Tab go round the sheet and never leave it, and a session's Connection
/// section has fewer than 15 stops (FR-016, SC-005).
#[test]
fn sheet_tab_stays_inside() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.add_demo_tab("core-sw1", Some(id), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(3);
    open_session_settings(&mut h);
    for (modifiers, way) in [
        (egui::Modifiers::NONE, "Tab"),
        (egui::Modifiers::SHIFT, "Shift+Tab"),
    ] {
        let start = focused_widget(&h).expect("nothing has the keyboard");
        let mut stops = vec![];
        loop {
            h.key_press_modifiers(modifiers, egui::Key::Tab);
            h.run_steps(3);
            let now = focused_widget(&h)
                .unwrap_or_else(|| panic!("{way}: the sheet lost the keyboard after {stops:?}"));
            let sheet = sheet_rect(&h);
            assert!(
                sheet.contains(now.2.center()),
                "{way}: {:?} {:?} at {:?} is outside the sheet {sheet:?}",
                now.0,
                now.1,
                now.2
            );
            if now.0 == start.0 && now.1 == start.1 {
                break;
            }
            stops.push(format!("{:?} {}", now.0, now.1));
            assert!(stops.len() < 60, "{way}: never came back: {stops:?}");
        }
        assert!(
            stops.len() + 1 < 15,
            "{way}: {} stops: {stops:?}",
            stops.len() + 1
        );
        assert_eq!(h.state().settings_open_for_test(), Some(Some(id)));
    }
}

/// A screen reader hears a dialog named after what it edits, a list of sections with the
/// current one selected, labelled fields, and checkbox settings named for the setting
/// (FR-018).
#[test]
fn sheet_is_a_named_dialog() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{By, NodeT};
    let core_sw = session_named(&sample().app, "core-sw1").unwrap();
    for (target, name) in [
        (Some(core_sw), "core-sw1 settings"),
        (None, "Global settings"),
    ] {
        let mut h = open_sheet_on(target);
        h.get(By::new().role(Role::Dialog).label(name));
        h.get_by_role(Role::List);
        let items: Vec<(String, bool)> = h
            .query_all(By::new().role(Role::ListItem))
            .map(|n| {
                let a = n.accesskit_node();
                (
                    a.label().unwrap_or_default().to_string(),
                    a.is_selected() == Some(true),
                )
            })
            .collect();
        let names: Vec<&str> = items.iter().map(|i| i.0.as_str()).collect();
        assert_eq!(names, section_names(&h), "{name}");
        let selected: Vec<&str> = items.iter().filter(|i| i.1).map(|i| i.0.as_str()).collect();
        assert_eq!(selected, ["Connection"], "{name}");
        for section in section_names(&h) {
            choose_section(&mut h, &section);
            for field in h.query_all(By::new().role(Role::TextInput)) {
                let a = field.accesskit_node();
                assert!(
                    a.label().is_some_and(|l| !l.trim().is_empty()),
                    "{name}, {section}: a field with no label at {:?}",
                    a.bounding_box()
                );
            }
        }
        choose_section(&mut h, "Terminal");
        let copy: Vec<_> = h
            .query_all(By::new().role(Role::CheckBox).label("Copy on select"))
            .collect();
        assert_eq!(copy.len(), 1, "{name}");
    }
}

/// An on/off setting is one row, and clicking its words toggles it (#105).
#[test]
fn clicking_an_on_off_settings_words_toggles_it() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{By, NodeT};
    let mut h = open_sheet_on(None);
    choose_section(&mut h, "Terminal");
    let on = |h: &Harness<'static, App>| {
        h.get(By::new().role(Role::CheckBox).label("Copy on select"))
            .accesskit_node()
            .toggled()
            == Some(egui::accesskit::Toggled::True)
    };
    let before = on(&h);
    // Where the words are drawn: a label of their own, or the checkbox's own text.
    let words = {
        let label = h
            .query_all(By::new().role(Role::Label).value("Copy on select"))
            .next();
        let n =
            label.unwrap_or_else(|| h.get(By::new().role(Role::CheckBox).label("Copy on select")));
        rect_of(&h, &n)
    };
    let boxed = rect_of(
        &h,
        &h.get(By::new().role(Role::CheckBox).label("Copy on select")),
    );
    assert!(
        (boxed.center().y - words.center().y).abs() < 4.0,
        "the checkbox at {boxed:?} is not on the row of its words at {words:?}"
    );
    let at = egui::pos2(words.max.x - 3.0, words.center().y);
    h.hover_at(at);
    h.run_steps(1);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(3);
    assert_ne!(
        on(&h),
        before,
        "clicking the words did not change the setting"
    );
}

/// Removing what the sheet edits closes it, with no error.
#[test]
fn sheet_closes_when_its_target_is_removed() {
    let mut h = open_sheet_on(None);
    let core_sw = session_named(h.state(), "core-sw1").unwrap();
    let mut h2 = open_sheet_on(Some(core_sw));
    assert_eq!(h2.state().settings_open_for_test(), Some(Some(core_sw)));
    h2.state_mut().config.remove(core_sw);
    h2.run_steps(3);
    assert_eq!(h2.state().settings_open_for_test(), None);
    assert!(h2.state().error_for_test().is_none());
    // A folder holding the session goes the same way.
    let edge = folder_named(h.state(), "Edge").unwrap();
    h.state_mut().inspect(edge);
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), Some(Some(edge)));
    h.state_mut().config.remove(edge);
    h.run_steps(3);
    assert_eq!(h.state().settings_open_for_test(), None);
}

/// A host key question that arrives while the sheet is open is shown over it and can be
/// answered with the pointer, and the sheet is still there afterwards.
#[test]
fn sheet_stays_under_a_connection_prompt() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.add_demo_tab("core-sw1", Some(id), SHOW_VERSION);
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.state_mut()
        .demo_pending(Pending::HostKey(host_key_prompt(Vec::new(), false)));
    h.run_steps(3);
    // The question takes the keyboard from the sheet, on its default answer.
    assert!(has_keyboard(&h, "Trust and remember"));
    h.get_by_label("Connect once").click();
    h.run_steps(3);
    assert!(
        h.query_by_label("Connect once").is_none(),
        "the question was not answered"
    );
    assert_eq!(h.state().settings_open_for_test(), Some(Some(id)));
}

/// The footer says when a change has not reached the disk (FR-012).
#[test]
fn sheet_shows_a_failed_save() {
    let place = location();
    std::fs::create_dir_all(place.config_file()).unwrap(); // a folder in the way of the file
    let mut app = App::new(place.clone());
    app.config_error_clear_for_test();
    app.config.add_folder(None, "kept");
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Changes are saved as you type");
    h.state_mut().mark_dirty_for_test();
    h.run_steps(1);
    h.get_by_label("Saving…");
    h.state_mut().save_for_test();
    assert!(h.state().save_error_for_test().is_some());
    h.run_steps(3);
    // The footer names a reason (the words depend on the system's error) and the way out.
    h.get_by_label_contains("Not saved: the settings file");
    h.get_by_label_contains(". Trying again.");
    assert_eq!(
        h.query_all_by_label("Try now").count(),
        2,
        "notice and footer"
    );
    std::fs::remove_dir_all(place.config_file()).unwrap();
}

/// A smaller window keeps the sheet centred and inside it, and the terminal behind takes
/// the size it would have with the sheet closed.
#[test]
fn sheet_follows_a_window_resize() {
    let terminal_after_resize = |open: bool| {
        let mut s = sample();
        s.app
            .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
        if open {
            s.app.inspect(s.core_sw);
        }
        let mut h = harness(s.app);
        h.run_steps(3);
        h.set_size(egui::vec2(800.0, 500.0));
        h.run_steps(4);
        let sheet = open.then(|| (sheet_rect(&h), App::below_menus_for_test(&h.ctx)));
        (h.state().focused_size_for_test(), sheet)
    };
    let (open_size, sheet) = terminal_after_resize(true);
    let (closed_size, _) = terminal_after_resize(false);
    let (sheet, below) = sheet.unwrap();
    // Centred in the resized window below the menu bar (#108).
    assert_eq!(below.size().x, 800.0);
    assert_eq!(below.bottom(), 500.0);
    assert!(
        (sheet.center() - below.center()).length() <= 1.0,
        "{sheet:?} is not centred below the menus {below:?}"
    );
    assert!(
        sheet.left() >= 24.0 - 0.5
            && sheet.top() >= below.top() + 24.0 - 0.5
            && sheet.right() <= 800.0 - 24.0 + 0.5
            && sheet.bottom() <= 500.0 - 24.0 + 0.5,
        "{sheet:?} is not inside the window"
    );
    assert_eq!(open_size, closed_size);
}

/// Deleting a login that is in use asks first, over the sheet, and the sheet stays on Logins
/// either way. The logins here are the default login, so the question is asked.
#[test]
fn sheet_stays_under_its_own_dialogs() {
    let mut app = sample().app;
    let login = app.config.add_identity("Lab login", "netops");
    app.config.settings.identity = Some(login);
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Logins");
    h.get_by_label_contains("Lab login \u{b7} ").click();
    h.run_steps(3);
    h.get_by_label("Delete login").click();
    h.run_steps(3);
    h.get_by_label("Delete the login \"Lab login\"?");
    assert!(
        h.state().config.identity(login).is_some(),
        "deleted unasked"
    );
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h
        .query_by_label("Delete the login \"Lab login\"?")
        .is_none());
    assert!(
        h.state().config.identity(login).is_some(),
        "Cancel deleted it"
    );
    assert_eq!(h.state().settings_open_for_test(), Some(None));
    assert_eq!(current_section(&h), "Logins");
    h.get_by_label("Delete login").click();
    h.run_steps(3);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    assert!(h.state().config.identity(login).is_none(), "not deleted");
    assert_eq!(h.state().settings_open_for_test(), Some(None));
    assert_eq!(current_section(&h), "Logins");
    // Esc answers the question, and leaves the sheet open.
    let login = h.state_mut().config.add_identity("Spare", "netops");
    h.state_mut().config.settings.identity = Some(login);
    h.run_steps(3);
    h.get_by_label_contains("Spare \u{b7} ").click();
    h.run_steps(3);
    h.get_by_label("Delete login").click();
    h.run_steps(3);
    h.get_by_label("Delete the login \"Spare\"?");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Delete the login \"Spare\"?").is_none());
    assert!(h.state().config.identity(login).is_some(), "Esc deleted it");
    assert_eq!(h.state().settings_open_for_test(), Some(None));
}

/// A name too long for the header is cut short, and the close button stays in the sheet.
#[test]
fn sheet_long_names_keep_the_close_button() {
    let mut app = sample().app;
    let name = "x".repeat(80);
    let id = app
        .config
        .add_session(None, &name, target("10.0.0.80"))
        .unwrap();
    app.inspect(id);
    let mut h = harness(app);
    h.run_steps(3);
    let sheet = sheet_rect(&h);
    let close = rect_of(&h, &h.get_by_label("Close settings"));
    assert!(sheet.contains_rect(close), "{close:?} is outside {sheet:?}");
}

/// Session settings does nothing while the sheet is already open, or while another
/// dialog is.
#[test]
fn sheet_ignores_a_second_open() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.inspect_root_for_test();
    let mut h = harness(s.app);
    h.run_steps(3);
    choose_section(&mut h, "Logging");
    let section = current_section(&h);
    let focus = focused_widget(&h);
    open_session_settings(&mut h);
    assert_eq!(h.state().settings_open_for_test(), Some(None));
    assert_eq!(current_section(&h), section);
    assert_eq!(focused_widget(&h), focus);

    let mut s = sample();
    s.app.start_new_session_in_selection_for_test();
    let mut h = harness(s.app);
    h.run_steps(4);
    open_session_settings(&mut h);
    assert_eq!(h.state().settings_open_for_test(), None);
}

/// The sheet's words and tags are readable on its fill in every bundled theme.
#[test]
fn sheet_text_contrast_in_every_theme() {
    use crate::style::{contrast, Chrome};
    for t in crate::themes::builtin() {
        let c = Chrome::from_theme(&t);
        let fill = c.sidebar; // the sheet's fill
        for (name, fg) in [
            ("text", c.text),
            ("muted text and inherited tags", c.muted),
            ("set here tag", c.accent),
            ("Not saved", c.danger),
        ] {
            let ratio = contrast(fg, fill);
            assert!(
                ratio >= 4.5,
                "{}: {name} on the sheet is {ratio:.1}:1",
                t.name
            );
        }
        // The current section and Done.
        let ratio = contrast(c.text, c.selected);
        assert!(ratio >= 4.5, "{}: text on selected is {ratio:.1}:1", t.name);
    }
}

/// The README images of the sheet, for a session, a folder, global settings and a small
/// window. Each also checks the sheet is whole: inside the window, with its close button
/// and its buttons on it (FR-024).
#[test]
fn sheet_screenshots() {
    let whole = |h: &Harness<'static, App>, size: egui::Vec2, buttons: &[&str]| {
        let sheet = sheet_rect(h);
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        assert!(
            window.contains_rect(sheet),
            "{sheet:?} is outside {window:?}"
        );
        for label in ["Close settings"].iter().chain(buttons) {
            let r = rect_of(h, &h.get_by_label(label));
            assert!(sheet.contains_rect(r), "{label} {r:?} is outside {sheet:?}");
        }
    };
    let big = egui::vec2(1180.0, 720.0);

    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.inspect(s.core_sw);
    let mut h = harness(s.app);
    h.run_steps(3);
    whole(&h, big, &["Done", "Connect"]);
    screenshot(&mut h, "sheet-session");

    let app = sample().app;
    let datacenter = folder_named(&app, "Datacenter").unwrap();
    drop(app);
    let mut h = open_sheet_on(Some(datacenter));
    whole(&h, big, &["Done"]);
    screenshot(&mut h, "sheet-folder");

    let mut h = open_sheet_on(None);
    whole(&h, big, &["Done"]);
    screenshot(&mut h, "sheet-global");

    let small = egui::vec2(640.0, 400.0);
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.inspect(s.core_sw);
    let mut h = harness(s.app);
    h.set_size(small);
    h.run_steps(4);
    whole(&h, small, &["Done", "Connect"]);
    screenshot(&mut h, "sheet-small-window");
}

/// Screen readers hear the protocol choice as one radio group of four, with the current
/// protocol checked, not as four separate buttons.
#[test]
fn sheet_protocol_choice_is_a_radio_group() {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::{By, NodeT};
    let app = sample().app;
    let core_sw = session_named(&app, "core-sw1").unwrap();
    let h = open_sheet_on(Some(core_sw));
    let group = h.get_by_role(Role::RadioGroup);
    let named_by: Vec<String> = group
        .accesskit_node()
        .labelled_by()
        .filter_map(|n| n.value())
        .collect();
    assert_eq!(named_by, ["Protocol"]);
    let group = group.accesskit_node().id();
    let radios: Vec<(String, Option<Toggled>)> = h
        .query_all(By::new().role(Role::RadioButton))
        .filter(|n| {
            let n = n.accesskit_node();
            std::iter::successors(n.parent(), |p| p.parent()).any(|p| p.id() == group)
        })
        .map(|n| {
            let a = n.accesskit_node();
            (a.label().unwrap_or_default().to_string(), a.toggled())
        })
        .collect();
    let checked = |name: &str| (name.to_string(), Some(Toggled::True));
    let unchecked = |name: &str| (name.to_string(), Some(Toggled::False));
    assert_eq!(
        radios,
        [
            checked("SSH"),
            unchecked("Telnet"),
            unchecked("Telnet over TLS"),
            unchecked("Serial"),
            unchecked("Raw")
        ]
    );
}

fn session_of(app: &mut App, protocol: linecon_config::Protocol) -> Id {
    app.config
        .add_session(
            None,
            "dev",
            Target {
                protocol,
                host: "10.0.0.1".into(),
                line: "/dev/ttyUSB0".into(),
                ..Default::default()
            },
        )
        .unwrap()
}

#[test]
fn a_serial_session_shows_no_login_and_telnet_says_it_is_for_the_jump_host() {
    use linecon_config::Protocol::{Serial, Ssh, Telnet};
    for (protocol, login, note) in [
        (Serial, false, false),
        (Telnet, true, true),
        (Ssh, true, false),
    ] {
        let mut s = sample();
        let login_id = s.app.config.add_identity("netops", "ops");
        s.app.config.settings.identity = Some(login_id);
        let id = session_of(&mut s.app, protocol);
        s.app.inspect(id);
        let mut h = harness(s.app);
        h.run_steps(3);
        assert_eq!(h.query_by_label("Login").is_some(), login, "{protocol:?}");
        assert_eq!(
            h.query_by_label("Used for the jump host only.").is_some(),
            note,
            "{protocol:?}"
        );
    }
}

/// Closing the file browser while a transfer runs asks first, instead of
/// ending the transfer and leaving a half-written file.
/// The files panel's close button: the right-most "×", as the panel is at the window's right
/// edge and the tab row, with each tab's own "×", is left of it.
fn files_close<'h>(h: &'h Harness<'static, App>) -> egui_kittest::Node<'h> {
    h.get_all_by_label("×")
        .max_by(|a, b| a.rect().max.x.total_cmp(&b.rect().max.x))
        .expect("the files panel's close button")
}

#[test]
fn closing_the_file_browser_during_a_transfer_asks_first() {
    use crate::sftp_pane::{Progress, SftpPane};
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(2);
    let pane = SftpPane::demo("/home/netops", Vec::new());
    pane.state.lock().unwrap().progress = Some(Progress {
        name: "big.bin".into(),
        done: 10,
        total: Some(100),
        ..Default::default()
    });
    h.state_mut().demo_files(pane);
    h.run_steps(3);
    files_close(&h).click();
    h.run_steps(3);
    assert!(
        h.state().files_open(),
        "the transfer was ended without asking"
    );
    assert!(h.query_by_label("Keep going").is_some());
    h.get_by_label("Keep going").click();
    h.run_steps(3);
    assert!(h.state().files_open());
    assert!(h.query_by_label("Keep going").is_none());
    files_close(&h).click();
    h.run_steps(3);
    h.get_by_label("Stop and close").click();
    h.run_steps(3);
    assert!(!h.state().files_open());
}

/// The bar says which way the transfer goes, how far, and of how much (#214).
#[test]
fn the_file_browser_progress_line_says_direction_total_and_percent() {
    let mut h = files_harness();
    h.state_mut().files_pane_set_progress(1024, Some(4096));
    h.run_steps(3);
    assert!(
        h.query_by_label("Downloading 1.0 KB of 4.0 KB (25%)")
            .is_some(),
        "no progress line"
    );
    h.state_mut().files_pane_set_progress(2048, None);
    h.run_steps(3);
    assert!(h.query_by_label("Downloading 2.0 KB").is_some());
}

fn open_theme_list(size: egui::Vec2) -> (Harness<'static, App>, egui::Rect) {
    let mut app = App::new(location());
    app.inspect_root_for_test();
    let mut h = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    h.run_steps(4);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    let theme_box = h.get_by_label("Theme").rect();
    h.get_by_label("Theme").click();
    h.run_steps(4);
    (h, theme_box)
}

/// In a small window the open list stays by its box: not at the top left, not over the menus.
#[test]
fn the_theme_list_stays_beside_its_box_in_a_small_window() {
    let (h, theme_box) = open_theme_list(egui::vec2(560.0, 380.0));
    let first = h.get_by_label("One Dark").rect();
    assert!(
        first.left() >= theme_box.left() && first.right() <= theme_box.right() + 1.0,
        "the list at {first:?} is not under or over its box {theme_box:?}"
    );
    // On macOS the menus are native and the window has no menu row.
    if !cfg!(target_os = "macos") {
        let menu_bottom = h.get_by_label("File").rect().bottom();
        assert!(
            first.top() >= menu_bottom,
            "the list covers the menu bar (ends {menu_bottom}): {first:?}"
        );
    }
    assert!(
        first.bottom() <= theme_box.top() || first.top() >= theme_box.bottom(),
        "the list sits on its own box"
    );
}

/// With room to spare, every theme shows and the list does not end on half a row.
#[test]
fn the_theme_list_shows_every_theme_when_the_window_is_tall() {
    let (h, theme_box) = open_theme_list(egui::vec2(1180.0, 720.0));
    let last = h.get_by_label("PuTTY Classic").rect();
    assert!(
        last.bottom() < 720.0 && last.top() > theme_box.bottom(),
        "the last theme {last:?} is cut off or not below the box"
    );
    let first = h.get_by_label("One Dark").rect();
    assert!(first.top() > theme_box.bottom());
}

#[test]
fn enter_on_quick_connect_text_it_cannot_use_says_why_and_keeps_the_text() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.get_by_label("Quick connect").click();
    h.get_by_label("Quick connect").type_text("core-sw1:ssh");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h
        .query_by_label("The port must be a number from 0 to 65535")
        .is_some());
    assert!(has_keyboard(&h, "Quick connect"));
    assert!(h.state().tab_count_for_test() == 0);
    // The line goes away on the next edit.
    h.get_by_label("Quick connect").type_text("2");
    h.run_steps(3);
    assert!(h
        .query_by_label("The port must be a number from 0 to 65535")
        .is_none());
}

#[test]
fn quick_connect_problems_are_named() {
    assert_eq!(
        crate::app::quick_connect_problem("ftp://core-sw1"),
        "Use ssh://, telnet:// or raw://"
    );
    assert!(crate::app::quick_connect_problem("raw://core-sw1").contains("needs a port"));
    assert!(crate::app::quick_connect_problem("core-sw1:ssh").contains("port must be a number"));
    assert!(crate::app::quick_connect_problem("[2001:db8::1").contains("IPv6"));
}

#[test]
fn the_welcome_text_stays_inside_the_area_right_of_the_sidebar() {
    let mut h = Harness::builder()
        .with_size(egui::vec2(560.0, 380.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(location()));
    h.run_steps(4);
    let hint = h.get_by_label_contains("Type user@host in the sidebar");
    let rect = hint.rect();
    let sidebar_right = h.get_by_label("Quick connect").rect().right();
    assert!(
        rect.left() >= sidebar_right && rect.right() <= 560.0,
        "welcome text {rect:?} spills past the sidebar ({sidebar_right}) or the window"
    );
}

#[test]
fn starting_with_a_saved_session_name_opens_it_in_a_tab() {
    let mut app = App::new(location());
    app.config
        .add_session(None, "core-sw1", target("127.0.0.1"))
        .unwrap();
    app.open_on_start("core-sw1");
    assert_eq!(app.tab_count_for_test(), 1);
    assert_eq!(app.tab_title_for_test().as_deref(), Some("core-sw1"));
}

#[test]
fn starting_with_an_ssh_link_opens_an_unsaved_host() {
    let mut app = App::new(location());
    app.open_on_start("ssh://admin@sw1.example.net:2222");
    assert_eq!(app.tab_count_for_test(), 1);
    assert_eq!(app.tab_title_for_test().as_deref(), Some("sw1.example.net"));
}

#[test]
fn starting_with_an_unknown_name_says_so_and_connects_to_nothing() {
    let mut app = App::new(location());
    app.open_on_start("no-such-session");
    assert_eq!(app.tab_count_for_test(), 0);
    assert!(
        app.error_for_test()
            .is_some_and(|e| e.contains("no-such-session") && e.contains("No saved session")),
        "{:?}",
        app.error_for_test()
    );
}

#[test]
fn the_session_asked_for_at_start_opens_on_the_first_frame() {
    let mut app = App::new(location());
    app.config
        .add_session(None, "core-sw1", target("127.0.0.1"))
        .unwrap();
    app.set_start_open("core-sw1");
    let mut h = harness(app);
    h.run_steps(2);
    assert_eq!(h.state().tab_count_for_test(), 1);
}

/// A settings folder that cannot be written to, as a read-only disk or share would be.
#[cfg(unix)]
fn read_only_settings() -> (ConfigLocation, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    std::fs::set_permissions(&place.dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let dir = place.dir.clone();
    (place, dir)
}

#[cfg(unix)]
fn writable_again(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Not a few small red lines under the quick connect field: a notice that says what is at
/// stake, with the way to try again.
#[cfg(unix)]
#[test]
fn a_failed_save_says_what_is_at_stake_and_can_be_tried_now() {
    let (place, dir) = read_only_settings();
    let mut app = App::new(place.clone());
    app.config.add_folder(None, "new");
    app.mark_dirty_for_test();
    app.save_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label_contains("Your changes are not saved yet");
    h.get_by_label_contains("If you quit now, changes since");
    h.get_by_label_contains("The settings file or its folder is read-only");
    h.get_by_label("Show in folder").click();
    h.run_steps(2);
    assert_eq!(h.state().revealed_for_test(), Some(dir.clone()));
    // Fixed, and tried at once rather than at the next retry.
    writable_again(&dir);
    h.get_by_label("Try now").click();
    h.run_steps(3);
    h.state_mut().save_for_test();
    h.run_steps(3);
    h.get_by_label("Changes saved.");
    assert!(h.query_by_label_contains("not saved yet").is_none());
    assert!(std::fs::read_to_string(place.config_file())
        .unwrap()
        .contains("new"));
}

/// The settings panel's footer gives the reason too, and the same way out.
#[cfg(unix)]
#[test]
fn the_settings_footer_says_why_it_is_not_saved() {
    let (place, dir) = read_only_settings();
    let mut app = App::new(place);
    app.hide_sidebar_for_test();
    app.inspect_root_for_test();
    app.mark_dirty_for_test();
    app.save_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Not saved: the settings file or its folder is read-only. Trying again.");
    assert_eq!(
        h.query_all_by_label("Try now").count(),
        2,
        "notice and footer"
    );
    writable_again(&dir);
}

#[test]
fn saved_passwords_can_be_locked_again_without_quitting() {
    let (mut app, ssh, ..) = locked_app_with_sessions();
    assert!(
        !app.palette_labels_for_test()
            .iter()
            .any(|l| l == "Lock saved passwords"),
        "offered while already locked"
    );
    app.unlock_vault_for_test("right");
    assert!(!app.vault_locked_for_test());
    assert!(app
        .palette_labels_for_test()
        .iter()
        .any(|l| l == "Lock saved passwords"));
    let ctx = egui::Context::default();
    app.run_command_for_test(&ctx, crate::app::Command::LockPasswords);
    assert!(app.vault_locked_for_test());
    assert!(!app
        .palette_labels_for_test()
        .iter()
        .any(|l| l == "Lock saved passwords"));
    app.open_saved_for_test(ssh);
    assert!(
        app.unlock_open_for_test(),
        "the next session did not ask again"
    );
}

#[test]
fn a_system_keychain_vault_is_never_locked_by_the_command() {
    let mut app = App::new(location());
    app.use_vault(Box::new(MemoryStore::default()));
    assert!(!app
        .palette_labels_for_test()
        .iter()
        .any(|l| l == "Lock saved passwords"));
}

/// A locked-vault app with one login that has a saved password, and sessions on it.
fn locked_app_with_sessions() -> (App, Id, Id, Id, Id) {
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    use linecon_config::secrets::SecretStore;
    let mut made =
        linecon_config::secrets::EncryptedFile::open(&place.secrets_file(), "right").unwrap();
    made.set("probe", "v").unwrap();
    drop(made);
    let mut app = App::new(place);
    let who = app.config.add_identity("netops", "netops");
    app.config.identity_mut(who).unwrap().has_password = true;
    app.config.settings.identity = Some(who);
    let mk = |app: &mut App, name: &str, protocol, host: &str, line: &str| {
        app.config
            .add_session(
                None,
                name,
                Target {
                    protocol,
                    host: host.into(),
                    line: line.into(),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    let ssh = mk(&mut app, "sw1", Protocol::Ssh, "10.0.0.1", "");
    let serial = mk(&mut app, "console", Protocol::Serial, "", "/dev/ttyUSB0");
    let telnet = mk(&mut app, "old", Protocol::Telnet, "10.0.0.2", "");
    let raw = mk(&mut app, "raw", Protocol::Raw, "10.0.0.3", "");
    (app, ssh, serial, telnet, raw)
}

#[test]
fn a_session_that_cannot_use_the_saved_password_does_not_ask_to_unlock() {
    for pick in 1..=3 {
        let (mut app, _ssh, serial, telnet, raw) = locked_app_with_sessions();
        let id = [serial, telnet, raw][pick - 1];
        app.open_saved_for_test(id);
        assert!(!app.unlock_open_for_test(), "case {pick} asked to unlock");
        assert_eq!(app.tab_count_for_test(), 1, "case {pick} did not open");
    }
}

#[test]
fn a_telnet_session_through_a_jump_host_and_ssh_still_ask_to_unlock() {
    let (mut app, ssh, _serial, telnet, _raw) = locked_app_with_sessions();
    app.open_saved_for_test(ssh);
    assert!(app.unlock_open_for_test());
    let (mut app, _ssh, _serial, telnet2, _raw) = locked_app_with_sessions();
    let _ = telnet;
    app.config.overrides_mut(telnet2).unwrap().jump_host = Some("ops@bastion".into());
    app.open_saved_for_test(telnet2);
    assert!(app.unlock_open_for_test());
}

#[test]
fn a_telnet_session_signing_in_by_itself_asks_to_unlock() {
    let (mut app, _ssh, _serial, telnet, _raw) = locked_app_with_sessions();
    app.open_saved_for_test(telnet);
    assert!(
        !app.unlock_open_for_test(),
        "asked before the setting was on"
    );
    let (mut app, _ssh, _serial, telnet, _raw) = locked_app_with_sessions();
    app.config.overrides_mut(telnet).unwrap().telnet_auto_login = Some(true);
    app.open_saved_for_test(telnet);
    assert!(app.unlock_open_for_test());
}

/// Telnet over TLS signs in the same way: the setting turns it on, and the pane gets the
/// prompts to watch for. Raw and SSH sessions never do.
#[test]
fn telnet_and_telnets_sessions_sign_in_by_themselves_once_asked_and_others_never() {
    use linecon_config::Protocol::{Raw, Ssh, Telnet, Telnets};
    for (protocol, signs_in) in [(Telnet, true), (Telnets, true), (Ssh, false), (Raw, false)] {
        let mut app = App::new(location());
        let id = session_of(&mut app, protocol);
        assert!(
            !app.would_sign_in_by_itself_for_test(id),
            "{protocol:?} off"
        );
        app.config.overrides_mut(id).unwrap().telnet_auto_login = Some(true);
        assert_eq!(
            app.would_sign_in_by_itself_for_test(id),
            signs_in,
            "{protocol:?}"
        );
    }
}

#[test]
fn only_a_telnet_session_offers_to_sign_in_by_itself_and_off_until_asked() {
    use linecon_config::Protocol::{Raw, Serial, Ssh, Telnet, Telnets};
    for (protocol, offered) in [
        (Telnet, true),
        (Telnets, true),
        (Ssh, false),
        (Raw, false),
        (Serial, false),
    ] {
        let mut s = sample();
        let id = session_of(&mut s.app, protocol);
        s.app.inspect(id);
        let mut h = harness(s.app);
        h.run_steps(3);
        assert_eq!(
            h.query_by_label("Sign in automatically").is_some(),
            offered,
            "{protocol:?}"
        );
        // Off: the prompt lists and the wait stay out of the way.
        assert!(
            h.query_by_label("Password prompts (one per line)")
                .is_none(),
            "{protocol:?}"
        );
    }
    let mut s = sample();
    let id = session_of(&mut s.app, Telnet);
    s.app.config.overrides_mut(id).unwrap().telnet_auto_login = Some(true);
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(h
        .query_by_label("User name prompts (one per line)")
        .is_some());
    assert!(h
        .query_by_label("Password prompts (one per line)")
        .is_some());
    assert!(h
        .query_by_label("Seconds to wait for each prompt")
        .is_some());
}

#[test]
fn the_unlock_prompt_says_why_it_appeared_and_what_skip_does() {
    let (app, ssh, ..) = locked_app_with_sessions();
    let mut app = app;
    app.open_saved_for_test(ssh);
    let mut h = harness(app);
    h.run_steps(2);
    assert!(
        h.query_by_label_contains("sw1 signs in").is_some(),
        "no reason shown"
    );
    assert!(
        h.query_by_label_contains("Skip opens the session")
            .is_some(),
        "Skip is not explained"
    );
    assert!(
        h.query_by_label("Passphrase").is_some(),
        "field has no label"
    );
}

/// Turns the locked app's login into one with only a saved key passphrase.
fn key_only_login(app: &mut App, marker: bool) -> Id {
    let who = app.config.settings.identity.unwrap();
    let login = app.config.identity_mut(who).unwrap();
    login.has_password = false;
    login.has_key_passphrase = marker;
    login.key_file = "/keys/id_ed25519".into();
    who
}

#[test]
fn a_saved_key_passphrase_asks_to_unlock_saved_passwords() {
    let (mut app, ssh, ..) = locked_app_with_sessions();
    key_only_login(&mut app, true);
    app.open_saved_for_test(ssh);
    assert!(app.unlock_open_for_test());
    let mut h = harness(app);
    h.run_steps(2);
    assert!(h.query_by_label_contains("saved key passphrase").is_some());
    assert!(h
        .query_by_label_contains("asks for the key passphrase there")
        .is_some());
}

#[test]
fn a_key_file_without_a_saved_passphrase_does_not_ask_to_unlock() {
    let (mut app, ssh, ..) = locked_app_with_sessions();
    key_only_login(&mut app, false);
    app.open_saved_for_test(ssh);
    assert!(!app.unlock_open_for_test());
    assert_eq!(app.tab_count_for_test(), 1);
}

#[test]
fn a_saved_key_passphrase_through_a_jump_host_does_not_ask_to_unlock() {
    let (mut app, ssh, ..) = locked_app_with_sessions();
    key_only_login(&mut app, true);
    app.config.overrides_mut(ssh).unwrap().jump_host = Some("ops@bastion".into());
    app.open_saved_for_test(ssh);
    assert!(!app.unlock_open_for_test());
    assert_eq!(app.tab_count_for_test(), 1);
}

fn locked_key_save_harness() -> (Harness<'static, App>, Id) {
    let (mut app, ssh, ..) = locked_app_with_sessions();
    let who = key_only_login(&mut app, false);
    app.add_demo_tab("sw1", Some(ssh), b"");
    app.demo_remember_key("sesame");
    let mut h = harness(app);
    h.state_mut().set_focused_live_for_test(true);
    h.run_steps(3);
    (h, who)
}

#[test]
fn a_ticked_key_passphrase_waits_for_the_vault_to_unlock() {
    let (mut h, who) = locked_key_save_harness();
    assert!(h
        .query_by_label_contains("needed to store this key passphrase")
        .is_some());
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("right");
    h.run_steps(2);
    h.get_by_label("Unlock").click();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.state().unlock_open_for_test() {
        assert!(std::time::Instant::now() < deadline, "never unlocked");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let app = h.state();
    let login = app.config.identity(who).unwrap().clone();
    assert!(login.has_key_passphrase);
    assert_eq!(
        app.vault_get(&login.key_passphrase_secret_key()).as_deref(),
        Some("sesame")
    );
}

/// A remembered key passphrase lives only in the secret store: not in the settings
/// file or an exported bundle. The session log records what the terminal shows, and the
/// passphrase is answered inside the SSH engine, so it never reaches the terminal. The
/// assistant's tools are not checked
/// here because none of them reads a login's secrets (`git grep -e vault -e secret crates/linecon/src/mcp.rs`
/// finds nothing).
#[test]
fn a_remembered_key_passphrase_stays_out_of_files() {
    let (mut h, who) = locked_key_save_harness();
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("right");
    h.run_steps(2);
    h.get_by_label("Unlock").click();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.state().unlock_open_for_test() {
        assert!(std::time::Instant::now() < deadline, "never unlocked");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.run_steps(3);
    let app = h.state_mut();
    assert!(app.config.identity(who).unwrap().has_key_passphrase);
    app.save_now_for_test();
    let saved = std::fs::read_to_string(app.config_file_for_test()).unwrap();
    assert!(
        saved.contains("has_key_passphrase"),
        "the settings were not saved"
    );
    assert!(!saved.contains("sesame"));
    let bundle = linecon_config::import::export_bundle(&app.config, None, true).unwrap();
    assert!(!bundle.contains("sesame"));
}

#[test]
fn skipping_the_unlock_leaves_the_key_passphrase_unsaved() {
    let (mut h, who) = locked_key_save_harness();
    h.get_by_label("Skip").click();
    h.run_steps(3);
    assert!(h
        .query_by_label_contains("The key passphrase was not saved")
        .is_some());
    let app = h.state();
    assert!(!app.config.identity(who).unwrap().has_key_passphrase);
}

/// The Logins section open on "ops", a login with a real key file, and the secrets asked
/// for saved under it. A locked app keeps them in a passphrase-protected file ("right").
fn login_form_harness(password: bool, key: bool, locked: bool) -> (Harness<'static, App>, Id) {
    use linecon_config::secrets::SecretStore;
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    let key_file = place.dir.join("id_ed25519");
    std::fs::write(&key_file, b"key").unwrap();
    let secrets = place.secrets_file();
    if locked {
        let mut made = linecon_config::secrets::EncryptedFile::open(&secrets, "right").unwrap();
        made.set("probe", "v").unwrap();
    }
    let mut app = App::new(place);
    let ops = app.config.add_identity("ops", "netops");
    let login = app.config.identity_mut(ops).unwrap();
    login.key_file = key_file.to_string_lossy().into_owned();
    login.has_password = password;
    login.has_key_passphrase = key;
    let login = login.clone();
    let mut store: Box<dyn SecretStore> = if locked {
        Box::new(linecon_config::secrets::EncryptedFile::open(&secrets, "right").unwrap())
    } else {
        Box::<MemoryStore>::default()
    };
    if password {
        store.set(&login.secret_key(), "pw").unwrap();
    }
    if key {
        store.set(&login.key_passphrase_secret_key(), "kp").unwrap();
    }
    if !locked {
        app.use_vault(store);
    }
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Logins");
    h.get_by_label_contains("ops \u{b7} ").click();
    h.run_steps(3);
    (h, ops)
}

fn ops_login(h: &Harness<'static, App>, ops: Id) -> linecon_config::Identity {
    h.state().config.identity(ops).unwrap().clone()
}

/// Types the vault's passphrase into an open unlock prompt and waits for it to open.
fn unlock_with_right(h: &mut Harness<'static, App>) {
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("right");
    h.run_steps(2);
    h.get_by_label("Unlock").click();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.state().unlock_open_for_test() {
        assert!(std::time::Instant::now() < deadline, "never unlocked");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn forget_passphrase_shows_only_with_a_saved_key_passphrase() {
    let (h, _) = login_form_harness(false, false, false);
    assert!(h.query_by_label("Forget passphrase").is_none());
    let (h, _) = login_form_harness(false, true, false);
    assert!(h.query_by_label("Forget passphrase").is_some());
}

#[test]
fn forget_passphrase_removes_it_and_the_copy_in_memory() {
    let (mut h, ops) = login_form_harness(false, true, false);
    let path = ops_login(&h, ops).key_file;
    crate::key_passphrases::remember(&path, crate::key_passphrases::stamp(&path), "kp");
    assert!(crate::key_passphrases::recall(&path, crate::key_passphrases::stamp(&path)).is_some());
    h.get_by_label("Forget passphrase").click();
    h.run_steps(3);
    let login = ops_login(&h, ops);
    assert!(!login.has_key_passphrase);
    assert!(h
        .state()
        .vault_get(&login.key_passphrase_secret_key())
        .is_none());
    assert!(
        crate::key_passphrases::recall(&path, crate::key_passphrases::stamp(&path)).is_none(),
        "the next connect would not ask"
    );
    assert!(h.query_by_label("Forget passphrase").is_none());
}

#[test]
fn forget_passphrase_keeps_the_password() {
    let (mut h, ops) = login_form_harness(true, true, false);
    h.get_by_label("Forget passphrase").click();
    h.run_steps(3);
    let login = ops_login(&h, ops);
    assert!(login.has_password);
    assert_eq!(
        h.state().vault_get(&login.secret_key()).as_deref(),
        Some("pw")
    );
}

#[test]
fn forget_password_keeps_the_key_passphrase() {
    let (mut h, ops) = login_form_harness(true, true, false);
    h.get_by_label("Forget").click();
    h.run_steps(3);
    let login = ops_login(&h, ops);
    assert!(!login.has_password);
    assert!(login.has_key_passphrase);
    assert_eq!(
        h.state()
            .vault_get(&login.key_passphrase_secret_key())
            .as_deref(),
        Some("kp")
    );
}

#[test]
fn forget_passphrase_asks_to_unlock_first() {
    let (mut h, ops) = login_form_harness(false, true, true);
    h.get_by_label("Forget passphrase").click();
    h.run_steps(3);
    assert!(h.state().unlock_open_for_test());
    assert!(h
        .query_by_label_contains("needed to remove this saved key passphrase")
        .is_some());
    assert!(
        ops_login(&h, ops).has_key_passphrase,
        "forgotten while locked"
    );
}

#[test]
fn the_login_form_names_each_field_for_what_it_does() {
    let (h, _ops) = login_form_harness(false, false, false);
    assert!(
        h.query_by_label_contains("Name in linecon").is_some(),
        "the record's own name needs a label that says so"
    );
    assert!(h.query_by_label("Login name").is_none());
}

#[test]
fn the_key_file_browse_button_fills_in_the_path() {
    let (mut h, ops) = login_form_harness(false, false, false);
    h.state_mut()
        .choose_key_file_for_test(std::path::Path::new("/home/sam/.ssh/id_picked"));
    h.get_by_label("Browse…").click();
    h.run_steps(4);
    assert_eq!(ops_login(&h, ops).key_file, "/home/sam/.ssh/id_picked");
}

#[test]
fn changing_the_key_file_removes_its_saved_passphrase() {
    let (mut h, ops) = login_form_harness(true, true, false);
    h.get_by_label("Key file (.ppk or OpenSSH)").click();
    h.run_steps(2);
    h.get_by_label("Key file (.ppk or OpenSSH)").type_text("2");
    h.run_steps(3);
    let login = ops_login(&h, ops);
    assert_eq!(login.key_file, "2", "the key file did not change");
    assert!(!login.has_key_passphrase);
    assert!(h
        .state()
        .vault_get(&login.key_passphrase_secret_key())
        .is_none());
    assert_eq!(
        h.state().vault_get(&login.secret_key()).as_deref(),
        Some("pw")
    );
}

#[test]
fn changing_the_key_file_while_locked_removes_the_passphrase_after_unlock() {
    let (mut h, ops) = login_form_harness(true, true, true);
    h.get_by_label("Key file (.ppk or OpenSSH)").click();
    h.run_steps(2);
    h.get_by_label("Key file (.ppk or OpenSSH)").type_text("2");
    h.run_steps(3);
    assert!(!ops_login(&h, ops).has_key_passphrase);
    h.state_mut().open_unlock_for_test();
    h.run_steps(2);
    unlock_with_right(&mut h);
    let login = ops_login(&h, ops);
    assert_eq!(
        h.state().vault_get(&login.secret_key()).as_deref(),
        Some("pw"),
        "the vault did not open"
    );
    assert!(h
        .state()
        .vault_get(&login.key_passphrase_secret_key())
        .is_none());
}

#[test]
fn forgetting_a_key_passphrase_while_locked_removes_it_after_unlock() {
    let (mut h, ops) = login_form_harness(true, true, true);
    h.get_by_label("Forget passphrase").click();
    h.run_steps(3);
    unlock_with_right(&mut h);
    h.run_steps(2);
    let login = ops_login(&h, ops);
    assert_eq!(
        h.state().vault_get(&login.secret_key()).as_deref(),
        Some("pw"),
        "the vault did not open"
    );
    assert!(
        h.state()
            .vault_get(&login.key_passphrase_secret_key())
            .is_none(),
        "the key passphrase is still saved after unlocking"
    );
    assert!(!login.has_key_passphrase);
}

#[test]
fn forgetting_a_password_while_locked_removes_it_after_unlock() {
    let (mut h, ops) = login_form_harness(true, true, true);
    h.get_by_label("Forget").click();
    h.run_steps(3);
    unlock_with_right(&mut h);
    h.run_steps(2);
    let login = ops_login(&h, ops);
    assert_eq!(
        h.state()
            .vault_get(&login.key_passphrase_secret_key())
            .as_deref(),
        Some("kp"),
        "the vault did not open"
    );
    assert!(
        h.state().vault_get(&login.secret_key()).is_none(),
        "the password is still saved after unlocking"
    );
    assert!(!login.has_password);
}

#[test]
fn forgetting_a_key_passphrase_while_locked_drops_the_copy_in_memory_at_once() {
    let (mut h, ops) = login_form_harness(false, true, true);
    let key_file = ops_login(&h, ops).key_file;
    crate::key_passphrases::remember(&key_file, crate::key_passphrases::stamp(&key_file), "kp");
    h.get_by_label("Forget passphrase").click();
    h.run_steps(3);
    assert!(
        crate::key_passphrases::recall(&key_file, crate::key_passphrases::stamp(&key_file))
            .is_none(),
        "the key passphrase is still kept in memory"
    );
}

#[test]
fn a_key_passphrase_no_login_uses_is_removed_on_unlock() {
    // As left by a key file changed while locked, then a quit before unlocking.
    let (mut h, ops) = login_form_harness(true, true, true);
    h.state_mut()
        .config
        .identity_mut(ops)
        .unwrap()
        .has_key_passphrase = false;
    h.state_mut().open_unlock_for_test();
    h.run_steps(2);
    unlock_with_right(&mut h);
    let login = ops_login(&h, ops);
    assert_eq!(
        h.state().vault_get(&login.secret_key()).as_deref(),
        Some("pw"),
        "the vault did not open"
    );
    assert!(
        h.state()
            .vault_get(&login.key_passphrase_secret_key())
            .is_none(),
        "a key passphrase no login uses stayed saved"
    );
}

#[test]
fn deleting_a_login_removes_both_saved_secrets() {
    let (mut h, ops) = login_form_harness(true, true, false);
    let login = ops_login(&h, ops);
    h.get_by_label("Delete login").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Delete login").click();
    h.run_steps(3);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    assert!(h.state().config.identity(ops).is_none());
    assert!(h.state().vault_get(&login.secret_key()).is_none());
    assert!(h
        .state()
        .vault_get(&login.key_passphrase_secret_key())
        .is_none());
}

#[test]
fn deleting_a_login_with_a_saved_key_passphrase_asks_first() {
    let (mut h, ops) = login_form_harness(false, true, false);
    h.get_by_label("Delete login").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Delete login").click();
    h.run_steps(3);
    h.get_by_label_contains("saved key passphrase is removed too");
    assert!(h.state().config.identity(ops).is_some());
}

#[test]
fn unlock_is_disabled_until_something_is_typed() {
    use egui_kittest::kittest::NodeT;
    let place = location();
    // An existing vault, so the dialog unlocks rather than choosing a new passphrase.
    std::fs::create_dir_all(&place.dir).unwrap();
    let mut made =
        linecon_config::secrets::EncryptedFile::open(&place.secrets_file(), "right").unwrap();
    linecon_config::secrets::SecretStore::set(&mut made, "probe", "value").unwrap();
    drop(made);
    let mut app = App::new(place);
    app.open_unlock_for_test();
    let mut h = harness(app);
    h.run_steps(2);
    assert!(h.get_by_label("Unlock").accesskit_node().is_disabled());
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("x");
    h.run_steps(1);
    assert!(!h.get_by_label("Unlock").accesskit_node().is_disabled());
}

#[test]
fn a_wrong_passphrase_is_reported_in_plain_words() {
    use linecon_config::secrets::SecretError;
    for e in [
        SecretError::BadPassphrase,
        SecretError::Corrupt("header"),
        SecretError::Unavailable("none".into()),
        SecretError::Io(std::io::Error::other("disk")),
    ] {
        let text = crate::app::unlock_error_text(&e);
        assert!(!text.contains("secret file"), "{text}");
        assert!(text.chars().next().unwrap().is_uppercase(), "{text}");
        assert!(text.ends_with('.'), "{text}");
    }
    assert_eq!(
        crate::app::unlock_error_text(&SecretError::BadPassphrase),
        "That passphrase is not right. Try again."
    );
}

#[test]
fn alt_shift_arrows_move_the_divider_and_leave_the_focus_alone() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.split_demo(TOP);
    let mut h = harness(s.app);
    h.run_steps(3);
    let focus = h.state().focused_pane_for_test();
    assert_eq!(h.state().split_ratios_for_test(), [0.5]);
    let both = egui::Modifiers::ALT | egui::Modifiers::SHIFT;
    h.key_press_modifiers(both, egui::Key::ArrowRight);
    h.run_steps(3);
    let moved = h.state().split_ratios_for_test()[0];
    assert!((moved - 0.55).abs() < 1e-4, "{moved}");
    h.key_press_modifiers(both, egui::Key::ArrowLeft);
    h.run_steps(3);
    assert!((h.state().split_ratios_for_test()[0] - 0.5).abs() < 1e-4);
    assert_eq!(h.state().focused_pane_for_test(), focus);
}

#[test]
fn a_double_click_on_a_divider_makes_both_sides_equal() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.split_demo(TOP);
    let mut h = harness(s.app);
    h.run_steps(3);
    let both = egui::Modifiers::ALT | egui::Modifiers::SHIFT;
    for _ in 0..4 {
        h.key_press_modifiers(both, egui::Key::ArrowRight);
        h.run_steps(2);
    }
    assert!(h.state().split_ratios_for_test()[0] > 0.6);
    let handle = h.ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<egui::Rect>>(egui::Id::unique("split-handles"))
            .last()
            .copied()
            .unwrap()
    });
    let pos = handle.center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.step();
    for _ in 0..2 {
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.step();
    }
    h.run_steps(3);
    assert!((h.state().split_ratios_for_test()[0] - 0.5).abs() < 1e-4);
}

fn zoom_mods() -> egui::Modifiers {
    if cfg!(target_os = "macos") {
        egui::Modifiers::MAC_CMD
    } else {
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT
    }
}

#[test]
fn zoom_fills_the_tab_with_one_pane_and_toggles_back() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.split_demo(TOP);
    let mut h = harness(s.app);
    h.run_steps(3);
    assert!(!h.state().zoomed_for_test());
    h.key_press_modifiers(zoom_mods(), egui::Key::Z);
    h.run_steps(3);
    assert!(h.state().zoomed_for_test());
    h.key_press_modifiers(zoom_mods(), egui::Key::Z);
    h.run_steps(3);
    assert!(!h.state().zoomed_for_test());
}

#[test]
fn zoom_does_nothing_on_a_single_pane_and_ends_when_the_focus_moves() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.key_press_modifiers(zoom_mods(), egui::Key::Z);
    h.run_steps(3);
    assert!(
        !h.state().zoomed_for_test(),
        "one pane has nothing to zoom out of"
    );
    h.state_mut().split_demo(TOP);
    h.run_steps(3);
    h.key_press_modifiers(zoom_mods(), egui::Key::Z);
    h.run_steps(3);
    assert!(h.state().zoomed_for_test());
    h.key_press_modifiers(egui::Modifiers::ALT, egui::Key::ArrowRight);
    h.run_steps(3);
    assert!(
        !h.state().zoomed_for_test(),
        "stepping to another pane leaves the zoom"
    );
}

#[test]
fn focus_moves_by_direction_with_the_command_and_alt_arrows() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.split_demo(TOP);
    let mut h = harness(s.app);
    h.run_steps(3);
    let first = h.state().focused_pane_for_test();
    let mods = zoom_mods() | egui::Modifiers::ALT;
    h.key_press_modifiers(mods, egui::Key::ArrowLeft);
    h.run_steps(3);
    assert_eq!(
        h.state().focused_pane_for_test(),
        first,
        "nothing further left"
    );
    h.key_press_modifiers(mods, egui::Key::ArrowRight);
    h.run_steps(3);
    let right = h.state().focused_pane_for_test();
    assert_ne!(right, first, "right moved the focus");
    h.key_press_modifiers(mods, egui::Key::ArrowRight);
    h.run_steps(3);
    assert_eq!(
        h.state().focused_pane_for_test(),
        right,
        "nothing further right"
    );
    h.key_press_modifiers(mods, egui::Key::ArrowLeft);
    h.run_steps(3);
    assert_eq!(h.state().focused_pane_for_test(), first);
}

#[test]
fn every_divider_key_is_shown_in_the_session_menu() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let hints = s.app.session_menu_hints_for_test();
    for label in [
        "Move Divider Right",
        "Move Divider Left",
        "Move Divider Down",
        "Move Divider Up",
    ] {
        assert!(
            hints.iter().any(|(l, hint)| l == label && !hint.is_empty()),
            "{label} shows its key"
        );
    }
}

/// The theme names in the order the Theme list shows them.
fn theme_list() -> Vec<String> {
    crate::themes::builtin()
        .into_iter()
        .map(|t| t.name)
        .collect()
}

/// Global settings open on Terminal, with `theme` chosen and the Theme box focused.
fn theme_box_focused(theme: &str) -> Harness<'static, App> {
    use egui::accesskit::Role;
    let mut app = App::new(location());
    app.config.settings.theme = Some(theme.into());
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    row_control(&h, Role::ComboBox, "Theme").focus();
    h.run_steps(2);
    h
}

fn press(h: &mut Harness<'static, App>, key: egui::Key) {
    h.key_press(key);
    h.run_steps(2);
}

fn chosen_theme(h: &Harness<'static, App>) -> Option<String> {
    h.state().config.settings.theme.clone()
}

/// Whether the Theme list is open: its entries are on screen, not just the chosen one.
fn theme_list_open(h: &Harness<'static, App>, other: &str) -> bool {
    h.query_by_label(other).is_some()
}

#[test]
fn a_dropdown_list_opens_and_moves_with_the_keyboard() {
    let names = theme_list();
    let mut h = theme_box_focused(&names[1]);

    // Down opens the list on the current entry, and Up and Down move from there.
    press(&mut h, egui::Key::ArrowDown);
    assert!(theme_list_open(&h, &names[0]), "Down opens the list");
    press(&mut h, egui::Key::ArrowDown);
    press(&mut h, egui::Key::ArrowDown);
    press(&mut h, egui::Key::ArrowUp);
    press(&mut h, egui::Key::Enter);
    assert_eq!(chosen_theme(&h), Some(names[2].clone()));
    assert!(!theme_list_open(&h, &names[0]), "Enter closes the list");

    // Space opens it too, and End goes to the last entry.
    press(&mut h, egui::Key::Space);
    assert!(theme_list_open(&h, &names[0]), "Space opens the list");
    press(&mut h, egui::Key::End);
    press(&mut h, egui::Key::Space);
    assert_eq!(chosen_theme(&h), names.last().cloned());

    // Enter opens it, and Home goes to the first.
    press(&mut h, egui::Key::Enter);
    assert!(theme_list_open(&h, &names[0]), "Enter opens the list");
    press(&mut h, egui::Key::Home);
    press(&mut h, egui::Key::Enter);
    assert_eq!(chosen_theme(&h), Some(names[0].clone()));
}

#[test]
fn moving_through_the_theme_list_previews_a_theme_and_esc_puts_the_old_one_back() {
    let names = theme_list();
    let mut h = theme_box_focused(&names[1]);
    let previewed =
        |h: &Harness<'static, App>| h.state().theme_preview_for_test().map(String::from);
    assert_eq!(previewed(&h), None);

    press(&mut h, egui::Key::ArrowDown);
    press(&mut h, egui::Key::ArrowDown);
    h.run_steps(2);
    assert_eq!(
        previewed(&h),
        Some(names[2].clone()),
        "Down previews the next theme"
    );
    assert_eq!(
        chosen_theme(&h),
        Some(names[1].clone()),
        "nothing is chosen yet"
    );

    press(&mut h, egui::Key::Escape);
    h.run_steps(2);
    assert_eq!(previewed(&h), None, "Esc ends the preview");
    assert_eq!(
        chosen_theme(&h),
        Some(names[1].clone()),
        "and keeps the old theme"
    );
}

#[test]
fn pointing_at_a_theme_in_the_list_previews_it_and_esc_puts_the_old_one_back() {
    let names = theme_list();
    let mut h = theme_box_focused(&names[1]);
    press(&mut h, egui::Key::ArrowDown);
    h.run_steps(2);
    let target = &names[3];
    h.get_all_by_role_and_label(egui::accesskit::Role::Button, target.as_str())
        .next()
        .expect("the entry is listed")
        .hover();
    h.run_steps(3);
    assert_eq!(
        h.state().theme_preview_for_test().map(String::from),
        Some(target.clone()),
        "pointing at an entry previews it"
    );
    assert_eq!(chosen_theme(&h), Some(names[1].clone()));
    press(&mut h, egui::Key::Escape);
    h.run_steps(2);
    assert_eq!(h.state().theme_preview_for_test(), None);
    assert_eq!(chosen_theme(&h), Some(names[1].clone()));
}

#[test]
fn typing_in_an_open_dropdown_list_jumps_to_an_entry_starting_with_it() {
    let names = theme_list();
    let starts = |prefix: &str| {
        names
            .iter()
            .filter(|n| n.to_lowercase().starts_with(prefix))
            .count()
    };
    // A name that shares its first letter with another, so one letter is not enough: type
    // as much of it as it takes to tell it apart.
    let (target, typed) = names
        .iter()
        .skip(1)
        .filter(|n| starts(&n[..1].to_lowercase()) > 1)
        .find_map(|n| {
            let len = (2..=n.len()).find(|&l| starts(&n[..l].to_lowercase()) == 1)?;
            Some((n.clone(), n[..len].to_lowercase()))
        })
        .expect("two themes start with the same letter");
    let mut h = theme_box_focused(&names[0]);
    press(&mut h, egui::Key::ArrowDown);
    for c in typed.chars() {
        h.event(egui::Event::Text(c.to_string()));
        h.run_steps(2);
    }
    press(&mut h, egui::Key::Enter);
    assert_eq!(chosen_theme(&h), Some(target));
}

#[test]
fn escape_closes_a_dropdown_list_without_changing_it() {
    let names = theme_list();
    let mut h = theme_box_focused(&names[1]);
    press(&mut h, egui::Key::ArrowDown);
    press(&mut h, egui::Key::ArrowDown);
    press(&mut h, egui::Key::Escape);
    assert!(!theme_list_open(&h, &names[0]), "Esc closes the list");
    assert_eq!(chosen_theme(&h), Some(names[1].clone()));
}

/// Enter in the New session dialog saves, but not while a list is open: there it picks.
#[test]
fn enter_in_the_new_session_folder_list_picks_a_folder_and_does_not_save() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let mut s = sample();
    let folder = s.app.config.add_folder(None, "Lab").unwrap();
    s.app.selected_node_for_test(folder);
    s.app.start_new_session_in_selection_for_test();
    let mut h = harness(s.app);
    h.run_steps(4);
    // Ready to save: a name and a host.
    h.event(egui::Event::Text("inside".into()));
    h.run_steps(2);
    press(&mut h, egui::Key::Tab);
    press(&mut h, egui::Key::Tab);
    h.event(egui::Event::Text("10.0.0.9".into()));
    h.run_steps(2);
    let shown = |h: &Harness<'static, App>| {
        row_control(h, Role::ComboBox, "Folder")
            .accesskit_node()
            .value()
    };
    assert_eq!(shown(&h).as_deref(), Some("Lab"));
    row_control(&h, Role::ComboBox, "Folder").focus();
    h.run_steps(2);
    press(&mut h, egui::Key::ArrowDown);
    press(&mut h, egui::Key::Home);
    press(&mut h, egui::Key::Enter);
    assert_eq!(shown(&h).as_deref(), Some("Top level"));
    assert!(
        session_named(h.state(), "inside").is_none(),
        "nothing saved"
    );
}

/// A transfer running in a tab you are not looking at still shows on its tab (#226).
#[test]
fn a_transfer_in_a_background_tab_shows_its_percent_on_the_tab() {
    let mut h = files_harness();
    h.state_mut().files_pane_set_progress(25, Some(100));
    h.state_mut().add_demo_tab("in front", None, b"");
    h.run_steps(3);
    assert!(
        h.query_by_label("transfer 25%").is_some(),
        "the background tab shows no sign of the transfer"
    );
    h.state_mut().set_active_tab_for_test(0);
    h.run_steps(3);
    assert!(
        h.query_by_label("transfer 25%").is_none(),
        "marked though the tab is in front"
    );
}

/// The session's row in the sidebar carries the running transfer too (#226).
#[test]
fn a_running_transfer_shows_on_the_sessions_sidebar_row() {
    let mut h = files_harness();
    h.state_mut().files_pane_set_progress(25, Some(100));
    h.run_steps(3);
    assert!(
        h.query_by_label("core-sw1 (transfer 25%)").is_some(),
        "the sidebar row shows no transfer"
    );
}

/// The row's settings button must not cover its transfer mark.
#[test]
fn a_selected_sidebar_row_shows_the_whole_transfer_mark() {
    fn find(shape: &egui::Shape, text: &str, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| find(s, text, out)),
            egui::Shape::Text(t) if t.galley.text() == text => {
                out.push(t.galley.rect.translate(t.pos.to_vec2()));
            }
            _ => {}
        }
    }
    let mut h = files_harness();
    h.state_mut().files_pane_set_progress(25, Some(100));
    h.run_steps(3);
    h.get_by_label("core-sw1 (transfer 25%)").hover();
    h.run_steps(3);
    // The tab shows the same words, so the one on the row is picked by its height.
    let row = h.get_by_label("core-sw1 (transfer 25%)").rect();
    let painted = |text: &str| {
        let mut out = Vec::new();
        for clipped in &h.output().shapes {
            find(&clipped.shape, text, &mut out);
        }
        out.retain(|r| row.y_range().contains(r.center().y));
        assert_eq!(out.len(), 1, "{text} on the row: {out:?}");
        out[0]
    };
    let (mark, dots) = (painted("transfer 25%"), painted("···"));
    assert!(
        !mark.intersects(dots),
        "the settings button covers the mark: {mark:?} under {dots:?}"
    );
}

/// A transfer that ends while its tab is behind says so on the tab, until the tab is seen (#226).
#[test]
fn a_transfer_that_ends_in_a_background_tab_says_so_until_seen() {
    let mut h = files_harness();
    h.state_mut().files_pane_set_progress(25, Some(100));
    h.state_mut().add_demo_tab("in front", None, b"");
    h.run_steps(3);
    h.state_mut().files_pane_set_result_in_tab(0, false);
    h.run_steps(3);
    assert!(h.query_by_label("transfer failed").is_some());
    h.state_mut().set_active_tab_for_test(0);
    h.run_steps(3);
    h.state_mut().set_active_tab_for_test(1);
    h.run_steps(3);
    assert!(
        h.query_by_label("transfer failed").is_none(),
        "still marked after the tab was seen"
    );
}

/// Opens a tab on an offline pane standing in for a device, and returns the pane. The bell
/// tests hand it output themselves, so they never wait on a connection.
fn open_bell_device(h: &mut Harness<'static, App>) -> crate::app::PaneId {
    h.state_mut().add_demo_tab("device", None, b"ready\r\n");
    h.run_steps(2);
    h.state().focused_pane_for_test().unwrap()
}

/// The device rings the bell, the way a session hands its pane output, and the app runs a few
/// frames to act on it.
fn ring(h: &mut Harness<'static, App>, pane: crate::app::PaneId) {
    h.state_mut().device_sends_for_test(pane, b"\x07rung\r\n");
    h.run_steps(3);
}

/// A device's bell, rung while its tab is in the background (#305).
#[test]
fn a_bell_in_a_background_tab_marks_the_tab_until_it_is_seen() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let pane = open_bell_device(&mut h);
    h.state_mut().add_demo_tab("in front", None, b"");
    h.run_steps(3);
    assert!(h.query_by_label("bell").is_none());
    ring(&mut h, pane);
    assert!(
        h.query_by_label("bell").is_some(),
        "the background tab shows no sign of the bell"
    );
    h.state_mut().set_active_tab_for_test(0);
    h.run_steps(3);
    assert!(
        h.query_by_label("bell").is_none(),
        "the mark stayed once seen"
    );
}

/// A watched word in a session out of sight marks its tab, but only when the setting is on and
/// only for the words the user added (#706).
#[test]
fn a_watched_word_in_a_background_tab_marks_the_tab_only_when_asked() {
    let watched = |on: bool| {
        let mut h = harness(App::new(location()));
        h.run_steps(3);
        let root = &mut h.state_mut().config_mut_for_test().settings;
        root.notify_words = Some(on);
        let mut words = linecon_config::Keywords::default();
        words.added.push(linecon_config::CustomKeyword {
            word: "Panic".into(),
            group: linecon_config::KeywordGroup::Bad,
        });
        root.highlight_words = Some(words);
        let pane = open_bell_device(&mut h);
        h.state_mut().add_demo_tab("in front", None, b"");
        h.run_steps(3);
        // A built-in word that was not added, and a word that only contains the watched one.
        h.state_mut()
            .device_sends_for_test(pane, b"link down\r\npanicked\r\n");
        h.run_steps(3);
        let before = h.query_by_label("bell").is_some();
        h.state_mut()
            .device_sends_for_test(pane, b"kernel PANIC: oops\r\n");
        h.run_steps(3);
        (before, h.query_by_label("bell").is_some())
    };
    assert_eq!(
        watched(true),
        (false, true),
        "marked on the added word only"
    );
    assert_eq!(watched(false), (false, false), "off by default");
}

/// Sets up a watched word, the tab flag and the system notification, with the device out of
/// sight, and returns the harness and the device's pane.
fn watched_word_setup(
    flag: bool,
    system: bool,
    hidden: bool,
) -> (Harness<'static, App>, crate::app::PaneId) {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let root = &mut h.state_mut().config_mut_for_test().settings;
    root.notify_words = Some(flag);
    root.notify_system = Some(system);
    let mut words = linecon_config::Keywords::default();
    words.added.push(linecon_config::CustomKeyword {
        word: "Panic".into(),
        group: linecon_config::KeywordGroup::Bad,
    });
    root.highlight_words = Some(words);
    let pane = open_bell_device(&mut h);
    if hidden {
        h.state_mut().add_demo_tab("in front", None, b"");
        h.run_steps(3);
    }
    (h, pane)
}

/// A watched word out of sight asks for one system notification, and only when that setting and
/// the tab flag are both on (#706).
#[test]
fn a_watched_word_out_of_sight_sends_a_system_notification_only_when_asked() {
    let sent = |flag: bool, system: bool| {
        let (mut h, pane) = watched_word_setup(flag, system, true);
        h.state_mut()
            .device_sends_for_test(pane, b"kernel PANIC: oops\r\n");
        h.run_steps(3);
        h.state().word_notices_for_test()
    };
    assert_eq!(sent(true, true), 1, "on");
    assert_eq!(sent(true, false), 0, "off by default");
    assert_eq!(sent(false, true), 0, "needs the tab flag");
    assert_eq!(sent(false, false), 0, "both off");
}

/// A word in the tab in front, in the focused window, is already seen, so it does not notify.
#[test]
fn a_watched_word_in_sight_sends_no_system_notification() {
    let (mut h, pane) = watched_word_setup(true, true, false);
    h.state_mut()
        .device_sends_for_test(pane, b"kernel PANIC: oops\r\n");
    h.run_steps(3);
    assert_eq!(h.state().word_notices_for_test(), 0);
}

/// With everything minimized, a torn-off window in front gets no more input of its own, so what
/// it last said (in front) is stale. A watched word there still notifies.
#[test]
fn a_watched_word_in_a_minimized_torn_off_window_notifies() {
    let (mut h, pane) = watched_word_setup(true, true, true);
    let ctx = h.ctx.clone();
    // Back to the device's tab, and out to its own window.
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::PreviousTab);
    h.run_steps(2);
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::MoveTabToNewWindow);
    h.run_steps(3);
    assert_eq!(h.state().front_window_for_test(), 1);
    assert_eq!(h.state().window_panes_for_test(1)[0].1, pane);
    let child = h.state().window_viewport_for_test(1);
    // As eframe does when every window is hidden: only the main window's input is refreshed.
    let mut input = egui::RawInput::default();
    for id in [egui::ViewportId::ROOT, child] {
        let info = input.viewports.entry(id).or_default();
        info.minimized = Some(true);
        info.focused = Some(false);
    }
    input.focused = false;
    h.state_mut()
        .device_sends_for_test(pane, b"kernel PANIC: oops\r\n");
    let app = h.state_mut();
    let _ = ctx.run_logic(&input, |ctx| app.tick_while_hidden(ctx));
    assert_eq!(app.word_notices_for_test(), 1);
}

/// A stream of hits sends one notification for a session, not one per line.
#[test]
fn a_stream_of_watched_words_sends_one_system_notification() {
    let (mut h, pane) = watched_word_setup(true, true, true);
    for _ in 0..3 {
        h.state_mut()
            .device_sends_for_test(pane, b"kernel PANIC: oops\r\n");
        h.run_steps(3);
    }
    assert_eq!(h.state().word_notices_for_test(), 1);
}

#[test]
fn with_the_bell_off_a_background_tab_is_not_marked() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().config.bell = linecon_config::Bell::Off;
    let pane = open_bell_device(&mut h);
    h.state_mut().add_demo_tab("in front", None, b"");
    h.run_steps(3);
    ring(&mut h, pane);
    assert!(h.query_by_label("bell").is_none());
    assert!(!h.state().bell_flashed_for_test());
}

#[test]
fn the_bell_sound_is_off_until_chosen() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let pane = open_bell_device(&mut h);
    ring(&mut h, pane);
    assert_eq!(h.state().bell_sounds_for_test(), 0, "sounded unasked");
}

#[test]
fn a_stream_of_bells_sounds_once() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().config.bell_sound = true;
    let pane = open_bell_device(&mut h);
    ring(&mut h, pane);
    ring(&mut h, pane);
    assert_eq!(h.state().bell_sounds_for_test(), 1, "a stream sounds once");
}

#[test]
fn the_bell_sound_works_with_the_flash_off() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().config.bell = linecon_config::Bell::Off;
    h.state_mut().config.bell_sound = true;
    let pane = open_bell_device(&mut h);
    h.state_mut().add_demo_tab("in front", None, b"");
    h.run_steps(3);
    ring(&mut h, pane);
    assert_eq!(h.state().bell_sounds_for_test(), 1);
    assert!(
        h.query_by_label("bell").is_none(),
        "marked with the flash off"
    );
}

#[test]
fn a_bell_in_the_tab_in_front_flashes_without_a_mark() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let pane = open_bell_device(&mut h);
    assert!(!h.state().bell_flashed_for_test());
    ring(&mut h, pane);
    assert!(h.state().bell_flashed_for_test(), "no flash");
    assert!(h.query_by_label("bell").is_none(), "marked though in sight");
}

#[test]
fn the_bell_setting_is_in_the_global_settings() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().inspect_root_for_test();
    h.run_steps(3);
    assert!(h.query_by_label("Terminal bell").is_some());
}

const CAMPBELL_SCHEME: &str = r##"{"name":"Campbell","foreground":"#CCCCCC","background":"#0C0C0C",
      "cursorColor":"#FFFFFF","selectionBackground":"#FFFFFF",
      "black":"#0C0C0C","red":"#C50F1F","green":"#13A10E","yellow":"#C19C00","blue":"#0037DA",
      "purple":"#881798","cyan":"#3A96DD","white":"#CCCCCC","brightBlack":"#767676",
      "brightRed":"#E74856","brightGreen":"#16C60C","brightYellow":"#F9F1A5","brightBlue":"#3B78FF",
      "brightPurple":"#B4009E","brightCyan":"#61D6D6","brightWhite":"#F2F2F2"}"##;

/// An app with the sample sessions, Campbell imported, and the global Terminal settings open.
fn settings_with_imported_scheme(tag: &str) -> (Harness<'static, App>, Id, PathBuf) {
    let s = sample();
    let id = s.core_sw;
    let dir = std::env::temp_dir().join(format!("linecon-rm-theme-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Campbell.json");
    std::fs::write(&path, CAMPBELL_SCHEME).unwrap();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.input_mut()
        .dropped_files
        .push(std::sync::Arc::new(Dropped(path)));
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::GlobalSettings);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    (h, id, dir)
}

/// The file in the themes folder can be imported like any other, and stays as it was (#873).
#[test]
fn importing_a_scheme_from_the_themes_folder_keeps_its_file() {
    let (mut h, _, dir) = settings_with_imported_scheme("own-file");
    let own = h.state().themes_dir_for_test().join("Campbell.json");
    h.input_mut()
        .dropped_files
        .push(std::sync::Arc::new(Dropped(own.clone())));
    h.run_steps(3);
    assert_eq!(std::fs::read_to_string(&own).unwrap(), CAMPBELL_SCHEME);
    assert_eq!(h.state().error_for_test(), None);
    let _ = std::fs::remove_dir_all(dir);
}

/// An imported scheme nobody uses is removed with one click, and its file goes too (#287).
#[test]
fn an_unused_imported_scheme_can_be_removed_from_the_global_settings() {
    let (mut h, _, dir) = settings_with_imported_scheme("unused");
    let themes_dir = h.state().themes_dir_for_test();
    assert!(themes_dir.join("Campbell.json").exists());
    // The drop made it the global theme, so put the global theme back first.
    h.state_mut().config.settings.theme = None;
    h.run_steps(2);
    let remove = h.get_by_label("Remove");
    remove.scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Remove").click();
    h.run_steps(3);
    assert!(
        !themes_dir.join("Campbell.json").exists(),
        "file is still there"
    );
    let labels = h.state().palette_labels_for_test();
    assert!(!labels.iter().any(|l| l.contains("Campbell")), "{labels:?}");
    assert_eq!(
        h.state().info_for_test(),
        Some("Removed the theme \"Campbell\".")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// One in use asks first and says how many. Removing it sends them back to what they inherit.
#[test]
fn removing_a_scheme_in_use_asks_and_falls_back_to_the_default() {
    let (mut h, id, dir) = settings_with_imported_scheme("inuse");
    h.state_mut().config.overrides_mut(id).unwrap().theme = Some("Campbell".into());
    // The drop made Campbell the global theme as well.
    assert_eq!(h.state().config.settings.theme.as_deref(), Some("Campbell"));
    h.get_by_label("Remove").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Remove").click();
    h.run_steps(3);
    h.get_by_label_contains("Campbell is used by the global theme, 1 session");
    // Keeping it changes nothing.
    h.get_by_label("Keep").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Keep").click();
    h.run_steps(2);
    assert!(h.query_by_label("Remove scheme").is_none());
    assert_eq!(h.state().config.settings.theme.as_deref(), Some("Campbell"));
    h.get_by_label("Remove").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Remove").click();
    h.run_steps(3);
    h.get_by_label("Remove scheme").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Remove scheme").click();
    h.run_steps(3);
    assert_eq!(h.state().config.settings.theme, None);
    assert_eq!(h.state_mut().config.overrides_mut(id).unwrap().theme, None);
    let resolved = h.state().config.resolve(id).unwrap().theme.value;
    assert!(
        h.state()
            .palette_labels_for_test()
            .iter()
            .any(|l| l.contains(&resolved)),
        "{resolved} is not a theme that exists"
    );
    assert_eq!(
        h.state().info_for_test(),
        Some("Removed the theme \"Campbell\". 1 session went back to the inherited theme. The global theme is back to the default.")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Built-in themes are not listed as imported, so they cannot be removed.
#[test]
fn built_in_themes_are_not_offered_for_removal() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::GlobalSettings);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    assert!(h.query_by_label("Remove").is_none());
    let folder = h.get_by_label("Open themes folder");
    folder.scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Open themes folder").click();
    h.run_steps(3);
    assert_eq!(
        h.state().revealed_for_test(),
        Some(h.state().themes_dir_for_test())
    );
}

/// Choosing a global theme from the palette says so (#285).
#[test]
fn choosing_a_theme_in_the_palette_says_it_is_the_global_one() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab("core-sw1", None, b"");
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::SetTheme("Nord".into()));
    h.run_steps(2);
    assert_eq!(h.state().info_for_test(), Some("Global theme is now Nord."));
}

/// When the session in front keeps its own theme, the notice says where that comes from.
#[test]
fn the_global_theme_notice_names_a_session_that_does_not_follow_it() {
    use linecon_config::Source;
    let own = crate::app::global_theme_notice(
        "Nord",
        Some((
            "core-sw1",
            "Tokyo Night",
            &Source::Folder {
                id: Default::default(),
                name: "Datacenter".into(),
            },
        )),
    );
    assert_eq!(
        own,
        "Global theme is now Nord. core-sw1 uses Tokyo Night from the folder Datacenter."
    );
    let session =
        crate::app::global_theme_notice("Nord", Some(("core-sw1", "Tokyo Night", &Source::Own)));
    assert_eq!(
        session,
        "Global theme is now Nord. core-sw1 uses Tokyo Night, set on the session."
    );
    let follows =
        crate::app::global_theme_notice("Nord", Some(("core-sw1", "Nord", &Source::Root)));
    assert_eq!(follows, "Global theme is now Nord.");
}

/// Dropping a colour scheme says it was added and made the global theme (#288).
#[test]
fn dropping_a_colour_scheme_says_what_it_did() {
    let dir = std::env::temp_dir().join(format!("linecon-drop-theme-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Campbell.json");
    std::fs::write(
        &path,
        r##"{"name":"Campbell","foreground":"#CCCCCC","background":"#0C0C0C",
      "cursorColor":"#FFFFFF","selectionBackground":"#FFFFFF",
      "black":"#0C0C0C","red":"#C50F1F","green":"#13A10E","yellow":"#C19C00","blue":"#0037DA",
      "purple":"#881798","cyan":"#3A96DD","white":"#CCCCCC","brightBlack":"#767676",
      "brightRed":"#E74856","brightGreen":"#16C60C","brightYellow":"#F9F1A5","brightBlue":"#3B78FF",
      "brightPurple":"#B4009E","brightCyan":"#61D6D6","brightWhite":"#F2F2F2"}"##,
    )
    .unwrap();
    let mut h = harness(App::new(location()));
    h.run();
    h.input_mut()
        .dropped_files
        .push(std::sync::Arc::new(Dropped(path.clone())));
    h.run();
    let first = h.state().info_for_test().map(str::to_owned);
    h.input_mut()
        .dropped_files
        .push(std::sync::Arc::new(Dropped(path)));
    h.run();
    let second = h.state().info_for_test().map(str::to_owned);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        first.as_deref(),
        Some("Added the theme \"Campbell\" and made it the global theme.")
    );
    assert_eq!(
        second.as_deref(),
        Some("Updated the theme \"Campbell\" and made it the global theme.")
    );
}

/// With a session in front, the palette offers a theme for it and a global one, and marks
/// the one each list is using (#285).
#[test]
fn the_palette_offers_a_theme_for_the_session_and_a_global_one() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let mut h = harness(s.app);
    h.run_steps(3);
    let labels = h.state().palette_labels_for_test();
    assert!(labels.contains(&"Theme for this session: Nord".to_string()));
    assert!(labels.contains(&"Global theme: Nord".to_string()));
    // The sample puts core-sw1 under a folder that uses Tokyo Night.
    assert!(labels.contains(&"Theme for this session: Tokyo Night (in use)".to_string()));
    let root = h.state().config.resolve_root().theme.value;
    assert!(labels.contains(&format!("Global theme: {root} (in use)")));
    assert!(!labels.iter().any(|l| l.starts_with("Theme: ")));
}

/// Every theme entry in the palette shows the theme's colours; no other entry does (#286).
#[test]
fn the_palette_shows_a_swatch_on_theme_entries_only() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let mut h = harness(s.app);
    h.run_steps(3);
    let is_theme =
        |l: &str| l.starts_with("Global theme: ") || l.starts_with("Theme for this session: ");
    let rows = h.state().palette_swatches_for_test();
    let themes: Vec<_> = rows.iter().filter(|(l, _)| is_theme(l)).collect();
    assert!(themes.len() > 20, "{} theme entries", themes.len());
    assert!(themes.iter().all(|(_, swatch)| *swatch), "{themes:?}");
    assert!(rows
        .iter()
        .filter(|(l, _)| !is_theme(l))
        .all(|(_, swatch)| !*swatch));
}

/// With no session in front there is nothing to set a theme on, so only global ones show.
#[test]
fn the_palette_offers_only_global_themes_without_a_session() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab("scratch", None, b"");
    h.run_steps(3);
    let labels = h.state().palette_labels_for_test();
    assert!(labels.iter().any(|l| l.starts_with("Global theme: ")));
    assert!(!labels
        .iter()
        .any(|l| l.starts_with("Theme for this session")));
}

/// The session command sets the session's own theme and says so.
#[test]
fn choosing_a_theme_for_the_session_sets_its_own_override() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let id = s.core_sw;
    let mut h = harness(s.app);
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut().run_command_for_test(
        &ctx,
        crate::app::Command::SetSessionTheme(id, "Nord".into()),
    );
    h.run_steps(2);
    assert_eq!(
        h.state().config.resolve(id).unwrap().theme.value,
        "Nord".to_string()
    );
    assert_eq!(
        h.state().info_for_test(),
        Some("core-sw1 now uses the theme Nord.")
    );
}

/// The open tab and its close button stay in view when the tab row gets narrower (#290).
#[test]
fn the_open_tab_stays_in_view_when_the_window_narrows() {
    let mut app = App::new(location());
    for n in 0..14 {
        app.add_demo_tab(&format!("tab-{n:02}"), None, b"");
    }
    app.set_active_tab_for_test(13);
    let mut h = harness(app);
    h.run_steps(5);
    h.set_size(egui::vec2(560.0, 380.0));
    h.run_steps(5);
    // The tab row is the topmost match; the all-tabs button ends the room it has.
    let title = h
        .get_all_by_label_contains("tab-13")
        .min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .expect("the open tab")
        .rect();
    let room_ends = h.get_by_label("All tabs").rect().min.x;
    assert!(
        title.max.x <= room_ends,
        "the open tab {title:?} is past the end of the row at {room_ends}"
    );
}

/// The all-tabs list opens with the open tab's row in view (#289).
#[test]
fn the_all_tabs_list_opens_at_the_open_tab() {
    let mut app = App::new(location());
    for n in 0..40 {
        app.add_demo_tab(&format!("tab-{n:02}"), None, b"");
    }
    app.set_active_tab_for_test(20);
    let mut h = harness(app);
    h.run_steps(5);
    h.get_by_label("All tabs").click();
    h.run_steps(5);
    // The list's row is the lowest match; the tab in the row above is not what is asked.
    let row = h
        .get_all_by_label_contains("tab-20")
        .max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .expect("a row for the open tab")
        .rect();
    let window = 720.0;
    assert!(
        row.min.y > 0.0 && row.max.y < window && row.min.y > 60.0,
        "the open tab's row {row:?} is not in view"
    );
}

/// Tabs named alike up to a long domain stay readable when the row shortens them (#291).
#[test]
fn shortened_tab_names_still_tell_tabs_apart() {
    let mut app = App::new(location());
    for n in 1..=3 {
        app.add_demo_tab(&format!("core-switch-{n:02}.example.net"), None, b"");
    }
    let mut h = harness(app);
    h.run_steps(3);
    for n in 1..=3 {
        assert!(
            h.query_by_label(&format!("core-switch-{n:02}")).is_some(),
            "tab {n} should read core-switch-{n:02}"
        );
    }
}

/// The fixed-width fonts "installed" for the terminal font tests: JetBrains Mono, regular and
/// bold, standing in for a font on the system.
fn installed_fonts() -> crate::fonts::SystemFonts {
    let mut db = fontdb::Database::new();
    db.load_font_data(
        include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Regular.ttf").to_vec(),
    );
    db.load_font_data(
        include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Bold.ttf").to_vec(),
    );
    crate::fonts::SystemFonts::from_database(db)
}

/// The first font the terminal draws a family with.
fn terminal_font_of(h: &Harness<'static, App>, family: &str) -> String {
    let family = egui::FontFamily::Name(family.into());
    h.ctx
        .fonts(|f| f.definitions().families[&family][0].clone())
}

#[test]
fn prompt_symbols_draw_from_the_built_in_symbols_font() {
    // Powerline arrow, Octicons, Devicons, Seti, Material Design, Weather.
    let glyphs = [
        '\u{e0b0}',
        '\u{f418}',
        '\u{e718}',
        '\u{e5fa}',
        '\u{f0001}',
        '\u{e30d}',
    ];
    let h = harness(App::new(location()));
    let mut h = h;
    h.run_steps(3);
    for family in [
        egui::FontFamily::Monospace,
        egui::FontFamily::Name(crate::style::MONO_REGULAR.into()),
        egui::FontFamily::Name(crate::style::MONO_BOLD.into()),
    ] {
        for c in glyphs {
            let id = egui::FontId::new(14.0, family.clone());
            let has = h.ctx.fonts_mut(|f| f.has_glyph(&id, c));
            assert!(has, "{family:?} has no glyph for U+{:04X}", c as u32);
        }
    }
}

#[test]
fn the_terminal_font_can_be_chosen_from_the_installed_ones() {
    use egui::accesskit::Role;
    let mut app = App::new(location());
    app.set_system_fonts_for_test(installed_fonts());
    let mut h = harness(app);
    h.run_steps(3);
    assert_eq!(
        terminal_font_of(&h, crate::style::MONO_REGULAR),
        "jetbrains"
    );
    h.state_mut().inspect_root_for_test();
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    row_control(&h, Role::ComboBox, "Font").click();
    h.run_steps(3);
    h.get_by_label("JetBrainsMono Nerd Font Mono").click();
    h.run_steps(3);
    assert_eq!(
        h.state().config.terminal_font.as_deref(),
        Some("JetBrainsMono Nerd Font Mono")
    );
    assert_eq!(
        terminal_font_of(&h, crate::style::MONO_REGULAR),
        "term-mono-regular"
    );

    row_control(&h, Role::ComboBox, "Font").click();
    h.run_steps(3);
    h.get_by_label(crate::app::BUILT_IN_FONT).click();
    h.run_steps(3);
    assert_eq!(h.state().config.terminal_font, None);
    assert_eq!(
        terminal_font_of(&h, crate::style::MONO_REGULAR),
        "jetbrains"
    );
}

#[test]
fn the_terminal_font_list_works_from_the_keyboard() {
    use egui::accesskit::Role;
    let mut app = App::new(location());
    app.set_system_fonts_for_test(installed_fonts());
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    row_control(&h, Role::ComboBox, "Font").focus();
    h.run_steps(2);
    // The list opens on the built-in font; the installed one is next.
    press(&mut h, egui::Key::ArrowDown);
    assert!(
        h.query_by_label("JetBrainsMono Nerd Font Mono").is_some(),
        "Down opens the list"
    );
    press(&mut h, egui::Key::ArrowDown);
    press(&mut h, egui::Key::Enter);
    assert_eq!(
        h.state().config.terminal_font.as_deref(),
        Some("JetBrainsMono Nerd Font Mono")
    );
}

/// The installed fonts arrive from a thread at any moment. When they do, the Terminal page
/// keeps its layout, so a click aimed a moment earlier still lands on its button (#538).
#[test]
fn the_terminal_page_does_not_move_when_the_installed_fonts_arrive() {
    let mut app = App::new(location());
    app.hold_font_scan_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::GlobalSettings);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    h.get_by_label("Open themes folder").scroll_to_me();
    h.run_steps(3);
    let before = h.get_by_label("Open themes folder").rect();
    // The fonts arrive between finding the button and clicking it.
    h.state_mut().set_system_fonts_for_test(installed_fonts());
    h.get_by_label("Open themes folder").click();
    h.run_steps(3);
    let after = h.get_by_label("Open themes folder").rect();
    assert_eq!(before, after, "the page moved when the fonts arrived");
    assert_eq!(
        h.state().revealed_for_test(),
        Some(h.state().themes_dir_for_test())
    );
}

#[test]
fn a_saved_terminal_font_is_used_from_the_start() {
    let mut app = App::new(location());
    app.set_system_fonts_for_test(installed_fonts());
    app.config.terminal_font = Some("JetBrainsMono Nerd Font Mono".into());
    let mut h = harness(app);
    h.run_steps(3);
    for family in [
        crate::style::MONO_REGULAR,
        crate::style::MONO_BOLD,
        crate::style::MONO_ITALIC,
        crate::style::MONO_BOLD_ITALIC,
    ] {
        assert_eq!(terminal_font_of(&h, family), format!("term-{family}"));
    }
}

#[test]
fn a_saved_terminal_font_that_is_not_installed_falls_back_and_says_so() {
    let mut app = App::new(location());
    app.set_system_fonts_for_test(installed_fonts());
    app.config.terminal_font = Some("Missing Mono".into());
    let mut h = harness(app);
    h.run_steps(3);
    assert_eq!(
        terminal_font_of(&h, crate::style::MONO_REGULAR),
        "jetbrains"
    );
    h.state_mut().inspect_root_for_test();
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    assert!(h
        .query_by_label(
            "Missing Mono is not installed on this computer, so the built-in font is used."
        )
        .is_some());
    // The choice is kept, for when the font is installed again.
    assert_eq!(
        h.state().config.terminal_font.as_deref(),
        Some("Missing Mono")
    );
}

/// Answers a prompt through the card with "Remember this login" ticked, as a person
/// would, then lets the device accept it. Returns the app and the pane's login.
fn remember_through_the_card(
    fields: Vec<PromptField>,
    username: Option<&str>,
    password: &str,
) -> (App, Id) {
    use egui::accesskit::Role;
    let mut s = sample();
    s.app.use_vault(Box::<MemoryStore>::default());
    let who = s.app.config.add_identity("netops", "netops");
    s.app.config.overrides_mut(s.core_sw).unwrap().identity = Some(who);
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::Prompt(Prompt {
        name: None,
        instruction: None,
        from_server: false,
        error: None,
        fields,
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Remember this login").click();
    h.run_steps(1);
    if let Some(user) = username {
        h.get_by_label("Username").type_text(user);
        h.run_steps(1);
        h.get_by_role(Role::PasswordInput).click();
        h.run_steps(1);
    }
    h.get_by_role(Role::PasswordInput).type_text(password);
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    (h.into_state(), who)
}

fn hidden(text: &str) -> PromptField {
    PromptField {
        text: text.into(),
        echo: false,
        hover: None,
    }
}

#[test]
fn remembering_a_password_prompt_saves_it_to_the_login() {
    let (app, who) =
        remember_through_the_card(vec![hidden("netops@sw1's password: ")], None, "hunter2");
    let login = app.config.identity(who).unwrap();
    assert!(login.has_password);
    assert_eq!(
        app.vault_get(&login.secret_key()).as_deref(),
        Some("hunter2")
    );
}

#[test]
fn remembering_a_username_and_password_prompt_saves_both_and_reconnect_answers_it() {
    let fields = vec![
        PromptField {
            text: "Username: ".into(),
            echo: true,
            hover: None,
        },
        hidden("Password: "),
    ];
    let (app, who) = remember_through_the_card(fields.clone(), Some("netops"), "hunter2");
    let login = app.config.identity(who).unwrap();
    assert!(login.has_password);
    let again = Prompt {
        name: None,
        instruction: None,
        from_server: false,
        error: None,
        fields,
    };
    assert!(
        crate::pane::auto_answer_kind(&again, false, false).is_some(),
        "saved, but the same prompt asks again on reconnect"
    );
}

/// A session whose login has `old` saved, with a password prompt up that is a repeat.
fn refused_prompt(refusal: crate::pane::Refusal) -> (Harness<'static, App>, Id) {
    let mut s = sample();
    s.app.use_vault(Box::<MemoryStore>::default());
    let who = s.app.config.add_identity("netops", "netops");
    s.app.config.overrides_mut(s.core_sw).unwrap().identity = Some(who);
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_remember(None, Some("old"));
    let mut h = harness(s.app);
    h.run_steps(2);
    h.state_mut().demo_pending(Pending::Prompt(Prompt {
        name: None,
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![hidden("netops@sw1's password: ")],
    }));
    h.state_mut().demo_refusal(refusal);
    h.run_steps(3);
    (h, who)
}

fn answer_refused_prompt(h: &mut Harness<'static, App>, password: &str) {
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text(password);
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
}

#[test]
fn a_refused_saved_password_is_named_and_the_new_one_replaces_it() {
    use crate::pane::Refusal;
    let (mut h, who) = refused_prompt(Refusal::Saved);
    assert!(h
        .query_by_label("The saved password was refused. Type the current one.")
        .is_some());
    assert!(h.query_by_label("Update the saved password").is_some());
    assert!(h.query_by_label("Remember this login").is_none());
    assert!(h.state().remember_ticked_for_test(), "starts ticked");
    answer_refused_prompt(&mut h, "new");
    let app = h.state();
    let login = app.config.identity(who).unwrap();
    assert_eq!(app.vault_get(&login.secret_key()).as_deref(), Some("new"));
}

#[test]
fn unticking_update_the_saved_password_keeps_the_old_one() {
    use crate::pane::Refusal;
    let (mut h, who) = refused_prompt(Refusal::Saved);
    h.get_by_label("Update the saved password").click();
    h.run_steps(1);
    assert!(!h.state().remember_ticked_for_test());
    answer_refused_prompt(&mut h, "new");
    let app = h.state();
    let login = app.config.identity(who).unwrap();
    assert_eq!(app.vault_get(&login.secret_key()).as_deref(), Some("old"));
}

#[test]
fn a_refused_typed_password_is_named_and_the_box_is_not_ticked() {
    use crate::pane::Refusal;
    let (h, _) = refused_prompt(Refusal::Typed);
    assert!(h
        .query_by_label("That password was refused. Try again.")
        .is_some());
    assert!(h.query_by_label("Remember this login").is_some());
    assert!(!h.state().remember_ticked_for_test());
}

#[test]
fn a_first_password_prompt_says_nothing_was_refused() {
    use crate::pane::Refusal;
    let (h, _) = refused_prompt(Refusal::None);
    assert!(h.query_by_label_contains("was refused").is_none());
    assert!(h.query_by_label("Remember this login").is_some());
    assert!(!h.state().remember_ticked_for_test());
}

fn busy_demo() -> Harness<'static, App> {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let mut out = String::new();
    for i in 0..80 {
        out.push_str(&format!("row {i}\r\n"));
    }
    h.state_mut().add_demo_tab("lab", None, out.as_bytes());
    h
}

/// A raw session that answers once and drops, with auto reconnect on, until its countdown runs.
fn dropped_with_countdown(size: egui::Vec2) -> Harness<'static, App> {
    use std::io::Write;
    use std::time::Duration;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut first, _) = listener.accept().unwrap();
        first.write_all(b"bye\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        drop(first);
        while let Ok((stream, _)) = listener.accept() {
            std::mem::forget(stream);
        }
    });
    let mut h = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    h.state_mut().set_focused_auto_reconnect_for_test();
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(20));
    while !h.state().focused_retry_pending_for_test() {
        assert!(patience.left(), "no retry was ever scheduled");
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    // The first retry is due a second from now, and a busy machine can take longer than
    // that to reach the card. Holding the countdown keeps the card on screen.
    h.state_mut().hold_focused_retry_for_test();
    std::thread::sleep(Duration::from_millis(1500));
    h.run_steps(2);
    h
}

/// Starts an app that left two tabs: the first one split in two and two more, the second
/// one pane. Returns the place, and the three session ids.
fn left_a_layout() -> (ConfigLocation, [Id; 3]) {
    let place = location();
    let mut app = App::new(place.clone());
    let a = app
        .config
        .add_session(None, "lab-a", target("127.0.0.1"))
        .unwrap();
    let b = app
        .config
        .add_session(None, "lab-b", target("127.0.0.1"))
        .unwrap();
    let c = app
        .config
        .add_session(None, "lab-c", target("127.0.0.1"))
        .unwrap();
    app.mark_dirty_for_test();
    app.open_saved_for_test(a);
    app.split_focused_for_test();
    app.set_outer_ratio_for_test(0.7);
    app.open_saved_for_test(c);
    app.set_active_tab_for_test(0);
    app.save_before_exit();
    (place, [a, b, c])
}

#[test]
fn layout_restore_keeps_tabs_splits_and_ratios() {
    let (place, _) = left_a_layout();
    let before = {
        let app = App::new(place.clone());
        app.tab_shapes_for_test()
    };
    assert!(before.is_empty(), "nothing connects by itself");
    let mut h = harness(App::new(place));
    h.run();
    h.state_mut().take_reopen_offer_for_test();
    h.run_steps(8);
    assert_eq!(
        h.state().tab_shapes_for_test(),
        vec!["h0.70(lab-a lab-a)".to_string(), "lab-c".to_string()]
    );
    assert_eq!(h.state().active_tab_for_test(), 0, "the same tab in front");
}

#[test]
fn layout_restore_keeps_two_panes_of_one_session() {
    let (place, [a, _, _]) = left_a_layout();
    let mut h = harness(App::new(place));
    h.run();
    // Another tab on the same session is open already; the remembered shape still comes back.
    h.state_mut().open_saved_for_test(a);
    h.state_mut().take_reopen_offer_for_test();
    h.run_steps(8);
    let shapes = h.state().tab_shapes_for_test();
    assert!(
        shapes.contains(&"h0.70(lab-a lab-a)".to_string()),
        "{shapes:?}"
    );
}

#[test]
fn an_empty_new_login_is_not_kept_when_the_settings_close() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let before = s.app.config.identities.len();
    let mut h = harness(s.app);
    h.run_steps(3);
    // Pressing New login twice leaves one blank login, not two.
    h.get_by_label("Add login").click();
    h.run_steps(3);
    h.get_by_label("Add login").click();
    h.run_steps(3);
    assert_eq!(h.state().config.identities.len(), before + 1);
    assert!(
        h.get_by_label("Username").is_focused(),
        "the keyboard is not in the Username field"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(
        h.state().config.identities.len(),
        before,
        "an empty login stayed after the settings closed"
    );
    assert_eq!(
        h.state().config.session(id).unwrap().settings.identity,
        None,
        "the session still points at the dropped login"
    );
}

#[test]
fn layout_restore_quick_connection_by_host_and_user() {
    let place = location();
    {
        let mut app = App::new(place.clone());
        app.quick_open("admin@192.0.2.20:2222");
        app.save_before_exit();
        let text = app.remembered_text_for_test();
        assert!(!text.to_lowercase().contains("password"), "{text}");
    }
    let mut h = harness(App::new(place));
    h.run();
    assert_eq!(
        h.state().reopen_offer_for_test().as_deref(),
        Some("Open 192.0.2.20 again")
    );
    h.state_mut().take_reopen_offer_for_test();
    h.run_steps(8);
    assert_eq!(
        h.state().tab_shapes_for_test(),
        vec!["quick:192.0.2.20".to_string()]
    );
    assert_eq!(
        h.state().focused_quick_target_for_test().as_deref(),
        Some("admin@192.0.2.20:2222")
    );
}

#[test]
fn layout_restore_clamps_a_split_ratio_from_the_file() {
    for (written, kept) in [(5.0, "h0.90"), (-1.0, "h0.10")] {
        let (place, [a, _, _]) = left_a_layout();
        {
            let mut app = App::new(place.clone());
            app.open_saved_for_test(a);
            app.split_focused_for_test();
            app.set_outer_ratio_for_test(written);
            app.save_before_exit();
        }
        let mut h = harness(App::new(place));
        h.run();
        h.state_mut().take_reopen_offer_for_test();
        h.run_steps(8);
        let shapes = h.state().tab_shapes_for_test();
        assert!(
            shapes
                .iter()
                .all(|s| !s.starts_with("h5") && !s.starts_with("h-")),
            "{shapes:?}"
        );
        assert!(shapes.iter().any(|s| s.starts_with(kept)), "{shapes:?}");
    }
}

#[test]
fn layout_restore_does_not_remember_a_quick_serial_pane() {
    let place = location();
    {
        let mut app = App::new(place.clone());
        app.quick_open("/dev/ttyUSB7");
        app.save_before_exit();
        let text = app.remembered_text_for_test();
        assert!(!text.contains("ttyUSB7"), "{text}");
    }
}

#[test]
fn layout_restore_counts_a_quick_serial_pane_it_did_not_keep() {
    let (place, _) = left_a_layout();
    {
        let mut app = App::new(place.clone());
        app.quick_open("admin@192.0.2.20");
        // A tab split in two serial panes, and a third serial pane on its own tab.
        app.quick_open("/dev/ttyUSB7");
        app.split_focused_for_test();
        app.quick_open("/dev/ttyUSB8");
        app.save_before_exit();
    }
    let mut h = harness(App::new(place.clone()));
    h.run();
    assert_eq!(
        h.state().reopen_not_kept_for_test().as_deref(),
        Some("3 serial quick connections were not kept")
    );
    // Untaken, the offer and its count last to the next start.
    h.state_mut().save_before_exit();
    let h = harness(App::new(place));
    assert_eq!(
        h.state().reopen_not_kept_for_test().as_deref(),
        Some("3 serial quick connections were not kept")
    );
}

#[test]
fn layout_restore_says_what_was_not_kept() {
    let (place, [_, b, c]) = left_a_layout();
    {
        let mut app = App::new(place.clone());
        app.config.remove(c);
        let _ = b;
        app.mark_dirty_for_test();
        app.save_before_exit();
    }
    let mut h = harness(App::new(place));
    h.run();
    assert_eq!(
        h.state().reopen_not_kept_for_test().as_deref(),
        Some("1 pane was not kept: its saved session was deleted")
    );
    h.state_mut().take_reopen_offer_for_test();
    h.run_steps(8);
    assert_eq!(
        h.state().tab_shapes_for_test(),
        vec!["h0.70(lab-a lab-a)".to_string()]
    );
}

#[test]
fn layout_restore_old_file_still_offers_the_list() {
    let place = location();
    let id;
    {
        let mut app = App::new(place.clone());
        id = app
            .config
            .add_session(None, "lab-a", target("127.0.0.1"))
            .unwrap();
        app.mark_dirty_for_test();
        app.save_before_exit();
    }
    for body in [
        format!(r#"{{"open_sessions":[{id}]}}"#),
        format!(r#"{{"open_sessions":[{id}],"layout":"damaged"}}"#),
    ] {
        std::fs::write(place.dir.join("window-state.json"), body).unwrap();
        let mut h = harness(App::new(place.clone()));
        h.run();
        assert_eq!(
            h.state().reopen_offer_for_test().as_deref(),
            Some("Open lab-a again")
        );
        assert_eq!(h.state().reopen_not_kept_for_test(), None);
        h.state_mut().take_reopen_offer_for_test();
        h.run_steps(8);
        assert_eq!(h.state().tab_shapes_for_test(), vec!["lab-a".to_string()]);
    }
}

#[test]
fn a_new_login_with_a_username_is_kept_when_the_settings_close() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let before = s.app.config.identities.len();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Add login").click();
    h.run_steps(3);
    h.get_by_label("Username").click();
    h.get_by_label("Username").type_text("netops");
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().config.identities.len(), before + 1);
}

#[test]
fn all_logins_rows_say_who_what_is_saved_and_where_it_is_used() {
    let (mut app, ops) = app_with_used_login();
    app.config.identity_mut(ops).unwrap().username = "netops".into();
    app.config.identity_mut(ops).unwrap().has_password = true;
    let lab = app.config.add_identity("lab key", "lab");
    app.config.identity_mut(lab).unwrap().key_file = "/keys/lab".into();
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Logins");
    h.get_by_label(
        "ops \u{b7} netops \u{b7} password saved \u{b7} used by 2 sessions and 1 folder",
    );
    h.get_by_label("lab key \u{b7} lab \u{b7} key file \u{b7} not used");
}

fn key_file_form(path: &str) -> Harness<'static, App> {
    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    let login = app.config.add_identity("ops", "netops");
    app.config.identity_mut(login).unwrap().key_file = path.to_string();
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Logins");
    h.get_by_label_contains("ops \u{b7} ").click();
    h.run_steps(3);
    h
}

#[test]
fn clear_scrollback_keeps_the_screen() {
    use crate::app::Command;
    let mut h = busy_demo();
    let (before, history) = h.state().focused_text_for_test(10_000);
    assert!(history > 0 && before.contains("row 0"), "{history}");
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, Command::ClearScrollback);
    let (after, history) = h.state().focused_text_for_test(10_000);
    assert_eq!(history, 0);
    assert!(
        !after.contains("row 0\n") && after.contains("row 79"),
        "{after}"
    );
}

#[test]
fn clear_screen_and_scrollback_empties_the_pane() {
    use crate::app::Command;
    let mut h = busy_demo();
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, Command::ClearScreenAndScrollback);
    let (after, history) = h.state().focused_text_for_test(10_000);
    assert_eq!(history, 0);
    assert!(after.trim().is_empty(), "{after}");
}

#[test]
fn reset_terminal_clears_the_screen_and_keeps_the_scrollback() {
    use crate::app::Command;
    let mut h = busy_demo();
    let (_, history) = h.state().focused_text_for_test(10_000);
    assert!(history > 0);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, Command::ResetTerminal);
    let (after, now) = h.state().focused_text_for_test(10_000);
    assert!(now >= history, "{now} < {history}");
    assert!(after.contains("row 0"), "the scrollback is kept: {after}");
    let mut app = App::new(location());
    assert!(!app.menu_enabled_for_test(&Command::ResetTerminal));
    app.add_demo_tab("lab", None, b"hello");
    assert!(app.menu_enabled_for_test(&Command::ResetTerminal));
}

#[test]
fn clear_commands_are_greyed_with_no_session() {
    use crate::app::Command;
    let mut app = App::new(location());
    assert!(!app.menu_enabled_for_test(&Command::ClearScrollback));
    assert!(!app.menu_enabled_for_test(&Command::ClearScreenAndScrollback));
    app.add_demo_tab("lab", None, b"hello");
    assert!(app.menu_enabled_for_test(&Command::ClearScrollback));
    assert!(app.menu_enabled_for_test(&Command::ClearScreenAndScrollback));
}

#[test]
fn the_reconnect_card_buttons_stay_inside_a_narrow_window() {
    // The sidebar, shown on request, takes its share, so the pane is narrow here.
    let mut h = dropped_with_countdown(egui::vec2(420.0, 380.0));
    h.get_by_label("›").click();
    h.run_steps(3);
    let pane = h.get_by_label("Quick connect").rect().right();
    for name in ["Reconnect", "Stop retrying", "Close"] {
        let r = h.get_by_label(name).rect();
        assert!(
            r.left() >= pane,
            "{name} {r:?} is left of the pane ({pane})"
        );
        assert!(r.right() <= 420.0, "{name} {r:?} spills past the window");
    }
}

#[test]
fn stopping_the_retries_says_so_on_the_card() {
    let mut h = dropped_with_countdown(egui::vec2(1180.0, 720.0));
    h.get_by_label("Stop retrying").click();
    h.run_steps(3);
    assert!(
        h.query_by_label_contains("Auto reconnect stopped")
            .is_some(),
        "the card does not say retrying was stopped"
    );
}

/// Runs frames until a line holding `text` is there. A key file is read off the window's
/// thread, so what it says under the field takes a moment.
fn wait_for_line(h: &mut Harness<'static, App>, text: &str) {
    let started = std::time::Instant::now();
    while h.query_by_label_contains(text).is_none() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{text:?} never showed"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run_steps(1);
    }
}

/// A key file on a share that has stopped answering holds up its own check, not the window.
#[cfg(unix)]
#[test]
fn editing_a_login_does_not_wait_for_its_key_file() {
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let dir = std::env::temp_dir().join(format!("linecon-keycheck-stuck-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A pipe: whoever opens it to read waits for somebody to write.
    let stuck = dir.join("id");
    let made = std::process::Command::new("mkfifo").arg(&stuck).status();
    assert!(made.unwrap().success());
    // The file arrives when the test says so. If the window is waiting for it, the test can't,
    // so it arrives by itself in the end and that is what fails.
    let (arrive, told) = std::sync::mpsc::channel::<()>();
    let gave_up = std::sync::Arc::new(AtomicBool::new(false));
    let writer = std::thread::spawn({
        let (stuck, gave_up) = (stuck.clone(), gave_up.clone());
        move || {
            if told.recv_timeout(Duration::from_secs(30)).is_err() {
                gave_up.store(true, Ordering::SeqCst);
            }
            let mut file = std::fs::OpenOptions::new().write(true).open(stuck).unwrap();
            let _ = file.write_all(b"just some text\n");
        }
    });

    let mut h = key_file_form(&stuck.to_string_lossy());
    assert!(
        !gave_up.load(Ordering::SeqCst),
        "the window waited for the key file"
    );
    assert!(h.query_by_label_contains("look like").is_none());
    wait_for_line(&mut h, "Still waiting for this file.");

    // Another path is looked at meanwhile.
    let login = h.state().config.identities[0].id;
    let point_at = |h: &mut Harness<'static, App>, path: &std::path::Path| {
        h.state_mut().config.identity_mut(login).unwrap().key_file =
            path.to_string_lossy().into_owned();
        h.run_steps(2);
    };
    point_at(&mut h, &dir.join("does-not-exist.ppk"));
    wait_for_line(&mut h, "No file at this path.");

    // And what the slow one says shows once it has arrived.
    point_at(&mut h, &stuck);
    assert!(h.query_by_label_contains("No file at this path.").is_none());
    assert!(!gave_up.load(Ordering::SeqCst), "the test took too long");
    arrive.send(()).unwrap();
    writer.join().unwrap();
    wait_for_line(
        &mut h,
        "This doesn't look like a .ppk or OpenSSH private key.",
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The answer about a key file comes while the form is in use, so it must not move the buttons
/// below it out from under the pointer.
#[cfg(unix)]
#[test]
fn what_is_said_about_a_key_file_does_not_move_the_form() {
    use std::io::Write;

    let dir = std::env::temp_dir().join(format!("linecon-keycheck-still-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A pipe, so there is no answer until the test writes one.
    let slow = dir.join("id");
    let made = std::process::Command::new("mkfifo").arg(&slow).status();
    assert!(made.unwrap().success());

    let mut h = key_file_form(&slow.to_string_lossy());
    let top = |h: &Harness<'static, App>| h.get_by_label("Delete login").rect().top();
    assert!(h.query_by_label_contains("look like").is_none());
    let before = top(&h);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&slow)
        .unwrap()
        .write_all(b"just some text\n")
        .unwrap();
    wait_for_line(
        &mut h,
        "This doesn't look like a .ppk or OpenSSH private key.",
    );
    h.run_steps(2);
    assert_eq!(top(&h), before, "the form moved when the answer came");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_key_file_that_is_missing_or_not_a_key_is_flagged_under_the_field() {
    let dir = std::env::temp_dir().join(format!("linecon-keycheck-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let missing = dir.join("does-not-exist.ppk");
    let junk = dir.join("notes.txt");
    std::fs::write(&junk, "just some text\n").unwrap();
    let good = dir.join("id_ed25519");
    std::fs::write(
        &good,
        "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n",
    )
    .unwrap();

    let mut h = key_file_form(&missing.to_string_lossy());
    wait_for_line(&mut h, "No file at this path.");
    let mut h = key_file_form(&junk.to_string_lossy());
    wait_for_line(
        &mut h,
        "This doesn't look like a .ppk or OpenSSH private key.",
    );
    let mut h = key_file_form(&good.to_string_lossy());
    let started = std::time::Instant::now();
    while !h
        .state()
        .key_file_looked_at_for_test(&good.to_string_lossy())
    {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the key file was never looked at"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run_steps(1);
    }
    assert!(h.query_by_label_contains("No file at this path.").is_none());
    assert!(h.query_by_label_contains("look like").is_none());
    let h = key_file_form("");
    assert!(h.query_by_label_contains("No file at this path.").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_typed_password_says_it_is_not_saved_until_save_password_is_pressed() {
    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    app.config.add_identity("ops", "netops");
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Logins");
    h.get_by_label_contains("ops \u{b7} ").click();
    h.run_steps(3);
    assert!(h.query_by_label("Not saved yet").is_none());
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .scroll_to_me();
    h.run_steps(3);
    h.get_by_role(egui::accesskit::Role::PasswordInput).click();
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("hunter2");
    h.run_steps(3);
    h.get_by_label("Not saved yet");
    h.get_by_label("Save password").click();
    h.run_steps(3);
    assert!(h.query_by_label("Not saved yet").is_none());
}

fn typed_password_form() -> Harness<'static, App> {
    let mut app = App::new(location());
    app.use_vault(Box::<MemoryStore>::default());
    app.config.add_identity("ops", "netops");
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Logins");
    h.get_by_label_contains("ops \u{b7} ").click();
    h.run_steps(3);
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .scroll_to_me();
    h.run_steps(3);
    h.get_by_role(egui::accesskit::Role::PasswordInput).click();
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("hunter2");
    h.run_steps(3);
    h
}

#[test]
fn closing_settings_with_a_typed_password_asks_before_dropping_it() {
    let mut h = typed_password_form();
    h.get_by_label("Done").click();
    h.run_steps(3);
    h.get_by_label_contains("Save the password for");
    assert!(h.state().sheet_open_for_test(), "the sheet stays open");
    h.get_by_label("Don't save").click();
    h.run_steps(3);
    assert!(!h.state().sheet_open_for_test());
    assert!(h.query_by_label_contains("Save the password for").is_none());
    assert!(!h.state().login_has_password_for_test("ops"));
}

#[test]
fn the_unsaved_password_question_can_save_or_cancel() {
    let mut h = typed_password_form();
    h.get_by_label("Done").click();
    h.run_steps(3);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().sheet_open_for_test(), "Cancel keeps the sheet");
    h.get_by_label("Not saved yet");
    h.get_by_label("Done").click();
    h.run_steps(3);
    h.get_by_label("Save").click();
    h.run_steps(3);
    assert!(!h.state().sheet_open_for_test());
    assert!(h.state().login_has_password_for_test("ops"));
}

fn two_tab_app() -> Harness<'static, App> {
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.add_demo_tab("core-sw1", Some(core_sw), b"one\r\n");
    app.add_demo_tab("core-sw1", Some(core_sw), b"two\r\n");
    let mut h = harness(app);
    h.run_steps(3);
    h
}

/// The agent log opens from the palette and from Settings (#265).
#[test]
fn the_agent_log_can_be_shown_from_the_palette_and_from_settings() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let log = s.app.agent_log_for_test();
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "{}\n").unwrap();
    assert!(s
        .app
        .palette_hints_for_test()
        .iter()
        .any(|(label, _)| label == "Agent access: show the log"));
    s.app.inspect_root_for_test();
    let mut h = harness(s.app);
    h.run_steps(3);
    let button = h.get_by_label("Show the agent log");
    button.scroll_to_me();
    h.run_steps(10);
    h.get_by_label("Show the agent log").click();
    h.run_steps(2);
    assert_eq!(
        h.state().revealed_for_test().as_deref(),
        Some(log.as_path())
    );

    // With no log yet the folder opens, since there is no file to select.
    std::fs::remove_file(&log).unwrap();
    let ctx = egui::Context::default();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ShowAgentLog);
    assert_eq!(h.state().revealed_for_test().as_deref(), log.parent());
}

/// The approval box says which pane it is for, how many wait, and goes there (#264).
#[test]
fn the_approval_box_counts_waiting_requests_and_shows_its_pane() {
    use serde_json::json;
    let (mut h, host, id) = live_agent_pane();
    agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": "show clock\n" }),
    );
    h.run_steps(3);
    assert!(h.query_by_label_contains("1 of").is_none());
    agent_call(
        host.as_ref(),
        "send_text",
        json!({ "session": id, "text": "show users\n" }),
    );
    h.run_steps(3);
    h.get_by_label("1 of 2 waiting");
    assert_eq!(
        h.state().proposal_target_for_test(),
        h.state().focused_pane_for_test()
    );

    // Another tab comes to the front; "Show pane" goes back to the one asked about.
    h.state_mut().add_demo_tab("other", None, b"");
    h.run_steps(3);
    assert_eq!(h.state().active_tab_for_test(), 1);
    h.get_by_label("Show pane").click();
    h.run_steps(3);
    assert_eq!(h.state().active_tab_for_test(), 0);

    h.get_by_label_contains("Deny").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("1 of").is_none());
    h.get_by_label_contains("Deny").click();
    h.run_steps(3);
    assert_eq!(h.state().proposal_target_for_test(), None);
}

/// The approval box can be answered from the keyboard, and Enter alone never approves (#263).
#[test]
fn the_approval_box_answers_to_the_keyboard() {
    use serde_json::json;
    let (mut h, host, id) = live_agent_pane();
    h.state_mut()
        .set_approve_hold_for_test(std::time::Duration::ZERO);
    let mods = if cfg!(target_os = "macos") {
        egui::Modifiers::MAC_CMD
    } else {
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT
    };
    let state = |n: u64| agent_call(host.as_ref(), "get_proposal", json!({ "proposal": n })).1;
    for _ in 0..3 {
        agent_call(
            host.as_ref(),
            "send_text",
            json!({ "session": id, "text": "show clock\n" }),
        );
    }
    h.run_steps(3);

    // Plain Enter and plain Escape, with the keyboard in the terminal, decide nothing.
    h.key_press(egui::Key::Enter);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(state(1), "pending");

    h.key_press_modifiers(mods, egui::Key::Backspace);
    h.run_steps(3);
    assert_eq!(state(1), "denied");
    h.key_press_modifiers(mods, egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(state(2), "sent");

    // The buttons take Tab, and Escape on one of them denies.
    h.get_by_label_contains("Deny").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(state(3), "denied");
}

/// With the keyboard in the terminal, the approve and deny chords go to the
/// approval box and never reach the device (#535 review).
#[test]
fn the_approval_chords_do_not_reach_the_device() {
    use serde_json::json;
    let (mut h, host, id) = live_agent_pane();
    h.state_mut()
        .set_approve_hold_for_test(std::time::Duration::ZERO);
    let mods = if cfg!(target_os = "macos") {
        egui::Modifiers::MAC_CMD
    } else {
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT
    };
    for text in ["show clock\n", "show ver\n"] {
        agent_call(
            host.as_ref(),
            "send_text",
            json!({ "session": id, "text": text }),
        );
    }
    h.run_steps(3);
    assert!(h.state().focused_sent_for_test().is_empty());

    h.key_press_modifiers(mods, egui::Key::Backspace);
    h.run_steps(3);
    assert!(
        h.state().focused_sent_for_test().is_empty(),
        "deny must send nothing"
    );

    h.key_press_modifiers(mods, egui::Key::Enter);
    h.run_steps(3);
    let sent = h.state().focused_sent_for_test();
    assert_eq!(
        String::from_utf8_lossy(&sent),
        "show ver\r",
        "approve sends the proposal and nothing else"
    );
}

#[test]
fn picking_the_protocol_a_session_already_has_saves_nothing() {
    use egui::accesskit::Role;
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Changes are saved as you type");
    h.get_by_role_and_label(Role::RadioButton, "SSH").click();
    h.run_steps(3);
    assert!(
        h.query_by_label("Saving…").is_none(),
        "choosing the current protocol was taken for an edit"
    );
    h.get_by_label("Changes are saved as you type");
}

#[test]
fn picking_the_appearance_already_chosen_saves_nothing() {
    let mut app = sample().app;
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    let dark = h.get_by_label("Dark");
    dark.scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Dark").click();
    h.run_steps(3);
    h.state_mut().save_for_test();
    h.run_steps(3);
    assert!(
        h.query_by_label("Saving…").is_none(),
        "the first save never finished"
    );
    h.get_by_label("Dark").click();
    h.run_steps(3);
    assert!(
        h.query_by_label("Saving…").is_none(),
        "choosing the current appearance was taken for an edit"
    );
}

/// Turning agent access off takes every pane's grant with it (#533 review).
#[test]
fn turning_agent_access_off_and_on_does_not_bring_grants_back() {
    use crate::mcp::Access;
    let (mut h, _host, _id) = live_agent_pane();
    h.state_mut().set_focused_agent_access(Access::Control);
    h.state_mut().config.mcp_enabled = false;
    h.run_steps(3);
    h.state_mut().config.mcp_enabled = true;
    h.run_steps(3);
    assert_eq!(h.state().focused_agent_access_for_test(), Access::None);
}

fn menu_app() -> egui_kittest::Harness<'static, App> {
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.add_demo_tab("core-sw1", Some(core_sw), b"hello\r\n");
    app.config.overrides_mut(core_sw).unwrap().right_click = Some(linecon_config::RightClick::Menu);
    let mut h = harness(app);
    h.run_steps(3);
    h
}

#[test]
fn a_background_tab_that_prints_gets_a_mark_until_it_is_shown() {
    let mut h = two_tab_app();
    assert!(h.query_by_label("new output").is_none());
    // The second tab is in front. Output in the first is news.
    h.state_mut().feed_tab_for_test(0, b"more\r\n");
    h.run_steps(3);
    assert!(h.query_by_label("new output").is_some());
    // Output in the tab in front is not.
    h.state_mut().set_active_tab_for_test(0);
    h.run_steps(3);
    assert!(h.query_by_label("new output").is_none());
    h.state_mut().feed_tab_for_test(0, b"still here\r\n");
    h.run_steps(3);
    assert!(h.query_by_label("new output").is_none());
}

#[test]
fn the_all_tabs_list_marks_a_tab_with_new_output() {
    let mut h = two_tab_app();
    h.state_mut().feed_tab_for_test(0, b"more\r\n");
    h.run_steps(3);
    h.get_by_label("All tabs").click();
    h.run_steps(3);
    assert!(
        h.query_all_by_label_contains("(new output)")
            .next()
            .is_some(),
        "the list row has no mark"
    );
}

#[test]
fn right_click_menu_has_the_whole_set() {
    let mut h = menu_app();
    right_click_terminal(&mut h);
    for label in [
        "Copy",
        "Paste",
        "Select All",
        "Search",
        "Clear Scrollback",
        "Clear Screen and Scrollback",
        "Split Right",
        "Split Down",
    ] {
        assert!(h.query_by_label(label).is_some(), "the menu has {label}");
    }
}

#[test]
fn right_click_menu_select_all_selects_the_screen() {
    let mut h = menu_app();
    right_click_terminal(&mut h);
    h.get_by_label("Select All").click();
    h.run_steps(3);
    let text = h.state().focused_selection_for_test().unwrap_or_default();
    assert!(text.contains("hello"), "{text:?}");
}

/// Edit holds Copy, Paste, Select All, Find and the clear items; Find is no longer under View (#136).
#[test]
fn the_edit_menu_has_select_all_and_find_and_view_does_not() {
    if cfg!(target_os = "macos") {
        return; // native there
    }
    let mut h = menu_app();
    h.get_by_label("Edit").click();
    h.run_steps(3);
    for label in ["Copy", "Paste", "Select All", "Find", "Clear Scrollback"] {
        assert!(
            h.query_by_label_contains(label).is_some(),
            "Edit lacks {label}"
        );
    }
    h.get_by_label_contains("Select All").click();
    h.run_steps(3);
    let text = h.state().focused_selection_for_test().unwrap_or_default();
    assert!(text.contains("hello"), "{text:?}");
    h.get_by_label("Edit").click();
    h.run_steps(3);
    h.get_by_label_contains("Find").click();
    h.run_steps(3);
    assert!(h.state().search_open_for_test());
    h.get_by_label("View").click();
    h.run_steps(3);
    assert!(h.query_by_label("Search Scrollback").is_none());
    assert!(h.query_by_label_contains("Find").is_none());
}

#[test]
fn right_click_menu_search_and_split_act_on_the_pane() {
    let mut h = menu_app();
    right_click_terminal(&mut h);
    h.get_by_label("Search").click();
    h.run_steps(3);
    assert!(h.state().search_open_for_test());
    right_click_terminal(&mut h);
    let before = h.state().pane_count();
    h.get_by_label("Split Right").click();
    h.run_steps(3);
    assert_eq!(h.state().pane_count(), before + 1);
    // The new pane is in the tab, not left out by the layout drawn that frame.
    assert_eq!(h.state().window_pane_rects_for_test(0).len(), 2);
    h.state().assert_tabs_consistent();
}

#[test]
fn right_click_menu_clears_the_screen() {
    let mut h = menu_app();
    assert!(h.state().focused_screen_contains("hello"));
    right_click_terminal(&mut h);
    h.get_by_label("Clear Screen and Scrollback").click();
    h.run_steps(3);
    assert!(!h.state().focused_screen_contains("hello"));
}

#[test]
fn ctrl_right_click_opens_the_menu_while_right_click_pastes() {
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.add_demo_tab("core-sw1", Some(core_sw), b"hello\r\n");
    let mut h = harness(app);
    h.run_steps(3);
    right_click_terminal(&mut h);
    assert!(h.query_by_label("Select All").is_none());
    right_click_terminal_with(&mut h, egui::Modifiers::COMMAND);
    assert!(h.query_by_label("Select All").is_some());
    assert!(h.query_by_label("Split Down").is_some());
}

/// The path box takes a typed path and goes there on Enter.
#[test]
fn typing_a_path_in_the_file_browser_goes_there() {
    let mut h = files_harness();
    h.run_steps(2);
    assert!(!h.state().files_pane_busy());
    let path_box = h.get_by_label("Path");
    path_box.click();
    h.run_steps(2);
    h.get_by_label("Path").type_text("/tmp");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().files_pane_busy(), "no listing was asked for");
}

/// The file list can be reached and used without the mouse.
#[test]
fn the_file_list_works_from_the_keyboard() {
    let mut h = files_harness();
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::FocusFiles);
    h.run_steps(3);
    // The folder is the fourth row.
    for _ in 0..4 {
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(2);
    }
    assert!(!h.state().files_pane_busy());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().files_pane_busy(), "Enter did not open the folder");
}

#[test]
fn the_file_list_keys_rename_and_give_the_keyboard_back() {
    let mut h = files_harness();
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::FocusFiles);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.key_press(egui::Key::F2);
    h.run_steps(3);
    assert!(h.state().files_pane_renaming(), "F2 did not start a rename");
}

/// A folder dropped on the file browser is not an upload, and is never taken for sessions.
#[test]
fn a_dropped_folder_on_the_file_browser_says_it_cannot_be_uploaded() {
    let dir = std::env::temp_dir().join(format!("linecon-drop-folder-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = files_harness();
    h.run_steps(2);
    h.input_mut()
        .dropped_files
        .push(std::sync::Arc::new(Dropped(dir.clone())));
    h.run_steps(3);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        h.query_by_label_contains("Folders can't be uploaded yet")
            .is_some(),
        "the panel gave no notice"
    );
    for importer_message in ["Nothing to import", "Can't import"] {
        assert!(
            h.query_by_label_contains(importer_message).is_none(),
            "the folder went to the session importer"
        );
    }
    assert_eq!(
        h.state().error_for_test(),
        None,
        "the folder went to the session importer"
    );
}

/// The menu key opens the menu of the selected file, so it can be used without a mouse.
#[test]
fn the_menu_key_opens_the_selected_files_menu() {
    let mut h = files_harness();
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::FocusFiles);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    assert!(h.query_by_label("Download to...").is_none());
    h.key_press(egui::Key::Menu);
    h.run_steps(3);
    assert!(
        h.query_by_label("Download to...").is_some(),
        "the menu key did not open the row's menu"
    );
}

/// Shift+F10 does the same for keyboards with no menu key.
#[test]
fn shift_f10_opens_the_selected_files_menu() {
    let mut h = files_harness();
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::FocusFiles);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(3);
    assert!(
        h.query_by_label("Download to...").is_some(),
        "Shift+F10 did not open the row's menu"
    );
}

#[test]
fn escape_in_the_file_list_goes_back_to_the_terminal() {
    let mut h = files_harness();
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::FocusFiles);
    h.run_steps(3);
    assert!(h.ctx.memory(|m| m.focused()).is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(
        !h.state().other_widget_has_focus_for_test(&ctx),
        "the file list kept the keyboard"
    );
}

/// A file's menu can send it to a folder of the person's choosing.
#[test]
fn a_files_menu_can_download_to_a_chosen_folder() {
    let mut h = files_harness();
    let dir = std::path::PathBuf::from("/home/netops/projects");
    h.state_mut().choose_download_folder_for_test(&dir);
    h.get_by_label("vlan.dat").click_secondary();
    h.run_steps(3);
    // The toolbar has one Download and the open menu a second.
    assert_eq!(h.get_all_by_label("Download").count(), 2);
    h.get_by_label("Download to...").click();
    h.run_steps(3);
    assert!(h.state().files_pane_busy(), "the download did not start");
    assert_eq!(h.state().last_download_dir_for_test(), Some(dir.as_path()));
}

/// A browser that could not connect says why in plain words and can try again.
#[test]
fn a_failed_connection_offers_try_again_and_says_when_sftp_is_missing() {
    let mut h = files_harness();
    h.state_mut()
        .files_pane_fail_connect("Could not open SFTP: the server refused the sftp subsystem");
    h.run_steps(3);
    h.get_by_label("This device doesn't offer SFTP, so its files can't be browsed here.");
    h.get_by_label("Try again").click();
    h.run_steps(3);
    assert!(
        h.query_by_label("Try again").is_none(),
        "the old failure is still showing"
    );
}

/// A finished download says where it went and offers to show it.
#[test]
fn a_finished_download_offers_show_in_folder_and_can_be_dismissed() {
    let mut h = files_harness();
    let dir = std::path::PathBuf::from("/home/netops/Downloads");
    h.state_mut()
        .files_pane_finish_download("Saved vlan.dat (25.0 MB) to Downloads", &dir);
    h.run_steps(3);
    h.get_by_label("Saved vlan.dat (25.0 MB) to Downloads");
    h.get_by_label("Show in folder").click();
    h.run_steps(3);
    assert_eq!(
        h.state().revealed_for_test().as_deref(),
        Some(dir.as_path())
    );
    h.get_by_label("Dismiss").click();
    h.run_steps(3);
    assert!(h.query_by_label("Show in folder").is_none());
    assert!(h.query_by_label_contains("Saved vlan.dat").is_none());
}

/// The names of the rows in one folder, or at the top level, in order.
fn names_in(app: &App, folder: Option<&str>) -> Vec<String> {
    let nodes = match folder {
        None => &app.config.nodes,
        Some(name) => {
            fn find<'a>(
                nodes: &'a [linecon_config::Node],
                name: &str,
            ) -> Option<&'a [linecon_config::Node]> {
                nodes.iter().find_map(|n| match n {
                    linecon_config::Node::Folder(f) if f.name == name => Some(&f.children[..]),
                    linecon_config::Node::Folder(f) => find(&f.children, name),
                    _ => None,
                })
            }
            find(&app.config.nodes, name).unwrap()
        }
    };
    nodes.iter().map(|n| n.name().to_string()).collect()
}

/// Where a row's top or bottom edge is, for dropping between rows.
fn row_edge(h: &Harness<'static, App>, name: &str, bottom: bool) -> egui::Pos2 {
    let r = h.get_by_label(name).rect();
    egui::pos2(
        r.center().x,
        if bottom {
            r.bottom() - 2.0
        } else {
            r.top() + 2.0
        },
    )
}

#[test]
fn a_row_dropped_between_two_others_lands_there() {
    let mut h = harness(sample().app);
    h.run_steps(3);
    // The top level: Datacenter, Branch office, Bench console.
    let end = row_edge(&h, "Datacenter", false);
    drag_tab_to(&mut h, "Bench console", end);
    assert_eq!(
        names_in(h.state(), None),
        ["Bench console", "Datacenter", "Branch office"]
    );
    // Inside a folder, after the last row.
    let end = row_edge(&h, "console-server", true);
    drag_tab_to(&mut h, "br-sw1", end);
    assert_eq!(
        names_in(h.state(), Some("Branch office")),
        ["console-server", "br-sw1"]
    );
    // Between rows of another folder.
    let end = row_edge(&h, "core-sw2", false);
    drag_tab_to(&mut h, "br-sw1", end);
    assert_eq!(
        names_in(h.state(), Some("Core switches")),
        ["core-sw1", "br-sw1", "core-sw2"]
    );
}

#[test]
fn a_row_dropped_on_the_middle_of_a_folder_goes_into_it() {
    let mut h = harness(sample().app);
    h.run_steps(3);
    let end = h.get_by_label("Branch office").rect().center();
    drag_tab_to(&mut h, "Bench console", end);
    assert_eq!(
        names_in(h.state(), Some("Branch office")),
        ["br-sw1", "console-server", "Bench console"]
    );
}

#[test]
fn sort_by_name_orders_a_folder_and_the_top_level() {
    let mut s = sample();
    let console = session_named(&s.app, "console-server").unwrap();
    s.app
        .config
        .move_node(console, s.app.config.parent_of(console).unwrap(), 0);
    let mut h = harness(s.app);
    h.run_steps(3);
    assert_eq!(
        names_in(h.state(), Some("Branch office")),
        ["console-server", "br-sw1"]
    );
    h.get_by_label("Branch office").click_secondary();
    h.run_steps(2);
    h.get_by_label("Sort by name").click();
    h.run_steps(3);
    assert_eq!(
        names_in(h.state(), Some("Branch office")),
        ["br-sw1", "console-server"]
    );

    // The empty space under the list is the top level.
    let below = egui::pos2(100.0, 650.0);
    h.input_mut().events.push(egui::Event::PointerMoved(below));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: below,
        button: egui::PointerButton::Secondary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: below,
        button: egui::PointerButton::Secondary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(3);
    h.get_by_label("Sort by name").click();
    h.run_steps(3);
    assert_eq!(
        names_in(h.state(), None),
        ["Bench console", "Branch office", "Datacenter"]
    );
}

#[test]
fn alt_arrows_move_the_focused_row_among_its_neighbours() {
    let mut h = harness(sample().app);
    h.run_steps(3);
    h.get_by_label("br-sw1").click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::ALT, egui::Key::ArrowDown);
    h.run_steps(3);
    assert_eq!(
        names_in(h.state(), Some("Branch office")),
        ["console-server", "br-sw1"]
    );
    h.key_press_modifiers(egui::Modifiers::ALT, egui::Key::ArrowUp);
    h.run_steps(3);
    assert_eq!(
        names_in(h.state(), Some("Branch office")),
        ["br-sw1", "console-server"]
    );
    // At the end it stays put, and the row is still the one in hand.
    h.key_press_modifiers(egui::Modifiers::ALT, egui::Key::ArrowUp);
    h.run_steps(3);
    assert_eq!(
        names_in(h.state(), Some("Branch office")),
        ["br-sw1", "console-server"]
    );
}

#[test]
fn a_drag_shows_what_is_being_carried_and_escape_cancels_it() {
    let s = sample();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("br-sw1").click();
    h.run_steps(2);
    h.get_by_label("console-server")
        .click_modifiers(egui::Modifiers::COMMAND);
    h.run_steps(2);
    let end = h.get_by_label("Edge").rect().center();
    start_tab_drag(&mut h, "console-server", end);
    h.run_steps(2);
    h.get_by_label("2 sessions");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(
        h.query_by_label("2 sessions").is_none(),
        "the ghost is gone"
    );
    press_pointer(&mut h, end, false);
    h.run_steps(3);
    assert_eq!(
        names_in(h.state(), Some("Branch office")),
        ["br-sw1", "console-server"],
        "Escape dropped nothing"
    );
}

#[test]
fn the_top_level_is_a_target_while_dragging_and_in_the_menu() {
    let mut h = harness(sample().app);
    h.run_steps(3);
    assert!(
        h.query_by_label("Move to top level").is_none(),
        "only while dragging"
    );
    let end = egui::pos2(100.0, 400.0);
    start_tab_drag(&mut h, "br-sw1", end);
    h.run_steps(2);
    let strip = h.get_by_label("Move to top level").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(strip));
    h.run_steps(2);
    press_pointer(&mut h, strip, false);
    h.run_steps(3);
    assert!(names_in(h.state(), None).contains(&"br-sw1".to_string()));

    h.get_by_label("console-server").click_secondary();
    h.run_steps(2);
    h.get_by_label("Move to top level").click();
    h.run_steps(3);
    assert!(names_in(h.state(), None).contains(&"console-server".to_string()));
}

/// In a list long enough to scroll, rows out of view lie beneath what is drawn below the list.
/// A drop there belongs to what can be seen.
#[test]
fn a_drop_on_the_top_level_strip_ignores_rows_scrolled_out_of_view() {
    let mut s = sample();
    let c = &mut s.app.config;
    let lab = c.add_folder(None, "Lab").unwrap();
    for n in 0..100 {
        c.add_session(Some(lab), &format!("lab-{n:03}"), target("10.30.0.1"))
            .unwrap();
    }
    let mut h = harness(s.app);
    h.run_steps(3);
    let end = egui::pos2(100.0, 400.0);
    start_tab_drag(&mut h, "br-sw1", end);
    h.run_steps(2);
    let strip = h.get_by_label("Move to top level").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(strip));
    h.run_steps(2);
    press_pointer(&mut h, strip, false);
    h.run_steps(3);
    assert!(
        !names_in(h.state(), Some("Lab")).contains(&"br-sw1".to_string()),
        "moved into a folder by a row that is not on screen"
    );
    assert!(names_in(h.state(), None).contains(&"br-sw1".to_string()));
}

#[test]
fn a_drag_over_a_place_that_takes_no_drop_says_so() {
    // The harness hands the cursor to nobody, so read it at the end of the frame.
    let seen = std::sync::Arc::new(std::sync::Mutex::new(egui::CursorIcon::Default));
    let write = seen.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 720.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(
            move |ui, app: &mut App| {
                app.show(ui);
                *write.lock().unwrap() = ui.ctx().output(|o| o.cursor_icon);
            },
            sample().app,
        );
    h.run_steps(3);
    // Far from the sidebar: the terminal area.
    start_tab_drag(&mut h, "br-sw1", egui::pos2(900.0, 300.0));
    h.run_steps(2);
    assert_eq!(*seen.lock().unwrap(), egui::CursorIcon::NotAllowed);
}

#[test]
fn dragging_near_the_edge_of_a_long_list_scrolls_it() {
    let mut s = sample();
    for n in 0..40 {
        s.app
            .config
            .add_session(
                None,
                &format!("extra{n:02}"),
                Target {
                    host: "10.9.9.9".into(),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let mut h = harness(s.app);
    h.run_steps(3);
    let last = "extra39";
    let before = h.query_by_label(last).map(|n| n.rect().top());
    // Just inside the bottom of the list, above the strip that shows while dragging.
    let bottom_edge = egui::pos2(100.0, 664.0);
    start_tab_drag(&mut h, "Bench console", bottom_edge);
    for _ in 0..120 {
        h.input_mut()
            .events
            .push(egui::Event::PointerMoved(bottom_edge));
        h.step();
    }
    let after = h.get_by_label(last).rect().top();
    assert!(
        after < 720.0,
        "the last row is in view: {after} (was {before:?})"
    );
}

fn locked_imports(n: usize, file: Option<&str>) -> Harness<'static, App> {
    let mut app = App::new(location());
    app.lock_imports_for_test(n, file);
    let mut h = harness(app);
    h.run_steps(3);
    h
}

#[test]
fn the_passphrase_prompt_names_the_file_and_counts_one_correctly() {
    let h = locked_imports(40, Some("lab-export.xml"));
    h.get_by_label_contains("40 passwords from lab-export.xml are protected");
    let h = locked_imports(1, Some("lab-export.xml"));
    h.get_by_label_contains("1 password from lab-export.xml is protected");
    let h = locked_imports(1, None);
    h.get_by_label_contains("1 imported password is protected");
}

#[test]
fn the_passphrase_prompt_has_a_show_control() {
    let h = locked_imports(2, None);
    h.get_by_label("Show password");
}

#[test]
fn an_empty_passphrase_cannot_be_submitted() {
    let mut h = locked_imports(2, None);
    assert!(is_disabled(&h, "Decrypt"));
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().imported_running_for_test(), 0);
    assert_eq!(h.state().imported_locked_for_test(), 2);
    h.get_by_label("Decrypt");
}

#[test]
fn a_wrong_passphrase_message_clears_when_the_field_changes() {
    let mut h = locked_imports(2, None);
    h.state_mut().imported_wrong_for_test(true);
    h.run_steps(2);
    h.get_by_label_contains("That passphrase does not open them");
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text("x");
    h.run_steps(3);
    assert!(h
        .query_by_label_contains("That passphrase does not open them")
        .is_none());
}

#[test]
fn the_passphrase_prompt_stays_open_while_it_checks() {
    let mut h = locked_imports(2, None);
    h.state_mut().imported_checking_for_test(40);
    h.run_steps(3);
    h.get_by_label_contains("Checking 40 passwords");
    assert!(is_disabled(&h, "Decrypt"));
    assert!(is_disabled(&h, "Skip"));
}

#[test]
fn escape_for_another_window_does_not_skip_the_passphrase_prompt() {
    let mut h = locked_imports(2, None);
    h.state_mut().open_palette("");
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label_contains("imported passwords are protected");
    assert_eq!(h.state().imported_locked_for_test(), 2);
}

#[test]
fn a_skipped_passphrase_prompt_can_be_brought_back() {
    let mut h = locked_imports(2, None);
    h.get_by_label("Skip").click();
    h.run_steps(3);
    assert!(h
        .query_by_label_contains("imported passwords are protected")
        .is_none());
    h.state_mut().open_palette("decrypt");
    h.run_steps(3);
    h.get_by_label_contains("Decrypt imported passwords");
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::DecryptImported);
    h.run_steps(3);
    h.get_by_label_contains("imported passwords are protected");
}

#[test]
fn escape_in_the_passphrase_field_skips_the_prompt() {
    let mut h = locked_imports(2, None);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h
        .query_by_label_contains("imported passwords are protected")
        .is_none());
}

fn reopen_closed(h: &mut Harness<'static, App>) {
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ReopenClosedTab);
    h.run_steps(4);
}

#[test]
fn reopen_closed_tab_brings_back_a_quick_connection() {
    let mut app = App::new(location());
    app.quick_open("admin@192.0.2.20:2222");
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut().close_tab_for_test(0);
    h.run_steps(3);
    assert!(h.state().tab_shapes_for_test().is_empty());
    reopen_closed(&mut h);
    assert_eq!(
        h.state().tab_shapes_for_test(),
        vec!["quick:192.0.2.20".to_string()]
    );
    assert_eq!(
        h.state().focused_quick_target_for_test().as_deref(),
        Some("admin@192.0.2.20:2222")
    );
    assert_eq!(h.state().closed_tab_count_for_test(), 0);
}

#[test]
fn reopen_closed_tab_is_greyed_out_with_nothing_closed() {
    let mut app = App::new(location());
    app.quick_open("192.0.2.21");
    let mut h = harness(app);
    h.run_steps(3);
    let command = crate::app::Command::ReopenClosedTab;
    assert!(!h.state().menu_enabled_for_test(&command));
    let labels = h.state().palette_labels_for_test();
    assert!(
        !labels.iter().any(|l| l == "Reopen closed tab"),
        "{labels:?}"
    );
    h.state_mut().close_tab_for_test(0);
    h.run_steps(3);
    assert!(h.state().menu_enabled_for_test(&command));
    let labels = h.state().palette_labels_for_test();
    assert!(
        labels.iter().any(|l| l == "Reopen closed tab"),
        "{labels:?}"
    );
    reopen_closed(&mut h);
    assert!(!h.state().menu_enabled_for_test(&command));
}

#[test]
fn reopen_closed_tab_keeps_splits_ratios_and_focus() {
    let mut app = App::new(location());
    let a = app
        .config
        .add_session(None, "lab-a", target("127.0.0.1"))
        .unwrap();
    app.mark_dirty_for_test();
    app.quick_open("192.0.2.30");
    app.open_saved_for_test(a);
    app.split_focused_for_test();
    app.set_outer_ratio_for_test(0.7);
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut().set_active_tab_for_test(1);
    let focused = h.state().focused_index_in_tab_for_test();
    assert_eq!(focused, Some(1));
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ZoomPane);
    h.run_steps(2);
    assert!(h.state().zoomed_for_test());
    h.state_mut().close_tab_for_test(1);
    h.run_steps(3);
    assert_eq!(
        h.state().tab_shapes_for_test(),
        vec!["quick:192.0.2.30".to_string()]
    );
    reopen_closed(&mut h);
    assert_eq!(
        h.state().tab_shapes_for_test(),
        vec![
            "quick:192.0.2.30".to_string(),
            "h0.70(lab-a lab-a)".to_string()
        ]
    );
    assert_eq!(h.state().active_tab_for_test(), 1);
    assert_eq!(h.state().focused_index_in_tab_for_test(), focused);
    assert!(!h.state().zoomed_for_test());
}

#[test]
fn reopen_closed_tab_keeps_a_quick_serial_line_settings() {
    let mut app = App::new(location());
    app.quick_open("/dev/ttyUSB7");
    app.set_focused_setting_for_test("SerialSpeed", "9600");
    app.set_focused_setting_for_test("SerialParity", "2");
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut().close_tab_for_test(0);
    h.run_steps(3);
    reopen_closed(&mut h);
    assert_eq!(h.state().tab_shapes_for_test().len(), 1);
    assert_eq!(
        h.state().focused_serial_line_for_test().as_deref(),
        Some("/dev/ttyUSB7")
    );
    assert_eq!(
        h.state().focused_setting_for_test("SerialSpeed").as_deref(),
        Some("9600")
    );
    assert_eq!(
        h.state()
            .focused_setting_for_test("SerialParity")
            .as_deref(),
        Some("2")
    );
}

#[test]
fn reopen_closed_tab_steps_back_through_ten() {
    let mut app = App::new(location());
    for n in 1..=12 {
        app.quick_open(&format!("192.0.2.{n}"));
    }
    let mut h = harness(app);
    h.run_steps(3);
    for _ in 1..=12 {
        h.state_mut().close_tab_for_test(0);
        h.run_steps(2);
    }
    assert_eq!(h.state().closed_tab_count_for_test(), 10);
    let mut back = Vec::new();
    for _ in 0..11 {
        reopen_closed(&mut h);
        back = h.state().tab_shapes_for_test();
    }
    let want: Vec<String> = (3..=12)
        .rev()
        .map(|n| format!("quick:192.0.2.{n}"))
        .collect();
    assert_eq!(back, want);
    assert!(!h
        .state()
        .menu_enabled_for_test(&crate::app::Command::ReopenClosedTab));
}

#[test]
fn reopen_closed_tab_after_closing_a_window() {
    let mut app = App::new(location());
    app.quick_open("192.0.2.40");
    app.quick_open("192.0.2.41");
    app.quick_open("192.0.2.42");
    let mut h = harness(app);
    h.run_steps(3);
    let ctx = h.ctx.clone();
    // Moving tabs between windows closes nothing.
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::MoveTabToNewWindow);
    h.run_steps(3);
    let key = h.state().window_key_for_test(1);
    h.state_mut().set_current_window_for_test(0);
    h.state_mut().set_active_tab_for_test(1);
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::MoveTabToWindow(key));
    h.run_steps(3);
    assert_eq!(h.state().window_tabs_for_test()[1].len(), 2);
    assert_eq!(h.state().closed_tab_count_for_test(), 0);
    h.state_mut().close_window_for_test(1);
    h.run_steps(4);
    assert_eq!(
        h.state().tab_shapes_for_test(),
        vec!["quick:192.0.2.40".to_string()]
    );
    assert_eq!(h.state().closed_tab_count_for_test(), 2);
    reopen_closed(&mut h);
    reopen_closed(&mut h);
    let mut shapes = h.state().tab_shapes_for_test();
    shapes.sort();
    assert_eq!(
        shapes,
        vec![
            "quick:192.0.2.40".to_string(),
            "quick:192.0.2.41".to_string(),
            "quick:192.0.2.42".to_string()
        ]
    );
    assert_eq!(h.state().closed_tab_count_for_test(), 0);
}

#[test]
fn reopen_closed_tab_leaves_out_a_deleted_session() {
    let mut app = App::new(location());
    let a = app
        .config
        .add_session(None, "lab-a", target("127.0.0.1"))
        .unwrap();
    app.mark_dirty_for_test();
    app.quick_open("192.0.2.50");
    app.open_saved_for_test(a);
    app.split_focused_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut().close_tab_for_test(0);
    h.run_steps(2);
    h.state_mut().close_tab_for_test(0);
    h.run_steps(2);
    h.state_mut().config.remove(a);
    reopen_closed(&mut h);
    assert_eq!(
        h.state().info_for_test(),
        Some("2 panes were not brought back: their saved sessions were deleted.")
    );
    assert_eq!(
        h.state().tab_shapes_for_test(),
        vec!["quick:192.0.2.50".to_string()]
    );
}

#[test]
fn reopen_closed_tab_asks_to_unlock_once_for_the_whole_tab() {
    let (mut app, ssh, ..) = locked_app_with_sessions();
    app.unlock_vault_for_test("right");
    app.open_saved_for_test(ssh);
    app.split_focused_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut().close_tab_for_test(0);
    h.run_steps(2);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::LockPasswords);
    assert!(h.state().vault_locked_for_test());
    reopen_closed(&mut h);
    assert!(h.state().unlock_open_for_test(), "did not ask to unlock");
    assert!(h.state().tab_shapes_for_test().is_empty());
    h.get_by_label("Skip").click();
    h.run_steps(4);
    assert!(!h.state().unlock_open_for_test(), "asked a second time");
    let shapes = h.state().tab_shapes_for_test();
    assert_eq!(shapes.len(), 1, "{shapes:?}");
    assert!(shapes[0].contains("(sw1 sw1)"), "{shapes:?}");
}

#[test]
fn reopen_closed_tab_keeps_no_secret() {
    let mut app = App::new(location());
    app.quick_open("netops@192.0.2.60");
    app.demo_remember(Some("netops"), Some("typed-at-the-prompt"));
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut().close_tab_for_test(0);
    h.run_steps(2);
    let kept = h.state().closed_tabs_for_test();
    assert!(kept.contains("192.0.2.60"), "{kept}");
    assert!(!kept.contains("typed-at-the-prompt"), "{kept}");
}

#[test]
fn reopen_closed_tab_shortcut_text() {
    let mut app = App::new(location());
    app.quick_open("192.0.2.70");
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut().close_tab_for_test(0);
    h.run_steps(2);
    let hints = h.state().palette_hints_for_test();
    let want = if cfg!(target_os = "macos") {
        "⌘⇧T"
    } else {
        "Ctrl+Shift+Alt+T"
    };
    assert!(
        hints
            .iter()
            .any(|(l, k)| l == "Reopen closed tab" && k == want),
        "{hints:?}"
    );
    let mods = if cfg!(target_os = "macos") {
        egui::Modifiers::MAC_CMD | egui::Modifiers::SHIFT
    } else {
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT | egui::Modifiers::ALT
    };
    h.key_press_modifiers(mods, egui::Key::T);
    h.run_steps(4);
    assert_eq!(
        h.state().tab_shapes_for_test(),
        vec!["quick:192.0.2.70".to_string()]
    );
}

/// A quick double-click selects the word even when the frame after the first click is slow to
/// draw, as it can be in the window drawn on the processor: the clicks keep the time they
/// arrived, not the time the slow frame finished (#464).
#[test]
fn a_double_click_selects_the_word_when_a_frame_is_slow() {
    use crate::click_times::ClickTimes;
    use crate::pane::{Pane, PaneSpec};
    use crate::terminal_view::{cell_size, PADDING};
    use alacritty_terminal::index::Point;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "s".into(),
        session_id: None,
        settings: linecon_engine::settings::Settings::raw("demo", 1),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 100,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: false,
        auto_reconnect: false,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = Arc::new(Pane::offline(spec, Arc::new(|| {})));
    pane.shared.core.lock().unwrap().feed(b"beta gamma\r\n");
    let theme = crate::themes::builtin().remove(0);
    let cell = std::cell::Cell::new(egui::Vec2::ZERO);
    let rect = std::cell::Cell::new(egui::Rect::NOTHING);
    let mut anchor: Option<Point> = None;
    let shown = pane.clone();
    let pane_id = egui::Id::unique("pane");
    let fonts = std::cell::Cell::new(false);
    let mut h = Harness::new_ui(|ui| {
        if !fonts.replace(true) {
            crate::style::install_fonts(ui.ctx(), None);
            return;
        }
        let area = ui.max_rect();
        let font = egui::FontId::monospace(14.0);
        cell.set(cell_size(ui, &font));
        rect.set(area);
        crate::terminal_view::show(
            ui,
            area,
            pane_id,
            &shown,
            &theme,
            14.0,
            None,
            Default::default(),
            true,
            &Default::default(),
            &mut anchor,
        );
    });
    // The window's clock: `at(s)` is `s` seconds after it started, as egui's frame times are.
    let start = Instant::now();
    let at = |s: f64| start + Duration::from_secs_f64(s);
    let mut clicks = ClickTimes::default();
    let frame = |h: &mut Harness<'_>, clicks: &mut ClickTimes, began: f64| {
        h.input_mut().time = Some(began);
        clicks.stamp(h.input_mut(), at(began));
        h.step();
    };
    for i in 1..=3 {
        frame(&mut h, &mut clicks, 0.02 * f64::from(i));
    }
    let (c, r) = (cell.get(), rect.get());
    let word = egui::pos2(
        r.left() + PADDING + c.x * 7.5,
        r.top() + PADDING + c.y / 2.0,
    );
    h.input_mut().events.push(egui::Event::PointerMoved(word));
    frame(&mut h, &mut clicks, 0.1);
    let click = |h: &mut Harness<'_>, clicks: &mut ClickTimes, when: f64| {
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: word,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            clicks.button(at(when));
        }
    };
    // The first click starts a frame at once; that frame takes 0.4 s to draw, and the second
    // click, made 0.05 s after the first, waits for the next frame.
    click(&mut h, &mut clicks, 1.0);
    frame(&mut h, &mut clicks, 1.0);
    click(&mut h, &mut clicks, 1.05);
    frame(&mut h, &mut clicks, 1.4);
    for i in 1..=3 {
        frame(&mut h, &mut clicks, 1.4 + 0.02 * f64::from(i));
    }
    let text = pane.shared.core.lock().unwrap().term.selection_to_string();
    assert_eq!(text.as_deref(), Some("gamma"));
}

/// While the file browser waits for the device it says so and will not take a second click.
#[test]
fn a_busy_file_browser_says_so_and_disables_its_buttons() {
    let mut h = files_harness();
    h.run_steps(3);
    assert!(h.query_by_label("Loading...").is_none());
    assert!(!is_disabled(&h, "Refresh"));
    h.state_mut().files_pane_set_busy(true);
    h.run_steps(3);
    assert!(h.query_by_label("Loading...").is_some(), "no sign of work");
    for label in ["Up", "Refresh", "New folder"] {
        assert!(is_disabled(&h, label), "{label} is still clickable");
    }
    h.state_mut().files_pane_set_busy(false);
    h.run_steps(3);
    assert!(h.query_by_label("Loading...").is_none());
    assert!(!is_disabled(&h, "Refresh"));
}

/// Bigger Text, Smaller Text and Reset Text Size change the size for the window for this
/// run. The saved size does not change and nothing is queued to be saved.
#[test]
fn text_size_keys_change_the_window_and_not_the_saved_setting() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"BEFORE");
    let mut h = harness(s.app);
    h.run_steps(3);
    let saved = h.state().config_for_test().resolve_root().font_size.value;
    let (cols, _) = h.state().focused_size_for_test();

    h.key_press_modifiers(app_shortcut(), egui::Key::Plus);
    h.run_steps(3);
    let (bigger, _) = h.state().focused_size_for_test();
    assert!(
        bigger < cols,
        "bigger text fits fewer columns: {bigger} vs {cols}"
    );

    h.key_press_modifiers(app_shortcut(), egui::Key::Minus);
    h.key_press_modifiers(app_shortcut(), egui::Key::Minus);
    h.run_steps(3);
    let (smaller, _) = h.state().focused_size_for_test();
    assert!(
        smaller > cols,
        "smaller text fits more columns: {smaller} vs {cols}"
    );

    h.key_press_modifiers(app_shortcut(), egui::Key::Num0);
    h.run_steps(3);
    assert_eq!(h.state().focused_size_for_test().0, cols, "reset");

    assert_eq!(
        h.state().config_for_test().resolve_root().font_size.value,
        saved
    );
    assert!(!h.state().is_dirty_for_test(), "nothing to save");
}

#[test]
fn the_command_wheel_over_a_pane_changes_the_text_size() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"BEFORE");
    let mut h = harness(s.app);
    h.run_steps(3);
    let (cols, _) = h.state().focused_size_for_test();
    h.hover_at(egui::pos2(400.0, 300.0));
    let wheel = |h: &mut Harness<'static, App>, y: f32| {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, y),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::COMMAND,
        });
        h.run_steps(3);
    };
    wheel(&mut h, 10.0);
    assert!(
        h.state().focused_size_for_test().0 < cols,
        "wheel up is bigger"
    );
    wheel(&mut h, -10.0);
    wheel(&mut h, -10.0);
    assert!(
        h.state().focused_size_for_test().0 > cols,
        "wheel down is smaller"
    );
}

#[test]
fn the_text_size_commands_are_in_the_view_menu_and_the_palette() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"BEFORE");
    let mut h = harness(s.app);
    h.run_steps(2);
    h.key_press_modifiers(app_shortcut(), egui::Key::P);
    h.run_steps(2);
    h.get_by_label_contains("Bigger text");
    h.get_by_label_contains("Smaller text");
    h.get_by_label_contains("Reset text size");
}

/// Ctrl (Command on macOS) and click opens an http or https address from the output; a plain
/// click, and a click on other text, open nothing (#208).
#[test]
fn command_click_opens_a_web_address_from_the_output() {
    use crate::pane::{Pane, PaneSpec};
    use crate::terminal_view::{cell_size, PADDING};
    use alacritty_terminal::index::Point;
    use std::sync::Arc;
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "s".into(),
        session_id: None,
        settings: linecon_engine::settings::Settings::raw("demo", 1),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 100,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: false,
        auto_reconnect: false,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = Arc::new(Pane::offline(spec, Arc::new(|| {})));
    pane.shared
        .core
        .lock()
        .unwrap()
        .feed(b"see https://example.net/a?b=1. then ftp://example.net/f\r\n");
    let theme = crate::themes::builtin().remove(0);
    let cell = std::cell::Cell::new(egui::Vec2::ZERO);
    let rect = std::cell::Cell::new(egui::Rect::NOTHING);
    let mut anchor: Option<Point> = None;
    let shown = pane.clone();
    let pane_id = egui::Id::unique("pane");
    let fonts = std::cell::Cell::new(false);
    let mut h = Harness::new_ui(|ui| {
        if !fonts.replace(true) {
            crate::style::install_fonts(ui.ctx(), None);
            return;
        }
        let area = ui.max_rect();
        let font = egui::FontId::monospace(14.0);
        cell.set(cell_size(ui, &font));
        rect.set(area);
        crate::terminal_view::show(
            ui,
            area,
            pane_id,
            &shown,
            &theme,
            14.0,
            None,
            Default::default(),
            true,
            &Default::default(),
            &mut anchor,
        );
    });
    h.run_steps(3);
    let (c, r) = (cell.get(), rect.get());
    let y = r.top() + PADDING + c.y / 2.0;
    let opened = |h: &mut Harness<'_>, col: f32, modifiers: egui::Modifiers| {
        let pos = egui::pos2(r.left() + PADDING + c.x * col, y);
        h.hover_at(pos);
        h.run_steps(2);
        h.input_mut()
            .events
            .push(egui::Event::ModifiersChanged(modifiers));
        h.step();
        let mut urls = Vec::new();
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers,
            });
            h.step();
            for command in &h.output().platform_output.commands {
                if let egui::OutputCommand::OpenUrl(open) = command {
                    urls.push(open.url.clone());
                }
            }
        }
        h.input_mut()
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        h.run_steps(2);
        urls
    };
    // The address starts in column 4; the full stop after it is not part of it.
    let plain = opened(&mut h, 12.5, egui::Modifiers::NONE);
    assert!(plain.is_empty(), "a plain click opened {plain:?}");
    let word = opened(&mut h, 1.5, egui::Modifiers::COMMAND);
    assert!(word.is_empty(), "a click on other text opened {word:?}");
    let ftp = opened(&mut h, 40.5, egui::Modifiers::COMMAND);
    assert!(ftp.is_empty(), "an ftp address opened {ftp:?}");
    let url = opened(&mut h, 12.5, egui::Modifiers::COMMAND);
    assert_eq!(url, vec!["https://example.net/a?b=1".to_string()]);
}

/// Double-click selects a whole MAC or IPv6 address, and a trailing colon stays out (#204).
#[test]
fn double_click_selects_a_whole_mac_or_ipv6_address() {
    use crate::pane::{Pane, PaneSpec};
    use crate::terminal_view::{cell_size, PADDING};
    use alacritty_terminal::index::Point;
    use std::sync::Arc;
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "s".into(),
        session_id: None,
        settings: linecon_engine::settings::Settings::raw("demo", 1),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 100,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: false,
        auto_reconnect: false,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = Arc::new(Pane::offline(spec, Arc::new(|| {})));
    pane.shared
        .core
        .lock()
        .unwrap()
        .feed(b"aa:bb:cc:dd:ee:ff 2001:db8::1 fe80:: Password:\r\n");
    let theme = crate::themes::builtin().remove(0);
    let cell = std::cell::Cell::new(egui::Vec2::ZERO);
    let rect = std::cell::Cell::new(egui::Rect::NOTHING);
    let mut anchor: Option<Point> = None;
    let shown = pane.clone();
    let pane_id = egui::Id::unique("pane");
    let fonts = std::cell::Cell::new(false);
    let mut h = Harness::new_ui(|ui| {
        if !fonts.replace(true) {
            crate::style::install_fonts(ui.ctx(), None);
            return;
        }
        let area = ui.max_rect();
        let font = egui::FontId::monospace(14.0);
        cell.set(cell_size(ui, &font));
        rect.set(area);
        crate::terminal_view::show(
            ui,
            area,
            pane_id,
            &shown,
            &theme,
            14.0,
            None,
            Default::default(),
            true,
            &Default::default(),
            &mut anchor,
        );
    });
    h.run_steps(3);
    let (c, r) = (cell.get(), rect.get());
    let y = r.top() + PADDING + c.y / 2.0;
    let double = |h: &mut Harness<'_>, col: f32| {
        let pos = egui::pos2(r.left() + PADDING + c.x * col, y);
        h.hover_at(pos);
        h.run();
        for _ in 0..2 {
            for pressed in [true, false] {
                h.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        h.run_steps(2);
        pane.shared.core.lock().unwrap().term.selection_to_string()
    };
    assert_eq!(double(&mut h, 7.5).as_deref(), Some("aa:bb:cc:dd:ee:ff"));
    assert_eq!(double(&mut h, 22.5).as_deref(), Some("2001:db8::1"));
    assert_eq!(double(&mut h, 33.5).as_deref(), Some("fe80::"));
    assert_eq!(double(&mut h, 40.5).as_deref(), Some("Password"));
}

/// A click puts down the start of a selection, and Shift+click extends it to the cell that
/// is clicked, as in every terminal. Before, Shift+click only cleared the selection.
#[test]
fn shift_click_extends_a_selection_from_the_last_click() {
    use crate::pane::{Pane, PaneSpec};
    use crate::terminal_view::{cell_size, PADDING};
    use alacritty_terminal::index::Point;
    use std::sync::Arc;
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "s".into(),
        session_id: None,
        settings: linecon_engine::settings::Settings::raw("demo", 1),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 100,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: false,
        auto_reconnect: false,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = Arc::new(Pane::offline(spec, Arc::new(|| {})));
    pane.shared
        .core
        .lock()
        .unwrap()
        .feed(b"alpha beta gamma\r\nsecond line\r\n");
    let theme = crate::themes::builtin().remove(0);
    let cell = std::cell::Cell::new(egui::Vec2::ZERO);
    let rect = std::cell::Cell::new(egui::Rect::NOTHING);
    let mut anchor: Option<Point> = None;
    let shown = pane.clone();
    let pane_id = egui::Id::unique("pane");
    let fonts = std::cell::Cell::new(false);
    let mut h = Harness::new_ui(|ui| {
        if !fonts.replace(true) {
            crate::style::install_fonts(ui.ctx(), None);
            return;
        }
        let area = ui.max_rect();
        let font = egui::FontId::monospace(14.0);
        cell.set(cell_size(ui, &font));
        rect.set(area);
        crate::terminal_view::show(
            ui,
            area,
            pane_id,
            &shown,
            &theme,
            14.0,
            None,
            Default::default(),
            true,
            &Default::default(),
            &mut anchor,
        );
    });
    h.run_steps(3);
    let (cell, rect) = (cell.get(), rect.get());
    let y = rect.top() + PADDING + cell.y / 2.0;
    let at = |col: f32| egui::pos2(rect.left() + PADDING + cell.x * col + 1.0, y);
    let click = |h: &mut Harness<'_>, pos: egui::Pos2, shift: bool| {
        let modifiers = if shift {
            egui::Modifiers::SHIFT
        } else {
            egui::Modifiers::NONE
        };
        h.hover_at(pos);
        h.run();
        h.input_mut()
            .events
            .push(egui::Event::ModifiersChanged(modifiers));
        h.step();
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers,
            });
            h.step();
        }
        h.input_mut()
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        h.run_steps(2);
    };
    // "beta" starts in column 6 and "gamma" ends in column 15.
    click(&mut h, at(6.0), false);
    assert_eq!(
        pane.shared.core.lock().unwrap().term.selection_to_string(),
        None
    );
    click(&mut h, at(15.8), true);
    let text = pane.shared.core.lock().unwrap().term.selection_to_string();
    assert_eq!(text.as_deref(), Some("beta gamma"));
    // A second Shift+click moves the end and keeps the start.
    click(&mut h, at(9.8), true);
    let text = pane.shared.core.lock().unwrap().term.selection_to_string();
    assert_eq!(text.as_deref(), Some("beta"));
}

/// A click on the host key card counts from the first frame the card is drawn, as the
/// desktop checks click as soon as the button is in the accessibility tree (#547).
#[test]
fn connect_once_is_taken_on_the_cards_first_frames() {
    for frames in [1, 2, 3] {
        let mut s = sample();
        s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
        let mut h = harness(s.app);
        h.run_steps(3);
        h.state_mut()
            .demo_pending(Pending::HostKey(host_key_prompt(Vec::new(), false)));
        h.run_steps(frames);
        h.get_by_label("Connect once").click();
        h.run_steps(3);
        assert!(
            h.query_by_label("Connect once").is_none(),
            "a click {frames} frame(s) after the card appeared was lost"
        );
    }
}

#[test]
fn the_disconnected_notice_leaves_the_output_uncovered() {
    let mut app = App::new(location());
    app.add_demo_tab("alpha", None, b"first line\r\nsecond line\r\n");
    // It had been connected, so this is a drop, not a first attempt that failed.
    app.mark_focused_ever_live_for_test();
    app.demo_close_focused_connection();
    let mut h = harness(app);
    h.run_steps(3);
    let pane = h.state().window_pane_rects_for_test(0)[0].1;
    let notice = off_tab_row(
        &h,
        egui_kittest::kittest::By::new().label_contains("Disconnected"),
    )
    .rect();
    // One row along the bottom, so nothing above it is hidden.
    assert!(
        notice.top() > pane.center().y,
        "the notice starts at {} in a pane spanning {:?}",
        notice.top(),
        pane
    );
    assert!(h.state().focused_screen_contains("first line"));
    h.get_by_label("Reconnect");
    h.get_by_label("Close");
}

/// A pane with history has a scrollbar that can be dragged, clicked in its track, and a button
/// that returns to the newest output (#203).
#[test]
fn the_scrollbar_can_be_dragged_and_clicked_and_jumps_to_the_bottom() {
    use crate::pane::{Pane, PaneSpec};
    use crate::terminal_view::{cell_size, SCROLLBAR_WIDTH};
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::Point;
    use std::sync::Arc;
    let spec = PaneSpec {
        cert_store: None,
        key_passphrase: None,
        telnet_login: None,
        name: "s".into(),
        session_id: None,
        settings: linecon_engine::settings::Settings::raw("demo", 1),
        policy: AlgorithmPolicy::modern(),
        log: None,
        log_at_start: false,
        scrollback: 1000,
        encoding: linecon_config::Encoding::Utf8,
        copy_on_select: false,
        auto_reconnect: false,
        accept_weak: false,
        trust_new_host_keys: false,
        password: None,
    };
    let pane = Arc::new(Pane::offline(spec, Arc::new(|| {})));
    {
        let mut core = pane.shared.core.lock().unwrap();
        for i in 0..300 {
            core.feed(format!("line {i}\r\n").as_bytes());
        }
    }
    let theme = crate::themes::builtin().remove(0);
    let cell = std::cell::Cell::new(egui::Vec2::ZERO);
    let rect = std::cell::Cell::new(egui::Rect::NOTHING);
    let mut anchor: Option<Point> = None;
    let shown = pane.clone();
    let pane_id = egui::Id::unique("pane");
    let fonts = std::cell::Cell::new(false);
    let mut h = Harness::new_ui(|ui| {
        if !fonts.replace(true) {
            crate::style::install_fonts(ui.ctx(), None);
            return;
        }
        let area = ui.max_rect();
        let font = egui::FontId::monospace(14.0);
        cell.set(cell_size(ui, &font));
        rect.set(area);
        crate::terminal_view::show(
            ui,
            area,
            pane_id,
            &shown,
            &theme,
            14.0,
            None,
            Default::default(),
            true,
            &Default::default(),
            &mut anchor,
        );
    });
    h.run_steps(3);
    let r = rect.get();
    let x = r.right() - SCROLLBAR_WIDTH / 2.0;
    let offset = || {
        pane.shared
            .core
            .lock()
            .unwrap()
            .term
            .grid()
            .display_offset()
    };
    let history = pane.shared.core.lock().unwrap().term.grid().history_size();
    assert!(history > 100 && offset() == 0);
    let press = |h: &mut Harness<'_>, pos: egui::Pos2, pressed: bool| {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    };
    let moved = |h: &mut Harness<'_>, pos: egui::Pos2| {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        h.step();
    };
    // Drag the thumb, which sits at the bottom, to the top of the track.
    let grab = egui::pos2(x, r.bottom() - 10.0);
    moved(&mut h, grab);
    press(&mut h, grab, true);
    for y in [200.0, 100.0, 40.0, 0.0] {
        moved(&mut h, egui::pos2(x, r.top() + y));
    }
    press(&mut h, egui::pos2(x, r.top()), false);
    h.run_steps(2);
    assert_eq!(offset(), history, "dragging the thumb to the top");
    assert_eq!(
        pane.shared.core.lock().unwrap().term.selection_to_string(),
        None,
        "dragging the scrollbar selected text"
    );
    // A click in the track below the thumb moves a page toward the newest output.
    let below = egui::pos2(x, r.bottom() - 10.0);
    moved(&mut h, below);
    press(&mut h, below, true);
    press(&mut h, below, false);
    h.run_steps(2);
    let page = pane.shared.core.lock().unwrap().term.grid().screen_lines();
    assert_eq!(
        offset(),
        history - page,
        "a click in the track moves a page"
    );
    // The Jump to bottom button returns to the newest output.
    h.get_by_label("Jump to bottom").click();
    h.run_steps(3);
    assert_eq!(offset(), 0, "Jump to bottom");
}

#[test]
fn the_text_columns_end_before_the_scrollbar_strip() {
    use crate::terminal_view::{size_for, PADDING, SCROLLBAR_WIDTH};
    for width in [400.0_f32, 503.0, 640.5, 801.0, 1000.0] {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(width, 300.0));
        let cell = egui::vec2(8.4, 17.0);
        let size = size_for(rect, cell);
        let text_right = rect.left() + PADDING + size.cols as f32 * cell.x;
        assert!(
            text_right <= rect.right() - SCROLLBAR_WIDTH + 0.01,
            "width {width}: text ends at {text_right}, the strip starts at {}",
            rect.right() - SCROLLBAR_WIDTH
        );
    }
}

/// #564: the smoke test counts frames drawn, but while the window is covered or
/// minimized eframe stops drawing and calls only `logic`. A smoke run whose window
/// was covered then never reached its frame count and timed out. So `logic` asks
/// eframe to keep drawing while hidden, and notes in the progress file why.
#[test]
fn smoke_test_keeps_drawing_while_its_window_is_hidden() {
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    let file = place.dir.join("smoke.txt");
    let mut smoke = crate::SmokeTest {
        app: App::new(location()),
        file: file.clone(),
        renderer: eframe::Renderer::Glow,
        frames: 0,
    };
    let ctx = egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut hidden = egui::RawInput::default();
    hidden.viewports.insert(
        egui::ViewportId::ROOT,
        egui::ViewportInfo {
            occluded: Some(true),
            ..Default::default()
        },
    );
    let out = ctx.run_logic(&hidden, |ctx| {
        eframe::App::logic(&mut smoke, ctx, &mut frame);
    });
    let asked: Vec<_> = out
        .viewport_commands
        .values()
        .flat_map(|cmds| cmds.iter().cloned())
        .collect();
    assert!(
        asked.contains(&egui::ViewportCommand::RequestPaintWhileHidden),
        "a hidden smoke window must ask to keep drawing, got {asked:?}"
    );
    let progress = std::fs::read_to_string(file.with_extension("txt.progress")).unwrap_or_default();
    assert!(
        progress.contains("hidden"),
        "the progress file should say the window was hidden, got {progress:?}"
    );
}

#[test]
fn a_tab_has_its_own_close_and_split_menu() {
    // Close Other Tabs, from a tab that is not in front, leaves that tab alone.
    let mut h = harness(three_tabs());
    h.run_steps(3);
    h.get_by_label("bravo").click_secondary();
    h.run_steps(2);
    h.get_by_label("Close Other Tabs").click();
    h.run_steps(3);
    // Connected sessions would be lost, so it asks once for all of them.
    assert_eq!(h.state().tab_names_for_test().len(), 3);
    assert!(h.query_by_label_contains("Close these tabs?").is_some());
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_names_for_test(), ["bravo"]);

    // Close Tabs to the Right keeps the clicked tab and what is left of it.
    let mut app = three_tabs();
    app.config.skip_close_confirm = true;
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("bravo").click_secondary();
    h.run_steps(2);
    h.get_by_label("Close Tabs to the Right").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_names_for_test(), ["alpha", "bravo"]);

    // The last tab has nothing to its right.
    h.get_by_label("bravo").click_secondary();
    h.run_steps(2);
    assert!(is_disabled(&h, "Close Tabs to the Right"));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);

    // Split acts on the tab that was clicked and leaves the front tab in front.
    let mut h = harness(three_tabs());
    h.run_steps(3);
    let front = h.state().active_tab_for_test();
    let panes = h.state().pane_count();
    h.get_by_label("alpha").click_secondary();
    h.run_steps(2);
    h.get_by_label("Split Right").click();
    h.run_steps(3);
    assert_eq!(h.state().pane_count(), panes + 1);
    assert_eq!(h.state().active_tab_for_test(), front);
    assert_eq!(h.state().window_panes_for_test(0)[0].0.len(), 2);

    // Duplicate opens the same session again in a new tab.
    h.get_by_label("charlie").click_secondary();
    h.run_steps(2);
    h.get_by_label("Duplicate").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_names_for_test().len(), 4);
}

/// A tab whose first connection failed, as the pane shows it.
fn first_connection_failed(text: &str) -> Harness<'static, App> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 720.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open_like_the_sidebar(text);
    h.state_mut().demo_closed_reason("Connection refused");
    h.run_steps(3);
    h
}

#[test]
fn a_first_connection_that_fails_says_so_and_offers_try_again() {
    let h = first_connection_failed("admin@127.0.0.1:2222");
    h.get_by_label_contains("Couldn't connect to admin@127.0.0.1 port 2222");
    off_tab_row(
        &h,
        egui_kittest::kittest::By::new().label_contains("Connection refused"),
    );
    h.get_by_label("Try again");
    assert!(h.query_by_label("Reconnect").is_none());
    // The card never says Disconnected. The tab's name on the row carries its state words.
    let row = h.get_by_label("All tabs").rect().center().y;
    assert!(
        h.query_all_by_label_contains("Disconnected")
            .all(|n| (n.rect().center().y - row).abs() <= 17.0),
        "the card says Disconnected"
    );
}

#[test]
fn a_tab_that_never_connected_is_not_named_disconnected() {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 720.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(location()));
    h.run_steps(3);
    // Two tabs, so the tab row is drawn.
    h.state_mut().add_demo_tab("lab", None, b"hello");
    h.state_mut()
        .quick_open_like_the_sidebar("admin@127.0.0.1:2222");
    h.state_mut().demo_closed_reason("Connection refused");
    h.run_steps(3);
    h.get_by_label("lab, Connected");
    h.get_by_label_contains(", Couldn't connect: Connection refused");
    assert!(h.query_by_label_contains("Disconnected").is_none());
    // Stopped by the user before it connected: no failure to report either.
    h.state_mut().demo_closed_without_reason();
    h.run_steps(3);
    h.get_by_label_contains(", Ended before it connected");
    assert!(h.query_by_label_contains("Disconnected").is_none());
}

#[test]
fn a_cancelled_first_connection_says_the_session_ended_not_no_answer() {
    let mut h = first_connection_failed("admin@127.0.0.1:2222");
    h.state_mut().demo_closed_without_reason();
    h.run_steps(3);
    h.get_by_label_contains("Session ended");
    assert!(h.query_by_label_contains("no answer").is_none());
    assert!(h.query_by_label_contains("Couldn't connect").is_none());
    h.get_by_label("Try again");
}

#[test]
fn a_dropped_session_that_was_live_still_says_disconnected() {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 720.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab("lab", None, b"hello");
    h.state_mut().mark_focused_ever_live_for_test();
    h.state_mut().demo_closed_reason("Connection reset");
    h.run_steps(3);
    off_tab_row(
        &h,
        egui_kittest::kittest::By::new().label_contains("Disconnected: Connection reset"),
    );
    h.get_by_label("Reconnect");
    assert!(h.query_by_label("Try again").is_none());
    assert!(h.query_by_label("Edit…").is_none());
}

#[test]
fn edit_puts_the_typed_text_back_in_the_quick_connect_box() {
    let mut h = first_connection_failed("admin@127.0.0.1:2222");
    h.get_by_label("Edit…").click();
    h.run_steps(3);
    assert_eq!(
        h.state().quick_connect_text_for_test(),
        "admin@127.0.0.1:2222"
    );
    assert_eq!(h.state().tab_count_for_test(), 0);
}

#[test]
fn a_quick_connect_that_fails_has_no_edit_button() {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 720.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open("raw://127.0.0.1:9");
    h.state_mut().demo_closed_reason("Connection refused");
    h.run_steps(3);
    h.get_by_label("Try again");
    assert!(h.query_by_label("Edit…").is_none());
}

#[test]
fn a_tab_names_its_connection_state_in_words() {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 720.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab("lab", None, b"hello");
    h.state_mut().add_demo_tab("other", None, b"hello");
    h.run_steps(3);
    h.get_by_label("lab, Connected");
    h.get_by_label("other, Connected");
    // The one in front is the one that drops. It had been connected, so it was disconnected.
    h.state_mut().mark_focused_ever_live_for_test();
    h.state_mut().demo_closed_reason("Connection reset");
    h.run_steps(3);
    h.get_by_label("lab, Connected");
    h.get_by_label("other, Disconnected: Connection reset");
    assert!(h.query_by_label("other, Connected").is_none());
}

/// The window size the small-window issues were seen at, above the minimum of 420 x 260.
const SMALL_WINDOW: egui::Vec2 = egui::vec2(560.0, 380.0);

fn small_harness(app: App) -> Harness<'static, App> {
    Harness::builder()
        .with_size(SMALL_WINDOW)
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app)
}

fn assert_inside_small_window(name: &str, rect: egui::Rect) {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, SMALL_WINDOW).expand(0.5);
    assert!(
        screen.contains_rect(rect),
        "{name} is outside the window: {rect:?}"
    );
}

/// In a small window the settings sheet fits inside it, nothing on either side is cut,
/// and the terminal behind keeps its size (#197).
#[test]
fn the_settings_sheet_fits_a_small_window() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = small_harness(s.app);
    h.run_steps(3);
    let before = h.state().window_pane_rects_for_test(0);
    h.state_mut().inspect_root_for_test();
    h.run_steps(4);
    let ctx = h.ctx.clone();
    let sheet = h
        .state()
        .settings_sheet_rect_for_test(&ctx)
        .expect("no sheet");
    assert_inside_small_window("the sheet", sheet);
    for name in ["Global settings", "Done"] {
        use egui_kittest::kittest::NodeT;
        // The dialog itself is named after what it edits, and has no rect of its own.
        let drawn = h
            .query_all_by_label(name)
            .filter(|n| n.accesskit_node().bounding_box().is_some());
        for node in drawn {
            let rect = node.rect();
            assert_inside_small_window(name, rect);
            assert!(
                sheet.expand(0.5).contains_rect(rect),
                "{name} is cut by the sheet: {rect:?} in {sheet:?}"
            );
        }
    }
    let after = h.state().window_pane_rects_for_test(0);
    assert_eq!(before, after, "the terminal changed size under the sheet");
    // The section list stops above the footer: its last rows scroll into view rather than
    // run into "Changes are saved" and Done.
    let footer = h.get_by_label("Done").rect().top() - 8.0;
    let top = h.get_by_label("Connection").rect().top();
    screenshot(&mut h, "settings-sheet-small");
    // Scrolling the list brings its last section into view.
    h.hover_at(h.get_by_label("Connection").rect().center());
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -400.0),
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
        phase: egui::TouchPhase::Move,
    });
    h.run_steps(4);
    let logins = h.get_by_label("Logins").rect();
    assert!(
        logins.bottom() <= footer && logins.top() >= top - 0.5,
        "Logins can't be scrolled into view: {logins:?}, list from {top} to {footer}"
    );
}

/// A window too narrow for the sidebar and a usable terminal hides the sidebar, and
/// widening it brings the sidebar back. A sidebar hidden by hand stays hidden (#189).
#[test]
fn the_sidebar_gives_way_in_a_narrow_window() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = small_harness(s.app);
    h.run_steps(3);
    assert!(
        h.query_by_label("core-sw2").is_none(),
        "the sidebar still shows in a 560 pt window"
    );
    assert!(h.query_by_label("›").is_some(), "no button to show it");
    let terminal = h.state().window_pane_rects_for_test(0)[0].1;
    assert!(
        terminal.width() >= 480.0,
        "the terminal is only {} wide",
        terminal.width()
    );
    h.set_size(egui::vec2(1180.0, 720.0));
    h.run_steps(4);
    assert!(
        h.query_by_label("core-sw2").is_some(),
        "the sidebar did not come back in a wide window"
    );
    // Hidden by hand: narrowing and widening again leaves it hidden.
    h.state_mut().hide_sidebar_for_test();
    h.run_steps(2);
    h.set_size(SMALL_WINDOW);
    h.run_steps(3);
    h.set_size(egui::vec2(1180.0, 720.0));
    h.run_steps(4);
    assert!(
        h.query_by_label("core-sw2").is_none(),
        "a sidebar hidden by hand came back"
    );
    assert!(!h.state().sidebar_open_for_test());
}

/// The command palette fits inside a small window, below the menu bar, and its list
/// scrolls in the height that is left (#181).
#[test]
fn the_palette_fits_a_small_window() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    s.app.open_palette("");
    let mut h = small_harness(s.app);
    h.run_steps(4);
    let ctx = h.ctx.clone();
    let palette = ctx
        .memory(|m| m.area_rect(egui::Id::unique("linecon-palette")))
        .expect("no palette");
    assert_inside_small_window("the palette", palette);
    if !cfg!(target_os = "macos") {
        assert!(
            palette.top() >= 26.0,
            "the palette covers the menu bar: {palette:?}"
        );
    }
}

/// The algorithm failure card fits a small window with the sidebar showing: its text
/// stays inside and its buttons are whole (#182).
#[test]
fn the_failure_card_fits_a_small_window() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_failure(failure());
    let mut h = small_harness(s.app);
    h.run_steps(3);
    let pane = h.state().window_pane_rects_for_test(0)[0].1;
    for name in [
        "Could not agree on algorithms",
        "Allow for this session and retry",
        "Close",
    ] {
        let rect = h.get_by_label(name).rect();
        assert_inside_small_window(name, rect);
        assert!(
            rect.right() <= pane.right() + 0.5,
            "{name} runs past the pane: {rect:?} in {pane:?}"
        );
    }
}

/// The sidebar can still be asked for in a narrow window, and gives way again once the
/// window has been widened and narrowed (#189).
#[test]
fn the_sidebar_shows_when_asked_for_in_a_narrow_window() {
    let mut s = sample();
    s.app
        .add_demo_tab("core-sw1", Some(s.core_sw), SHOW_VERSION);
    let mut h = small_harness(s.app);
    h.run_steps(3);
    h.get_by_label("›").click();
    h.run_steps(3);
    assert!(
        h.query_by_label("core-sw2").is_some(),
        "the sidebar did not show when asked for"
    );
    h.set_size(egui::vec2(1180.0, 720.0));
    h.run_steps(3);
    h.set_size(SMALL_WINDOW);
    h.run_steps(3);
    assert!(
        h.query_by_label("core-sw2").is_none(),
        "the sidebar did not give way the next time the window narrowed"
    );
    assert!(
        h.state().sidebar_open_for_test(),
        "the saved choice changed"
    );
}

/// Labels of the sidebar rows the sample shows at the start.
const SAMPLE_TOP_ROWS: [&str; 3] = ["Datacenter", "Branch office", "Bench console"];

/// Which of the sample's visible rows has the keyboard, if any.
fn focused_row(h: &Harness<'static, App>) -> Option<&'static str> {
    SAMPLE_TOP_ROWS
        .into_iter()
        .chain(["Core switches", "Edge", "core-sw1", "core-sw2", "edge-rtr1"])
        .chain(["br-sw1", "console-server"])
        .find(|l| h.query_by_label(l).is_some() && has_keyboard(h, l))
}

/// The session list is one Tab stop: Tab goes in, the arrows move inside, and the next
/// Tab leaves it, however many rows there are.
#[test]
fn the_session_list_is_one_tab_stop() {
    let mut h = harness(sample().app);
    h.run_steps(3);
    h.get_by_label("Quick connect").focus();
    h.run_steps(3);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    assert!(focused_row(&h).is_some(), "Tab did not reach the list");
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    assert_eq!(focused_row(&h), None, "Tab stayed in the list");
    assert!(
        h.query_by_label("···")
            .is_none_or(|_| !has_keyboard(&h, "···")),
        "Tab stopped on a row's settings button"
    );
}

/// Shift+Tab into the list lands on the selected row, not the last one.
#[test]
fn shift_tab_into_the_list_lands_on_the_selected_row() {
    let mut h = harness(sample().app);
    h.run_steps(3);
    h.get_by_label("Quick connect").focus();
    h.run_steps(3);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    let row = focused_row(&h).expect("a row has the keyboard");
    assert_eq!(row, "Core switches");
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
    h.run_steps(3);
    assert_eq!(focused_row(&h), Some(row));
}

/// The header buttons take Tab in the order they read, left to right.
#[test]
fn tab_meets_the_sidebar_buttons_in_reading_order() {
    let mut h = harness(sample().app);
    h.run_steps(3);
    let plus = h.get_by_label("+").rect().min.x;
    let gear = h.get_by_label("Open global settings").rect().min.x;
    let hide = h.get_by_label("‹").rect().min.x;
    assert!(plus < gear && gear < hide, "order should be + gear ‹");
    h.get_by_label("+").focus();
    h.run_steps(3);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    assert!(
        has_keyboard(&h, "Open global settings"),
        "Tab from + skipped the gear"
    );
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    assert!(has_keyboard(&h, "‹"), "Tab from the gear skipped ‹");
}

/// #139: Global settings is not a way to make something new, so it is not in the "+" menu.
/// A gear button beside "+" opens it.
#[test]
fn global_settings_has_its_own_gear_button_not_a_place_in_the_plus_menu() {
    let mut h = harness(sample().app);
    h.run_steps(3);
    h.get_by_label("+").click();
    h.run_steps(3);
    assert!(h.query_by_label("New folder").is_some());
    assert!(
        h.query_by_label("Global settings").is_none(),
        "still in the + menu"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("Open global settings").click();
    h.run_steps(3);
    h.get(
        egui_kittest::kittest::By::new()
            .role(egui::accesskit::Role::Dialog)
            .label("Global settings"),
    );
}

/// Focus Sidebar puts the keyboard on the list, so the arrows work at once.
#[test]
fn focus_sidebar_lands_on_the_session_list() {
    let mut h = harness(sample().app);
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::FocusSidebar);
    h.run_steps(3);
    assert_eq!(focused_row(&h), Some("Datacenter"));
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    assert_eq!(focused_row(&h), Some("Core switches"));
}

/// With no sessions saved, Focus Sidebar still goes to the quick connect box.
/// With no saved sessions the sidebar offers the next steps as buttons, and the first screen
/// says where the button is.
#[test]
fn an_empty_sidebar_offers_new_session_and_import_buttons() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.get_by_label("No saved sessions yet.");
    h.get_by_label_contains("choose + then New session");
    assert!(!h.state().new_session_form_open_for_test());
    h.get_by_label("Import\u{2026}").click();
    h.run_steps(3);
    h.get_by_label("Import from a file\u{2026}");
    h.get_by_label("Import SSH config");
    h.get_by_label("New session").click();
    h.run_steps(3);
    assert!(h.state().new_session_form_open_for_test());
}

#[test]
fn focus_sidebar_with_no_sessions_goes_to_quick_connect() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::FocusSidebar);
    h.run_steps(3);
    assert!(has_keyboard(&h, "Quick connect"));
}

fn row_menu_from_keys(open: impl Fn(&mut Harness<'static, App>)) {
    let mut h = harness(sample().app);
    h.run_steps(3);
    h.get_by_label("Bench console").focus();
    h.run_steps(3);
    assert!(h.query_by_label("Connect").is_none());
    open(&mut h);
    h.run_steps(3);
    assert!(
        h.query_by_label("Connect").is_some(),
        "the row's menu did not open"
    );
    assert!(
        has_keyboard(&h, "Connect"),
        "the menu did not take the keyboard"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(
        h.query_by_label("Connect").is_none(),
        "Escape left the menu open"
    );
    assert_eq!(
        focused_row(&h),
        Some("Bench console"),
        "the row lost the keyboard"
    );
}

/// The menu key opens a focused row's menu with the keyboard on its first item.
#[test]
fn the_menu_key_opens_a_sidebar_rows_menu() {
    row_menu_from_keys(|h| h.key_press(egui::Key::Menu));
}

/// Shift+F10 does the same, for keyboards with no menu key.
#[test]
fn shift_f10_opens_a_sidebar_rows_menu() {
    row_menu_from_keys(|h| h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10));
}

/// Disconnect ends the connection and keeps the tab and its text, without the automatic
/// reconnect, and Reconnect brings it back (#247).
#[test]
fn disconnect_keeps_the_tab_and_its_text_until_reconnect() {
    use egui_kittest::kittest::NodeT;
    use std::io::Write;
    use std::time::{Duration, Instant};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(b"still here\r\n");
            let _ = tx.send(());
            std::mem::forget(stream);
        }
    });
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    h.state_mut().set_focused_auto_reconnect_for_test();
    let wait = |h: &mut Harness<'_, App>, what: &str, done: &dyn Fn(&App) -> bool| {
        let mut patience = crate::test_wait::Patience::new(Duration::from_secs(10));
        while !done(h.state()) {
            assert!(patience.left(), "{what}");
            h.step();
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(&mut h, "never connected", &|a| {
        a.focused_screen_contains("still here")
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(h
        .state()
        .menu_enabled_for_test(&crate::app::Command::Disconnect));
    if cfg!(target_os = "macos") {
        // The menu bar is the system's there, so the command runs without it.
        let ctx = h.ctx.clone();
        h.state_mut()
            .run_command_for_test(&ctx, crate::app::Command::Disconnect);
    } else {
        h.get_by_label("Session").click();
        h.run_steps(3);
        h.get_by_label_contains("Disconnect").click();
    }
    h.run_steps(3);
    assert!(h.state().focused_pane_closed_for_test());
    assert_eq!(h.state().tab_count_for_test(), 1);
    assert!(h.state().focused_screen_contains("still here"));
    assert!(!h.state().focused_retry_pending_for_test());
    // No automatic reconnect follows.
    let until = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < until {
        h.step();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(rx.try_recv().is_err(), "it reconnected by itself");
    // Disconnect is greyed out now, and Reconnect is not.
    assert!(!h
        .state()
        .menu_enabled_for_test(&crate::app::Command::Disconnect));
    assert!(h
        .state()
        .menu_enabled_for_test(&crate::app::Command::Reconnect));
    if cfg!(target_os = "macos") {
        let ctx = h.ctx.clone();
        h.state_mut()
            .run_command_for_test(&ctx, crate::app::Command::Reconnect);
    } else {
        h.get_by_label("Session").click();
        h.run_steps(3);
        assert!(h.get_by_label("Disconnect").accesskit_node().is_disabled());
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        h.get_by_label("Reconnect").click();
    }
    let mut patience = crate::test_wait::Patience::new(Duration::from_secs(10));
    while rx.try_recv().is_err() {
        assert!(patience.left(), "Reconnect did not connect");
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The global settings open on the Snippets tab, with `names` saved.
fn snippets_harness(names: &[&str]) -> Harness<'static, App> {
    let mut app = App::new(location());
    for name in names {
        app.config.snippets.push(snippet(name));
    }
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Snippets").click();
    h.run_steps(3);
    h
}

/// With no snippets the tab says what one is and how to run it, and does not repeat its own
/// name as a heading (#143).
#[test]
fn the_empty_snippets_tab_says_what_a_snippet_is() {
    let h = snippets_harness(&[]);
    assert_eq!(
        h.query_all_by_label("Snippets").count(),
        1,
        "the tab name is repeated as a heading"
    );
    h.get_by_label_contains("A snippet is a command you run often");
}

/// Once there are snippets, a line still says how they are sent (#143).
#[test]
fn the_snippets_tab_keeps_saying_how_commands_are_sent() {
    let h = snippets_harness(&["a"]);
    h.get_by_label("Each line is sent as a command, with Enter after each.");
    assert!(h
        .query_by_label_contains("A snippet is a command you run often")
        .is_none());
}

/// Delete is a quiet button on the name row, and Undo brings the snippet back where it was (#144).
#[test]
fn a_deleted_snippet_can_be_brought_back() {
    let mut h = snippets_harness(&["first", "second", "third"]);
    h.get_all_by_label("×").nth(1).unwrap().click();
    h.run_steps(3);
    let names = |h: &Harness<'static, App>| {
        h.state()
            .config
            .snippets
            .iter()
            .map(|s| s.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&h), ["first", "third"]);
    h.get_by_label("Undo").click();
    h.run_steps(3);
    assert_eq!(names(&h), ["first", "second", "third"]);
    assert!(h.query_by_label("Undo").is_none());
}

/// New puts the keyboard in the new snippet's name box, with its text selected (#144).
#[test]
fn a_new_snippet_takes_the_keyboard_in_its_name_box() {
    let mut h = snippets_harness(&["a"]);
    h.get_by_label("New").click();
    h.run_steps(4);
    assert_eq!(h.state().config.snippets.len(), 2);
    h.key_press(egui::Key::X);
    h.run_steps(2);
    h.event(egui::Event::Text("zz".into()));
    h.run_steps(3);
    assert_eq!(h.state().config.snippets[1].name, "zz");
    assert_eq!(h.state().config.snippets[0].name, "a");
}

const LONG_NAME: &str = "dist-sw-north-bldg14-fl3-rack2-uplink";

/// A sample with a long session name three folders deep, shown in the sidebar.
fn long_name_harness() -> Harness<'static, App> {
    let mut app = App::new(location());
    let c = &mut app.config;
    let campus = c.add_folder(None, "Campus north").unwrap();
    let building = c.add_folder(Some(campus), "Building 14").unwrap();
    c.add_session(Some(building), LONG_NAME, target("10.9.9.9"))
        .unwrap();
    c.add_session(Some(building), "sw1", target("10.9.9.8"))
        .unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    h
}

/// A name that does not fit the sidebar shows its whole self when the row is hovered (#180).
#[test]
fn hovering_a_cut_name_in_the_sidebar_shows_the_whole_name() {
    let mut h = long_name_harness();
    let before = h.query_all_by_label_contains(LONG_NAME).count();
    h.get_by_label(LONG_NAME).hover();
    h.run_steps(8);
    assert!(
        h.query_all_by_label_contains(LONG_NAME).count() > before,
        "no tooltip with the full name"
    );
}

/// A name that fits needs no tooltip of its own: the address is all a session row says.
#[test]
fn a_name_that_fits_gets_no_name_tooltip() {
    let mut h = long_name_harness();
    h.get_by_label("sw1").hover();
    h.run_steps(8);
    assert_eq!(h.query_all_by_label("sw1").count(), 1);
    h.get_by_label("10.9.9.8");
}

/// The Theme list marks each row Light or Dark (#286).
#[test]
fn the_theme_list_marks_light_and_dark_themes() {
    let mut app = App::new(location());
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    // Labels the settings page has anyway, with the list shut.
    let (light_before, dark_before) = (
        h.query_all_by_label("Light").count(),
        h.query_all_by_label("Dark").count(),
    );
    h.get_by_label("Theme").click();
    h.run_steps(4);
    let all = crate::themes::builtin();
    let light = all.iter().filter(|t| t.light).count();
    let dark = all.len() - light;
    assert!(light > 0 && dark > 0);
    let count = |label: &str| h.query_all_by_label(label).count();
    assert_eq!(count("Light") - light_before, light);
    assert_eq!(count("Dark") - dark_before, dark);
}

/// A palette theme entry says whether the theme is light or dark, so searching "dark" finds them.
#[test]
fn palette_theme_entries_say_light_or_dark() {
    let h = harness(App::new(location()));
    let hints = h.state().palette_hints_for_test();
    let hint_of = |label: &str| {
        hints
            .iter()
            .find(|(l, _)| l.starts_with(label))
            .map(|(_, hint)| hint.clone())
    };
    assert_eq!(
        hint_of("Global theme: Catppuccin Latte").as_deref(),
        Some("Light")
    );
    assert_eq!(hint_of("Global theme: Dracula").as_deref(), Some("Dark"));
}

/// An imported scheme is renamed in the global settings, and what used it follows the new name (#287).
#[test]
fn an_imported_scheme_can_be_renamed_and_what_used_it_follows() {
    let (mut h, id, dir) = settings_with_imported_scheme("rename");
    h.state_mut().config.overrides_mut(id).unwrap().theme = Some("Campbell".into());
    h.get_by_label("Rename").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    let field = h.get_by_label("New name for Campbell");
    field.focus();
    h.run_steps(2);
    h.get_by_label("New name for Campbell").type_text("Console");
    h.run_steps(2);
    h.get_by_label("Save name").click();
    h.run_steps(3);
    assert_eq!(h.state().config.settings.theme.as_deref(), Some("Console"));
    assert_eq!(
        h.state_mut()
            .config
            .overrides_mut(id)
            .unwrap()
            .theme
            .as_deref(),
        Some("Console")
    );
    let labels = h.state().palette_labels_for_test();
    assert!(labels
        .iter()
        .any(|l| l.starts_with("Global theme: Console")));
    assert!(!labels
        .iter()
        .any(|l| l.starts_with("Global theme: Campbell (") || l == "Global theme: Campbell"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A name that another theme already has is refused, and nothing changes.
#[test]
fn renaming_a_scheme_to_a_taken_name_is_refused() {
    let (mut h, _, dir) = settings_with_imported_scheme("rename-taken");
    h.get_by_label("Rename").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    h.get_by_label("New name for Campbell").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("New name for Campbell").type_text("Nord");
    h.run_steps(2);
    h.get_by_label("Save name").click();
    h.run_steps(3);
    assert!(h
        .state()
        .error_for_test()
        .is_some_and(|e| e.contains("already")));
    assert!(h
        .state()
        .palette_labels_for_test()
        .iter()
        .any(|l| l.starts_with("Global theme: Campbell")));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The close buttons in the tab bar, by where they are.
fn tab_close_buttons(h: &Harness<'static, App>) -> Vec<egui::Rect> {
    use egui_kittest::kittest::NodeT;
    h.query_all_by_label("×")
        .filter(|n| n.accesskit_node().description() == Some("Close this tab".into()))
        .map(|n| n.rect())
        .collect()
}

/// In the smallest window the broadcast button gives the row back to the tabs: the open tab's
/// "×" stays in sight and a click on it reaches it (#911).
#[test]
fn the_open_tab_can_be_closed_while_broadcasting_in_the_smallest_window() {
    let mut s = sample();
    s.app.add_demo_tab("core-switch-01", None, b"");
    s.app.add_demo_tab("core-switch-02", None, b"");
    let mut h = harness(s.app);
    h.set_size(egui::vec2(420.0, 260.0));
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::BroadcastAll);
    h.run_steps(5);
    let button = h.get_by_label_contains("Broadcasting to").rect();
    let closes = tab_close_buttons(&h);
    assert_eq!(closes.len(), 1, "{closes:?}");
    assert!(
        closes[0].right() <= button.left(),
        "close {:?} is under the broadcast button {button:?}",
        closes[0]
    );
}

/// The open tab stands out and has its "×" right after the title; the others show theirs
/// only under the pointer (#128).
#[test]
fn a_tabs_close_button_sits_by_its_title() {
    let mut s = sample();
    s.app.add_demo_tab("first", None, b"");
    s.app.add_demo_tab("second", None, b"");
    s.app.add_demo_tab("third", None, b"");
    let mut h = harness(s.app);
    h.run_steps(3);
    let title = h.get_by_label("third").rect();
    let closes = tab_close_buttons(&h);
    assert_eq!(
        closes.len(),
        1,
        "only the open tab shows its close button: {closes:?}"
    );
    let gap = closes[0].center().x - title.right();
    assert!(
        gap > 0.0 && gap < 24.0,
        "the close button is {gap} from the title {title:?}: {closes:?}"
    );

    // Under the pointer, another tab shows its own, as close to its title.
    h.get_by_label("first").hover();
    h.run_steps(3);
    let first = h.get_by_label("first").rect();
    let closes = tab_close_buttons(&h);
    assert_eq!(closes.len(), 2, "{closes:?}");
    let near = closes
        .iter()
        .find(|c| c.center().x > first.right() && c.center().x - first.right() < 24.0);
    assert!(near.is_some(), "no close button by {first:?}: {closes:?}");

    // A middle click closes a tab, as the button does.
    let at = h.get_by_label("second").rect().center();
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Middle,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(1);
    }
    h.run_steps(3);
    // The same question as the close button asks, for a connected session.
    h.get_by_label_contains("Close second? The session is connected.");
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert_eq!(h.state().tab_count(), 2);
    assert!(h.query_by_label("second").is_none());
}

/// Every label and value in the tree: plain text in the settings sheet is a node whose value
/// is the text.
fn texts_on_screen(h: &Harness<'_, App>) -> Vec<String> {
    use egui_kittest::kittest::NodeT;
    h.root()
        .children_recursive()
        .filter_map(|n| {
            let n = n.accesskit_node();
            n.value().or_else(|| n.label())
        })
        .collect()
}

#[test]
fn the_port_forwards_box_explains_its_syntax_and_flags_a_bad_line() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    // Tall, so that no row is clipped away: text outside the window is not in the tree.
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 1600.0))
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(3);
    // "SSH" is also the protocol choice on the first section; the section list comes later.
    h.get_all_by_label("SSH").next().unwrap().click();
    h.run_steps(3);
    let texts = texts_on_screen(&h);
    assert!(
        texts
            .iter()
            .any(|t| t.contains("L = local, R = remote, D = dynamic (SOCKS)")),
        "no help under the box: {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|t| t.starts_with("Old devices only offer")),
        "no line under Legacy algorithms"
    );
    h.get_by_label("Port forwards").focus();
    h.run_steps(1);
    h.get_by_label("Port forwards").type_text("X99");
    h.run_steps(3);
    assert!(
        texts_on_screen(&h)
            .iter()
            .any(|t| t.contains("expected L, R or D") && t.contains("X99")),
        "a line that cannot be read has no note"
    );
}

#[test]
fn the_log_file_name_shows_an_example_of_what_it_makes() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 1400.0))
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(3);
    h.get_by_label("Logging").click();
    h.run_steps(3);
    use egui_kittest::kittest::NodeT;
    // Plain text is a node whose value is the text.
    let example = h
        .root()
        .children_recursive()
        .filter_map(|n| {
            n.accesskit_node()
                .value()
                .or_else(|| n.accesskit_node().label())
        })
        .find(|l| l.starts_with("Example:") && l.ends_with(".log"));
    assert!(example.is_some(), "no Example line under the file name");
    // The tokens are a list, one row each, not one paragraph.
    h.get_by_label("%Y");
    h.get_by_label("year");
}

#[test]
fn the_session_manager_scrolls_to_the_row_the_keyboard_moves_to() {
    let mut s = sample();
    let c = &mut s.app.config;
    let lab = c.add_folder(None, "Lab").unwrap();
    for n in 0..100 {
        c.add_session(Some(lab), &format!("lab-{n:03}"), target("10.30.0.1"))
            .unwrap();
    }
    let mut h = harness(s.app);
    h.state_mut().open_manager_for_test();
    h.run_steps(4);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    h.key_press(egui::Key::End);
    h.run_steps(30);
    // Both lists have the row: the sidebar's and the manager's.
    let rows: Vec<_> = h.query_all_by_label("lab-099").collect();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert!(
            h.ctx.content_rect().contains_rect(row.rect()),
            "a list did not scroll to the row: {:?}",
            row.rect()
        );
    }
}

#[test]
fn the_session_manager_labels_its_search_and_quick_connect_boxes() {
    let s = sample();
    let mut h = harness(s.app);
    h.state_mut().open_manager_for_test();
    h.run_steps(4);
    // Typed text hides the hints, so each box needs a label that stays.
    h.get_by_label("Search");
    h.get_by_label("Connect to");
    // The button follows the box, not the other way round.
    use egui_kittest::kittest::By;
    let button_rect = h
        .get_by_role_and_label(egui::accesskit::Role::Button, "Connect")
        .rect();
    let boxes: Vec<_> = h
        .get_all(
            By::new()
                .role(egui::accesskit::Role::TextInput)
                .label("Quick connect"),
        )
        .map(|n| n.rect())
        .filter(|r| (r.center().y - button_rect.center().y).abs() < 10.0)
        .collect();
    assert!(
        !boxes.is_empty(),
        "no quick connect box on the button's row"
    );
    for box_rect in boxes {
        assert!(
            button_rect.min.x >= box_rect.max.x - 0.5,
            "button {button_rect:?} should be right of box {box_rect:?}"
        );
    }
}

#[test]
fn choosing_a_new_passphrase_asks_twice_and_says_set_passphrase() {
    use egui_kittest::kittest::NodeT;
    let mut app = App::new(location());
    app.open_unlock_for_test();
    let mut h = harness(app);
    h.run_steps(2);
    h.get_by_label("Choose a passphrase");
    assert!(
        h.query_by_label("Unlock").is_none(),
        "nothing is being unlocked"
    );
    assert!(h
        .get_by_label("Set passphrase")
        .accesskit_node()
        .is_disabled());
    assert!(h
        .query_by_label_contains("Skip saves no passwords")
        .is_some());

    h.get_by_label("Passphrase").type_text("sesame");
    h.run_steps(1);
    assert!(
        h.get_by_label("Set passphrase")
            .accesskit_node()
            .is_disabled(),
        "enabled before the passphrase was typed again"
    );
    h.get_by_label("Type it again").click();
    h.run_steps(1);
    h.get_by_label("Type it again").type_text("sesam");
    h.run_steps(1);
    assert!(
        h.get_by_label("Set passphrase")
            .accesskit_node()
            .is_disabled(),
        "enabled while the two fields differ"
    );
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(
        h.state().vault_locked_for_test(),
        "Enter set a mistyped passphrase"
    );
    h.get_by_label("Type it again").click();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Type it again").type_text("sesame");
    h.run_steps(1);
    assert!(!h
        .get_by_label("Set passphrase")
        .accesskit_node()
        .is_disabled());
    h.get_by_label("Set passphrase").click();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.state().vault_locked_for_test() {
        assert!(
            std::time::Instant::now() < deadline,
            "the vault was not created"
        );
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// An empty Port field says the protocol's default is in use, not just a grey number.
#[test]
fn an_empty_port_says_the_default_is_used() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    fn port_hint(h: &Harness<'static, App>) -> Option<String> {
        row_control(h, Role::TextInput, "Port")
            .accesskit_node()
            .placeholder()
            .map(str::to_string)
    }
    let mut h = harness(sample().app);
    h.run_steps(3);
    open_new_session(&mut h);
    assert_eq!(port_hint(&h).as_deref(), Some("22 (default)"));

    // A saved Telnet session with no port, in its own settings.
    let mut app = sample().app;
    let telnet = app
        .config
        .add_session(
            None,
            "old-router",
            Target {
                protocol: Protocol::Telnet,
                host: "192.0.2.7".into(),
                port: None,
                line: String::new(),
            },
        )
        .unwrap();
    app.inspect(telnet);
    let mut h = harness(app);
    h.run_steps(3);
    assert_eq!(port_hint(&h).as_deref(), Some("23 (default)"));
}

/// The labels of the buttons drawn as a dialog's main one: highlighted, and what Enter does.
fn main_buttons(h: &Harness<'static, App>) -> Vec<String> {
    use egui_kittest::kittest::NodeT;
    h.query_all_by_role(egui::accesskit::Role::DefaultButton)
        .map(|n| n.accesskit_node().label().unwrap_or_default())
        .collect()
}

fn assert_main(h: &Harness<'static, App>, label: &str) {
    assert_eq!(main_buttons(h), vec![label.to_string()], "main button");
}

/// Each session prompt has one main button, and it is the safe, expected answer.
#[test]
fn session_prompts_have_one_main_button() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_pending(Pending::Prompt(Prompt {
        name: Some("SSH password".into()),
        instruction: None,
        from_server: false,
        error: None,
        fields: vec![PromptField {
            text: "admin@10.20.0.2's password: ".into(),
            echo: false,
            hover: None,
        }],
    }));
    let mut h = harness(s.app);
    h.run_steps(3);
    assert_main(&h, "Continue");

    for (known, changed, main) in [
        (Vec::new(), false, "Trust and remember"),
        (Vec::new(), true, "Cancel"),
        (vec!["ssh-rsa".to_string()], false, "Cancel"),
    ] {
        let mut s = sample();
        s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
        s.app
            .demo_pending(Pending::HostKey(host_key_prompt(known, changed)));
        let mut h = harness(s.app);
        h.run_steps(3);
        assert_main(&h, main);
    }

    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    s.app.demo_failure(failure());
    let mut h = harness(s.app);
    h.run_steps(3);
    assert_main(&h, "Close");
}

/// Session prompts stay with their pane and are no wider than a comfortable read.
#[test]
fn session_prompt_cards_are_at_most_560_wide() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let mut prompt = host_key_prompt(Vec::new(), false);
    prompt.description = "A long line about this key that wraps at the card's width. ".repeat(6);
    s.app.demo_pending(Pending::HostKey(prompt));
    let mut h = harness(s.app);
    h.run_steps(3);
    let text = h.get_by_label_contains("A long line about this key").rect();
    assert!(text.width() > 300.0, "{text:?} did not fill the card");
    assert!(
        text.width() <= 560.0,
        "{text:?} is wider than the card should be"
    );
}

#[test]
fn window_dialogs_have_one_main_button() {
    let mut s = sample();
    s.app.ask_delete_first_folder();
    let mut h = harness(s.app);
    h.run_steps(4);
    assert_main(&h, "Keep");

    let mut h = harness(App::new(location()));
    h.state_mut().open_about_for_test();
    h.run_steps(3);
    assert_main(&h, "Close");

    // No passwords file yet: the dialog chooses a passphrase.
    let mut app = App::new(location());
    app.open_unlock_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    assert_main(&h, "Set passphrase");

    // A passwords file saved earlier: the dialog unlocks it.
    let place = location();
    std::fs::create_dir_all(&place.dir).unwrap();
    let mut made = linecon_config::secrets::EncryptedFile::open(&place.secrets_file(), "right")
        .expect("create");
    {
        use linecon_config::secrets::SecretStore;
        made.set("probe", "value").unwrap();
    }
    drop(made);
    let mut app = App::new(place);
    app.open_unlock_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    assert_main(&h, "Unlock");

    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let mut h = harness(s.app);
    h.run_steps(3);
    h.state_mut().ask_paste_for_test("show run\nshow ver\n");
    h.run_steps(3);
    assert_main(&h, "Paste");

    let mut h = harness(sample().app);
    h.run_steps(3);
    open_new_session(&mut h);
    assert_main(&h, "Save and Connect");
}

/// The settings footer's main button is Connect for a session and Done for anything else.
#[test]
fn the_settings_footer_has_one_main_button() {
    let mut s = sample();
    s.app.inspect(s.core_sw);
    let mut h = harness(s.app);
    h.run_steps(3);
    assert_main(&h, "Connect");

    let app = sample().app;
    let datacenter = folder_named(&app, "Datacenter").unwrap();
    drop(app);
    let h = open_sheet_on(Some(datacenter));
    assert_main(&h, "Done");
}

/// Enter in a new session with a host saves it and connects, the button that is highlighted.
#[test]
fn enter_in_a_new_session_saves_and_connects() {
    let mut h = harness(sample().app);
    h.run_steps(3);
    let tabs = h.state().tab_count_for_test();
    open_new_session(&mut h);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    h.event(egui::Event::Text("127.0.0.9".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.query_by_label("Save and Connect").is_none(), "still open");
    assert!(session_named(h.state(), "127.0.0.9").is_some(), "not saved");
    assert_eq!(h.state().tab_count_for_test(), tabs + 1, "not connected");
}

/// The rectangle of the dialog in front, from egui's own record of it.
fn front_dialog_rect(h: &Harness<'static, App>) -> egui::Rect {
    h.ctx.memory(|m| {
        let layer = m
            .areas()
            .top_layer_id(egui::Order::Foreground)
            .expect("a dialog");
        m.area_rect(layer.id).expect("drawn")
    })
}

/// Centred in what is below the menu bar, and never over it.
fn assert_centred_below_menus(h: &Harness<'static, App>, rect: egui::Rect) {
    let screen = h.ctx.content_rect();
    // macOS draws its menus outside the window, so there the whole window is below them.
    let menus = if cfg!(target_os = "macos") {
        screen.top()
    } else {
        h.get_by_label("File").rect().bottom()
    };
    assert!(rect.top() >= menus, "{rect:?} covers the menus at {menus}");
    assert!(
        (rect.center().x - screen.center().x).abs() <= 4.0,
        "{rect:?} is not centred across {screen:?}"
    );
    let above = rect.top() - menus;
    let below = screen.bottom() - rect.bottom();
    assert!(
        (above - below).abs() <= 8.0 || above <= 8.0,
        "{rect:?} is not centred below the menus: {above} above, {below} below"
    );
}

#[test]
fn window_dialogs_open_centred_below_the_menus() {
    let mut h = harness(App::new(location()));
    h.state_mut().open_about_for_test();
    h.run_steps(3);
    let about = front_dialog_rect(&h);
    assert_centred_below_menus(&h, about);

    let mut app = App::new(location());
    app.open_unlock_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    let unlock = front_dialog_rect(&h);
    assert_centred_below_menus(&h, unlock);
}

#[test]
fn the_session_manager_opens_centred_below_the_menus() {
    let mut h = manager_over_a_session();
    h.run_steps(2);
    let id = egui::Id::unique(egui::ViewportId::from_hash_of("linecon-session-manager"));
    let rect = h.ctx.memory(|m| m.area_rect(id)).expect("drawn");
    assert_centred_below_menus(&h, rect);
}

#[test]
fn showing_output_without_colour_is_a_terminal_setting_that_is_off_by_default() {
    let s = sample();
    let core_sw = s.core_sw;
    let mut app = s.app;
    app.add_demo_tab(
        "core-sw1",
        Some(core_sw),
        b"\x1b[31mred\x1b[0m \x1b[1mbold\x1b[0m\r\n",
    );
    app.inspect(core_sw);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    let resolved = |h: &Harness<'static, App>| {
        h.state()
            .config_for_test()
            .resolve(core_sw)
            .unwrap()
            .plain_colours
            .value
    };
    assert!(!resolved(&h), "colour stays on unless asked for");
    h.get_by_label("Show output without colour").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Show output without colour").click();
    h.run_steps(3);
    assert!(resolved(&h));
    assert!(
        h.state().focused_screen_contains("red bold"),
        "the text itself is untouched"
    );
}

#[test]
fn a_latin1_session_reads_and_types_accents_and_utf8_is_left_alone() {
    let mut app = App::new(location());
    app.add_demo_tab("utf8", None, &[0x63, 0xC3, 0xA9]);
    assert!(
        app.focused_screen_contains("c\u{e9}"),
        "UTF-8 text shows as sent"
    );
    app.focused_types_for_test("\u{e9}".as_bytes());
    assert_eq!(
        app.focused_sent_for_test(),
        "\u{e9}".as_bytes(),
        "UTF-8 is not converted"
    );

    let mut app = App::new(location());
    app.config.settings.encoding = Some(linecon_config::Encoding::Latin1);
    app.add_demo_tab("old", None, b"");
    app.focused_device_sends_for_test(&[b'c', b'a', b'f', 0xE9]);
    assert!(
        app.focused_screen_contains("caf\u{e9}"),
        "the device's 0xE9 reads as e-acute"
    );
    app.focused_types_for_test("\u{e9}".as_bytes());
    assert_eq!(
        app.focused_sent_for_test(),
        [0xE9],
        "typing e-acute sends the one Latin-1 byte"
    );
}

#[test]
fn telnet_and_raw_sessions_say_they_are_not_encrypted_and_ssh_and_serial_do_not() {
    let mut sizes = Vec::new();
    for (kind, said) in [
        ("telnet", true),
        ("raw", true),
        ("ssh", false),
        ("serial", false),
    ] {
        let mut h = harness(App::new(location()));
        h.run_steps(3);
        h.state_mut().add_demo_tab_of_kind(kind);
        h.run_steps(3);
        assert_eq!(
            h.query_by_label_contains("Not encrypted").is_some(),
            said,
            "{kind}"
        );
        sizes.push(h.state().focused_size_for_test());
    }
    // The tag takes no terminal rows: every kind has the same screen.
    assert!(sizes.iter().all(|s| *s == sizes[0]), "{sizes:?}");
}

/// A telnets tab claims encryption only once the certificate was checked and the relay is
/// running. Before that, and after it fails, it says nothing, and it is never "not encrypted".
#[test]
fn a_live_telnets_tab_says_encrypted_and_one_that_is_not_live_says_nothing() {
    for (kind, said) in [("telnets-live", true), ("telnets", false)] {
        let mut h = harness(App::new(location()));
        h.run_steps(3);
        h.state_mut().add_demo_tab_of_kind(kind);
        h.run_steps(3);
        assert!(
            h.query_by_label_contains("Not encrypted").is_none(),
            "{kind}"
        );
        assert_eq!(
            h.query_by_label_contains("Encrypted (TLS)").is_some(),
            said,
            "{kind}"
        );
    }
}

/// A local stand-in for a telnet device: sends what `script` says, one step at a time, and
/// keeps what the client sent with the telnet option bytes taken out.
#[cfg(test)]
mod telnet_login_tests {
    use crate::pane::{Pane, PaneSpec};
    use crate::telnet_login::TelnetLogin;
    use linecon_engine::algorithms::AlgorithmPolicy;
    use linecon_engine::settings::Settings;
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use zeroize::Zeroizing;

    type Got = Arc<Mutex<Vec<u8>>>;

    /// Starts the device. `speak` writes to the client and may read `got` to wait on it.
    fn device(speak: impl FnOnce(&mut std::net::TcpStream, &Got) + Send + 'static) -> (u16, Got) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let got: Got = Arc::default();
        let kept = got.clone();
        std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = sock.try_clone().unwrap();
            let sink = kept.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 256];
                let mut skip = 0;
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let mut out = sink.lock().unwrap();
                    for &b in &buf[..n] {
                        // IAC and the two bytes after it are telnet options, not typing.
                        if skip > 0 {
                            skip -= 1;
                        } else if b == 0xff {
                            skip = 2;
                        } else {
                            out.push(b);
                        }
                    }
                }
            });
            speak(&mut sock, &kept);
        });
        (port, got)
    }

    fn has(got: &Got, text: &str) -> bool {
        String::from_utf8_lossy(&got.lock().unwrap()).contains(text)
    }

    fn wait_until(got: &Got, text: &str) {
        crate::test_wait::wait_for(
            Duration::from_secs(20),
            &|| format!("never received {text:?}, got {:?}", got.lock().unwrap()),
            &|| has(got, text),
        );
    }

    fn pane(
        port: u16,
        login: Option<TelnetLogin>,
        with_password: bool,
    ) -> (Pane, Arc<std::sync::atomic::AtomicUsize>) {
        let looked_up = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = looked_up.clone();
        let spec = PaneSpec {
            cert_store: None,
            telnet_login: login,
            encoding: linecon_config::Encoding::Utf8,
            name: "dev".into(),
            session_id: None,
            settings: Settings::telnet("127.0.0.1", port),
            policy: AlgorithmPolicy::modern(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: false,
            trust_new_host_keys: false,
            password: with_password.then(|| -> crate::pane::PasswordLookup {
                Arc::new(move || {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Some(Zeroizing::new("s3cret".to_string()))
                })
            }),
            key_passphrase: None,
        };
        (Pane::new(spec, Arc::new(|| {})), looked_up)
    }

    fn login(timeout_ms: u64) -> Option<TelnetLogin> {
        Some(TelnetLogin {
            user: "admin".into(),
            user_prompts: vec!["login:".into()],
            password_prompts: vec!["password:".into()],
            timeout: Duration::from_millis(timeout_ms),
        })
    }

    #[test]
    fn a_telnet_login_answers_each_prompt_once() {
        let (port, got) = device(|sock, got| {
            sock.write_all(b"Welcome\r\nlogin: ").unwrap();
            wait_until(got, "admin\r");
            sock.write_all(b"admin\r\nPassword: ").unwrap();
            wait_until(got, "s3cret\r");
            // The device refuses and asks again: nothing more may be sent.
            sock.write_all(b"\r\nLogin incorrect\r\nlogin: ").unwrap();
            std::thread::sleep(Duration::from_millis(200));
            sock.write_all(b"\r\nPassword: ").unwrap();
            std::thread::sleep(Duration::from_secs(2));
        });
        let (_pane, looked_up) = pane(port, login(600_000), true);
        wait_until(&got, "admin\r");
        wait_until(&got, "s3cret\r");
        std::thread::sleep(Duration::from_millis(1200));
        let text = String::from_utf8_lossy(&got.lock().unwrap()).to_string();
        assert_eq!(text.matches("s3cret").count(), 1, "got {text:?}");
        assert_eq!(text.matches("admin").count(), 1, "got {text:?}");
        assert_eq!(looked_up.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn the_password_is_never_sent_when_its_prompt_never_appeared() {
        let (port, got) = device(|sock, got| {
            sock.write_all(b"login: ").unwrap();
            wait_until(got, "admin\r");
            // No password prompt. A banner that merely mentions one does not count.
            sock.write_all(b"admin\r\nPassword expires soon\r\n")
                .unwrap();
            std::thread::sleep(Duration::from_millis(1500));
            // Too late: the sign-in has been left to the user.
            sock.write_all(b"Password: ").unwrap();
            std::thread::sleep(Duration::from_secs(2));
        });
        let (_pane, looked_up) = pane(port, login(600), true);
        wait_until(&got, "admin\r");
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!has(&got, "s3cret"), "got {:?}", got.lock().unwrap());
        assert_eq!(looked_up.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn nothing_is_sent_without_the_setting() {
        let (port, got) = device(|sock, _| {
            sock.write_all(b"login: ").unwrap();
            std::thread::sleep(Duration::from_millis(300));
            sock.write_all(b"Password: ").unwrap();
            std::thread::sleep(Duration::from_secs(2));
        });
        let (_pane, looked_up) = pane(port, None, true);
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!has(&got, "admin") && !has(&got, "s3cret"));
        assert_eq!(looked_up.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}

/// The pointer the terminal shows while the mouse is over it, read at the end of the frame.
fn pointer_over_terminal(light: bool) -> egui::CursorIcon {
    let theme = crate::themes::builtin()
        .into_iter()
        .find(|t| t.light == light)
        .expect("a theme of that kind");
    let mut app = App::new(location());
    app.config.settings.theme = Some(theme.name);
    app.add_demo_tab("demo", None, b"hello\r\n");
    let seen = std::sync::Arc::new(std::sync::Mutex::new(egui::CursorIcon::Default));
    let write = seen.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 720.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .build_ui_state(
            move |ui, app: &mut App| {
                app.show(ui);
                *write.lock().unwrap() = ui.ctx().output(|o| o.cursor_icon);
            },
            app,
        );
    h.run_steps(3);
    h.input_mut()
        .events
        .push(egui::Event::PointerMoved(egui::pos2(900.0, 300.0)));
    h.run_steps(3);
    let icon = *seen.lock().unwrap();
    icon
}

/// The system I-beam can be drawn in a colour that matches a light terminal, so the pointer
/// vanishes (#760). Over a light theme the app hides it and draws its own.
#[test]
fn the_pointer_over_a_light_terminal_is_drawn_by_the_app() {
    assert_eq!(pointer_over_terminal(true), egui::CursorIcon::None);
}

#[test]
fn the_pointer_over_a_dark_terminal_is_the_system_text_cursor() {
    assert_eq!(pointer_over_terminal(false), egui::CursorIcon::Text);
}

/// Accepts connections on a loopback port, says each one on the channel, and drops the
/// first after a greeting. What later ones send is passed back too.
fn dropping_then_listening(drop_first: bool) -> (u16, std::sync::mpsc::Receiver<Option<Vec<u8>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut first = drop_first;
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = tx.send(None);
            let _ = stream.write_all(b"hello\r\n");
            if std::mem::take(&mut first) {
                std::thread::sleep(std::time::Duration::from_millis(200));
                continue;
            }
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 64];
                while let Ok(n @ 1..) = stream.read(&mut buf) {
                    let _ = tx.send(Some(buf[..n].to_vec()));
                }
            });
        }
    });
    (port, rx)
}

fn step_until(
    h: &mut Harness<'static, App>,
    what: &str,
    mut done: impl FnMut(&Harness<'static, App>) -> bool,
) {
    let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(20));
    while !done(h) {
        assert!(patience.left(), "{what}");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// #770: Enter does what the Reconnect button does.
#[test]
fn enter_reconnects_a_disconnected_pane() {
    let (port, rx) = dropping_then_listening(true);
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    step_until(&mut h, "never disconnected", |h| {
        h.query_by_label("Reconnect").is_some()
    });
    assert!(rx.try_recv().is_ok());
    let hint = h.query_by_label("Press Enter to reconnect").is_some();
    press(&mut h, egui::Key::Enter);
    step_until(&mut h, "Enter did not reconnect", |_| rx.try_recv().is_ok());
    assert!(hint, "the pane did not say so");
}

/// #770: while the session is up, Enter is the host's.
#[test]
fn enter_on_a_live_pane_goes_to_the_host() {
    let (port, rx) = dropping_then_listening(false);
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open(&format!("raw://127.0.0.1:{port}"));
    step_until(&mut h, "never connected", |h| {
        h.state().focused_screen_contains("hello")
    });
    assert!(rx.try_recv().is_ok());
    assert!(h.query_by_label("Press Enter to reconnect").is_none());
    press(&mut h, egui::Key::Enter);
    step_until(
        &mut h,
        "the host never got Enter",
        |_| matches!(rx.try_recv(), Ok(Some(bytes)) if bytes.contains(&b'\r')),
    );
}

/// #770: a disconnected pane that is broadcasting to live ones keeps typing Enter at them.
#[test]
fn enter_is_left_to_broadcast_peers() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.split_demo(b"");
    app.set_all_live_for_test();
    app.set_focused_live_for_test(false);
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::BroadcastAll);
    h.run_steps(3);
    assert!(h.query_by_label_contains("Press Enter").is_none());
    press(&mut h, egui::Key::Enter);
    assert!(
        h.query_by_label("Try again").is_some(),
        "Enter reconnected the dead pane"
    );
}

/// A session holds what it is given while it connects and runs it after login, so
/// broadcast leaves a connecting pane out.
#[test]
fn broadcast_leaves_a_connecting_pane_out() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.split_demo(b"");
    app.split_demo(b"");
    let (panes, focused) = app.window_panes_for_test(0)[0].clone();
    let mut others = panes.into_iter().filter(|id| *id != focused);
    let (live, connecting) = (others.next().unwrap(), others.next().unwrap());
    app.set_pane_connecting_for_test(connecting);
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::BroadcastAll);
    h.run_steps(3);
    h.event(egui::Event::Text("reload".into()));
    h.run_steps(2);
    press(&mut h, egui::Key::Enter);
    h.event(egui::Event::Paste("write erase".into()));
    h.run_steps(3);
    let sent = |h: &Harness<'static, App>, id| {
        String::from_utf8_lossy(&h.state().pane_sent_for_test(id)).into_owned()
    };
    assert_eq!(sent(&h, live), "reload\rwrite erase");
    assert_eq!(sent(&h, connecting), "");
}

/// A snippet goes to the panes typing would go to.
#[test]
fn a_broadcast_snippet_leaves_out_panes_that_are_not_taking_it() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    for _ in 0..3 {
        app.split_demo(b"");
    }
    let (panes, focused) = app.window_panes_for_test(0)[0].clone();
    let others: Vec<_> = panes.into_iter().filter(|id| *id != focused).collect();
    let [live, connecting, asking] = others[..] else {
        panic!("three other panes");
    };
    app.set_pane_connecting_for_test(connecting);
    app.demo_pending_on(
        asking,
        Pending::Prompt(Prompt {
            name: None,
            instruction: None,
            from_server: false,
            error: None,
            fields: vec![PromptField {
                text: "admin@sw1's password: ".into(),
                echo: false,
                hover: None,
            }],
        }),
    );
    let mut h = harness(app);
    h.run_steps(3);
    let ctx = egui::Context::default();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::BroadcastAll);
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::RunSnippet("reload".into()));
    let sent = |id| h.state().pane_sent_for_test(id);
    assert_eq!(sent(focused), b"reload\r");
    assert_eq!(sent(live), b"reload\r");
    assert_eq!(sent(connecting), b"");
    assert_eq!(sent(asking), b"");
}

/// The rest of a paced paste is not carried over to a pane's next connection.
#[test]
fn a_paced_paste_drops_a_pane_that_reconnects_partway() {
    let mut app = App::new(location());
    app.config_mut_for_test().settings.paste_delay_ms = Some(5000);
    // A device that answers, so the reconnected pane stays up and only the new connection can
    // keep the rest of the paste from it.
    app.quick_open(&format!("raw://127.0.0.1:{}", silent_device()));
    app.split_demo(b"");
    let (panes, focused) = app.window_panes_for_test(0)[0].clone();
    let peer = panes.into_iter().find(|id| *id != focused).unwrap();
    app.set_pane_live_for_test(focused);
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::BroadcastAll);
    h.state_mut().set_pane_live_for_test(peer);
    h.state_mut().ask_paste_for_test("a\nb\nc");
    h.run_steps(3);
    h.get_by_label("Paste").click();
    h.step();
    assert_eq!(h.state().pane_sent_for_test(peer), b"a\r");
    // The session drops, comes back and logs in between two lines.
    h.state_mut().reconnect_pane_for_test(peer);
    h.state_mut().set_pane_live_for_test(peer);
    for _ in 0..2 {
        assert!(h.state_mut().paste_due_now_for_test());
        h.step();
    }
    assert_eq!(h.state().pane_sent_for_test(focused), b"a\rb\rc");
    assert_eq!(h.state().pane_sent_for_test(peer), b"a\r");
}

/// Two live panes side by side with broadcast on, and the ids of the focused one and its peer.
fn broadcasting_pair() -> (
    Harness<'static, App>,
    crate::app::PaneId,
    crate::app::PaneId,
) {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.split_demo_named("core-sw2", b"");
    app.set_all_live_for_test();
    let (panes, focused) = app.window_panes_for_test(0)[0].clone();
    let peer = panes.into_iter().find(|id| *id != focused).unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), crate::app::Command::BroadcastAll);
    h.run_steps(3);
    (h, focused, peer)
}

/// Clicks the "+" of the sidebar, left of the tab bar's.
fn click_sidebar_add(h: &Harness<'static, App>) {
    h.query_all_by_label("+")
        .min_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x))
        .expect("a + button")
        .click();
}

#[test]
fn keys_pressed_with_a_menu_open_do_not_reach_the_session() {
    for menu in ["terminal", "tab list", "add"] {
        let s = sample();
        let core_sw = s.core_sw;
        let mut app = s.app;
        app.config.overrides_mut(core_sw).unwrap().right_click =
            Some(linecon_config::RightClick::Menu);
        for _ in 0..12 {
            app.add_demo_tab("core-sw1", Some(core_sw), b"hello\r\n");
        }
        app.set_all_live_for_test();
        let mut h = harness(app);
        h.run_steps(3);
        // The session takes keys before the menu opens.
        h.key_press(egui::Key::ArrowDown);
        h.step();
        let before = h.state().focused_sent_for_test();
        assert!(!before.is_empty(), "{menu}: the terminal has the keyboard");
        match menu {
            "terminal" => right_click_terminal(&mut h),
            "tab list" => h.get_by_label("All tabs").click(),
            _ => click_sidebar_add(&h),
        }
        h.run_steps(3);
        assert!(egui::Popup::is_any_open(&h.ctx), "{menu}: opened");
        h.key_press(egui::Key::ArrowDown);
        h.step();
        h.key_press(egui::Key::Escape);
        h.step();
        assert!(!egui::Popup::is_any_open(&h.ctx), "{menu}: Esc closes it");
        let sent = h.state().focused_sent_for_test();
        assert_eq!(sent, before, "{menu}: keys went to the device");
        // With the menu gone the session has the keyboard again.
        h.key_press(egui::Key::ArrowDown);
        h.step();
        assert_eq!(
            h.state().focused_sent_for_test(),
            [before.clone(), before].concat(),
            "{menu}: the first key after the menu goes to the device"
        );
    }
}

#[test]
fn keys_pressed_with_a_menu_open_do_not_reach_the_broadcast_panes() {
    let (mut h, focused, peer) = broadcasting_pair();
    click_sidebar_add(&h);
    h.run_steps(3);
    assert!(egui::Popup::is_any_open(&h.ctx), "the menu opened");
    for key in [egui::Key::ArrowDown, egui::Key::Escape] {
        h.key_press(key);
        h.step();
    }
    assert!(!egui::Popup::is_any_open(&h.ctx), "Esc closes it");
    for id in [focused, peer] {
        assert_eq!(h.state().pane_sent_for_test(id), b"");
    }
    // The first key after the menu goes to both.
    h.key_press(egui::Key::ArrowDown);
    h.step();
    for id in [focused, peer] {
        assert_eq!(h.state().pane_sent_for_test(id), b"\x1b[B");
    }
}

/// Down and Up move through a menu's items, and Enter picks one, when the pane under the menu
/// already had the keyboard. The next key goes to the session again.
#[test]
fn arrows_move_through_a_menu_over_the_pane_with_the_keyboard() {
    for menu in ["terminal", "tab list", "add"] {
        let mut app = App::new(location());
        app.config_mut_for_test().settings.right_click = Some(linecon_config::RightClick::Menu);
        for _ in 0..12 {
            app.add_demo_tab("core-sw1", None, b"hello\r\n");
        }
        app.set_all_live_for_test();
        let mut h = harness(app);
        h.run_steps(3);
        // The pane has claimed the keyboard, arrows and all.
        h.key_press(egui::Key::ArrowDown);
        h.step();
        let pane = h.state().focused_pane_for_test().unwrap();
        let before = h.state().pane_sent_for_test(pane);
        assert!(!before.is_empty(), "{menu}: the terminal has the keyboard");
        match menu {
            "terminal" => right_click_terminal(&mut h),
            "tab list" => h.get_by_label("All tabs").click(),
            _ => click_sidebar_add(&h),
        }
        h.run_steps(3);
        assert!(egui::Popup::is_any_open(&h.ctx), "{menu}: opened");
        let mut on = Vec::new();
        for key in [
            egui::Key::ArrowDown,
            egui::Key::ArrowDown,
            egui::Key::ArrowUp,
        ] {
            h.key_press(key);
            h.run_steps(2);
            on.push(h.ctx.memory(|m| m.focused()));
        }
        assert!(
            h.state().other_widget_has_focus_for_test(&h.ctx),
            "{menu}: the focus is on an item, not on a pane"
        );
        assert!(on[0].is_some(), "{menu}: Down moves to the first item");
        assert!(
            on[1].is_some() && on[1] != on[0],
            "{menu}: Down moves on to the next"
        );
        assert_eq!(on[2], on[0], "{menu}: Up moves back");
        assert!(egui::Popup::is_any_open(&h.ctx), "{menu}: still open");
        if menu == "tab list" {
            // The first tab in the list. Enter shows it and the next key goes there.
            h.key_press(egui::Key::Enter);
            h.step();
            assert!(!egui::Popup::is_any_open(&h.ctx), "Enter picks the tab");
            let picked = h.state().focused_pane_for_test().unwrap();
            assert_ne!(picked, pane, "the first tab is in front");
            assert_eq!(h.state().pane_sent_for_test(picked), b"");
            h.event(egui::Event::Text("x".to_string()));
            h.step();
            assert_eq!(h.state().pane_sent_for_test(picked), b"x");
        } else {
            h.key_press(egui::Key::Escape);
            h.step();
            assert!(!egui::Popup::is_any_open(&h.ctx), "{menu}: Esc closes it");
            h.event(egui::Event::Text("x".to_string()));
            h.step();
            assert_eq!(
                h.state().pane_sent_for_test(pane),
                [before.clone(), b"x".to_vec()].concat(),
                "{menu}: only the key after the menu reaches the session"
            );
            continue;
        }
        assert_eq!(h.state().pane_sent_for_test(pane), before, "{menu}");
    }
}

/// Presses Down and Tab with a menu open, closes it with a click on empty terminal, types,
/// and checks that the text reached `pane`.
fn typing_after_a_menu_reaches(h: &mut Harness<'static, App>, pane: crate::app::PaneId, how: &str) {
    assert!(egui::Popup::is_any_open(&h.ctx), "{how}: the menu opened");
    let before = h.state().pane_sent_for_test(pane);
    for key in [egui::Key::ArrowDown, egui::Key::Tab, egui::Key::ArrowDown] {
        h.key_press(key);
        h.step();
    }
    assert!(egui::Popup::is_any_open(&h.ctx), "{how}: still open");
    assert_eq!(h.state().pane_sent_for_test(pane), before, "{how}");
    // A click on the window's edge, on nothing that takes it, closes the menu.
    let at = h.ctx.content_rect().right_bottom() - egui::vec2(2.0, 2.0);
    h.hover_at(at);
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(2);
    assert!(
        !egui::Popup::is_any_open(&h.ctx),
        "{how}: a click closes it"
    );
    h.event(egui::Event::Text("x".to_string()));
    h.step();
    assert_eq!(
        h.state().pane_sent_for_test(pane),
        [before, b"x".to_vec()].concat(),
        "{how}: the keyboard is still on the terminal"
    );
}

/// The right click gives the other pane the keyboard as the menu opens, so that pane hasn't
/// claimed the arrows and Tab yet, and they move the focus into the menu. The click that
/// closes the menu drops that focus, and the pane takes the keyboard back.
#[test]
fn a_menu_on_the_other_pane_of_a_split_leaves_it_the_keyboard() {
    let mut app = App::new(location());
    app.config_mut_for_test().settings.right_click = Some(linecon_config::RightClick::Menu);
    app.add_demo_tab("core-sw1", None, b"");
    app.split_demo_named("core-sw2", b"");
    app.set_all_live_for_test();
    let (panes, focused) = app.window_panes_for_test(0)[0].clone();
    let other = panes.into_iter().find(|id| *id != focused).unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    let rects = h.state().window_pane_rects_for_test(0);
    let at = rects
        .iter()
        .find(|(id, _)| *id == other)
        .unwrap()
        .1
        .center();
    h.hover_at(at);
    h.step();
    secondary_click_at(&mut h, at, egui::Modifiers::NONE);
    assert_eq!(h.state().focused_pane_for_test(), Some(other));
    typing_after_a_menu_reaches(&mut h, other, "right click");
    assert_eq!(h.state().pane_sent_for_test(focused), b"");
}

#[test]
fn a_session_that_opens_under_a_menu_has_the_keyboard_after_it() {
    for first in ["session", "menu"] {
        let mut h = harness(App::new(location()));
        h.run_steps(3);
        let open = |h: &mut Harness<'static, App>| {
            h.state_mut().add_demo_tab("core-sw1", None, b"");
            h.state_mut().set_all_live_for_test();
        };
        if first == "session" {
            open(&mut h);
            click_sidebar_add(&h);
            h.step();
        } else {
            click_sidebar_add(&h);
            h.run_steps(2);
            open(&mut h);
            h.step();
        }
        let pane = h.state().focused_pane_for_test().unwrap();
        typing_after_a_menu_reaches(&mut h, pane, &format!("{first} first"));
    }
}

/// A disconnected pane takes nothing, so a paste neither counts nor names it.
#[test]
fn a_disconnected_pane_is_not_counted_or_sent_a_paste() {
    let (mut h, focused, peer) = broadcasting_pair();
    let name = h.state().tab_title_for_test().unwrap();
    h.state().set_pane_closed_for_test(peer);
    h.state_mut().ask_paste_for_test("a\nb\nc");
    h.run_steps(3);
    h.get_by_label(&format!("Paste 3 lines into {name}?"));
    h.get_by_label("Paste").click();
    h.run_steps(2);
    assert_eq!(h.state().pane_sent_for_test(focused), b"a\rb\rc");
    assert_eq!(h.state().pane_sent_for_test(peer), b"");
}

#[test]
fn a_paste_from_a_disconnected_pane_says_it_goes_to_the_others() {
    let (mut h, focused, peer) = broadcasting_pair();
    let (down, up) = ("core-sw1", "core-sw2");
    h.state().set_pane_closed_for_test(focused);
    h.state_mut().ask_paste_for_test("a\nb\nc");
    h.run_steps(3);
    h.get_by_label(&format!(
        "{down} is disconnected. Paste 3 lines into 1 other pane?"
    ));
    h.get_by_label(up);
    h.get_by_label("Paste").click();
    h.run_steps(2);
    assert_eq!(h.state().pane_sent_for_test(focused), b"");
    assert_eq!(h.state().pane_sent_for_test(peer), b"a\rb\rc");
}

#[test]
fn a_paste_into_a_disconnected_pane_says_it_goes_nowhere() {
    let (mut h, focused, peer) = broadcasting_pair();
    let name = h.state().tab_title_for_test().unwrap();
    h.state().set_pane_closed_for_test(focused);
    h.state().set_pane_closed_for_test(peer);
    // One line, which a live pane would take without asking.
    h.event(egui::Event::Paste("reload".into()));
    h.run_steps(3);
    h.get_by_label(&format!("{name} is disconnected. This paste goes nowhere."));
    assert!(h.query_by_label("Paste").is_none(), "nothing to confirm");
    h.get_by_label("OK").click();
    h.run_steps(2);
    assert_eq!(h.state().pane_sent_for_test(focused), b"");
    assert_eq!(h.state().pane_sent_for_test(peer), b"");
}

/// The lines left of a paced paste are not shown as going to a pane that has dropped.
#[test]
fn a_paced_paste_stops_when_nothing_is_left_to_take_it() {
    let mut app = App::new(location());
    app.config_mut_for_test().settings.paste_delay_ms = Some(5000);
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    let id = app.window_panes_for_test(0)[0].1;
    app.ask_paste_for_test("a\nb\nc");
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Paste").click();
    h.step();
    assert!(h.state().paste_in_progress_for_test());
    h.state().set_pane_closed_for_test(id);
    assert!(h.state_mut().paste_due_now_for_test());
    h.step();
    assert!(!h.state().paste_in_progress_for_test());
    assert_eq!(h.state().pane_sent_for_test(id), b"a\r");
}

/// #770: a serial port that would not open is retried the same way, and its card says so.
#[test]
fn a_serial_port_that_would_not_open_offers_enter() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().quick_open("/dev/ttyUSB7");
    step_until(&mut h, "no card", |h| {
        h.query_by_label("Try again").is_some()
    });
    assert!(h.query_by_label("Press Enter to try again").is_some());
}

/// A disconnected pane takes nothing, so running a snippet in one says it went nowhere.
#[test]
fn a_snippet_run_in_a_disconnected_pane_says_it_was_not_sent() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.set_all_live_for_test();
    let focused = app.window_panes_for_test(0)[0].1;
    app.set_pane_closed_for_test(focused);
    let mut h = harness(app);
    h.run_steps(3);
    let run = crate::app::Command::RunSnippet("show version".into());
    h.state_mut()
        .run_command_for_test(&egui::Context::default(), run);
    h.run_steps(2);
    assert_eq!(
        h.state().info_for_test(),
        Some("core-sw1 is disconnected. The snippet was not sent to it.")
    );
    h.get_by_label("core-sw1 is disconnected. The snippet was not sent to it.");
}

/// A bell rung while the window is minimized is answered then, not when it is opened again.
#[test]
fn a_bell_rung_while_the_window_is_minimized_still_sounds() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().config.bell_sound = true;
    let pane = open_bell_device(&mut h);
    let viewport = h
        .input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default();
    viewport.minimized = Some(true);
    viewport.focused = Some(false);
    h.run_steps(2);
    // Minimized, eframe runs only the app's logic, so that is all that runs here.
    h.state_mut().device_sends_for_test(pane, b"\x07rung\r\n");
    let ctx = h.ctx.clone();
    h.state_mut().tick_while_hidden(&ctx);
    assert_eq!(h.state().bell_sounds_for_test(), 1);
}

/// Runs what eframe runs while the main window is minimized, which is the app's logic and no
/// ui. Returns what that asked of the main window.
fn tick_minimized(
    h: &mut Harness<'_, App>,
    events: Vec<egui::ViewportEvent>,
) -> Vec<egui::ViewportCommand> {
    let mut input = egui::RawInput::default();
    let info = input.viewports.entry(egui::ViewportId::ROOT).or_default();
    info.minimized = Some(true);
    info.focused = Some(false);
    info.events = events;
    input.focused = false;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let mut output = ctx.run_logic(&input, |ctx| app.tick_while_hidden(ctx));
    output
        .viewport_commands
        .remove(&egui::ViewportId::ROOT)
        .unwrap_or_default()
}

/// Close on the taskbar reaches a minimized window. It asks about connected sessions as the
/// window's own close button does, and the window opens again to show the question.
#[test]
fn closing_a_minimized_window_asks_about_connected_sessions() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab("core-sw1", None, b"ready\r\n");
    h.state_mut().set_all_live_for_test();
    h.run_steps(2);
    let asked = tick_minimized(&mut h, vec![egui::ViewportEvent::Close]);
    assert!(
        asked.contains(&egui::ViewportCommand::CancelClose),
        "{asked:?}"
    );
    assert!(h.state().close_ask_pending_for_test());
    assert!(
        asked.contains(&egui::ViewportCommand::Minimized(false)),
        "{asked:?}"
    );
}

#[test]
fn closing_a_minimized_window_asks_when_the_settings_could_not_be_saved() {
    let (app, _place) = app_that_cannot_save();
    let mut h = harness(app);
    h.run_steps(2);
    let asked = tick_minimized(&mut h, vec![egui::ViewportEvent::Close]);
    assert!(
        asked.contains(&egui::ViewportCommand::CancelClose),
        "{asked:?}"
    );
    assert!(h.state().unsaved_ask_pending_for_test());
    assert!(
        asked.contains(&egui::ViewportCommand::Minimized(false)),
        "{asked:?}"
    );
}

/// With nothing to lose there is no question, so the window stays down and the app closes.
#[test]
fn closing_a_minimized_window_with_nothing_connected_just_closes() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let asked = tick_minimized(&mut h, vec![egui::ViewportEvent::Close]);
    assert!(asked.is_empty(), "{asked:?}");
    assert!(!h.state().close_ask_pending_for_test());
}

/// The macOS menu bar still works while the window is minimized.
#[test]
fn quit_from_the_menu_bar_works_while_the_window_is_minimized() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    crate::native_menu::choose_for_test(crate::app::Command::Quit);
    let asked = tick_minimized(&mut h, Vec::new());
    assert!(h.state().quitting_for_test());
    assert_eq!(asked, [egui::ViewportCommand::Close]);
}

#[test]
fn quit_from_the_menu_bar_opens_a_minimized_window_to_ask() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab("core-sw1", None, b"ready\r\n");
    h.state_mut().set_all_live_for_test();
    h.run_steps(2);
    crate::native_menu::choose_for_test(crate::app::Command::Quit);
    let asked = tick_minimized(&mut h, Vec::new());
    assert!(!h.state().quitting_for_test());
    assert!(h.state().close_ask_pending_for_test());
    assert!(
        asked.contains(&egui::ViewportCommand::Minimized(false)),
        "{asked:?}"
    );
}

/// Every other command shows its result in the window, so the window opens and the command
/// runs once, in the first frame drawn.
#[test]
fn a_menu_bar_command_opens_a_minimized_window_and_runs_once() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    crate::native_menu::choose_for_test(crate::app::Command::About);
    let asked = tick_minimized(&mut h, Vec::new());
    assert!(
        asked.contains(&egui::ViewportCommand::Minimized(false)),
        "{asked:?}"
    );
    assert!(tick_minimized(&mut h, Vec::new()).is_empty());
    h.run_steps(3);
    h.get_by_label("Close").click();
    h.run_steps(3);
    assert!(h.query_by_label("Close").is_none());
}

/// A zoomed pane hides the rest of its split, so their bells mark the tab like any other
/// pane out of sight.
#[test]
fn a_bell_from_a_pane_behind_a_zoomed_one_marks_the_tab() {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    let zoomed = open_bell_device(&mut h);
    h.state_mut().split_demo(b"covered\r\n");
    h.run_steps(2);
    let pane = h.state().window_panes_for_test(0)[0].0[1];
    assert_ne!(pane, zoomed);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ZoomPane);
    h.run_steps(3);
    assert!(h.query_by_label("bell").is_none());
    ring(&mut h, pane);
    assert!(
        h.query_by_label("bell").is_some(),
        "no sign of the bell from the hidden pane"
    );
}

thread_local! {
    /// What the next frame of a window other than the main one is told was typed.
    static OTHER_WINDOW_EVENTS: std::cell::RefCell<Vec<egui::Event>> = Default::default();
}

/// Draws the other windows as viewports of their own, as the desktop app does. The harness
/// otherwise draws them inside the main one, where every window shares one keyboard focus.
fn draw_other_windows_apart(ctx: &egui::Context) {
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
        let events = OTHER_WINDOW_EVENTS.with(|e| std::mem::take(&mut *e.borrow_mut()));
        let mut input = egui::RawInput {
            viewport_id: viewport.ids.this,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            focused: true,
            events,
            ..Default::default()
        };
        input.viewports.insert(
            viewport.ids.this,
            egui::ViewportInfo {
                focused: Some(true),
                ..Default::default()
            },
        );
        let mut output = ctx.run_ui(input, |ui| (viewport.viewport_ui_cb)(ui));
        // Nothing here paints.
        output.textures_delta.clear();
    });
}

/// Enter typed in a torn-off window reaches its session while the main window still has a
/// terminal of its own.
#[test]
fn enter_in_a_torn_off_window_reaches_its_session() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"ready\r\n").unwrap();
        let mut buf = [0u8; 256];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            tx.send(buf[..n].to_vec()).unwrap();
        }
    });

    let mut app = App::new(location());
    app.add_demo_tab("alpha", None, b"AAAA");
    app.quick_open(&format!("raw://127.0.0.1:{port}"));
    let mut h = harness(app);
    wait_for_screen(&mut h, "ready", std::time::Duration::from_secs(20));
    draw_other_windows_apart(&h.ctx);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::MoveTabToNewWindow);
    h.run_steps(5);
    assert_eq!(h.state().front_window_for_test(), 1);
    // The user looks at the main window, where its terminal takes the keyboard, and goes back.
    h.state_mut().bring_to_front_for_test(0);
    h.run_steps(3);
    h.state_mut().bring_to_front_for_test(1);
    h.run_steps(3);

    let key = |key| egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    OTHER_WINDOW_EVENTS.with(|e| *e.borrow_mut() = vec![egui::Event::Text("ls".into())]);
    h.run_steps(3);
    for typed in [egui::Key::Tab, egui::Key::Enter] {
        OTHER_WINDOW_EVENTS.with(|e| *e.borrow_mut() = vec![key(typed)]);
        h.run_steps(3);
    }
    let mut seen = Vec::new();
    while !seen.ends_with(b"\r") {
        seen.extend(
            rx.recv_timeout(std::time::Duration::from_secs(20))
                .unwrap_or_else(|_| panic!("Enter never arrived, the peer got {seen:?}")),
        );
    }
    assert_eq!(seen, b"ls\t\r");
}

/// A card's name, what puts it up, and its answers.
type AnswerCard = (&'static str, fn(&mut App), Vec<&'static str>);

/// Every question and failure card with answers to choose between.
fn answer_cards() -> Vec<AnswerCard> {
    let host = vec!["Trust and remember", "Connect once", "Cancel"];
    vec![
        (
            "new host key",
            |app| app.demo_pending(Pending::HostKey(host_key_prompt(Vec::new(), false))),
            host.clone(),
        ),
        (
            "changed host key",
            |app| app.demo_pending(Pending::HostKey(host_key_prompt(Vec::new(), true))),
            host,
        ),
        (
            "changed certificate",
            |app| {
                app.demo_pending(Pending::Cert(cert_decision(
                    linecon_engine::tls::Reason::Changed,
                    Some("ef"),
                )))
            },
            vec!["Trust and remember", "Cancel"],
        ),
        (
            "older algorithms",
            |app| app.demo_failure(failure()),
            vec!["Allow for this session and retry", "Close"],
        ),
    ]
}

/// The questions a key press can answer. Each is put on the focused pane.
fn answerable_questions() -> Vec<(&'static str, Pending)> {
    let field = |text: &str| PromptField {
        text: text.into(),
        echo: false,
        hover: None,
    };
    let prompt = |fields| {
        Pending::Prompt(Prompt {
            name: None,
            instruction: None,
            from_server: false,
            error: None,
            fields,
        })
    };
    vec![
        (
            "new host key",
            Pending::HostKey(host_key_prompt(Vec::new(), false)),
        ),
        (
            "changed host key",
            Pending::HostKey(host_key_prompt(Vec::new(), true)),
        ),
        (
            "new certificate",
            Pending::Cert(cert_decision(linecon_engine::tls::Reason::Unknown, None)),
        ),
        ("password", prompt(vec![field("admin@sw1's password: ")])),
        (
            "keyboard-interactive",
            prompt(vec![field("Passcode: "), field("Token: ")]),
        ),
    ]
}

/// In the smallest window the app allows, the card's text scrolls and every answer stays on
/// screen, with Details open too. A long session name wraps the heading onto more lines.
#[test]
fn card_answers_stay_on_screen_in_the_smallest_window() {
    let mut off = Vec::new();
    let long = "distribution-switch-building-42-floor-3-closet-b";
    for (name, ask, answers) in answer_cards() {
        for (tab, details) in [
            ("core-sw1", false),
            ("core-sw1", true),
            (long, false),
            (long, true),
        ] {
            let mut s = sample();
            s.app.add_demo_tab(tab, Some(s.core_sw), b"");
            ask(&mut s.app);
            let size = egui::vec2(420.0, 260.0);
            let mut h = Harness::builder()
                .with_size(size)
                .with_pixels_per_point(2.0)
                .with_max_steps(8)
                .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
            h.run_steps(6);
            if details {
                let Some(header) = h.query_by_label("Details") else {
                    continue;
                };
                header.click_accesskit();
                h.run_steps(20);
            }
            screenshot(
                &mut h,
                &format!("small-{}-{details}-{}", name.replace(' ', "-"), tab.len()),
            );
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            for answer in &answers {
                let rect = h.get_by_label(answer).rect();
                if !window.contains_rect(rect) {
                    off.push(format!(
                        "{name}, {tab}, details {details}: {answer} ends at y {}",
                        rect.max.y
                    ));
                }
            }
        }
    }
    assert!(off.is_empty(), "off screen:\n{}", off.join("\n"));
}

/// Tab from a card's last answer goes back to its first, not out of the card.
#[test]
fn tab_stays_among_a_cards_answers() {
    for (name, ask, answers) in answer_cards() {
        let mut s = sample();
        s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
        ask(&mut s.app);
        let mut h = harness(s.app);
        h.run_steps(3);
        let last = *answers.last().unwrap();
        off_tab_row(&h, egui_kittest::kittest::By::new().label(last)).focus();
        h.run_steps(2);
        assert!(has_keyboard(&h, last), "{name}");
        for answer in answers.iter().chain([&answers[0]]) {
            h.key_press(egui::Key::Tab);
            h.run_steps(2);
            assert!(has_keyboard(&h, answer), "{name}: Tab to {answer}");
        }
        // Round to the last answer again, and one back from it.
        for _ in 1..answers.len() {
            h.key_press(egui::Key::Tab);
            h.run_steps(2);
        }
        assert!(has_keyboard(&h, last), "{name}: round to {last}");
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
        h.run_steps(2);
        let before = answers[answers.len() - 2];
        assert!(has_keyboard(&h, before), "{name}: Shift+Tab to {before}");
    }
}

/// A key still down sends more presses. Two seconds of them, past any settling time.
fn keep_holding(h: &mut Harness<'static, App>, key: egui::Key) {
    for _ in 0..8 {
        h.key_down(key);
        h.run_steps(1);
    }
}

fn assert_unanswered(h: &Harness<'static, App>, context: &str) {
    assert!(
        !h.state().focused_pending_is_none(),
        "{context}: the question was answered"
    );
    assert_eq!(h.state().focused_verdicts_for_test(), [], "{context}");
}

#[test]
fn a_key_held_through_a_reconnect_answers_no_question() {
    for key in [egui::Key::Enter, egui::Key::Space] {
        for (what, question) in answerable_questions() {
            // The held key reconnects for real, so it dials something that stays quiet: a
            // connection that fails takes the question down with it.
            let mut app = App::new(location());
            let mut quiet = target("127.0.0.1");
            quiet.port = Some(silent_device());
            let id = app.config.add_session(None, "edge-fw", quiet).unwrap();
            app.open_saved_for_test(id);
            app.demo_closed_reason("Connection timed out");
            let mut h = harness(app);
            h.run_steps(3);
            h.key_down(key);
            h.run_steps(1);
            h.state_mut().demo_pending(question);
            keep_holding(&mut h, key);
            assert_unanswered(&h, &format!("{what}, {key:?}"));
        }
    }
}

/// The same from each place where Enter opens a session.
#[test]
fn the_enter_that_opens_a_session_answers_no_question() {
    let held = |mut h: Harness<'static, App>, from: &str, question: Pending| {
        h.key_down(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().tab_count_for_test(), 1, "{from}: nothing opened");
        h.state_mut().demo_pending(question);
        keep_holding(&mut h, egui::Key::Enter);
        assert_unanswered(&h, from);
    };
    for (what, question) in answerable_questions() {
        // The connection finder.
        let mut s = sample();
        s.app
            .config
            .add_session(None, "edge-fw", target("127.0.0.1"))
            .unwrap();
        s.app.open_connection_finder_with("edge-fw");
        let mut h = harness(s.app);
        h.run_steps(3);
        held(h, &format!("finder, {what}"), question.clone());

        // Quick connect.
        let mut h = harness(App::new(location()));
        h.run_steps(3);
        h.get_by_role(egui::accesskit::Role::TextInput).focus();
        h.run_steps(2);
        h.get_by_role(egui::accesskit::Role::TextInput)
            .type_text(&format!("raw://127.0.0.1:{}", silent_device()));
        h.run_steps(1);
        held(h, &format!("quick connect, {what}"), question.clone());

        // The session manager.
        let mut h = harness(sample().app);
        h.run_steps(2);
        h.key_press_modifiers(app_shortcut(), egui::Key::O);
        h.run_steps(3);
        h.event(egui::Event::Text("core-sw".into()));
        h.run_steps(3);
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(3);
        held(h, &format!("session manager, {what}"), question.clone());

        // The sidebar.
        let (app, _, name) = open_focus_app();
        let mut h = harness(app);
        h.run();
        h.get_by_label(name).click();
        h.run();
        held(h, &format!("sidebar, {what}"), question);
    }
}

/// Someone typing at the terminal as a question appears did not mean it for the question.
/// Once the card has been up a moment, a new press answers as before.
#[test]
fn a_question_takes_keys_only_once_it_has_been_up_a_moment() {
    for (what, question) in answerable_questions() {
        let mut s = sample();
        s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
        let mut h = harness(s.app);
        h.run_steps(3);
        h.state_mut().demo_pending(question);
        h.run_steps(1);
        h.key_press(egui::Key::Enter);
        h.run_steps(1);
        assert_unanswered(&h, what);

        h.run_steps(3);
        assert_unanswered(&h, what);
        if what.ends_with("host key") || what == "new certificate" {
            h.key_press(egui::Key::Enter);
            h.run_steps(2);
            assert!(h.state().focused_pending_is_none(), "{what}: not answered");
            let expected = match what {
                "new host key" => vec![HostKeyVerdict::AcceptAndStore],
                "changed host key" => vec![HostKeyVerdict::Reject],
                _ => Vec::new(),
            };
            assert_eq!(h.state().focused_verdicts_for_test(), expected, "{what}");
        }
    }
}

/// The weak-algorithm card has no default button, so a held key finds nothing to press.
#[test]
fn a_held_key_does_not_allow_older_algorithms() {
    for key in [egui::Key::Enter, egui::Key::Space] {
        let mut s = sample();
        s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
        s.app.demo_closed_reason("Connection timed out");
        let mut h = harness(s.app);
        h.run_steps(3);
        h.key_down(key);
        h.run_steps(1);
        h.state_mut().demo_failure(NegotiationFailure {
            reason: "Couldn't agree on a key exchange algorithm".into(),
            offer: None,
            allowed_kex: Vec::new(),
            allowed_ciphers: Vec::new(),
            allowed_macs: Vec::new(),
            allowed_host_keys: Vec::new(),
        });
        keep_holding(&mut h, key);
        assert!(
            h.query_by_label("Allow for this session and retry")
                .is_some(),
            "{key:?}"
        );
    }
}

/// The file panel asks the same questions, and follows the same rule. Its card takes the
/// keyboard only when nothing else has it, as after a click on an empty part of the panel.
#[test]
fn a_held_key_does_not_answer_the_file_browsers_host_key_question() {
    use crate::sftp_pane::{Question, SftpPane};
    for key in [egui::Key::Enter, egui::Key::Space] {
        let mut h = files_harness();
        h.key_down(key);
        h.run_steps(1);
        let pane = SftpPane::demo("/home/netops", Vec::new());
        let state = pane.state.clone();
        state.lock().unwrap().question =
            Some(Question::HostKey(host_key_prompt(Vec::new(), false)));
        h.state_mut().demo_files(pane);
        let focused = h.ctx.memory(|m| m.focused());
        if let Some(focused) = focused {
            h.ctx.memory_mut(|m| m.surrender_focus(focused));
        }
        keep_holding(&mut h, key);
        assert!(state.lock().unwrap().question.is_some(), "{key:?}");
        assert!(has_keyboard(&h, "Trust and remember"), "{key:?}");

        // Let go and press again, and it answers as before.
        h.key_up(key);
        h.run_steps(1);
        h.key_press(key);
        h.run_steps(2);
        assert!(state.lock().unwrap().question.is_none(), "{key:?}");
    }
}

/// Holding the keys back from a question takes nothing from the terminal beside it.
#[test]
fn a_new_question_takes_no_enter_from_the_terminal_beside_it() {
    let mut s = sample();
    s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
    let asking = s.app.focused_pane_for_test().unwrap();
    s.app.split_demo(b"");
    let mut h = harness(s.app);
    h.run_steps(3);
    // The right half, which is drawn after the pane that asks.
    let pos = egui::pos2(1000.0, 400.0);
    h.hover_at(pos);
    h.drag_at(pos);
    h.drop_at(pos);
    h.run_steps(3);
    let typing = h.state().focused_pane_for_test().unwrap();
    assert_ne!(asking, typing);
    h.state_mut()
        .demo_pending_on(asking, Pending::HostKey(host_key_prompt(Vec::new(), false)));
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().focused_sent_for_test(), b"\r");
    assert!(!h.state().pane_pending_is_none_for_test(asking));
}

/// What runs past the settings dialog's right edge, a line each.
fn past_the_settings_edge(h: &Harness<'static, App>, title: &str) -> Vec<String> {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{By, NodeT};
    let right = h.get_by_label("Done").rect().right();
    h.get(By::new().role(Role::Dialog).label(title))
        .query_all(By::new().predicate(|_| true))
        .filter(|n| {
            let node = n.accesskit_node();
            !matches!(node.role(), Role::TextRun | Role::Unknown)
                && node.bounding_box().is_some()
                && !matches!(node.role(), Role::GenericContainer)
        })
        .filter_map(|n| {
            let rect = n.rect();
            let node = n.accesskit_node();
            let name = node.label().or_else(|| node.value()).unwrap_or_default();
            (rect.right() > right + 1.0)
                .then(|| format!("{:?} {name:?} ends at x {}", node.role(), rect.right()))
        })
        .collect()
}

/// In the smallest window the app allows, no setting or login field runs off the side of the
/// settings dialog, where it could not be read or clicked.
#[test]
fn settings_fit_across_the_smallest_window() {
    let mut off = Vec::new();
    // Global settings, an SSH session, and a serial one for its device field.
    for (target, title) in ["global", "core-sw1", "Bench console"].into_iter().zip([
        "Global settings",
        "core-sw1 settings",
        "Bench console settings",
    ]) {
        let root = target == "global";
        let mut s = sample();
        match target {
            "global" => s.app.inspect_root_for_test(),
            "core-sw1" => s.app.inspect(s.core_sw),
            _ => s.app.inspect(s.bench),
        }
        let mut h = Harness::builder()
            .with_size(egui::vec2(420.0, 260.0))
            .with_pixels_per_point(2.0)
            .with_max_steps(8)
            .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
        h.run_steps(6);
        // Every list item: `section_names` leaves out the ones scrolled out of sight.
        let sections: Vec<String> = {
            use egui::accesskit::Role;
            use egui_kittest::kittest::{By, NodeT};
            h.get(By::new().role(Role::Dialog).label(title))
                .query_all(By::new().role(Role::ListItem))
                .filter_map(|n| n.accesskit_node().label())
                .collect()
        };
        let expected = if root { 7 } else { 4 };
        assert_eq!(sections.len(), expected, "{sections:?}");
        for section in sections {
            h.get(
                egui_kittest::kittest::By::new()
                    .label(&section)
                    .role(egui::accesskit::Role::ListItem),
            )
            .click_accesskit();
            h.run_steps(6);
            screenshot(&mut h, &format!("fit-{target}-{section}"));
            for line in past_the_settings_edge(&h, title) {
                off.push(format!("{title}, {section}: {line}"));
            }
            if section == "Connection" && target != "Bench console" {
                h.get_by_label("Add login").click_accesskit();
                h.run_steps(6);
                screenshot(&mut h, &format!("fit-{target}-new-login"));
                for line in past_the_settings_edge(&h, title) {
                    off.push(format!("{title}, new login: {line}"));
                }
            }
        }
    }
    assert!(off.is_empty(), "off the side:\n{}", off.join("\n"));
}

fn tab_press(h: &mut Harness<'static, App>, modifiers: egui::Modifiers, key: egui::Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(4);
}

/// What a screen reader calls the widget with the keyboard.
fn keyboard_name(h: &Harness<'static, App>) -> String {
    use egui_kittest::kittest::NodeT;
    h.query_all(egui_kittest::kittest::By::new().predicate(|n| n.is_focused()))
        .next()
        .and_then(|n| n.accesskit_node().label())
        .unwrap_or_default()
}

/// The widget with the keyboard, and whether all of it can be seen.
fn focus_in_view(h: &Harness<'static, App>) -> Option<(egui::Rect, bool)> {
    let id = h.ctx.memory(|m| m.focused())?;
    let response = h.ctx.read_response(id)?;
    let seen = response.interact_rect.height() >= response.rect.height() - 1.0
        && h.ctx
            .content_rect()
            .contains_rect(response.rect.shrink(1.0));
    Some((response.rect, seen))
}

/// Goes through the settings by keyboard and says which stops were left out of sight.
fn stops_out_of_sight(h: &mut Harness<'static, App>, modifiers: egui::Modifiers) -> Vec<String> {
    let mut hidden = Vec::new();
    for _ in 0..60 {
        tab_press(h, modifiers, egui::Key::Tab);
        if let Some((rect, false)) = focus_in_view(h) {
            hidden.push(format!("{} at {rect:?}", keyboard_name(h)));
        }
    }
    hidden
}

/// Tab and Shift+Tab scroll the settings to what they land on, at the usual size and at 200%.
#[test]
fn the_settings_scroll_to_where_the_keyboard_goes() {
    for size in [egui::vec2(1180.0, 720.0), egui::vec2(590.0, 360.0)] {
        for modifiers in [egui::Modifiers::NONE, egui::Modifiers::SHIFT] {
            let app = sample().app;
            let core_sw = session_named(&app, "core-sw1").unwrap();
            let mut h = open_sheet_on(Some(core_sw));
            h.set_size(size);
            h.run_steps(3);
            let hidden = stops_out_of_sight(&mut h, modifiers);
            assert!(hidden.is_empty(), "{size:?} {modifiers:?}: {hidden:#?}");
        }
    }
}

/// The same for the new session form, which scrolls in a short window.
#[test]
fn the_new_session_form_scrolls_to_where_the_keyboard_goes() {
    for modifiers in [egui::Modifiers::NONE, egui::Modifiers::SHIFT] {
        let mut h = harness(sample().app);
        h.set_size(egui::vec2(590.0, 360.0));
        h.run_steps(3);
        open_new_session(&mut h);
        h.get_by_label("New session");
        let hidden = stops_out_of_sight(&mut h, modifiers);
        assert!(hidden.is_empty(), "{modifiers:?}: {hidden:#?}");
    }
}

/// Only a move of the keyboard scrolls: the wheel can leave the focused control behind, and
/// a click on a control half out of sight leaves it where it is.
#[test]
fn the_settings_stay_put_for_the_wheel_and_the_mouse() {
    let app = sample().app;
    let core_sw = session_named(&app, "core-sw1").unwrap();
    let mut h = open_sheet_on(Some(core_sw));
    h.set_size(egui::vec2(590.0, 360.0));
    h.run_steps(3);
    let host = |h: &Harness<'static, App>| h.get_by_label("Host").rect();
    let top = host(&h).top();
    tab_press(&mut h, egui::Modifiers::NONE, egui::Key::Tab);
    tab_press(&mut h, egui::Modifiers::SHIFT, egui::Key::Tab);
    h.hover_at(egui::pos2(350.0, 180.0));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -200.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(20);
    assert!(host(&h).top() < top - 100.0, "the wheel was undone");
}

/// A click gives a control the keyboard too, and must not move it from under the pointer.
#[test]
fn a_click_on_a_control_half_out_of_sight_does_not_move_it() {
    let app = sample().app;
    let core_sw = session_named(&app, "core-sw1").unwrap();
    let mut h = open_sheet_on(Some(core_sw));
    h.set_size(egui::vec2(590.0, 360.0));
    h.run_steps(3);
    let host = |h: &Harness<'static, App>| h.get_by_label("Host").rect();
    // Wheel the field until its middle is on the bottom edge of the settings.
    let edge = h.get_by_label("Done").rect().top() - 16.0;
    h.hover_at(egui::pos2(350.0, 180.0));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, edge - host(&h).center().y),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(30);
    let before = host(&h);
    let at = egui::pos2(before.center().x, before.top() + 3.0);
    h.hover_at(at);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(3);
    }
    h.run_steps(20);
    let id = h
        .ctx
        .memory(|m| m.focused())
        .expect("the field was clicked");
    let held = h.ctx.read_response(id).unwrap();
    assert!(held.interact_rect != held.rect, "the field was not cut off");
    assert_eq!(host(&h), before);
}

/// Key types are named as `ssh-keygen -l` names them, not by PuTTY's names, and ECDSA keeps
/// its size, so two curves do not read as one type.
#[test]
fn a_different_key_type_is_named_as_ssh_keygen_names_it() {
    for (known, offered, warning, label) in [
        (
            vec!["rsa2".to_string(), "dss".to_string()],
            "ssh-ed25519",
            "trusted its RSA, DSA key before, and it is now offering ED25519.",
            "ED25519",
        ),
        (
            vec!["ecdsa-sha2-nistp256".to_string()],
            "ecdsa-sha2-nistp384",
            "trusted its ECDSA 256 key before, and it is now offering ECDSA 384.",
            "ECDSA 384",
        ),
        (
            vec!["ssh-ed25519".to_string()],
            "ecdsa-sha2-nistp521",
            "trusted its ED25519 key before, and it is now offering ECDSA 521.",
            "ECDSA 521",
        ),
    ] {
        let mut s = sample();
        s.app.add_demo_tab("core-sw1", Some(s.core_sw), b"");
        let mut prompt = host_key_prompt(known, false);
        prompt.key_type = offered.into();
        s.app.demo_pending(Pending::HostKey(prompt));
        let mut h = harness(s.app);
        h.run_steps(3);
        h.get_by_label_contains(warning);
        h.get_by_label(label);
    }
}

/// The remembered keys in Settings go by the same names as the host key question, and the
/// search finds a key by that name or by SSH's.
#[test]
fn remembered_host_keys_are_named_and_searched_by_type() {
    let app = App::new(location());
    remember_keys(
        &app,
        &format!(
            "sw-rsa 22 rsa2 0x10001,0xabc\nsw-ed 22 ssh-ed25519 {ED25519_KEY}\n\
             sw-ec 22 ecdsa-sha2-nistp384 nistp384,0x1,0x2\n"
        ),
    );
    let mut app = app;
    app.inspect_root_for_test();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("SSH").click();
    h.run_steps(3);
    wait_for_label(&mut h, "RSA SHA256:");
    h.get_by_label_contains("RSA SHA256:");
    h.get_by_label_contains("ED25519 SHA256:");
    h.get_by_label_contains("ECDSA 384 ");
    assert!(h.query_by_label_contains("ssh-ed25519 SHA256:").is_none());

    h.get_by_label("Search host keys").focus();
    h.run_steps(1);
    for (needle, host) in [
        ("ssh-rsa", "sw-rsa:22"),
        ("RSA", "sw-rsa:22"),
        ("ssh-ed25519", "sw-ed:22"),
        ("ed25519", "sw-ed:22"),
        ("ecdsa 384", "sw-ec:22"),
        ("nistp384", "sw-ec:22"),
    ] {
        h.state_mut().host_key_search_for_test(needle);
        h.run_steps(3);
        h.get_by_label(host);
        assert_eq!(h.get_all_by_label("Forget").count(), 1, "{needle}");
    }
}

/// Enter held in a snippet's command keeps adding lines: the sheet asks nothing, so a
/// repeated key is only typing there.
#[test]
fn a_held_enter_keeps_adding_lines_to_a_snippet() {
    let mut h = snippets_harness(&["a"]);
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .focus();
    h.run_steps(3);
    let lines = |h: &Harness<'static, App>| h.state().config.snippets[0].text.matches('\n').count();
    assert_eq!(lines(&h), 0);
    let held = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    // Pressed once, then three repeats from the key staying down.
    for _ in 0..4 {
        h.event(held.clone());
        h.run_steps(2);
    }
    assert_eq!(lines(&h), 4);
}

/// Enter held since before the settings opened presses nothing in them.
#[test]
fn a_held_enter_does_nothing_in_a_sheet_that_just_opened() {
    let app = sample().app;
    let session = session_named(&app, "core-sw1").unwrap();
    let held = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let mut h = harness(app);
    h.run_steps(3);
    h.event(held.clone());
    h.run_steps(2);
    h.state_mut().inspect(session);
    h.run_steps(4);
    for _ in 0..3 {
        h.event(held.clone());
        h.run_steps(2);
    }
    assert!(
        h.state().sheet_open_for_test(),
        "a held key closed the sheet"
    );
    assert_eq!(h.state().pane_count(), 0, "a held key connected");
}

/// From the answer a question opens on, Tab goes through every part of it in reading order
/// and comes back round, and Shift+Tab goes the other way.
fn goes_round(h: &mut Harness<'static, App>, opens_on: &str, order: &[&str]) {
    h.run_steps(4);
    assert_eq!(focused_name(h), opens_on, "opens on");
    let at = order.iter().position(|n| *n == opens_on).unwrap();
    let round = |step: usize| order[(at + step) % order.len()];
    let steps = 2 * order.len();
    let forward: Vec<&str> = (1..=steps).map(round).collect();
    assert_eq!(tab_through(h, false, steps), forward, "Tab");
    let back: Vec<&str> = (1..=steps).map(|n| round(steps - n)).collect();
    assert_eq!(tab_through(h, true, steps), back, "Shift+Tab");
}

/// The two buttons of a question, left to right: the order differs on Windows.
fn answer_and_cancel(answer: &'static str, cancel: &'static str) -> [&'static str; 2] {
    if cfg!(windows) {
        [answer, cancel]
    } else {
        [cancel, answer]
    }
}

fn close_question() -> Harness<'static, App> {
    let mut h = harness(connected_pair());
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ClosePane);
    h.run_steps(3);
    assert!(h.state().close_ask_pending_for_test());
    h
}

#[test]
fn tab_goes_round_the_close_question_and_enter_does_what_has_the_keyboard() {
    let [left, right] = answer_and_cancel("Close", "Cancel");
    // The buttons are laid out from the right edge, and Tab takes them in that order.
    let order = ["Don't ask again", right, left];
    let mut h = close_question();
    goes_round(&mut h, "Cancel", &order);

    // On the box, Enter ticks it and the question stays.
    while focused_name(&h) != "Don't ask again" {
        press_with(&mut h, egui::Modifiers::NONE, egui::Key::Tab);
    }
    press_with(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert!(h.state().close_ask_pending_for_test());
    while focused_name(&h) != "Close" {
        press_with(&mut h, egui::Modifiers::NONE, egui::Key::Tab);
    }
    press_with(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert!(!h.state().close_ask_pending_for_test());
    assert!(h.state().config.skip_close_confirm);
}

#[test]
fn tab_goes_round_the_delete_question() {
    let mut s = sample();
    let count = s.app.config.nodes.len();
    s.app.ask_delete_first_folder();
    let mut h = harness(s.app);
    goes_round(&mut h, "Keep", &answer_and_cancel("Delete", "Keep"));
    press_with(&mut h, egui::Modifiers::NONE, egui::Key::Tab);
    assert_eq!(focused_name(&h), "Delete");
    press_with(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert_eq!(h.state().config.nodes.len(), count - 1);
}

#[test]
fn tab_goes_round_the_connect_all_question() {
    let mut s = sample();
    let big = s.app.config.add_folder(None, "Big").unwrap();
    for n in 0..11 {
        s.app
            .config
            .add_session(Some(big), &format!("big-{n}"), target("10.99.0.1"))
            .unwrap();
    }
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Big").click_secondary();
    h.run_steps(2);
    h.get_by_label("Connect all").click();
    h.run_steps(3);
    goes_round(&mut h, "Cancel", &answer_and_cancel("Open", "Cancel"));
}

#[test]
fn tab_goes_round_the_forget_host_key_question() {
    let mut s = sample();
    remember_keys(&s.app, &format!("10.20.0.2 22 ssh-ed25519 {ED25519_KEY}\n"));
    s.app.inspect(s.core_sw);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_label("SSH").next().unwrap().click();
    h.run_steps(3);
    wait_for_label(&mut h, "Forget host key");
    h.get_by_label("Forget host key").scroll_to_me();
    h.run();
    h.get_by_label("Forget host key").click();
    h.run_steps(3);
    goes_round(&mut h, "Cancel", &["Forget key", "Cancel"]);
}

#[test]
fn tab_goes_round_the_delete_login_question() {
    let (app, _) = app_with_used_login();
    let mut h = harness(app);
    h.run_steps(3);
    choose_section(&mut h, "Logins");
    h.get_by_label_contains("ops \u{b7} ").click();
    h.run_steps(3);
    h.get_by_label("Delete login").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Delete login").click();
    h.run_steps(3);
    goes_round(&mut h, "Cancel", &["Delete", "Cancel"]);
}

#[test]
fn tab_goes_round_the_unsaved_password_question() {
    let mut h = typed_password_form();
    h.get_by_label("Done").click();
    h.run_steps(3);
    goes_round(&mut h, "Save", &["Save", "Don't save", "Cancel"]);
}

#[test]
fn tab_goes_round_the_import_again_question() {
    let file = import_twice_file("tab", "Host sw7\n  HostName 10.7.7.7\n");
    let mut app = App::new(location());
    app.import_for_test(&file);
    app.import_for_test(&file);
    let mut h = harness(app);
    goes_round(
        &mut h,
        "Skip existing",
        &["Skip existing", "Import as copies", "Cancel"],
    );
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

#[test]
fn tab_goes_round_the_unsaved_settings_question() {
    let (app, _place) = app_that_cannot_save();
    let mut h = harness(app);
    h.run_steps(2);
    ask_to_close_window(&mut h);
    assert!(h.state().unsaved_ask_pending_for_test());
    h.run_steps(4);
    // The field is read out by what is in it, which depends on where the test runs.
    assert_eq!(focused_name(&h), "Try again");
    press_with(&mut h, egui::Modifiers::SHIFT, egui::Key::Tab);
    let path = focused_name(&h);
    assert!(path.ends_with(".toml"), "{path}");
    press_with(&mut h, egui::Modifiers::NONE, egui::Key::Tab);
    goes_round(
        &mut h,
        "Try again",
        &[&path, "Try again", "Save a copy", "Quit anyway", "Cancel"],
    );
}

/// Enter held down since before the question opened repeats, and the repeats are not an
/// answer. A fresh press is.
#[test]
fn a_held_enter_does_not_answer_a_question() {
    let held = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    // Skipping is the default here, and it imports: a session that is not in the app yet.
    let file = import_twice_file("held", "Host sw7\n  HostName 10.7.7.7\n");
    let mut app = App::new(location());
    app.import_for_test(&file);
    std::fs::write(
        &file,
        "Host sw7\n  HostName 10.7.7.7\nHost sw9\n  HostName 10.7.7.9\n",
    )
    .unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    h.event(held.clone());
    h.run_steps(2);
    h.state_mut().import_for_test(&file);
    h.run_steps(4);
    assert_eq!(focused_name(&h), "Skip existing");
    // Still down, so this one is a repeat.
    h.event(held);
    h.run_steps(3);
    assert_eq!(import_folders(h.state()).len(), 1, "a held key answered");
    h.key_up(egui::Key::Enter);
    h.run_steps(2);
    press_with(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert_eq!(import_folders(h.state()).len(), 2);
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

#[test]
fn the_unsaved_question_keeps_keys_from_the_session_behind_it() {
    let (mut app, _place) = app_that_cannot_save();
    app.add_demo_tab("lab-sw9", None, b"switch# ");
    let mut h = harness(app);
    h.run_steps(3);
    ask_to_close_window(&mut h);
    // The open session is asked about first.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Quit")
        .click();
    h.run_steps(3);
    assert!(h.state().unsaved_ask_pending_for_test());
    let before = h.state().focused_sent_for_test().len();

    // Tab to a button, then click on the question's own text: none of its buttons holds
    // the keyboard after that.
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    h.get_by_label_contains("could not be saved").click();
    h.event(egui::Event::Text("x".into()));
    h.run_steps(1);
    h.event(egui::Event::Text("reload".into()));
    h.run_steps(3);
    h.event(egui::Event::Paste("write erase".into()));
    h.run_steps(3);
    let sent = h.state().focused_sent_for_test()[before..].to_vec();
    assert_eq!(String::from_utf8_lossy(&sent), "");

    // Nor do the program's own shortcuts act under it.
    h.key_press_modifiers(app_shortcut(), egui::Key::K);
    h.run_steps(3);
    assert!(!h.state().palette_open_for_test());
    assert!(h.state().unsaved_ask_pending_for_test());
}

/// The search bar's widgets, left to right.
const SEARCH_BAR: [&str; 6] = [
    "Search scrollback",
    "Aa",
    ".*",
    "Previous match (Shift+Enter)",
    "Next match (Enter)",
    "Close search (Esc)",
];

fn open_search() -> Harness<'static, App> {
    let mut h = harness(App::new(location()));
    h.run_steps(3);
    h.state_mut().add_demo_tab("s", None, b"up\r\nup\r\n");
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::Search);
    h.run_steps(3);
    h
}

fn search_bar_key(h: &mut Harness<'static, App>, modifiers: egui::Modifiers, key: egui::Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(4);
}

fn search_bar_focus(h: &Harness<'static, App>) -> String {
    use egui_kittest::kittest::NodeT;
    h.query_all(egui_kittest::kittest::By::new().predicate(|n| n.is_focused()))
        .next()
        .and_then(|n| n.accesskit_node().label())
        .unwrap_or_default()
}

#[test]
fn tab_walks_the_search_bar_from_left_to_right() {
    let mut h = open_search();
    assert_eq!(search_bar_focus(&h), SEARCH_BAR[0]);
    for name in &SEARCH_BAR[1..] {
        search_bar_key(&mut h, egui::Modifiers::NONE, egui::Key::Tab);
        assert_eq!(search_bar_focus(&h), *name);
    }
    for name in SEARCH_BAR[..5].iter().rev() {
        search_bar_key(&mut h, egui::Modifiers::SHIFT, egui::Key::Tab);
        assert_eq!(search_bar_focus(&h), *name);
    }
}

#[test]
fn the_search_bar_lies_in_one_row_in_the_order_it_is_walked() {
    let mut h = open_search();
    for found in [true, false] {
        if !found {
            h.state_mut().search_for_test("zzz");
            h.run_steps(3);
            h.get_by_label("No matches");
        }
        for pair in SEARCH_BAR.windows(2) {
            let (left, right) = (
                h.get_by_label(pair[0]).rect(),
                h.get_by_label(pair[1]).rect(),
            );
            assert!(left.right() <= right.left(), "{pair:?}: {left:?} {right:?}");
            assert!((left.center().y - right.center().y).abs() < 1.0, "{pair:?}");
        }
    }
}

#[test]
fn escape_on_any_part_of_the_search_bar_closes_it() {
    for name in SEARCH_BAR {
        let mut h = open_search();
        // Forwards, and failing that backwards, so this holds whatever the Tab order is.
        for modifiers in [egui::Modifiers::NONE, egui::Modifiers::SHIFT] {
            for _ in 0..SEARCH_BAR.len() {
                if search_bar_focus(&h) == name {
                    break;
                }
                search_bar_key(&mut h, modifiers, egui::Key::Tab);
            }
            if search_bar_focus(&h) == name {
                break;
            }
            h = open_search();
        }
        assert_eq!(search_bar_focus(&h), name);
        search_bar_key(&mut h, egui::Modifiers::NONE, egui::Key::Escape);
        assert!(!h.state().search_open_for_test(), "Esc on {name}");
        assert!(h.state().focused_sent_for_test().is_empty(), "{name}");
        h.key_press(egui::Key::A);
        h.event(egui::Event::Text("a".into()));
        h.run_steps(3);
        assert_eq!(h.state().focused_sent_for_test(), b"a", "after {name}");
    }
}

#[test]
fn every_tab_stop_in_the_sidebar_is_a_control_with_a_name() {
    use egui_kittest::kittest::NodeT;
    for (what, app) in [
        ("with sessions", sample().app),
        ("with none", App::new(location())),
    ] {
        let mut h = harness(app);
        h.run_steps(3);
        let mut reached_the_end = false;
        // Forwards from the menu bar to the handle on the sidebar's edge.
        for _ in 0..40 {
            h.key_press(egui::Key::Tab);
            h.run_steps(4);
            let name = h
                .query_all(egui_kittest::kittest::By::new().predicate(|n| n.is_focused()))
                .next()
                .and_then(|n| n.accesskit_node().label())
                .unwrap_or_default();
            assert!(!name.is_empty(), "{what}: Tab stopped on nothing");
            if name == "Resize panel" {
                reached_the_end = true;
                break;
            }
        }
        assert!(reached_the_end, "{what}: Tab did not get past the sidebar");
    }
}

/// Imports `export` through the Import chooser.
fn choose_import(h: &mut Harness<'static, App>, export: &std::path::Path) {
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.choose_import_paths_for_test(&[export.to_path_buf()]);
    app.run_command_for_test(&ctx, crate::app::Command::ImportFiles);
    h.run();
}

fn top_folders(h: &Harness<'static, App>) -> Vec<String> {
    h.state()
        .config
        .nodes
        .iter()
        .map(|n| n.name().to_string())
        .collect()
}

#[test]
fn a_session_export_imported_again_asks_first() {
    let export = std::env::temp_dir().join(format!("linecon-reimport-{}.toml", std::process::id()));
    let mut source = App::new(location());
    let dc = source.config.add_folder(None, "Datacenter").unwrap();
    source
        .config
        .add_session(Some(dc), "sw1", target("10.0.0.1"))
        .unwrap();
    source.choose_export_path_for_test(&export);
    source.export_sessions_for_test(false);

    let mut h = harness(App::new(location()));
    choose_import(&mut h, &export);
    assert_eq!(top_folders(&h), ["Imported sessions"]);

    choose_import(&mut h, &export);
    h.get_by_label("sw1 is already here. Import it again?");
    h.get_by_label("Skip existing").click();
    h.run();
    assert_eq!(top_folders(&h), ["Imported sessions"]);
    assert_eq!(
        h.state().info_for_test(),
        Some("Nothing new from the session export, 1 already here")
    );

    choose_import(&mut h, &export);
    h.get_by_label("Import as copies").click();
    h.run();
    assert_eq!(
        top_folders(&h),
        ["Imported sessions", "Imported sessions 2"]
    );
    std::fs::remove_file(&export).unwrap();
}

/// Writes an export of the sessions `names`, those in `forwarding` with a port forward.
fn export_of(label: &str, names: &[&str], forwarding: &[&str]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("linecon-{label}-{}.toml", std::process::id()));
    let mut source = App::new(location());
    for name in names {
        let id = source
            .config
            .add_session(None, name, target(&format!("{name}.example")))
            .unwrap();
        if forwarding.contains(name) {
            source.config.overrides_mut(id).unwrap().port_forwards =
                Some(vec!["L8080:localhost:80".into()]);
        }
    }
    source.choose_export_path_for_test(&path);
    source.export_sessions_for_test(false);
    path
}

#[test]
fn skipping_existing_does_not_count_what_the_skipped_sessions_left_out() {
    let first = export_of("first", &["a"], &["a"]);
    let second = export_of("second", &["a", "b"], &["a"]);
    let mut h = harness(App::new(location()));
    choose_import(&mut h, &first);
    choose_import(&mut h, &second);
    h.get_by_label("Skip existing").click();
    h.run();
    assert_eq!(
        h.state().info_for_test(),
        Some("Imported 1 session and 0 logins. Passwords do not travel. 1 already here.")
    );
    std::fs::remove_file(first).unwrap();
    std::fs::remove_file(second).unwrap();
}

#[test]
fn skipping_existing_counts_what_it_skipped_when_answered() {
    let first = export_of("one", &["a"], &[]);
    let second = export_of("two", &["a", "b"], &[]);
    let third = export_of("three", &["a", "b"], &[]);
    let mut h = harness(App::new(location()));
    choose_import(&mut h, &first);
    h.state_mut()
        .choose_import_paths_for_test(&[second.clone(), third.clone()]);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::ImportFiles);
    h.run();
    h.get_by_label("Skip existing").click();
    h.run();
    h.get_by_label("Skip existing").click();
    h.run();
    assert_eq!(
        h.state().info_for_test(),
        Some(
            "Imported 1 session and 0 logins. Passwords do not travel. 1 already here. \
             Nothing new from the session export, 2 already here."
        )
    );
    for path in [first, second, third] {
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn an_import_file_with_nothing_in_it_says_so_and_adds_nothing() {
    let export = std::env::temp_dir().join(format!("linecon-nothing-{}.toml", std::process::id()));
    let snippets = export.with_extension("snippets.toml");
    let mut source = App::new(location());
    source.choose_export_path_for_test(&export);
    source.export_sessions_for_test(false);
    std::fs::write(
        &snippets,
        "format = \"linecon-snippets-1\"\nsnippets = []\n",
    )
    .unwrap();

    let mut h = harness(App::new(location()));
    for file in [&export, &snippets] {
        choose_import(&mut h, file);
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            h.state().error_for_test(),
            Some(format!("Nothing to import in {name}.")),
        );
        assert!(top_folders(&h).is_empty());
        std::fs::remove_file(file).unwrap();
    }

    let one = "format = \"linecon-snippets-1\"\n[[snippets]]\nname = \"v\"\ntext = \"sh ver\"\n";
    std::fs::write(&snippets, one).unwrap();
    choose_import(&mut h, &snippets);
    assert_eq!(h.state().info_for_test(), Some("Added 1 snippet"));
    choose_import(&mut h, &snippets);
    assert_eq!(
        h.state().info_for_test(),
        Some("No new snippets: all of them are here already.")
    );
    std::fs::remove_file(&snippets).unwrap();
}

#[test]
fn an_export_holding_only_settings_or_a_login_is_still_imported() {
    let export = std::env::temp_dir().join(format!("linecon-only-{}.toml", std::process::id()));
    let mut source = App::new(location());
    source.config.settings.font_size = Some(19);
    source.choose_export_path_for_test(&export);
    source.export_sessions_for_test(false);
    let mut h = harness(App::new(location()));
    choose_import(&mut h, &export);
    assert_eq!(h.state().error_for_test(), None);
    assert!(matches!(
        h.state().config.nodes.as_slice(),
        [linecon_config::Node::Folder(f)] if f.settings.font_size == Some(19)
    ));

    let mut source = App::new(location());
    let id = source.config.add_identity("ops", "ops");
    source.config.settings.identity = Some(id);
    source.choose_export_path_for_test(&export);
    source.export_sessions_for_test(true);
    let mut h = harness(App::new(location()));
    choose_import(&mut h, &export);
    assert_eq!(h.state().error_for_test(), None);
    assert!(h
        .state()
        .config
        .identities
        .iter()
        .any(|i| i.username == "ops"));
    std::fs::remove_file(&export).unwrap();
}

#[test]
fn an_export_holding_only_what_is_left_out_says_what_was_left_out() {
    let export = std::env::temp_dir().join(format!("linecon-left-{}.toml", std::process::id()));
    let mut source = App::new(location());
    source.config.settings.port_forwards = Some(vec!["L8080:localhost:80".into()]);
    source.choose_export_path_for_test(&export);
    source.export_sessions_for_test(false);
    let mut h = harness(App::new(location()));
    choose_import(&mut h, &export);
    let name = export.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(
        h.state().error_for_test(),
        Some(format!(
            "Nothing to add from {name}. 1 port forward was left out: add it if you want it."
        )),
    );
    assert!(top_folders(&h).is_empty());
    std::fs::remove_file(&export).unwrap();
}

#[test]
fn answering_about_one_import_file_keeps_why_another_failed() {
    let export = export_of("mixed", &["core-1"], &[]);
    let junk = export.with_extension("junk.bin");
    std::fs::write(&junk, "not a session file").unwrap();

    let mut h = harness(App::new(location()));
    choose_import(&mut h, &export);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.choose_import_paths_for_test(&[junk.clone(), export.clone()]);
    app.run_command_for_test(&ctx, crate::app::Command::ImportFiles);
    h.run();
    h.get_by_label("Skip existing").click();
    h.run();
    let name = junk.file_name().unwrap().to_string_lossy().into_owned();
    let error = h.state().error_for_test().unwrap_or_default();
    assert!(error.contains(&name), "{error:?}");
    std::fs::remove_file(&junk).unwrap();
    std::fs::remove_file(&export).unwrap();
}

#[test]
fn a_failure_message_does_not_run_out_while_an_import_question_is_up() {
    let export = export_of("timer", &["core-1"], &[]);
    let junk = export.with_extension("junk.bin");
    std::fs::write(&junk, "not a session file").unwrap();

    let mut h = harness(App::new(location()));
    choose_import(&mut h, &export);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.choose_import_paths_for_test(&[junk.clone(), export.clone()]);
    app.run_command_for_test(&ctx, crate::app::Command::ImportFiles);
    h.run();
    h.state_mut()
        .age_error_for_test(std::time::Duration::from_secs(31));
    h.run();
    h.get_by_label("Skip existing").click();
    h.run();
    let name = junk.file_name().unwrap().to_string_lossy().into_owned();
    let error = h.state().error_for_test().unwrap_or_default();
    assert!(error.contains(&name), "{error:?}");
    // It then stays its own time after the answer, and goes.
    h.state_mut()
        .age_error_for_test(std::time::Duration::from_secs(31));
    h.run();
    assert_eq!(h.state().error_for_test(), None);
    std::fs::remove_file(&junk).unwrap();
    std::fs::remove_file(&export).unwrap();
}

#[test]
fn answering_already_here_keeps_what_else_was_imported() {
    let export = export_of("kept", &["core-1"], &[]);
    let theme = export.with_extension("json");
    std::fs::write(
        &theme,
        r##"{"name":"Campbell","foreground":"#CCCCCC","background":"#0C0C0C",
      "cursorColor":"#FFFFFF","selectionBackground":"#FFFFFF",
      "black":"#0C0C0C","red":"#C50F1F","green":"#13A10E","yellow":"#C19C00","blue":"#0037DA",
      "purple":"#881798","cyan":"#3A96DD","white":"#CCCCCC","brightBlack":"#767676",
      "brightRed":"#E74856","brightGreen":"#16C60C","brightYellow":"#F9F1A5","brightBlue":"#3B78FF",
      "brightPurple":"#B4009E","brightCyan":"#61D6D6","brightWhite":"#F2F2F2"}"##,
    )
    .unwrap();

    let mut h = harness(App::new(location()));
    choose_import(&mut h, &export);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.choose_import_paths_for_test(&[theme.clone(), export.clone()]);
    app.run_command_for_test(&ctx, crate::app::Command::ImportFiles);
    h.run();
    h.get_by_label("Skip existing").click();
    h.run();
    std::fs::remove_file(&theme).unwrap();
    std::fs::remove_file(&export).unwrap();
    assert_eq!(
        h.state().info_for_test(),
        Some(
            "Added the theme \"Campbell\" and made it the global theme. \
             Nothing new from the session export, 1 already here."
        )
    );
}

#[test]
fn a_long_failure_message_keeps_dismiss_in_a_small_window() {
    let junk: Vec<_> = (0..25)
        .map(|i| {
            let name = format!("linecon-long-{}-switch-config-{i}.bin", std::process::id());
            let path = std::env::temp_dir().join(name);
            std::fs::write(&path, "junk").unwrap();
            path
        })
        .collect();
    let mut h = harness(App::new(location()));
    h.set_size(egui::vec2(420.0, 260.0));
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.choose_import_paths_for_test(&junk);
    app.run_command_for_test(&ctx, crate::app::Command::ImportFiles);
    h.run_steps(4);
    for path in junk {
        std::fs::remove_file(path).unwrap();
    }
    h.get_by_label("Dismiss").click();
    h.run_steps(3);
    assert_eq!(h.state().error_for_test(), None);
}

#[test]
fn picking_a_console_preset_drops_a_refused_baud_entry() {
    let (mut h, id) = baud_harness();
    h.get_by_label("Baud rate").click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Baud rate").type_text("fast");
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    h.get_by_label("Console preset").click();
    h.run_steps(3);
    h.get_by_label("115200 8N1: MikroTik, Ubiquiti, Linux")
        .click();
    h.run_steps(4);
    assert_eq!(stored_baud(&h, id), Some(115_200));
    assert_eq!(
        h.get_by_label("Baud rate").value().as_deref(),
        Some("115200")
    );
    assert!(h.query_by_label_contains("Type the baud rate").is_none());
}

#[test]
fn clearing_the_baud_override_drops_a_refused_entry() {
    let (mut h, id) = baud_harness();
    h.get_by_label("Console preset").click();
    h.run_steps(3);
    h.get_by_label("115200 8N1: MikroTik, Ubiquiti, Linux")
        .click();
    h.run_steps(4);
    h.get_by_label("Baud rate").click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Baud rate").type_text("fast");
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    clear_button_of_row(&h, "Baud rate").click();
    h.run_steps(4);
    assert_eq!(stored_baud(&h, id), None);
    assert_eq!(h.get_by_label("Baud rate").value().as_deref(), Some("9600"));
    assert!(h.query_by_label_contains("Type the baud rate").is_none());
}

#[test]
fn a_typed_baud_rate_is_kept_when_another_section_is_clicked() {
    let (mut h, id) = baud_harness();
    h.get_by_label("Baud rate").click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Baud rate").type_text("74880");
    h.run_steps(2);
    h.get_by_label("Terminal").click();
    h.run_steps(4);
    assert_eq!(stored_baud(&h, id), Some(74880));
    assert_eq!(h.state().settings_section_for_test(), "Terminal");
}

/// The global settings' Terminal section, with 5000 lines of scrollback set.
fn number_harness() -> Harness<'static, App> {
    let mut s = sample();
    s.app.config.settings.scrollback_lines = Some(5000);
    s.app.inspect_root_for_test();
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    h
}

fn number_box<'a>(h: &'a Harness<'static, App>, label: &'a str) -> egui_kittest::Node<'a> {
    row_control(h, egui::accesskit::Role::SpinButton, label)
}

/// Clicks a number box and replaces what it holds, one key at a time.
fn type_number(h: &mut Harness<'static, App>, label: &str, text: &str) {
    number_box(h, label).click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run_steps(1);
    for c in text.chars() {
        h.event(egui::Event::Text(c.to_string()));
        h.run_steps(1);
    }
}

#[test]
fn an_emptied_number_box_goes_back_to_the_number_it_had() {
    let mut h = number_harness();
    number_box(&h, "Scrollback lines").click();
    h.run_steps(2);
    h.key_press(egui::Key::End);
    for _ in 0..4 {
        h.key_press(egui::Key::Backspace);
        h.run_steps(1);
    }
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    assert_eq!(
        h.state().config_for_test().settings.scrollback_lines,
        Some(5000)
    );
}

#[test]
fn a_number_is_not_applied_while_it_is_being_typed() {
    let mut h = number_harness();
    let before = h.state().config_for_test().settings.font_size;
    type_number(&mut h, "Font size", "1");
    assert_eq!(h.state().config_for_test().settings.font_size, before);
    h.event(egui::Event::Text("6".into()));
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().config_for_test().settings.font_size, Some(16));
}

#[test]
fn a_typed_number_is_kept_however_it_is_left() {
    type Leave = fn(&mut Harness<'static, App>);
    let ways: [(&str, Leave); 6] = [
        ("Tab", |h| h.key_press(egui::Key::Tab)),
        ("Enter", |h| h.key_press(egui::Key::Enter)),
        ("Escape", |h| h.key_press(egui::Key::Escape)),
        ("Close settings", |h| {
            h.get_by_label("Close settings").click();
        }),
        ("Done", |h| h.get_by_label("Done").click()),
        ("Connection", |h| h.get_by_label("Connection").click()),
    ];
    let mut lost = Vec::new();
    for (way, leave) in ways {
        let mut h = number_harness();
        type_number(&mut h, "Scrollback lines", "7000");
        leave(&mut h);
        h.run_steps(4);
        let stored = h.state().config_for_test().settings.scrollback_lines;
        if stored != Some(7000) {
            lost.push((way, stored));
        }
    }
    assert!(lost.is_empty(), "{lost:?}");
}

#[test]
fn a_typed_number_is_kept_when_the_window_is_closed() {
    let mut h = number_harness();
    type_number(&mut h, "Scrollback lines", "7000");
    h.input_mut()
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    h.run_steps(1);
    assert_eq!(
        h.state().config_for_test().settings.scrollback_lines,
        Some(7000)
    );
}

#[test]
fn dragging_still_changes_a_number_at_once() {
    let mut h = number_harness();
    let from = number_box(&h, "Scrollback lines").rect().center();
    h.drag_at(from);
    h.run_steps(1);
    h.hover_at(from + egui::vec2(60.0, 0.0));
    h.run_steps(1);
    assert!(h.state().config_for_test().settings.scrollback_lines > Some(5000));
    h.drop_at(from + egui::vec2(60.0, 0.0));
    h.run_steps(3);
}

#[test]
fn the_arrow_keys_step_a_number_box_by_one() {
    let mut h = number_harness();
    number_box(&h, "Scrollback lines").click();
    h.run_steps(2);
    let stored = |h: &Harness<'_, App>| h.state().config_for_test().settings.scrollback_lines;
    h.key_press(egui::Key::ArrowUp);
    h.run_steps(3);
    assert_eq!(stored(&h), Some(5001));
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    assert_eq!(stored(&h), Some(4999));
}

#[test]
fn enter_in_the_port_forwards_box_starts_a_second_forward() {
    let mut s = sample();
    let id = s.core_sw;
    s.app.inspect(id);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1180.0, 1600.0))
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), s.app);
    h.run_steps(3);
    h.get_all_by_label("SSH").next().unwrap().click();
    h.run_steps(3);
    h.get_by_label("Port forwards").focus();
    h.run_steps(1);
    h.get_by_label("Port forwards")
        .type_text("L8080 intranet.example:80");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    h.get_by_label("Port forwards").type_text("D1080");
    h.run_steps(3);
    assert_eq!(
        h.state()
            .config
            .session(id)
            .unwrap()
            .settings
            .port_forwards
            .as_deref(),
        Some(&["L8080 intranet.example:80".to_string(), "D1080".to_string()][..])
    );
}

#[test]
fn a_key_the_port_box_cannot_take_leaves_the_number_in_it() {
    let mut s = sample();
    s.app.start_new_session_in_selection_for_test();
    let mut h = harness(s.app);
    h.run_steps(4);
    let port = || {
        egui_kittest::kittest::By::new()
            .role(egui::accesskit::Role::TextInput)
            .label("Port")
    };
    h.get(port()).focus();
    h.run_steps(2);
    use egui_kittest::kittest::NodeT;
    let mut type_in = |text: &str| {
        h.event(egui::Event::Text(text.into()));
        h.run_steps(2);
        h.get(port()).accesskit_node().value().unwrap_or_default()
    };
    assert_eq!(type_in("6553"), "6553");
    // 65536 is past the last port, and a letter is not one at all.
    assert_eq!(type_in("6"), "6553");
    assert_eq!(type_in("a"), "6553");
    assert_eq!(type_in("5"), "65535");
}

/// Port 0 cannot be connected to, so the Port box does not take it (#945).
#[test]
fn the_port_box_does_not_take_port_zero() {
    let mut s = sample();
    s.app.start_new_session_in_selection_for_test();
    let mut h = harness(s.app);
    h.run_steps(4);
    let port = || {
        egui_kittest::kittest::By::new()
            .role(egui::accesskit::Role::TextInput)
            .label("Port")
    };
    h.get(port()).focus();
    h.run_steps(2);
    use egui_kittest::kittest::NodeT;
    let mut type_in = |text: &str| {
        h.event(egui::Event::Text(text.into()));
        h.run_steps(2);
        h.get(port()).accesskit_node().value().unwrap_or_default()
    };
    assert_eq!(type_in("0"), "");
    assert_eq!(type_in("2"), "2");
    assert_eq!(type_in("0"), "20");
}

/// A refused key leaves the cursor where it was, so the next digit goes where the last
/// one would have (#945).
#[test]
fn a_key_the_port_box_refuses_does_not_move_the_cursor() {
    let mut s = sample();
    s.app.start_new_session_in_selection_for_test();
    let mut h = harness(s.app);
    h.run_steps(4);
    let port = || {
        egui_kittest::kittest::By::new()
            .role(egui::accesskit::Role::TextInput)
            .label("Port")
    };
    h.get(port()).focus();
    h.run_steps(2);
    h.event(egui::Event::Text("22".into()));
    h.run_steps(2);
    h.key_press(egui::Key::ArrowLeft);
    h.run_steps(2);
    for text in ["a", "1"] {
        h.event(egui::Event::Text(text.into()));
        h.run_steps(2);
    }
    use egui_kittest::kittest::NodeT;
    assert_eq!(
        h.get(port()).accesskit_node().value().unwrap_or_default(),
        "212"
    );
}

fn port_box() -> egui_kittest::kittest::By<'static> {
    egui_kittest::kittest::By::new()
        .role(egui::accesskit::Role::TextInput)
        .label("Port")
}

fn port_box_shows(h: &Harness<'_, App>) -> String {
    use egui_kittest::kittest::NodeT;
    h.get(port_box())
        .accesskit_node()
        .value()
        .unwrap_or_default()
}

fn port_box_type(h: &mut Harness<'_, App>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    h.run_steps(2);
}

fn port_box_press(h: &mut Harness<'_, App>, key: egui::Key, times: usize) {
    for _ in 0..times {
        h.key_press(key);
        h.run_steps(2);
    }
}

fn focus_port_box(h: &mut Harness<'_, App>) {
    h.get(port_box()).focus();
    h.run_steps(2);
}

fn leave_port_box(h: &mut Harness<'_, App>) {
    h.get(
        egui_kittest::kittest::By::new()
            .label("Host")
            .role(egui::accesskit::Role::TextInput),
    )
    .focus();
    h.run_steps(3);
}

fn new_session_port_box() -> Harness<'static, App> {
    let mut s = sample();
    s.app.start_new_session_in_selection_for_test();
    let mut h = harness(s.app);
    h.run_steps(4);
    focus_port_box(&mut h);
    h
}

/// Taking the 1 out of 1022 leaves "022" in the box while it is being edited, so a 2
/// typed in the same place makes 2022 (#945).
#[test]
fn the_port_box_keeps_leading_zeros_while_it_is_edited() {
    let mut h = new_session_port_box();
    port_box_type(&mut h, "1022");
    port_box_press(&mut h, egui::Key::ArrowLeft, 3);
    port_box_press(&mut h, egui::Key::Backspace, 1);
    assert_eq!(port_box_shows(&h), "022");
    port_box_type(&mut h, "2");
    assert_eq!(port_box_shows(&h), "2022");
    leave_port_box(&mut h);
    assert_eq!(port_box_shows(&h), "2022");
}

/// A deletion is taken even when it leaves no port number (#945).
#[test]
fn the_port_box_takes_a_deletion_that_leaves_only_a_zero() {
    let mut h = new_session_port_box();
    port_box_type(&mut h, "10");
    port_box_press(&mut h, egui::Key::ArrowLeft, 1);
    port_box_press(&mut h, egui::Key::Backspace, 1);
    assert_eq!(port_box_shows(&h), "0");
    port_box_type(&mut h, "2");
    assert_eq!(port_box_shows(&h), "20");
    leave_port_box(&mut h);
    assert_eq!(port_box_shows(&h), "20");
}

#[test]
fn leaving_the_port_box_on_a_zero_brings_the_number_back() {
    let mut h = new_session_port_box();
    port_box_type(&mut h, "10");
    port_box_press(&mut h, egui::Key::ArrowLeft, 1);
    port_box_press(&mut h, egui::Key::Backspace, 1);
    assert_eq!(port_box_shows(&h), "0");
    leave_port_box(&mut h);
    assert_eq!(port_box_shows(&h), "10");
}

#[test]
fn half_typed_text_in_one_sessions_port_box_stays_with_that_session() {
    let mut app = sample().app;
    let first = session_named(&app, "core-sw1").unwrap();
    let second = session_named(&app, "core-sw2").unwrap();
    for id in [first, second] {
        if let Some(linecon_config::Node::Session(session)) = app.config.find_mut(id) {
            session.target.port = Some(10);
        }
    }
    app.inspect(first);
    let mut h = harness(app);
    h.run_steps(3);
    focus_port_box(&mut h);
    port_box_press(&mut h, egui::Key::End, 1);
    port_box_press(&mut h, egui::Key::ArrowLeft, 1);
    port_box_press(&mut h, egui::Key::Backspace, 1);
    assert_eq!(port_box_shows(&h), "0");
    h.state_mut().inspect(second);
    h.run_steps(3);
    assert_eq!(port_box_shows(&h), "10");
}

#[test]
fn the_mouse_wheel_scrolls_the_palette_list() {
    let mut app = sample().app;
    app.open_palette("");
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Split down").hover();
    h.run_steps(3);
    let before = h.get_by_label("Split down").rect().top();
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -600.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(8);
    let after = h.get_by_label("Split down").rect().top();
    assert!(
        after < before - 100.0,
        "the list did not stay scrolled: {before} then {after}"
    );
}

#[test]
fn the_palette_list_still_follows_the_arrow_keys() {
    let mut app = sample().app;
    app.open_palette("");
    let mut h = harness(app);
    h.run_steps(3);
    let first = h.get_by_label("Split down").rect().top();
    for _ in 0..25 {
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(1);
    }
    h.run_steps(8);
    assert!(
        h.get_by_label("Split down").rect().top() < first - 100.0,
        "the list did not follow the highlight down"
    );
}

fn wheel_the_palette_list_down(h: &mut Harness<'_, App>) {
    // Over the middle of the list.
    h.event(egui::Event::PointerMoved(egui::pos2(590.0, 300.0)));
    h.run_steps(3);
    // The pointer arriving highlights the row under it. Put the highlight back on the
    // first row, so it is where a newly opened list has it.
    for _ in 0..12 {
        h.key_press(egui::Key::ArrowUp);
        h.run_steps(1);
    }
    h.run_steps(8);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -600.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(8);
}

#[test]
fn a_reopened_palette_shows_its_highlighted_row() {
    let mut app = sample().app;
    app.open_palette("");
    let mut h = harness(app);
    h.run_steps(3);
    let before = h.get_by_label("Split down").rect().top();
    wheel_the_palette_list_down(&mut h);
    assert!(h.get_by_label("Split down").rect().top() < before - 100.0);
    // Its own shortcut closes it, and opens it again.
    h.key_press_modifiers(app_shortcut(), egui::Key::P);
    h.run_steps(3);
    assert!(!h.state().palette_open_for_test());
    h.key_press_modifiers(app_shortcut(), egui::Key::P);
    h.run_steps(8);
    let after = h.get_by_label("Split down").rect().top();
    assert!(
        (after - before).abs() < 20.0,
        "the list opened scrolled away from the highlight: {before} then {after}"
    );
}

#[test]
fn a_palette_swapped_in_for_find_or_connect_shows_its_highlighted_row() {
    let mut s = sample();
    for n in 0..40 {
        s.app
            .config
            .add_session(None, &format!("spare-{n:02}"), target("10.0.0.1"))
            .unwrap();
    }
    s.app.open_palette("");
    let mut h = harness(s.app);
    h.run_steps(3);
    let before = h.get_by_label("Split down").rect().top();
    h.key_press_modifiers(app_shortcut(), egui::Key::K);
    h.run_steps(3);
    wheel_the_palette_list_down(&mut h);
    // The palette's shortcut puts it in place of Find or Connect.
    h.key_press_modifiers(app_shortcut(), egui::Key::P);
    h.run_steps(8);
    let after = h.get_by_label("Split down").rect().top();
    assert!(
        (after - before).abs() < 20.0,
        "the list opened scrolled away from the highlight: {before} then {after}"
    );
}

/// Closing the pane with the keyboard hands it to the pane that takes over the space, not to
/// whichever pane is first in the tab (#912).
#[test]
fn closing_a_pane_gives_the_keyboard_to_the_pane_that_takes_its_space() {
    let mut s = sample();
    s.app.add_demo_tab("left", None, b"");
    let left = s.app.focused_pane_for_test().unwrap();
    let mut h = harness(s.app);
    h.run_steps(3);
    let ctx = h.ctx.clone();
    let run = |h: &mut Harness<'static, App>, command| {
        h.state_mut().run_command_for_test(&ctx, command);
        h.run_steps(3);
    };
    h.state_mut().split_demo_named("middle", b"");
    run(&mut h, crate::app::Command::NextPane);
    let middle = h.state().focused_pane_for_test().unwrap();
    h.state_mut().split_demo_named("right", b"");
    run(&mut h, crate::app::Command::NextPane);
    let right = h.state().focused_pane_for_test().unwrap();
    assert!(left != middle && middle != right);
    // A session that is down closes without the question.
    h.state().set_pane_closed_for_test(right);
    run(&mut h, crate::app::Command::ClosePane);
    assert_eq!(h.state().pane_count(), 2);
    assert_eq!(h.state().focused_pane_for_test(), Some(middle));
}

/// Marks that appear on a tab to the left widen it and push the rest of the row along. The open
/// tab stays in view through that, unless the row had been scrolled away from it.
#[test]
fn the_open_tab_stays_in_view_when_another_tab_gains_marks() {
    let mut app = App::new(location());
    app.add_demo_tab("device", None, b"ready\r\n");
    let pane = app.focused_pane_for_test().unwrap();
    app.add_demo_tab("core-switch-07", None, b"");
    let mut h = harness(app);
    h.set_size(egui::vec2(420.0, 260.0));
    h.run_steps(6);
    let in_view = |h: &Harness<'static, App>| {
        let list = h.get_by_label("All tabs").rect();
        let closes = tab_close_buttons(h);
        assert_eq!(closes.len(), 1, "{closes:?}");
        assert!(
            closes[0].right() <= list.left(),
            "the open tab's close button {:?} is past the end of the row at {}",
            closes[0],
            list.left()
        );
    };
    in_view(&h);
    ring(&mut h, pane);
    h.run_steps(6);
    assert!(
        h.query_by_label("bell").is_some(),
        "no mark to make room for"
    );
    in_view(&h);
}

/// Scrolling the row away from the open tab is not undone by a mark arriving.
#[test]
fn a_row_scrolled_away_from_the_open_tab_stays_there() {
    let mut app = App::new(location());
    app.add_demo_tab("device", None, b"ready\r\n");
    let pane = app.focused_pane_for_test().unwrap();
    for n in 0..6 {
        app.add_demo_tab(&format!("core-switch-{n:02}"), None, b"");
    }
    let mut h = harness(app);
    h.set_size(egui::vec2(420.0, 260.0));
    h.run_steps(8);
    let list = h.get_by_label("All tabs").rect().center();
    h.event(egui::Event::PointerMoved(list - egui::vec2(100.0, 0.0)));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(4000.0, 0.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(30);
    let first = |h: &Harness<'static, App>| h.get_by_label_contains("device, ").rect().left();
    let before = first(&h);
    assert!(
        before > 0.0,
        "the row did not scroll to its start: {before}"
    );
    ring(&mut h, pane);
    h.run_steps(20);
    assert!(h.query_by_label("bell").is_some(), "no mark arrived");
    assert_eq!(first(&h), before, "the row jumped back to the open tab");
}

/// A tab row in the smallest window, stepped finely enough that a scroll takes several frames.
fn narrow_row_in_slow_motion(app: App) -> Harness<'static, App> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(420.0, 260.0))
        .with_pixels_per_point(2.0)
        .with_max_steps(8)
        .with_step_dt(0.02)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    h.run_steps(30);
    h
}

/// A second mark can arrive while the row is still scrolling to make up for the first.
#[test]
fn the_open_tab_stays_in_view_when_a_second_mark_lands_mid_scroll() {
    let mut app = App::new(location());
    app.add_demo_tab("device", None, b"ready\r\n");
    let first = app.focused_pane_for_test().unwrap();
    app.add_demo_tab("router", None, b"ready\r\n");
    let second = app.focused_pane_for_test().unwrap();
    app.add_demo_tab("core-switch-07", None, b"");
    let mut h = narrow_row_in_slow_motion(app);
    h.state_mut().device_sends_for_test(first, b"\x07rung\r\n");
    h.run_steps(3);
    h.state_mut().device_sends_for_test(second, b"\x07rung\r\n");
    h.run_steps(40);
    assert_eq!(h.query_all_by_label("bell").count(), 2, "no marks arrived");
    let list = h.get_by_label("All tabs").rect();
    let closes = tab_close_buttons(&h);
    assert_eq!(closes.len(), 1, "{closes:?}");
    assert!(
        closes[0].right() <= list.left(),
        "the open tab's close button {:?} is past the end of the row at {}",
        closes[0],
        list.left()
    );
}

/// Scrolling by hand while the row is still following the open tab wins.
#[test]
fn a_hand_scroll_during_the_follow_wins() {
    let mut app = App::new(location());
    app.add_demo_tab("device", None, b"ready\r\n");
    let first = app.focused_pane_for_test().unwrap();
    app.add_demo_tab("router", None, b"ready\r\n");
    let second = app.focused_pane_for_test().unwrap();
    for n in 0..6 {
        app.add_demo_tab(&format!("core-switch-{n:02}"), None, b"");
    }
    let mut h = narrow_row_in_slow_motion(app);
    h.state_mut().device_sends_for_test(first, b"\x07rung\r\n");
    h.run_steps(3);
    let list = h.get_by_label("All tabs").rect().center();
    h.event(egui::Event::PointerMoved(list - egui::vec2(100.0, 0.0)));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(4000.0, 0.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(60);
    let start = |h: &Harness<'static, App>| h.get_by_label_contains("device, ").rect().left();
    let before = start(&h);
    assert!(before > 0.0, "the hand scroll did not win: {before}");
    h.state_mut().device_sends_for_test(second, b"\x07rung\r\n");
    h.run_steps(40);
    assert_eq!(h.query_all_by_label("bell").count(), 2, "no marks arrived");
    assert_eq!(start(&h), before, "the row jumped back to the open tab");
}

/// Two panes side by side in the smallest window: each says which device it is in full, and
/// the drag handle on the pane under the pointer does not cross out the letters.
#[test]
fn a_narrow_pane_names_its_device_in_full() {
    fn flat<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| flat(s, out)),
            other => out.push(other),
        }
    }
    let mut s = sample();
    s.app
        .add_demo_tab("edge-router-01", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    h.state_mut().split_demo_named("core-switch-02", b"02>");
    h.set_size(egui::vec2(420.0, 260.0));
    h.run_steps(3);
    // Over the first pane, so that its handle shows.
    let strip = h.get_by_label("edge-router-01 pane").rect();
    h.hover_at(egui::pos2(strip.center().x - 40.0, strip.bottom() + 60.0));
    h.run_steps(3);

    let mut shapes = Vec::new();
    for clipped in &h.output().shapes {
        flat(&clipped.shape, &mut shapes);
    }
    // The handle is the one small bar 32 wide in that pane's strip.
    let handle = shapes
        .iter()
        .find_map(|s| match s {
            egui::Shape::Rect(r)
                if (r.rect.width() - 32.0).abs() < 0.5 && strip.contains(r.rect.center()) =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("the handle shows");
    for name in ["edge-router-01", "core-switch-02"] {
        let strip = h.get_by_label(&format!("{name} pane")).rect();
        let text = shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Text(t)
                    if t.galley.text() == name && strip.contains(t.pos + egui::vec2(1.0, 1.0)) =>
                {
                    Some(t)
                }
                _ => None,
            })
            .expect("the name is in the strip");
        assert!(!text.galley.elided, "{name} is cut short");
        let letters = text.galley.mesh_bounds.translate(text.pos.to_vec2());
        assert!(
            !letters.intersects(handle),
            "the handle {handle:?} crosses {name} at {letters:?}"
        );
    }
}

/// Stacked panes in the smallest window: a divider pushed to the end, by key or by mouse,
/// still leaves each pane a line of its terminal, since typing goes on reaching it.
#[test]
fn a_stacked_divider_at_the_edge_leaves_each_pane_a_line() {
    stacked_divider_at_the_edge(0, 24.0);
}

/// The same with the text made much larger: the line kept is one of that size.
#[test]
fn a_stacked_divider_at_the_edge_leaves_a_line_of_large_text() {
    // A line of text this size, and the space around it, is well over 40 points.
    stacked_divider_at_the_edge(20, 40.0);
}

fn stacked_divider_at_the_edge(larger: usize, line: f32) {
    use crate::app::{Command, Direction};
    let mut s = sample();
    s.app
        .add_demo_tab("edge-router-01", Some(s.core_sw), SHOW_VERSION);
    let mut h = harness(s.app);
    let ctx = h.ctx.clone();
    let top = h.state().focused_pane_for_test().unwrap();
    h.state_mut().split_demo_below("core-switch-02", b"02>");
    h.run_steps(2);
    h.state_mut().run_command_for_test(&ctx, Command::NextPane);
    let bottom = h.state().focused_pane_for_test().unwrap();
    assert_ne!(top, bottom);
    for _ in 0..larger {
        h.state_mut()
            .run_command_for_test(&ctx, Command::BiggerText);
    }
    h.set_size(egui::vec2(420.0, 260.0));
    h.run_steps(3);

    let check = |h: &Harness<'static, App>, how: &str| {
        for pane in [top, bottom] {
            let rect = h.state().terminal_rect_for_test(&h.ctx, pane).unwrap();
            assert!(
                rect.height() >= line && rect.bottom() <= 261.0,
                "{how}: a terminal is {rect:?}"
            );
        }
    };
    for direction in [Direction::Up, Direction::Down] {
        for _ in 0..20 {
            h.state_mut()
                .run_command_for_test(&ctx, Command::MoveDivider(direction));
            h.run_steps(1);
        }
        check(&h, "by key");
    }
    for edge in [0.0, 259.0] {
        let strip = h.get_by_label("core-switch-02 pane").rect();
        let divider = egui::pos2(strip.left() + 40.0, strip.top() - 0.5);
        h.drag_at(divider);
        h.run_steps(1);
        h.hover_at(egui::pos2(divider.x, edge));
        h.run_steps(1);
        h.drop_at(egui::pos2(divider.x, edge));
        h.run_steps(3);
        check(&h, "by mouse");
    }
}

/// A checkbox with long words wraps them in a narrow settings sheet instead of running
/// past its edge, for the global settings and for one session's.
#[test]
fn settings_checkboxes_wrap_in_a_narrow_sheet() {
    use egui_kittest::kittest::NodeT;
    let mut cut = Vec::new();
    for session in [false, true] {
        let s = sample();
        let core_sw = s.core_sw;
        let mut h = small_harness(s.app);
        h.run_steps(3);
        if session {
            h.state_mut().inspect(core_sw);
        } else {
            h.state_mut().inspect_root_for_test();
        }
        h.run_steps(4);
        for section in ["Connection", "Terminal", "Logging", "SSH"] {
            h.get_by_label(section).click();
            h.run_steps(4);
            let ctx = h.ctx.clone();
            let sheet = h
                .state()
                .settings_sheet_rect_for_test(&ctx)
                .expect("no sheet");
            for node in h.query_all_by_role(egui::accesskit::Role::CheckBox) {
                let rect = node.rect();
                if rect.right() > sheet.right() - 16.0 {
                    let name = node.accesskit_node().label().unwrap_or_default();
                    cut.push(format!("session={session} {section}: {name} {rect:?}"));
                }
            }
        }
    }
    assert!(cut.is_empty(), "cut off at the right:\n{}", cut.join("\n"));
}

/// The source tag and "×" beside a checkbox never lie over it or pass the sheet's edge, at
/// any window width, for a value inherited from a folder with a long name and for one set
/// on the session.
#[test]
fn settings_tags_stay_clear_of_their_checkboxes_at_every_width() {
    use egui_kittest::kittest::NodeT;
    let mut wrong = Vec::new();
    for own in [false, true] {
        for width in (420..=900).step_by(10) {
            let mut app = App::new(location());
            let c = &mut app.config;
            let folder = c
                .add_folder(None, "Core switches in building four, west")
                .unwrap();
            let id = c
                .add_session(Some(folder), "core-sw1", target("10.20.0.2"))
                .unwrap();
            let o = c.overrides_mut(if own { id } else { folder }).unwrap();
            o.copy_on_select = Some(true);
            o.plain_colours = Some(true);
            o.notify_words = Some(true);
            o.notify_system = Some(true);
            o.highlight_keywords = Some(true);
            o.logging = Some(true);
            o.log_append = Some(true);
            o.log_raw = Some(true);
            o.legacy_algorithms = Some(true);
            o.auto_reconnect = Some(true);
            app.inspect(id);
            let mut h = Harness::builder()
                .with_size(egui::vec2(width as f32, 720.0))
                .with_max_steps(8)
                .build_ui_state(|ui, app: &mut App| app.show(ui), app);
            h.run_steps(4);
            for section in ["Connection", "Terminal", "Logging", "SSH"] {
                h.get_by_label(section).click();
                h.run_steps(4);
                let ctx = h.ctx.clone();
                let sheet = h
                    .state()
                    .settings_sheet_rect_for_test(&ctx)
                    .expect("no sheet");
                let boxes: Vec<_> = h
                    .query_all_by_role(egui::accesskit::Role::CheckBox)
                    .map(|n| (n.accesskit_node().label().unwrap_or_default(), n.rect()))
                    .collect();
                let tags = h
                    .query_all_by_label_contains("from ")
                    .chain(h.query_all_by_label("set here"))
                    .chain(h.query_all_by_label("×"));
                for node in tags {
                    let rect = node.rect();
                    let tag = node
                        .accesskit_node()
                        .label()
                        .or_else(|| node.accesskit_node().value())
                        .unwrap_or_default();
                    let at = format!("own={own} width={width} {section}: {tag} {rect:?}");
                    if rect.right() > sheet.right() - 16.0 {
                        wrong.push(format!("past the edge: {at}"));
                    }
                    for (name, b) in &boxes {
                        if rect.shrink(1.0).intersects(*b) {
                            wrong.push(format!("over {name:?} {b:?}: {at}"));
                        }
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong, first ones:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(20)].join("\n")
    );
}

/// Tab from the jump host field goes into its suggestions, Enter picks one, and Tab goes on
/// through the rest of the sheet to Done.
#[test]
fn tab_walks_the_jump_host_suggestions_and_goes_on_to_done() {
    let mut s = sample();
    let id = s.core_sw;
    s.app
        .config
        .add_session(None, "bastion", target("bastion.example"))
        .unwrap();
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_label("SSH").next().unwrap().click();
    h.run_steps(3);
    h.get_by_label("Jump host").click();
    h.run_steps(2);
    h.get_by_label("Jump host").type_text("bas");
    h.run_steps(3);
    let first = tab_through(&mut h, false, 1);
    assert!(first[0].starts_with("bastion ("), "Tab went to {first:?}");
    press_with(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    h.run_steps(3);
    let jump = h
        .state()
        .config
        .session(id)
        .unwrap()
        .settings
        .jump_host
        .clone();
    assert!(
        jump.as_deref()
            .is_some_and(|j| j.contains("bastion.example")),
        "nothing picked: {jump:?}"
    );
    assert_eq!(focused_name(&h), "Jump host", "after picking");
    let walk = tab_through(&mut h, false, 6);
    assert!(
        walk.iter().any(|n| n == "Done"),
        "Done is not reached: {walk:?}"
    );
}

/// Tab and Shift+Tab walk two jump host suggestions and the field with the list up all the
/// way, and Tab past the last one goes on to Port forwards.
#[test]
fn tab_walks_two_jump_host_suggestions_both_ways() {
    let mut s = sample();
    let id = s.core_sw;
    for name in ["bastion", "bastion-two"] {
        s.app
            .config
            .add_session(None, name, target(&format!("{name}.example")))
            .unwrap();
    }
    s.app.inspect(id);
    let mut h = harness(s.app);
    h.run_steps(3);
    h.get_all_by_label("SSH").next().unwrap().click();
    h.run_steps(3);
    h.get_by_label("Jump host").click();
    h.run_steps(2);
    h.get_by_label("Jump host").type_text("bas");
    h.run_steps(3);
    let both = |h: &Harness<'static, App>, at: &str| {
        for name in ["bastion (", "bastion-two ("] {
            assert!(
                h.query_all_by_label_contains(name).next().is_some(),
                "no {name} suggestion with the keyboard on {at}"
            );
        }
    };
    for (back, expected) in [
        (false, "bastion ("),
        (false, "bastion-two ("),
        (true, "bastion ("),
        (true, "Jump host"),
        (false, "bastion ("),
        (false, "bastion-two ("),
    ] {
        let at = tab_through(&mut h, back, 1).remove(0);
        assert!(
            at.starts_with(expected),
            "back={back}: {at:?}, not {expected:?}"
        );
        both(&h, &at);
    }
    let next = tab_through(&mut h, false, 1).remove(0);
    assert!(next.starts_with("Port forwards"), "past the last: {next:?}");
}

/// Where each painted text reading exactly `text` is.
fn painted_at(h: &Harness<'static, App>, text: &str) -> Vec<egui::Rect> {
    fn walk(shape: &egui::Shape, text: &str, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, out)),
            egui::Shape::Text(t) if t.galley.text() == text => {
                out.push(t.visual_bounding_rect());
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in &h.output().shapes {
        walk(&clipped.shape, text, &mut out);
    }
    out
}

/// The word that says a pane is broadcasting stays off the terminal, whose last row is
/// usually the prompt. In a split each pane says it on its strip.
#[test]
fn the_broadcast_word_does_not_cover_the_terminal() {
    for split in [false, true] {
        let mut app = App::new(location());
        app.add_demo_tab("core-sw1", None, b"");
        if split {
            app.split_demo_named("core-sw2", b"");
        }
        let mut h = harness(app);
        h.run_steps(3);
        let ctx = h.ctx.clone();
        h.state_mut()
            .run_command_for_test(&ctx, crate::app::Command::BroadcastAll);
        h.run_steps(3);
        let terminals: Vec<egui::Rect> = h
            .state()
            .window_pane_rects_for_test(0)
            .iter()
            .map(|(id, _)| h.state().terminal_rect_for_test(&h.ctx, *id).unwrap())
            .collect();
        assert_eq!(terminals.len(), if split { 2 } else { 1 });
        let words = painted_at(&h, "broadcast");
        for terminal in &terminals {
            assert!(
                !words.iter().any(|w| w.intersects(*terminal)),
                "split {split}: the word is over the terminal"
            );
        }
        if split {
            for terminal in &terminals {
                // The strip sits directly on the terminal it names.
                let strip = egui::Rect::from_min_max(
                    egui::pos2(terminal.left(), terminal.top() - 24.0),
                    egui::pos2(terminal.right(), terminal.top()),
                );
                assert!(
                    words.iter().any(|w| strip.contains(w.center())),
                    "a pane's strip does not say broadcast: {words:?} {strip:?}"
                );
            }
        }
    }
}

/// A zoomed pane's strip has "Zoomed" at its end already: "broadcast" goes to the left of it.
/// The strip's accessible name says it too, since the painted word is not read out.
#[test]
fn a_zoomed_pane_says_broadcast_beside_zoomed() {
    let mut app = App::new(location());
    app.add_demo_tab("core-sw1", None, b"");
    app.split_demo_named("core-sw2", b"");
    let mut h = harness(app);
    h.run_steps(3);
    h.key_press_modifiers(zoom_mods(), egui::Key::Z);
    h.run_steps(3);
    assert!(h.state().zoomed_for_test());
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::BroadcastAll);
    h.run_steps(3);
    let pane = h.state().focused_pane_for_test().unwrap();
    let terminal = h.state().terminal_rect_for_test(&h.ctx, pane).unwrap();
    // The tab says broadcast too: only the strip's words are looked at.
    let strip = h.get_by_label_contains(" pane, broadcast").rect();
    let on_strip = |text| {
        let mut found = painted_at(&h, text);
        found.retain(|r| strip.contains(r.center()));
        found
    };
    let broadcast = on_strip("broadcast");
    let zoomed = on_strip("Zoomed");
    assert_eq!((broadcast.len(), zoomed.len()), (1, 1));
    let (broadcast, zoomed) = (broadcast[0], zoomed[0]);
    assert!(
        broadcast.right() < zoomed.left(),
        "the words overlap: {broadcast:?} {zoomed:?}"
    );
    for word in [broadcast, zoomed] {
        assert!(!word.intersects(terminal), "{word:?} is over the terminal");
    }
    assert!(h.query_by_label_contains(" pane, broadcast").is_some());
}

/// Splits in the smallest window have no room for a long name, "broadcast" and the drag
/// handle side by side: the name is cut, the word stays whole and clear of the name, and the
/// handle sits above both.
#[test]
fn a_narrow_split_cuts_the_name_and_keeps_the_broadcast_word() {
    let mut app = App::new(location());
    let name = "distribution-switch-building-7-floor-3";
    app.add_demo_tab(name, None, b"");
    app.split_demo_named("core-sw2", b"");
    let mut h = harness(app);
    h.set_size(egui::vec2(420.0, 260.0));
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command_for_test(&ctx, crate::app::Command::BroadcastAll);
    h.run_steps(3);
    let strip = h.get_by_label(&format!("{name} pane, broadcast")).rect();
    // Over that pane, so that its handle shows.
    h.hover_at(egui::pos2(strip.center().x, strip.bottom() + 60.0));
    h.run_steps(3);
    let word = painted_at(&h, "broadcast")
        .into_iter()
        .find(|w| strip.contains(w.center()))
        .expect("the word is on the strip");
    assert!(
        strip.contains_rect(word),
        "{word:?} is cut off by {strip:?}"
    );
    let letters = painted_at(&h, name)
        .into_iter()
        .find(|r| strip.contains(r.center()))
        .expect("the name is on the strip");
    assert!(
        letters.right() < word.left(),
        "the name {letters:?} runs into the word {word:?}"
    );
    // The handle's bar is in the top 4 points of the strip.
    for text in [word, letters] {
        assert!(text.top() > strip.top() + 4.0, "{text:?} meets the handle");
    }
}

/// The words on the open tab, each with its colour and the fill painted behind it.
fn open_tab_words(h: &Harness<'static, App>, title: &str) -> Vec<(String, f32)> {
    fn flat<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| flat(s, out)),
            other => out.push(other),
        }
    }
    let mut shapes = Vec::new();
    for clipped in &h.output().shapes {
        flat(&clipped.shape, &mut shapes);
    }
    let centre = |t: &egui::epaint::TextShape| t.visual_bounding_rect().center();
    // The tab row is above everything else that names the session.
    let at = shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Text(t) if t.galley.text() == title => Some(centre(t)),
            _ => None,
        })
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap_or_else(|| {
            let painted: Vec<_> = shapes
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Text(t) => Some((t.galley.text(), centre(t))),
                    _ => None,
                })
                .collect();
            panic!("no title {title:?} among {painted:?}")
        });
    let (tab, fill) = shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Rect(r) if r.rect.contains(at) && r.fill.a() == 255 => {
                Some((r.rect, r.fill))
            }
            _ => None,
        })
        .next_back()
        .expect("a fill behind the title");
    shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Text(t) if tab.contains(centre(t)) => {
                let format = &t.galley.job.sections[0].format;
                let colour = t.override_text_color.unwrap_or(match format.color {
                    egui::Color32::PLACEHOLDER => t.fallback_color,
                    set => set,
                });
                Some((
                    t.galley.text().to_string(),
                    crate::style::contrast(colour, fill),
                ))
            }
            _ => None,
        })
        .collect()
}

/// The open tab takes its terminal's background, so what is written on it has to read on that,
/// also when the window is set to Light or Dark and the session's theme is the other one.
#[test]
fn the_open_tab_reads_when_the_window_and_the_terminal_differ() {
    for (appearance, theme) in [
        (linecon_config::Appearance::Light, "One Dark"),
        (linecon_config::Appearance::Dark, "Catppuccin Latte"),
    ] {
        let mut app = App::new(location());
        app.config.appearance = appearance;
        app.config.settings.theme = Some(theme.into());
        app.add_demo_tab("core-sw1", None, b"");
        let mut h = harness(app);
        h.run_steps(3);
        let words = open_tab_words(&h, "core-sw1");
        assert!(words.iter().any(|(w, _)| w == "core-sw1"), "{words:?}");
        for (word, ratio) in &words {
            assert!(
                *ratio >= 4.5,
                "{appearance:?} window, {theme}: {word:?} on the open tab is {ratio:.1}:1"
            );
        }
    }
}

/// A menu with more items than the window is tall scrolls, so that its last item can still be
/// reached with the mouse: in the menu row, on the terminal, on a tab and on a sidebar row.
#[test]
fn a_menu_taller_than_the_window_scrolls_to_its_last_item() {
    let mut cut_off = Vec::new();
    for (menu, last) in [
        ("Session", "Previous Pane"),
        ("File", "Quit"),
        ("View", "Session Settings"),
        ("terminal", "Move Pane to New Tab"),
        ("tab", "Move Pane to New Tab"),
        ("sidebar", "Delete"),
    ] {
        if cfg!(target_os = "macos") && menu != "terminal" && menu != "tab" && menu != "sidebar" {
            continue;
        }
        let s = sample();
        let core_sw = s.core_sw;
        let mut app = s.app;
        app.add_demo_tab("core-sw1", Some(core_sw), b"core-sw1# ");
        // The sidebar needs the width; every menu is tried at the smallest height.
        let width = if menu == "sidebar" { 800.0 } else { 420.0 };
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 260.0));
        let mut h = Harness::builder()
            .with_size(screen.size())
            .with_max_steps(8)
            .build_ui_state(|ui, app: &mut App| app.show(ui), app);
        h.run_steps(3);
        match menu {
            "terminal" => right_click_terminal_with(&mut h, egui::Modifiers::COMMAND),
            "tab" => {
                let at = h.get_by_label_contains("core-sw1, ").rect().center();
                h.hover_at(at);
                h.run_steps(2);
                secondary_click_at(&mut h, at, egui::Modifiers::NONE);
            }
            "sidebar" => {
                let at = h.get_by_label("Core switches").rect().center();
                h.hover_at(at);
                h.run_steps(2);
                secondary_click_at(&mut h, at, egui::Modifiers::NONE);
            }
            title => off_tab_row_menu(&h, title).click(),
        }
        h.run_steps(4);
        let item = |h: &Harness<'static, App>| {
            h.query_all_by_label_contains(last)
                .last()
                .unwrap_or_else(|| panic!("the {menu} menu has no {last:?}"))
                .rect()
        };
        let at = item(&h);
        h.hover_at(egui::pos2(at.center().x, 130.0));
        h.run_steps(2);
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -2000.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(30);
        let at = item(&h);
        if !screen.contains_rect(at) {
            cut_off.push(format!("{menu}: {last} at {at:?}"));
        }
    }
    assert!(cut_off.is_empty(), "out of the window: {cut_off:#?}");
}

/// The window sizes the menu tests below try: the default, a small one and the smallest, then
/// the smallest with everything twice as large.
#[cfg(not(target_os = "macos"))]
const MENU_TEST_SIZES: [(egui::Vec2, f32); 4] = [
    (egui::vec2(1100.0, 720.0), 1.0),
    (egui::vec2(560.0, 380.0), 1.0),
    (egui::vec2(420.0, 260.0), 1.0),
    (egui::vec2(210.0, 130.0), 4.0),
];

/// One live session in a window of this size.
#[cfg(not(target_os = "macos"))]
fn live_session_in(size: egui::Vec2, pixels_per_point: f32) -> Harness<'static, App> {
    let s = sample();
    let mut app = s.app;
    app.add_demo_tab("core-sw1", Some(s.core_sw), b"core-sw1# ");
    app.set_all_live_for_test();
    let mut h = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(pixels_per_point)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    h.run_steps(3);
    h
}

/// Presses or lets go of a mouse button, one frame.
#[cfg(not(target_os = "macos"))]
fn mouse_button(
    h: &mut Harness<'static, App>,
    pos: egui::Pos2,
    button: egui::PointerButton,
    pressed: bool,
) {
    h.event(egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    });
    h.step();
}

/// Every item of a menu stays on one line. The scroll bar of a menu that's taller than the
/// window took room from the longest item, whose name broke in two.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_menu_keeps_each_item_on_one_line() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let mut wrong = Vec::new();
    for size in [egui::vec2(1100.0, 1400.0), egui::vec2(1100.0, 720.0)] {
        let titles = live_session_in(size, 1.0).state().menu_titles_for_test();
        for (index, title) in titles.iter().enumerate() {
            let mut h = live_session_in(size, 1.0);
            off_tab_row_menu(&h, title).click();
            h.run_steps(6);
            let (_, popup) = h.state().menu_popups_for_test()[index];
            let menu = h.ctx.memory(|m| m.area_rect(popup)).unwrap();
            let rows: Vec<_> = h
                .query_all_by_role(Role::Button)
                // The tab behind the menu has a close button, which starts further right.
                .filter(|n| menu.contains(n.rect().left_center()))
                .filter(|n| n.rect().left() < menu.left() + 12.0)
                .map(|n| (n.accesskit_node().label().unwrap_or_default(), n.rect()))
                .collect();
            assert!(!rows.is_empty(), "{title} shows no items at {size:?}");
            let one_line = rows.iter().map(|r| r.1.height()).fold(f32::MAX, f32::min);
            for (label, rect) in rows {
                if rect.height() > one_line + 1.0 || rect.right() > menu.right() {
                    wrong.push(format!(
                        "{title} at {size:?}: {label:?} {rect:?} in {menu:?}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A menu opens below the row of titles and stays there, scrolling when there's no room for
/// all of it. It used to move up over the row.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_menu_never_covers_its_own_title() {
    let mut covered = Vec::new();
    for (size, ppp) in MENU_TEST_SIZES {
        let titles = live_session_in(size, ppp).state().menu_titles_for_test();
        for (index, title) in titles.iter().enumerate() {
            let mut h = live_session_in(size, ppp);
            let at = off_tab_row_menu(&h, title).rect();
            h.hover_at(at.center());
            h.run_steps(2);
            mouse_button(&mut h, at.center(), egui::PointerButton::Primary, true);
            mouse_button(&mut h, at.center(), egui::PointerButton::Primary, false);
            h.run_steps(4);
            let (title_id, popup) = h.state().menu_popups_for_test()[index];
            // The part of the title that can be clicked: at the smallest size the window ends
            // partway down the last row.
            let at = h.ctx.read_response(title_id).unwrap().interact_rect;
            assert!(
                egui::Popup::is_id_open(&h.ctx, popup),
                "{title} did not open at {size:?}"
            );
            let menu = h.ctx.memory(|m| m.area_rect(popup)).unwrap();
            // The menu's border meets the title's outline, a point of overlap.
            if menu.top() < at.bottom() - 1.0 || menu.bottom() > size.y + 0.5 {
                covered.push(format!("{title} {at:?} at {size:?}: {menu:?}"));
            }
        }
    }
    assert!(covered.is_empty(), "over their titles: {covered:#?}");
}

/// Clicking Session a second time closes its menu. The menu used to open over the title with
/// Reconnect under the pointer, so the second click dropped the connection.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_second_click_on_the_session_menu_leaves_the_session_alone() {
    let mut harmed = Vec::new();
    for (size, ppp) in MENU_TEST_SIZES {
        // Frames between the two clicks, and how long the first and second press are held.
        for (what, between, first_held, second_held) in [
            ("two clicks", 30, 1, 1),
            ("a double click", 1, 1, 1),
            ("a slow double click", 24, 6, 6),
            ("a first press held, then a click", 10, 70, 1),
            ("a second press held", 10, 1, 70),
        ] {
            let mut h = live_session_in(size, ppp);
            let at = off_tab_row_menu(&h, "Session").rect().center();
            h.hover_at(at);
            h.run_steps(2);
            for held in [first_held, second_held] {
                mouse_button(&mut h, at, egui::PointerButton::Primary, true);
                h.run_steps(held);
                mouse_button(&mut h, at, egui::PointerButton::Primary, false);
                h.run_steps(between);
            }
            if !h.state().focused_is_live_for_test() {
                harmed.push(format!("{what} at {size:?} dropped the session"));
            }
            if !h.state().focused_sent_for_test().is_empty() {
                harmed.push(format!("{what} at {size:?} sent something"));
            }
        }
    }
    assert!(harmed.is_empty(), "{harmed:#?}");
}

/// The list of all tabs stays below its button however many tabs there are.
#[cfg(not(target_os = "macos"))]
#[test]
fn the_list_of_all_tabs_never_covers_its_button() {
    for (size, ppp) in MENU_TEST_SIZES {
        let mut app = App::new(location());
        for n in 0..60 {
            app.add_demo_tab(&format!("core-switch-{n:02}.example.net"), None, b"");
        }
        app.set_active_tab_for_test(0);
        let mut h = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(ppp)
            .with_max_steps(8)
            .build_ui_state(|ui, app: &mut App| app.show(ui), app);
        h.run_steps(3);
        let at = h.get_by_label("All tabs").rect().center();
        for _ in 0..2 {
            mouse_button(&mut h, at, egui::PointerButton::Primary, true);
            mouse_button(&mut h, at, egui::PointerButton::Primary, false);
            h.run_steps(10);
        }
        assert!(
            !egui::Popup::is_any_open(&h.ctx),
            "a second click left the list open at {size:?}"
        );
        assert_eq!(
            h.state().active_tab_for_test(),
            0,
            "a second click chose a tab at {size:?}"
        );
    }
}

/// A right-click menu may open over the place that was clicked. Letting go of the button there,
/// at once or late, or right-clicking again must not choose the item that lands on it.
#[cfg(not(target_os = "macos"))]
#[test]
fn letting_go_of_a_right_click_chooses_nothing_from_its_menu() {
    for (size, ppp) in MENU_TEST_SIZES {
        for place in ["terminal", "tab", "sidebar"] {
            // The sidebar only shows its rows in a wide window.
            let size = if place == "sidebar" {
                egui::vec2(size.x.max(800.0), size.y)
            } else {
                size
            };
            for held in [1, 70] {
                let mut h = live_session_in(size, ppp);
                let at = match place {
                    "terminal" => h.state().window_pane_rects_for_test(0)[0].1.center(),
                    "tab" => h.get_by_label_contains("core-sw1, ").rect().center(),
                    _ => h.get_by_label("Core switches").rect().center(),
                };
                let before = format!("{:?}", h.state().config_for_test());
                h.hover_at(at);
                h.run_steps(2);
                if place == "terminal" {
                    h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
                }
                for _ in 0..2 {
                    mouse_button(&mut h, at, egui::PointerButton::Secondary, true);
                    h.run_steps(held);
                    mouse_button(&mut h, at, egui::PointerButton::Secondary, false);
                    h.run_steps(6);
                }
                let what = format!("{place} at {size:?}, held {held} frames");
                assert!(h.state().focused_is_live_for_test(), "{what}");
                assert!(h.state().focused_sent_for_test().is_empty(), "{what}");
                assert_eq!(
                    format!("{:?}", h.state().config_for_test()),
                    before,
                    "{what}"
                );
            }
        }
    }
}

/// Walking a menu that scrolls with the keyboard brings the item with the keyboard into view.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_scrolled_menu_follows_the_keyboard() {
    let s = sample();
    let mut app = s.app;
    app.add_demo_tab("core-sw1", Some(s.core_sw), b"core-sw1# ");
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 260.0));
    let mut h = Harness::builder()
        .with_size(screen.size())
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    h.run_steps(3);
    for key in [egui::Key::F10, egui::Key::ArrowDown] {
        h.key_press(key);
        h.run_steps(4);
    }
    let mut reached = false;
    for _ in 0..20 {
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(20);
        if menu_item_has_keyboard(&h, "Quit") {
            let at = h.get_by_label_contains("Quit").rect();
            assert!(screen.contains_rect(at), "Quit is at {at:?}");
            reached = true;
            break;
        }
    }
    assert!(reached, "Down never reached Quit");
}

/// A tab with the update notice ready to come and go, and `setup` done to it before the
/// first frame.
fn notice_harness(setup: impl FnOnce(&mut App)) -> Harness<'static, App> {
    let mut app = app_with_updates(Some(true));
    app.add_demo_tab("core-sw1", None, b"");
    setup(&mut app);
    let mut h = harness(app);
    h.run_steps(3);
    h
}

/// The update notice pushes the panes down as it appears and lets them up as it goes.
/// Neither may move the keyboard on a question: the next Enter would give another answer
/// from the one chosen.
#[test]
fn the_update_notice_leaves_the_keyboard_where_it_was() {
    use crate::sftp_pane::{Question, SftpPane};
    use linecon_engine::tls::Reason;
    type Setup = Box<dyn Fn(&mut App)>;
    let asked =
        |pending: fn() -> Pending| -> Setup { Box::new(move |a| a.demo_pending(pending())) };
    let cases: Vec<(&str, &str, Setup)> = vec![
        (
            "new host key",
            "Cancel",
            asked(|| Pending::HostKey(host_key_prompt(Vec::new(), false))),
        ),
        (
            "changed host key",
            "Connect once",
            asked(|| Pending::HostKey(host_key_prompt(vec!["ssh-ed25519".into()], true))),
        ),
        (
            "new certificate",
            "Cancel",
            asked(|| Pending::Cert(cert_decision(Reason::Unknown, None))),
        ),
        (
            "changed certificate",
            "Trust and remember",
            asked(|| Pending::Cert(cert_decision(Reason::Changed, Some("ef")))),
        ),
        (
            "sign-in",
            "Cancel",
            asked(|| {
                Pending::Prompt(Prompt {
                    name: None,
                    instruction: None,
                    from_server: false,
                    error: None,
                    fields: vec![linecon_engine::PromptField {
                        text: "Password: ".into(),
                        echo: false,
                        hover: None,
                    }],
                })
            }),
        ),
        (
            "old algorithms",
            "Close",
            Box::new(|a| a.demo_failure(failure())),
        ),
        (
            "serial port",
            "Close",
            Box::new(|a| a.demo_closed_reason("Opening '/dev/ttyUSB9': No such file or directory")),
        ),
        (
            "disconnected bar",
            "Close",
            Box::new(|a| a.demo_closed_reason("Connection reset by peer")),
        ),
        (
            "file browser host key",
            "Cancel",
            Box::new(|a| {
                let pane = SftpPane::demo("/home/netops", Vec::new());
                pane.state.lock().unwrap().question =
                    Some(Question::HostKey(host_key_prompt(Vec::new(), false)));
                a.demo_files(pane);
            }),
        ),
    ];
    let notice = "linecon0 0.0.9 is available";
    let region = egui::accesskit::Role::Label;
    let mut moved = Vec::new();
    for (case, answer, setup) in &cases {
        for appearing in [true, false] {
            let mut h = notice_harness(|a| {
                if !appearing {
                    a.offer_update("0.0.9", true);
                }
                setup(a);
            });
            off_tab_row(&h, egui_kittest::kittest::By::new().label(answer)).focus();
            h.run_steps(3);
            assert!(has_keyboard(&h, answer), "{case}: {answer} not focused");
            if appearing {
                h.state_mut().offer_update("0.0.9", true);
            } else {
                h.get_by_role_and_label(region, notice);
                h.state_mut().finish_update_check_for_test(false, Ok(None));
            }
            h.run_steps(5);
            assert_eq!(
                h.query_by_role_and_label(region, notice).is_some(),
                appearing,
                "{case}"
            );
            if !has_keyboard(&h, answer) {
                moved.push((*case, appearing));
            }
        }
    }
    assert!(moved.is_empty(), "(question, notice appearing): {moved:?}");
}
