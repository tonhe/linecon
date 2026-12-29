//! Saved passwords in the Linux desktop's Secret Service (GNOME Keyring, KWallet
//! and others), over D-Bus in pure Rust.
//!
//! Items keep the attributes the `keyring` crate gave them up to v0.0.1-alpha.40,
//! so older and newer versions of linecon read each other's saved passwords. Don't
//! change the attributes, the collection or the content type.

use std::collections::HashMap;

use secret_service::blocking::{Item, SecretService};
use secret_service::{EncryptionType, Error};
use zeroize::Zeroizing;

use crate::secrets::SecretError;

const TARGET: &str = "default";

impl From<Error> for SecretError {
    fn from(e: Error) -> Self {
        SecretError::Unavailable(e.to_string())
    }
}

fn connect<'a>() -> Result<SecretService<'a>, SecretError> {
    Ok(SecretService::connect(EncryptionType::Dh)?)
}

/// The one item saved under `key`, unlocked, or `None`. The desktop may ask the
/// user to unlock it.
fn find<'a>(
    bus: &'a SecretService<'a>,
    service: &str,
    key: &str,
) -> Result<Option<Item<'a>>, SecretError> {
    let mut wanted = HashMap::from([("target", TARGET), ("service", service), ("username", key)]);
    let found = bus.search_items(wanted.clone())?;
    let mut items = found.unlocked;
    items.extend(found.locked);
    if items.is_empty() {
        // Other tools may have saved it without a target, which counts only in
        // the default collection. A desktop with no default collection is an error.
        wanted.remove("target");
        let collection = bus.get_default_collection()?;
        for item in collection.search_items(wanted)? {
            items.push(bus.get_item_by_path(item.item_path.clone())?);
        }
    }
    if items.len() > 1 {
        return Err(SecretError::Unavailable(format!(
            "{} saved entries match {key}",
            items.len()
        )));
    }
    let Some(item) = items.pop() else {
        return Ok(None);
    };
    if item.is_locked()? {
        item.unlock()?;
    }
    Ok(Some(item))
}

pub(crate) fn get(service: &str, key: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
    let bus = connect()?;
    let Some(item) = find(&bus, service, key)? else {
        return Ok(None);
    };
    let bytes = Zeroizing::new(item.get_secret()?);
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| SecretError::Unavailable("the saved password is not UTF-8".into()))?;
    Ok(Some(Zeroizing::new(text.to_owned())))
}

pub(crate) fn set(service: &str, key: &str, value: &str) -> Result<(), SecretError> {
    let bus = connect()?;
    if let Some(item) = find(&bus, service, key)? {
        return Ok(item.set_secret(value.as_bytes(), "text/plain")?);
    }
    let collection = bus.get_default_collection()?;
    if collection.is_locked()? {
        collection.unlock()?;
    }
    collection.create_item(
        &format!("{key}@{service}:{TARGET} (linecon)"),
        HashMap::from([
            ("target", TARGET),
            ("service", service),
            ("username", key),
            ("application", "rust-keyring"),
        ]),
        value.as_bytes(),
        true,
        "text/plain",
    )?;
    Ok(())
}

pub(crate) fn remove(service: &str, key: &str) -> Result<(), SecretError> {
    let bus = connect()?;
    if let Some(item) = find(&bus, service, key)? {
        item.delete()?;
    }
    Ok(())
}
