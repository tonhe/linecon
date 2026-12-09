use serde::{Deserialize, Serialize};

pub type Id = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Ssh,
    Telnet,
    /// Telnet inside TLS. Saved as `telnets`; an older version refuses the file.
    Telnets,
    Serial,
    Raw,
}

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Ssh => 22,
            Protocol::Telnet => 23,
            Protocol::Telnets => 992,
            Protocol::Serial | Protocol::Raw => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Parity {
    #[default]
    None,
    Odd,
    Even,
    Mark,
    Space,
}

/// When a session log moves on to a new file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LogRotate {
    #[default]
    Never,
    Daily,
    Hourly,
}

/// What a right-click in the terminal does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RightClick {
    /// Paste, as PuTTY does.
    #[default]
    Paste,
    /// Open a menu with Copy and Paste.
    Menu,
}

/// What the Backspace key sends. Ctrl+Backspace sends the other one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BackspaceKey {
    /// Delete, `^?` (0x7f). What most Unix and Linux hosts expect.
    #[default]
    Delete,
    /// Backspace, `^H` (0x08). What some switches and older systems expect.
    CtrlH,
}

/// The character set a device speaks. Everything inside linecon is UTF-8; the others are
/// converted at the edge, so old gear that prints one byte per character reads right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Encoding {
    /// What nearly everything speaks today. Bytes pass through untouched.
    #[default]
    #[serde(rename = "utf-8")]
    Utf8,
    /// ISO-8859-1, Western European.
    #[serde(rename = "iso-8859-1")]
    Latin1,
    /// ISO-8859-15, Latin-1 with the euro sign and a few French and Finnish letters.
    #[serde(rename = "iso-8859-15")]
    Latin9,
    /// Windows-1252, the Windows flavour of Western European.
    #[serde(rename = "windows-1252")]
    Windows1252,
}

/// Windows-1252 bytes 0x80..=0x9F. The five holes map to the control character itself.
const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{8D}', '\u{017D}', '\u{8F}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{9D}', '\u{017E}', '\u{0178}',
];

/// ISO-8859-15 differs from Latin-1 in eight places.
const LATIN9_DIFF: [(u8, char); 8] = [
    (0xA4, '\u{20AC}'),
    (0xA6, '\u{0160}'),
    (0xA8, '\u{0161}'),
    (0xB4, '\u{017D}'),
    (0xB8, '\u{017E}'),
    (0xBC, '\u{0152}'),
    (0xBD, '\u{0153}'),
    (0xBE, '\u{0178}'),
];

impl Encoding {
    pub const ALL: [Encoding; 4] = [
        Encoding::Utf8,
        Encoding::Latin1,
        Encoding::Latin9,
        Encoding::Windows1252,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Latin1 => "ISO-8859-1",
            Encoding::Latin9 => "ISO-8859-15",
            Encoding::Windows1252 => "Windows-1252",
        }
    }

    fn char_for(self, byte: u8) -> char {
        if byte < 0x80 {
            return char::from(byte);
        }
        match self {
            Encoding::Utf8 | Encoding::Latin1 => char::from(byte),
            Encoding::Latin9 => LATIN9_DIFF
                .iter()
                .find(|(b, _)| *b == byte)
                .map_or(char::from(byte), |(_, c)| *c),
            Encoding::Windows1252 if byte < 0xA0 => CP1252_HIGH[usize::from(byte - 0x80)],
            Encoding::Windows1252 => char::from(byte),
        }
    }

    fn byte_for(self, c: char) -> Option<u8> {
        if c.is_ascii() {
            return Some(c as u8);
        }
        (0x80..=0xFFu8).find(|b| self.char_for(*b) == c)
    }

    /// What the device sent, as UTF-8. UTF-8 passes through untouched.
    pub fn decode(self, bytes: &[u8]) -> Vec<u8> {
        if self == Encoding::Utf8 || bytes.is_ascii() {
            return bytes.to_vec();
        }
        let mut out = String::with_capacity(bytes.len() + bytes.len() / 2);
        out.extend(bytes.iter().map(|b| self.char_for(*b)));
        out.into_bytes()
    }

    /// What to send the device, from UTF-8. A character the set lacks goes as `?`. Bytes that
    /// are not valid UTF-8 are not text, so they go as they are.
    pub fn encode(self, bytes: &[u8]) -> Vec<u8> {
        if self == Encoding::Utf8 || bytes.is_ascii() {
            return bytes.to_vec();
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return bytes.to_vec();
        };
        text.chars()
            .map(|c| self.byte_for(c).unwrap_or(b'?'))
            .collect()
    }
}

#[cfg(test)]
mod encoding_tests {
    use super::Encoding;

    #[test]
    fn utf8_and_ascii_pass_through_untouched() {
        let bytes = "caf\u{e9} \u{20ac}".as_bytes();
        assert_eq!(Encoding::Utf8.decode(bytes), bytes);
        assert_eq!(Encoding::Utf8.encode(bytes), bytes);
        assert_eq!(Encoding::Latin1.decode(b"show run\r\n"), b"show run\r\n");
    }

    #[test]
    fn single_byte_sets_decode_to_utf8() {
        assert_eq!(Encoding::Latin1.decode(&[0x63, 0xE9]), "c\u{e9}".as_bytes());
        assert_eq!(Encoding::Latin9.decode(&[0xA4]), "\u{20ac}".as_bytes());
        assert_eq!(Encoding::Latin1.decode(&[0xA4]), "\u{a4}".as_bytes());
        assert_eq!(
            Encoding::Windows1252.decode(&[0x80, 0x93]),
            "\u{20ac}\u{201c}".as_bytes()
        );
        assert_eq!(Encoding::Windows1252.decode(&[0xE9]), "\u{e9}".as_bytes());
    }

    #[test]
    fn typing_encodes_back_and_unmappable_characters_become_a_question_mark() {
        assert_eq!(
            Encoding::Latin1.encode("caf\u{e9}".as_bytes()),
            [0x63, 0x61, 0x66, 0xE9]
        );
        assert_eq!(Encoding::Latin9.encode("\u{20ac}".as_bytes()), [0xA4]);
        assert_eq!(Encoding::Latin1.encode("\u{20ac}".as_bytes()), [b'?']);
        assert_eq!(Encoding::Windows1252.encode("\u{201c}".as_bytes()), [0x93]);
        assert_eq!(Encoding::Latin1.encode(&[0xFF, 0xFE]), [0xFF, 0xFE]);
    }

    #[test]
    fn every_byte_round_trips() {
        for e in [Encoding::Latin1, Encoding::Latin9, Encoding::Windows1252] {
            for b in 0u8..=255 {
                // Latin-1 slots the other sets move are covered by their own tests.
                let text = e.decode(&[b]);
                assert_eq!(e.encode(&text), [b], "{e:?} byte {b:#x}");
            }
        }
    }

    #[test]
    fn it_saves_under_the_names_people_know() {
        let o = super::Overrides {
            encoding: Some(Encoding::Latin9),
            ..Default::default()
        };
        let text = toml::to_string(&o).unwrap();
        assert!(text.contains("encoding = \"iso-8859-15\""), "{text}");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FlowControl {
    #[default]
    None,
    XonXoff,
    RtsCts,
    DsrDtr,
}

/// Where a session connects to. This belongs to the session and is not inherited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Target {
    pub protocol: Protocol,
    #[serde(default)]
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Serial device, such as `/dev/ttyUSB0` or `COM3`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub line: String,
}

/// How a highlighted word is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum KeywordGroup {
    /// Up, connected, established.
    Good,
    /// Administratively down, standby, blocking.
    Warn,
    /// Down, failed, err-disabled.
    #[default]
    Bad,
}

/// A word or phrase the user added to the highlighting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CustomKeyword {
    pub word: String,
    pub group: KeywordGroup,
}

/// What the highlighting colours, beyond or instead of its built-in list. The default is the
/// built-in list with addresses on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Keywords {
    /// Built-in words switched off, in lower case.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off: Vec<String>,
    /// Words and phrases added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<CustomKeyword>,
    /// Leave IP addresses alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_ip: bool,
    /// Leave MAC addresses alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_mac: bool,
}

/// Inheritable settings. `None` means "inherit".
///
/// Add new fields through the `inheritable!` list in `resolve.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Overrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scrollback_lines: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_on_select: Option<bool>,
    /// What a right-click in the terminal does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_click: Option<RightClick>,
    /// Which byte the Backspace key sends.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backspace_key: Option<BackspaceKey>,
    /// The character set the device speaks. Absent means UTF-8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<Encoding>,
    /// Colors link states and addresses in what a device prints.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight_keywords: Option<bool>,
    /// Marks a tab, and asks for attention, when one of the added highlight words shows up in
    /// a session that is out of sight.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notify_words: Option<bool>,
    /// Also shows a system notification for a watched word in a session that is out of sight.
    /// Needs `notify_words`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notify_system: Option<bool>,
    /// Milliseconds to wait between the lines of a pasted block. 0 sends it all at once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paste_delay_ms: Option<u32>,
    /// Shows the device's output without colour: the theme's own text and background.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plain_colours: Option<bool>,
    /// Which words and addresses the highlighting colours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight_words: Option<Keywords>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jump_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_forwards: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logging: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_dir: Option<String>,
    /// The log's file name, with fields such as `%S` for the session and `%Y` for the year.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_name: Option<String>,
    /// Add to a log of the same name rather than replacing it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_append: Option<bool>,
    /// Keep escape sequences and control characters, rather than the text as shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_raw: Option<bool>,
    /// Written at the start of each line, with the same fields as the name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_line_prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_on_connect: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_on_disconnect: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_rotate: Option<LogRotate>,
    /// Start a new file past this many megabytes. 0 is no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_max_mb: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_algorithms: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cipher_order: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kex_order: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_key_order: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keepalive_secs: Option<u32>,
    /// Telnet: answer the device's user name and password prompts from the saved login.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telnet_auto_login: Option<bool>,
    /// Text the user name prompt ends with, any one of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telnet_user_prompts: Option<Vec<String>>,
    /// Text the password prompt ends with, any one of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telnet_password_prompts: Option<Vec<String>>,
    /// Seconds to wait for each prompt before leaving the sign-in to the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telnet_login_timeout_secs: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_reconnect: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_baud: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_data_bits: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_stop_half_bits: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_parity: Option<Parity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_flow: Option<FlowControl>,
}

/// A saved command, offered for sessions under the folder that holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Snippet {
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Folder {
    pub id: Id,
    pub name: String,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub settings: Overrides,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snippets: Vec<Snippet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SessionEntry {
    pub id: Id,
    pub name: String,
    pub target: Target,
    #[serde(default)]
    pub settings: Overrides,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Node {
    Folder(Folder),
    Session(SessionEntry),
}

impl Node {
    pub fn id(&self) -> Id {
        match self {
            Node::Folder(f) => f.id,
            Node::Session(s) => s.id,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Node::Folder(f) => &f.name,
            Node::Session(s) => &s.name,
        }
    }
}

/// A reusable login. The saved password, if any, is in the secret store under
/// [`Identity::secret_key`], never in this struct or the config file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Identity {
    pub id: Id,
    pub name: String,
    pub username: String,
    /// Path to a private key file.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key_file: String,
    /// Offer keys from a running agent (ssh-agent, Pageant, 1Password).
    pub use_agent: bool,
    /// True if a password has been saved for this identity.
    pub has_password: bool,
    /// True if the passphrase for `key_file` has been saved, under
    /// [`Identity::key_passphrase_secret_key`]. Left out of the file when
    /// false, so configs without a saved passphrase stay byte for byte the same.
    #[serde(skip_serializing_if = "is_false")]
    pub has_key_passphrase: bool,
}

/// Replaces a leading `~/` with `home`. Anything else, or no known home, is left as typed.
pub fn expand_home(path: &str, home: Option<&std::path::Path>) -> String {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => home.join(rest).display().to_string(),
        _ => path.to_string(),
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Identity {
    /// True for a login nothing has been entered into: still named "New login" (or unnamed),
    /// with no username, key file, agent use or saved secret.
    pub fn is_blank(&self) -> bool {
        (self.name.is_empty() || self.name == "New login")
            && self.username.is_empty()
            && self.key_file.is_empty()
            && !self.use_agent
            && !self.has_password
            && !self.has_key_passphrase
    }

    /// The key file path as the engine and the file system need it: PuTTY takes a path
    /// literally, unlike a shell, so a leading `~/` becomes the home folder.
    pub fn key_path(&self) -> String {
        expand_home(
            &self.key_file,
            directories::BaseDirs::new().as_ref().map(|d| d.home_dir()),
        )
    }

    pub fn secret_key(&self) -> String {
        format!("identity-{}", self.id)
    }

    /// Where the saved key passphrase lives in the secret store.
    pub fn key_passphrase_secret_key(&self) -> String {
        format!("identity-{}-key", self.id)
    }

    /// A saved passphrase only counts while there is a key file to open.
    pub fn uses_saved_key_passphrase(&self) -> bool {
        self.has_key_passphrase && !self.key_file.is_empty()
    }
}

/// Light or dark window chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    /// Follow the terminal theme.
    #[default]
    Auto,
    Light,
    Dark,
}

/// What the terminal bell does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Bell {
    /// Nothing at all.
    Off,
    /// Flash the pane, and mark its tab and ask for attention when it is out of sight.
    #[default]
    Visual,
}

impl Bell {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Everything saved in the config file. Secrets are stored elsewhere by id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub appearance: Appearance,
    /// Whether the agent server runs. Per-pane access is never saved.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mcp_enabled: bool,
    /// Whether to look for updates at startup. `None` until the user has been asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_checks: Option<bool>,
    /// A version the user chose to skip. Startup checks stay quiet about it; a check the
    /// user asks for still offers it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_update: Option<String>,
    /// Browse sessions in the session manager, with no sidebar at all.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub use_session_manager: bool,
    /// Close a tab, pane or the whole window without asking, even with sessions connected.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub skip_close_confirm: bool,
    /// Remember the key of a host seen for the first time without asking. A key that differs
    /// from a remembered one always asks.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub trust_new_host_keys: bool,
    /// What a device's bell does.
    #[serde(skip_serializing_if = "Bell::is_default")]
    pub bell: Bell,
    /// Play the system alert sound on a bell as well. Only written once turned on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bell_sound: bool,
    /// A plain F10 in the terminal goes to the device instead of opening the menu bar. Only
    /// written once turned on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub f10_to_device: bool,
    /// The terminal's font family, when it is not the built-in one. Only written once chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_font: Option<String>,
    /// Settings applied at the root, beneath every folder.
    pub settings: Overrides,
    pub next_id: Id,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub identities: Vec<Identity>,
    /// Snippets offered everywhere.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub snippets: Vec<Snippet>,
    pub nodes: Vec<Node>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            appearance: Appearance::Auto,
            mcp_enabled: false,
            update_checks: None,
            skipped_update: None,
            use_session_manager: false,
            skip_close_confirm: false,
            trust_new_host_keys: false,
            bell: Bell::Visual,
            bell_sound: false,
            f10_to_device: false,
            terminal_font: None,
            settings: Overrides::default(),
            next_id: 1,
            identities: Vec::new(),
            snippets: Vec::new(),
            nodes: Vec::new(),
        }
    }
}

impl Config {
    pub(crate) fn fresh_id(&mut self) -> Id {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn children_mut(&mut self, parent: Option<Id>) -> Option<&mut Vec<Node>> {
        match parent {
            None => Some(&mut self.nodes),
            Some(id) => match find_mut(&mut self.nodes, id)? {
                Node::Folder(folder) => Some(&mut folder.children),
                Node::Session(_) => None,
            },
        }
    }

    /// Adds a folder, returning its id, or `None` if the parent is not a folder.
    pub fn add_folder(&mut self, parent: Option<Id>, name: &str) -> Option<Id> {
        self.children_mut(parent)?;
        let id = self.fresh_id();
        let folder = Folder {
            id,
            name: name.to_string(),
            ..Default::default()
        };
        self.children_mut(parent)?.push(Node::Folder(folder));
        Some(id)
    }

    /// `base` if no row in `parent` has that name, otherwise `base 2`, `base 3` and so on.
    pub fn free_name(&self, parent: Option<Id>, base: &str) -> String {
        let siblings: &[Node] = match parent {
            None => &self.nodes,
            Some(id) => match self.find(id) {
                Some(Node::Folder(f)) => &f.children,
                _ => &[],
            },
        };
        let taken = |name: &str| siblings.iter().any(|n| n.name() == name);
        let mut name = base.to_string();
        let mut n = 2;
        while taken(&name) {
            name = format!("{base} {n}");
            n += 1;
        }
        name
    }

    /// Whether a row other than `id`, in the same folder, already has this name.
    /// Sessions and folders share one list, so both count.
    pub fn name_taken_beside(&self, id: Id, name: &str) -> bool {
        let Some(parent) = self.parent_of(id) else {
            return false;
        };
        let siblings: &[Node] = match parent {
            None => &self.nodes,
            Some(p) => match self.find(p) {
                Some(Node::Folder(f)) => &f.children,
                _ => &[],
            },
        };
        siblings.iter().any(|n| n.id() != id && n.name() == name)
    }

    /// Adds a session, returning its id, or `None` if the parent is not a folder.
    pub fn add_session(&mut self, parent: Option<Id>, name: &str, target: Target) -> Option<Id> {
        self.children_mut(parent)?;
        let id = self.fresh_id();
        let session = SessionEntry {
            id,
            name: name.to_string(),
            target,
            settings: Overrides::default(),
        };
        self.children_mut(parent)?.push(Node::Session(session));
        Some(id)
    }

    /// Snippets for a node, or for the root with `None`: global ones first, then
    /// each enclosing folder's, then its own if it is a folder.
    pub fn snippets_for(&self, id: Option<Id>) -> Vec<&Snippet> {
        let mut out: Vec<&Snippet> = self.snippets.iter().collect();
        if let Some(id) = id {
            for folder in self.ancestors(id).unwrap_or_default() {
                out.extend(&folder.snippets);
            }
            if let Some(Node::Folder(folder)) = self.find(id) {
                out.extend(&folder.snippets);
            }
        }
        out
    }

    /// Adds an identity, returning its id.
    pub fn add_identity(&mut self, name: &str, username: &str) -> Id {
        let id = self.fresh_id();
        self.identities.push(Identity {
            id,
            name: name.to_string(),
            username: username.to_string(),
            ..Default::default()
        });
        id
    }

    pub fn identity(&self, id: Id) -> Option<&Identity> {
        self.identities.iter().find(|i| i.id == id)
    }

    pub fn identity_mut(&mut self, id: Id) -> Option<&mut Identity> {
        self.identities.iter_mut().find(|i| i.id == id)
    }

    /// How many folders and sessions name this login directly, plus the root.
    pub fn login_users(&self, id: Id) -> usize {
        fn count(nodes: &[Node], id: Id) -> usize {
            nodes
                .iter()
                .map(|n| match n {
                    Node::Folder(f) => {
                        usize::from(f.settings.identity == Some(id)) + count(&f.children, id)
                    }
                    Node::Session(s) => usize::from(s.settings.identity == Some(id)),
                })
                .sum()
        }
        usize::from(self.settings.identity == Some(id)) + count(&self.nodes, id)
    }

    /// How many sessions and folders name this login directly.
    pub fn login_use(&self, id: Id) -> (usize, usize) {
        fn count(nodes: &[Node], id: Id, acc: &mut (usize, usize)) {
            for n in nodes {
                match n {
                    Node::Folder(f) => {
                        acc.1 += usize::from(f.settings.identity == Some(id));
                        count(&f.children, id, acc);
                    }
                    Node::Session(s) => acc.0 += usize::from(s.settings.identity == Some(id)),
                }
            }
        }
        let mut acc = (0, 0);
        count(&self.nodes, id, &mut acc);
        acc
    }

    /// Removes an identity and every reference to it, so nothing silently
    /// inherits a login that no longer exists.
    pub fn remove_identity(&mut self, id: Id) -> Option<Identity> {
        let pos = self.identities.iter().position(|i| i.id == id)?;
        fn clear(nodes: &mut [Node], id: Id) {
            for node in nodes {
                match node {
                    Node::Folder(f) => {
                        if f.settings.identity == Some(id) {
                            f.settings.identity = None;
                        }
                        clear(&mut f.children, id);
                    }
                    Node::Session(s) => {
                        if s.settings.identity == Some(id) {
                            s.settings.identity = None;
                        }
                    }
                }
            }
        }
        if self.settings.identity == Some(id) {
            self.settings.identity = None;
        }
        clear(&mut self.nodes, id);
        Some(self.identities.remove(pos))
    }

    pub fn find(&self, id: Id) -> Option<&Node> {
        find(&self.nodes, id)
    }

    pub fn find_mut(&mut self, id: Id) -> Option<&mut Node> {
        find_mut(&mut self.nodes, id)
    }

    pub fn session(&self, id: Id) -> Option<&SessionEntry> {
        match self.find(id)? {
            Node::Session(s) => Some(s),
            Node::Folder(_) => None,
        }
    }

    /// The settings on a node, for editing.
    pub fn overrides_mut(&mut self, id: Id) -> Option<&mut Overrides> {
        match self.find_mut(id)? {
            Node::Folder(f) => Some(&mut f.settings),
            Node::Session(s) => Some(&mut s.settings),
        }
    }

    /// Removes a node and everything beneath it.
    pub fn remove(&mut self, id: Id) -> Option<Node> {
        remove(&mut self.nodes, id)
    }

    /// Moves a node under a new parent at `index`. Refuses to move a folder
    /// into itself, and leaves the tree unchanged on failure.
    pub fn move_node(&mut self, id: Id, new_parent: Option<Id>, index: usize) -> bool {
        if let Some(parent) = new_parent {
            match self.find(parent) {
                Some(Node::Folder(_)) => {}
                _ => return false,
            }
            if parent == id {
                return false;
            }
            if let Some(node) = self.find(id) {
                if find_in_subtree(node, parent) {
                    return false;
                }
            }
        }
        let Some(node) = self.remove(id) else {
            return false;
        };
        let Some(children) = self.children_mut(new_parent) else {
            return false;
        };
        let index = index.min(children.len());
        children.insert(index, node);
        true
    }

    /// Where a node stands among the rows beside it.
    pub fn index_in_parent(&self, id: Id) -> Option<usize> {
        let siblings = match self.parent_of(id)? {
            None => &self.nodes,
            Some(parent) => match self.find(parent)? {
                Node::Folder(folder) => &folder.children,
                Node::Session(_) => return None,
            },
        };
        siblings.iter().position(|n| n.id() == id)
    }

    /// Puts the rows of one folder (or the top level) in name order, ignoring case. Rows
    /// with the same name keep the order they had. Returns false if nothing moved.
    pub fn sort_by_name(&mut self, parent: Option<Id>) -> bool {
        let Some(children) = self.children_mut(parent) else {
            return false;
        };
        let before: Vec<Id> = children.iter().map(Node::id).collect();
        children.sort_by_key(|n| n.name().to_lowercase());
        children.iter().map(Node::id).ne(before)
    }

    /// The folder holding a node, `Some(None)` at the top level, `None` if it is absent.
    pub fn parent_of(&self, id: Id) -> Option<Option<Id>> {
        Some(self.ancestors(id)?.last().map(|f| f.id))
    }

    /// Copies a node, and everything beneath a folder, into `parent` with new ids.
    /// The copy goes just after the original when they share a folder, and takes a
    /// name no row beside it has. Returns the copy's id.
    pub fn copy_node(&mut self, id: Id, parent: Option<Id>) -> Option<Id> {
        fn renumber(config: &mut Config, node: &mut Node) {
            match node {
                Node::Session(s) => s.id = config.fresh_id(),
                Node::Folder(f) => {
                    f.id = config.fresh_id();
                    for child in &mut f.children {
                        renumber(config, child);
                    }
                }
            }
        }
        let mut node = self.find(id)?.clone();
        let original_parent = self.parent_of(id)?;
        let siblings = self.children_mut(parent)?;
        let taken = |name: &str| siblings.iter().any(|n| n.name() == name);
        let base = node.name().to_string();
        let mut name = base.clone();
        let mut n = 1;
        while taken(&name) {
            name = if n == 1 {
                format!("{base} (copy)")
            } else {
                format!("{base} (copy {n})")
            };
            n += 1;
        }
        renumber(self, &mut node);
        match &mut node {
            Node::Session(s) => s.name = name,
            Node::Folder(f) => f.name = name,
        }
        let new_id = node.id();
        let children = self.children_mut(parent)?;
        let at = if original_parent == parent {
            children
                .iter()
                .position(|n| n.id() == id)
                .map_or(children.len(), |p| p + 1)
        } else {
            children.len()
        };
        children.insert(at, node);
        Some(new_id)
    }

    /// Folders from the root down to the node's parent. `None` if `id` is absent.
    pub fn ancestors(&self, id: Id) -> Option<Vec<&Folder>> {
        fn walk<'a>(nodes: &'a [Node], id: Id, path: &mut Vec<&'a Folder>) -> bool {
            for node in nodes {
                if node.id() == id {
                    return true;
                }
                if let Node::Folder(folder) = node {
                    path.push(folder);
                    if walk(&folder.children, id, path) {
                        return true;
                    }
                    path.pop();
                }
            }
            false
        }
        let mut path = Vec::new();
        walk(&self.nodes, id, &mut path).then_some(path)
    }
}

fn find_in_subtree(node: &Node, id: Id) -> bool {
    match node {
        Node::Session(s) => s.id == id,
        Node::Folder(f) => f.id == id || f.children.iter().any(|c| find_in_subtree(c, id)),
    }
}

#[cfg(test)]
thread_local! {
    /// How many nodes this thread's searches by id have looked at, for tests that check
    /// work grows in step with the config rather than faster.
    pub(crate) static NODES_SEARCHED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn count_searched() {
    #[cfg(test)]
    NODES_SEARCHED.with(|n| n.set(n.get() + 1));
}

fn find(nodes: &[Node], id: Id) -> Option<&Node> {
    for node in nodes {
        count_searched();
        if node.id() == id {
            return Some(node);
        }
        if let Node::Folder(folder) = node {
            if let Some(found) = find(&folder.children, id) {
                return Some(found);
            }
        }
    }
    None
}

fn find_mut(nodes: &mut [Node], id: Id) -> Option<&mut Node> {
    for node in nodes {
        count_searched();
        if node.id() == id {
            return Some(node);
        }
        if let Node::Folder(folder) = node {
            if let Some(found) = find_mut(&mut folder.children, id) {
                return Some(found);
            }
        }
    }
    None
}

fn remove(nodes: &mut Vec<Node>, id: Id) -> Option<Node> {
    if let Some(pos) = nodes.iter().position(|n| n.id() == id) {
        return Some(nodes.remove(pos));
    }
    for node in nodes {
        if let Node::Folder(folder) = node {
            if let Some(found) = remove(&mut folder.children, id) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telnets_is_its_own_protocol_with_port_992() {
        assert_eq!(Protocol::Telnets.default_port(), 992);
        assert_eq!(Protocol::Telnet.default_port(), 23);
        let t = Target {
            host: "sw1".into(),
            protocol: Protocol::Telnets,
            ..Default::default()
        };
        let text = toml::to_string(&t).unwrap();
        assert!(text.contains("\"telnets\""), "{text}");
        let back: Target = toml::from_str(&text).unwrap();
        assert_eq!(back.protocol, Protocol::Telnets);
        // An unknown protocol still fails to load.
        assert!(toml::from_str::<Target>(&text.replace("telnets", "telnetx")).is_err());
    }

    fn target() -> Target {
        Target {
            host: "sw1".into(),
            ..Default::default()
        }
    }

    #[test]
    fn rows_sort_by_name_and_can_be_placed() {
        let mut c = Config::default();
        let b = c.add_session(None, "bravo", target()).unwrap();
        let a = c.add_session(None, "Alpha", target()).unwrap();
        let d = c.add_session(None, "charlie", target()).unwrap();
        assert_eq!(c.index_in_parent(d), Some(2));
        assert!(c.sort_by_name(None));
        let order: Vec<Id> = c.nodes.iter().map(Node::id).collect();
        assert_eq!(order, [a, b, d]);
        assert!(!c.sort_by_name(None), "already in order");
        assert!(c.move_node(d, None, 0));
        assert_eq!(c.index_in_parent(d), Some(0));
    }

    /// The system notification for a watched word is off until chosen, and is only written once set.
    #[test]
    fn notify_system_setting_round_trips() {
        let default = crate::encode(&Config::default()).unwrap();
        assert!(!default.contains("notify_system"), "{default}");
        let mut on = Config::default();
        on.settings.notify_system = Some(true);
        let text = crate::encode(&on).unwrap();
        assert!(text.contains("notify_system = true"), "{text}");
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.settings.notify_system, Some(true));
        let old: Config = toml::from_str("next_id = 1").unwrap();
        assert_eq!(old.settings.notify_system, None);
    }

    /// The bell setting is only written once changed, so a file stays the same until then.
    #[test]
    fn bell_setting_round_trips() {
        let default = crate::encode(&Config::default()).unwrap();
        assert!(!default.contains("bell"), "{default}");
        let quiet = Config {
            bell: Bell::Off,
            ..Default::default()
        };
        let text = crate::encode(&quiet).unwrap();
        assert!(text.contains("bell = \"off\""), "{text}");
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.bell, Bell::Off);
        let old: Config = toml::from_str("next_id = 1").unwrap();
        assert_eq!(old.bell, Bell::Visual);
        assert!(!old.bell_sound);
        assert!(!default.contains("bell_sound"), "{default}");
        let loud = Config {
            bell_sound: true,
            ..Default::default()
        };
        let text = crate::encode(&loud).unwrap();
        assert!(text.contains("bell_sound = true"), "{text}");
        let back: Config = toml::from_str(&text).unwrap();
        assert!(back.bell_sound);
    }

    #[test]
    fn f10_to_device_is_written_only_once_turned_on() {
        let default = crate::encode(&Config::default()).unwrap();
        assert!(!default.contains("f10_to_device"), "{default}");
        let old: Config = toml::from_str("next_id = 1").unwrap();
        assert!(!old.f10_to_device);
        let on = Config {
            f10_to_device: true,
            ..Default::default()
        };
        let text = crate::encode(&on).unwrap();
        assert!(text.contains("f10_to_device = true"), "{text}");
        let back: Config = toml::from_str(&text).unwrap();
        assert!(back.f10_to_device);
    }

    #[test]
    fn terminal_font_is_written_only_once_chosen() {
        let default = crate::encode(&Config::default()).unwrap();
        assert!(!default.contains("terminal_font"), "{default}");
        let chosen = Config {
            terminal_font: Some("Fira Mono".into()),
            ..Default::default()
        };
        let text = crate::encode(&chosen).unwrap();
        assert!(text.contains("terminal_font = \"Fira Mono\""), "{text}");
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.terminal_font.as_deref(), Some("Fira Mono"));
        let old: Config = toml::from_str("next_id = 1").unwrap();
        assert_eq!(old.terminal_font, None);
    }

    #[test]
    fn a_skipped_update_is_written_only_once_chosen() {
        let default = crate::encode(&Config::default()).unwrap();
        assert!(!default.contains("skipped_update"), "{default}");
        let chosen = Config {
            skipped_update: Some("0.0.2".into()),
            ..Default::default()
        };
        let text = crate::encode(&chosen).unwrap();
        assert!(text.contains("skipped_update = \"0.0.2\""), "{text}");
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.skipped_update.as_deref(), Some("0.0.2"));
        let old: Config = toml::from_str("next_id = 1").unwrap();
        assert_eq!(old.skipped_update, None);
    }

    #[test]
    fn snippets_follow_the_tree() {
        let mut c = Config::default();
        c.snippets.push(Snippet {
            name: "global".into(),
            text: "g".into(),
        });
        let site = c.add_folder(None, "site").unwrap();
        let other = c.add_folder(None, "other").unwrap();
        let core = c.add_folder(Some(site), "core").unwrap();
        let sw = c.add_session(Some(core), "sw", target()).unwrap();
        let elsewhere = c.add_session(Some(other), "x", target()).unwrap();
        let mut add = |id: Id, name: &str| {
            if let Some(Node::Folder(f)) = c.find_mut(id) {
                f.snippets.push(Snippet {
                    name: name.into(),
                    text: String::new(),
                });
            }
        };
        add(site, "site-wide");
        add(core, "core-only");
        add(other, "other-only");
        let names =
            |id| -> Vec<String> { c.snippets_for(id).iter().map(|s| s.name.clone()).collect() };
        assert_eq!(names(Some(sw)), ["global", "site-wide", "core-only"]);
        assert_eq!(names(Some(elsewhere)), ["global", "other-only"]);
        assert_eq!(names(None), ["global"]);
    }

    #[test]
    fn copying_gives_new_ids_and_a_free_name() {
        let mut c = Config::default();
        let site = c.add_folder(None, "site").unwrap();
        let sw1 = c.add_session(Some(site), "sw1", target()).unwrap();
        let sw2 = c.add_session(Some(site), "sw2", target()).unwrap();
        c.overrides_mut(sw1).unwrap().font_size = Some(15);

        let copy = c.copy_node(sw1, Some(site)).unwrap();
        let again = c.copy_node(sw1, Some(site)).unwrap();
        let names = |c: &Config| -> Vec<String> {
            match c.find(site).unwrap() {
                Node::Folder(f) => f.children.iter().map(|n| n.name().to_string()).collect(),
                Node::Session(_) => unreachable!(),
            }
        };
        assert_eq!(names(&c), ["sw1", "sw1 (copy 2)", "sw1 (copy)", "sw2"]);
        assert_ne!(copy, sw1);
        assert_ne!(again, copy);
        assert_eq!(c.session(copy).unwrap().settings.font_size, Some(15));
        assert_eq!(c.parent_of(copy), Some(Some(site)));

        // Into another folder, the name is free, so it stays.
        let copied_site = c.copy_node(site, None).unwrap();
        let Some(Node::Folder(f)) = c.find(copied_site) else {
            panic!()
        };
        assert_eq!(f.name, "site (copy)");
        assert_eq!(f.children.len(), 4);
        assert!(f
            .children
            .iter()
            .all(|n| ![sw1, sw2, copy, again].contains(&n.id())));
        let other = c.add_folder(None, "other").unwrap();
        let moved = c.copy_node(sw2, Some(other)).unwrap();
        assert_eq!(c.session(moved).unwrap().name, "sw2");
        assert_eq!(c.copy_node(sw2, Some(sw1)), None);
    }

    #[test]
    fn login_users_counts_every_direct_reference() {
        let mut c = Config::default();
        let who = c.add_identity("ops", "admin");
        assert_eq!(c.login_users(who), 0);
        let site = c.add_folder(None, "site").unwrap();
        c.overrides_mut(site).unwrap().identity = Some(who);
        let sw = c.add_session(Some(site), "sw", target()).unwrap();
        c.overrides_mut(sw).unwrap().identity = Some(who);
        c.settings.identity = Some(who);
        assert_eq!(c.login_users(who), 3);
    }

    #[test]
    fn removing_an_identity_clears_references() {
        let mut c = Config::default();
        let who = c.add_identity("ops", "admin");
        let site = c.add_folder(None, "site").unwrap();
        let sw = c.add_session(Some(site), "sw1", target()).unwrap();
        c.settings.identity = Some(who);
        c.overrides_mut(site).unwrap().identity = Some(who);
        c.overrides_mut(sw).unwrap().identity = Some(who);
        assert_eq!(c.identity(who).unwrap().username, "admin");
        c.remove_identity(who);
        assert_eq!(c.settings.identity, None);
        assert_eq!(c.overrides_mut(site).unwrap().identity, None);
        assert_eq!(c.overrides_mut(sw).unwrap().identity, None);
        assert!(c.remove_identity(who).is_none());
    }

    #[test]
    fn nesting_find_and_ancestors() {
        let mut c = Config::default();
        let site = c.add_folder(None, "site").unwrap();
        let core = c.add_folder(Some(site), "core").unwrap();
        let sw = c.add_session(Some(core), "sw1", target()).unwrap();
        assert_eq!(c.find(sw).unwrap().name(), "sw1");
        let names: Vec<_> = c
            .ancestors(sw)
            .unwrap()
            .iter()
            .map(|f| f.name.clone())
            .collect();
        assert_eq!(names, ["site", "core"]);
        assert!(c.ancestors(999).is_none());
    }

    #[test]
    fn sessions_cannot_hold_children() {
        let mut c = Config::default();
        let sw = c.add_session(None, "sw1", target()).unwrap();
        assert!(c.add_folder(Some(sw), "x").is_none());
        assert!(c.add_session(Some(sw), "x", target()).is_none());
    }

    #[test]
    fn ids_are_never_reused() {
        let mut c = Config::default();
        let a = c.add_folder(None, "a").unwrap();
        c.remove(a);
        assert_ne!(c.add_folder(None, "b").unwrap(), a);
    }

    #[test]
    fn remove_takes_the_subtree() {
        let mut c = Config::default();
        let site = c.add_folder(None, "site").unwrap();
        let sw = c.add_session(Some(site), "sw1", target()).unwrap();
        c.remove(site);
        assert!(c.find(sw).is_none());
    }

    #[test]
    fn move_rejects_cycles_and_keeps_the_tree_intact() {
        let mut c = Config::default();
        let a = c.add_folder(None, "a").unwrap();
        let b = c.add_folder(Some(a), "b").unwrap();
        let sw = c.add_session(Some(b), "sw1", target()).unwrap();
        assert!(!c.move_node(a, Some(b), 0));
        assert!(!c.move_node(a, Some(a), 0));
        assert!(!c.move_node(a, Some(sw), 0));
        assert!(!c.move_node(a, Some(999), 0));
        assert!(c.find(a).is_some() && c.find(sw).is_some());
        assert!(c.move_node(sw, None, 0));
        assert_eq!(c.nodes[0].id(), sw);
        assert_eq!(c.ancestors(sw).unwrap().len(), 0);
    }
}
