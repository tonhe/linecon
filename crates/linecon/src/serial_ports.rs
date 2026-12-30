//! Finds serial ports and offers settings for common console cables. Scans device
//! names directly: a libudev dependency would break the portable Linux binary.

use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg_attr(windows, allow(dead_code))]
/// Picks console-capable devices out of a directory listing. On macOS the `cu.`
/// names are the ones that open without waiting for carrier.
pub fn filter_device_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    const PREFIXES: [&str; 5] = ["ttyUSB", "ttyACM", "cu.usb", "cu.serial", "cu.SLAB"];
    let mut found: Vec<String> = names
        .filter(|n| PREFIXES.iter().any(|p| n.starts_with(p)) || n.starts_with("cu.wch"))
        .map(|n| format!("/dev/{n}"))
        .collect();
    found.sort();
    found
}

#[cfg_attr(not(windows), allow(dead_code))]
/// Parses `reg query HKLM\HARDWARE\DEVICEMAP\SERIALCOMM` output into port names.
pub fn parse_serialcomm(text: &str) -> Vec<String> {
    let mut found: Vec<String> = text
        .lines()
        .filter(|l| l.contains("REG_SZ"))
        .filter_map(|l| l.split_whitespace().last())
        .filter(|p| p.starts_with("COM"))
        .map(str::to_string)
        .collect();
    found.sort_by_key(|p| p[3..].parse::<u32>().unwrap_or(u32::MAX));
    found
}

/// A serial port that is present: the device name that gets saved, and what to
/// show for it so two adapters can be told apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortInfo {
    pub name: String,
    pub label: String,
}

#[cfg_attr(windows, allow(dead_code))]
/// Turns a `/dev/serial/by-id` name such as `usb-FTDI_FT232R_USB_UART_A5-if00-port0`
/// into the words a person would use.
pub fn describe_by_id(name: &str) -> String {
    let name = ["usb-", "pci-", "platform-"]
        .iter()
        .find_map(|p| name.strip_prefix(p))
        .unwrap_or(name);
    let mut end = name.len();
    if let Some(at) = name.rfind("-if") {
        let tail = &name[at + 3..];
        let digits = tail.split('-').next().unwrap_or("");
        let rest = &tail[digits.len()..];
        let port_ok = rest.is_empty()
            || rest
                .strip_prefix("-port")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit()) && port_ok {
            end = at;
        }
    }
    name[..end].replace('_', " ")
}

#[cfg_attr(not(windows), allow(dead_code))]
/// Reads `reg query ... /v FriendlyName` output for ports: a list of
/// (`COM3`, `USB Serial Port (COM3)`).
pub fn parse_friendly_names(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter(|l| l.contains("FriendlyName") && l.contains("REG_SZ"))
        .filter_map(|l| l.split_once("REG_SZ").map(|(_, v)| v.trim().to_string()))
        .filter_map(|friendly| {
            let open = friendly.rfind("(COM")?;
            let port = friendly[open + 1..].strip_suffix(')')?;
            Some((port.to_string(), friendly.clone()))
        })
        .collect()
}

/// Why a serial port would not open, in terms the person can act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenProblem {
    Missing,
    NoAccess,
    InUse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenFailure {
    pub port: String,
    pub problem: OpenProblem,
}

impl OpenFailure {
    /// Reads the engine's text for a failed serial open. `None` for anything else.
    pub fn parse(reason: &str) -> Option<Self> {
        let at = reason.find("Opening ")?;
        let rest = &reason[at..];
        let open = rest.find('\'')?;
        let close = rest[open + 1..].find('\'')? + open + 1;
        let port = rest[open + 1..close].to_string();
        let cause = rest[close + 1..].to_lowercase();
        let problem = if cause.contains("no such file")
            || cause.contains("cannot find the file")
            || cause.contains("cannot find the path")
        {
            OpenProblem::Missing
        } else if cause.contains("permission denied") {
            OpenProblem::NoAccess
        } else if cause.contains("resource busy")
            || cause.contains("device or resource busy")
            || cause.contains("access is denied")
        {
            OpenProblem::InUse
        } else {
            return None;
        };
        Some(OpenFailure { port, problem })
    }

    /// What went wrong, short enough for a tab's name or a hover, to follow "Couldn't
    /// connect: ". The card says the same and what to do about it.
    pub fn short(&self) -> String {
        let port = &self.port;
        match self.problem {
            OpenProblem::Missing => format!("{port} is not connected"),
            OpenProblem::NoAccess => format!("no access to {port}"),
            OpenProblem::InUse => format!("{port} is in use by another program"),
        }
    }

    /// What went wrong and what to do about it.
    pub fn explain(&self) -> String {
        let port = &self.port;
        match self.problem {
            OpenProblem::Missing => {
                format!("{port} is not connected. Plug the adapter in and try again.")
            }
            OpenProblem::NoAccess => format!(
                "You don't have access to {port}. Add your user to the group that owns it \
                 (shown by `ls -l {port}`, usually dialout or uucp), then log out and back in."
            ),
            OpenProblem::InUse => {
                format!("{port} is in use by another program. Close it there and try again.")
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    static TEST_PORTS: std::cell::RefCell<Option<Option<Vec<PortInfo>>>> = const { std::cell::RefCell::new(None) };
}

/// Makes `list_ports` answer with this list on this thread, or `None` for no answer yet.
#[cfg(test)]
pub fn set_ports_for_test(ports: Option<Vec<PortInfo>>) {
    TEST_PORTS.with(|p| *p.borrow_mut() = Some(ports));
}

/// The serial ports present, looked up again when the last answer is a few seconds old. The UI
/// asks on every frame while a serial session's settings are open. `None` until the first
/// answer. `ctx` is asked for a frame when a new one is in.
pub fn list_ports(ctx: &egui::Context) -> Option<Vec<PortInfo>> {
    #[cfg(test)]
    if let Some(ports) = TEST_PORTS.with(|p| p.borrow().clone()) {
        return ports;
    }
    static PORTS: PortList = PortList::new();
    let ctx = ctx.clone();
    PORTS.ask(scan, move || ctx.request_repaint())
}

/// The last answer from a scan, and whether another is on its way. A scan has its own thread:
/// on Windows it runs two programs, and the window can't wait for them.
struct PortList(Mutex<Scanned>);

struct Scanned {
    ports: Option<Vec<PortInfo>>,
    at: Option<Instant>,
    running: bool,
}

impl PortList {
    const fn new() -> Self {
        Self(Mutex::new(Scanned {
            ports: None,
            at: None,
            running: false,
        }))
    }

    /// The last answer, starting `scan` if that is old and none is running. `found` is called
    /// when the new answer is in.
    fn ask(
        &'static self,
        scan: impl FnOnce() -> Vec<PortInfo> + Send + 'static,
        found: impl FnOnce() + Send + 'static,
    ) -> Option<Vec<PortInfo>> {
        let mut last = self.0.lock().unwrap();
        let fresh = last
            .at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(3));
        if !fresh && !last.running {
            let started = std::thread::Builder::new()
                .name("serial-ports".into())
                .spawn(move || {
                    let ports = scan();
                    *self.0.lock().unwrap() = Scanned {
                        ports: Some(ports),
                        at: Some(Instant::now()),
                        running: false,
                    };
                    found();
                });
            last.running = started.is_ok();
        }
        last.ports.clone()
    }
}

#[cfg(windows)]
fn scan() -> Vec<PortInfo> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let reg = |args: &[&str]| {
        std::process::Command::new(linecon_config::system_tool::windows_program("reg", true))
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default()
    };
    let names = parse_serialcomm(&reg(&["query", r"HKLM\HARDWARE\DEVICEMAP\SERIALCOMM"]));
    let friendly = parse_friendly_names(&reg(&[
        "query",
        r"HKLM\SYSTEM\CurrentControlSet\Enum\USB",
        "/s",
        "/v",
        "FriendlyName",
    ]));
    names
        .into_iter()
        .map(|name| {
            let label = friendly
                .iter()
                .find(|(port, _)| *port == name)
                .map(|(_, f)| f.clone())
                .unwrap_or_else(|| name.clone());
            PortInfo { name, label }
        })
        .collect()
}

#[cfg(not(windows))]
fn scan() -> Vec<PortInfo> {
    let Ok(entries) = std::fs::read_dir("/dev") else {
        return Vec::new();
    };
    let names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    // /dev/serial/by-id links carry the maker and model, where the system has them.
    let mut described: Vec<(String, String)> = Vec::new();
    if let Ok(links) = std::fs::read_dir("/dev/serial/by-id") {
        for link in links.flatten() {
            let (Ok(id), Ok(target)) = (
                link.file_name().into_string(),
                std::fs::read_link(link.path()),
            ) else {
                continue;
            };
            if let Some(dev) = target.file_name().and_then(|n| n.to_str()) {
                described.push((format!("/dev/{dev}"), describe_by_id(&id)));
            }
        }
    }
    filter_device_names(names.iter().map(String::as_str))
        .into_iter()
        .map(|name| {
            let label = described
                .iter()
                .find(|(dev, _)| *dev == name)
                .map(|(_, what)| format!("{what}, {name}"))
                .unwrap_or_else(|| name.clone());
            PortInfo { name, label }
        })
        .collect()
}

/// Line settings for common console cables.
pub struct ConsolePreset {
    pub label: &'static str,
    pub baud: u32,
    pub data_bits: u8,
    pub parity: linecon_config::Parity,
}

pub const CONSOLE_PRESETS: [ConsolePreset; 4] = [
    ConsolePreset {
        label: "9600 8N1: Cisco, Juniper, Arista, HP",
        baud: 9600,
        data_bits: 8,
        parity: linecon_config::Parity::None,
    },
    ConsolePreset {
        label: "115200 8N1: MikroTik, Ubiquiti, Linux",
        baud: 115_200,
        data_bits: 8,
        parity: linecon_config::Parity::None,
    },
    ConsolePreset {
        label: "19200 8N1: older gear",
        baud: 19_200,
        data_bits: 8,
        parity: linecon_config::Parity::None,
    },
    ConsolePreset {
        label: "9600 7E1: old terminal servers",
        baud: 9600,
        data_bits: 7,
        parity: linecon_config::Parity::Even,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_port_scan_does_not_hold_up_the_window() {
        static PORTS: PortList = PortList::new();
        let (answer, wait) = std::sync::mpsc::channel::<Vec<PortInfo>>();
        let (found, told) = std::sync::mpsc::channel();
        let (asked, reply) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let first = PORTS.ask(
                move || wait.recv().unwrap_or_default(),
                move || found.send(()).unwrap(),
            );
            // Asked again on the next frame: the scan that is running is enough.
            let second = PORTS.ask(|| panic!("a second scan started"), || {});
            asked.send((first, second)).unwrap();
        });
        let (first, second) = reply
            .recv_timeout(Duration::from_secs(5))
            .expect("the window's thread is still waiting for the scan");
        assert!(first.is_none() && second.is_none(), "nothing is known yet");

        answer
            .send(vec![PortInfo {
                name: "COM3".into(),
                label: "USB Serial Port (COM3)".into(),
            }])
            .unwrap();
        told.recv_timeout(Duration::from_secs(5))
            .expect("the window is told when the scan is done");
        let ports = PORTS
            .ask(|| panic!("a fresh answer was scanned for again"), || {})
            .expect("the scan's answer");
        assert_eq!(ports.len(), 1);
        assert_eq!(ports[0].name, "COM3");
    }

    #[test]
    fn finds_console_devices_only() {
        let names = [
            "ttyUSB1",
            "ttyUSB0",
            "ttyACM0",
            "tty1",
            "sda",
            "cu.usbserial-A1",
            "tty.usbserial-A1",
            "cu.Bluetooth",
        ];
        assert_eq!(
            filter_device_names(names.into_iter()),
            [
                "/dev/cu.usbserial-A1",
                "/dev/ttyACM0",
                "/dev/ttyUSB0",
                "/dev/ttyUSB1"
            ]
        );
    }

    #[test]
    fn parses_the_windows_port_list() {
        let text = "\r\nHKEY_LOCAL_MACHINE\\HARDWARE\\DEVICEMAP\\SERIALCOMM\r\n\
    \\Device\\VCP0    REG_SZ    COM10\r\n    \\Device\\Serial0    REG_SZ    COM3\r\n";
        assert_eq!(parse_serialcomm(text), ["COM3", "COM10"]);
        assert!(parse_serialcomm("ERROR: not found").is_empty());
    }

    #[test]
    fn by_id_names_become_words() {
        assert_eq!(
            describe_by_id("usb-FTDI_FT232R_USB_UART_A50285BI-if00-port0"),
            "FTDI FT232R USB UART A50285BI"
        );
        assert_eq!(
            describe_by_id("usb-Prolific_PL2303-if01"),
            "Prolific PL2303"
        );
        assert_eq!(describe_by_id("usb-Odd_Name"), "Odd Name");
    }

    #[test]
    fn reads_windows_friendly_names() {
        let text = "HKEY_LOCAL_MACHINE\\SYSTEM\\X\\0000\r\n    FriendlyName    REG_SZ    \
            USB Serial Port (COM3)\r\n    FriendlyName    REG_SZ    Some Camera\r\n";
        assert_eq!(
            parse_friendly_names(text),
            [("COM3".to_string(), "USB Serial Port (COM3)".to_string())]
        );
    }

    #[test]
    fn open_failures_are_told_apart() {
        let parse = |t: &str| OpenFailure::parse(t).map(|f| (f.port, f.problem));
        assert_eq!(
            parse("unable to open connection: Opening serial port '/dev/ttyUSB7': No such file or directory"),
            Some(("/dev/ttyUSB7".into(), OpenProblem::Missing))
        );
        assert_eq!(
            parse(
                "unable to open connection: Opening serial port '/dev/ttyUSB0': Permission denied"
            ),
            Some(("/dev/ttyUSB0".into(), OpenProblem::NoAccess))
        );
        assert_eq!(
            parse("unable to open connection: Opening serial port '/dev/ttyUSB0': Device or resource busy"),
            Some(("/dev/ttyUSB0".into(), OpenProblem::InUse))
        );
        assert_eq!(
            parse("unable to open connection: Opening 'COM3': Access is denied."),
            Some(("COM3".into(), OpenProblem::InUse))
        );
        assert_eq!(parse("Connection timed out"), None);
        assert_eq!(parse("Opening serial port 'COM3': Something odd"), None);
    }
}
