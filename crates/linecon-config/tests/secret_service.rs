//! Saved passwords in a real Secret Service. These need a throwaway one, never the
//! user's own, so `tests/secret-service/run.sh` runs them in a container.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::process::{Command, Stdio};

use linecon_config::secrets::{OsStore, SecretStore};

/// How v0.0.1-alpha.40 and earlier saved an item. Released versions look for these,
/// so this list must not change.
const OLD_ATTRIBUTES: [&str; 6] = [
    "service",
    "linecon0",
    "target",
    "default",
    "application",
    "rust-keyring",
];

fn store() -> OsStore {
    assert_eq!(
        std::env::var("LINECON_THROWAWAY_KEYRING").as_deref(),
        Ok("1"),
        "run this through tests/secret-service/run.sh"
    );
    OsStore::probe().unwrap()
}

fn secret_tool(args: &[&str], input: &str) -> (bool, String) {
    let mut child = Command::new("secret-tool")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

fn with_key<'a>(command: &[&'a str], attributes: &[&'a str], key: &'a str) -> Vec<&'a str> {
    [command, attributes, &["username", key]].concat()
}

#[test]
#[ignore = "needs a throwaway Secret Service: tests/secret-service/run.sh"]
fn round_trips_and_replaces() {
    let mut store = store();
    let key = "round-trip";
    assert!(store.get(key).unwrap().is_none());
    store.remove(key).unwrap();
    for value in ["made-up", "", "päss wörd ✓ 日本", &"x".repeat(5000)] {
        store.set(key, value).unwrap();
        assert_eq!(store.get(key).unwrap().unwrap().as_str(), value);
    }
    store.remove(key).unwrap();
    assert!(store.get(key).unwrap().is_none());
}

#[test]
#[ignore = "needs a throwaway Secret Service: tests/secret-service/run.sh"]
fn reads_replaces_and_removes_what_older_versions_saved() {
    let mut store = store();
    let key = "saved-by-old";
    let label = ["store", "--label=saved-by-old@linecon0:default"];
    assert!(secret_tool(&with_key(&label, &OLD_ATTRIBUTES, key), "old ✓").0);
    assert_eq!(store.get(key).unwrap().unwrap().as_str(), "old ✓");

    // Replaced in place: a second item would make the old version refuse both.
    store.set(key, "new").unwrap();
    let search = with_key(&["search", "--all"], &OLD_ATTRIBUTES, key);
    let (_, found) = secret_tool(&search, "");
    assert_eq!(found.matches("secret = ").count(), 1, "{found}");
    assert!(found.contains("secret = new\n"), "{found}");

    store.remove(key).unwrap();
    assert!(!secret_tool(&with_key(&["lookup"], &OLD_ATTRIBUTES, key), "").0);
}

#[test]
#[ignore = "needs a throwaway Secret Service: tests/secret-service/run.sh"]
fn saves_where_older_versions_look() {
    let mut store = store();
    let key = "saved-by-new";
    store.set(key, "made-up ✓").unwrap();
    let search = with_key(&["search", "--all"], &OLD_ATTRIBUTES, key);
    let (_, found) = secret_tool(&search, "");
    assert_eq!(found.matches("secret = ").count(), 1, "{found}");
    assert!(found.contains("secret = made-up ✓\n"), "{found}");
    let in_default = Command::new("dbus-send")
        .args(["--session", "--print-reply=literal"])
        .arg("--dest=org.freedesktop.secrets")
        .arg("/org/freedesktop/secrets/aliases/default")
        .arg("org.freedesktop.Secret.Collection.SearchItems")
        .arg("dict:string:string:service,linecon0,username,saved-by-new")
        .output()
        .unwrap();
    let in_default = String::from_utf8(in_default.stdout).unwrap();
    assert!(in_default.contains("/collection/"), "{in_default}");
    store.remove(key).unwrap();
}

#[test]
#[ignore = "needs a throwaway Secret Service: tests/secret-service/run.sh"]
fn finds_an_item_saved_without_a_target() {
    let mut store = store();
    let key = "no-target";
    let attributes = ["service", "linecon0"];
    let label = ["store", "--label=no target"];
    assert!(secret_tool(&with_key(&label, &attributes, key), "made-up").0);
    assert_eq!(store.get(key).unwrap().unwrap().as_str(), "made-up");
    store.remove(key).unwrap();
    assert!(store.get(key).unwrap().is_none());
}
