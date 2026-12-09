//! Works out each session's effective settings and where each one came from.

use linecon_engine::algorithms::AlgorithmPolicy;
use linecon_engine::settings::{JumpHost, PortForward, Settings};

use crate::model::*;

/// Where an effective value was set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Default,
    Root,
    Folder { id: Id, name: String },
    Own,
}

impl Source {
    /// Text for the UI, such as "from Core switches".
    pub fn describe(&self) -> String {
        match self {
            Source::Default => "default".to_string(),
            Source::Root => "from global settings".to_string(),
            Source::Folder { name, .. } => format!("from {name}"),
            Source::Own => "set here".to_string(),
        }
    }
}

/// An effective value and its origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inherited<T> {
    pub value: T,
    pub source: Source,
}

/// A log per connection, named after the session and when it started.
pub const DEFAULT_LOG_NAME: &str = "%S-%Y%M%D-%h%m%s";
pub const DEFAULT_LOG_LINE_PREFIX: &str = "[%Y-%M-%D %h:%m:%s.%t] ";

macro_rules! inheritable {
    ($($field:ident : $ty:ty = $default:expr;)*) => {
        /// Every inheritable setting, resolved.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Resolved {
            $(pub $field: Inherited<$ty>,)*
        }

        impl Resolved {
            /// Layers settings from outermost to innermost.
            fn from_layers(layers: &[(&Overrides, Source)]) -> Self {
                Self {
                    $($field: layers
                        .iter()
                        .rev()
                        .find_map(|(o, source)| {
                            o.$field.clone().map(|value| Inherited {
                                value,
                                source: source.clone(),
                            })
                        })
                        .unwrap_or_else(|| Inherited {
                            value: $default,
                            source: Source::Default,
                        }),)*
                }
            }
        }
    };
}

inheritable! {
    identity: Id = 0;
    theme: String = "One Dark".to_string();
    font_size: u16 = 14;
    scrollback_lines: u32 = 100_000;
    copy_on_select: bool = true;
    right_click: RightClick = RightClick::Paste;
    backspace_key: BackspaceKey = BackspaceKey::Delete;
    encoding: Encoding = Encoding::Utf8;
    highlight_keywords: bool = false;
    notify_words: bool = false;
    notify_system: bool = false;
    paste_delay_ms: u32 = 0;
    plain_colours: bool = false;
    highlight_words: Keywords = Keywords::default();
    jump_host: String = String::new();
    port_forwards: Vec<String> = Vec::new();
    logging: bool = true;
    log_dir: String = String::new();
    log_name: String = DEFAULT_LOG_NAME.to_string();
    log_append: bool = true;
    log_raw: bool = false;
    log_line_prefix: String = DEFAULT_LOG_LINE_PREFIX.to_string();
    log_on_connect: String = String::new();
    log_on_disconnect: String = String::new();
    log_rotate: LogRotate = LogRotate::Never;
    log_max_mb: u32 = 0;
    legacy_algorithms: bool = false;
    cipher_order: Vec<String> = Vec::new();
    kex_order: Vec<String> = Vec::new();
    host_key_order: Vec<String> = Vec::new();
    keepalive_secs: u32 = 30;
    telnet_auto_login: bool = false;
    telnet_user_prompts: Vec<String> = DEFAULT_TELNET_USER_PROMPTS.iter().map(|s| s.to_string()).collect();
    telnet_password_prompts: Vec<String> = DEFAULT_TELNET_PASSWORD_PROMPTS.iter().map(|s| s.to_string()).collect();
    telnet_login_timeout_secs: u32 = 10;
    auto_reconnect: bool = false;
    serial_baud: u32 = 9600;
    serial_data_bits: u8 = 8;
    serial_stop_half_bits: u8 = 2;
    serial_parity: Parity = Parity::None;
    serial_flow: FlowControl = FlowControl::None;
}

/// The range the settings window offers for the font size.
pub const FONT_SIZE_RANGE: std::ops::RangeInclusive<u16> = 8..=40;
/// The range the settings window offers for the keepalive, in seconds.
pub const DEFAULT_TELNET_USER_PROMPTS: &[&str] = &["login:", "username:", "user name:"];
pub const DEFAULT_TELNET_PASSWORD_PROMPTS: &[&str] = &["password:"];
pub const TELNET_LOGIN_TIMEOUT_RANGE: std::ops::RangeInclusive<u32> = 1..=120;
pub const KEEPALIVE_RANGE: std::ops::RangeInclusive<u32> = 0..=3600;
/// The range the settings window offers for the pause between pasted lines, in milliseconds.
pub const PASTE_DELAY_RANGE: std::ops::RangeInclusive<u32> = 0..=5000;
/// The range the settings window offers for the scrollback, in lines.
pub const SCROLLBACK_RANGE: std::ops::RangeInclusive<u32> = 1000..=1_000_000;

impl Resolved {
    /// Hold values that came from a file to the ranges the settings window offers, so a
    /// hand-edited or shared file cannot ask for a font that crashes the window or a
    /// keepalive that never fires.
    fn clamped(mut self) -> Self {
        self.font_size.value = self
            .font_size
            .value
            .clamp(*FONT_SIZE_RANGE.start(), *FONT_SIZE_RANGE.end());
        self.keepalive_secs.value = self.keepalive_secs.value.min(*KEEPALIVE_RANGE.end());
        self.scrollback_lines.value = self.scrollback_lines.value.min(*SCROLLBACK_RANGE.end());
        self.telnet_login_timeout_secs.value = self.telnet_login_timeout_secs.value.clamp(
            *TELNET_LOGIN_TIMEOUT_RANGE.start(),
            *TELNET_LOGIN_TIMEOUT_RANGE.end(),
        );
        self.paste_delay_ms.value = self.paste_delay_ms.value.min(*PASTE_DELAY_RANGE.end());
        self
    }
}

impl Config {
    /// Effective settings at the root: what a session outside any folder sees.
    pub fn resolve_root(&self) -> Resolved {
        Resolved::from_layers(&[(&self.settings, Source::Own)]).clamped()
    }

    /// Effective settings for a node. For a folder, this is what its children
    /// would see. `None` if the node does not exist.
    pub fn resolve(&self, id: Id) -> Option<Resolved> {
        let ancestors = self.ancestors(id)?;
        let node = self.find(id)?;
        let own = match node {
            Node::Folder(f) => &f.settings,
            Node::Session(s) => &s.settings,
        };
        let mut layers: Vec<(&Overrides, Source)> = vec![(&self.settings, Source::Root)];
        for folder in ancestors {
            layers.push((
                &folder.settings,
                Source::Folder {
                    id: folder.id,
                    name: folder.name.clone(),
                },
            ));
        }
        layers.push((own, Source::Own));
        Some(Resolved::from_layers(&layers).clamped())
    }
}

fn pick(
    table: &'static [linecon_engine::algorithms::AlgorithmClass],
    chosen: &[String],
) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = chosen
        .iter()
        .filter_map(|name| table.iter().find(|c| c.token == name).map(|c| c.token))
        .collect();
    // Keep anything the saved list misses, so a PuTTY upgrade cannot lose coverage.
    for class in table {
        if !out.contains(&class.token) {
            out.push(class.token);
        }
    }
    out
}

impl Resolved {
    pub fn algorithm_policy(&self) -> AlgorithmPolicy {
        use linecon_engine::algorithms::{CIPHERS, HOST_KEYS, KEX};
        let base = if self.legacy_algorithms.value {
            AlgorithmPolicy::legacy()
        } else {
            AlgorithmPolicy::modern()
        };
        AlgorithmPolicy {
            ciphers: pick(CIPHERS, &self.cipher_order.value),
            kex: pick(KEX, &self.kex_order.value),
            host_keys: pick(HOST_KEYS, &self.host_key_order.value),
            ..base
        }
    }

    /// The login that applies, if the inherited id still exists.
    pub fn identity<'a>(&self, config: &'a Config) -> Option<&'a Identity> {
        config.identity(self.identity.value)
    }

    /// Engine settings using the identity that applies. An explicit username,
    /// such as from quick connect, wins over the identity's.
    pub fn engine_settings_for(
        &self,
        config: &Config,
        target: &Target,
        username: &str,
    ) -> Settings {
        let identity = self.identity(config);
        let user = match identity {
            Some(i) if username.is_empty() => i.username.as_str(),
            _ => username,
        };
        let mut s = self.engine_settings(target, user);
        if let (Some(identity), Protocol::Ssh) = (identity, target.protocol) {
            s.set("TryAgent", i32::from(identity.use_agent));
            if !identity.key_file.is_empty() {
                let path = identity.key_path();
                s.set("PublicKeyFile", path);
            }
        }
        s
    }

    /// Engine settings for a session. Secrets are answered at prompt time and
    /// are not part of this.
    pub fn engine_settings(&self, target: &Target, username: &str) -> Settings {
        let port = target
            .port
            .unwrap_or_else(|| target.protocol.default_port());
        let mut s = match target.protocol {
            Protocol::Ssh => Settings::ssh(&target.host, port, username),
            Protocol::Telnet => Settings::telnet(&target.host, port),
            // Not a PuTTY protocol: the relay (spec 022) rewrites this before the session opens.
            Protocol::Telnets => Settings::telnets(&target.host, port),
            Protocol::Raw => Settings::raw(&target.host, port),
            Protocol::Serial => {
                let mut s = Settings::serial(&target.line, self.serial_baud.value);
                s.set("SerialDataBits", self.serial_data_bits.value)
                    .set("SerialStopHalfbits", self.serial_stop_half_bits.value)
                    .set("SerialParity", self.serial_parity.value as i32)
                    .set("SerialFlowControl", self.serial_flow.value as i32);
                s
            }
        };
        s.terminal_size(80, 24);
        if target.protocol == Protocol::Ssh {
            s.algorithms(&self.algorithm_policy());
            let keepalive = self.keepalive_secs.value;
            s.set("PingInterval", keepalive / 60)
                .set("PingIntervalSecs", keepalive % 60);
            let forwards: Vec<PortForward> = self
                .port_forwards
                .value
                .iter()
                .filter_map(|f| PortForward::parse(f).ok())
                .collect();
            if !forwards.is_empty() {
                s.set("PortForwardings", PortForward::to_setting(&forwards));
            }
        }
        // Telnet and raw go through a jump host too: going direct instead would reach a
        // device from somewhere it may not expect, or not at all.
        if target.protocol != Protocol::Serial && !self.jump_host.value.is_empty() {
            // A typo must fail the connection, never quietly go direct. An
            // unparsable value is kept as a host name that will not resolve.
            let jump = JumpHost::parse(&self.jump_host.value).unwrap_or_else(|_| JumpHost {
                user: String::new(),
                host: self.jump_host.value.replace([' ', ':'], "_"),
                port: 22,
            });
            let keepalive = self.keepalive_secs.value;
            let mut hop = Settings::ssh(&jump.host, jump.port, username);
            hop.algorithms(&self.algorithm_policy());
            hop.set("PingInterval", keepalive / 60)
                .set("PingIntervalSecs", keepalive % 60);
            s.via_jump_host(&jump, &hop);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        Target {
            host: "sw1".into(),
            ..Default::default()
        }
    }

    struct Tree {
        config: Config,
        site: Id,
        core: Id,
        sw: Id,
    }

    fn tree() -> Tree {
        let mut config = Config::default();
        let site = config.add_folder(None, "Site").unwrap();
        let core = config.add_folder(Some(site), "Core").unwrap();
        let sw = config.add_session(Some(core), "sw1", target()).unwrap();
        Tree {
            config,
            site,
            core,
            sw,
        }
    }

    /// The settings window offers up to a million lines of scrollback. A hand-edited
    /// or shared file gets no more than that.
    #[test]
    fn a_scrollback_size_from_a_file_is_held_to_the_offered_range() {
        let mut t = tree();
        t.config.settings.scrollback_lines = Some(u32::MAX);
        assert!(t.config.resolve_root().scrollback_lines.value <= 1_000_000);
        t.config.settings.scrollback_lines = None;
        t.config.overrides_mut(t.sw).unwrap().scrollback_lines = Some(u32::MAX);
        let resolved = t.config.resolve(t.sw).unwrap();
        assert!(resolved.scrollback_lines.value <= 1_000_000);
    }

    #[test]
    fn identity_is_inherited_and_reaches_the_engine() {
        let mut t = tree();
        let who = t.config.add_identity("ops", "netadmin");
        let i = t.config.identity_mut(who).unwrap();
        i.key_file = "/keys/id_rsa".into();
        i.use_agent = true;
        t.config.overrides_mut(t.site).unwrap().identity = Some(who);
        let r = t.config.resolve(t.sw).unwrap();
        assert_eq!(
            r.identity.source,
            Source::Folder {
                id: t.site,
                name: "Site".into()
            }
        );
        let s = r.engine_settings_for(&t.config, &target(), "");
        assert_eq!(s.get("UserName"), Some("netadmin"));
        assert_eq!(s.get("PublicKeyFile"), Some("/keys/id_rsa"));
        assert_eq!(s.get("TryAgent"), Some("1"));
        let s = r.engine_settings_for(&t.config, &target(), "other");
        assert_eq!(s.get("UserName"), Some("other"));
    }

    #[test]
    fn no_identity_still_resolves() {
        let t = tree();
        let r = t.config.resolve(t.sw).unwrap();
        assert!(r.identity(&t.config).is_none());
        let s = r.engine_settings_for(&t.config, &target(), "");
        assert_eq!(s.get("UserName"), Some(""));
        assert_eq!(s.get("TryAgent"), None);
    }

    #[test]
    fn nothing_set_gives_defaults() {
        let t = tree();
        let r = t.config.resolve(t.sw).unwrap();
        assert_eq!(
            r.logging,
            Inherited {
                value: true,
                source: Source::Default
            }
        );
        assert!(!r.legacy_algorithms.value);
        assert_eq!(r.legacy_algorithms.source, Source::Default);
    }

    #[test]
    fn root_then_nearest_folder_then_session_wins() {
        let mut t = tree();
        t.config.settings.theme = Some("Nord".into());
        let r = t.config.resolve(t.sw).unwrap();
        assert_eq!(r.theme.value, "Nord");
        assert_eq!(r.theme.source, Source::Root);

        t.config.overrides_mut(t.site).unwrap().theme = Some("Dracula".into());
        let r = t.config.resolve(t.sw).unwrap();
        assert_eq!(r.theme.value, "Dracula");
        assert_eq!(
            r.theme.source,
            Source::Folder {
                id: t.site,
                name: "Site".into()
            }
        );

        t.config.overrides_mut(t.core).unwrap().theme = Some("Gruvbox".into());
        let r = t.config.resolve(t.sw).unwrap();
        assert_eq!(r.theme.value, "Gruvbox");
        assert_eq!(
            r.theme.source,
            Source::Folder {
                id: t.core,
                name: "Core".into()
            }
        );

        t.config.overrides_mut(t.sw).unwrap().theme = Some("Solarized".into());
        let r = t.config.resolve(t.sw).unwrap();
        assert_eq!(r.theme.value, "Solarized");
        assert_eq!(r.theme.source, Source::Own);
    }

    #[test]
    fn clearing_an_override_restores_inheritance() {
        let mut t = tree();
        t.config.overrides_mut(t.site).unwrap().logging = Some(false);
        t.config.overrides_mut(t.sw).unwrap().logging = Some(true);
        assert!(t.config.resolve(t.sw).unwrap().logging.value);
        t.config.overrides_mut(t.sw).unwrap().logging = None;
        let r = t.config.resolve(t.sw).unwrap();
        assert!(!r.logging.value);
        assert_eq!(
            r.logging.source,
            Source::Folder {
                id: t.site,
                name: "Site".into()
            }
        );
    }

    #[test]
    fn false_is_a_value_not_absence() {
        let mut t = tree();
        t.config.overrides_mut(t.site).unwrap().legacy_algorithms = Some(true);
        t.config.overrides_mut(t.core).unwrap().legacy_algorithms = Some(false);
        let r = t.config.resolve(t.sw).unwrap();
        assert!(!r.legacy_algorithms.value);
        assert_eq!(
            r.legacy_algorithms.source,
            Source::Folder {
                id: t.core,
                name: "Core".into()
            }
        );
    }

    #[test]
    fn folder_resolution_counts_its_own_settings() {
        let mut t = tree();
        t.config.overrides_mut(t.core).unwrap().font_size = Some(18);
        let r = t.config.resolve(t.core).unwrap();
        assert_eq!(
            r.font_size,
            Inherited {
                value: 18,
                source: Source::Own
            }
        );
    }

    #[test]
    fn missing_node_resolves_to_none() {
        assert!(tree().config.resolve(999).is_none());
    }

    #[test]
    fn moving_a_session_changes_what_it_inherits() {
        let mut t = tree();
        t.config.overrides_mut(t.core).unwrap().font_size = Some(18);
        assert_eq!(t.config.resolve(t.sw).unwrap().font_size.value, 18);
        t.config.move_node(t.sw, Some(t.site), 0);
        assert_eq!(t.config.resolve(t.sw).unwrap().font_size.value, 14);
    }

    #[test]
    fn legacy_toggle_on_a_folder_reaches_engine_settings() {
        let mut t = tree();
        t.config.overrides_mut(t.site).unwrap().legacy_algorithms = Some(true);
        let r = t.config.resolve(t.sw).unwrap();
        let s = r.engine_settings(&target(), "admin");
        assert!(s.get("KEX").unwrap().ends_with(",WARN"));
        assert_eq!(s.get("UserName"), Some("admin"));
        assert_eq!(s.get("Protocol"), Some("ssh"));

        t.config.overrides_mut(t.site).unwrap().legacy_algorithms = None;
        let r = t.config.resolve(t.sw).unwrap();
        let s = r.engine_settings(&target(), "admin");
        assert!(!s.get("KEX").unwrap().ends_with(",WARN"));
    }

    #[test]
    fn telnet_auto_login_is_off_with_default_prompts_and_saves_nothing_until_changed() {
        let mut t = tree();
        let r = t.config.resolve(t.sw).unwrap();
        assert!(!r.telnet_auto_login.value);
        assert_eq!(r.telnet_user_prompts.value[0], "login:");
        assert_eq!(
            r.telnet_password_prompts.value,
            vec!["password:".to_string()]
        );
        assert_eq!(r.telnet_login_timeout_secs.value, 10);
        let text = crate::encode(&t.config).unwrap();
        assert!(!text.contains("telnet_"), "{text}");
        t.config.overrides_mut(t.sw).unwrap().telnet_auto_login = Some(true);
        t.config
            .overrides_mut(t.sw)
            .unwrap()
            .telnet_login_timeout_secs = Some(100_000);
        let r = t.config.resolve(t.sw).unwrap();
        assert!(r.telnet_auto_login.value);
        assert_eq!(r.telnet_login_timeout_secs.value, 120);
        assert!(crate::encode(&t.config)
            .unwrap()
            .contains("telnet_auto_login"));
    }

    #[test]
    fn saved_order_is_kept_and_new_algorithms_are_not_lost() {
        let mut t = tree();
        t.config.overrides_mut(t.sw).unwrap().cipher_order =
            Some(vec!["aes".into(), "not-a-real-cipher".into()]);
        let policy = t.config.resolve(t.sw).unwrap().algorithm_policy();
        assert_eq!(policy.ciphers[0], "aes");
        assert_eq!(
            policy.ciphers.len(),
            linecon_engine::algorithms::CIPHERS.len()
        );
    }

    #[test]
    fn serial_settings_reach_the_engine() {
        let mut t = tree();
        t.config.overrides_mut(t.site).unwrap().serial_baud = Some(115200);
        let r = t.config.resolve(t.sw).unwrap();
        let target = Target {
            protocol: Protocol::Serial,
            line: "/dev/ttyUSB0".into(),
            ..Default::default()
        };
        let s = r.engine_settings(&target, "");
        assert_eq!(s.get("SerialSpeed"), Some("115200"));
        assert_eq!(s.get("SerialLine"), Some("/dev/ttyUSB0"));
        assert_eq!(s.get("Protocol"), Some("serial"));
    }

    #[test]
    fn stop_bits_default_to_one_and_reach_the_engine() {
        // A session saved before the setting was offered has no stop bits key.
        let o: Overrides = toml::from_str("serial_baud = 9600").unwrap();
        assert_eq!(o.serial_stop_half_bits, None);
        let mut t = tree();
        let target = Target {
            protocol: Protocol::Serial,
            line: "COM3".into(),
            ..Default::default()
        };
        let r = t.config.resolve(t.sw).unwrap();
        assert_eq!(
            r.engine_settings(&target, "").get("SerialStopHalfbits"),
            Some("2")
        );
        t.config
            .overrides_mut(t.site)
            .unwrap()
            .serial_stop_half_bits = Some(4);
        let r = t.config.resolve(t.sw).unwrap();
        assert_eq!(
            r.engine_settings(&target, "").get("SerialStopHalfbits"),
            Some("4")
        );
        // The key keeps its name, so an older version reads the file too.
        let text = toml::to_string(t.config.overrides_mut(t.site).unwrap()).unwrap();
        assert!(text.contains("serial_stop_half_bits = 4"), "{text}");
    }

    #[test]
    fn jump_host_uses_puttys_ssh_proxy() {
        let mut t = tree();
        t.config.overrides_mut(t.site).unwrap().jump_host = Some("bastion".into());
        let s = t
            .config
            .resolve(t.sw)
            .unwrap()
            .engine_settings(&target(), "admin");
        assert_eq!(s.get("ProxyHost"), Some("bastion:22"));
        assert_eq!(s.get("ProxyMethod"), Some("6"));
        assert_eq!(s.get("Jump.HostName"), Some("bastion"));
        assert_eq!(s.get("Jump.UserName"), Some("admin"));
    }

    #[test]
    fn telnet_and_raw_go_through_an_inherited_jump_host() {
        let mut t = tree();
        t.config.overrides_mut(t.site).unwrap().jump_host = Some("ops@bastion".into());
        let resolved = t.config.resolve(t.sw).unwrap();
        for protocol in [Protocol::Telnet, Protocol::Raw] {
            let target = Target {
                protocol,
                ..target()
            };
            let s = resolved.engine_settings(&target, "admin");
            assert_eq!(s.get("ProxyHost"), Some("ops@bastion:22"), "{protocol:?}");
            assert_eq!(s.get("Jump.Protocol"), Some("ssh"), "{protocol:?}");
            assert_eq!(s.get("HostName"), Some("sw1"), "{protocol:?}");
        }
        let serial = Target {
            protocol: Protocol::Serial,
            line: "/dev/ttyUSB0".into(),
            ..target()
        };
        assert_eq!(
            resolved.engine_settings(&serial, "admin").get("ProxyHost"),
            None,
            "a serial line has nothing to jump through"
        );
    }

    #[test]
    fn a_mistyped_jump_host_cannot_go_direct() {
        let mut t = tree();
        t.config.overrides_mut(t.site).unwrap().jump_host = Some("bastion:notaport".into());
        let s = t
            .config
            .resolve(t.sw)
            .unwrap()
            .engine_settings(&target(), "admin");
        assert_eq!(s.get("ProxyMethod"), Some("6"));
        assert!(s.get("ProxyHost").unwrap().contains("notaport"));
    }

    #[test]
    fn port_forwards_inherit_and_reach_the_engine() {
        let mut t = tree();
        t.config.overrides_mut(t.site).unwrap().port_forwards = Some(vec![
            "L8080 web:80".into(),
            "D1080".into(),
            "nonsense".into(),
        ]);
        let s = t
            .config
            .resolve(t.sw)
            .unwrap()
            .engine_settings(&target(), "admin");
        assert_eq!(s.get("PortForwardings"), Some("L8080=web:80,D1080="));
    }

    #[test]
    fn backspace_key_inherits_and_old_files_still_load() {
        let mut t = tree();
        assert_eq!(
            t.config.resolve(t.sw).unwrap().backspace_key.value,
            BackspaceKey::Delete
        );
        t.config.overrides_mut(t.site).unwrap().backspace_key = Some(BackspaceKey::CtrlH);
        let r = t.config.resolve(t.sw).unwrap();
        assert_eq!(r.backspace_key.value, BackspaceKey::CtrlH);
        assert!(matches!(r.backspace_key.source, Source::Folder { .. }));
        let o: Overrides = toml::from_str("").unwrap();
        assert_eq!(o.backspace_key, None);
    }
}
