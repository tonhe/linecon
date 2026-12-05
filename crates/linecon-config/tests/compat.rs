//! Files written by an older build must still load, and saving must write the
//! same bytes. The fixtures use made-up values. They were written by the build
//! before the toml 1.1 and chacha20poly1305 0.11 upgrades; regenerate them only
//! on purpose, with `LINECON_WRITE_FIXTURES=1 cargo test -p linecon-config --test compat`.

use std::path::{Path, PathBuf};

use linecon_config::import::{export_bundle, import_bundle};
use linecon_config::secrets::{EncryptedFile, SecretStore};
use linecon_config::{encode, load, Config, Node, Snippet, Target};

const PASSPHRASE: &str = "fixture passphrase, not real";

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn sample() -> Config {
    let mut c = Config::default();
    c.settings.theme = Some("Nord".into());
    c.settings.log_dir = Some("/home/me/logs".into());
    c.snippets.push(Snippet {
        name: "everywhere".into(),
        text: "show ver\n\"quoted\" \\ and unicode é".into(),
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
    let target = |host: &str| Target {
        host: host.into(),
        port: Some(2222),
        ..Default::default()
    };
    let sw = c
        .add_session(Some(core), "sw1", target("10.0.0.1"))
        .unwrap();
    c.overrides_mut(sw).unwrap().log_dir = Some("/secret/place".into());
    c.add_session(None, "lab router", target("192.0.2.7"))
        .unwrap();
    c
}

fn secrets_at(path: &Path) -> EncryptedFile {
    EncryptedFile::open(path, PASSPHRASE).unwrap()
}

#[test]
fn write_fixtures() {
    if std::env::var_os("LINECON_WRITE_FIXTURES").is_none() {
        return;
    }
    let d = dir();
    std::fs::create_dir_all(&d).unwrap();
    let config = sample();
    std::fs::write(d.join("config.toml"), encode(&config).unwrap()).unwrap();
    std::fs::write(
        d.join("bundle.toml"),
        export_bundle(&config, None, true).unwrap(),
    )
    .unwrap();
    let secrets = d.join("secrets.bin");
    let _ = std::fs::remove_file(&secrets);
    let mut file = secrets_at(&secrets);
    file.set("fixture-key", "fixture password 1").unwrap();
    file.set("other/key", "p\"w\\ é").unwrap();
}

#[test]
fn old_secrets_file_decrypts_to_the_same_values() {
    let file = secrets_at(&dir().join("secrets.bin"));
    assert_eq!(
        file.get("fixture-key").unwrap().unwrap().as_str(),
        "fixture password 1"
    );
    assert_eq!(file.get("other/key").unwrap().unwrap().as_str(), "p\"w\\ é");
}

#[test]
fn wrong_passphrase_is_still_refused() {
    assert!(EncryptedFile::open(&dir().join("secrets.bin"), "nope").is_err());
}

#[test]
fn old_secrets_file_can_be_changed_and_read_back() {
    let tmp = std::env::temp_dir().join(format!("linecon-compat-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let copy = tmp.join("secrets.bin");
    std::fs::copy(dir().join("secrets.bin"), &copy).unwrap();
    secrets_at(&copy).set("added", "later").unwrap();
    let again = secrets_at(&copy);
    assert_eq!(again.get("added").unwrap().unwrap().as_str(), "later");
    assert_eq!(
        again.get("fixture-key").unwrap().unwrap().as_str(),
        "fixture password 1"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn old_config_loads_and_saves_the_same_bytes() {
    let path = dir().join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let config = load(&path).unwrap();
    assert_eq!(config.settings.theme.as_deref(), Some("Nord"));
    assert_eq!(config.snippets.len(), 1);
    assert_eq!(config.identities.len(), 1);
    assert_eq!(config.nodes.len(), 2);
    assert!(matches!(&config.nodes[0], Node::Folder(f) if f.name == "Site"));
    assert_eq!(encode(&config).unwrap(), text);
}

#[test]
fn old_bundle_imports_and_exports_the_same_bytes() {
    let text = std::fs::read_to_string(dir().join("bundle.toml")).unwrap();
    let mut dest = Config::default();
    let result = import_bundle(&mut dest, &text).unwrap();
    assert_eq!((result.sessions, result.new_logins), (2, 1));
    let config = load(&dir().join("config.toml")).unwrap();
    assert_eq!(export_bundle(&config, None, true).unwrap(), text);
}

/// The login shape of the release before saved key passphrases. A newer
/// config must still load into it, so an older build keeps working.
#[derive(serde::Deserialize, serde::Serialize, Default, Debug, PartialEq)]
#[serde(default)]
struct OldIdentity {
    id: u64,
    name: String,
    username: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    key_file: String,
    use_agent: bool,
    has_password: bool,
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct OldLogins {
    identities: Vec<OldIdentity>,
}

fn with_saved_key_passphrase() -> Config {
    let mut config = sample();
    let who = config.identities[0].id;
    config.identity_mut(who).unwrap().has_key_passphrase = true;
    config
}

#[test]
fn saved_key_passphrase_marker_round_trips() {
    let config = with_saved_key_passphrase();
    let text = encode(&config).unwrap();
    assert!(text.contains("has_key_passphrase = true"), "{text}");
    let back: Config = toml::from_str(&text).unwrap();
    assert!(back.identities[0].has_key_passphrase);
    assert_eq!(back, config);
}

#[test]
fn key_passphrase_marker_is_left_out_when_off() {
    let text = encode(&sample()).unwrap();
    assert!(!text.contains("has_key_passphrase"), "{text}");
}

#[test]
fn old_config_has_no_saved_key_passphrase() {
    let config = load(&dir().join("config.toml")).unwrap();
    assert!(!config.identities[0].has_key_passphrase);
}

#[test]
fn older_build_reads_a_login_with_a_saved_key_passphrase() {
    let config = with_saved_key_passphrase();
    let text = encode(&config).unwrap();
    let old: OldLogins = toml::from_str(&text).unwrap();
    let new = &config.identities[0];
    let expected = OldIdentity {
        id: old.identities[0].id,
        name: new.name.clone(),
        username: new.username.clone(),
        key_file: new.key_file.clone(),
        use_agent: new.use_agent,
        has_password: new.has_password,
    };
    assert_eq!(old.identities, vec![expected]);
    let again = toml::to_string(&old.identities[0]).unwrap();
    assert_eq!(
        toml::from_str::<OldIdentity>(&again).unwrap(),
        old.identities[0]
    );
}

#[test]
fn key_passphrase_entry_is_named_after_the_login() {
    let config = sample();
    let login = &config.identities[0];
    assert_eq!(
        login.key_passphrase_secret_key(),
        format!("{}-key", login.secret_key())
    );
    assert!(login.key_passphrase_secret_key().starts_with("identity-"));
}
