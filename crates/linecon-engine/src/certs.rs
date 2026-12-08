//! What is remembered about the certificates of `telnets` servers, so a changed one is
//! noticed like a changed SSH host key.
//!
//! One record per name and port: either the certificate's public key pin (SHA-256 of its
//! SubjectPublicKeyInfo, which survives a renewal that keeps the key), or a mark that the
//! server presented a chain a public authority vouched for. The mark means a later
//! self-signed certificate is a change worth a warning, not a first sight.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::hostkeys::{decode_host, encode_host};

/// The word in a line's third field that marks a public-authority host.
const PUBLIC: &str = "public";

/// What is known about one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertRecord {
    /// A certificate was trusted by the user (or replaced one the user trusted).
    Pinned(Pin),
    /// The server's chain was valid for its name under the system's authorities.
    Public,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    /// Lowercase hex SHA-256 of the SubjectPublicKeyInfo. This is what is compared.
    pub spki: String,
    /// Lowercase hex SHA-256 of the whole certificate, shown on the card.
    pub cert: String,
    /// The day it was first trusted, `YYYY-MM-DD`, as the caller wrote it.
    pub first_trusted: String,
}

pub trait CertStore: Send + Sync {
    /// `host` is a name from `canonical_host`.
    fn get(&self, host: &str, port: i32) -> Option<CertRecord>;
    /// Remembers the pin, replacing whatever was there.
    fn pin(&self, host: &str, port: i32, pin: Pin);
    /// Remembers that a public authority vouched for this server, replacing any pin.
    fn mark_public(&self, host: &str, port: i32);
    /// Forgets the server, so the next connection asks again. True if it was there.
    fn forget(&self, host: &str, port: i32) -> bool;
}

/// The name a record is kept under: as typed, lowercased, one trailing dot removed, IPv6
/// brackets and `%scope` removed. Never the address a name resolved to. None for a name
/// with non-ASCII characters or no characters: those are refused, not guessed at.
pub fn canonical_host(typed: &str) -> Option<String> {
    let mut name = typed.trim();
    if let Some(inner) = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
        name = inner;
    }
    if name.contains(':') {
        // An IPv6 literal: the zone is local to this machine and not part of the identity.
        name = name.split('%').next().unwrap_or(name);
    }
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.is_empty() || !name.is_ascii() || name.chars().any(|c| c.is_control() || c == ' ') {
        return None;
    }
    Some(name.to_ascii_lowercase())
}

type Records = HashMap<(String, i32), CertRecord>;

fn parse(text: &str) -> Records {
    let mut out = Records::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        let Ok(port) = f.get(1).copied().unwrap_or("").parse::<i32>() else {
            continue;
        };
        let record = match f.as_slice() {
            [_, _, PUBLIC] => CertRecord::Public,
            [_, _, spki, cert, date] => CertRecord::Pinned(Pin {
                spki: spki.to_string(),
                cert: cert.to_string(),
                first_trusted: date.to_string(),
            }),
            // A damaged line costs only itself.
            _ => continue,
        };
        out.insert((decode_host(f[0]), port), record);
    }
    out
}

fn render(records: &Records) -> Vec<String> {
    let mut lines: Vec<String> = records
        .iter()
        .map(|((host, port), record)| {
            let host = encode_host(host);
            match record {
                CertRecord::Public => format!("{host} {port} {PUBLIC}"),
                CertRecord::Pinned(p) => {
                    format!("{host} {port} {} {} {}", p.spki, p.cert, p.first_trusted)
                }
            }
        })
        .collect();
    lines.sort();
    lines
}

/// Keeps records for the life of the process.
#[derive(Default)]
pub struct MemoryCerts {
    records: Mutex<Records>,
}

impl CertStore for MemoryCerts {
    fn get(&self, host: &str, port: i32) -> Option<CertRecord> {
        self.records
            .lock()
            .unwrap()
            .get(&(host.to_string(), port))
            .cloned()
    }
    fn pin(&self, host: &str, port: i32, pin: Pin) {
        self.records
            .lock()
            .unwrap()
            .insert((host.to_string(), port), CertRecord::Pinned(pin));
    }
    fn mark_public(&self, host: &str, port: i32) {
        self.records
            .lock()
            .unwrap()
            .insert((host.to_string(), port), CertRecord::Public);
    }
    fn forget(&self, host: &str, port: i32) -> bool {
        self.records
            .lock()
            .unwrap()
            .remove(&(host.to_string(), port))
            .is_some()
    }
}

/// One line per server: `host port spki-hex cert-hex date`, or `host port public`.
/// Every change is made on what is on disk at that moment, under a lock, so the window and
/// the command line lose nothing of each other's.
pub struct CertsFile {
    path: PathBuf,
}

impl CertsFile {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let me = Self {
            path: path.to_path_buf(),
        };
        me.read()?;
        Ok(me)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read(&self) -> std::io::Result<Records> {
        match fs::read(&self.path) {
            Ok(data) => Ok(parse(&String::from_utf8_lossy(&data))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Records::new()),
            Err(e) => Err(e),
        }
    }

    fn save(&self, records: &Records) -> std::io::Result<()> {
        let tmp = self.path.with_extension("tmp");
        let mut file = crate::private_files::create(&tmp)?;
        for line in render(records) {
            writeln!(file, "{line}")?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(tmp, &self.path)
    }

    /// Applies `change` to what is on disk and writes it back. Returns what `change` did.
    fn edit<T>(&self, change: impl FnOnce(&mut Records) -> T) -> std::io::Result<T> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let lock = crate::private_files::open_for_lock(&self.path.with_extension("lock"))?;
        lock.lock()?;
        let mut records = self.read()?;
        let out = change(&mut records);
        self.save(&records)?;
        Ok(out)
    }

    fn report(&self, result: std::io::Result<()>) {
        if let Err(e) = result {
            eprintln!("could not save {}: {e}", self.path.display());
        }
    }
}

impl CertStore for CertsFile {
    fn get(&self, host: &str, port: i32) -> Option<CertRecord> {
        self.read().ok()?.remove(&(host.to_string(), port))
    }
    fn pin(&self, host: &str, port: i32, pin: Pin) {
        let r = self.edit(|r| {
            r.insert((host.to_string(), port), CertRecord::Pinned(pin));
        });
        self.report(r);
    }
    fn mark_public(&self, host: &str, port: i32) {
        let r = self.edit(|r| {
            r.insert((host.to_string(), port), CertRecord::Public);
        });
        self.report(r);
    }
    fn forget(&self, host: &str, port: i32) -> bool {
        match self.edit(|r| r.remove(&(host.to_string(), port)).is_some()) {
            Ok(found) => found,
            Err(e) => {
                eprintln!("could not save {}: {e}", self.path.display());
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("linecon-certs-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("known_certs")
    }

    fn pin(n: u8) -> Pin {
        Pin {
            spki: format!("{n:02x}").repeat(32),
            cert: format!("{:02x}", n + 1).repeat(32),
            first_trusted: "2026-12-08".into(),
        }
    }

    fn stores(test: &str) -> Vec<(Box<dyn CertStore>, &'static str)> {
        vec![
            (Box::new(MemoryCerts::default()), "memory"),
            (Box::new(CertsFile::open(&temp(test)).unwrap()), "file"),
        ]
    }

    #[test]
    fn unknown_then_pinned_then_replaced_by_public_and_back() {
        for (s, kind) in stores("replace") {
            assert_eq!(s.get("a.example", 992), None, "{kind}");
            s.pin("a.example", 992, pin(1));
            assert_eq!(
                s.get("a.example", 992),
                Some(CertRecord::Pinned(pin(1))),
                "{kind}"
            );
            assert_eq!(
                s.get("a.example", 993),
                None,
                "{kind}: another port is another server"
            );
            s.mark_public("a.example", 992);
            assert_eq!(s.get("a.example", 992), Some(CertRecord::Public), "{kind}");
            s.pin("a.example", 992, pin(3));
            assert_eq!(
                s.get("a.example", 992),
                Some(CertRecord::Pinned(pin(3))),
                "{kind}"
            );
        }
    }

    #[test]
    fn forgetting_removes_the_record_and_says_whether_it_was_there() {
        for (s, kind) in stores("forget") {
            s.pin("a.example", 992, pin(1));
            assert!(s.forget("a.example", 992), "{kind}");
            assert_eq!(s.get("a.example", 992), None, "{kind}");
            assert!(!s.forget("a.example", 992), "{kind}");
        }
    }

    #[test]
    fn the_file_round_trips_and_names_cannot_add_lines() {
        let path = temp("trip");
        let s = CertsFile::open(&path).unwrap();
        s.pin("a.example", 992, pin(1));
        s.mark_public("b.example", 992);
        s.pin("evil name\n2.example 992 public", 5, pin(7));
        let again = CertsFile::open(&path).unwrap();
        assert_eq!(
            again.get("a.example", 992),
            Some(CertRecord::Pinned(pin(1)))
        );
        assert_eq!(again.get("b.example", 992), Some(CertRecord::Public));
        assert_eq!(
            again.get("evil name\n2.example 992 public", 5),
            Some(CertRecord::Pinned(pin(7)))
        );
        assert_eq!(again.get("2.example", 992), None);
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 3, "{text}");
    }

    #[test]
    fn a_damaged_line_costs_only_itself() {
        let path = temp("damaged");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let good = format!("a.example 992 {} {} 2026-12-08\n", pin(1).spki, pin(1).cert);
        fs::write(
            &path,
            format!("nonsense\nb.example x public\nc.example 992\n{good}"),
        )
        .unwrap();
        let s = CertsFile::open(&path).unwrap();
        assert_eq!(s.get("a.example", 992), Some(CertRecord::Pinned(pin(1))));
        assert_eq!(s.get("c.example", 992), None);
    }

    #[test]
    fn two_stores_on_one_file_keep_each_others_records() {
        let path = temp("two");
        let a = CertsFile::open(&path).unwrap();
        let b = CertsFile::open(&path).unwrap();
        a.pin("a.example", 992, pin(1));
        b.mark_public("b.example", 992);
        assert_eq!(a.get("b.example", 992), Some(CertRecord::Public));
        assert_eq!(b.get("a.example", 992), Some(CertRecord::Pinned(pin(1))));
        assert_eq!(CertsFile::open(&path).unwrap().read().unwrap().len(), 2);
    }

    #[test]
    fn names_are_stored_as_typed_not_as_resolved() {
        assert_eq!(canonical_host("Host.Example."), Some("host.example".into()));
        assert_eq!(canonical_host("[FE80::1%eth0]"), Some("fe80::1".into()));
        assert_eq!(canonical_host("fe80::1%eth0"), Some("fe80::1".into()));
        assert_eq!(canonical_host("192.0.2.1"), Some("192.0.2.1".into()));
        assert_eq!(
            canonical_host("host.example.."),
            Some("host.example.".into())
        );
        assert_eq!(canonical_host(""), None);
        assert_eq!(canonical_host("."), None);
        assert_eq!(canonical_host("bücher.example"), None);
        assert_eq!(canonical_host("a b"), None);
    }
}
