//! Host key storage. The engine asks; the application decides where keys live
//! so the known-hosts file can sit next to a portable binary.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyLookup {
    Match,
    Unknown,
    Changed,
}

/// What there is to say about a key that a server offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyFacts {
    pub found: HostKeyLookup,
    /// As `HostKeyStore::known_types`.
    pub known_types: Vec<String>,
    /// As `HostKeyStore::forgotten`.
    pub forgotten: bool,
    /// The keys could not all be read, or the file they are in went missing, so the rest may
    /// leave something out.
    pub unread: bool,
}

pub trait HostKeyStore: Send + Sync {
    /// What `check` would say from memory alone. The engine thread asks this one, so it must
    /// not read a file or wait. `Unknown` means that `check` has to be asked.
    fn recall(&self, _host: &str, _port: i32, _key_type: &str, _key: &str) -> HostKeyLookup {
        HostKeyLookup::Unknown
    }
    /// Takes keys that were remembered elsewhere into memory, for `recall`. This may wait.
    fn refresh(&self) {}
    /// This may wait, as may the others below.
    fn check(&self, host: &str, port: i32, key_type: &str, key: &str) -> HostKeyLookup;
    fn store(&self, host: &str, port: i32, key_type: &str, key: &str);
    /// The key types already known for this host.
    fn known_types(&self, _host: &str, _port: i32) -> Vec<String> {
        Vec::new()
    }
    /// A key for this host was forgotten on purpose and none has been stored since, so
    /// the next one is asked about even where a new host would not be.
    fn forgotten(&self, _host: &str, _port: i32) -> bool {
        false
    }
    /// All of the above about one key. A store that can fail to read its keys has to say so here.
    fn facts(&self, host: &str, port: i32, key_type: &str, key: &str) -> HostKeyFacts {
        // First, as the others read what is remembered again.
        let found = self.check(host, port, key_type, key);
        HostKeyFacts {
            found,
            known_types: self.known_types(host, port),
            forgotten: self.forgotten(host, port),
            unread: false,
        }
    }
}

fn types_for(keys: &HashMap<(String, i32, String), String>, host: &str, port: i32) -> Vec<String> {
    let mut types: Vec<String> = keys
        .keys()
        .filter(|(h, p, _)| h == host && *p == port)
        .map(|(_, _, key_type)| key_type.clone())
        .collect();
    types.sort();
    types
}

/// A host name as written in the known hosts file: whitespace, control characters and `%`
/// are written as `%XX`, so any name reads back as itself and cannot add a line.
pub(crate) fn encode_host(host: &str) -> String {
    let mut out = String::with_capacity(host.len());
    for c in host.chars() {
        if c == '%' || c.is_whitespace() || c.is_control() {
            let mut buf = [0u8; 4];
            for byte in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Undoes `encode_host`. A `%` not followed by two hex digits is kept, as files written
/// before names were encoded can hold one, in an IPv6 zone such as `fe80::1%eth0`.
pub(crate) fn decode_host(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

type Keys = HashMap<(String, i32, String), String>;

/// What the known hosts file holds: the keys, and the hosts whose key was forgotten.
#[derive(Default)]
struct Known {
    keys: Keys,
    forgotten: BTreeSet<(String, i32)>,
    /// Goes up with every change and every read that is done, so that a slow read can tell that
    /// it is out of date.
    generation: u64,
    /// The file was there when this was read.
    on_file: bool,
}

/// The key type field of a forgotten host's line, which has no key field.
const FORGOTTEN: &str = "-";

fn lookup(found: Option<&String>, key: &str) -> HostKeyLookup {
    match found {
        Some(stored) if stored == key => HostKeyLookup::Match,
        Some(_) => HostKeyLookup::Changed,
        None => HostKeyLookup::Unknown,
    }
}

/// Keeps keys for the life of the process.
#[derive(Default)]
pub struct MemoryHostKeys {
    keys: Mutex<HashMap<(String, i32, String), String>>,
}

impl HostKeyStore for MemoryHostKeys {
    fn recall(&self, host: &str, port: i32, key_type: &str, key: &str) -> HostKeyLookup {
        self.check(host, port, key_type, key)
    }

    fn check(&self, host: &str, port: i32, key_type: &str, key: &str) -> HostKeyLookup {
        let keys = self.keys.lock().unwrap();
        lookup(
            keys.get(&(host.to_string(), port, key_type.to_string())),
            key,
        )
    }

    fn store(&self, host: &str, port: i32, key_type: &str, key: &str) {
        let id = (host.to_string(), port, key_type.to_string());
        self.keys.lock().unwrap().insert(id, key.to_string());
    }

    fn known_types(&self, host: &str, port: i32) -> Vec<String> {
        types_for(&self.keys.lock().unwrap(), host, port)
    }
}

/// One remembered key, as listed in the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RememberedKey {
    pub host: String,
    pub port: i32,
    /// PuTTY's name for the key type, such as `rsa2` or `ssh-ed25519`.
    pub key_type: String,
    /// The key as PuTTY stores it.
    pub key: String,
}

impl RememberedKey {
    /// The SHA256 fingerprint, as the host key question and `ssh-keygen -l` show it.
    pub fn fingerprint(&self) -> Option<String> {
        fingerprint(&self.key_type, &self.key)
    }

    /// The key type by the name SSH gives it.
    pub fn type_name(&self) -> &str {
        match self.key_type.as_str() {
            "rsa2" => "ssh-rsa",
            "dss" => "ssh-dss",
            other => other,
        }
    }
}

/// The key type for showing to a person, named as `ssh-keygen -l` names it, except that ECDSA
/// carries its size here: each curve is a separate key type. Takes PuTTY's names and SSH's.
/// A type it does not know is returned as it is.
pub fn type_label(key_type: &str) -> &str {
    match key_type {
        "rsa2" | "ssh-rsa" => "RSA",
        "dss" | "ssh-dss" => "DSA",
        "ssh-ed25519" => "ED25519",
        "ssh-ed448" => "ED448",
        "ecdsa-sha2-nistp256" => "ECDSA 256",
        "ecdsa-sha2-nistp384" => "ECDSA 384",
        "ecdsa-sha2-nistp521" => "ECDSA 521",
        other => other,
    }
}

/// The SHA256 fingerprint of a key stored the way PuTTY stores it: comma separated hex
/// numbers, with the curve name first for ECDSA. `None` for a type or a value it cannot read.
pub fn fingerprint(key_type: &str, key: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let blob = public_blob(key_type, key)?;
    let digest = Sha256::digest(&blob);
    Some(format!("SHA256:{}", base64_unpadded(&digest)))
}

/// Rebuilds the SSH wire form of a public key from PuTTY's stored form.
fn public_blob(key_type: &str, key: &str) -> Option<Vec<u8>> {
    let mut fields: Vec<&str> = key.split(',').collect();
    let curve = |name: &str, size: usize| (name.to_string(), size);
    let ecdsa = match key_type {
        "ecdsa-sha2-nistp256" => Some(curve("nistp256", 32)),
        "ecdsa-sha2-nistp384" => Some(curve("nistp384", 48)),
        "ecdsa-sha2-nistp521" => Some(curve("nistp521", 66)),
        _ => None,
    };
    if let Some((name, _)) = &ecdsa {
        if fields.first() != Some(&name.as_str()) {
            return None;
        }
        fields.remove(0);
    }
    let numbers: Vec<Vec<u8>> = fields
        .iter()
        .map(|f| hex_number(f))
        .collect::<Option<_>>()?;
    let mut blob = Vec::new();
    match (key_type, numbers.as_slice(), ecdsa) {
        ("rsa2", [e, n], _) => {
            put_string(&mut blob, b"ssh-rsa");
            put_mpint(&mut blob, e);
            put_mpint(&mut blob, n);
        }
        ("dss", [p, q, g, y], _) => {
            put_string(&mut blob, b"ssh-dss");
            for n in [p, q, g, y] {
                put_mpint(&mut blob, n);
            }
        }
        (_, [x, y], Some((name, size))) => {
            let mut point = vec![4u8];
            point.extend(fixed_width(x, size)?);
            point.extend(fixed_width(y, size)?);
            put_string(&mut blob, key_type.as_bytes());
            put_string(&mut blob, name.as_bytes());
            put_string(&mut blob, &point);
        }
        ("ssh-ed25519" | "ssh-ed448", [x, y], None) => {
            let size = if key_type == "ssh-ed25519" { 32 } else { 57 };
            // Little-endian y, with the low bit of x in the top bit.
            let mut point = fixed_width(y, size)?;
            point.reverse();
            if point[size - 1] & 0x80 != 0 {
                return None;
            }
            if x.last().is_some_and(|low| low & 1 == 1) {
                point[size - 1] |= 0x80;
            }
            put_string(&mut blob, key_type.as_bytes());
            put_string(&mut blob, &point);
        }
        _ => return None,
    }
    Some(blob)
}

/// `0x` and hex digits, as big-endian bytes without leading zeros.
fn hex_number(text: &str) -> Option<Vec<u8>> {
    let digits = text.strip_prefix("0x")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    let padded = if digits.len() % 2 == 1 {
        format!("0{digits}")
    } else {
        digits.to_string()
    };
    (0..padded.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&padded[i..i + 2], 16).ok())
        .collect()
}

fn fixed_width(number: &[u8], size: usize) -> Option<Vec<u8>> {
    let pad = size.checked_sub(number.len())?;
    let mut out = vec![0u8; pad];
    out.extend_from_slice(number);
    Some(out)
}

fn put_string(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
}

fn put_mpint(out: &mut Vec<u8>, number: &[u8]) {
    if number.first().is_some_and(|b| b & 0x80 != 0) {
        let mut padded = vec![0u8];
        padded.extend_from_slice(number);
        put_string(out, &padded);
    } else {
        put_string(out, number);
    }
}

fn base64_unpadded(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// One line per key: `host port type key`, and `host port -` for a host whose key was
/// forgotten (older versions read only lines of four fields, so they pass over it). Rewritten whole on each change, merged with what
/// other processes wrote since, under a lock: the window and the command line share it.
pub struct KnownHostsFile {
    path: PathBuf,
    known: Mutex<Known>,
    /// The file was there at some point of this run, so a missing one is a disk that went away.
    /// It changes only while `known` is locked, and can be read without that lock.
    seen: AtomicBool,
    /// Keys that were accepted here and could not be saved. The next save takes them along.
    unsaved: Mutex<Keys>,
    /// What to tell the user about the last key that could not be saved.
    notice: Mutex<Option<String>>,
}

impl KnownHostsFile {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let known = Self::read(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            seen: AtomicBool::new(known.on_file),
            known: Mutex::new(known),
            unsaved: Mutex::default(),
            notice: Mutex::default(),
        })
    }

    /// What to tell the user when a key could not be saved, once for each time.
    pub fn take_notice(&self) -> Option<String> {
        self.notice.lock().unwrap().take()
    }

    fn read(path: &Path) -> std::io::Result<Known> {
        let mut known = Known::default();
        // Lossy, as one damaged line must not cost every other host its key.
        match fs::read(path) {
            Ok(data) => {
                known.on_file = true;
                let text = String::from_utf8_lossy(&data);
                for line in text.lines() {
                    let mut parts = line.splitn(4, ' ');
                    let fields = (parts.next(), parts.next(), parts.next(), parts.next());
                    if let (Some(host), Some(port), Some(FORGOTTEN), None) = fields {
                        if let Ok(port) = port.parse() {
                            known.forgotten.insert((decode_host(host), port));
                        }
                    } else if let (Some(host), Some(port), Some(key_type), Some(key)) = fields {
                        if let Ok(port) = port.parse() {
                            known.keys.insert(
                                (decode_host(host), port, key_type.to_string()),
                                key.to_string(),
                            );
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(known)
    }

    /// Holds the lock file for as long as it is kept. When the known hosts file went missing,
    /// this fails and makes neither the folder nor the lock file again.
    fn lock(&self) -> std::io::Result<fs::File> {
        let seen = self.seen.load(Ordering::SeqCst);
        if seen {
            if !self.path.try_exists()? {
                return Err(missing());
            }
        } else if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = crate::private_files::open_for_lock(&self.path.with_extension("lock")).map_err(
            |e| match e.kind() {
                std::io::ErrorKind::NotFound if seen => missing(),
                _ => e,
            },
        )?;
        file.lock()?;
        Ok(file)
    }

    /// What the next save starts from: the file, and the keys that could not be saved before,
    /// which are also returned on their own. What the file says about a host is newer than those.
    /// Fails when the file went missing, as saving then would leave out every key in it.
    fn read_to_save(&self) -> std::io::Result<(Known, Keys)> {
        let mut on_disk = Self::read(&self.path)?;
        if self.seen.load(Ordering::SeqCst) && !on_disk.on_file {
            return Err(missing());
        }
        let unsaved = self.unsaved.lock().unwrap().clone();
        for (id, key) in &unsaved {
            if !on_disk.forgotten.contains(&(id.0.clone(), id.1)) {
                on_disk.keys.entry(id.clone()).or_insert(key.clone());
            }
        }
        Ok((on_disk, unsaved))
    }

    fn save(&self, known: &Known) -> std::io::Result<()> {
        let mut lines: Vec<String> = known
            .keys
            .iter()
            .map(|((host, port, key_type), key)| {
                format!("{} {port} {key_type} {key}", encode_host(host))
            })
            .chain(
                known
                    .forgotten
                    .iter()
                    .map(|(host, port)| format!("{} {port} {FORGOTTEN}", encode_host(host))),
            )
            .collect();
        lines.sort();
        let tmp = self.path.with_extension("tmp");
        let mut file = crate::private_files::create(&tmp)?;
        for line in lines {
            writeln!(file, "{line}")?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(tmp, &self.path)
    }

    /// Where the keys are kept.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Every remembered key, including those another process remembered since, sorted by
    /// host, port and type.
    pub fn entries(&self) -> Vec<RememberedKey> {
        let (known, _) = self.reread();
        let mut list: Vec<RememberedKey> = known
            .keys
            .iter()
            .map(|((host, port, key_type), key)| RememberedKey {
                host: host.clone(),
                port: *port,
                key_type: key_type.clone(),
                key: key.clone(),
            })
            .collect();
        list.sort_by(|a, b| (&a.host, a.port, &a.key_type).cmp(&(&b.host, b.port, &b.key_type)));
        list
    }

    /// Removes one key, so the next connection asks about the host's key again. Only the
    /// exact key shown is removed: if a different one has been stored for that host since,
    /// nothing is, and this returns false. The host is marked as forgotten, so that question
    /// is asked even where a new host would connect without one.
    pub fn forget(&self, entry: &RememberedKey) -> std::io::Result<bool> {
        let id = (entry.host.clone(), entry.port, entry.key_type.clone());
        // Another process can hold this for long, so `known` stays free until it is ours. It is
        // still held when `known` changes, or an older list could replace a newer one.
        let _held = self.lock()?;
        let (mut on_disk, unsaved) = self.read_to_save()?;
        if on_disk.keys.get(&id) != Some(&entry.key) {
            return Ok(false);
        }
        on_disk.keys.remove(&id);
        on_disk.forgotten.insert((entry.host.clone(), entry.port));
        self.save(&on_disk)?;
        self.replace(on_disk, &unsaved);
        Ok(true)
    }

    /// Picks up keys another process remembered since this one last looked, and which
    /// hosts are marked as forgotten now. Also returns whether the file could be read.
    fn reread(&self) -> (MutexGuard<'_, Known>, bool) {
        self.merge(|in_memory, on_disk| in_memory != Some(on_disk))
    }

    /// Reads the file, and puts the keys in memory that `takes` wants, given the one in memory
    /// and the one read. `known` is free during the read: the engine thread needs it, and the
    /// disk can be slow to answer. Also returns whether the file could be read: one that was
    /// there before and is missing now counts as not read.
    fn merge(
        &self,
        takes: impl Fn(Option<&String>, &String) -> bool,
    ) -> (MutexGuard<'_, Known>, bool) {
        loop {
            let before = self.known.lock().unwrap().generation;
            let on_disk = Self::read(&self.path);
            let mut known = self.known.lock().unwrap();
            let Ok(mut on_disk) = on_disk else {
                return (known, false);
            };
            if self.seen.load(Ordering::SeqCst) && !on_disk.on_file {
                // It can also have been saved for the first time since it was looked for.
                if known.generation != before {
                    continue;
                }
                return (known, false);
            }
            on_disk
                .keys
                .retain(|id, key| takes(known.keys.get(id), key));
            let news = !on_disk.keys.is_empty() || on_disk.forgotten != known.forgotten;
            // What was read can be older than what is in memory now. That matters only if they
            // differ: two slow reads would otherwise make each other start again.
            if news && known.generation != before {
                continue;
            }
            known.generation += 1;
            if on_disk.on_file {
                self.seen.store(true, Ordering::SeqCst);
            }
            known.forgotten = on_disk.forgotten;
            known.keys.extend(on_disk.keys);
            return (known, true);
        }
    }

    /// Puts what was just saved in memory. `unsaved` is what it has from `read_to_save`.
    fn replace(&self, mut saved: Known, unsaved: &Keys) {
        let mut known = self.known.lock().unwrap();
        saved.generation = known.generation + 1;
        *known = saved;
        self.seen.store(true, Ordering::SeqCst);
        self.unsaved
            .lock()
            .unwrap()
            .retain(|id, key| unsaved.get(id) != Some(key));
    }
}

/// The known hosts file was there before in this run, and is not now.
fn missing() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "the known hosts file is missing",
    )
}

impl HostKeyStore for KnownHostsFile {
    fn recall(&self, host: &str, port: i32, key_type: &str, key: &str) -> HostKeyLookup {
        let id = (host.to_string(), port, key_type.to_string());
        lookup(self.known.lock().unwrap().keys.get(&id), key)
    }

    fn refresh(&self) {
        // A key in memory stays: it can be one that was accepted here and could not be saved.
        drop(self.merge(|in_memory, _| in_memory.is_none()));
    }

    fn check(&self, host: &str, port: i32, key_type: &str, key: &str) -> HostKeyLookup {
        // Unknown here may only mean another process remembered it since.
        match self.recall(host, port, key_type, key) {
            HostKeyLookup::Unknown => {
                let id = (host.to_string(), port, key_type.to_string());
                lookup(self.reread().0.keys.get(&id), key)
            }
            found => found,
        }
    }

    fn known_types(&self, host: &str, port: i32) -> Vec<String> {
        types_for(&self.reread().0.keys, host, port)
    }

    fn forgotten(&self, host: &str, port: i32) -> bool {
        self.reread()
            .0
            .forgotten
            .contains(&(host.to_string(), port))
    }

    /// From one read of the file, so that a disk that comes and goes cannot give half an answer.
    fn facts(&self, host: &str, port: i32, key_type: &str, key: &str) -> HostKeyFacts {
        let recalled = self.recall(host, port, key_type, key);
        if recalled == HostKeyLookup::Match {
            return HostKeyFacts {
                found: recalled,
                known_types: Vec::new(),
                forgotten: false,
                unread: false,
            };
        }
        let (known, read) = self.reread();
        let id = (host.to_string(), port, key_type.to_string());
        HostKeyFacts {
            found: match recalled {
                HostKeyLookup::Unknown => lookup(known.keys.get(&id), key),
                found => found,
            },
            known_types: types_for(&known.keys, host, port),
            forgotten: known.forgotten.contains(&(host.to_string(), port)),
            unread: !read,
        }
    }

    fn store(&self, host: &str, port: i32, key_type: &str, key: &str) {
        if host.is_empty() {
            return;
        }
        let id = (host.to_string(), port, key_type.to_string());
        let remember = |known: &mut Known| {
            known.keys.insert(id.clone(), key.to_string());
            known.forgotten.remove(&(host.to_string(), port));
            known.generation += 1;
        };
        // The same order as `forget`: the file lock first, and held until `known` has changed.
        let saved = self.lock().and_then(|_held| {
            let (mut on_disk, unsaved) = self.read_to_save()?;
            remember(&mut on_disk);
            self.save(&on_disk)?;
            self.replace(on_disk, &unsaved);
            Ok(())
        });
        // Not saved, but the user accepted it, so it holds until linecon closes.
        if let Err(e) = saved {
            remember(&mut self.known.lock().unwrap());
            self.unsaved.lock().unwrap().insert(id, key.to_string());
            eprintln!("could not save {}: {e}", self.path.display());
            let gone = self.seen.load(Ordering::SeqCst) && e.kind() == std::io::ErrorKind::NotFound;
            let on_purpose = if gone {
                " If you deleted the file on purpose, restart linecon to start a new one."
            } else {
                ""
            };
            *self.notice.lock().unwrap() = Some(format!(
                "The host key for {host}:{port} was not saved: {e}. \
                 linecon keeps it until you close it.{on_purpose}"
            ));
        }
    }
}

#[cfg(test)]
mod hostile_tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("linecon-hk-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("known_hosts")
    }

    #[test]
    fn other_key_types_are_reported() {
        let store = MemoryHostKeys::default();
        store.store("h", 22, "ssh-ed25519", "k");
        store.store("h", 22, "ssh-rsa", "k");
        store.store("h", 2222, "ecdsa", "k");
        assert_eq!(store.known_types("h", 22), ["ssh-ed25519", "ssh-rsa"]);
        assert!(store.known_types("other", 22).is_empty());
    }

    #[test]
    fn a_damaged_line_costs_only_itself() {
        let path = temp("damaged");
        fs::write(&path, b"good 22 ssh-rsa key\n\xff\xfe bad\n").unwrap();
        let store = KnownHostsFile::open(&path).unwrap();
        assert!(matches!(
            store.check("good", 22, "ssh-rsa", "key"),
            HostKeyLookup::Match
        ));
    }

    #[test]
    fn a_host_name_cannot_write_a_key_for_another_host() {
        let path = temp("inject");
        let store = KnownHostsFile::open(&path).unwrap();
        store.store("sw1\nother 22 ssh-ed25519 AAAA", 22, "ssh-rsa", "k");
        store.store("with space", 22, "ssh-rsa", "k");
        drop(store);
        let reopened = KnownHostsFile::open(&path).unwrap();
        assert!(matches!(
            reopened.check("other", 22, "ssh-ed25519", "AAAA"),
            HostKeyLookup::Unknown
        ));
        // Both are pinned as themselves.
        assert_eq!(
            reopened.check("sw1\nother 22 ssh-ed25519 AAAA", 22, "ssh-rsa", "k"),
            HostKeyLookup::Match
        );
        assert_eq!(
            reopened.check("with space", 22, "ssh-rsa", "k"),
            HostKeyLookup::Match
        );
        assert_eq!(
            reopened.check("with space", 22, "ssh-rsa", "other"),
            HostKeyLookup::Changed
        );
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 2);
    }

    #[test]
    fn host_names_round_trip_through_the_file() {
        for host in [
            "sw1",
            "with space",
            "tab\there",
            "fe80::1%eth0",
            "100%",
            "%41",
            "é",
        ] {
            assert_eq!(decode_host(&encode_host(host)), host);
            assert!(!encode_host(host).contains([' ', '\n', '\t']), "{host}");
        }
        // Written before names were encoded.
        assert_eq!(decode_host("fe80::1%eth0"), "fe80::1%eth0");
    }

    #[test]
    fn stores_saving_at_once_lose_nothing() {
        let path = temp("race");
        let threads: Vec<_> = (0..8)
            .map(|n| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let store = KnownHostsFile::open(&path).unwrap();
                    for i in 0..10 {
                        store.store(&format!("h{n}-{i}"), 22, "ssh-ed25519", "k");
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 80, "{text}");
    }

    #[test]
    fn two_processes_keep_each_others_keys() {
        let path = temp("two");
        let window = KnownHostsFile::open(&path).unwrap();
        let command_line = KnownHostsFile::open(&path).unwrap();
        window.store("sw1", 22, "ssh-ed25519", "a");
        command_line.store("sw2", 22, "ssh-ed25519", "b");
        window.store("sw3", 22, "ssh-ed25519", "c");
        let reopened = KnownHostsFile::open(&path).unwrap();
        for (host, key) in [("sw1", "a"), ("sw2", "b"), ("sw3", "c")] {
            assert_eq!(
                reopened.check(host, 22, "ssh-ed25519", key),
                HostKeyLookup::Match,
                "{host} was lost"
            );
        }
        // And one sees what the other remembered without restarting.
        assert_eq!(
            window.check("sw2", 22, "ssh-ed25519", "b"),
            HostKeyLookup::Match
        );
        assert_eq!(
            window.check("sw2", 22, "ssh-ed25519", "evil"),
            HostKeyLookup::Changed
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_hosts_file_round_trips_and_detects_changes() {
        let dir = std::env::temp_dir().join(format!("linecon-hk-{}", std::process::id()));
        let path = dir.join("known_hosts");
        let _ = fs::remove_file(&path);
        let store = KnownHostsFile::open(&path).unwrap();
        assert_eq!(
            store.check("sw1", 22, "rsa2", "abc"),
            HostKeyLookup::Unknown
        );
        store.store("sw1", 22, "rsa2", "abc");

        let reopened = KnownHostsFile::open(&path).unwrap();
        assert_eq!(
            reopened.check("sw1", 22, "rsa2", "abc"),
            HostKeyLookup::Match
        );
        assert_eq!(
            reopened.check("sw1", 22, "rsa2", "xyz"),
            HostKeyLookup::Changed
        );
        assert_eq!(
            reopened.check("sw1", 2222, "rsa2", "abc"),
            HostKeyLookup::Unknown
        );
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod forget_tests {
    use super::*;
    #[cfg(unix)]
    use crate::test_pipe::hang_up;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("linecon-hkf-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("known_hosts")
    }

    fn entry(host: &str, port: i32, key_type: &str, key: &str) -> RememberedKey {
        RememberedKey {
            host: host.to_string(),
            port,
            key_type: key_type.to_string(),
            key: key.to_string(),
        }
    }

    /// Public keys made with ssh-keygen, written the way PuTTY stores them, with the
    /// fingerprint `ssh-keygen -l` gives for each.
    const VECTORS: &[(&str, &str, &str)] = &[
        ("dss", "0xcdfc01e12724a832274401b44aea3cc409885d11141e9b547e7fd045ffc096b543a4879324036e6fb835ec51bb1f1762d8a3881264a1d1fcd6311cfe7d8598f32a0bc1222f3d7fd504570a838eea28f8d3d2d62dec294f97dffd08eba2fe4717f1f2998eaa95b5949bff89badbbc00e38c01a27869705f68134ac495e5a6f5ff,0xd5f8f51aeea3a8a7bfe43821d7fe234b75780dd3,0x841d42c87a2a51d590d35d607dbaf4d27bf199bde10df23ad463dc9305b3491ec7757253de0a3be78eb204844475ec9137460c07cc524b99e483ffaba919f66b924682bdbbe117721f3cd5543b61284df3d71ac5fc8135c1357d970d270b4fbc14eed50529cf9404d8c3432e673d37a95e8e7b402016a0f023a665b11779acf,0x8fed30f7173cfffd1d1e02df0b66774894774d813a665ce6f9990dc3df859035ede0f5a61e0f584c015ae1898d6b22e16ebeb4ee432a538eb03cd755e52eb63cfb290ce5936aca1cc2819791233988ea659bc0ff24feb61040933b87b3080168257a53d5d6b5844c7e599af627c4774a4865b4ea573e79ac85577122b05f457", "SHA256:Ujk6Y7HqZo2zAJjxDBP38Z9UdssmbszhmtxFyOP8yyM"),
        ("ecdsa-sha2-nistp256", "nistp256,0xba5e335e5a9289055b924b19fb803b04786568f9ee3a2f472752cadf1a34e49e,0x59b455bd3c712ad0f5e581760c80f6f0991b187cc604ca6376c6d67aba495a3f", "SHA256:pnuhjcttjZ7NOirJwAr49an4Rj0H+WtWNNk3aKHDM2Q"),
        ("ecdsa-sha2-nistp384", "nistp384,0x915d0577256c3ac27021fffa536f15a6643bb22a67b06d0320ce0f585b62ba91800398932898932ebdf8c96b923b57f1,0xddcbd63982e2b163e3aef5bd2932162c59f22164ec0b3758f6d6e13c34faa205e1abb028a40e16e7c8ce356ed70e0fc6", "SHA256:SDDW9UUV8kGeM4eqAPOa+Q4ywz8ZUHULnNZiW+6hzEM"),
        ("ecdsa-sha2-nistp521", "nistp521,0x1f69c808de1f91ac58c108699b286b6cd27eeab5fe1569815c59f4020a16fe529b7dd70343fc6e0f2631cffddda3c7de473dda5d0356ef88a42a0015a5d21bbd2eb,0x1949e199b2f3c5a72a7aae04c5eb33a3fe82302f468ae40ce16b65fe2f43deb547531f046e233aae85893737d9a44d14dbd1a44afcdb71c79ffb25a8c43b68d9f8b", "SHA256:ZFuIojz3AtF3fd+QBsEgKR2K4b6g/4YtDpRKd0Ew7Po"),
        ("ssh-ed25519", "0x2ed6c25c3d564cbff378acc2643f961ada289a2477c656ad17bfa9b4614f6a5a,0x20a7667929119282d116f059fa3097e5f44f6bcbfd81fdb8d9fb9d219dc746d1", "SHA256:9LDzacnRwJvKZWDJqqrYNKYmVtzR7XQp0mJs+E702vc"),
        ("rsa2", "0x10001,0xa244ab39b92c0753fd06facd542c02cf3ea66e17c0c8c3e80a9d99ace2df1f142d6eb102cfa2ef9762686f9ed11e94cb74a7228853c9f3d857b080eb392f5d678c24f55101d5ff3269d7632551de81a655f37c6f19bf0ad0efa3842edab0ac61dc91cc45748da598800f73060fe7013faffc0879a7f02aada42045e0a246477c4957fd2a7b0d3022590f1727946de7005a22a1a071ae5c3f28d0682a80ef57fc6dbbbbbf42ccf6e613bffaf0e0b58ee7c143baf2bce555814450371f69f9ff65d2fc3264e5ba6010e2aaea5363be38a5f95aba0984cc29747f2a7aa9911dd883ad865354f93a4a6e7b01175fa77cd5ec3b6cfca33e1e6472e9d8e503be8b79f1", "SHA256:8UhYobIVehP1lpbF2xfkv9gXgbTHtzlWd22sPbKfeFw"),
    ];

    #[test]
    fn fingerprints_match_ssh_keygen() {
        for (key_type, key, expected) in VECTORS {
            assert_eq!(
                fingerprint(key_type, key).as_deref(),
                Some(*expected),
                "{key_type}"
            );
        }
    }

    #[test]
    fn a_key_that_cannot_be_read_has_no_fingerprint() {
        for (key_type, key) in [
            ("ssh-ed25519", ""),
            ("ssh-ed25519", "0x1"),
            ("ssh-ed25519", "0xzz,0x1"),
            ("rsa2", "0x10001"),
            ("ecdsa-sha2-nistp256", "nistp384,0x1,0x2"),
            ("ecdsa-sha2-nistp256", "nistp256,0x1,0x2,0x3"),
            ("something-new", "0x1,0x2"),
        ] {
            assert_eq!(fingerprint(key_type, key), None, "{key_type} {key}");
        }
    }

    #[test]
    fn entries_list_every_remembered_key() {
        let path = temp("list");
        let store = KnownHostsFile::open(&path).unwrap();
        store.store("sw2", 22, "ssh-ed25519", "b");
        store.store("sw1", 2222, "rsa2", "a");
        store.store("with space", 22, "rsa2", "c");
        let other = KnownHostsFile::open(&path).unwrap();
        other.store("sw3", 22, "ssh-ed25519", "d");
        // Sorted by host, and what another process remembered is included.
        let hosts: Vec<_> = store.entries().into_iter().map(|e| e.host).collect();
        assert_eq!(hosts, ["sw1", "sw2", "sw3", "with space"]);
        assert_eq!(store.path(), path);
    }

    #[test]
    fn forgetting_removes_only_that_key() {
        let path = temp("only");
        let store = KnownHostsFile::open(&path).unwrap();
        store.store("sw1", 22, "ssh-ed25519", "a");
        store.store("sw1", 22, "rsa2", "r");
        store.store("sw1", 2222, "ssh-ed25519", "p");
        store.store("sw10", 22, "ssh-ed25519", "t");
        store.store("SW1", 22, "ssh-ed25519", "u");
        assert!(store.forget(&entry("sw1", 22, "ssh-ed25519", "a")).unwrap());

        for reader in [&store, &KnownHostsFile::open(&path).unwrap()] {
            // The forgotten key is asked about again, as for a new key.
            assert_eq!(
                reader.check("sw1", 22, "ssh-ed25519", "a"),
                HostKeyLookup::Unknown
            );
            assert_eq!(
                reader.check("sw1", 22, "ssh-ed25519", "new"),
                HostKeyLookup::Unknown
            );
            // Every other key still warns when it changes.
            for (host, port, key_type) in [
                ("sw1", 22, "rsa2"),
                ("sw1", 2222, "ssh-ed25519"),
                ("sw10", 22, "ssh-ed25519"),
                ("SW1", 22, "ssh-ed25519"),
            ] {
                assert_eq!(
                    reader.check(host, port, key_type, "evil"),
                    HostKeyLookup::Changed,
                    "{host} {port} {key_type}"
                );
            }
            // The host still has a key of another type, so the prompt says it is not new.
            assert_eq!(reader.known_types("sw1", 22), ["rsa2"]);
        }
    }

    #[test]
    fn a_key_that_changed_since_it_was_shown_is_not_forgotten() {
        let path = temp("stale");
        let window = KnownHostsFile::open(&path).unwrap();
        window.store("sw1", 22, "ssh-ed25519", "old");
        let shown = window.entries();
        // Another process trusts a new key for the same host meanwhile.
        let command_line = KnownHostsFile::open(&path).unwrap();
        command_line.store("sw1", 22, "ssh-ed25519", "new");
        assert!(!window.forget(&shown[0]).unwrap());
        assert_eq!(
            KnownHostsFile::open(&path)
                .unwrap()
                .check("sw1", 22, "ssh-ed25519", "new"),
            HostKeyLookup::Match
        );
    }

    /// With "Always trust new host keys" on, a new host connects without a question. A
    /// host whose key was forgotten must still ask, or whatever key answers next, a changed
    /// one included, would be trusted without a word.
    #[test]
    fn a_forgotten_host_asks_again_until_a_key_is_stored() {
        let path = temp("mark");
        fs::write(&path, "sw1 22 ssh-ed25519 a\nsw2 22 ssh-ed25519 b\n").unwrap();
        let window = KnownHostsFile::open(&path).unwrap();
        let command_line = KnownHostsFile::open(&path).unwrap();
        assert!(!window.forgotten("sw1", 22));
        assert!(window
            .forget(&entry("sw1", 22, "ssh-ed25519", "a"))
            .unwrap());
        for store in [
            &window,
            &command_line,
            &KnownHostsFile::open(&path).unwrap(),
        ] {
            assert!(store.forgotten("sw1", 22));
            assert!(!store.forgotten("sw1", 2222));
            assert!(!store.forgotten("sw2", 22));
        }
        // The command line keeps the key it read until it saves, and warns about a
        // different one meanwhile; the others no longer have it.
        assert!(window.known_types("sw1", 22).is_empty());
        assert!(KnownHostsFile::open(&path)
            .unwrap()
            .known_types("sw1", 22)
            .is_empty());
        assert_eq!(window.entries().len(), 1, "the mark is not a key");
        // Another process saving something else keeps the mark.
        command_line.store("sw3", 22, "ssh-ed25519", "c");
        assert!(KnownHostsFile::open(&path).unwrap().forgotten("sw1", 22));
        // Trusting the new key ends it.
        command_line.store("sw1", 22, "ssh-ed25519", "new");
        for store in [
            &window,
            &command_line,
            &KnownHostsFile::open(&path).unwrap(),
        ] {
            assert!(!store.forgotten("sw1", 22));
        }
    }

    /// An older version reads only lines of four fields, so the mark costs it nothing.
    #[test]
    fn an_older_version_reads_past_the_mark() {
        let path = temp("older");
        fs::write(&path, "sw1 22 ssh-ed25519 a\nsw1 22 rsa2 r\n").unwrap();
        let store = KnownHostsFile::open(&path).unwrap();
        assert!(store.forget(&entry("sw1", 22, "ssh-ed25519", "a")).unwrap());
        let text = fs::read_to_string(&path).unwrap();
        let four: Vec<&str> = text
            .lines()
            .filter(|line| line.splitn(4, ' ').count() == 4)
            .collect();
        assert_eq!(four, ["sw1 22 rsa2 r"], "{text}");
        assert_eq!(text.lines().count(), 2, "{text}");
    }

    #[test]
    fn another_process_does_not_bring_a_forgotten_key_back() {
        let path = temp("back");
        let window = KnownHostsFile::open(&path).unwrap();
        let command_line = KnownHostsFile::open(&path).unwrap();
        window.store("sw1", 22, "ssh-ed25519", "a");
        // The command line has seen it too.
        assert_eq!(
            command_line.check("sw1", 22, "ssh-ed25519", "a"),
            HostKeyLookup::Match
        );
        assert!(window
            .forget(&entry("sw1", 22, "ssh-ed25519", "a"))
            .unwrap());
        // Until it saves, the command line still holds the old key, and a different one
        // still warns there.
        assert_eq!(
            command_line.check("sw1", 22, "ssh-ed25519", "evil"),
            HostKeyLookup::Changed
        );
        command_line.store("sw2", 22, "ssh-ed25519", "b");
        let reopened = KnownHostsFile::open(&path).unwrap();
        assert_eq!(
            reopened.check("sw1", 22, "ssh-ed25519", "a"),
            HostKeyLookup::Unknown
        );
        assert_eq!(
            reopened.check("sw2", 22, "ssh-ed25519", "b"),
            HostKeyLookup::Match
        );
    }

    #[test]
    fn forgetting_what_is_not_there_changes_nothing() {
        let path = temp("absent");
        let store = KnownHostsFile::open(&path).unwrap();
        store.store("sw1", 22, "ssh-ed25519", "a");
        let before = fs::read(&path).unwrap();
        assert!(!store.forget(&entry("sw9", 22, "ssh-ed25519", "a")).unwrap());
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn a_key_is_checked_while_a_save_waits_for_the_lock() {
        let path = temp("waiting");
        let store = std::sync::Arc::new(KnownHostsFile::open(&path).unwrap());
        store.store("sw1", 22, "ssh-ed25519", "a");
        let lock = fs::File::create(path.with_extension("lock")).unwrap();
        lock.lock().unwrap();
        let saving = std::thread::spawn({
            let store = store.clone();
            move || store.store("sw2", 22, "ssh-ed25519", "b")
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (tx, rx) = std::sync::mpsc::channel();
        let checking = std::thread::spawn({
            let store = store.clone();
            move || {
                let _ = tx.send((
                    store.check("sw1", 22, "ssh-ed25519", "evil"),
                    store.check("sw2", 22, "ssh-ed25519", "b"),
                ));
            }
        });
        let checked = rx.recv_timeout(std::time::Duration::from_secs(3));
        drop(lock);
        saving.join().unwrap();
        checking.join().unwrap();
        // As strict as ever: a changed key is seen, and one not saved yet is not trusted.
        assert_eq!(
            checked.expect("the check waited for the lock"),
            (HostKeyLookup::Changed, HostKeyLookup::Unknown)
        );
        assert_eq!(
            store.check("sw2", 22, "ssh-ed25519", "b"),
            HostKeyLookup::Match
        );
    }

    /// Were the lock let go first, another thread could forget a key in between, and the
    /// older list would then bring it back.
    #[test]
    fn the_list_in_memory_is_updated_before_the_lock_is_let_go() {
        for forget in [false, true] {
            let path = temp(if forget {
                "order-forget"
            } else {
                "order-store"
            });
            let store = std::sync::Arc::new(KnownHostsFile::open(&path).unwrap());
            store.store("sw1", 22, "ssh-ed25519", "a");
            let before = fs::read(&path).unwrap();

            let known = store.known.lock().unwrap();
            let changing = std::thread::spawn({
                let store = store.clone();
                move || {
                    if forget {
                        let key = entry("sw1", 22, "ssh-ed25519", "a");
                        assert!(store.forget(&key).unwrap());
                    } else {
                        store.store("sw2", 22, "ssh-ed25519", "b");
                    }
                }
            });
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while fs::read(&path).unwrap() == before {
                assert!(
                    std::time::Instant::now() < end,
                    "nothing was saved while the list was in use"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            // Saved, but not in memory yet.
            std::thread::sleep(std::time::Duration::from_millis(100));
            let lock = fs::File::open(path.with_extension("lock")).unwrap();
            assert!(lock.try_lock().is_err(), "the lock was let go too early");
            drop(known);
            changing.join().unwrap();
            lock.try_lock().unwrap();
        }
    }

    /// A known hosts file on a disk that does not answer: a pipe in its place. Returns once
    /// `read` has begun to read it, with the end to answer through.
    #[cfg(unix)]
    fn stuck<T: Send + 'static>(
        path: &Path,
        read: impl FnOnce() -> T + Send + 'static,
    ) -> (fs::File, std::thread::JoinHandle<T>) {
        let _ = fs::remove_file(path);
        let made = std::process::Command::new("mkfifo").arg(path).status();
        assert!(made.unwrap().success());
        let reader = std::thread::spawn(read);
        // Opening it to write waits for whoever reads.
        let pipe = fs::OpenOptions::new().write(true).open(path).unwrap();
        (pipe, reader)
    }

    /// The engine thread recalls keys, and every session runs there.
    #[cfg(unix)]
    #[test]
    fn a_key_is_recalled_while_the_file_does_not_answer() {
        let path = temp("recall");
        fs::write(&path, "sw1 22 ssh-ed25519 a\n").unwrap();
        let store = std::sync::Arc::new(KnownHostsFile::open(&path).unwrap());
        let (pipe, reader) = stuck(&path, {
            let store = store.clone();
            move || store.entries()
        });
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send([
                store.recall("sw1", 22, "ssh-ed25519", "a"),
                store.recall("sw1", 22, "ssh-ed25519", "b"),
                store.recall("sw2", 22, "ssh-ed25519", "a"),
            ]);
        });
        let found = rx.recv_timeout(std::time::Duration::from_secs(5));
        hang_up(pipe, &path);
        reader.join().unwrap();
        assert_eq!(
            found.expect("it waited for the file"),
            [
                HostKeyLookup::Match,
                HostKeyLookup::Changed,
                HostKeyLookup::Unknown
            ]
        );
    }

    /// Otherwise the key just accepted would look changed at the next connection.
    #[cfg(unix)]
    #[test]
    fn a_slow_read_does_not_bring_back_an_older_key() {
        let path = temp("slow-read");
        let old = "sw1 22 ssh-ed25519 a\n";
        fs::write(&path, old).unwrap();
        let store = std::sync::Arc::new(KnownHostsFile::open(&path).unwrap());
        let (mut pipe, reader) = stuck(&path, {
            let store = store.clone();
            move || store.entries()
        });
        let aside = path.with_extension("pipe");
        fs::rename(&path, &aside).unwrap();
        fs::write(&path, old).unwrap();
        store.store("sw1", 22, "ssh-ed25519", "b");
        pipe.write_all(old.as_bytes()).unwrap();
        hang_up(pipe, &aside);
        assert_eq!(
            reader.join().unwrap(),
            [entry("sw1", 22, "ssh-ed25519", "b")]
        );
        assert_eq!(
            store.recall("sw1", 22, "ssh-ed25519", "b"),
            HostKeyLookup::Match
        );
    }

    /// The settings and a lookup can read a slow file at the same time. Neither has to read it
    /// again when it holds nothing that is not in memory.
    #[cfg(unix)]
    #[test]
    fn a_slow_read_that_agrees_with_memory_is_not_repeated() {
        let path = temp("read-once");
        let text = "sw1 22 ssh-ed25519 a\n";
        fs::write(&path, text).unwrap();
        let store = std::sync::Arc::new(KnownHostsFile::open(&path).unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        let (mut pipe, reader) = stuck(&path, {
            let store = store.clone();
            move || {
                let _ = tx.send(store.entries());
            }
        });
        let aside = path.with_extension("pipe");
        fs::rename(&path, &aside).unwrap();
        fs::write(&path, text).unwrap();
        assert_eq!(store.entries().len(), 1);
        // A second read of this one would wait for good.
        fs::remove_file(&path).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        pipe.write_all(text.as_bytes()).unwrap();
        hang_up(pipe, &aside);
        let listed = rx.recv_timeout(std::time::Duration::from_secs(5));
        if listed.is_err() {
            let again = fs::OpenOptions::new().write(true).open(&path).unwrap();
            hang_up(again, &path);
        }
        reader.join().unwrap();
        assert_eq!(
            listed.expect("the file was read again"),
            [entry("sw1", 22, "ssh-ed25519", "a")]
        );
    }

    /// What a slow read brings is older than a read that began later and is done, even when
    /// that one found nothing new.
    #[cfg(unix)]
    #[test]
    fn a_slow_read_does_not_undo_a_later_one() {
        let path = temp("later-read");
        let text = "sw1 22 ssh-ed25519 a\n";
        fs::write(&path, text).unwrap();
        let store = std::sync::Arc::new(KnownHostsFile::open(&path).unwrap());
        let (mut pipe, reader) = stuck(&path, {
            let store = store.clone();
            move || store.entries()
        });
        let aside = path.with_extension("pipe");
        fs::rename(&path, &aside).unwrap();
        fs::write(&path, text).unwrap();
        assert_eq!(store.entries().len(), 1);
        pipe.write_all(b"sw1 22 ssh-ed25519 b\n").unwrap();
        hang_up(pipe, &aside);
        assert_eq!(
            reader.join().unwrap(),
            [entry("sw1", 22, "ssh-ed25519", "a")]
        );
    }

    /// A share that drops often answers that the file is not there, instead of with an error.
    #[test]
    fn a_file_that_went_missing_counts_as_unread() {
        for saved_here in [false, true] {
            let path = temp(if saved_here {
                "gone-saved"
            } else {
                "gone-read"
            });
            if !saved_here {
                fs::write(&path, "sw1 22 ssh-ed25519 a\nsw2 22 -\n").unwrap();
            }
            let store = KnownHostsFile::open(&path).unwrap();
            if saved_here {
                store.store("sw1", 22, "ssh-ed25519", "a");
            }
            assert!(!store.facts("sw3", 22, "ssh-ed25519", "c").unread);
            let away = path.with_extension("away");
            fs::rename(&path, &away).unwrap();
            let facts = store.facts("sw3", 22, "ssh-ed25519", "c");
            assert!(facts.unread, "saved here: {saved_here}");
            assert_eq!(facts.found, HostKeyLookup::Unknown);
            // What was read before still counts.
            assert_eq!(store.forgotten("sw2", 22), !saved_here);
            assert_eq!(store.entries(), [entry("sw1", 22, "ssh-ed25519", "a")]);
            fs::rename(&away, &path).unwrap();
            assert!(!store.facts("sw3", 22, "ssh-ed25519", "c").unread);
        }
    }

    #[test]
    fn a_file_that_was_never_there_is_not_unread() {
        let path = temp("never");
        let store = KnownHostsFile::open(&path).unwrap();
        for _ in 0..2 {
            let facts = store.facts("sw1", 22, "ssh-ed25519", "a");
            assert!(!facts.unread);
            assert_eq!(facts.found, HostKeyLookup::Unknown);
        }
    }

    /// The folder can be gone with the file, as on a share that was unmounted.
    #[test]
    fn a_save_while_the_file_is_missing_keeps_every_key() {
        for whole_folder in [false, true] {
            let path = temp(if whole_folder {
                "save-no-folder"
            } else {
                "save-no-file"
            });
            let text = "sw1 22 ssh-ed25519 a\nsw2 22 -\n";
            fs::write(&path, text).unwrap();
            let store = KnownHostsFile::open(&path).unwrap();
            let there = if whole_folder {
                path.parent().unwrap().to_path_buf()
            } else {
                path.clone()
            };
            let away = there.with_extension("away");
            let _ = fs::remove_dir_all(&away);
            fs::rename(&there, &away).unwrap();
            store.store("sw3", 22, "ssh-ed25519", "c");

            assert!(!there.exists(), "it was made again");
            assert!(!path.with_extension("lock").exists());
            let notice = store.take_notice().unwrap();
            assert!(notice.contains("sw3:22 was not saved"), "{notice}");
            assert!(notice.contains("restart linecon"), "{notice}");
            assert_eq!(store.take_notice(), None);
            let facts = store.facts("sw1", 22, "ssh-ed25519", "evil");
            assert_eq!(facts.found, HostKeyLookup::Changed);
            assert!(store.forgotten("sw2", 22));
            assert_eq!(
                store.recall("sw3", 22, "ssh-ed25519", "c"),
                HostKeyLookup::Match
            );
            // Forgetting cannot be written down either, and says so.
            assert!(store.forget(&entry("sw1", 22, "ssh-ed25519", "a")).is_err());
            assert!(!there.exists(), "forgetting made it again");

            // Once the file is back, the next save takes the key along.
            fs::rename(&away, &there).unwrap();
            store.store("sw4", 22, "ssh-ed25519", "d");
            assert_eq!(store.take_notice(), None);
            for reader in [&store, &KnownHostsFile::open(&path).unwrap()] {
                for (host, key) in [("sw1", "a"), ("sw3", "c"), ("sw4", "d")] {
                    assert_eq!(
                        reader.recall(host, 22, "ssh-ed25519", key),
                        HostKeyLookup::Match,
                        "{host}"
                    );
                }
                assert!(reader.forgotten("sw2", 22));
            }
        }
    }

    /// What another copy of linecon wrote while the file was away from here is newer.
    #[test]
    fn a_key_kept_in_memory_does_not_replace_one_in_the_file() {
        let path = temp("save-later");
        fs::write(&path, "sw1 22 ssh-ed25519 a\n").unwrap();
        let store = KnownHostsFile::open(&path).unwrap();
        fs::remove_file(&path).unwrap();
        store.store("sw2", 22, "ssh-ed25519", "b");
        store.store("sw3", 22, "ssh-ed25519", "c");
        fs::write(&path, "sw2 22 ssh-ed25519 other\nsw3 22 -\n").unwrap();
        store.store("sw4", 22, "ssh-ed25519", "d");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "sw2 22 ssh-ed25519 other\nsw3 22 -\nsw4 22 ssh-ed25519 d\n"
        );
    }

    #[test]
    fn a_first_run_makes_the_file_and_its_folder() {
        let path = temp("first-run");
        fs::remove_dir(path.parent().unwrap()).unwrap();
        let store = KnownHostsFile::open(&path).unwrap();
        store.store("sw1", 22, "ssh-ed25519", "a");
        assert_eq!(fs::read_to_string(&path).unwrap(), "sw1 22 ssh-ed25519 a\n");
    }

    /// An accepted key that could not be saved holds until linecon closes.
    #[test]
    fn a_refresh_adds_keys_and_keeps_the_ones_in_memory() {
        let path = temp("refresh");
        fs::write(&path, "sw1 22 ssh-ed25519 a\n").unwrap();
        let store = KnownHostsFile::open(&path).unwrap();
        fs::write(&path, "sw1 22 ssh-ed25519 b\nsw2 22 ssh-ed25519 c\n").unwrap();
        store.refresh();
        assert_eq!(
            store.recall("sw1", 22, "ssh-ed25519", "a"),
            HostKeyLookup::Match
        );
        assert_eq!(
            store.recall("sw2", 22, "ssh-ed25519", "c"),
            HostKeyLookup::Match
        );
    }
}
