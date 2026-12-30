//! Secret storage. The config file only ever holds a key name; the secret lives
//! here. This module protects files at rest and has nothing to do with sessions.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use zeroize::{Zeroize, Zeroizing};

fn cipher_key(bytes: &[u8]) -> Result<Key, SecretError> {
    Key::try_from(bytes).map_err(|_| SecretError::Corrupt("key length"))
}

fn cipher_nonce(bytes: &[u8]) -> Result<Nonce, SecretError> {
    Nonce::try_from(bytes).map_err(|_| SecretError::Corrupt("nonce length"))
}

#[derive(Debug)]
pub enum SecretError {
    Io(std::io::Error),
    /// Wrong passphrase, or a file that has been altered. These look the same.
    BadPassphrase,
    Corrupt(&'static str),
    Unavailable(String),
}

impl std::fmt::Display for SecretError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SecretError::Io(e) => write!(f, "secret file: {e}"),
            SecretError::BadPassphrase => {
                write!(f, "wrong passphrase, or the secret file was altered")
            }
            SecretError::Corrupt(what) => write!(f, "secret file is damaged: {what}"),
            SecretError::Unavailable(why) => write!(f, "secret store unavailable: {why}"),
        }
    }
}

impl std::error::Error for SecretError {}

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<Zeroizing<String>>, SecretError>;
    fn set(&mut self, key: &str, value: &str) -> Result<(), SecretError>;
    fn remove(&mut self, key: &str) -> Result<(), SecretError>;
    /// Encrypts with a new passphrase from now on. Only the encrypted file has one.
    fn change_key(&mut self, _new: NewPassphrase) -> Result<(), SecretError> {
        Err(SecretError::Unavailable(
            "this store has no passphrase".to_string(),
        ))
    }
    /// A second way into the same store, for one that looks after its own callers. A slow
    /// call on one then holds up no other. A store kept in this process has none, and its
    /// callers take turns.
    fn another(&self) -> Option<Box<dyn SecretStore>> {
        None
    }
}

/// An open store that many threads can use at once.
#[derive(Clone)]
pub struct OpenStore(Arc<RwLock<Box<dyn SecretStore>>>);

impl OpenStore {
    fn new(store: Box<dyn SecretStore>) -> Self {
        Self(Arc::new(RwLock::new(store)))
    }

    fn another(&self) -> Option<Box<dyn SecretStore>> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .another()
    }

    fn write<T>(&self, change: impl FnOnce(&mut dyn SecretStore) -> T) -> T {
        match self.another() {
            Some(mut store) => change(store.as_mut()),
            None => change(
                self.0
                    .write()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_mut(),
            ),
        }
    }

    /// The secret, or nothing when there is none or the store does not answer.
    pub fn get(&self, key: &str) -> Option<Zeroizing<String>> {
        let found = match self.another() {
            Some(store) => store.get(key),
            None => self
                .0
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .get(key),
        };
        found.ok().flatten()
    }

    pub fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.write(|store| store.set(key, value))
    }

    pub fn remove(&self, key: &str) -> Result<(), SecretError> {
        self.write(|store| store.remove(key))
    }

    fn change_key(&self, new: NewPassphrase) -> Result<(), SecretError> {
        self.write(|store| store.change_key(new))
    }
}

/// Whether a file is there. An error looking for it is reported, since it says nothing about
/// what was saved.
pub fn is_there(file: &Path) -> Result<bool, SecretError> {
    file.try_exists().map_err(SecretError::Io)
}

/// Moves an encrypted file to a new name beside it, as `Vault::set_aside` does, for a caller
/// that can't hold the vault meanwhile. Gives the new name.
pub fn set_aside(file: &Path) -> Result<PathBuf, SecretError> {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for n in 1u32.. {
        let to = file.with_file_name(format!("{name}.old{n}"));
        if is_there(&to)? {
            continue;
        }
        std::fs::rename(file, &to).map_err(SecretError::Io)?;
        return Ok(to);
    }
    unreachable!("ran out of numbers")
}

/// Changes the passphrase, with what `EncryptedFile::prepare_passphrase_change` returned.
/// An open store keeps its own entries, in case one was saved meanwhile. With none open,
/// the file comes back open with the new passphrase, unless it changed since it was read:
/// then nothing is written, so a password saved meanwhile is not lost.
pub fn change_passphrase(
    store: Option<&OpenStore>,
    mut opened: EncryptedFile,
    new: NewPassphrase,
) -> Result<Option<EncryptedFile>, SecretError> {
    if let Some(store) = store {
        store.change_key(new)?;
        return Ok(None);
    }
    if fs::read(&opened.path).map_err(SecretError::Io)? != new.read {
        return Err(SecretError::Unavailable(CHANGED_MEANWHILE.to_string()));
    }
    opened.change_key(new)?;
    Ok(Some(opened))
}

/// The key for a new passphrase, derived ahead of time because deriving it is slow.
pub struct NewPassphrase {
    key: Zeroizing<[u8; 32]>,
    salt: [u8; SALT_LEN],
    /// The file as it was read, so a change that finishes on a locked vault can tell
    /// whether a password was saved meanwhile.
    read: Vec<u8>,
}

const MAGIC: &[u8; 8] = b"LCSECRT1";
const CHANGED_MEANWHILE: &str =
    "saved passwords changed while the passphrase was being changed, so nothing was changed. Try again";
const CHANGED_ELSEWHERE: &str = "the saved passwords file was changed by another window, so nothing was saved. Lock and unlock again";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const HEADER_LEN: usize = MAGIC.len() + 12 + SALT_LEN + NONCE_LEN;
// Argon2id, OWASP's recommended minimum memory tier and above.
const DEFAULT_COST: Cost = Cost {
    memory_kib: 65_536,
    iterations: 3,
    parallelism: 1,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cost {
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
}

fn derive_key(
    passphrase: &str,
    salt: &[u8],
    cost: Cost,
) -> Result<Zeroizing<[u8; 32]>, SecretError> {
    let params = Params::new(cost.memory_kib, cost.iterations, cost.parallelism, Some(32))
        .map_err(|_| SecretError::Corrupt("key derivation parameters"))?;
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, key.as_mut())
        .map_err(|_| SecretError::Corrupt("key derivation"))?;
    Ok(key)
}

/// Decrypts and parses a whole secret file with a key already derived, which is the
/// header's salt and cost plus the passphrase. A key that does not fit is `BadPassphrase`.
fn decrypt_entries(
    data: &[u8],
    key: &[u8],
) -> Result<BTreeMap<String, Zeroizing<String>>, SecretError> {
    let cipher = ChaCha20Poly1305::new(&cipher_key(key)?);
    let plain = cipher
        .decrypt(
            &cipher_nonce(&data[HEADER_LEN - NONCE_LEN..HEADER_LEN])?,
            chacha20poly1305::aead::Payload {
                msg: &data[HEADER_LEN..],
                aad: &data[..HEADER_LEN],
            },
        )
        .map_err(|_| SecretError::BadPassphrase)?;
    let mut text = String::from_utf8(plain).map_err(|_| SecretError::Corrupt("contents"))?;
    let parsed = toml::from_str::<BTreeMap<String, String>>(&text)
        .map_err(|_| SecretError::Corrupt("contents"));
    text.zeroize();
    // Move each value straight into a wiping wrapper, so none is left in a plain String.
    Ok(parsed?
        .into_iter()
        .map(|(k, v)| (k, Zeroizing::new(v)))
        .collect())
}

/// A passphrase-encrypted file of secrets, for portable mode and for systems
/// with no OS store. The whole file is rewritten atomically on each change.
pub struct EncryptedFile {
    path: PathBuf,
    key: Zeroizing<[u8; 32]>,
    salt: [u8; SALT_LEN],
    cost: Cost,
    entries: BTreeMap<String, Zeroizing<String>>,
}

impl EncryptedFile {
    /// Opens the file, creating an empty store if it does not exist. A wrong
    /// passphrase is refused and leaves the file untouched.
    pub fn open(path: &Path, passphrase: &str) -> Result<Self, SecretError> {
        Self::open_with_cost(path, passphrase, DEFAULT_COST)
    }

    fn open_with_cost(path: &Path, passphrase: &str, cost: Cost) -> Result<Self, SecretError> {
        let data = match fs::read(path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut salt = [0u8; SALT_LEN];
                getrandom::fill(&mut salt).map_err(|e| SecretError::Unavailable(e.to_string()))?;
                return Ok(Self {
                    path: path.to_path_buf(),
                    key: derive_key(passphrase, &salt, cost)?,
                    salt,
                    cost,
                    entries: BTreeMap::new(),
                });
            }
            Err(e) => return Err(SecretError::Io(e)),
        };
        if data.len() < HEADER_LEN || &data[..MAGIC.len()] != MAGIC {
            return Err(SecretError::Corrupt("not a linecon secret file"));
        }
        let word =
            |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let m = MAGIC.len();
        let cost = Cost {
            memory_kib: word(m),
            iterations: word(m + 4),
            parallelism: word(m + 8),
        };
        // A tampered header must not be able to demand absurd memory.
        if cost.memory_kib > 4 * 1024 * 1024 || cost.iterations > 64 || cost.parallelism > 16 {
            return Err(SecretError::Corrupt("implausible key derivation cost"));
        }
        let mut salt = [0u8; SALT_LEN];
        salt.copy_from_slice(&data[m + 12..m + 12 + SALT_LEN]);
        let key = derive_key(passphrase, &salt, cost)?;
        let entries = decrypt_entries(&data, key.as_ref())?;
        Ok(Self {
            path: path.to_path_buf(),
            key,
            salt,
            cost,
            entries,
        })
    }

    /// Checks `current` against the existing file and derives the key for `new`, without
    /// writing anything. Both steps are slow on purpose, so a window calls this on another
    /// thread and hands the result to `Vault::change_passphrase`. The file keeps its format
    /// and its cost, so older versions open it with the new passphrase.
    pub fn prepare_passphrase_change(
        path: &Path,
        current: &str,
        new: &str,
    ) -> Result<(Self, NewPassphrase), SecretError> {
        if !is_there(path)? {
            return Err(SecretError::Unavailable(
                "no passphrase has been chosen yet".to_string(),
            ));
        }
        let read = fs::read(path).map_err(SecretError::Io)?;
        let opened = Self::open(path, current)?;
        if fs::read(path).map_err(SecretError::Io)? != read {
            return Err(SecretError::Unavailable(CHANGED_MEANWHILE.to_string()));
        }
        let mut salt = [0u8; SALT_LEN];
        getrandom::fill(&mut salt).map_err(|e| SecretError::Unavailable(e.to_string()))?;
        let key = derive_key(new, &salt, opened.cost)?;
        Ok((opened, NewPassphrase { key, salt, read }))
    }

    /// Applies one change to what is on disk now, not to what this window read when it
    /// unlocked, so two windows on one file keep each other's entries. The file is read again
    /// under a lock on a file beside it, the change is made, and the result is written before
    /// the lock is let go. If the file was re-keyed since this window opened it, the key here
    /// no longer fits and nothing is written.
    fn save_change(
        &mut self,
        rekey: Option<NewPassphrase>,
        change: impl FnOnce(&mut BTreeMap<String, Zeroizing<String>>),
    ) -> Result<(), SecretError> {
        if let Some(dir) = self.path.parent() {
            linecon_engine::private_files::create_dir(dir).map_err(SecretError::Io)?;
        }
        let lock = linecon_engine::private_files::open_for_lock(&self.path.with_extension("lock"))
            .map_err(SecretError::Io)?;
        lock.lock().map_err(SecretError::Io)?;
        let mut entries = match fs::read(&self.path) {
            Ok(data) => {
                let m = MAGIC.len();
                if data.len() < HEADER_LEN
                    || &data[..m] != MAGIC
                    || data[m + 12..m + 12 + SALT_LEN] != self.salt
                {
                    return Err(SecretError::Unavailable(CHANGED_ELSEWHERE.to_string()));
                }
                decrypt_entries(&data, self.key.as_ref())
                    .map_err(|_| SecretError::Unavailable(CHANGED_ELSEWHERE.to_string()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.entries.clone(),
            Err(e) => return Err(SecretError::Io(e)),
        };
        change(&mut entries);
        let previous = std::mem::replace(&mut self.entries, entries);
        // A new passphrase is applied to what was just read, under the same lock.
        let old_key = rekey.map(|new| {
            (
                std::mem::replace(&mut self.key, new.key),
                std::mem::replace(&mut self.salt, new.salt),
            )
        });
        let saved = self.save();
        if saved.is_err() {
            self.entries = previous;
            if let Some((key, salt)) = old_key {
                self.key = key;
                self.salt = salt;
            }
        }
        saved
    }

    fn save(&self) -> Result<(), SecretError> {
        let borrowed: BTreeMap<&str, &str> = self
            .entries
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let mut plain = Zeroizing::new(
            toml::to_string(&borrowed).map_err(|_| SecretError::Corrupt("encoding"))?,
        );
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| SecretError::Unavailable(e.to_string()))?;
        let mut out = Vec::with_capacity(HEADER_LEN + plain.len() + 16);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.cost.memory_kib.to_le_bytes());
        out.extend_from_slice(&self.cost.iterations.to_le_bytes());
        out.extend_from_slice(&self.cost.parallelism.to_le_bytes());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&nonce);
        let cipher = ChaCha20Poly1305::new(&cipher_key(self.key.as_ref())?);
        let sealed = cipher
            .encrypt(
                &cipher_nonce(&nonce)?,
                chacha20poly1305::aead::Payload {
                    msg: plain.as_bytes(),
                    aad: &out,
                },
            )
            .map_err(|_| SecretError::Corrupt("encryption"))?;
        plain.zeroize();
        out.extend_from_slice(&sealed);

        if let Some(dir) = self.path.parent() {
            linecon_engine::private_files::create_dir(dir).map_err(SecretError::Io)?;
        }
        let tmp = self.path.with_extension("tmp");
        let mut file = linecon_engine::private_files::create(&tmp).map_err(SecretError::Io)?;
        file.write_all(&out).map_err(SecretError::Io)?;
        file.sync_all().map_err(SecretError::Io)?;
        drop(file);
        fs::rename(&tmp, &self.path).map_err(SecretError::Io)
    }
}

impl SecretStore for EncryptedFile {
    fn get(&self, key: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
        Ok(self
            .entries
            .get(key)
            .map(|v| Zeroizing::new(String::clone(v))))
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), SecretError> {
        self.save_change(None, |entries| {
            entries.insert(key.to_string(), Zeroizing::new(value.to_string()));
        })
    }

    fn remove(&mut self, key: &str) -> Result<(), SecretError> {
        self.save_change(None, |entries| {
            entries.remove(key);
        })
    }

    /// The file is written whole to a new file and renamed over the old one, so a crash
    /// leaves one passphrase or the other working. If the write fails, the old one stays. It is
    /// applied to the file as it is now, under the save lock, so a password another window saved
    /// meanwhile is kept.
    fn change_key(&mut self, new: NewPassphrase) -> Result<(), SecretError> {
        self.save_change(Some(new), |_| {})
    }
}

const OS_SERVICE: &str = "linecon0";

/// The operating system's store: Keychain on macOS, Credential Manager on Windows
/// (protected by DPAPI), and secret-service on Linux.
#[derive(Default)]
pub struct OsStore;

impl OsStore {
    /// Returns the store if it answers. A desktop with no secret-service daemon,
    /// such as a server or a minimal window manager, does not.
    pub fn probe() -> Result<Self, SecretError> {
        let store = Self;
        store.get("linecon-probe")?;
        Ok(store)
    }

    #[cfg(not(target_os = "linux"))]
    fn entry(key: &str) -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new(OS_SERVICE, key).map_err(|e| SecretError::Unavailable(e.to_string()))
    }
}

#[cfg(target_os = "linux")]
impl SecretStore for OsStore {
    fn get(&self, key: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
        crate::secret_service::get(OS_SERVICE, key)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), SecretError> {
        crate::secret_service::set(OS_SERVICE, key, value)
    }

    fn remove(&mut self, key: &str) -> Result<(), SecretError> {
        crate::secret_service::remove(OS_SERVICE, key)
    }

    fn another(&self) -> Option<Box<dyn SecretStore>> {
        Some(Box::new(Self))
    }
}

#[cfg(not(target_os = "linux"))]
impl SecretStore for OsStore {
    fn get(&self, key: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
        match Self::entry(key)?.get_password() {
            Ok(value) => Ok(Some(Zeroizing::new(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(SecretError::Unavailable(e.to_string())),
        }
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), SecretError> {
        Self::entry(key)?
            .set_password(value)
            .map_err(|e| SecretError::Unavailable(e.to_string()))
    }

    fn remove(&mut self, key: &str) -> Result<(), SecretError> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(SecretError::Unavailable(e.to_string())),
        }
    }

    fn another(&self) -> Option<Box<dyn SecretStore>> {
        Some(Box::new(Self))
    }
}

/// The secret store for this run, which may need unlocking before first use.
pub struct Vault {
    file: PathBuf,
    store: Option<OpenStore>,
    kind: VaultKind,
}

/// Where a vault keeps its secrets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VaultKind {
    OsStore,
    EncryptedFile,
    Memory,
}

const OS_STORE_NAME: &str = if cfg!(target_os = "macos") {
    "macOS Keychain"
} else if cfg!(windows) {
    "Windows Credential Manager"
} else {
    "the system keyring"
};

impl Vault {
    /// Uses the OS store unless portable mode or its absence says otherwise.
    pub fn new(portable: bool, file: PathBuf) -> Self {
        let store = if portable {
            None
        } else {
            OsStore::probe().ok().map(|s| OpenStore::new(Box::new(s)))
        };
        let kind = if store.is_some() {
            VaultKind::OsStore
        } else {
            VaultKind::EncryptedFile
        };
        Self { file, store, kind }
    }

    /// A vault over a given store, with nothing to unlock.
    pub fn with_store(store: Box<dyn SecretStore>) -> Self {
        Self {
            file: PathBuf::new(),
            store: Some(OpenStore::new(store)),
            kind: VaultKind::Memory,
        }
    }

    /// Where saved passwords are kept, for telling the user.
    pub fn location(&self) -> &'static str {
        match self.kind {
            VaultKind::OsStore => OS_STORE_NAME,
            VaultKind::EncryptedFile => "an encrypted file",
            VaultKind::Memory => "memory",
        }
    }

    pub fn kind(&self) -> VaultKind {
        self.kind
    }

    pub fn is_locked(&self) -> bool {
        self.store.is_none()
    }

    /// True when passwords live in the encrypted file, the only store that can be locked.
    pub fn is_file_backed(&self) -> bool {
        !self.file.as_os_str().is_empty() && self.kind == VaultKind::EncryptedFile
    }

    /// Forgets the opened passwords. Only the encrypted file can be locked again.
    pub fn lock(&mut self) {
        if self.is_file_backed() {
            self.store = None;
        }
    }

    /// True if unlocking will create a new file, so the passphrase is being chosen.
    pub fn is_new(&self) -> Result<bool, SecretError> {
        Ok(!is_there(&self.file)?)
    }

    pub fn unlock(&mut self, passphrase: &str) -> Result<(), SecretError> {
        self.unlock_with(EncryptedFile::open(&self.file, passphrase)?);
        Ok(())
    }

    /// The encrypted file this vault opens. Opening it is slow on purpose, so a window
    /// does it with `EncryptedFile::open` on another thread and hands the result to
    /// `unlock_with`.
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// Moves the encrypted file to a new name beside it, for a forgotten passphrase.
    /// The old file is kept, never deleted. Afterwards `is_new` is true, so the next
    /// unlock chooses a fresh passphrase.
    pub fn set_aside(&self) -> Result<PathBuf, SecretError> {
        set_aside(&self.file)
    }

    pub fn unlock_with(&mut self, opened: EncryptedFile) {
        self.store = Some(OpenStore::new(Box::new(opened)));
    }

    /// True when saved passwords are kept in the encrypted file, which has a passphrase.
    pub fn uses_file(&self) -> bool {
        self.kind == VaultKind::EncryptedFile
    }

    /// The open store, or nothing while locked. It works without the vault, so a slow
    /// store does not hold the vault's lock.
    pub fn opened(&self) -> Option<OpenStore> {
        self.store.clone()
    }

    /// Changes the passphrase, as the function of that name does, and leaves the vault open.
    pub fn change_passphrase(
        &mut self,
        opened: EncryptedFile,
        new: NewPassphrase,
    ) -> Result<(), SecretError> {
        if let Some(opened) = change_passphrase(self.store.as_ref(), opened, new)? {
            self.unlock_with(opened);
        }
        Ok(())
    }

    /// Nothing is found while locked, so the caller falls back to asking.
    pub fn get(&self, key: &str) -> Option<Zeroizing<String>> {
        self.store.as_ref()?.get(key)
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<(), SecretError> {
        self.open_store()?.set(key, value)
    }

    pub fn remove(&mut self, key: &str) -> Result<(), SecretError> {
        self.open_store()?.remove(key)
    }

    fn open_store(&self) -> Result<&OpenStore, SecretError> {
        self.store
            .as_ref()
            .ok_or_else(|| SecretError::Unavailable("locked".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypted_entries_are_held_in_zeroizing_strings() {
        let dir = std::env::temp_dir().join(format!("linecon-sec-{}-zero", std::process::id()));
        let file = EncryptedFile::open_with_cost(&dir.join("s.bin"), "pw", FAST).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let _: &BTreeMap<String, Zeroizing<String>> = &file.entries;
    }

    /// Its writes wait until the gate opens. Its reads answer at once.
    struct SlowWrites(Arc<std::sync::Barrier>, bool);

    impl SecretStore for SlowWrites {
        fn get(&self, _key: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
            Ok(Some(Zeroizing::new("found".to_string())))
        }
        fn set(&mut self, _key: &str, _value: &str) -> Result<(), SecretError> {
            self.0.wait();
            self.0.wait();
            Ok(())
        }
        fn remove(&mut self, _key: &str) -> Result<(), SecretError> {
            Ok(())
        }
        fn another(&self) -> Option<Box<dyn SecretStore>> {
            self.1.then(|| Box::new(Self(self.0.clone(), true)) as _)
        }
    }

    #[test]
    fn a_read_does_not_wait_for_a_slow_write() {
        let gate = Arc::new(std::sync::Barrier::new(2));
        let store = OpenStore::new(Box::new(SlowWrites(gate.clone(), true)));
        let writer = {
            let store = store.clone();
            std::thread::spawn(move || store.set("a", "v"))
        };
        gate.wait();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(store.get("b")));
        let found = rx.recv_timeout(std::time::Duration::from_secs(10));
        gate.wait();
        writer.join().unwrap().unwrap();
        assert_eq!(found.expect("the read waited").unwrap().as_str(), "found");
    }

    #[test]
    fn portable_vault_starts_locked_and_unlocks() {
        let path = temp_path("vault");
        let mut vault = Vault::new(true, path.clone());
        assert!(vault.is_locked() && vault.is_new().unwrap());
        assert_eq!(vault.location(), "an encrypted file");
        assert!(vault.get("k").is_none());
        assert!(vault.set("k", "v").is_err());
        vault.unlock("pass").unwrap();
        vault.set("k", "v").unwrap();
        assert_eq!(vault.get("k").unwrap().as_str(), "v");
        let mut again = Vault::new(true, path);
        assert!(!again.is_new().unwrap());
        assert!(matches!(
            again.unlock("nope"),
            Err(SecretError::BadPassphrase)
        ));
        assert!(again.is_locked());
    }

    #[test]
    fn set_aside_keeps_the_old_file_and_makes_the_vault_new() {
        let path = temp_path("aside");
        let mut vault = Vault::new(true, path.clone());
        vault.unlock("pass").unwrap();
        vault.set("k", "v").unwrap();
        let before = fs::read(&path).unwrap();
        let first = vault.set_aside().unwrap();
        assert!(vault.is_new().unwrap());
        assert_eq!(fs::read(&first).unwrap(), before);
        // A second round goes to another name and does not overwrite the first.
        let mut again = Vault::new(true, path.clone());
        again.unlock("other").unwrap();
        again.set("k", "w").unwrap();
        let second = again.set_aside().unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(&first).unwrap(), before);
    }

    /// A name that gives an error may well be taken, and moving onto it could replace a file.
    #[cfg(unix)]
    #[test]
    fn set_aside_does_not_use_a_name_it_cannot_look_at() {
        let path = temp_path("aside-loop");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "saved").unwrap();
        let mut taken = path.clone().into_os_string();
        taken.push(".old1");
        let taken = PathBuf::from(taken);
        std::os::unix::fs::symlink(&taken, &taken).unwrap();
        assert!(matches!(set_aside(&path), Err(SecretError::Io(_))));
        assert_eq!(fs::read(&path).unwrap(), b"saved");
        assert!(fs::symlink_metadata(&taken).unwrap().is_symlink());
        fs::remove_file(&taken).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn changing_the_passphrase_of_an_unreadable_file_says_so() {
        let path = temp_path("change-loop");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&path, &path).unwrap();
        let error = EncryptedFile::prepare_passphrase_change(&path, "a", "b").err();
        assert!(matches!(error, Some(SecretError::Io(_))), "{error:?}");
        assert!(Vault::new(true, path.clone()).is_new().is_err());
        fs::remove_file(&path).unwrap();
    }

    /// The Windows store works on a hosted runner. Linux has `tests/secret_service.rs`,
    /// and the macOS Keychain is exercised by hand.
    #[cfg(windows)]
    #[test]
    fn os_store_round_trips() {
        let mut store = OsStore::probe().unwrap();
        let key = format!("linecon-test-{}", std::process::id());
        assert!(store.get(&key).unwrap().is_none());
        store.set(&key, "hunter2").unwrap();
        assert_eq!(store.get(&key).unwrap().unwrap().as_str(), "hunter2");
        store.remove(&key).unwrap();
        store.remove(&key).unwrap();
        assert!(store.get(&key).unwrap().is_none());
    }

    const FAST: Cost = Cost {
        memory_kib: 1024,
        iterations: 1,
        parallelism: 1,
    };

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("linecon-sec-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("secrets.bin")
    }

    fn open(path: &Path, passphrase: &str) -> Result<EncryptedFile, SecretError> {
        EncryptedFile::open_with_cost(path, passphrase, FAST)
    }

    fn entries(path: &Path, passphrase: &str) -> Vec<(String, String)> {
        let store = open(path, passphrase).unwrap();
        store
            .entries
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().to_string()))
            .collect()
    }

    #[test]
    fn two_windows_saving_passwords_keep_each_others_entries() {
        let path = temp_path("two-windows");
        let mut a = open(&path, "pw").unwrap();
        a.set("first", "1").unwrap();
        let mut b = open(&path, "pw").unwrap();
        a.set("from-a", "2").unwrap();
        b.set("from-b", "3").unwrap();
        a.remove("first").unwrap();
        let seen: Vec<String> = entries(&path, "pw").into_iter().map(|(k, _)| k).collect();
        assert_eq!(seen, ["from-a", "from-b"]);
        // The window that saved first sees the other's entry too, without reopening.
        assert_eq!(a.get("from-b").unwrap().unwrap().as_str(), "3");
    }

    #[test]
    fn a_save_is_refused_when_the_file_now_has_another_passphrase() {
        let path = temp_path("changed-under");
        let mut a = open(&path, "old").unwrap();
        a.set("k", "v").unwrap();
        let (opened, new) = EncryptedFile::prepare_passphrase_change(&path, "old", "new").unwrap();
        let mut other = Vault::new(true, path.clone());
        other.change_passphrase(opened, new).unwrap();
        assert!(a.set("late", "x").is_err());
        let seen: Vec<String> = entries(&path, "new").into_iter().map(|(k, _)| k).collect();
        assert_eq!(seen, ["k"]);
    }

    #[test]
    fn changing_the_passphrase_keeps_what_another_window_saved() {
        let path = temp_path("rekey-keeps");
        let mut a = Vault::new(true, path.clone());
        a.unlock_with(open(&path, "old").unwrap());
        a.set("first", "1").unwrap();
        let mut b = open(&path, "old").unwrap();
        b.set("from-b", "2").unwrap();
        let (opened, new) = EncryptedFile::prepare_passphrase_change(&path, "old", "new").unwrap();
        a.change_passphrase(opened, new).unwrap();
        let seen: Vec<String> = entries(&path, "new").into_iter().map(|(k, _)| k).collect();
        assert_eq!(seen, ["first", "from-b"]);
        assert!(open(&path, "old").is_err());
    }

    #[test]
    fn changed_passphrase_opens_the_same_entries_and_refuses_the_old_one() {
        let path = temp_path("change");
        let mut store = open(&path, "old").unwrap();
        store.set("identity-1", "hunter2").unwrap();
        store.set("identity-2", "swordfish").unwrap();
        drop(store);
        let before = fs::read(&path).unwrap();
        let held = entries(&path, "old");

        let (opened, new) = EncryptedFile::prepare_passphrase_change(&path, "old", "new").unwrap();
        let mut vault = Vault::new(true, path.clone());
        vault.change_passphrase(opened, new).unwrap();
        assert!(
            !vault.is_locked(),
            "the vault is open with the new passphrase"
        );

        assert_eq!(entries(&path, "new"), held);
        assert!(matches!(
            open(&path, "old"),
            Err(SecretError::BadPassphrase)
        ));
        // Same format: the header keeps its magic and cost, so older versions open it.
        let after = fs::read(&path).unwrap();
        assert_eq!(after[..MAGIC.len() + 12], before[..MAGIC.len() + 12]);
        assert_ne!(after[..HEADER_LEN], before[..HEADER_LEN], "a fresh salt");
        assert!(!path.with_extension("tmp").exists());
    }

    #[test]
    fn changing_with_the_wrong_current_passphrase_leaves_the_file_alone() {
        let path = temp_path("change-wrong");
        let mut store = open(&path, "old").unwrap();
        store.set("k", "v").unwrap();
        drop(store);
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            EncryptedFile::prepare_passphrase_change(&path, "guess", "new"),
            Err(SecretError::BadPassphrase)
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn there_is_no_passphrase_to_change_before_the_file_exists() {
        let path = temp_path("change-none");
        assert!(EncryptedFile::prepare_passphrase_change(&path, "old", "new").is_err());
        assert!(!path.exists(), "no file is made");
    }

    #[test]
    fn an_open_vault_keeps_saving_with_the_new_passphrase() {
        let path = temp_path("change-open");
        let mut store = open(&path, "old").unwrap();
        store.set("k", "v").unwrap();
        drop(store);
        let mut vault = Vault::new(true, path.clone());
        vault.unlock_with(open(&path, "old").unwrap());

        let (opened, new) = EncryptedFile::prepare_passphrase_change(&path, "old", "new").unwrap();
        vault.change_passphrase(opened, new).unwrap();
        vault.set("later", "w").unwrap();

        assert_eq!(
            entries(&path, "new"),
            [
                ("k".to_string(), "v".to_string()),
                ("later".to_string(), "w".to_string())
            ]
        );
        assert!(matches!(
            open(&path, "old"),
            Err(SecretError::BadPassphrase)
        ));
    }

    #[test]
    fn a_password_saved_while_the_change_runs_is_kept_after_locking() {
        let path = temp_path("change-race");
        let mut store = open(&path, "old").unwrap();
        store.set("k", "v").unwrap();
        drop(store);
        let mut vault = Vault::new(true, path.clone());
        vault.unlock_with(open(&path, "old").unwrap());

        // The new key is derived on another thread. Meanwhile a password is saved and
        // the vault is locked, so the change finishes against a locked vault.
        let (opened, new) = EncryptedFile::prepare_passphrase_change(&path, "old", "new").unwrap();
        vault.set("meanwhile", "w").unwrap();
        vault.lock();
        assert!(vault.change_passphrase(opened, new).is_err());

        assert_eq!(
            entries(&path, "old"),
            [
                ("k".to_string(), "v".to_string()),
                ("meanwhile".to_string(), "w".to_string())
            ]
        );
    }

    #[test]
    fn round_trips_and_removes() {
        let path = temp_path("round");
        let mut store = open(&path, "correct horse").unwrap();
        store.set("identity-1", "hunter2").unwrap();
        store.set("identity-2", "swordfish").unwrap();
        store.remove("identity-2").unwrap();
        drop(store);
        let store = open(&path, "correct horse").unwrap();
        assert_eq!(
            store.get("identity-1").unwrap().unwrap().as_str(),
            "hunter2"
        );
        assert!(store.get("identity-2").unwrap().is_none());
    }

    #[test]
    fn nothing_is_stored_in_plaintext() {
        let path = temp_path("plain");
        let mut store = open(&path, "pass").unwrap();
        store.set("identity-1", "hunter2-very-secret").unwrap();
        let bytes = fs::read(&path).unwrap();
        let contains = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
        assert!(!contains(b"hunter2"));
        assert!(!contains(b"identity-1"));
        assert!(!contains(b"pass"));
    }

    #[test]
    fn wrong_passphrase_is_refused_and_file_survives() {
        let path = temp_path("wrong");
        let mut store = open(&path, "right").unwrap();
        store.set("k", "v").unwrap();
        drop(store);
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            open(&path, "wrong"),
            Err(SecretError::BadPassphrase)
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(
            open(&path, "right")
                .unwrap()
                .get("k")
                .unwrap()
                .unwrap()
                .as_str(),
            "v"
        );
    }

    #[test]
    fn tampering_is_detected() {
        let path = temp_path("tamper");
        let mut store = open(&path, "p").unwrap();
        store.set("k", "v").unwrap();
        drop(store);
        let original = fs::read(&path).unwrap();
        // Body, nonce and salt all fail authentication.
        for at in [original.len() - 1, HEADER_LEN - 1, MAGIC.len() + 12] {
            let mut bad = original.clone();
            bad[at] ^= 1;
            fs::write(&path, &bad).unwrap();
            assert!(
                matches!(open(&path, "p"), Err(SecretError::BadPassphrase)),
                "byte {at}"
            );
        }
        let mut bad = original.clone();
        bad[0] ^= 1;
        fs::write(&path, &bad).unwrap();
        assert!(matches!(open(&path, "p"), Err(SecretError::Corrupt(_))));
        fs::write(&path, b"short").unwrap();
        assert!(matches!(open(&path, "p"), Err(SecretError::Corrupt(_))));
    }

    #[test]
    fn absurd_cost_in_the_header_is_refused() {
        let path = temp_path("cost");
        let mut store = open(&path, "p").unwrap();
        store.set("k", "v").unwrap();
        drop(store);
        let mut bad = fs::read(&path).unwrap();
        bad[MAGIC.len()..MAGIC.len() + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        fs::write(&path, &bad).unwrap();
        assert!(matches!(open(&path, "p"), Err(SecretError::Corrupt(_))));
    }

    #[test]
    fn each_save_uses_a_fresh_nonce() {
        let path = temp_path("nonce");
        let mut store = open(&path, "p").unwrap();
        store.set("k", "v").unwrap();
        let first = fs::read(&path).unwrap();
        store.set("k", "v").unwrap();
        assert_ne!(first, fs::read(&path).unwrap());
    }

    #[test]
    fn default_cost_is_valid() {
        let path = temp_path("default");
        let mut store = EncryptedFile::open(&path, "p").unwrap();
        store.set("k", "v").unwrap();
        drop(store);
        assert!(EncryptedFile::open(&path, "p").is_ok());
    }
}
