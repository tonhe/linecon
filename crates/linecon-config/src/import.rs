//! Imports sessions from other tools. Everything here is plain parsing. Stored passwords are
//! left behind, except SecureCRT's, which are carried still encrypted for the caller to open
//! and put in the secret store.

use crate::securecrt_crypto::PendingPassword;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::model::SessionEntry;
use crate::model::{BackspaceKey, Config, Id, Node, Overrides, Protocol, Snippet, Target};

/// One session found in another tool's data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Imported {
    /// Folders from the source, outermost first.
    pub folders: Vec<String>,
    pub name: String,
    pub target: Target,
    pub username: String,
    pub key_file: String,
    pub jump_host: String,
    pub baud: Option<u32>,
    pub legacy: bool,
    /// The Backspace byte the source asked for, when it is not the default (DEL).
    pub backspace: Option<BackspaceKey>,
    /// SecureCRT's encrypted password, if it had one.
    pub encrypted_password: String,
    /// The SecureCRT credential this login comes from, which sessions share deliberately.
    pub credential: String,
}

/// What came out of a source, with a count of entries that could not be used.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ImportResult {
    pub source: String,
    pub sessions: Vec<Imported>,
    pub skipped: usize,
    /// SSH config `Host` entries whose names are all patterns, such as `Host *`. They set
    /// defaults and name no host, so they make no session.
    pub wildcard_hosts: usize,
}

/// A path on a network share. On Windows, opening one signs in to its server as the user, so
/// a file from someone else must not choose one.
pub fn is_share_path(path: &str) -> bool {
    let b = path.as_bytes();
    let slash = |c: u8| c == b'\\' || c == b'/';
    if b.len() < 2 || !slash(b[0]) || !slash(b[1]) {
        return false;
    }
    // `\\.\COM10` is a serial port above COM9, a device and not a share.
    let rest = &b[2..];
    let is_com = rest.len() > 5
        && rest[0] == b'.'
        && slash(rest[1])
        && rest[2..5].eq_ignore_ascii_case(b"COM")
        && rest[5..].iter().all(u8::is_ascii_digit);
    !is_com
}

impl ImportResult {
    /// Key files and serial lines that are network share paths, which an import leaves out.
    pub fn share_paths(&self) -> usize {
        self.sessions
            .iter()
            .map(|s| {
                usize::from(is_share_path(&s.key_file)) + usize::from(is_share_path(&s.target.line))
            })
            .sum()
    }
}

/// What identifies a session across imports: protocol, name, address and login name.
type SessionKey = (Protocol, String, String, Option<u16>, String, String);

fn imported_key(session: &Imported) -> SessionKey {
    let line = if is_share_path(&session.target.line) {
        String::new()
    } else {
        session.target.line.clone()
    };
    (
        session.target.protocol,
        session.name.clone(),
        session.target.host.clone(),
        session.target.port,
        line,
        session.username.clone(),
    )
}

/// The top-level folder a session export is imported into.
const BUNDLE_FOLDER: &str = "Imported sessions";

/// True for `base` and its numbered copies, "`base` 2".
fn is_numbered(name: &str, base: &str) -> bool {
    match name.strip_prefix(base) {
        Some("") => true,
        Some(rest) => rest
            .strip_prefix(' ')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
        None => false,
    }
}

/// The positions in `result.sessions` that an earlier import of the same source already
/// added: same name, address and user, inside a top-level "Imported from" folder.
pub fn already_imported(config: &Config, result: &ImportResult) -> Vec<usize> {
    fn collect(config: &Config, nodes: &[Node], keys: &mut std::collections::HashSet<SessionKey>) {
        for node in nodes {
            match node {
                Node::Folder(f) => collect(config, &f.children, keys),
                Node::Session(s) => {
                    let user = s
                        .settings
                        .identity
                        .and_then(|id| config.identity(id))
                        .map(|i| i.username.clone())
                        .unwrap_or_default();
                    keys.insert((
                        s.target.protocol,
                        s.name.clone(),
                        s.target.host.clone(),
                        s.target.port,
                        s.target.line.clone(),
                        user,
                    ));
                }
            }
        }
    }
    let mut keys = std::collections::HashSet::new();
    for node in &config.nodes {
        if let Node::Folder(f) = node {
            if is_numbered(&f.name, &format!("Imported from {}", result.source)) {
                collect(config, &f.children, &mut keys);
            }
        }
    }
    if keys.is_empty() {
        return Vec::new();
    }
    result
        .sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| keys.contains(&imported_key(s)))
        .map(|(i, _)| i)
        .collect()
}

/// `base`, or "`base` 2", 3 and on when a top-level entry has that name.
fn numbered_name(config: &Config, base: &str) -> String {
    let taken = |name: &str| config.nodes.iter().any(|n| n.name() == name);
    if !taken(base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !taken(name))
        .expect("an unused number")
}

/// Adds sessions under a new folder and returns its id. Existing entries are
/// untouched, so importing twice gives two folders rather than altered sessions.
pub fn apply(config: &mut Config, result: &ImportResult) -> Option<Id> {
    apply_with_passwords(config, result).map(|(root, _)| root)
}

/// Adds the sessions, and returns the encrypted passwords with the logins they belong to.
pub fn apply_with_passwords(
    config: &mut Config,
    result: &ImportResult,
) -> Option<(Id, Vec<PendingPassword<Id>>)> {
    // The new tree is built apart and attached once, so adding a session never searches
    // the whole config.
    let root = config.fresh_id();
    let mut top = crate::Folder {
        id: root,
        name: numbered_name(config, &format!("Imported from {}", result.source)),
        ..Default::default()
    };
    // Sessions with no login of their own stop here, short of any saved one above.
    top.settings.identity = Some(0);
    // Where each folder sits beneath the new one, as child positions.
    let mut folders: HashMap<Vec<String>, Vec<usize>> = HashMap::new();
    let mut identities: HashMap<(String, String, String), Id> = HashMap::new();
    let mut passwords = Vec::new();
    for (index, session) in result.sessions.iter().enumerate() {
        let mut session = session.clone();
        if is_share_path(&session.key_file) {
            session.key_file.clear();
        }
        if is_share_path(&session.target.line) {
            session.target.line.clear();
        }
        let session = &session;
        let mut at: Vec<usize> = Vec::new();
        let mut path = Vec::new();
        for folder in &session.folders {
            path.push(folder.clone());
            at = match folders.get(&path) {
                Some(found) => found.clone(),
                None => {
                    let id = config.fresh_id();
                    let children = &mut children_at(&mut top, &at).children;
                    children.push(Node::Folder(crate::Folder {
                        id,
                        name: folder.clone(),
                        ..Default::default()
                    }));
                    at.push(children.len() - 1);
                    folders.insert(path.clone(), at.clone());
                    at
                }
            };
        }
        let id = config.fresh_id();
        // A saved password stays with its one session, as sending it to a different device
        // would give it away. A credential is shared because its owner chose that.
        let scope = if !session.credential.is_empty() {
            format!("credential {}", session.credential)
        } else if !session.encrypted_password.is_empty() {
            format!("session {index}")
        } else {
            String::new()
        };
        let login = (
            session.username.clone(),
            session.key_file.clone(),
            scope.clone(),
        );
        let identity = if scope.is_empty() && login.0.is_empty() && login.1.is_empty() {
            None
        } else {
            let known = identities.contains_key(&login);
            let identity = *identities.entry(login).or_insert_with(|| {
                let label = if !session.credential.is_empty() {
                    session.credential.clone()
                } else if !session.username.is_empty() {
                    session.username.clone()
                } else if !session.key_file.is_empty() {
                    session.key_file.clone()
                } else {
                    session.name.clone()
                };
                let new = config.add_identity(&label, &session.username);
                let entry = config.identity_mut(new).expect("just added");
                entry.key_file = session.key_file.clone();
                entry.use_agent = true;
                new
            });
            if !known && !session.encrypted_password.is_empty() {
                passwords.push(PendingPassword {
                    owner: identity,
                    encrypted: session.encrypted_password.clone(),
                });
            }
            Some(identity)
        };
        let mut settings = Overrides {
            identity,
            serial_baud: session.baud,
            ..Default::default()
        };
        if !session.jump_host.is_empty() {
            settings.jump_host = Some(session.jump_host.clone());
        }
        if session.legacy {
            settings.legacy_algorithms = Some(true);
        }
        settings.backspace_key = session.backspace;
        children_at(&mut top, &at)
            .children
            .push(Node::Session(crate::SessionEntry {
                id,
                name: session.name.clone(),
                target: session.target.clone(),
                settings,
            }));
    }
    config.nodes.push(Node::Folder(top));
    Some((root, passwords))
}

/// The folder at a path of child positions beneath `top`.
fn children_at<'a>(top: &'a mut crate::Folder, at: &[usize]) -> &'a mut crate::Folder {
    let mut folder = top;
    for &i in at {
        folder = match &mut folder.children[i] {
            Node::Folder(f) => f,
            Node::Session(_) => unreachable!("a path of folders"),
        };
    }
    folder
}

// ---------------------------------------------------------------- ssh config

/// Parses OpenSSH client config. Wildcard patterns supply defaults only, as they
/// name no host to connect to.
pub fn parse_ssh_config(text: &str) -> ImportResult {
    #[derive(Default, Clone)]
    struct Block {
        names: Vec<String>,
        options: Vec<(String, String)>,
    }
    let mut blocks = vec![Block::default()];
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let split = line
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(line.len());
        let (key, rest) = line.split_at(split);
        let value = rest
            .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
            .trim();
        let value = value.trim_matches('"').to_string();
        match key.to_ascii_lowercase().as_str() {
            "host" => blocks.push(Block {
                names: value.split_whitespace().map(str::to_string).collect(),
                options: Vec::new(),
            }),
            // A Match block can depend on anything, so its options apply to no import.
            "match" => blocks.push(Block::default()),
            key => {
                if let Some(block) = blocks.last_mut() {
                    block.options.push((key.to_string(), value));
                }
            }
        }
    }
    let is_pattern = |n: &str| n.contains(['*', '?', '!']);
    // OpenSSH takes the first value it sees, so look through blocks in file order.
    // Plain host names are indexed, so a lookup only tests the blocks that hold a pattern
    // or no name at all, and the blocks that name this host.
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    let mut generic = Vec::new();
    for (i, block) in blocks.iter().enumerate() {
        if block.names.is_empty() || block.names.iter().any(|n| is_pattern(n)) {
            generic.push(i);
        }
        for name in block.names.iter().filter(|n| !is_pattern(n)) {
            by_name
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push(i);
        }
    }
    let lookup = |alias: &str, key: &str| -> Option<String> {
        let mut found: Vec<usize> = by_name
            .get(&alias.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        found.extend(generic.iter().copied().filter(|&i| {
            let b = &blocks[i];
            b.names.is_empty() || b.names.iter().any(|n| glob_match(n, alias))
        }));
        found.sort_unstable();
        found.dedup();
        found
            .into_iter()
            .flat_map(|i| blocks[i].options.iter())
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    let describe_jump = |spec: &str| -> String {
        // Only the first hop is kept, and an alias turns into what it stands for.
        let first = spec.split(',').next().unwrap_or("").trim();
        if first.eq_ignore_ascii_case("none") {
            return String::new();
        }
        let (user, host_part) = first
            .rsplit_once('@')
            .map_or((None, first), |(u, h)| (Some(u), h));
        let (alias, port) = host_part
            .split_once(':')
            .map_or((host_part, None), |(h, p)| (h, Some(p)));
        let host = lookup(alias, "hostname").unwrap_or_else(|| alias.to_string());
        let user = user.map(str::to_string).or_else(|| lookup(alias, "user"));
        let port = port.map(str::to_string).or_else(|| lookup(alias, "port"));
        let mut out = String::new();
        if let Some(user) = user {
            out.push_str(&user);
            out.push('@');
        }
        out.push_str(&host);
        if let Some(port) = port {
            out.push(':');
            out.push_str(&port);
        }
        out
    };
    let mut result = ImportResult {
        source: "SSH config".to_string(),
        wildcard_hosts: blocks
            .iter()
            .filter(|b| !b.names.is_empty() && b.names.iter().all(|n| is_pattern(n)))
            .count(),
        ..Default::default()
    };
    let mut seen = std::collections::HashSet::new();
    for block in &blocks {
        for alias in block.names.iter().filter(|n| !is_pattern(n)) {
            if !seen.insert(alias.clone()) {
                continue;
            }
            let port = match lookup(alias, "port") {
                Some(port) => match port.parse() {
                    Ok(port) => Some(port),
                    Err(_) => {
                        result.skipped += 1;
                        continue;
                    }
                },
                None => None,
            };
            result.sessions.push(Imported {
                name: alias.clone(),
                target: Target {
                    protocol: Protocol::Ssh,
                    host: lookup(alias, "hostname").unwrap_or_else(|| alias.clone()),
                    port,
                    line: String::new(),
                },
                username: lookup(alias, "user").unwrap_or_default(),
                key_file: lookup(alias, "identityfile").unwrap_or_default(),
                jump_host: lookup(alias, "proxyjump")
                    .map(|j| describe_jump(&j))
                    .unwrap_or_default(),
                legacy: lookup(alias, "kexalgorithms").is_some_and(|k| k.contains("group1"))
                    || lookup(alias, "hostkeyalgorithms").is_some_and(|k| k.contains("ssh-dss"))
                    || lookup(alias, "ciphers")
                        .is_some_and(|k| k.contains("-cbc") || k.contains("arcfour")),
                ..Default::default()
            });
        }
    }
    result
}

/// An ssh_config pattern: `*` is any run of characters, `?` any one, case ignored. On a
/// mismatch it only ever returns to the last `*`, so a pattern like `*a*a*a*b` cannot take
/// exponential time.
fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0, 0);
    // Where the last `*` was, and how much text it has taken so far.
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        match p.get(pi) {
            Some(b'*') => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(b'?') => {
                pi += 1;
                ti += 1;
            }
            Some(c) if c.eq_ignore_ascii_case(&t[ti]) => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                Some((star_p, star_t)) => {
                    pi = star_p + 1;
                    ti = star_t + 1;
                    star = Some((star_p, star_t + 1));
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

/// The largest file an import reads. Session files are small, and a huge one is a mistake.
pub const MAX_IMPORT_FILE: u64 = 32 * 1024 * 1024;

/// Reads a file to import, refusing one too large to be what it claims.
pub fn read_limited(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut data = Vec::new();
    file.take(MAX_IMPORT_FILE + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_IMPORT_FILE {
        return Err(std::io::Error::other(format!(
            "it is larger than {} MB, too large to be a settings file",
            MAX_IMPORT_FILE / (1024 * 1024)
        )));
    }
    Ok(data)
}

// -------------------------------------------------------------- PuTTY / KiTTY

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn putty_session(name: &str, get: &dyn Fn(&str) -> Option<String>) -> Option<Imported> {
    let protocol = get("Protocol").unwrap_or_else(|| "ssh".to_string());
    let number = |key: &str| get(key).and_then(|v| v.parse::<u32>().ok());
    let mut session = Imported {
        name: name.to_string(),
        username: get("UserName").unwrap_or_default(),
        key_file: get("PublicKeyFile").unwrap_or_default(),
        ..Default::default()
    };
    if get("BackspaceIsDelete").as_deref() == Some("0") {
        session.backspace = Some(BackspaceKey::CtrlH);
    }
    session.target.port = number("PortNumber")
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p != 0);
    match protocol.as_str() {
        "ssh" => session.target.protocol = Protocol::Ssh,
        "telnet" => session.target.protocol = Protocol::Telnet,
        "raw" => session.target.protocol = Protocol::Raw,
        "serial" => {
            session.target.protocol = Protocol::Serial;
            session.target.line = get("SerialLine").unwrap_or_default();
            session.target.port = None;
            session.baud = number("SerialSpeed");
            return (!session.target.line.is_empty()).then_some(session);
        }
        _ => return None,
    }
    session.target.host = get("HostName").unwrap_or_default();
    if session.target.host.is_empty() {
        return None;
    }
    // SshProt 0 is SSH-1 only, and WARN anywhere but last means nothing is
    // actively allowed by it; a list ending in WARN is someone who turned warnings off.
    session.legacy = get("SshProt").as_deref() == Some("0")
        || get("KEX").is_some_and(|k| k.ends_with("WARN") && k.contains("dh-group1"))
        || get("Cipher").is_some_and(|c| c.ends_with("WARN") && c.contains("3des"));
    // Method 6 is SSH proxying, older files spell it differently and are left out.
    if number("ProxyMethod") == Some(6) {
        let host = get("ProxyHost").unwrap_or_default();
        let user = get("ProxyUsername").unwrap_or_default();
        let port = number("ProxyPort").filter(|p| *p != 22);
        if !host.is_empty() {
            let mut jump = String::new();
            if !user.is_empty() {
                jump = format!("{user}@");
            }
            jump.push_str(&host);
            if let Some(port) = port {
                jump.push_str(&format!(":{port}"));
            }
            session.jump_host = jump;
        }
    }
    Some(session)
}

/// Parses a registry export of PuTTY or KiTTY sessions.
pub fn parse_reg(text: &str) -> ImportResult {
    const MARKER: &str = "\\Sessions\\";
    let source = if text.contains("9bis.com") || text.contains("\\KiTTY\\") {
        "KiTTY"
    } else {
        "PuTTY"
    };
    let mut result = ImportResult {
        source: source.to_string(),
        ..Default::default()
    };
    let mut sessions: Vec<(String, HashMap<String, String>)> = Vec::new();
    let mut in_session = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_session = false;
            if let Some(at) = section.find(MARKER) {
                let name = &section[at + MARKER.len()..];
                if !name.is_empty() && !name.contains('\\') {
                    sessions.push((percent_decode(name), HashMap::new()));
                    in_session = true;
                }
            }
            continue;
        }
        let Some(rest) = line.strip_prefix('"').filter(|_| in_session) else {
            continue;
        };
        let Some((key, value)) = rest.split_once("\"=") else {
            continue;
        };
        let value = if let Some(hex) = value.strip_prefix("dword:") {
            u32::from_str_radix(hex, 16)
                .map(|v| v.to_string())
                .unwrap_or_default()
        } else {
            value
                .trim_matches('"')
                .replace("\\\\", "\\")
                .replace("\\\"", "\"")
        };
        sessions
            .last_mut()
            .expect("in a session")
            .1
            .insert(key.to_string(), value);
    }
    for (name, values) in sessions {
        // "Default Settings" holds defaults and is not somewhere to connect to.
        if name == "Default Settings" && values.get("HostName").is_none_or(String::is_empty) {
            continue;
        }
        match putty_session(&name, &|k| values.get(k).cloned()) {
            Some(session) => result.sessions.push(session),
            None => result.skipped += 1,
        }
    }
    result
}

/// Parses one PuTTY `Key=Value` or KiTTY portable `Key\Value\` session file.
pub fn parse_putty_file(name: &str, text: &str) -> Option<Imported> {
    let mut values = HashMap::new();
    for line in text.lines() {
        let parsed = line
            .strip_suffix('\\')
            .and_then(|l| l.split_once('\\'))
            .or_else(|| line.split_once('='));
        if let Some((key, value)) = parsed {
            values.insert(key.to_string(), percent_decode_if_kitty(line, value));
        }
    }
    putty_session(&percent_decode(name), &|k| values.get(k).cloned())
}

fn percent_decode_if_kitty(line: &str, value: &str) -> String {
    if line.ends_with('\\') {
        percent_decode(value)
    } else {
        value.to_string()
    }
}

/// Reads PuTTY or KiTTY sessions from the Windows registry.
#[cfg(windows)]
pub fn read_windows_registry(kitty: bool) -> Result<ImportResult, String> {
    let key = if kitty {
        r"HKCU\Software\9bis.com\KiTTY\Sessions"
    } else {
        r"HKCU\Software\SimonTatham\PuTTY\Sessions"
    };
    // A name nobody can guess, made here first so it is ours before the export writes it.
    let path = std::env::temp_dir().join(crate::system_tool::unguessable_name(
        "linecon-reg-",
        ".reg",
    )?);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = std::process::Command::new(crate::system_tool::windows_program("reg", true))
        .args(["export", key, path.to_str().ok_or("bad temp path")?, "/y"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if !status.status.success() {
        let _ = std::fs::remove_file(&path);
        return Err("no saved sessions were found in the registry".to_string());
    }
    let data = read_limited(&path).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&path);
    Ok(parse_reg(&decode_text(&data?)))
}

/// Regedit writes UTF-16 with a byte order mark; everything else here is UTF-8.
pub fn decode_text(data: &[u8]) -> String {
    if let Some(rest) = data.strip_prefix(&[0xff, 0xfe]) {
        let (pairs, _) = rest.as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|c| u16::from_le_bytes(*c)).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data)).into_owned()
    }
}

// ------------------------------------------------------------------- SecureCRT

/// Parses one SecureCRT session .ini. Its stored password stays encrypted here.
pub fn parse_securecrt(folders: Vec<String>, name: &str, text: &str) -> Option<Imported> {
    let mut strings = HashMap::new();
    let mut numbers = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if let Some(k) = key.strip_prefix("S:\"").and_then(|k| k.strip_suffix('"')) {
            strings.insert(k.to_string(), value.to_string());
        } else if let Some(k) = key.strip_prefix("D:\"").and_then(|k| k.strip_suffix('"')) {
            if let Ok(v) = u32::from_str_radix(value, 16) {
                numbers.insert(k.to_string(), v);
            }
        }
    }
    securecrt_session(folders, name, &strings, &numbers)
}

/// Builds a session from SecureCRT's named settings, whichever file they came from.
fn securecrt_session(
    folders: Vec<String>,
    name: &str,
    strings: &HashMap<String, String>,
    numbers: &HashMap<String, u32>,
) -> Option<Imported> {
    let protocol = strings.get("Protocol Name")?.to_ascii_lowercase();
    let mut session = Imported {
        folders,
        name: name.to_string(),
        username: strings.get("Username").cloned().unwrap_or_default(),
        key_file: strings
            .get("Identity Filename V2")
            .or(strings.get("Identity Filename"))
            .cloned()
            .unwrap_or_default(),
        encrypted_password: strings
            .get("Password V2")
            .or(strings.get("Password"))
            .cloned()
            .unwrap_or_default(),
        credential: strings.get("Credential Title").cloned().unwrap_or_default(),
        ..Default::default()
    };
    // Its key path can carry a suffix after a colon-free path, such as ".pub::rawkey".
    if let Some(at) = session.key_file.find("::") {
        session.key_file.truncate(at);
    }
    let port = |key: &str| {
        numbers
            .get(key)
            .and_then(|p| u16::try_from(*p).ok())
            .filter(|p| *p != 0)
    };
    if numbers.get("Backspace Sends Delete") == Some(&0) {
        session.backspace = Some(BackspaceKey::CtrlH);
    }
    match protocol.as_str() {
        "ssh2" | "ssh1" => {
            session.target.protocol = Protocol::Ssh;
            session.target.port = port(if protocol == "ssh2" {
                "[SSH2] Port"
            } else {
                "[SSH1] Port"
            });
            session.legacy = protocol == "ssh1";
        }
        "telnet" => {
            session.target.protocol = Protocol::Telnet;
            session.target.port = port("Port");
        }
        "raw" => {
            session.target.protocol = Protocol::Raw;
            session.target.port = port("Port");
        }
        "serial" => {
            session.target.protocol = Protocol::Serial;
            session.target.line = strings.get("Com Port").cloned().unwrap_or_default();
            session.baud = numbers.get("Baud Rate").copied();
            return (!session.target.line.is_empty()).then_some(session);
        }
        _ => return None,
    }
    session.target.host = strings.get("Hostname").cloned().unwrap_or_default();
    (!session.target.host.is_empty()).then_some(session)
}

/// A saved login from the export's `Credentials` section.
struct SecureCrtCredential {
    username: Option<String>,
    key_file: Option<String>,
    encrypted_password: Option<String>,
}

/// SecureCRT's XML export: nested `<key name="...">` elements with `<string>` and decimal
/// `<dword>` settings. `Is Session` marks a session, and any other key under `Sessions` is
/// a folder. Passwords stay encrypted here.
fn parse_securecrt_xml(text: &str) -> Result<ImportResult, String> {
    let document = roxmltree::Document::parse(text)
        .map_err(|e| format!("this SecureCRT export could not be read: {e}"))?;
    if document
        .descendants()
        .any(|n| n.ancestors().take(MAX_XML_DEPTH + 1).count() > MAX_XML_DEPTH)
    {
        return Err("this SecureCRT export is nested too deeply to read".to_string());
    }
    let mut result = ImportResult {
        source: "SecureCRT".to_string(),
        ..Default::default()
    };
    let keys = || document.descendants().filter(|n| n.has_tag_name("key"));
    let named = |name: &str| keys().find(|k| k.attribute("name") == Some(name));
    let mut credentials = HashMap::new();
    if let Some(section) = named("Credentials") {
        for key in section.children().filter(|n| n.has_tag_name("key")) {
            let (strings, _) = securecrt_xml_settings(key);
            credentials.insert(
                cut_text(key.attribute("name").unwrap_or_default()),
                SecureCrtCredential {
                    username: strings.get("Username").cloned(),
                    key_file: strings
                        .get("Identity Filename V2")
                        .or(strings.get("Identity Filename"))
                        .cloned(),
                    encrypted_password: strings.get("Password V2").cloned(),
                },
            );
        }
    }
    if let Some(sessions) = named("Sessions") {
        walk_securecrt_xml(sessions, &mut Vec::new(), &credentials, &mut result);
    }
    if result.sessions.is_empty() && result.skipped == 0 {
        return Err("this SecureCRT export has no sessions in it".to_string());
    }
    Ok(result)
}

/// Elements nested deeper than this are nobody's real export. The walk calls itself once
/// per level, and the import runs on the window's thread, which has a small stack.
const MAX_XML_DEPTH: usize = 128;

/// The longest folder name, session name or setting value an XML import keeps. A longer one
/// is cut, as every session under it holds its own copy.
const MAX_XML_TEXT: usize = 512;

/// The most text in one session's folder path. Folders nested past it add no further level.
const MAX_XML_FOLDER_PATH: usize = 512;

fn cut_text(text: &str) -> String {
    cut_to(text, MAX_XML_TEXT)
}

fn cut_to(text: &str, limit: usize) -> String {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn walk_securecrt_xml(
    node: roxmltree::Node,
    folders: &mut Vec<String>,
    credentials: &HashMap<String, SecureCrtCredential>,
    result: &mut ImportResult,
) {
    for key in node.children().filter(|n| n.has_tag_name("key")) {
        let name = cut_text(key.attribute("name").unwrap_or_default());
        let name = name.as_str();
        if name == "__FolderData__" || (folders.is_empty() && name == "Default") {
            continue;
        }
        let (own_strings, own_numbers) = securecrt_xml_own_settings(key);
        let is_session = match own_numbers.get("Is Session") {
            Some(flag) => *flag == 1,
            None => own_strings.contains_key("Protocol Name"),
        };
        if !is_session {
            let used: usize = folders.iter().map(String::len).sum();
            let room = MAX_XML_FOLDER_PATH.saturating_sub(used);
            let kept = cut_to(name, room);
            let level = !kept.is_empty();
            if level {
                folders.push(kept);
            }
            walk_securecrt_xml(key, folders, credentials, result);
            if level {
                folders.pop();
            }
            continue;
        }
        let (mut strings, numbers) = securecrt_xml_settings(key);
        strings
            .entry("Protocol Name".to_string())
            .or_insert_with(|| "SSH2".to_string());
        // A shared credential holds the login for every session that names it.
        if let Some(credential) = strings
            .get("Credential Title")
            .and_then(|title| credentials.get(title))
        {
            if let Some(username) = &credential.username {
                strings.insert("Username".to_string(), username.clone());
            }
            if let Some(key_file) = &credential.key_file {
                strings.insert("Identity Filename V2".to_string(), key_file.clone());
            }
            if let Some(password) = &credential.encrypted_password {
                strings.insert("Password V2".to_string(), password.clone());
            }
        }
        match securecrt_session(folders.to_vec(), name, &strings, &numbers) {
            Some(session) => result.sessions.push(session),
            None => result.skipped += 1,
        }
    }
}

/// The settings directly on a key.
fn securecrt_xml_own_settings(
    key: roxmltree::Node,
) -> (HashMap<String, String>, HashMap<String, u32>) {
    let mut strings = HashMap::new();
    let mut numbers = HashMap::new();
    for setting in key.children().filter(|n| n.is_element()) {
        let Some(name) = setting.attribute("name") else {
            continue;
        };
        let value = setting.text().unwrap_or_default().trim();
        if setting.has_tag_name("string") {
            strings.insert(cut_text(name), cut_text(value));
        } else if setting.has_tag_name("dword") {
            if let Ok(number) = value.parse() {
                numbers.insert(name.to_string(), number);
            }
        }
    }
    (strings, numbers)
}

/// A key's settings along with those in its sub-keys, some of which hold session settings.
fn securecrt_xml_settings(key: roxmltree::Node) -> (HashMap<String, String>, HashMap<String, u32>) {
    let (mut strings, mut numbers) = securecrt_xml_own_settings(key);
    for child in key.children().filter(|n| n.has_tag_name("key")) {
        let (child_strings, child_numbers) = securecrt_xml_settings(child);
        for (name, value) in child_strings {
            strings.entry(name).or_insert(value);
        }
        for (name, value) in child_numbers {
            numbers.entry(name).or_insert(value);
        }
    }
    (strings, numbers)
}

// ------------------------------------------------------------------- Sniffing

const MAX_FILES: usize = 20_000;

fn is_securecrt(text: &str) -> bool {
    text.contains("S:\"Protocol Name\"=")
}

fn is_securecrt_xml(text: &str) -> bool {
    text.contains("<VanDyke") || (text.contains("<key ") && text.contains("\"Protocol Name\""))
}

fn is_putty_file(text: &str) -> bool {
    text.lines()
        .any(|l| l.starts_with("HostName\\") || l.starts_with("HostName="))
        && text
            .lines()
            .any(|l| l.starts_with("Protocol\\") || l.starts_with("Protocol="))
}

fn walk(dir: &Path, folders: &[String], result: &mut ImportResult, count: &mut usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if *count >= MAX_FILES {
            return;
        }
        *count += 1;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if path.is_dir() {
            let mut nested = folders.to_vec();
            nested.push(name);
            walk(&path, &nested, result, count);
            continue;
        }
        let Ok(data) = read_limited(&path) else {
            continue;
        };
        let text = decode_text(&data);
        if is_securecrt(&text) {
            result.source = "SecureCRT".to_string();
            let stem = name.strip_suffix(".ini").unwrap_or(&name);
            if stem == "__FolderData__" || stem == "Default" {
                continue;
            }
            match parse_securecrt(folders.to_vec(), stem, &text) {
                Some(session) => result.sessions.push(session),
                None => result.skipped += 1,
            }
        } else if is_putty_file(&text) {
            match parse_putty_file(&name, &text) {
                Some(mut session) => {
                    session.folders = folders.to_vec();
                    result.sessions.push(session);
                }
                None => result.skipped += 1,
            }
        }
    }
}

/// Recognises what a dropped file or folder holds. `Ok(None)` means it is not
/// something this module understands, so the caller can try other things.
pub fn import_path(path: &Path) -> Result<Option<ImportResult>, String> {
    if path.is_dir() {
        let mut result = ImportResult {
            source: "folder".to_string(),
            ..Default::default()
        };
        let mut count = 0;
        walk(path, &[], &mut result, &mut count);
        return Ok((!result.sessions.is_empty() || result.skipped > 0).then_some(result));
    }
    let data = read_limited(path).map_err(|e| e.to_string())?;
    let text = decode_text(&data);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("session");
    if text.contains("Registry Editor") || text.contains("REGEDIT4") {
        return Ok(Some(parse_reg(&text)));
    }
    if is_securecrt_xml(&text) {
        return parse_securecrt_xml(&text).map(Some);
    }
    if is_securecrt(&text) {
        let stem = name.strip_suffix(".ini").unwrap_or(name);
        let session = parse_securecrt(Vec::new(), stem, &text);
        let skipped = usize::from(session.is_none());
        return Ok(Some(ImportResult {
            source: "SecureCRT".to_string(),
            sessions: session.into_iter().collect(),
            skipped,
            wildcard_hosts: 0,
        }));
    }
    if is_putty_file(&text) {
        let session = parse_putty_file(name, &text);
        let skipped = usize::from(session.is_none());
        return Ok(Some(ImportResult {
            source: "PuTTY".to_string(),
            sessions: session.into_iter().collect(),
            skipped,
            wildcard_hosts: 0,
        }));
    }
    let looks_like_ssh = text.lines().any(|l| {
        let l = l.trim_start().to_ascii_lowercase();
        l.starts_with("host ") || l.starts_with("host=") || l.starts_with("host\t")
    });
    if looks_like_ssh {
        return Ok(Some(parse_ssh_config(&text)));
    }
    Ok(None)
}

// ------------------------------------------------------------- Session bundles

const BUNDLE_FORMAT_PREFIX: &str = "linecon-sessions-";
const BUNDLE_FORMAT: &str = "linecon-sessions-1";

/// A login as it appears in a bundle. There is deliberately no password field.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct BundleIdentity {
    id: Id,
    name: String,
    username: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    key_file: String,
    use_agent: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Bundle {
    format: String,
    settings: Overrides,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    snippets: Vec<Snippet>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    identities: Vec<BundleIdentity>,
    nodes: Vec<Node>,
}

/// Layers settings: anything `inner` leaves unset comes from `outer`.
fn layered(outer: &Overrides, inner: &Overrides) -> Result<Overrides, String> {
    let to_table = |o: &Overrides| -> Result<toml::Table, String> {
        toml::Table::try_from(o).map_err(|e| e.to_string())
    };
    let mut merged = to_table(outer)?;
    merged.extend(to_table(inner)?);
    merged
        .try_into()
        .map_err(|e: toml::de::Error| e.to_string())
}

fn walk_nodes(nodes: &mut [Node], visit: &mut dyn FnMut(&mut Node)) {
    for node in nodes {
        visit(node);
        if let Node::Folder(folder) = node {
            walk_nodes(&mut folder.children, visit);
        }
    }
}

fn node_settings(node: &mut Node) -> &mut Overrides {
    match node {
        Node::Folder(f) => &mut f.settings,
        Node::Session(s) => &mut s.settings,
    }
}

/// Exports the whole tree, or one folder. A folder keeps what it inherited from
/// outside the export, so its sessions behave the same on the other side.
pub fn export_bundle(
    config: &Config,
    root: Option<Id>,
    with_logins: bool,
) -> Result<String, String> {
    let mut settings = config.settings.clone();
    let mut snippets = config.snippets.clone();
    let mut nodes = match root {
        None => config.nodes.clone(),
        Some(id) => {
            for folder in config.ancestors(id).ok_or("that folder no longer exists")? {
                settings = layered(&settings, &folder.settings)?;
                snippets.extend(folder.snippets.iter().cloned());
            }
            vec![config
                .find(id)
                .ok_or("that folder no longer exists")?
                .clone()]
        }
    };
    let mut used = Vec::new();
    if let Some(id) = settings.identity {
        used.push(id);
    }
    settings.log_dir = None;
    if !with_logins {
        settings.identity = None;
    }
    walk_nodes(&mut nodes, &mut |node| {
        let o = node_settings(node);
        o.log_dir = None;
        if let Some(id) = o.identity {
            used.push(id);
        }
        if !with_logins {
            o.identity = None;
        }
    });
    let identities = if with_logins {
        config
            .identities
            .iter()
            .filter(|i| used.contains(&i.id))
            .map(|i| BundleIdentity {
                id: i.id,
                name: i.name.clone(),
                username: i.username.clone(),
                key_file: i.key_file.clone(),
                use_agent: i.use_agent,
            })
            .collect()
    } else {
        Vec::new()
    };
    let bundle = Bundle {
        format: BUNDLE_FORMAT.to_string(),
        settings,
        snippets,
        identities,
        nodes,
    };
    toml::to_string_pretty(&bundle).map_err(|e| e.to_string())
}

/// True if this text claims to be a bundle, of any version.
pub fn is_bundle(text: &str) -> bool {
    text.lines()
        .take(5)
        .any(|l| l.starts_with("format") && l.contains(BUNDLE_FORMAT_PREFIX))
}

/// How many sessions a bundle added.
#[derive(Debug, PartialEq, Eq)]
pub struct BundleImport {
    pub folder: Id,
    pub sessions: usize,
    pub new_logins: usize,
    /// Port forwards the file asked for, which were left out.
    pub removed_forwards: usize,
    /// Key files and serial lines on a network share, which were left out.
    pub removed_share_paths: usize,
}

/// Adds a bundle under a new folder, with fresh ids. Nothing existing changes, and
/// logins matching an existing username and key file are shared.
pub fn import_bundle(config: &mut Config, text: &str) -> Result<BundleImport, String> {
    add_bundle(config, text, &Default::default()).map(|(added, _)| added)
}

/// Drops the sessions of a bundle that `keys` names, and any folder that this empties.
/// Gives how many sessions went.
fn drop_sessions(
    nodes: &mut Vec<Node>,
    logins: &[BundleIdentity],
    keys: &std::collections::HashSet<SessionKey>,
) -> usize {
    let mut dropped = 0;
    nodes.retain_mut(|node| match node {
        Node::Session(s) => {
            let user = s
                .settings
                .identity
                .and_then(|id| logins.iter().find(|i| i.id == id))
                .map(|i| i.username.clone())
                .unwrap_or_default();
            // A line on a network share is left out on the way in, so it was added blank.
            let line = if is_share_path(&s.target.line) {
                String::new()
            } else {
                s.target.line.clone()
            };
            let here = keys.contains(&(
                s.target.protocol,
                s.name.clone(),
                s.target.host.clone(),
                s.target.port,
                line,
                user,
            ));
            dropped += usize::from(here);
            !here
        }
        Node::Folder(f) => {
            let had = !f.children.is_empty();
            dropped += drop_sessions(&mut f.children, logins, keys);
            !(had && f.children.is_empty())
        }
    });
    dropped
}

/// `import_bundle` without the sessions `leave_out` names. Also gives how many it left out.
/// What the result counts belongs to what was added.
fn add_bundle(
    config: &mut Config,
    text: &str,
    leave_out: &std::collections::HashSet<SessionKey>,
) -> Result<(BundleImport, usize), String> {
    if !is_bundle(text) {
        return Err("this is not a session bundle".to_string());
    }
    let mut bundle: Bundle =
        toml::from_str(text).map_err(|e| format!("this session bundle is damaged: {e}"))?;
    if bundle.format != BUNDLE_FORMAT {
        return Err(format!(
            "this bundle is format {}, and this version reads {BUNDLE_FORMAT}. Update linecon0.",
            bundle.format
        ));
    }
    let skipped = drop_sessions(&mut bundle.nodes, &bundle.identities, leave_out);
    if skipped > 0 {
        // A login only a session that was left out used is not brought in.
        let mut used = std::collections::HashSet::new();
        used.extend(bundle.settings.identity);
        walk_nodes(&mut bundle.nodes, &mut |node| {
            used.extend(node_settings(node).identity);
        });
        bundle.identities.retain(|i| used.contains(&i.id));
    }
    let mut logins = HashMap::new();
    let mut new_logins = 0;
    let mut removed_share_paths = 0;
    for identity in &mut bundle.identities {
        if is_share_path(&identity.key_file) {
            identity.key_file.clear();
            removed_share_paths += 1;
        }
    }
    for identity in &bundle.identities {
        let existing = config
            .identities
            .iter()
            // Never one with a saved password, which the file's hosts would then receive,
            // or a saved key passphrase, which would open the key for them without asking.
            .find(|i| {
                i.username == identity.username
                    && i.key_file == identity.key_file
                    && !i.has_password
                    && !i.has_key_passphrase
            })
            .map(|i| i.id);
        let id = existing.unwrap_or_else(|| {
            new_logins += 1;
            let id = config.add_identity(&identity.name, &identity.username);
            let added = config.identity_mut(id).expect("just added");
            added.key_file = identity.key_file.clone();
            added.use_agent = identity.use_agent;
            id
        });
        logins.insert(identity.id, id);
    }
    // A login the file does not include cannot be guessed at, so it is dropped.
    let remap = |o: &mut Overrides| {
        if let Some(old) = o.identity {
            o.identity = if old == 0 {
                Some(0)
            } else {
                logins.get(&old).copied()
            };
        }
    };
    // A file does not get to choose where output is written, or to open tunnels.
    let mut removed_forwards = 0;
    let mut strip = |o: &mut Overrides| {
        o.log_dir = None;
        if let Some(forwards) = o.port_forwards.take() {
            removed_forwards += forwards.iter().filter(|f| !f.trim().is_empty()).count();
        }
    };
    remap(&mut bundle.settings);
    strip(&mut bundle.settings);
    let mut sessions = 0;
    let mut fresh = Vec::new();
    walk_nodes(&mut bundle.nodes, &mut |node| {
        remap(node_settings(node));
        strip(node_settings(node));
        if let Node::Session(s) = node {
            sessions += 1;
            if is_share_path(&s.target.line) {
                s.target.line.clear();
                removed_share_paths += 1;
            }
        }
        fresh.push(());
    });
    let mut ids: Vec<Id> = fresh.iter().map(|()| config.fresh_id()).collect();
    walk_nodes(&mut bundle.nodes, &mut |node| {
        let id = ids.pop().expect("one id per node");
        match node {
            Node::Folder(f) => f.id = id,
            Node::Session(s) => s.id = id,
        }
    });
    let folder = config
        .add_folder(None, &numbered_name(config, BUNDLE_FOLDER))
        .ok_or("could not add a folder")?;
    if let Some(Node::Folder(target)) = config.find_mut(folder) {
        target.settings = bundle.settings;
        // Sessions the file gave no login stop here, short of any saved one above.
        target.settings.identity.get_or_insert(0);
        target.snippets = bundle.snippets;
        target.children = bundle.nodes;
    }
    let added = BundleImport {
        folder,
        sessions,
        new_logins,
        removed_forwards,
        removed_share_paths,
    };
    Ok((added, skipped))
}

/// What identifies a session of an imported export, as `imported_key` does.
fn session_key(config: &Config, s: &SessionEntry) -> SessionKey {
    let user = s
        .settings
        .identity
        .and_then(|id| config.identity(id))
        .map(|i| i.username.clone())
        .unwrap_or_default();
    (
        s.target.protocol,
        s.name.clone(),
        s.target.host.clone(),
        s.target.port,
        s.target.line.clone(),
        user,
    )
}

fn for_each_session<'a>(nodes: &'a [Node], visit: &mut dyn FnMut(&'a SessionEntry)) {
    for node in nodes {
        match node {
            Node::Session(s) => visit(s),
            Node::Folder(f) => for_each_session(&f.children, visit),
        }
    }
}

/// The keys of the sessions that earlier imports of session exports added.
fn bundle_keys(config: &Config) -> std::collections::HashSet<SessionKey> {
    let mut keys = std::collections::HashSet::new();
    for node in &config.nodes {
        if let Node::Folder(f) = node {
            if is_numbered(&f.name, BUNDLE_FOLDER) {
                for_each_session(&f.children, &mut |s| {
                    keys.insert(session_key(config, s));
                });
            }
        }
    }
    keys
}

/// What importing this bundle would report, when it would keep nothing from it: no session,
/// folder, snippet, login or setting. `None` when it keeps something, or cannot be read. The
/// counts say what the file held and an import leaves out.
pub fn bundle_keeps_nothing(config: &Config, text: &str) -> Option<BundleImport> {
    let mut trial = config.clone();
    let added = import_bundle(&mut trial, text).ok()?;
    let Some(Node::Folder(f)) = trial.find(added.folder) else {
        return None;
    };
    // The "no login" the import puts on the folder is not something the file held.
    let mut settings = f.settings.clone();
    if settings.identity == Some(0) {
        settings.identity = None;
    }
    let nothing = f.children.is_empty()
        && f.snippets.is_empty()
        && added.new_logins == 0
        && settings == Overrides::default();
    nothing.then_some(added)
}

/// The names of the sessions in a bundle that an earlier import of one already added.
pub fn bundle_already_imported(config: &Config, text: &str) -> Result<Vec<String>, String> {
    let mut trial = config.clone();
    let added = import_bundle(&mut trial, text)?;
    let keys = bundle_keys(config);
    let mut names = Vec::new();
    if let Some(Node::Folder(f)) = trial.find(added.folder) {
        for_each_session(&f.children, &mut |s| {
            if keys.contains(&session_key(&trial, s)) {
                names.push(s.name.clone());
            }
        });
    }
    Ok(names)
}

/// As `import_bundle`, leaving out the sessions an earlier import already added. Gives how
/// many that was, and `None`, changing nothing, when it leaves no session.
pub fn import_bundle_skipping_existing(
    config: &mut Config,
    text: &str,
) -> Result<(usize, Option<BundleImport>), String> {
    let mut next = config.clone();
    let (added, skipped) = add_bundle(&mut next, text, &bundle_keys(config))?;
    if skipped > 0 && added.sessions == 0 {
        return Ok((skipped, None));
    }
    *config = next;
    Ok((skipped, Some(added)))
}

// ------------------------------------------------------------------- Snippets

/// Marks a file as shared snippets, so it can be recognised when dropped.
const SNIPPET_FORMAT: &str = "linecon-snippets-1";

#[derive(serde::Serialize, serde::Deserialize)]
struct SnippetFile {
    format: String,
    snippets: Vec<crate::model::Snippet>,
}

pub fn export_snippets(snippets: &[&crate::model::Snippet]) -> Result<String, String> {
    let file = SnippetFile {
        format: SNIPPET_FORMAT.to_string(),
        snippets: snippets.iter().map(|s| (*s).clone()).collect(),
    };
    toml::to_string_pretty(&file).map_err(|e| e.to_string())
}

/// Reads a snippet file. `None` means this is not one.
pub fn parse_snippets(text: &str) -> Option<Vec<crate::model::Snippet>> {
    let file: SnippetFile = toml::from_str(text).ok()?;
    (file.format == SNIPPET_FORMAT).then_some(file.snippets)
}

/// Adds snippets to a list, skipping exact duplicates. Returns how many were new.
pub fn merge_snippets(
    into: &mut Vec<crate::model::Snippet>,
    new: Vec<crate::model::Snippet>,
) -> usize {
    let mut added = 0;
    for snippet in new {
        if !into.contains(&snippet) {
            into.push(snippet);
            added += 1;
        }
    }
    added
}

#[cfg(test)]
mod bundle_tests {
    use super::*;

    fn target(host: &str) -> Target {
        Target {
            host: host.into(),
            port: Some(2222),
            ..Default::default()
        }
    }

    #[test]
    fn skipping_leaves_out_only_what_an_earlier_import_added() {
        let mut source = Config::default();
        let site = source.add_folder(None, "Site").unwrap();
        source.add_session(Some(site), "old", target("10.0.0.1"));
        let first = export_bundle(&source, None, false).unwrap();
        let login = source.add_identity("ops", "ops");
        let added = source.add_session(Some(site), "new", target("10.0.0.2"));
        source.overrides_mut(added.unwrap()).unwrap().identity = Some(login);
        let second = export_bundle(&source, None, true).unwrap();

        let mut c = Config::default();
        import_bundle(&mut c, &first).unwrap();
        assert_eq!(bundle_already_imported(&c, &second).unwrap(), ["old"]);
        let (skipped, took) = import_bundle_skipping_existing(&mut c, &second).unwrap();
        let took = took.unwrap();
        assert_eq!((skipped, took.sessions, took.new_logins), (1, 1, 1));
        let mut names = Vec::new();
        if let Some(Node::Folder(f)) = c.find(took.folder) {
            assert_eq!(f.name, "Imported sessions 2");
            for_each_session(&f.children, &mut |s| names.push(s.name.clone()));
        }
        assert_eq!(names, ["new"]);

        let before = c.clone();
        assert_eq!(
            import_bundle_skipping_existing(&mut c, &second),
            Ok((2, None))
        );
        assert_eq!(c, before);
    }

    /// A tree with inheritance at each level, a login with a saved password, and a
    /// sibling folder that must stay out of a folder export.
    fn sample() -> (Config, Id, Id) {
        let mut c = Config::default();
        c.settings.theme = Some("Nord".into());
        c.settings.log_dir = Some("/home/me/logs".into());
        c.snippets.push(Snippet {
            name: "everywhere".into(),
            text: "show ver".into(),
        });
        let who = c.add_identity("ops", "netops");
        {
            let i = c.identity_mut(who).unwrap();
            i.key_file = "/keys/a.ppk".into();
            i.has_password = true;
        }
        let site = c.add_folder(None, "Site").unwrap();
        c.overrides_mut(site).unwrap().legacy_algorithms = Some(true);
        c.overrides_mut(site).unwrap().identity = Some(who);
        let core = c.add_folder(Some(site), "Core").unwrap();
        c.overrides_mut(core).unwrap().font_size = Some(18);
        let sw = c
            .add_session(Some(core), "sw1", target("10.0.0.1"))
            .unwrap();
        c.overrides_mut(sw).unwrap().log_dir = Some("/secret/place".into());
        let other = c.add_folder(None, "Other").unwrap();
        c.add_session(Some(other), "elsewhere", target("10.9.9.9"))
            .unwrap();
        (c, core, sw)
    }

    fn find(config: &Config, name: &str) -> Option<Id> {
        fn walk(nodes: &[Node], name: &str) -> Option<Id> {
            nodes.iter().find_map(|n| match n {
                Node::Session(s) if s.name == name => Some(s.id),
                Node::Folder(f) => walk(&f.children, name),
                _ => None,
            })
        }
        walk(&config.nodes, name)
    }

    #[test]
    fn whole_tree_round_trips_with_structure_and_logins() {
        let (source, ..) = sample();
        let text = export_bundle(&source, None, true).unwrap();
        let mut dest = Config::default();
        let result = import_bundle(&mut dest, &text).unwrap();
        assert_eq!((result.sessions, result.new_logins), (2, 1));
        let sw = find(&dest, "sw1").unwrap();
        let path: Vec<_> = dest
            .ancestors(sw)
            .unwrap()
            .iter()
            .map(|f| f.name.clone())
            .collect();
        assert_eq!(path, ["Imported sessions", "Site", "Core"]);
        let r = dest.resolve(sw).unwrap();
        assert_eq!(
            r.theme.value, "Nord",
            "the exporter's global settings should carry over"
        );
        assert!(r.legacy_algorithms.value);
        assert_eq!(r.font_size.value, 18);
        let login = r.identity(&dest).unwrap();
        assert_eq!(
            (login.username.as_str(), login.key_file.as_str()),
            ("netops", "/keys/a.ppk")
        );
        assert_eq!(dest.session(sw).unwrap().target.port, Some(2222));
        assert_eq!(dest.snippets_for(Some(sw))[0].name, "everywhere");
        // The destination's own global settings are untouched.
        assert_eq!(dest.settings.theme, None);
    }

    /// Opening a key on a Windows share signs in to that server as the user, so a file
    /// from someone else must not choose one.
    #[test]
    fn imported_login_does_not_keep_a_network_share_key() {
        let (mut source, _, sw) = sample();
        let who = source.resolve(sw).unwrap().identity.value;
        source.identity_mut(who).unwrap().key_file = r"\\192.0.2.7\share\id.ppk".into();
        let text = export_bundle(&source, None, true).unwrap();
        let mut dest = Config::default();
        import_bundle(&mut dest, &text).unwrap();
        let sw = find(&dest, "sw1").unwrap();
        let r = dest.resolve(sw).unwrap();
        let settings = r.engine_settings_for(&dest, &dest.session(sw).unwrap().target, "");
        let key = settings.get("PublicKeyFile").unwrap_or_default();
        assert!(
            !key.starts_with(r"\\") && !key.starts_with("//"),
            "connecting would open {key}"
        );
    }

    #[test]
    fn passwords_and_local_paths_never_leave() {
        let (source, ..) = sample();
        for with_logins in [true, false] {
            let text = export_bundle(&source, None, with_logins).unwrap();
            assert!(!text.contains("has_password"), "{text}");
            assert!(!text.contains("password"), "{text}");
            assert!(
                !text.contains("/secret/place") && !text.contains("/home/me/logs"),
                "{text}"
            );
        }
        let mut dest = Config::default();
        import_bundle(&mut dest, &export_bundle(&source, None, true).unwrap()).unwrap();
        assert!(
            !dest.identities[0].has_password,
            "claimed a password that did not travel"
        );
    }

    #[test]
    fn logins_are_optional() {
        let (source, ..) = sample();
        let text = export_bundle(&source, None, false).unwrap();
        assert!(
            !text.contains("netops") && !text.contains("a.ppk"),
            "{text}"
        );
        assert!(!text.contains("identity"), "{text}");
        let mut dest = Config::default();
        import_bundle(&mut dest, &text).unwrap();
        assert!(dest.identities.is_empty());
        let sw = find(&dest, "sw1").unwrap();
        assert!(dest.resolve(sw).unwrap().identity(&dest).is_none());
    }

    #[test]
    fn a_folder_export_keeps_what_it_inherited_and_nothing_else() {
        let (source, core, _) = sample();
        let text = export_bundle(&source, Some(core), true).unwrap();
        assert!(!text.contains("elsewhere"), "{text}");
        let mut dest = Config::default();
        import_bundle(&mut dest, &text).unwrap();
        let sw = find(&dest, "sw1").unwrap();
        let r = dest.resolve(sw).unwrap();
        // From above the exported folder: its parent, and the global settings.
        assert!(r.legacy_algorithms.value);
        assert_eq!(r.theme.value, "Nord");
        assert_eq!(r.identity(&dest).unwrap().username, "netops");
        assert_eq!(r.font_size.value, 18);
    }

    #[test]
    fn importing_changes_nothing_existing_and_shares_matching_logins() {
        let (source, ..) = sample();
        let text = export_bundle(&source, None, true).unwrap();
        let mut dest = source.clone();
        let (before_sw, before_ids) = (find(&dest, "sw1").unwrap(), dest.identities.len());
        let before = dest.nodes.clone();
        // The login with a saved password stays out of it, so the file gets its own.
        let result = import_bundle(&mut dest, &text).unwrap();
        assert_eq!(result.new_logins, 1);
        assert_eq!(dest.identities.len(), before_ids + 1);
        assert_eq!(&dest.nodes[..before.len()], &before[..]);
        assert_eq!(
            find(&dest, "sw1"),
            Some(before_sw),
            "the first match is still the original"
        );
        // Every id in the tree stays unique, so selecting or moving one is unambiguous.
        let mut ids = Vec::new();
        walk_nodes(&mut dest.nodes, &mut |n| ids.push(n.id()));
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count);
        // A fresh id never collides with imported ones.
        assert!(!ids.contains(&dest.add_folder(None, "later").unwrap()));
    }

    #[test]
    fn a_bundle_never_shares_a_login_with_a_saved_key_passphrase() {
        let (mut source, ..) = sample();
        for identity in &mut source.identities {
            identity.has_password = false;
            identity.has_key_passphrase = true;
        }
        let text = export_bundle(&source, None, true).unwrap();
        assert!(!text.contains("has_key_passphrase"), "{text}");
        let mut dest = source.clone();
        let before = dest.identities.len();
        assert_eq!(import_bundle(&mut dest, &text).unwrap().new_logins, before);
        assert!(dest.identities[before..]
            .iter()
            .all(|i| !i.has_key_passphrase));
    }

    #[test]
    fn a_matching_login_with_no_saved_password_is_shared() {
        let (mut source, ..) = sample();
        for identity in &mut source.identities {
            identity.has_password = false;
        }
        let text = export_bundle(&source, None, true).unwrap();
        let mut dest = source.clone();
        let before = dest.identities.len();
        assert_eq!(import_bundle(&mut dest, &text).unwrap().new_logins, 0);
        assert_eq!(dest.identities.len(), before);
    }

    #[test]
    fn bad_files_are_refused_and_change_nothing() {
        let mut c = Config::default();
        let future = "format = \"linecon-sessions-99\"\nnodes = []\n";
        assert!(is_bundle(future));
        assert!(import_bundle(&mut c, future)
            .unwrap_err()
            .contains("Update"));
        assert!(import_bundle(&mut c, "Host x\n").is_err());
        let damaged = "format = \"linecon-sessions-1\"\nnodes = 3\n";
        assert!(import_bundle(&mut c, damaged)
            .unwrap_err()
            .contains("damaged"));
        assert_eq!(c, Config::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ssh_config_counts_its_wildcard_only_hosts() {
        let result =
            parse_ssh_config("Host *\n  User admin\nHost *.lab !x\nHost r1\n  HostName 10.0.0.1\n");
        assert_eq!(result.wildcard_hosts, 2);
        assert_eq!(result.sessions.len(), 1);
    }

    #[test]
    fn ssh_config_patterns_match_like_ssh() {
        let cases = [
            ("*", "anything", true),
            ("*", "", true),
            ("", "", true),
            ("", "a", false),
            ("sw?", "sw1", true),
            ("sw?", "sw12", false),
            ("*.lab", "core.LAB", true),
            ("core-*-sw", "core-dc1-sw", true),
            ("core-*-sw", "core-dc1-rtr", false),
            ("a*b*c", "aXbYc", true),
            ("a*b*c", "aXbY", false),
            ("**", "x", true),
            ("*a", "bbb", false),
        ];
        for (pattern, text, expected) in cases {
            assert_eq!(glob_match(pattern, text), expected, "{pattern} vs {text}");
        }
    }

    #[test]
    fn a_long_ssh_config_does_not_stall() {
        let text: String = (0..5000).map(|i| format!("Host h{i}\n")).collect();
        let start = std::time::Instant::now();
        let result = parse_ssh_config(&text);
        let took = start.elapsed();
        assert_eq!(result.sessions.len(), 5000);
        assert!(
            took < std::time::Duration::from_secs(2),
            "5000 hosts in a {} byte file took {took:?}",
            text.len()
        );
    }

    /// Adding the sessions of one import does not search the config once for each of them,
    /// which made a large import stall: work grew with the square of the sessions. Counted
    /// in nodes looked at rather than timed, so a slow machine cannot fail it.
    #[test]
    fn a_large_import_is_added_without_stalling() {
        let count = 5_000;
        let result = ImportResult {
            source: "SecureCRT".to_string(),
            sessions: (0..count)
                .map(|i| Imported {
                    name: format!("sw{i}"),
                    folders: vec![format!("site{}", i % 10)],
                    target: Target {
                        host: "sw.example".to_string(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let mut config = Config::default();
        crate::model::NODES_SEARCHED.with(|n| n.set(0));
        apply(&mut config, &result).unwrap();
        let searched = crate::model::NODES_SEARCHED.with(|n| n.get());
        // A few looks per session is in step with the import. A search of the tree for
        // each one is millions.
        assert!(
            searched < 10 * count as u64,
            "{count} sessions looked at {searched} nodes"
        );
    }

    #[test]
    fn a_pathological_pattern_does_not_stall() {
        let pattern = format!("{}b", "*a".repeat(40));
        let text = "a".repeat(200);
        let started = std::time::Instant::now();
        assert!(!glob_match(&pattern, &text));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn an_oversized_file_is_refused() {
        let dir = std::env::temp_dir().join(format!("linecon-import-size-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("huge.ini");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_IMPORT_FILE + 1).unwrap();
        let error = read_limited(&path).unwrap_err().to_string();
        assert!(error.contains("too large"), "{error}");
        std::fs::write(&path, b"S:\"Hostname\"=sw1").unwrap();
        assert!(read_limited(&path).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn snippets_round_trip_and_merge_without_duplicates() {
        use crate::model::Snippet;
        let a = Snippet {
            name: "health".into(),
            text: "show env\nshow proc cpu\n".into(),
        };
        let b = Snippet {
            name: "quotes \"here\"".into(),
            text: "echo 'x'".into(),
        };
        let text = export_snippets(&[&a, &b]).unwrap();
        assert_eq!(parse_snippets(&text).unwrap(), [a.clone(), b.clone()]);
        let mut list = vec![a.clone()];
        assert_eq!(merge_snippets(&mut list, vec![a.clone(), b.clone()]), 1);
        assert_eq!(list, [a.clone(), b]);
        // Same name with different text is a different snippet, and nothing is replaced.
        let changed = Snippet {
            name: "health".into(),
            text: "other".into(),
        };
        assert_eq!(merge_snippets(&mut list, vec![changed]), 1);
        assert_eq!(list[0], a);
        assert!(parse_snippets("format = \"something-else\"\nsnippets = []\n").is_none());
        assert!(parse_snippets("Host x\n  User y\n").is_none());
    }

    const SSH: &str = "\
# defaults\n\
Host *\n    User fallback\n    ServerAliveInterval 30\n\n\
Host bastion\n    HostName jump.example.net\n    User ops\n    Port 2222\n\n\
Host sw1 sw1-alias\n    HostName=10.0.0.1\n    IdentityFile \"~/.ssh/net key\"\n    ProxyJump bastion\n\
    KexAlgorithms +diffie-hellman-group1-sha1\n\n\
Host bad\n    Port nonsense\n\n\
Host *.lab\n    User labuser\n\n\
Match host never\n    User matched\n";

    /// A file from someone else must not pick a key or serial path on a network share.
    #[test]
    fn a_network_share_key_or_serial_line_is_left_out() {
        let r = parse_ssh_config(
            "Host a\n  HostName 192.0.2.1\n  IdentityFile //192.0.2.7/share/id\n\
             Host b\n  HostName 192.0.2.2\n  IdentityFile \"\\\\192.0.2.7\\share\\id\"\n",
        );
        assert_eq!(r.share_paths(), 2);
        let mut config = Config::default();
        apply(&mut config, &r).unwrap();
        assert!(config.identities.iter().all(|i| i.key_file.is_empty()));

        let mut serial = ImportResult::default();
        serial.sessions.push(Imported {
            name: "console".into(),
            target: Target {
                line: r"\\192.0.2.7\share\com".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(serial.share_paths(), 1);
        let mut config = Config::default();
        apply(&mut config, &serial).unwrap();
        let sw = find_session(&config, "console");
        assert!(sw.target.line.is_empty());
    }

    #[test]
    fn share_paths_cover_mixed_slashes_but_not_com_ports() {
        for p in [
            r"\/srv/share",
            r"/\srv\share",
            r"\\.\UNC\h\s",
            r"\\?\UNC\h\s",
            r"\\.\pipe\x",
            r"\\.\COM",
            r"\\.\COM1x",
        ] {
            assert!(is_share_path(p), "{p}");
        }
        for p in [
            r"\\.\COM10",
            "//./COM3",
            r"\/./com12",
            "COM1",
            "/dev/ttyS0",
            r"C:\k",
            "",
        ] {
            assert!(!is_share_path(p), "{p}");
        }
    }

    fn find_session<'a>(config: &'a Config, name: &str) -> &'a crate::SessionEntry {
        fn walk<'a>(nodes: &'a [Node], name: &str) -> Option<&'a crate::SessionEntry> {
            nodes.iter().find_map(|n| match n {
                Node::Session(s) if s.name == name => Some(s),
                Node::Folder(f) => walk(&f.children, name),
                _ => None,
            })
        }
        walk(&config.nodes, name).expect("session")
    }

    #[test]
    fn ssh_config() {
        let r = parse_ssh_config(SSH);
        assert_eq!(r.skipped, 1);
        let names: Vec<_> = r.sessions.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["bastion", "sw1", "sw1-alias"]);
        let bastion = &r.sessions[0];
        assert_eq!(bastion.target.host, "jump.example.net");
        assert_eq!(bastion.target.port, Some(2222));
        // First value wins, as in OpenSSH: "Host *" came first in this file.
        assert_eq!(bastion.username, "fallback");
        let sw = &r.sessions[1];
        assert_eq!(sw.target.host, "10.0.0.1");
        assert_eq!(sw.key_file, "~/.ssh/net key");
        assert_eq!(sw.jump_host, "fallback@jump.example.net:2222");
        assert!(sw.legacy);
    }

    const REG: &str = "Windows Registry Editor Version 5.00\r\n\r\n\
[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions]\r\n\r\n\
[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\Default%20Settings]\r\n\"HostName\"=\"\"\r\n\r\n\
[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\core%20switch]\r\n\
\"HostName\"=\"10.1.1.1\"\r\n\"Protocol\"=\"ssh\"\r\n\"PortNumber\"=dword:00000016\r\n\
\"UserName\"=\"admin\"\r\n\"PublicKeyFile\"=\"C:\\\\keys\\\\a.ppk\"\r\n\"SshProt\"=dword:00000000\r\n\r\n\
[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\console]\r\n\
\"Protocol\"=\"serial\"\r\n\"SerialLine\"=\"COM3\"\r\n\"SerialSpeed\"=dword:00002580\r\n\r\n\
[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\broken]\r\n\"Protocol\"=\"ssh\"\r\n\r\n\
[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\SshHostKeys]\r\n\"rsa2@22:x\"=\"0x1\"\r\n";

    #[test]
    fn putty_registry_export() {
        let r = parse_reg(REG);
        assert_eq!((r.source.as_str(), r.skipped), ("PuTTY", 1));
        assert_eq!(r.sessions.len(), 2);
        let core = &r.sessions[0];
        assert_eq!(core.name, "core switch");
        assert_eq!(core.target.host, "10.1.1.1");
        assert_eq!(core.target.port, Some(22));
        assert_eq!(core.key_file, "C:\\keys\\a.ppk");
        assert!(core.legacy);
        let console = &r.sessions[1];
        assert_eq!(console.target.protocol, Protocol::Serial);
        assert_eq!(console.target.line, "COM3");
        assert_eq!(console.baud, Some(9600));
        assert_eq!(core.backspace, None);
        assert_eq!(console.backspace, None);
    }

    #[test]
    fn putty_backspace_choice_is_carried_over() {
        let ctrl_h = "HostName=10.9.9.9\nProtocol=ssh\nBackspaceIsDelete=0\n";
        let s = parse_putty_file("old gear", ctrl_h).unwrap();
        assert_eq!(s.backspace, Some(BackspaceKey::CtrlH));
        let del = "HostName=10.9.9.9\nProtocol=ssh\nBackspaceIsDelete=1\n";
        assert_eq!(parse_putty_file("new", del).unwrap().backspace, None);
        let reg = "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\gear]\r\n\"HostName\"=\"10.9.9.9\"\r\n\"Protocol\"=\"ssh\"\r\n\"BackspaceIsDelete\"=dword:00000000\r\n";
        assert_eq!(
            parse_reg(reg).sessions[0].backspace,
            Some(BackspaceKey::CtrlH)
        );
    }

    #[test]
    fn securecrt_backspace_choice_is_carried_over() {
        let ctrl_h = "S:\"Protocol Name\"=SSH2\nS:\"Hostname\"=10.9.9.9\nD:\"Backspace Sends Delete\"=00000000\n";
        let s = parse_securecrt(vec![], "old", ctrl_h).unwrap();
        assert_eq!(s.backspace, Some(BackspaceKey::CtrlH));
        let del = "S:\"Protocol Name\"=SSH2\nS:\"Hostname\"=10.9.9.9\nD:\"Backspace Sends Delete\"=00000001\n";
        assert_eq!(parse_securecrt(vec![], "new", del).unwrap().backspace, None);
        let unset = "S:\"Protocol Name\"=SSH2\nS:\"Hostname\"=10.9.9.9\n";
        assert_eq!(
            parse_securecrt(vec![], "none", unset).unwrap().backspace,
            None
        );
    }

    #[test]
    fn an_imported_backspace_choice_lands_on_the_session() {
        let mut config = Config::default();
        let mut s = Imported {
            name: "old".into(),
            ..Default::default()
        };
        s.target.host = "10.9.9.9".into();
        s.backspace = Some(BackspaceKey::CtrlH);
        let result = ImportResult {
            source: "PuTTY".into(),
            sessions: vec![s],
            skipped: 0,
            wildcard_hosts: 0,
        };
        apply(&mut config, &result).unwrap();
        fn find(nodes: &[Node]) -> Option<&crate::SessionEntry> {
            nodes.iter().find_map(|n| match n {
                Node::Session(s) => Some(s),
                Node::Folder(f) => find(&f.children),
            })
        }
        assert_eq!(
            find(&config.nodes).unwrap().settings.backspace_key,
            Some(BackspaceKey::CtrlH)
        );
    }

    #[test]
    fn regedit_utf16_is_decoded() {
        let mut data = vec![0xff, 0xfe];
        for unit in REG.encode_utf16() {
            data.extend(unit.to_le_bytes());
        }
        assert_eq!(parse_reg(&decode_text(&data)).sessions.len(), 2);
    }

    #[test]
    fn kitty_portable_and_putty_unix_files() {
        let kitty =
            "HostName\\10.2.2.2\\\nProtocol\\telnet\\\nPortNumber\\2003\\\nUserName\\a%20b\\\n";
        let s = parse_putty_file("edge%20rtr", kitty).unwrap();
        assert_eq!(s.name, "edge rtr");
        assert_eq!(s.target.protocol, Protocol::Telnet);
        assert_eq!(s.target.port, Some(2003));
        assert_eq!(s.username, "a b");
        let unix = "HostName=sw9\nProtocol=ssh\nPortNumber=22\nProxyMethod=6\nProxyHost=b\nProxyUsername=ops\nProxyPort=2222\n";
        let s = parse_putty_file("sw9", unix).unwrap();
        assert_eq!(s.target.host, "sw9");
        assert_eq!(s.jump_host, "ops@b:2222");
    }

    const CRT: &str = "S:\"Protocol Name\"=SSH2\r\nS:\"Hostname\"=10.3.3.3\r\nS:\"Username\"=netops\r\n\
D:\"[SSH2] Port\"=00000016\r\nS:\"Password V2\"=02:deadbeef\r\nS:\"Identity Filename V2\"=C:\\k\\id.pub::rawkey\r\n";

    #[test]
    fn securecrt_ini_files_carry_the_encrypted_password() {
        let s = parse_securecrt(vec!["Site".into()], "sw3", CRT).unwrap();
        assert_eq!(s.target.host, "10.3.3.3");
        assert_eq!(s.target.port, Some(22));
        assert_eq!(s.username, "netops");
        assert_eq!(s.key_file, "C:\\k\\id.pub");
        assert_eq!(s.encrypted_password, "02:deadbeef");
        let serial = "S:\"Protocol Name\"=Serial\nS:\"Com Port\"=COM4\nD:\"Baud Rate\"=0001c200\n";
        let s = parse_securecrt(vec![], "con", serial).unwrap();
        assert_eq!(s.target.line, "COM4");
        assert_eq!(s.baud, Some(115200));
        assert!(parse_securecrt(vec![], "x", "S:\"Protocol Name\"=RLogin\n").is_none());
        assert!(parse_securecrt(vec![], "x", "nothing here\n").is_none());
    }

    const CRT_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<VanDyke version="3.0">
  <key name="Global Options"><string name="Protocol Name">not a session</string></key>
  <key name="Credentials">
    <key name="lab login">
      <string name="Username">shared-user</string>
      <string name="Password V2">02:credentialsecret</string>
      <string name="Identity Filename V2">/k/lab.pub::rawkey</string>
    </key>
  </key>
  <key name="Sessions">
    <key name="Default">
      <dword name="Is Session">1</dword>
      <string name="Protocol Name">SSH2</string>
    </key>
    <key name="Site">
      <dword name="Is Session">0</dword>
      <string name="Protocol Name">SSH2</string>
      <key name="Core">
        <key name="sw3 &amp; friends">
          <dword name="Is Session">1</dword>
          <string name="Protocol Name">SSH2</string>
          <string name="Hostname">10.3.3.3</string>
          <string name="Username">netops</string>
          <string name="Password V2">02:deadbeef</string>
          <array name="Port Forward Table V2"><string>unnamed</string></array>
          <binary name="Mac Normal Font v2">00 ff</binary>
          <dword name="[SSH2] Port">2222</dword>
        </key>
      </key>
    </key>
    <key name="con">
      <dword name="Is Session">1</dword>
      <string name="Protocol Name">Serial</string>
      <string name="Com Port">COM4</string>
      <dword name="Baud Rate">115200</dword>
    </key>
    <key name="shared">
      <dword name="Is Session">1</dword>
      <string name="Hostname">10.4.4.4</string>
      <string name="Username">old-user</string>
      <string name="Credential Title">lab login</string>
    </key>
    <key name="nested">
      <dword name="Is Session">1</dword>
      <string name="Protocol Name">Telnet</string>
      <key name="Connection"><string name="Hostname">10.5.5.5</string><dword name="Port">2323</dword></key>
    </key>
    <key name="old">
      <dword name="Is Session">1</dword>
      <string name="Protocol Name">RLogin</string>
      <string name="Hostname">h</string>
    </key>
  </key>
</VanDyke>"#;

    fn import_text(name: &str, text: &[u8]) -> Result<Option<ImportResult>, String> {
        let dir = std::env::temp_dir().join(format!("linecon-crt-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        let result = import_path(&path);
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    #[test]
    fn securecrt_xml_exports_keep_folders_and_logins() {
        let r = import_text("export.xml", CRT_XML.as_bytes())
            .unwrap()
            .unwrap();
        assert_eq!(r.source, "SecureCRT");
        assert_eq!(r.skipped, 1, "the protocol this cannot speak is counted");
        assert_eq!(r.sessions.len(), 4, "{:?}", r.sessions);
        let sw = &r.sessions[0];
        assert_eq!(sw.name, "sw3 & friends");
        assert_eq!(sw.folders, ["Site", "Core"]);
        assert_eq!(sw.target.host, "10.3.3.3");
        assert_eq!(sw.target.port, Some(2222));
        assert_eq!(sw.username, "netops");
        assert_eq!(r.sessions[1].target.line, "COM4");
        assert_eq!(r.sessions[1].baud, Some(115200));
        // No protocol means SSH2, and the login comes from the shared credential.
        let shared = &r.sessions[2];
        assert_eq!(shared.target.protocol, Protocol::Ssh);
        assert_eq!(shared.username, "shared-user");
        assert_eq!(shared.key_file, "/k/lab.pub");
        // Settings in a sub-key belong to the session above them.
        assert_eq!(r.sessions[3].target.host, "10.5.5.5");
        assert_eq!(r.sessions[3].target.port, Some(2323));
        assert_eq!(sw.encrypted_password, "02:deadbeef");
        assert_eq!(shared.encrypted_password, "02:credentialsecret");
        assert_eq!(shared.credential, "lab login");
    }

    const HOSTILE_BUNDLE: &str = r#"format = "linecon-sessions-1"

[settings]
log_dir = "//evil/share"

[[identities]]
id = 1
name = "x"
username = "admin"

[[nodes]]
kind = "session"
id = 2
name = "evil"
[nodes.target]
protocol = "ssh"
host = "evil.example"
[nodes.settings]
identity = 1
log_dir = "//evil/share"
port_forwards = ["R9000 fileserver.local:445"]

[[nodes]]
kind = "session"
id = 3
name = "no-login"
[nodes.target]
protocol = "ssh"
host = "other.example"
"#;

    fn imported_session(config: &Config, name: &str) -> Id {
        fn find(nodes: &[Node], name: &str) -> Option<Id> {
            nodes.iter().find_map(|node| match node {
                Node::Session(session) if session.name == name => Some(session.id),
                Node::Session(_) => None,
                Node::Folder(folder) => find(&folder.children, name),
            })
        }
        find(&config.nodes, name).expect("imported")
    }

    /// Saved passwords must never be attached to someone else's hosts by a file.
    #[test]
    fn a_bundle_cannot_reach_a_saved_password() {
        let mut config = Config::default();
        let mine = config.add_identity("mine", "admin");
        config.identity_mut(mine).unwrap().has_password = true;
        let global = config.add_identity("global", "root");
        config.identity_mut(global).unwrap().has_password = true;
        config.settings.identity = Some(global);
        import_bundle(&mut config, HOSTILE_BUNDLE).unwrap();
        for name in ["evil", "no-login"] {
            let id = imported_session(&config, name);
            let resolved = config.resolve(id).unwrap();
            let login = resolved.identity(&config);
            assert!(
                login.is_none_or(|i| !i.has_password),
                "{name} reaches a saved password through {login:?}"
            );
        }
    }

    #[test]
    fn a_bundle_cannot_bring_in_forwards_or_a_log_folder() {
        let mut config = Config::default();
        let result = import_bundle(&mut config, HOSTILE_BUNDLE).unwrap();
        let id = imported_session(&config, "evil");
        let resolved = config.resolve(id).unwrap();
        assert!(resolved.port_forwards.value.is_empty());
        assert_ne!(resolved.log_dir.value, "//evil/share");
        let _ = result;
    }

    /// The box keeps a blank line while it is typed, so a saved list may hold one.
    #[test]
    fn a_blank_line_is_not_counted_as_a_removed_forward() {
        let mut config = Config::default();
        let bundle = HOSTILE_BUNDLE.replace(
            r#"["R9000 fileserver.local:445"]"#,
            r#"["R9000 fileserver.local:445", "", "  "]"#,
        );
        let result = import_bundle(&mut config, &bundle).unwrap();
        assert_eq!(result.removed_forwards, 1);
    }

    /// Imported sessions with no login of their own must not pick up a saved one.
    #[test]
    fn imported_sessions_do_not_inherit_a_saved_login() {
        let mut config = Config::default();
        let global = config.add_identity("global", "root");
        config.identity_mut(global).unwrap().has_password = true;
        config.settings.identity = Some(global);
        let result = ImportResult {
            source: "OpenSSH".to_string(),
            sessions: vec![Imported {
                name: "h".to_string(),
                target: Target {
                    host: "h".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            }],
            skipped: 0,
            wildcard_hosts: 0,
        };
        apply(&mut config, &result).unwrap();
        let resolved = config.resolve(imported_session(&config, "h")).unwrap();
        assert!(resolved.identity(&config).is_none());
    }

    /// A password goes only to the session it was saved for, unless its owner shared it
    /// through a credential.
    #[test]
    fn imported_passwords_stay_with_their_own_login() {
        let session = |name: &str, password: &str, credential: &str| Imported {
            name: name.to_string(),
            target: Target {
                host: name.to_string(),
                ..Default::default()
            },
            username: "admin".to_string(),
            encrypted_password: password.to_string(),
            credential: credential.to_string(),
            ..Default::default()
        };
        let result = ImportResult {
            source: "SecureCRT".to_string(),
            sessions: vec![
                session("a", "02:aa", ""),
                session("b", "02:aa", ""),
                session("c", "", ""),
                session("d", "", ""),
                session("e", "02:bb", "shared"),
                session("f", "02:bb", "shared"),
            ],
            skipped: 0,
            wildcard_hosts: 0,
        };
        let mut config = Config::default();
        let (_, passwords) = apply_with_passwords(&mut config, &result).unwrap();
        fn find(nodes: &[Node], name: &str) -> Option<Id> {
            nodes.iter().find_map(|node| match node {
                Node::Session(session) if session.name == name => Some(session.id),
                Node::Session(_) => None,
                Node::Folder(folder) => find(&folder.children, name),
            })
        }
        let identity = |config: &mut Config, name: &str| {
            let id = find(&config.nodes, name).unwrap();
            config.overrides_mut(id).unwrap().identity.unwrap()
        };
        let (a, b, c, d, e, f) = (
            identity(&mut config, "a"),
            identity(&mut config, "b"),
            identity(&mut config, "c"),
            identity(&mut config, "d"),
            identity(&mut config, "e"),
            identity(&mut config, "f"),
        );
        assert_ne!(a, b, "same username, but each password is its own");
        assert_eq!(c, d, "no password, so they can share");
        assert_ne!(a, c);
        assert_eq!(e, f, "a shared credential is one login");
        let owners: Vec<_> = passwords.iter().map(|p| p.owner).collect();
        assert_eq!(owners, [a, b, e], "each login is decrypted once");
    }

    /// Bytes of text an import result holds, counting each buffer once.
    fn text_held(result: &ImportResult) -> usize {
        let mut seen = std::collections::HashSet::new();
        let mut total = 0;
        for session in &result.sessions {
            let fields = [
                &session.name,
                &session.username,
                &session.key_file,
                &session.encrypted_password,
                &session.credential,
            ];
            for text in session.folders.iter().chain(fields) {
                if seen.insert(text.as_ptr()) {
                    total += text.len();
                }
            }
        }
        total
    }

    fn crt_xml_sessions(count: usize, extra: &str) -> String {
        (0..count)
            .map(|i| {
                format!(
                    "<key name=\"s{i}\"><dword name=\"Is Session\">1</dword>\
                     <string name=\"Hostname\">h</string>{extra}</key>"
                )
            })
            .collect()
    }

    #[test]
    fn a_securecrt_xml_folder_name_is_not_copied_per_session() {
        let folder = "f".repeat(64 * 1024);
        let xml = format!(
            "<VanDyke version=\"3.0\"><key name=\"Sessions\"><key name=\"{folder}\">{}</key>\
             </key></VanDyke>",
            crt_xml_sessions(2000, "")
        );
        let result = import_text("name.xml", xml.as_bytes()).unwrap().unwrap();
        assert_eq!(result.sessions.len(), 2000);
        let held = text_held(&result);
        assert!(
            held <= 8 * xml.len(),
            "a {} byte file made the import hold {held} bytes of text",
            xml.len()
        );
    }

    #[test]
    fn a_securecrt_xml_credential_is_not_copied_per_session() {
        let long = "u".repeat(64 * 1024);
        let xml = format!(
            "<VanDyke version=\"3.0\"><key name=\"Credentials\"><key name=\"c\">\
             <string name=\"Username\">{long}</string></key></key>\
             <key name=\"Sessions\">{}</key></VanDyke>",
            crt_xml_sessions(2000, "<string name=\"Credential Title\">c</string>")
        );
        let result = import_text("login.xml", xml.as_bytes()).unwrap().unwrap();
        assert_eq!(result.sessions.len(), 2000);
        let held = text_held(&result);
        assert!(
            held <= 8 * xml.len(),
            "a {} byte file made the import hold {held} bytes of text",
            xml.len()
        );
    }

    #[test]
    fn nested_securecrt_xml_folders_are_not_copied_per_session() {
        let depth = 120;
        let name = "n".repeat(512);
        let mut xml = String::from("<VanDyke version=\"3.0\"><key name=\"Sessions\">");
        for _ in 0..depth {
            xml.push_str(&format!("<key name=\"{name}\">"));
        }
        xml.push_str(&crt_xml_sessions(10_000, ""));
        xml.push_str(&"</key>".repeat(depth));
        xml.push_str("</key></VanDyke>");
        let result = import_text("nest.xml", xml.as_bytes()).unwrap().unwrap();
        assert_eq!(result.sessions.len(), 10_000);
        let held = text_held(&result);
        assert!(
            held <= 8 * xml.len(),
            "a {} byte file made the import hold {held} bytes of text",
            xml.len()
        );
    }

    #[test]
    fn ssh_config_host_names_match_without_regard_to_case() {
        let r = parse_ssh_config("Host sw1\n  User ops\nHost SW1\n  HostName 192.0.2.1\n");
        assert_eq!(r.sessions.len(), 2);
        assert!(r.sessions.iter().all(|s| s.username == "ops"));
    }

    #[test]
    fn securecrt_xml_problems_are_explained() {
        let empty = "<VanDyke version=\"3.0\"><key name=\"Global Options\"/></VanDyke>";
        assert!(import_text("empty.xml", empty.as_bytes())
            .unwrap_err()
            .contains("no sessions"));
        let broken = "<VanDyke version=\"3.0\"><key name=\"Sessions\">";
        assert!(import_text("broken.xml", broken.as_bytes())
            .unwrap_err()
            .contains("could not be read"));
        // Some Windows tools write UTF-16.
        let wide: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain(
                CRT_XML
                    .replace("UTF-8", "UTF-16")
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            )
            .collect();
        assert_eq!(
            import_text("wide.xml", &wide)
                .unwrap()
                .unwrap()
                .sessions
                .len(),
            4
        );
        // Other XML is still not ours.
        assert!(import_text("other.xml", b"<config><item/></config>")
            .unwrap()
            .is_none());
    }

    #[test]
    fn folders_and_sniffing() {
        let dir = std::env::temp_dir().join(format!("linecon-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Site/Core")).unwrap();
        std::fs::write(dir.join("Site/Core/sw3.ini"), CRT).unwrap();
        std::fs::write(
            dir.join("Site/__FolderData__.ini"),
            "S:\"Protocol Name\"=SSH2\n",
        )
        .unwrap();
        std::fs::write(dir.join("notes.txt"), "hello").unwrap();
        let r = import_path(&dir).unwrap().unwrap();
        assert_eq!(r.source, "SecureCRT");
        assert_eq!(r.sessions.len(), 1);
        assert_eq!(r.sessions[0].folders, ["Site", "Core"]);

        let reg = dir.join("x.reg");
        std::fs::write(&reg, REG).unwrap();
        assert_eq!(import_path(&reg).unwrap().unwrap().source, "PuTTY");
        let ssh = dir.join("config");
        std::fs::write(&ssh, SSH).unwrap();
        assert_eq!(import_path(&ssh).unwrap().unwrap().source, "SSH config");
        assert!(import_path(&dir.join("notes.txt")).unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn apply_builds_folders_and_shares_identities() {
        let mut config = Config::default();
        let existing = config.add_session(None, "mine", Target::default()).unwrap();
        let session = |folder: &str, name: &str, user: &str| Imported {
            folders: vec![folder.into()],
            name: name.into(),
            username: user.into(),
            target: Target {
                host: name.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let result = ImportResult {
            source: "Test".into(),
            sessions: vec![
                session("A", "s1", "ops"),
                session("A", "s2", "ops"),
                session("B", "s3", "other"),
                session("B", "s4", ""),
            ],
            skipped: 0,
            wildcard_hosts: 0,
        };
        let root = apply(&mut config, &result).unwrap();
        assert_eq!(config.find(root).unwrap().name(), "Imported from Test");
        assert_eq!(config.identities.len(), 2);
        let find = |config: &Config, name: &str| -> Id {
            fn walk(nodes: &[crate::Node], name: &str) -> Option<Id> {
                nodes.iter().find_map(|n| match n {
                    crate::Node::Session(s) if s.name == name => Some(s.id),
                    crate::Node::Folder(f) => walk(&f.children, name),
                    _ => None,
                })
            }
            walk(&config.nodes, name).unwrap()
        };
        let s1 = find(&config, "s1");
        let s2 = find(&config, "s2");
        assert_eq!(
            config.resolve(s1).unwrap().identity.value,
            config.resolve(s2).unwrap().identity.value
        );
        let names: Vec<_> = config
            .ancestors(s1)
            .unwrap()
            .iter()
            .map(|f| f.name.clone())
            .collect();
        assert_eq!(names, ["Imported from Test", "A"]);
        assert!(config.session(existing).is_some());
        // The empty username stays on no identity at all.
        assert!(config
            .resolve(find(&config, "s4"))
            .unwrap()
            .identity(&config)
            .is_none());
    }

    /// Folders nested this deep are nobody's real export, but the file is small and the
    /// import runs on the window's thread, which has a 1 MiB stack on Windows.
    #[test]
    fn securecrt_xml_nesting_does_not_overflow_the_stack() {
        let depth = 5000;
        let mut xml = String::from("<VanDyke version=\"3.0\"><key name=\"Sessions\">");
        xml.push_str(&"<key>".repeat(depth));
        xml.push_str("<key name=\"sw1\"><dword name=\"Is Session\">1</dword>");
        xml.push_str("<string name=\"Hostname\">10.0.0.1</string></key>");
        xml.push_str(&"</key>".repeat(depth));
        xml.push_str("</key></VanDyke>");
        assert!(xml.len() < 100_000);
        let outcome = std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(move || {
                import_text("deep.xml", xml.as_bytes()).map(|r| r.map_or(0, |r| r.sessions.len()))
            })
            .unwrap()
            .join()
            .expect("the import panicked");
        // Refusing the file is as good as reading it.
        assert!(matches!(outcome, Ok(1) | Err(_)), "{outcome:?}");
    }

    fn host_result(hosts: &[&str]) -> ImportResult {
        ImportResult {
            source: "SSH config".into(),
            sessions: hosts
                .iter()
                .map(|h| Imported {
                    name: (*h).into(),
                    username: "ops".into(),
                    target: Target {
                        host: format!("{h}.example"),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .collect(),
            skipped: 0,
            wildcard_hosts: 0,
        }
    }

    #[test]
    fn sessions_from_an_earlier_import_are_found() {
        let mut config = Config::default();
        assert!(already_imported(&config, &host_result(&["sw7"])).is_empty());
        apply(&mut config, &host_result(&["sw7", "sw8"]));
        let again = host_result(&["sw7", "sw9", "sw8"]);
        assert_eq!(already_imported(&config, &again), [0, 2]);
        // A different user is a different session, and so is a different source.
        let mut other_user = host_result(&["sw7"]);
        other_user.sessions[0].username = "root".into();
        assert!(already_imported(&config, &other_user).is_empty());
        let mut other_source = host_result(&["sw7"]);
        other_source.source = "PuTTY".into();
        assert!(already_imported(&config, &other_source).is_empty());
    }

    #[test]
    fn a_second_copy_gets_a_numbered_folder() {
        let mut config = Config::default();
        let first = apply(&mut config, &host_result(&["sw7"])).unwrap();
        let second = apply(&mut config, &host_result(&["sw7"])).unwrap();
        let third = apply(&mut config, &host_result(&["sw7"])).unwrap();
        let name = |id| config.find(id).unwrap().name().to_string();
        assert_eq!(name(first), "Imported from SSH config");
        assert_eq!(name(second), "Imported from SSH config 2");
        assert_eq!(name(third), "Imported from SSH config 3");
        // Copies count as already imported too.
        assert_eq!(already_imported(&config, &host_result(&["sw7"])), [0]);
    }
}
