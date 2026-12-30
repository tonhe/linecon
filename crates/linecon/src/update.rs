//! Updates from GitHub releases. What protects an update is the signature on its
//! manifest, checked against a key built into this program. TLS is not relied on.
//!
//! Manifest format, one item per line, signed as a whole with Ed25519:
//!
//! ```text
//! linecon-update-1
//! version 0.0.1-alpha.12
//! notarized yes
//! file linecon-linux-x64.tar.gz <sha-256 in hex>
//! ```

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};

const API: &str = "https://api.github.com/repos/tonhe/linecon/releases?per_page=20";
pub const RELEASES_PAGE: &str = "https://github.com/tonhe/linecon/releases/latest";
const MANIFEST_NAME: &str = "linecon-update.txt";
const SIGNATURE_NAME: &str = "linecon-update.sig";
const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_DOWNLOAD: u64 = 200 * 1024 * 1024;
const PUBLIC_KEY_HEX: &str = include_str!("../../../packaging/update-public-key.txt");

/// The built-in public key, if this build was given one.
pub fn public_key() -> Option<[u8; 32]> {
    parse_key(PUBLIC_KEY_HEX)
}

/// The release listing the update check reads. Builds made with the `update-test-feed` feature
/// may name another one in `LINECON_TEST_UPDATE_FEED`; release builds always read GitHub's.
pub fn feed() -> String {
    feed_from(|name| std::env::var(name).ok())
}

fn feed_from(lookup: impl Fn(&str) -> Option<String>) -> String {
    let _ = &lookup;
    #[cfg(feature = "update-test-feed")]
    if let Some(feed) = lookup("LINECON_TEST_UPDATE_FEED") {
        return feed;
    }
    API.to_string()
}

/// The key a release must be signed with. Builds made with the `update-test-feed` feature may
/// name another one in `LINECON_TEST_UPDATE_KEY`, and a key there that does not parse is an
/// error, never a quiet fall back to the built-in key. Release builds always use the built-in key.
pub fn trusted_key() -> Result<[u8; 32], String> {
    trusted_key_from(|name| std::env::var(name).ok())
}

fn trusted_key_from(lookup: impl Fn(&str) -> Option<String>) -> Result<[u8; 32], String> {
    let _ = &lookup;
    #[cfg(feature = "update-test-feed")]
    if let Some(hex) = lookup("LINECON_TEST_UPDATE_KEY") {
        return parse_key(&hex).ok_or_else(|| "the update key is not valid".to_string());
    }
    public_key().ok_or_else(|| "this build has no update key".to_string())
}

fn parse_key(hex: &str) -> Option<[u8; 32]> {
    let bytes = decode_hex(hex.trim())?;
    bytes.try_into().ok()
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A version like `1.2.3` or `0.0.1-alpha.12`, ordered as semver orders them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    numbers: [u64; 3],
    pre: Option<(String, u64)>,
}

impl Version {
    /// Development builds do not parse, which leaves them out of updating.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_start_matches('v');
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let mut parts = core.split('.');
        let mut numbers = [0u64; 3];
        for slot in &mut numbers {
            *slot = parts.next()?.parse().ok()?;
        }
        if parts.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => None,
            Some(pre) => {
                let (name, number) = pre.split_once('.')?;
                if name.is_empty() || name == "dev" {
                    return None;
                }
                Some((name.to_string(), number.parse().ok()?))
            }
        };
        Some(Self { numbers, pre })
    }

    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.numbers
            .cmp(&other.numbers)
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // A release outranks its own prereleases.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub notarized: bool,
    pub files: HashMap<String, String>,
}

/// Checks the signature first, so nothing unsigned is even parsed.
pub fn verified_manifest(
    text: &[u8],
    signature: &[u8],
    key: &[u8; 32],
) -> Result<Manifest, String> {
    let key = VerifyingKey::from_bytes(key).map_err(|_| "the built-in update key is invalid")?;
    let signature =
        Signature::from_slice(signature).map_err(|_| "the update signature is malformed")?;
    key.verify(text, &signature)
        .map_err(|_| "the update signature is not valid")?;
    let text = std::str::from_utf8(text).map_err(|_| "the update manifest is not text")?;
    let mut lines = text.lines();
    if lines.next() != Some("linecon-update-1") {
        return Err(
            "this update needs a newer version of linecon0: download it by hand".to_string(),
        );
    }
    let (mut version, mut notarized, mut files) = (None, false, HashMap::new());
    for line in lines {
        match line.split_whitespace().collect::<Vec<_>>()[..] {
            ["version", v] => version = Some(v.to_string()),
            ["notarized", v] => notarized = v == "yes",
            ["file", name, hash] => {
                files.insert(name.to_string(), hash.to_ascii_lowercase());
            }
            _ => {}
        }
    }
    let version = version.ok_or("the update manifest names no version")?;
    Ok(Manifest {
        version,
        notarized,
        files,
    })
}

/// True when a check failed because the release was not trustworthy, as opposed to the
/// network being out of reach. Only the first is worth interrupting someone for.
pub fn is_refusal(error: &str) -> bool {
    error.starts_with("the update signature")
}

/// A newer release this program could move to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub asset: Asset,
    pub url: String,
    pub sha256: String,
    /// False where this platform needs a by-hand download instead, or winget does it.
    pub can_install: bool,
    /// winget installed this copy, so only winget may replace it.
    pub winget: bool,
    pub page: String,
    /// The other Windows program of the same release, installed alongside when it sits
    /// next to this one.
    pub companion: Option<Download>,
}

impl Offer {
    /// The same release, to be had with `winget upgrade` and never installed from here.
    pub(crate) fn left_to_winget(self) -> Self {
        Self {
            can_install: false,
            winget: true,
            ..self
        }
    }
}

/// One more file of a release, with its signed hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub url: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asset {
    Tarball,
    WindowsExe,
    MacApp,
}

/// Which release file replaces this program, and how to install it.
fn this_platform(exe: &Path) -> Option<(String, Asset)> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return None,
    };
    Some(match std::env::consts::OS {
        "linux" => (format!("linecon-linux-{arch}.tar.gz"), Asset::Tarball),
        "windows" => {
            let name = format!("linecon-windows-{arch}.exe");
            match crate::build() {
                crate::Build::Window => (name, Asset::WindowsExe),
                crate::Build::Console => (companion_name(&name), Asset::WindowsExe),
            }
        }
        "macos" if bundle_of(exe).is_some() => {
            (format!("linecon0-macos-{arch}.app.zip"), Asset::MacApp)
        }
        "macos" => (format!("linecon-macos-{arch}-cli.tar.gz"), Asset::Tarball),
        _ => return None,
    })
}

/// The other one of the two Windows programs: `linecon.exe` and `linecon-cli.exe` are a
/// pair, and so are the release's `linecon-windows-x64.exe` and `linecon-windows-x64-cli.exe`.
pub(crate) fn companion_name(name: &str) -> String {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if name[dot + 1..].eq_ignore_ascii_case("exe") => name.split_at(dot),
        _ => (name, ""),
    };
    match stem.strip_suffix("-cli") {
        Some(base) => format!("{base}{extension}"),
        None => format!("{stem}-cli{extension}"),
    }
}

/// Where the other Windows program would be, next to `exe`.
pub(crate) fn companion_path(exe: &Path) -> Option<PathBuf> {
    let name = exe.file_name()?.to_str()?;
    Some(exe.with_file_name(companion_name(name)))
}

/// The .app holding this executable, if there is one.
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    if !dir.ends_with("Contents/MacOS") {
        return None;
    }
    let bundle = dir.parent()?.parent()?;
    bundle
        .extension()
        .is_some_and(|e| e == "app")
        .then(|| bundle.to_path_buf())
}

fn agent() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig};
    // The OS's trust store and proxy settings: client networks often inspect TLS.
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .timeout_connect(Some(Duration::from_secs(15)))
        .user_agent(format!("linecon/{}", linecon_engine::VERSION))
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .new_agent()
}

fn get(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut response = agent
        .get(url)
        .call()
        .map_err(|e| format!("could not reach {url}: {e}"))?;
    response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| format!("could not read {url}: {e}"))
}

/// Looks for an update. `Ok(None)` means this is up to date.
pub fn check(
    api: &str,
    key: &[u8; 32],
    current: &str,
    exe: &Path,
) -> Result<Option<Offer>, String> {
    let current =
        Version::parse(current).ok_or("this is a development build, which does not update")?;
    let (asset_name, asset) = this_platform(exe).ok_or("no updates are built for this platform")?;
    let agent = agent();
    let listing = get(&agent, api, 4 * 1024 * 1024)?;
    let releases: Vec<serde_json::Value> = serde_json::from_slice(&listing)
        .map_err(|e| format!("unexpected reply from GitHub: {e}"))?;
    let asset_url = |release: &serde_json::Value, name: &str| -> Option<String> {
        release["assets"]
            .as_array()?
            .iter()
            .find(|a| a["name"] == name)?["browser_download_url"]
            .as_str()
            .map(str::to_string)
    };
    // Newest first. A stable build ignores prereleases.
    for release in &releases {
        if release["draft"] == true || (release["prerelease"] == true && !current.is_prerelease()) {
            continue;
        }
        let (Some(manifest_url), Some(signature_url)) = (
            asset_url(release, MANIFEST_NAME),
            asset_url(release, SIGNATURE_NAME),
        ) else {
            continue;
        };
        let text = get(&agent, &manifest_url, MAX_MANIFEST)?;
        let signature = get(&agent, &signature_url, MAX_MANIFEST)?;
        let manifest = verified_manifest(&text, &signature, key)?;
        let offered =
            Version::parse(&manifest.version).ok_or("the update names an unusable version")?;
        // From the signed version, as the listing's prerelease flag can be altered in transit
        // or left unset. A stable release may be listed after it.
        if offered.is_prerelease() && !current.is_prerelease() {
            continue;
        }
        if offered <= current {
            return Ok(None);
        }
        let sha256 = manifest
            .files
            .get(&asset_name)
            .ok_or("this release has no build for this platform")?;
        let url = asset_url(release, &asset_name).ok_or("this release is missing its download")?;
        let companion_asset = companion_name(&asset_name);
        let companion = match (
            asset,
            manifest.files.get(&companion_asset),
            asset_url(release, &companion_asset),
        ) {
            (Asset::WindowsExe, Some(sha256), Some(url)) => Some(Download {
                url,
                sha256: sha256.clone(),
            }),
            _ => None,
        };
        return Ok(Some(Offer {
            version: manifest.version.clone(),
            asset,
            url,
            sha256: sha256.clone(),
            can_install: asset != Asset::MacApp || manifest.notarized,
            winget: false,
            page: release_page(release["html_url"].as_str()),
            companion,
        }));
    }
    Ok(None)
}

/// The release notes of one version.
pub fn notes_page(version: &str) -> String {
    format!("https://github.com/tonhe/linecon/releases/tag/v{version}")
}

/// The link comes from an unsigned listing, so it only stands if it is really ours.
fn release_page(url: Option<&str>) -> String {
    url.filter(|u| u.starts_with("https://github.com/tonhe/linecon/releases/"))
        .unwrap_or(RELEASES_PAGE)
        .to_string()
}

pub fn check_github(key: &[u8; 32]) -> Result<Option<Offer>, String> {
    let exe = program_path().map_err(|e| e.to_string())?;
    let offer = check(&feed(), key, linecon_engine::VERSION, &exe)?;
    Ok(offer.map(|offer| match linecon_config::winget_copy() {
        true => offer.left_to_winget(),
        false => offer,
    }))
}

/// How far an install has got, reported while it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Bytes downloaded so far, and of how many when the server said.
    Downloading { done: u64, total: Option<u64> },
    /// Checking what was downloaded against its signed checksum, and trying it.
    Verifying,
}

/// What an install returns when it was cancelled. Nothing was changed.
pub const CANCELLED: &str = "the update was cancelled, and the current version was kept";

/// Lets an install report progress and be stopped part way.
pub struct Watch<'a> {
    /// Checked between chunks of the download, and once more before anything is replaced.
    pub cancel: &'a AtomicBool,
    pub progress: &'a mut dyn FnMut(Progress),
}

impl Watch<'_> {
    fn check(&self) -> Result<(), String> {
        if self.cancel.load(AtomicOrdering::SeqCst) {
            Err(CANCELLED.to_string())
        } else {
            Ok(())
        }
    }
}

/// Downloads a file and checks it against its signed hash. `before` is what earlier files
/// of the same install came to, so progress counts across all of them.
fn download(
    agent: &ureq::Agent,
    url: &str,
    sha256: &str,
    before: u64,
    watch: &mut Watch,
) -> Result<Vec<u8>, String> {
    watch.check()?;
    let mut response = agent
        .get(url)
        .call()
        .map_err(|e| format!("could not reach {url}: {e}"))?;
    let total = response.body().content_length().map(|n| before + n);
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD)
        .reader();
    let mut data = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        watch.check()?;
        let n = reader
            .read(&mut chunk)
            .map_err(|e| format!("could not read {url}: {e}"))?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        (watch.progress)(Progress::Downloading {
            done: before + data.len() as u64,
            total,
        });
    }
    (watch.progress)(Progress::Verifying);
    if encode_hex(&Sha256::digest(&data)) != sha256 {
        return Err(
            "the download does not match its signed checksum, so nothing was installed".to_string(),
        );
    }
    Ok(data)
}

/// Downloads and verifies an update, then installs it over `exe`. On Windows the other
/// program of the pair is updated too when it sits next to `exe`, so the two never
/// differ in version. One that is not there is not added. The app uses [`install_watched`].
#[cfg(test)]
pub fn install(offer: &Offer, exe: &Path) -> Result<(), String> {
    let cancel = AtomicBool::new(false);
    install_watched(
        offer,
        exe,
        &mut Watch {
            cancel: &cancel,
            progress: &mut |_| {},
        },
    )
}

/// [`install`], reporting progress as it goes. Cancelling stops it before anything is
/// replaced, never during, and it returns [`CANCELLED`].
pub fn install_watched(offer: &Offer, exe: &Path, watch: &mut Watch) -> Result<(), String> {
    let agent = agent();
    let data = download(&agent, &offer.url, &offer.sha256, 0, watch)?;
    let companion = match (&offer.companion, companion_path(exe)) {
        (Some(file), Some(path)) if offer.asset == Asset::WindowsExe && path.is_file() => {
            let before = data.len() as u64;
            Some((
                download(&agent, &file.url, &file.sha256, before, watch)?,
                path,
            ))
        }
        _ => None,
    };
    // The last moment to stop: from here the files are being swapped.
    watch.check()?;
    match offer.asset {
        Asset::Tarball => swap_files(&[(&exe_from_tarball(&data)?, exe)], &offer.version),
        Asset::WindowsExe => {
            let mut files = vec![(&data[..], exe)];
            if let Some((data, path)) = &companion {
                files.push((data, path));
            }
            swap_files(&files, &offer.version)
        }
        Asset::MacApp => install_mac_app(&data, exe, &offer.version),
    }
    .map_err(|e| match e.kind() {
        io::ErrorKind::PermissionDenied => {
            "no permission to replace this program: download the update by hand".to_string()
        }
        _ => format!("the update failed, and the current version was kept: {e}"),
    })
}

/// Takes only the `linecon` file from a release archive, by name. Anything else in
/// the archive, such as a path that climbs out of the folder, is never written.
fn exe_from_tarball(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(data));
    let entries = archive
        .entries()
        .map_err(|e| format!("bad update archive: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("bad update archive: {e}"))?;
        let name = entry.path().map_err(|e| e.to_string())?.to_path_buf();
        if name == Path::new("linecon") && entry.header().entry_type().is_file() {
            let mut out = Vec::new();
            entry
                .by_ref()
                .take(MAX_DOWNLOAD)
                .read_to_end(&mut out)
                .map_err(|e| format!("bad update archive: {e}"))?;
            return Ok(out);
        }
    }
    Err("the update archive has no program in it".to_string())
}

pub(crate) fn old_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

/// Every name a replaced program can be moved aside to: [`old_path`], then numbered ones for
/// when a copy that is still running holds the earlier names.
fn old_paths(exe: &Path) -> impl Iterator<Item = PathBuf> {
    let first = old_path(exe);
    let numbered = (2..=9).map({
        let first = first.clone();
        move |n| {
            let mut name = first.clone().into_os_string();
            name.push(n.to_string());
            PathBuf::from(name)
        }
    });
    std::iter::once(first).chain(numbered)
}

/// Where this program was started from. Asking again later gives the wrong answer: once an
/// update has moved the running file aside, the system reports that old copy instead.
pub fn program_path() -> io::Result<PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| std::env::current_exe().ok())
        .clone()
        .ok_or_else(|| io::Error::other("could not tell where this program is"))
}

/// Removes what the last update left behind. A running Windows program cannot delete
/// itself, so this happens at the next start. Right after an update that start is the old
/// program's restart, and the old program is often still closing, so its file cannot be
/// deleted yet either. The removal keeps trying in the background for a while; join the
/// handle to wait for it.
pub fn clean_up_after_update() -> std::thread::JoinHandle<()> {
    let mut leftovers = Vec::new();
    if let Ok(exe) = program_path() {
        leftovers.extend(old_paths(&exe));
        if let Some(other) = companion_path(&exe) {
            leftovers.extend(old_paths(&other));
        }
    }
    std::thread::spawn(move || {
        remove_when_free(leftovers, CLEAN_UP_LIMIT, |path| fs::remove_file(path));
    })
}

/// How long an old program gets to finish closing before its file is left for the next start.
const CLEAN_UP_LIMIT: Duration = Duration::from_secs(30);

/// Removes each path, trying again while one exists and cannot be removed yet, until `limit`
/// has passed. Returns the paths still there.
fn remove_when_free(
    mut paths: Vec<PathBuf>,
    limit: Duration,
    remove: impl Fn(&Path) -> io::Result<()>,
) -> Vec<PathBuf> {
    let started = Instant::now();
    loop {
        paths.retain(|path| match remove(path) {
            Ok(()) => false,
            Err(e) => e.kind() != io::ErrorKind::NotFound,
        });
        if paths.is_empty() || started.elapsed() >= limit {
            return paths;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// How long the new program gets to answer. Windows may hold a freshly downloaded program
/// for a virus scan before it runs at all, which on one cloud desktop took minutes.
const VERSION_CHECK_LIMIT: Duration = Duration::from_secs(120);

fn require_version(program: &Path, version: &str) -> io::Result<()> {
    require_version_within(program, version, VERSION_CHECK_LIMIT)
}

/// Starts `program --version`. A program written a moment ago can fail to start with "text
/// file busy" when another thread forks while the file is still open for writing. That
/// clears within milliseconds, so it is tried again rather than reported as a bad update.
fn is_text_file_busy(e: &io::Error) -> bool {
    cfg!(unix) && e.raw_os_error() == Some(26)
}

fn spawn_version_query(program: &Path) -> io::Result<std::process::Child> {
    let mut attempt = 0;
    loop {
        let spawned = Command::new(program)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn();
        match spawned {
            Err(e) if is_text_file_busy(&e) && attempt < 20 => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

fn require_version_within(program: &Path, version: &str, limit: Duration) -> io::Result<()> {
    let mut child = spawn_version_query(program)?;
    // Read on the side, so a program that writes a lot cannot stall on a full pipe.
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(out) = stdout.as_mut() {
            let _ = out.take(64 * 1024).read_to_string(&mut text);
        }
        text
    });
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other(format!(
                "the new version did not answer within {} seconds, so nothing was changed. \
                 Windows may still be scanning it: try again in a few minutes",
                limit.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let text = reader.join().unwrap_or_default();
    // A whole word: alpha.1 must not pass for alpha.15.
    if status.success() && text.split_whitespace().any(|word| word == version) {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "the new version did not start properly: {}",
            text.trim()
        )))
    }
}

/// Puts new programs in place. Each must run before anything is replaced, and a failed
/// swap puts every old one back.
fn swap_files(files: &[(&[u8], &Path)], version: &str) -> io::Result<()> {
    let staged: Vec<PathBuf> = files
        .iter()
        .map(|(_, exe)| {
            let mut name = exe.file_name().unwrap_or_default().to_os_string();
            name.push(".new");
            exe.with_file_name(name)
        })
        .collect();
    let result = (|| {
        for ((data, _), path) in files.iter().zip(&staged) {
            fs::write(path, data)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
            }
        }
        for path in &staged {
            require_version(path, version)?;
        }
        let mut replaced: Vec<(&Path, PathBuf)> = Vec::new();
        for ((_, exe), new) in files.iter().zip(&staged) {
            match replace(new, exe) {
                Ok(old) => replaced.push((exe, old)),
                Err(e) => {
                    for (exe, old) in replaced.iter().rev() {
                        let _ = fs::remove_file(exe);
                        let _ = fs::rename(old, exe);
                    }
                    return Err(e);
                }
            }
        }
        Ok(())
    })();
    for path in &staged {
        let _ = fs::remove_file(path);
    }
    result
}

/// Moves `exe` aside and `new` into its place, or leaves `exe` as it was. Returns where the
/// old program went.
fn replace(new: &Path, exe: &Path) -> io::Result<PathBuf> {
    // The first name that is free, or can be made free.
    let old = old_paths(exe)
        .find(|old| {
            let _ = fs::remove_file(old);
            // A failed check is not a free name: the file may be held or half deleted.
            matches!(old.try_exists(), Ok(false))
        })
        .unwrap_or_else(|| old_path(exe));
    fs::rename(exe, &old)?;
    if let Err(e) = fs::rename(new, exe) {
        let _ = fs::rename(&old, exe);
        return Err(e);
    }
    Ok(old)
}

#[cfg(target_os = "macos")]
fn install_mac_app(data: &[u8], exe: &Path, version: &str) -> io::Result<()> {
    let bundle =
        bundle_of(exe).ok_or_else(|| io::Error::other("not running from an app bundle"))?;
    let parent = bundle
        .parent()
        .ok_or_else(|| io::Error::other("no folder above the app"))?;
    let work = parent.join(format!(".linecon-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work)?;
    let result = (|| {
        let zip = work.join("update.zip");
        fs::write(&zip, data)?;
        run(Command::new("ditto")
            .args(["-x", "-k"])
            .arg(&zip)
            .arg(&work))?;
        let new_app = work.join("linecon0.app");
        // Gatekeeper's own verdict on the new app, not just ours.
        run(Command::new("spctl")
            .args(["--assess", "--type", "execute"])
            .arg(&new_app))?;
        require_version(&new_app.join("Contents/MacOS/linecon"), version)?;
        let old = work.join("previous.app");
        fs::rename(&bundle, &old)?;
        if let Err(e) = fs::rename(&new_app, &bundle) {
            let _ = fs::rename(&old, &bundle);
            return Err(e);
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&work);
    result
}

#[cfg(target_os = "macos")]
fn run(command: &mut Command) -> io::Result<()> {
    let output = command.output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ))
    }
}

#[cfg(not(target_os = "macos"))]
fn install_mac_app(_: &[u8], _: &Path, _: &str) -> io::Result<()> {
    Err(io::Error::other("app bundles only exist on macOS"))
}

/// Starts the updated program. The caller exits straight after.
pub fn restart(exe: &Path) -> io::Result<()> {
    match bundle_of(exe) {
        Some(bundle) if cfg!(target_os = "macos") => {
            Command::new("open").arg("-n").arg(bundle).spawn()?;
        }
        _ => {
            let mut command = Command::new(exe);
            // A window program's own standard handles can be ones Windows refuses to pass on,
            // which fails the start with "the request is not supported". The new copy needs none.
            command
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // Not tied to this process or its console, which is about to go.
                const DETACHED_PROCESS: u32 = 0x0000_0008;
                const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
                command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
            }
            command.spawn()?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    /// The real program can only be started from a window, so this starts the shell instead,
    /// which exits at once with nothing to read.
    #[cfg(windows)]
    #[test]
    fn restart_starts_a_program_with_nothing_inherited() {
        let shell = std::path::PathBuf::from(std::env::var("ComSpec").unwrap());
        restart(&shell).unwrap();
    }

    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use std::io::Write;
    use std::net::TcpListener;

    const SECRET: [u8; 32] = [7; 32];

    fn key() -> [u8; 32] {
        SigningKey::from_bytes(&SECRET).verifying_key().to_bytes()
    }

    /// Looks names up in a fixed list, so no test sets the process environment.
    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn with_nothing_set_the_feed_and_key_are_the_real_ones() {
        assert_eq!(feed_from(env(&[])), API);
        assert_eq!(trusted_key_from(env(&[])), Ok(public_key().unwrap()));
    }

    #[cfg(not(feature = "update-test-feed"))]
    #[test]
    fn a_release_build_ignores_a_test_feed_and_key() {
        let set = env(&[
            ("LINECON_TEST_UPDATE_FEED", "http://127.0.0.1:1/releases"),
            ("LINECON_TEST_UPDATE_KEY", "00"),
        ]);
        assert_eq!(feed_from(&set), API);
        assert_eq!(trusted_key_from(&set), Ok(public_key().unwrap()));
    }

    #[cfg(feature = "update-test-feed")]
    #[test]
    fn a_test_build_reads_the_feed_and_key_from_its_environment() {
        const HEX: &str = "0101010101010101010101010101010101010101010101010101010101010101";
        let set = env(&[
            (
                "LINECON_TEST_UPDATE_FEED",
                "http://127.0.0.1:1/update/releases",
            ),
            ("LINECON_TEST_UPDATE_KEY", HEX),
        ]);
        assert_eq!(feed_from(&set), "http://127.0.0.1:1/update/releases");
        assert_eq!(trusted_key_from(&set), Ok([1; 32]));
    }

    #[cfg(feature = "update-test-feed")]
    #[test]
    fn a_test_build_refuses_a_bad_key_and_never_falls_back_to_the_real_one() {
        for bad in ["", "zz", "0101", &"0".repeat(66)] {
            let lookup =
                move |name: &str| (name == "LINECON_TEST_UPDATE_KEY").then(|| bad.to_string());
            assert_eq!(
                trusted_key_from(lookup),
                Err("the update key is not valid".to_string()),
                "{bad:?}"
            );
        }
    }

    /// Releases are signed by `openssl`, not by the library that verifies them. A signature it
    /// made once, with a throwaway key, checked on every platform.
    #[test]
    fn a_signature_made_by_openssl_is_accepted() {
        const KEY: &str = "49c968bcc156be7033d29f64496db862eea5a2244bfd8dbeeccbd25af2cd0f10";
        const SIGNATURE: &str = concat!(
            "3b8abaafdd9f9b45bc6d663c728770c7ea438007ff8135ebdb635ceef3e2b28b",
            "3b2205b8e66c50c9daa520f8e36b699a38acffa0ab748f882e9c988fb7e9e308",
        );
        let signature: Vec<u8> = (0..SIGNATURE.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&SIGNATURE[i..i + 2], 16).unwrap())
            .collect();
        let text = b"linecon-update-1\nversion v9.9.9\nnotarized no\n";
        let accepted = verified_manifest(text, &signature, &parse_key(KEY).unwrap()).unwrap();
        assert_eq!(accepted.version, "v9.9.9");
    }

    fn sign(text: &str) -> Vec<u8> {
        SigningKey::from_bytes(&SECRET)
            .sign(text.as_bytes())
            .to_bytes()
            .to_vec()
    }

    fn manifest(version: &str, files: &[(&str, &str)]) -> String {
        let mut text = format!("linecon-update-1\nversion {version}\nnotarized no\n");
        for (name, hash) in files {
            text.push_str(&format!("file {name} {hash}\n"));
        }
        text
    }

    #[test]
    fn versions_order_as_semver() {
        let v = |s| Version::parse(s).unwrap();
        assert!(
            v("0.0.1-alpha.12") > v("0.0.1-alpha.9"),
            "numeric, not text"
        );
        assert!(
            v("0.0.1") > v("0.0.1-alpha.99"),
            "a release outranks its prereleases"
        );
        assert!(v("0.0.2-alpha.1") > v("0.0.1"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert_eq!(v("v0.0.1-alpha.3"), v("0.0.1-alpha.3"));
        assert!(v("0.0.1-alpha.3").is_prerelease() && !v("1.0.0").is_prerelease());
        for bad in ["0.0.1-dev", "", "1.2", "1.2.3.4", "a.b.c", "1.2.3-alpha"] {
            assert!(Version::parse(bad).is_none(), "accepted {bad:?}");
        }
    }

    #[test]
    fn only_a_correctly_signed_manifest_is_believed() {
        let text = manifest("0.0.2", &[("a", "ABCD")]);
        let good = verified_manifest(text.as_bytes(), &sign(&text), &key()).unwrap();
        assert_eq!(good.version, "0.0.2");
        assert_eq!(good.files["a"], "abcd");
        assert!(!good.notarized);

        // A changed hash, which is what an attacker would need.
        let tampered = text.replace("ABCD", "EEEE");
        assert!(verified_manifest(tampered.as_bytes(), &sign(&text), &key()).is_err());
        // A real signature from somebody else's key.
        let other = SigningKey::from_bytes(&[9; 32]).verifying_key().to_bytes();
        assert!(verified_manifest(text.as_bytes(), &sign(&text), &other).is_err());
        assert!(verified_manifest(text.as_bytes(), b"short", &key()).is_err());
        assert!(verified_manifest(text.as_bytes(), &[0; 64], &key()).is_err());
        // Signed, but a format this version does not understand.
        let future = "linecon-update-2\nversion 9.9.9\n";
        assert!(verified_manifest(future.as_bytes(), &sign(future), &key())
            .unwrap_err()
            .contains("by hand"));
    }

    #[test]
    fn this_build_carries_a_usable_key() {
        let key = public_key().expect("a key");
        assert!(VerifyingKey::from_bytes(&key).is_ok());
    }

    #[test]
    fn keys_parse_or_leave_the_feature_off() {
        assert_eq!(parse_key(""), None);
        assert_eq!(parse_key("\n"), None);
        assert_eq!(parse_key("abcd"), None, "too short");
        assert_eq!(parse_key(&"zz".repeat(32)), None);
        assert_eq!(
            parse_key(&format!("{}\n", "ab".repeat(32))),
            Some([0xab; 32])
        );
    }

    fn tarball(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, name, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn archives_yield_only_the_program() {
        let good = tarball(&[("README", b"x"), ("linecon", b"program")]);
        assert_eq!(exe_from_tarball(&good).unwrap(), b"program");
        assert!(exe_from_tarball(&tarball(&[("other", b"x")])).is_err());
        assert!(exe_from_tarball(b"not an archive").is_err());
        // A climbing path, written by hand because the builder refuses to make one.
        let mut header = tar::Header::new_gnu();
        header.set_size(4);
        header.set_mode(0o755);
        header.as_gnu_mut().unwrap().name[..12].copy_from_slice(b"../x/linecon");
        header.set_cksum();
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        builder.append(&header, &b"evil"[..]).unwrap();
        let hostile = builder.into_inner().unwrap().finish().unwrap();
        assert!(
            exe_from_tarball(&hostile).is_err(),
            "took a program from a climbing path"
        );
    }

    /// Serves a whole release, with URLs in the listing that point back at itself.
    fn serve_release(
        version: &str,
        prerelease: bool,
        data: Vec<u8>,
        hash: Option<String>,
        signature: Option<Vec<u8>>,
    ) -> (String, String) {
        let exe = Path::new("/opt/linecon");
        let (asset_name, _) = this_platform(exe).unwrap();
        let hash = hash.unwrap_or_else(|| encode_hex(&Sha256::digest(&data)));
        let text = manifest(version, &[(&asset_name, &hash)]);
        let signature = signature.unwrap_or_else(|| sign(&text));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let listing = serde_json::json!([{
            "draft": false,
            "prerelease": prerelease,
            "html_url": format!("{base}/page"),
            "assets": [
                {"name": MANIFEST_NAME, "browser_download_url": format!("{base}/m")},
                {"name": SIGNATURE_NAME, "browser_download_url": format!("{base}/s")},
                {"name": asset_name, "browser_download_url": format!("{base}/a")},
            ],
        }]);
        let files = vec![
            ("/api".to_string(), listing.to_string().into_bytes()),
            ("/m".to_string(), text.into_bytes()),
            ("/s".to_string(), signature),
            ("/a".to_string(), data),
        ];
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let files = files.clone();
                std::thread::spawn(move || answer(stream, &files));
            }
        });
        (format!("{base}/api"), base)
    }

    /// Serves files at the given paths, and returns the base URL.
    fn serve_files(files: Vec<(String, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let files = files.clone();
                std::thread::spawn(move || answer(stream, &files));
            }
        });
        base
    }

    /// A release also carries a zip for package managers (#6). The updater goes by the exact
    /// name, so it still takes the bare program, even with the zip listed first.
    #[test]
    fn a_zip_in_the_release_is_not_taken_for_the_program() {
        let (name, _) = this_platform(fake_exe()).unwrap();
        let os = std::env::consts::OS;
        let zip = format!("linecon-{os}-x64.zip");
        let text = manifest("0.0.2", &[(&zip, "cc"), (&name, "aa")]);
        let signature = sign(&text);
        let served = serve_files(vec![
            ("/m".to_string(), text.into_bytes()),
            ("/s".to_string(), signature),
        ]);
        let listing = serde_json::json!([{
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": zip, "browser_download_url": format!("{served}/z")},
                {"name": MANIFEST_NAME, "browser_download_url": format!("{served}/m")},
                {"name": SIGNATURE_NAME, "browser_download_url": format!("{served}/s")},
                {"name": name, "browser_download_url": format!("{served}/a")},
            ],
        }])
        .to_string();
        let api = serve_files(vec![("/api".to_string(), listing.into_bytes())]);
        let offer = check(&format!("{api}/api"), &key(), "0.0.1", fake_exe())
            .unwrap()
            .expect("an offer");
        assert_eq!(
            (offer.url, offer.sha256.as_str()),
            (format!("{served}/a"), "aa")
        );
    }

    #[test]
    fn the_two_windows_programs_pair_up_by_name() {
        for (one, other) in [
            ("linecon.exe", "linecon-cli.exe"),
            ("linecon-windows-x64.exe", "linecon-windows-x64-cli.exe"),
            ("linecon-windows-arm64.exe", "linecon-windows-arm64-cli.exe"),
            ("LINECON.EXE", "LINECON-cli.EXE"),
            ("linecon", "linecon-cli"),
        ] {
            assert_eq!(companion_name(one), other);
            assert_eq!(companion_name(other), one);
        }
        assert_eq!(
            companion_path(Path::new("/apps/linecon.exe")),
            Some(PathBuf::from("/apps/linecon-cli.exe"))
        );
    }

    /// A Windows release offers the other program of the pair with its signed hash.
    #[cfg(windows)]
    #[test]
    fn a_windows_offer_carries_the_other_program() {
        let (name, _) = this_platform(fake_exe()).unwrap();
        let other = companion_name(&name);
        let text = manifest("0.0.2", &[(&name, "aa"), (&other, "bb")]);
        let signature = sign(&text);
        let listing = serde_json::json!([{
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": MANIFEST_NAME, "browser_download_url": "{base}/m"},
                {"name": SIGNATURE_NAME, "browser_download_url": "{base}/s"},
                {"name": name, "browser_download_url": "{base}/a"},
                {"name": other, "browser_download_url": "{base}/c"},
            ],
        }])
        .to_string();
        let served = serve_files(vec![
            ("/m".to_string(), text.into_bytes()),
            ("/s".to_string(), signature),
        ]);
        let listing = listing.replace("{base}", &served);
        let api = serve_files(vec![("/api".to_string(), listing.into_bytes())]);
        let offer = check(&format!("{api}/api"), &key(), "0.0.1", fake_exe())
            .unwrap()
            .expect("an offer");
        assert_eq!(offer.sha256, "aa");
        assert_eq!(
            offer.companion,
            Some(Download {
                url: format!("{served}/c"),
                sha256: "bb".to_string()
            })
        );
    }

    fn answer(mut stream: std::net::TcpStream, files: &[(String, Vec<u8>)]) {
        let mut request = Vec::new();
        let mut byte = [0u8; 1];
        while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
            request.push(byte[0]);
        }
        let request = String::from_utf8_lossy(&request).to_string();
        let path = request.split_whitespace().nth(1).unwrap_or("");
        let found = files.iter().find(|(p, _)| p == path);
        let (status, body): (&str, &[u8]) = match found {
            Some((_, body)) => ("200 OK", body),
            None => ("404 Not Found", &[]),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
    }

    fn fake_exe() -> &'static Path {
        Path::new("/opt/linecon")
    }

    /// What a check says about a release signed with some other key.
    pub(crate) fn error_for_a_wrong_key_release() -> String {
        let data = b"x".to_vec();
        let (asset_name, _) = this_platform(fake_exe()).unwrap();
        let hash = encode_hex(&Sha256::digest(&data));
        let text = manifest("0.0.2", &[(&asset_name, &hash)]);
        let other = SigningKey::from_bytes(&[9; 32]);
        let signature = other.sign(text.as_bytes()).to_bytes().to_vec();
        let (api, _) = serve_release("0.0.2", false, data, None, Some(signature));
        check(&api, &key(), "0.0.1", fake_exe()).unwrap_err()
    }

    /// What an install says about an archive that is not the signed one.
    pub(crate) fn error_for_a_tampered_archive() -> String {
        let signed = encode_hex(&Sha256::digest(b"genuine"));
        let (api, _) = serve_release("0.0.2", false, b"tampered".to_vec(), Some(signed), None);
        let offer = check(&api, &key(), "0.0.1", fake_exe())
            .unwrap()
            .expect("an offer");
        install(&offer, fake_exe()).unwrap_err()
    }

    #[test]
    fn a_newer_signed_release_is_offered() {
        let (api, _) = serve_release("0.0.2", false, b"x".to_vec(), None, None);
        let offer = check(&api, &key(), "0.0.1", fake_exe())
            .unwrap()
            .expect("an offer");
        assert_eq!(offer.version, "0.0.2");
        assert!(offer.can_install);
    }

    #[test]
    fn old_and_equal_releases_are_not_offered() {
        for (running, served) in [
            ("0.0.2", "0.0.2"),
            ("0.0.3", "0.0.2"),
            ("0.0.1-alpha.12", "0.0.1-alpha.9"),
        ] {
            let (api, _) = serve_release(served, served.contains('-'), b"x".to_vec(), None, None);
            assert_eq!(
                check(&api, &key(), running, fake_exe()).unwrap(),
                None,
                "{running} offered {served}"
            );
        }
    }

    #[test]
    fn a_stable_build_ignores_prereleases_and_an_alpha_follows_them() {
        let (api, _) = serve_release("9.0.0-alpha.1", true, b"x".to_vec(), None, None);
        assert_eq!(check(&api, &key(), "1.0.0", fake_exe()).unwrap(), None);
        let (api, _) = serve_release("0.0.1-alpha.12", true, b"x".to_vec(), None, None);
        assert!(check(&api, &key(), "0.0.1-alpha.11", fake_exe())
            .unwrap()
            .is_some());
    }

    #[test]
    fn a_stable_build_ignores_a_prerelease_with_its_flag_removed() {
        let (api, _) = serve_release("9.0.0-alpha.1", false, b"x".to_vec(), None, None);
        assert_eq!(check(&api, &key(), "1.0.0", fake_exe()).unwrap(), None);
    }

    /// Releases as GitHub lists them, newest first, none flagged as a prerelease.
    fn serve_releases(versions: &[&str]) -> String {
        let (asset_name, _) = this_platform(fake_exe()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let mut files = Vec::new();
        let mut listing = Vec::new();
        for (i, version) in versions.iter().enumerate() {
            let text = manifest(version, &[(&asset_name, "aa")]);
            files.push((format!("/{i}/s"), sign(&text)));
            files.push((format!("/{i}/m"), text.into_bytes()));
            listing.push(serde_json::json!({
                "draft": false,
                "prerelease": false,
                "assets": [
                    {"name": MANIFEST_NAME, "browser_download_url": format!("{base}/{i}/m")},
                    {"name": SIGNATURE_NAME, "browser_download_url": format!("{base}/{i}/s")},
                    {"name": asset_name, "browser_download_url": format!("{base}/{i}/a")},
                ],
            }));
        }
        let listing = serde_json::Value::from(listing).to_string();
        files.push(("/api".to_string(), listing.into_bytes()));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let files = files.clone();
                std::thread::spawn(move || answer(stream, &files));
            }
        });
        format!("{base}/api")
    }

    #[test]
    fn a_stable_build_finds_the_stable_release_listed_after_a_newer_alpha() {
        let api = serve_releases(&["0.2.0-alpha.1", "0.1.1", "0.1.0"]);
        let offer = check(&api, &key(), "0.1.0", fake_exe()).unwrap();
        assert_eq!(offer.map(|o| o.version), Some("0.1.1".to_string()));
    }

    #[test]
    fn an_alpha_is_offered_the_stable_release_and_then_no_later_alpha() {
        let api = serve_releases(&["0.1.0", "0.0.1-alpha.41"]);
        let offer = check(&api, &key(), "0.0.1-alpha.41", fake_exe()).unwrap();
        assert_eq!(offer.map(|o| o.version), Some("0.1.0".to_string()));
        let api = serve_releases(&["0.1.1-alpha.1", "0.1.0"]);
        assert_eq!(check(&api, &key(), "0.1.0", fake_exe()).unwrap(), None);
    }

    #[test]
    fn the_download_page_can_only_be_our_own() {
        let ours = "https://github.com/tonhe/linecon/releases/tag/v1";
        assert_eq!(release_page(Some(ours)), ours);
        for bad in [
            "https://evil.example/",
            "https://github.com/tonhe/linecon.evil/",
        ] {
            assert_eq!(release_page(Some(bad)), RELEASES_PAGE);
        }
        assert_eq!(release_page(None), RELEASES_PAGE);
    }

    #[test]
    fn whats_new_opens_the_notes_of_that_version() {
        assert_eq!(
            notes_page("0.0.1-alpha.40"),
            "https://github.com/tonhe/linecon/releases/tag/v0.0.1-alpha.40"
        );
    }

    #[test]
    fn a_bad_signature_is_an_error_and_not_an_offer() {
        let (api, _) = serve_release("9.9.9", false, b"x".to_vec(), None, Some(vec![0; 64]));
        assert!(check(&api, &key(), "0.0.1", fake_exe())
            .unwrap_err()
            .contains("signature"));
    }

    #[test]
    fn development_builds_do_not_update() {
        let (api, _) = serve_release("9.9.9", false, b"x".to_vec(), None, None);
        assert!(check(&api, &key(), "0.0.1-dev", fake_exe())
            .unwrap_err()
            .contains("development"));
    }

    /// A copy started before the last update is still running from `linecon.exe.old`.
    #[cfg(windows)]
    #[test]
    fn a_running_old_copy_does_not_stop_the_update() {
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(format!("linecon-held-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("linecon.exe");
        let new = dir.join("linecon.exe.new");
        fs::write(&exe, b"installed").unwrap();
        fs::write(&new, b"update").unwrap();
        // The command prompt stands in for that copy. It waits for input until it is killed.
        let held = old_path(&exe);
        fs::copy(std::env::var_os("ComSpec").unwrap(), &held).unwrap();
        let mut running = Command::new(&held)
            .args(["/d", "/q", "/k"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        let result = replace(&new, &exe);
        let still_running = running.try_wait().unwrap().is_none();
        let _ = running.kill();
        let _ = running.wait();

        assert!(still_running);
        assert_ne!(result.unwrap(), held);
        assert_eq!(fs::read(&exe).unwrap(), b"update");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    mod replacing {
        use super::*;

        fn script(version: &str) -> Vec<u8> {
            format!("#!/bin/sh\necho linecon {version}\n").into_bytes()
        }

        fn installed(name: &str, version: &str) -> PathBuf {
            let dir =
                std::env::temp_dir().join(format!("linecon-up-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let exe = dir.join("linecon");
            fs::write(&exe, script(version)).unwrap();
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
            exe
        }

        /// Windows keeps the file of a program that is still running, such as a second copy
        /// started before the last update. A folder stands in for it here: neither can be
        /// removed or renamed over.
        #[test]
        fn an_old_copy_that_cannot_be_removed_does_not_stop_the_update() {
            let exe = installed("held", "0.0.1");
            let held = old_path(&exe);
            fs::create_dir(&held).unwrap();
            fs::write(held.join("held"), b"in use").unwrap();
            let new = exe.with_file_name("linecon.new");
            fs::write(&new, script("0.0.2")).unwrap();

            replace(&new, &exe).unwrap();

            assert_eq!(fs::read(&exe).unwrap(), script("0.0.2"));
            let _ = fs::remove_dir_all(exe.parent().unwrap());
        }

        /// A Windows update offer for `program`, with `other` as the second program.
        fn pair_offer(program: &[u8], other: &[u8]) -> Offer {
            let hash = |data: &[u8]| encode_hex(&Sha256::digest(data));
            let base = serve_files(vec![
                ("/a".to_string(), program.to_vec()),
                ("/c".to_string(), other.to_vec()),
            ]);
            Offer {
                version: "0.0.2".to_string(),
                asset: Asset::WindowsExe,
                url: format!("{base}/a"),
                sha256: hash(program),
                can_install: true,
                winget: false,
                page: String::new(),
                companion: Some(Download {
                    url: format!("{base}/c"),
                    sha256: hash(other),
                }),
            }
        }

        fn with_companion(exe: &Path, version: &str) -> PathBuf {
            let other = companion_path(exe).unwrap();
            fs::copy(exe, &other).unwrap();
            fs::write(&other, script(version)).unwrap();
            other
        }

        /// Cancelling part way through the download stops it there and replaces nothing
        /// (#158).
        #[test]
        fn a_cancelled_install_changes_nothing() {
            let exe = installed("cancel", "0.0.1");
            // Large enough to arrive in many chunks.
            let mut program = script("0.0.2");
            program.resize(4 * 1024 * 1024, b'#');
            let mut offer = pair_offer(&program, &[]);
            offer.companion = None;
            let cancel = AtomicBool::new(false);
            let mut seen = Vec::new();
            let result = install_watched(
                &offer,
                &exe,
                &mut Watch {
                    cancel: &cancel,
                    progress: &mut |p| {
                        seen.push(p);
                        if matches!(p, Progress::Downloading { done, .. } if done > 256 * 1024) {
                            cancel.store(true, AtomicOrdering::SeqCst);
                        }
                    },
                },
            );
            assert_eq!(result, Err(CANCELLED.to_string()));
            assert_eq!(run_version(&exe), "linecon 0.0.1");
            assert!(!old_path(&exe).exists());
            assert!(!seen.contains(&Progress::Verifying), "{seen:?}");
            let Some(Progress::Downloading { done, total }) = seen.last().copied() else {
                panic!("no progress: {seen:?}");
            };
            assert!(done < program.len() as u64, "it read to the end");
            assert_eq!(total, Some(program.len() as u64));
        }

        /// The download reports how far it has got across both programs, then verifies.
        #[test]
        fn an_install_reports_its_progress() {
            let exe = installed("progress", "0.0.1");
            with_companion(&exe, "0.0.1");
            let (program, other) = (script("0.0.2"), script("0.0.2"));
            let offer = pair_offer(&program, &other);
            let both = (program.len() + other.len()) as u64;
            let cancel = AtomicBool::new(false);
            let mut seen = Vec::new();
            retry(|| {
                seen.clear();
                install_watched(
                    &offer,
                    &exe,
                    &mut Watch {
                        cancel: &cancel,
                        progress: &mut |p| seen.push(p),
                    },
                )
            })
            .unwrap();
            assert_eq!(seen.last(), Some(&Progress::Verifying));
            assert!(seen.contains(&Progress::Downloading {
                done: both,
                total: Some(both)
            }));
        }

        /// Both Windows programs move to the new version together (#462).
        #[test]
        fn an_update_replaces_the_program_next_to_this_one_too() {
            let exe = installed("pair", "0.0.1");
            let other = with_companion(&exe, "0.0.1");
            let offer = pair_offer(&script("0.0.2"), &script("0.0.2"));
            retry(|| install(&offer, &exe)).unwrap();
            assert_eq!(run_version(&exe), "linecon 0.0.2");
            assert_eq!(run_version(&other), "linecon 0.0.2");
            assert_eq!(run_version(&old_path(&other)), "linecon 0.0.1");
        }

        /// Someone who kept only one of the two programs is not handed the other.
        #[test]
        fn an_update_does_not_add_the_other_program() {
            let exe = installed("single", "0.0.1");
            let offer = pair_offer(&script("0.0.2"), &script("0.0.2"));
            retry(|| install(&offer, &exe)).unwrap();
            assert_eq!(run_version(&exe), "linecon 0.0.2");
            assert!(!companion_path(&exe).unwrap().exists());
        }

        /// When either new program fails to start, neither is replaced.
        #[test]
        fn a_bad_second_program_changes_neither() {
            let exe = installed("pairbad", "0.0.1");
            let other = with_companion(&exe, "0.0.1");
            let offer = pair_offer(&script("0.0.2"), b"#!/bin/sh\nexit 3\n");
            assert!(install(&offer, &exe).is_err());
            assert_eq!(run_version(&exe), "linecon 0.0.1");
            assert_eq!(run_version(&other), "linecon 0.0.1");
            assert!(!old_path(&exe).exists() && !old_path(&other).exists());
            let names: Vec<_> = fs::read_dir(exe.parent().unwrap())
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .collect();
            assert_eq!(names.len(), 2, "left behind: {names:?}");
        }

        /// A second program that is not the signed one stops the whole update.
        #[test]
        fn a_tampered_second_program_changes_neither() {
            let exe = installed("pairhash", "0.0.1");
            let other = with_companion(&exe, "0.0.1");
            let mut offer = pair_offer(&script("0.0.2"), &script("0.0.2"));
            offer.companion.as_mut().unwrap().sha256 = "ab".repeat(32);
            let error = install(&offer, &exe).unwrap_err();
            assert!(error.contains("signed checksum"), "{error}");
            assert_eq!(run_version(&exe), "linecon 0.0.1");
            assert_eq!(run_version(&other), "linecon 0.0.1");
        }

        /// A program that never answers is given up on, and nothing is replaced.
        #[test]
        fn a_new_version_that_never_answers_is_given_up_on() {
            let exe = installed("hangs", "1.0.0");
            let stuck = exe.with_file_name("stuck");
            fs::write(&stuck, "#!/bin/sh\nsleep 30\n").unwrap();
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&stuck, fs::Permissions::from_mode(0o755)).unwrap();
            let started = std::time::Instant::now();
            let error =
                require_version_within(&stuck, "1.0.0", Duration::from_millis(500)).unwrap_err();
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(error.to_string().contains("did not answer"), "{error}");
            assert!(require_version_within(&exe, "1.0.0", Duration::from_secs(10)).is_ok());
        }

        /// A program written a moment ago must start even while other threads are forking:
        /// a fork that lands while the file is still open for writing makes the start fail
        /// with "text file busy", which is no reason to refuse an update.
        #[test]
        fn a_program_just_written_starts_while_other_threads_fork() {
            use std::sync::atomic::{AtomicBool, Ordering};
            let stop = std::sync::Arc::new(AtomicBool::new(false));
            let forkers: Vec<_> = (0..4)
                .map(|_| {
                    let stop = stop.clone();
                    std::thread::spawn(move || {
                        while !stop.load(Ordering::Relaxed) {
                            let _ = Command::new("true").status();
                        }
                    })
                })
                .collect();
            let mut failed = Vec::new();
            for round in 0..60 {
                let exe = installed(&format!("forked-{round}"), "1.0.0");
                if let Err(e) = require_version_within(&exe, "1.0.0", Duration::from_secs(10)) {
                    failed.push(e.to_string());
                }
                let _ = fs::remove_dir_all(exe.parent().unwrap());
            }
            stop.store(true, Ordering::Relaxed);
            for f in forkers {
                f.join().unwrap();
            }
            assert!(
                failed.is_empty(),
                "{} of 60 failed: {:?}",
                failed.len(),
                failed.first()
            );
        }

        /// What Restart relies on: the path it runs must be the new program, not the old copy.
        #[test]
        fn the_program_path_survives_the_file_being_moved() {
            let first = program_path().unwrap();
            assert_eq!(program_path().unwrap(), first);
        }

        /// Runs `exe --version`. A script the test just wrote can fail to start with "text
        /// file busy" while another test thread forks, so it starts the way the updater
        /// does, trying again on that one error only.
        fn run_version(exe: &Path) -> String {
            let child = spawn_version_query(exe).unwrap();
            String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout)
                .trim()
                .to_string()
        }

        /// A script still open for writing somewhere (a forked child holding the handle
        /// until it execs) is waited out rather than failing the check.
        #[test]
        fn run_version_waits_out_a_file_still_open_for_writing() {
            let exe = installed("busy", "0.0.1");
            let held = fs::OpenOptions::new().append(true).open(&exe).unwrap();
            let release = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(held);
            });
            assert_eq!(run_version(&exe), "linecon 0.0.1");
            release.join().unwrap();
        }

        /// A file that was just written and made executable can briefly fail to start
        /// with "text file busy" while another test forks, which is not what is under test.
        fn retry<T>(mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
            let mut last = Err(String::new());
            for _ in 0..5 {
                last = f();
                match &last {
                    Err(e) if e.contains("busy") || e.contains("26") => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    _ => return last,
                }
            }
            last
        }

        #[test]
        fn a_real_update_replaces_the_program_end_to_end() {
            let exe = installed("good", "0.0.1");
            let data = tarball(&[("linecon", &script("0.0.2"))]);
            let (api, _) = serve_release("0.0.2", false, data, None, None);
            let offer = check(&api, &key(), "0.0.1", &exe)
                .unwrap()
                .expect("an offer");
            retry(|| install(&offer, &exe)).unwrap();
            assert_eq!(run_version(&exe), "linecon 0.0.2");
            assert_eq!(
                run_version(&old_path(&exe)),
                "linecon 0.0.1",
                "the old copy stays until next start"
            );
            let leftovers: Vec<_> = fs::read_dir(exe.parent().unwrap())
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .collect();
            assert_eq!(leftovers.len(), 2, "{leftovers:?}");
        }

        #[test]
        fn a_download_that_differs_from_the_signed_hash_installs_nothing() {
            let exe = installed("hash", "0.0.1");
            let data = tarball(&[("linecon", &script("0.0.2"))]);
            let (api, _) = serve_release("0.0.2", false, data, Some("ab".repeat(32)), None);
            let offer = check(&api, &key(), "0.0.1", &exe)
                .unwrap()
                .expect("an offer");
            assert!(install(&offer, &exe).unwrap_err().contains("checksum"));
            assert_eq!(run_version(&exe), "linecon 0.0.1");
            assert!(!old_path(&exe).exists());
        }

        /// Nothing about the install folder changes when an update is refused.
        fn assert_untouched(exe: &Path) {
            assert_eq!(run_version(exe), "linecon 0.0.1");
            let names: Vec<_> = fs::read_dir(exe.parent().unwrap())
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .collect();
            assert_eq!(names.len(), 1, "left behind: {names:?}");
        }

        /// A release signed with some other key, even a real one, is refused at the check,
        /// so there is no offer to install and nothing is downloaded.
        #[test]
        fn a_release_signed_with_the_wrong_key_is_refused_and_nothing_changes() {
            let exe = installed("wrongkey", "0.0.1");
            let data = tarball(&[("linecon", &script("0.0.2"))]);
            let (asset_name, _) = this_platform(&exe).unwrap();
            let hash = encode_hex(&Sha256::digest(&data));
            let text = manifest("0.0.2", &[(&asset_name, &hash)]);
            let other = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
            let signature = other.sign(text.as_bytes()).to_bytes().to_vec();
            let (api, _) = serve_release("0.0.2", false, data, None, Some(signature));
            let error = check(&api, &key(), "0.0.1", &exe).unwrap_err();
            assert!(error.contains("signature is not valid"), "{error}");
            assert_untouched(&exe);
        }

        /// The manifest and its signature are genuine, but the archive is not the one that
        /// was signed. Installing refuses it before anything is written.
        #[test]
        fn a_tampered_archive_is_refused_and_nothing_changes() {
            let exe = installed("tampered", "0.0.1");
            let genuine = tarball(&[("linecon", &script("0.0.2"))]);
            let signed_hash = encode_hex(&Sha256::digest(&genuine));
            let tampered = tarball(&[("linecon", &script("6.6.6"))]);
            let (api, _) = serve_release("0.0.2", false, tampered, Some(signed_hash), None);
            let offer = check(&api, &key(), "0.0.1", &exe)
                .unwrap()
                .expect("an offer");
            let error = install(&offer, &exe).unwrap_err();
            assert!(error.contains("signed checksum"), "{error}");
            assert_untouched(&exe);
        }

        #[test]
        fn a_new_version_that_does_not_run_changes_nothing() {
            let exe = installed("broken", "0.0.1");
            for program in [
                b"#!/bin/sh\nexit 3\n".to_vec(),
                script("0.0.9"),
                b"not a program".to_vec(),
            ] {
                let data = tarball(&[("linecon", &program)]);
                let (api, _) = serve_release("0.0.2", false, data, None, None);
                let offer = check(&api, &key(), "0.0.1", &exe)
                    .unwrap()
                    .expect("an offer");
                assert!(install(&offer, &exe).is_err());
                assert_eq!(run_version(&exe), "linecon 0.0.1");
                assert!(!old_path(&exe).exists());
            }
        }

        #[test]
        fn a_read_only_install_says_to_download_by_hand() {
            use std::os::unix::fs::PermissionsExt;
            if unsafe { libc::geteuid() } == 0 {
                return; // root can write anywhere
            }
            let exe = installed("readonly", "0.0.1");
            let dir = exe.parent().unwrap().to_path_buf();
            let data = tarball(&[("linecon", &script("0.0.2"))]);
            let (api, _) = serve_release("0.0.2", false, data, None, None);
            let offer = check(&api, &key(), "0.0.1", &exe)
                .unwrap()
                .expect("an offer");
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
            let error = install(&offer, &exe).unwrap_err();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(error.contains("by hand"), "{error}");
            assert_eq!(run_version(&exe), "linecon 0.0.1");
        }
    }

    /// Signs `dist` with a fresh key through the release script, and returns the manifest this
    /// program accepts from it.
    #[cfg(target_os = "linux")]
    fn signed_by_the_release_script(dir: &Path, dist: &Path) -> Manifest {
        let key_file = dir.join("key.pem");
        let made = Command::new("openssl")
            .args(["genpkey", "-algorithm", "ed25519", "-out"])
            .arg(&key_file)
            .status()
            .unwrap();
        assert!(made.success());
        let public = Command::new("openssl")
            .args(["pkey", "-pubout", "-outform", "DER", "-in"])
            .arg(&key_file)
            .output()
            .unwrap()
            .stdout;
        let public: [u8; 32] = public[public.len() - 32..].try_into().unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/sign-update.sh");
        let signed = Command::new("sh")
            .arg(script)
            .arg(dist)
            .args(["v0.0.2-alpha.3", "yes"])
            .env("UPDATE_SIGNING_KEY", fs::read_to_string(&key_file).unwrap())
            .status()
            .unwrap();
        assert!(signed.success());
        let text = fs::read(dist.join(MANIFEST_NAME)).unwrap();
        let signature = fs::read(dist.join(SIGNATURE_NAME)).unwrap();
        verified_manifest(&text, &signature, &public).unwrap()
    }

    /// The release job's script and this program must agree on the format and signature.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_release_signing_script_produces_what_this_program_accepts() {
        let dir = std::env::temp_dir().join(format!("linecon-sign-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let dist = dir.join("dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(dist.join("linecon-linux-x64.tar.gz"), b"payload").unwrap();
        let manifest = signed_by_the_release_script(&dir, &dist);
        assert_eq!(manifest.version, "0.0.2-alpha.3", "the tag's v is dropped");
        assert!(manifest.notarized);
        assert_eq!(
            manifest.files["linecon-linux-x64.tar.gz"],
            encode_hex(&Sha256::digest(b"payload"))
        );
        assert_eq!(manifest.files.len(), 1, "the manifest does not list itself");
        let _ = fs::remove_dir_all(&dir);
    }

    /// On Windows the release folder's path has backslashes, which `sha256sum` escapes by
    /// putting a backslash in front of the hash it prints.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_release_signing_script_hashes_files_in_a_folder_with_a_backslash() {
        let dir = std::env::temp_dir().join(format!("linecon-sign-bs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let dist = dir.join("C:\\work\\dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(dist.join("linecon-windows-x64.zip"), b"payload").unwrap();
        let manifest = signed_by_the_release_script(&dir, &dist);
        assert_eq!(
            manifest.files["linecon-windows-x64.zip"],
            encode_hex(&Sha256::digest(b"payload"))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A file still in use, like an old program that is closing, is removed once it is free.
    #[test]
    fn leftovers_in_use_are_removed_once_free() {
        let tries = std::cell::Cell::new(0);
        let left = remove_when_free(
            vec![
                PathBuf::from("linecon.exe.old"),
                PathBuf::from("linecon-cli.exe.old"),
            ],
            Duration::from_secs(10),
            |path| {
                if path == Path::new("linecon.exe.old") {
                    tries.set(tries.get() + 1);
                    if tries.get() < 4 {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                }
                Ok(())
            },
        );
        assert!(left.is_empty(), "{left:?}");
        assert_eq!(tries.get(), 4);
    }

    #[test]
    fn leftovers_never_freed_are_left_after_the_limit() {
        let started = Instant::now();
        let left = remove_when_free(
            vec![PathBuf::from("linecon.exe.old"), PathBuf::from("gone.old")],
            Duration::from_millis(300),
            |path| {
                if path == Path::new("gone.old") {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    Err(io::ErrorKind::PermissionDenied.into())
                }
            },
        );
        assert_eq!(left, vec![PathBuf::from("linecon.exe.old")]);
        assert!(started.elapsed() >= Duration::from_millis(300));
    }

    #[test]
    fn bundles_are_recognised() {
        assert_eq!(
            bundle_of(Path::new(
                "/Applications/linecon0.app/Contents/MacOS/linecon"
            )),
            Some(PathBuf::from("/Applications/linecon0.app"))
        );
        assert_eq!(bundle_of(Path::new("/usr/local/bin/linecon")), None);
        assert_eq!(bundle_of(Path::new("/opt/Contents/MacOS/linecon")), None);
    }

    /// Needs the network and an older release's binary: set LINECON_OLD_RELEASE to its path and
    /// run with `--ignored`. Updates a copy of it from the real GitHub release, with the built-in
    /// key, and checks the swap left the new version in place and the old one beside it.
    #[test]
    #[ignore = "needs the network and LINECON_OLD_RELEASE"]
    fn a_real_release_updates_an_older_copy_in_place() {
        let old = std::env::var("LINECON_OLD_RELEASE").expect("LINECON_OLD_RELEASE");
        let old_version =
            String::from_utf8(Command::new(&old).arg("--version").output().unwrap().stdout)
                .unwrap();
        let old_version = old_version.split_whitespace().nth(1).unwrap().to_string();
        let dir = std::env::temp_dir().join(format!("linecon-real-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("linecon");
        fs::copy(&old, &exe).unwrap();
        let key = public_key().expect("built-in key");
        let offer = check(API, &key, &old_version, &exe)
            .unwrap()
            .expect("a newer release than the old copy");
        install(&offer, &exe).unwrap();
        let shown = |p: &Path| {
            String::from_utf8(Command::new(p).arg("--version").output().unwrap().stdout).unwrap()
        };
        assert!(shown(&exe).contains(&offer.version), "{}", shown(&exe));
        assert!(shown(&old_path(&exe)).contains(&old_version));
        assert!(!dir.join("linecon.new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Same setup as above. The real release, checked with a key that did not sign it, must be
    /// refused, and a real download whose checksum does not match must install nothing.
    #[test]
    #[ignore = "needs the network and LINECON_OLD_RELEASE"]
    fn a_real_release_is_refused_with_the_wrong_key_or_a_wrong_checksum() {
        let old = std::env::var("LINECON_OLD_RELEASE").expect("LINECON_OLD_RELEASE");
        let version = |p: &Path| {
            let out = Command::new(p).arg("--version").output().unwrap().stdout;
            String::from_utf8(out).unwrap()
        };
        let old_version = version(Path::new(&old))
            .split_whitespace()
            .nth(1)
            .unwrap()
            .to_string();
        let dir = std::env::temp_dir().join(format!("linecon-refuse-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("linecon");
        fs::copy(&old, &exe).unwrap();
        let before = fs::read(&exe).unwrap();

        let mut wrong = public_key().expect("built-in key");
        wrong[0] ^= 1;
        let refused = check(API, &wrong, &old_version, &exe);
        assert!(
            refused.is_err(),
            "a wrong key must refuse the release: {refused:?}"
        );

        let key = public_key().unwrap();
        let mut offer = check(API, &key, &old_version, &exe)
            .unwrap()
            .expect("newer release");
        offer.sha256 = "0".repeat(64);
        let err = install(&offer, &exe).unwrap_err();
        assert!(err.contains("checksum"), "{err}");

        assert_eq!(fs::read(&exe).unwrap(), before);
        assert!(!old_path(&exe).exists());
        assert!(!dir.join("linecon.new").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
