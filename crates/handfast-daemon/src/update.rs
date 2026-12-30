//! Verified self-update.
//!
//! [`Updater::check`] reads the latest GitHub release and compares its `vX.Y.Z`
//! tag with this build's version. [`Updater::apply`] downloads the matching
//! release asset (the Windows `.msi` installer for Windows desktop installs or
//! the portable binary for bare CLI/Linux installs), verifies it against
//! `SHA256SUMS` and, on Windows, Authenticode, then either launches the
//! detached MSI upgrade or replaces the running executable with a rename pair.
//! A leftover `.old` is removed on the next start. On Unix the same-release
//! SHA-256 over host-allowlisted HTTPS is the whole check.
//!
//! The network, signature check, and MSI launch sit behind [`ReleaseSource`],
//! [`SignatureVerifier`], and [`MsiLauncher`], so the tests never touch a real
//! release or spawn `msiexec.exe`.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::ResponseExt;

use crate::control::ControlError;
use crate::service::{DaemonControl, Service, STOP_TIMEOUT};

#[cfg(not(windows))]
mod unix;
#[cfg(windows)]
mod windows;

/// The repository the updater reads releases from.
pub const REPO: &str = "mheci/handfast";

/// The checksum file published beside the portable assets.
pub const SUMS_ASSET: &str = "SHA256SUMS";

/// Largest accepted asset download.
pub const MAX_ASSET_BYTES: u64 = 128 * 1024 * 1024;

/// Deadline for one release request or asset download.
pub const UPDATE_TIMEOUT: Duration = Duration::from_secs(120);

/// Hosts an update may be fetched from. Every initial URL and every redirect
/// hop is checked against this exact list before the request is sent.
pub const ALLOWED_HOSTS: &[&str] = &[
    "github.com",
    "api.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Maximum number of validated HTTPS redirect hops followed per request.
const MAX_REDIRECTS: usize = 5;

const RENAME_ATTEMPTS: u32 = 3;
const RENAME_DELAY: Duration = Duration::from_millis(200);
const STOP_POLL: Duration = Duration::from_millis(100);

/// A release version, compared by its numeric triple only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    /// Parse a `vX.Y.Z` tag. A `-` or `+` suffix is dropped, so
    /// `v0.3.0-alpha` parses as `0.3.0`.
    ///
    /// # Errors
    ///
    /// Fails when the tag does not carry three numeric components.
    pub fn parse_tag(tag: &str) -> Result<Self, UpdateError> {
        let text = tag.strip_prefix('v').unwrap_or(tag);
        let numeric = text.split(['-', '+']).next().unwrap_or_default();
        let mut parts = numeric.split('.');
        let major = parse_component(parts.next(), tag)?;
        let minor = parse_component(parts.next(), tag)?;
        let patch = parse_component(parts.next(), tag)?;
        if parts.next().is_some() {
            return Err(UpdateError::Version(tag.to_string()));
        }
        Ok(Self {
            major,
            minor,
            patch,
        })
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

fn parse_component(part: Option<&str>, tag: &str) -> Result<u64, UpdateError> {
    part.and_then(|part| part.parse().ok())
        .ok_or_else(|| UpdateError::Version(tag.to_string()))
}

/// This build's version, from the package metadata.
#[must_use]
pub fn current_version() -> Version {
    Version::parse_tag(env!("CARGO_PKG_VERSION")).unwrap_or(Version {
        major: 0,
        minor: 0,
        patch: 0,
    })
}

/// The release asset name for a target triple, with the platform's exe suffix.
#[must_use]
pub fn asset_name(target: &str) -> String {
    format!("handfast-{target}{}", std::env::consts::EXE_SUFFIX)
}

/// The Windows MSI installer asset name for `version`.
#[must_use]
pub fn msi_asset_name(version: Version) -> String {
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    format!("handfast-{version}-{arch}.msi")
}

/// Return `true` when `asset_name` is a Windows Installer `.msi` package.
#[must_use]
pub fn is_msi_asset(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"))
}

/// Select the release asset for the running executable and report whether both
/// the asset and [`SUMS_ASSET`] exist in `release`.
///
/// On Windows, unified or split WinUI desktop installations always target the
/// per-user `.msi` package so `Handfast.exe`, `handfast_daemon.dll`, and the
/// Windows App SDK stay in sync. Headless CLI installs prefer the target
/// `.exe` asset when published and fall back to the `.msi` installer when only
/// the MSI is attached to the release.
///
/// # Errors
///
/// Fails when `release.tag` is not a valid `vX.Y.Z` version.
pub fn select_asset_for_release(
    release: &Release,
    exe: &Path,
) -> Result<(String, bool), UpdateError> {
    let version = release.version()?;
    let target_asset = asset_name(env!("HANDFAST_TARGET"));
    let has_sums = release.asset(SUMS_ASSET).is_some();

    #[cfg(windows)]
    let chosen = {
        let layout = crate::install_layout::InstallLayout::resolve_from(exe);
        let msi = msi_asset_name(version);
        if layout.kind != crate::install_layout::InstallKind::Headless {
            msi
        } else if release.asset(&target_asset).is_some() {
            target_asset
        } else if release.asset(&msi).is_some() {
            msi
        } else {
            target_asset
        }
    };

    #[cfg(not(windows))]
    let chosen = {
        let _ = (version, exe);
        target_asset
    };

    let available = release.asset(&chosen).is_some() && has_sums;
    Ok((chosen, available))
}

/// One downloadable file in a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    /// File name, as the release publishes it.
    pub name: String,
    /// HTTPS download URL.
    pub url: String,
}

/// The latest published release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The `vX.Y.Z` tag.
    pub tag: String,
    pub assets: Vec<Asset>,
}

impl Release {
    /// Find one asset by its exact file name.
    #[must_use]
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }

    /// Parse the tag into a version.
    ///
    /// # Errors
    ///
    /// Fails when the tag is not `vX.Y.Z`.
    pub fn version(&self) -> Result<Version, UpdateError> {
        Version::parse_tag(&self.tag)
    }
}

/// Where releases and their bytes come from.
pub trait ReleaseSource {
    /// Read the latest release.
    ///
    /// # Errors
    ///
    /// Fails on a transport error or a body that is not a release.
    fn latest_release(&self) -> Result<Release, UpdateError>;

    /// Stream one asset into `sink` and return the byte count.
    ///
    /// # Errors
    ///
    /// Fails on a transport error, a refused URL or a body over
    /// [`MAX_ASSET_BYTES`].
    fn download(&self, url: &str, sink: &mut dyn Write) -> Result<u64, UpdateError>;
}

/// The real release source, over HTTPS to GitHub.
pub struct GitHub {
    agent: ureq::Agent,
}

impl GitHub {
    #[must_use]
    pub fn new() -> Self {
        #[allow(deprecated)]
        let crypto = std::sync::Arc::new(rustls::crypto::ring::default_provider());
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(crypto)
            .build();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(UPDATE_TIMEOUT))
            .max_redirects(0)
            .http_status_as_error(false)
            .tls_config(tls)
            .user_agent(concat!("handfast/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: config.into(),
        }
    }

    /// Perform a GET request while validating every redirect hop against
    /// [`check_url`] *before* following it.
    fn get_validated(
        &self,
        initial_url: &str,
        accept: Option<&str>,
    ) -> Result<ureq::http::Response<ureq::Body>, UpdateError> {
        let mut current = initial_url.to_string();
        for _ in 0..=MAX_REDIRECTS {
            check_url(&current)?;
            let mut request = self.agent.get(&current);
            if let Some(header) = accept {
                request = request.header("Accept", header);
            }
            let response = request.call().map_err(http_error)?;
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let Some(location) = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                else {
                    return Err(UpdateError::Http(format!(
                        "redirect {status} missing Location header"
                    )));
                };
                current = resolve_redirect(&current, location)?;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(UpdateError::Http(format!("http status {status}")));
            }
            check_url(&response.get_uri().to_string())?;
            return Ok(response);
        }
        Err(UpdateError::Http("too many redirects".to_string()))
    }
}

fn resolve_redirect(base: &str, location: &str) -> Result<String, UpdateError> {
    if location.starts_with("//") {
        return Err(UpdateError::Url(format!(
            "protocol-relative redirect rejected: {location}"
        )));
    }
    if location.starts_with("https://") || location.starts_with("http://") {
        check_url(location)?;
        return Ok(location.to_string());
    }
    if location.starts_with('/') {
        let Some(rest) = base.strip_prefix("https://") else {
            return Err(UpdateError::Url(format!("{base} is not https")));
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let resolved = format!("https://{authority}{location}");
        check_url(&resolved)?;
        return Ok(resolved);
    }
    Err(UpdateError::Url(format!(
        "unsupported redirect target {location}"
    )))
}

impl Default for GitHub {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: String,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Deserialize)]
struct AssetJson {
    name: String,
    browser_download_url: String,
}

impl ReleaseSource for GitHub {
    fn latest_release(&self) -> Result<Release, UpdateError> {
        let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
        let mut response = self.get_validated(&url, Some("application/vnd.github+json"))?;
        let body = response.body_mut().read_to_string().map_err(http_error)?;
        let release: ReleaseJson = serde_json::from_str(&body)?;
        Ok(Release {
            tag: release.tag_name,
            assets: release
                .assets
                .into_iter()
                .map(|asset| Asset {
                    name: asset.name,
                    url: asset.browser_download_url,
                })
                .collect(),
        })
    }

    fn download(&self, url: &str, sink: &mut dyn Write) -> Result<u64, UpdateError> {
        let response = self.get_validated(url, None)?;
        let mut body = response.into_body();
        let mut reader = body.as_reader().take(MAX_ASSET_BYTES + 1);
        let written = io::copy(&mut reader, &mut *sink)?;
        if written > MAX_ASSET_BYTES {
            return Err(UpdateError::TooLarge(MAX_ASSET_BYTES));
        }
        Ok(written)
    }
}

fn http_error(error: ureq::Error) -> UpdateError {
    UpdateError::Http(error.to_string())
}

/// Checks the downloaded file's platform signature.
pub trait SignatureVerifier {
    /// Verify `path`, or say why it cannot be trusted.
    ///
    /// # Errors
    ///
    /// Fails when the file is unsigned or the signature is invalid.
    fn verify(&self, path: &Path) -> Result<(), UpdateError>;
}

/// The real verifier: Authenticode on Windows, nothing on Unix.
pub struct Authenticode;

impl SignatureVerifier for Authenticode {
    fn verify(&self, path: &Path) -> Result<(), UpdateError> {
        #[cfg(windows)]
        {
            windows::verify(path)
        }
        #[cfg(not(windows))]
        {
            unix::verify(path)
        }
    }
}

/// Launches a verified Windows Installer (`.msi`) package.
pub trait MsiLauncher {
    /// Launch `msi_path` detached so Windows Installer can upgrade the
    /// per-user Handfast installation after this process exits.
    ///
    /// # Errors
    ///
    /// Fails when `msi_path` is invalid or the installer process cannot start.
    fn launch(&self, msi_path: &Path) -> Result<(), UpdateError>;
}

/// The real platform MSI launcher (`msiexec.exe /i <path> /passive` on Windows).
pub struct SystemMsiLauncher;

static SYSTEM_MSI_LAUNCHER: SystemMsiLauncher = SystemMsiLauncher;

impl MsiLauncher for SystemMsiLauncher {
    fn launch(&self, msi_path: &Path) -> Result<(), UpdateError> {
        #[cfg(windows)]
        {
            windows::launch_msi_installer(msi_path)
        }
        #[cfg(not(windows))]
        {
            unix::launch_msi_installer(msi_path)
        }
    }
}

/// The parsed `SHA256SUMS` table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checksums(HashMap<String, [u8; 32]>);

impl Checksums {
    /// Parse a `sha256sum` listing.
    ///
    /// # Errors
    ///
    /// Fails on a line without a 64-character hex digest and a file name, or
    /// when one name appears twice.
    pub fn parse(text: &str) -> Result<Self, UpdateError> {
        let mut sums = HashMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Some((hex, rest)) = line.split_once(char::is_whitespace) else {
                return Err(UpdateError::Sums(line.to_string()));
            };
            let digest =
                parse_hex(hex).ok_or_else(|| UpdateError::Sums(format!("{hex} is not sha256")))?;
            let name = rest.trim();
            let name = name.strip_prefix('*').unwrap_or(name);
            if name.is_empty() {
                return Err(UpdateError::Sums(line.to_string()));
            }
            if sums.insert(name.to_string(), digest).is_some() {
                return Err(UpdateError::Duplicate(name.to_string()));
            }
        }
        Ok(Self(sums))
    }

    /// Read one file's expected digest.
    ///
    /// # Errors
    ///
    /// Fails when the name has no line.
    pub fn get(&self, name: &str) -> Result<[u8; 32], UpdateError> {
        self.0
            .get(name)
            .copied()
            .ok_or_else(|| UpdateError::MissingSum(name.to_string()))
    }
}

fn parse_hex(value: &str) -> Option<[u8; 32]> {
    let text = value.as_bytes();
    if text.len() != 64 {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (index, pair) in text.as_chunks::<2>().0.iter().enumerate() {
        let pair = std::str::from_utf8(pair).ok()?;
        bytes[index] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(bytes)
}

/// Refuse a URL that is not HTTPS on an allowed host.
///
/// # Errors
///
/// Fails when the scheme is not `https`, the authority carries user
/// information, or the host is not in [`ALLOWED_HOSTS`].
pub fn check_url(url: &str) -> Result<(), UpdateError> {
    if url.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(UpdateError::Url(
            "URL contains control characters or whitespace".to_string(),
        ));
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err(UpdateError::Url(format!("{url} is not https")));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err(UpdateError::Url(format!("{url} has no plain host")));
    }
    let host = match authority.split_once(':') {
        Some((h, port)) => {
            if port != "443" {
                return Err(UpdateError::Url(format!(
                    "{url} uses disallowed port :{port}"
                )));
            }
            h.to_ascii_lowercase()
        }
        None => authority.to_ascii_lowercase(),
    };
    if ALLOWED_HOSTS.contains(&host.as_str()) {
        return Ok(());
    }
    Err(UpdateError::Host(host))
}

/// The sibling path the current executable is renamed to during an update.
#[must_use]
pub fn old_path(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_os_string();
    name.push(".old");
    PathBuf::from(name)
}

/// The download path for this process, in the executable's directory.
#[must_use]
pub fn temp_path(exe: &Path) -> PathBuf {
    let directory = exe.parent().unwrap_or_else(|| Path::new("."));
    directory.join(format!(".handfast-update-{}", std::process::id()))
}

/// Remove a leftover `handfast.old`. Every start calls this, so a crash
/// between the two renames is finished by the next run.
///
/// # Errors
///
/// Fails only when the file exists and cannot be removed. A missing file is
/// success.
pub fn cleanup_old(exe: &Path) -> io::Result<()> {
    match std::fs::remove_file(old_path(exe)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// What `update check` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub current: Version,
    pub latest: Version,
    pub asset: String,
    /// Whether the release publishes both `asset` and `SHA256SUMS` for in-app install.
    pub asset_available: bool,
}

impl Check {
    #[must_use]
    pub fn update_available(&self) -> bool {
        self.latest > self.current
    }
}

impl std::fmt::Display for Check {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.update_available() {
            write!(
                formatter,
                "update available: {} -> {} ({})",
                self.current, self.latest, self.asset
            )
        } else {
            write!(formatter, "up to date ({})", self.current)
        }
    }
}

/// What `update apply` installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub version: Version,
    pub asset: String,
    /// Whether the daemon was running and was started again (or handed off to the installer).
    pub restarted: bool,
    /// Whether an external platform installer (such as a Windows `.msi`) was launched.
    pub installer_launched: bool,
}

impl std::fmt::Display for Applied {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.installer_launched {
            write!(
                formatter,
                "launched installer for {} ({})",
                self.version, self.asset
            )
        } else {
            write!(formatter, "updated to {} ({})", self.version, self.asset)?;
            if self.restarted {
                write!(formatter, ", daemon restarted")?;
            }
            Ok(())
        }
    }
}

pub struct Updater<'a> {
    source: &'a dyn ReleaseSource,
    verifier: &'a dyn SignatureVerifier,
    control: &'a dyn DaemonControl,
    service: &'a Service<'a>,
    msi_launcher: &'a dyn MsiLauncher,
}

impl<'a> Updater<'a> {
    #[must_use]
    pub fn new(
        source: &'a dyn ReleaseSource,
        verifier: &'a dyn SignatureVerifier,
        control: &'a dyn DaemonControl,
        service: &'a Service<'a>,
    ) -> Self {
        Self {
            source,
            verifier,
            control,
            service,
            msi_launcher: &SYSTEM_MSI_LAUNCHER,
        }
    }

    /// Override the MSI launcher (for deterministic tests).
    #[must_use]
    pub fn with_msi_launcher(mut self, msi_launcher: &'a dyn MsiLauncher) -> Self {
        self.msi_launcher = msi_launcher;
        self
    }

    /// Read the latest release and compare it with this build.
    ///
    /// # Errors
    ///
    /// Fails on a transport error or a tag that is not `vX.Y.Z`.
    pub fn check(&self) -> Result<Check, UpdateError> {
        let release = self.source.latest_release()?;
        check_release(&release, self.service.exe())
    }

    /// Download, verify and install the latest release over `exe` (or launch
    /// the verified Windows `.msi` upgrade when targeting an MSI asset).
    ///
    /// # Errors
    ///
    /// Fails and keeps the current executable when the release is not newer,
    /// the target asset or its checksum line is missing, the checksum or the
    /// signature does not match, the target directory is not writable, the
    /// daemon does not stop, the rename fails, or the MSI installer fails to
    /// launch.
    pub fn apply(&self, exe: &Path) -> Result<Applied, UpdateError> {
        let release = self.source.latest_release()?;
        let check = check_release(&release, exe)?;
        if !check.update_available() {
            return Err(UpdateError::NotNewer {
                current: check.current,
                latest: check.latest,
            });
        }
        let asset = release
            .asset(&check.asset)
            .ok_or_else(|| UpdateError::MissingAsset(check.asset.clone()))?;
        let sums = release
            .asset(SUMS_ASSET)
            .ok_or_else(|| UpdateError::MissingAsset(SUMS_ASSET.to_string()))?;

        if is_msi_asset(&asset.name) {
            return self.apply_msi(check.latest, asset, sums);
        }

        let temp = temp_path(exe);
        self.prepare(asset, sums, &temp)?;
        match self.install(exe, &temp) {
            Ok(restarted) => Ok(Applied {
                version: check.latest,
                asset: asset.name.clone(),
                restarted,
                installer_launched: false,
            }),
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                Err(error)
            }
        }
    }

    fn apply_msi(
        &self,
        version: Version,
        asset: &Asset,
        sums: &Asset,
    ) -> Result<Applied, UpdateError> {
        if Path::new(&asset.name).file_name() != Some(OsStr::new(&asset.name)) {
            return Err(UpdateError::Installer(format!(
                "refusing invalid installer filename {}",
                asset.name
            )));
        }

        let data_dir = self.service.data_dir();
        let updates_dir = data_dir.join("updates");
        crate::identity::ensure_owned_state_path(data_dir)?;
        crate::identity::ensure_owned_state_path(&updates_dir)?;
        std::fs::create_dir_all(&updates_dir)?;
        crate::identity::secure_state_dir(&updates_dir)?;
        crate::identity::ensure_owned_state_path(&updates_dir)?;
        prune_staged_installers(&updates_dir);

        let msi_path = updates_dir.join(&asset.name);
        self.prepare(asset, sums, &msi_path)?;

        let was_embedded = crate::embedded::stop(data_dir).unwrap_or(false);
        let was_external = match self.stop_daemon() {
            Ok(stopped) => stopped,
            Err(error) => {
                let _ = std::fs::remove_file(&msi_path);
                if was_embedded {
                    let _ = crate::embedded::ensure_running(data_dir);
                }
                return Err(error);
            }
        };
        if let Err(error) = self.msi_launcher.launch(&msi_path) {
            let _ = std::fs::remove_file(&msi_path);
            if was_embedded {
                let _ = crate::embedded::ensure_running(data_dir);
            } else if was_external {
                let _ = self.service.start_or_spawn_detached(self.control);
            }
            return Err(error);
        }

        Ok(Applied {
            version,
            asset: asset.name.clone(),
            restarted: true,
            installer_launched: true,
        })
    }

    fn install(&self, exe: &Path, temp: &Path) -> Result<bool, UpdateError> {
        let was_embedded = crate::embedded::stop(self.service.data_dir()).unwrap_or(false);
        let was_external = self.stop_daemon()?;
        let was_running = was_embedded || was_external;
        replace(exe, temp)?;
        if !was_running {
            return Ok(false);
        }
        self.service
            .start_or_spawn_detached(self.control)
            .map_err(|error| UpdateError::Restart(error.to_string()))?;
        Ok(true)
    }

    fn prepare(&self, asset: &Asset, sums: &Asset, temp: &Path) -> Result<(), UpdateError> {
        match self.download_verified(asset, sums, temp) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = std::fs::remove_file(temp);
                Err(error)
            }
        }
    }

    fn download_verified(
        &self,
        asset: &Asset,
        sums: &Asset,
        temp: &Path,
    ) -> Result<(), UpdateError> {
        let mut file = create_temp(temp)?;
        self.source.download(&asset.url, &mut file)?;
        file.sync_all()?;
        drop(file);
        let digest = sha256_file(temp)?;

        let mut listing = Vec::new();
        self.source.download(&sums.url, &mut listing)?;
        let text = String::from_utf8(listing)
            .map_err(|_| UpdateError::Sums(format!("{SUMS_ASSET} is not UTF-8")))?;
        let expected = Checksums::parse(&text)?.get(&asset.name)?;
        if digest != expected {
            return Err(UpdateError::Checksum(asset.name.clone()));
        }

        self.verifier.verify(temp)?;
        set_executable(temp)?;
        Ok(())
    }

    fn stop_daemon(&self) -> Result<bool, UpdateError> {
        match self.control.status() {
            Ok(_) => {}
            Err(ControlError::NotRunning) => return Ok(false),
            Err(error) => return Err(UpdateError::Control(error.to_string())),
        }
        match self.control.shutdown() {
            Ok(()) => {}
            Err(ControlError::NotRunning) => return Ok(false),
            Err(error) => return Err(UpdateError::Control(error.to_string())),
        }
        // A status call carries its own control timeout, so the wait is
        // bounded by STOP_TIMEOUT plus one control timeout, not by STOP_TIMEOUT.
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            if matches!(self.control.status(), Err(ControlError::NotRunning)) {
                return Ok(true);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(UpdateError::DaemonRunning);
            }
            std::thread::sleep(STOP_POLL.min(deadline - now));
        }
    }
}

/// Non-interactive helper for checking the latest GitHub release against the
/// current binary version.
///
/// # Errors
///
/// Fails on transport, parse, or version errors.
pub fn check_latest_release(data_dir: &Path) -> Result<Check, UpdateError> {
    let exe = std::env::current_exe()?;
    let log = crate::service::default_log_path(data_dir);
    let runner = crate::service::SystemCommands;
    let service = Service::new(exe, data_dir.to_path_buf(), log, &runner)?;
    let control = crate::service::LocalControl::new(data_dir.to_path_buf())?;
    let source = GitHub::new();
    let verifier = Authenticode;
    let updater = Updater::new(&source, &verifier, &control, &service);
    updater.check()
}

/// Non-interactive helper for downloading, verifying (SHA-256 + Windows
/// Authenticode), and applying the latest GitHub release to the running binary.
///
/// # Errors
///
/// Fails if no newer release exists, verification fails, or the binary cannot
/// be replaced.
pub fn apply_latest_release(data_dir: &Path) -> Result<Applied, UpdateError> {
    let exe = std::env::current_exe()?;
    let log = crate::service::default_log_path(data_dir);
    let runner = crate::service::SystemCommands;
    let service = Service::new(exe.clone(), data_dir.to_path_buf(), log, &runner)?;
    let control = crate::service::LocalControl::new(data_dir.to_path_buf())?;
    let source = GitHub::new();
    let verifier = Authenticode;
    let updater = Updater::new(&source, &verifier, &control, &service);
    updater.apply(&exe)
}

fn check_release(release: &Release, exe: &Path) -> Result<Check, UpdateError> {
    let latest = release.version()?;
    let (asset, asset_available) = select_asset_for_release(release, exe)?;
    Ok(Check {
        current: current_version(),
        latest,
        asset,
        asset_available,
    })
}

fn prune_staged_installers(updates_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(updates_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"))
        {
            continue;
        }
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            let is_reparse = {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                }
                #[cfg(not(windows))]
                {
                    false
                }
            };
            if !meta.file_type().is_symlink() && !is_reparse && meta.is_file() {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

fn create_temp(temp: &Path) -> Result<std::fs::File, UpdateError> {
    // Refuse to follow a pre-planted symlink or reparse point at the temp path;
    // remove a stale regular leftover before creating exclusively.
    if let Ok(metadata) = std::fs::symlink_metadata(temp) {
        let is_reparse = {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            }
            #[cfg(not(windows))]
            {
                false
            }
        };
        if metadata.file_type().is_symlink() || is_reparse || !metadata.is_file() {
            return Err(UpdateError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("refusing to overwrite unsafe temp path {}", temp.display()),
            )));
        }
        std::fs::remove_file(temp)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .map_err(|error| {
            if matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) {
                UpdateError::NotWritable {
                    directory: temp.parent().map(Path::to_path_buf).unwrap_or_default(),
                }
            } else {
                UpdateError::Io(error)
            }
        })
}

fn sha256_file(path: &Path) -> Result<[u8; 32], UpdateError> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(hasher.finalize().as_slice());
    Ok(bytes)
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<(), UpdateError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<(), UpdateError> {
    Ok(())
}

/// The running exe is renamed aside first, so a process that keeps its mapped
/// image keeps running.
fn replace(exe: &Path, temp: &Path) -> Result<(), UpdateError> {
    let old = old_path(exe);
    match std::fs::remove_file(&old) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(UpdateError::OldBusy(old)),
    }
    rename_retry(exe, &old)?;
    if let Err(error) = rename_retry(temp, exe) {
        let _ = rename_retry(&old, exe);
        return Err(error);
    }
    let _ = std::fs::remove_file(&old);
    Ok(())
}

fn rename_retry(from: &Path, to: &Path) -> Result<(), UpdateError> {
    let mut last = None;
    for attempt in 0..RENAME_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(RENAME_DELAY);
        }
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) => last = Some(error),
        }
    }
    Err(UpdateError::Rename {
        from: from.to_path_buf(),
        to: to.to_path_buf(),
        message: last.map_or_else(String::new, |error| error.to_string()),
    })
}

/// Why an update was refused.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("update io: {0}")]
    Io(#[from] io::Error),

    #[error("update json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("update version: {0} is not vX.Y.Z")]
    Version(String),

    #[error("update http: {0}")]
    Http(String),

    #[error("{0} is not an allowed update host")]
    Host(String),

    /// The URL is not HTTPS or carries user information.
    #[error("update url: {0}")]
    Url(String),

    #[error("the release has no {0} asset")]
    MissingAsset(String),

    #[error("{SUMS_ASSET} has no line for {0}")]
    MissingSum(String),

    #[error("{SUMS_ASSET} lists {0} twice")]
    Duplicate(String),

    #[error("{SUMS_ASSET} is malformed: {0}")]
    Sums(String),

    #[error("the checksum for {0} does not match the download")]
    Checksum(String),

    #[error("the signature check failed: {0}")]
    Signature(String),

    #[error("cannot write to {directory}: {hint}", directory = .directory.display(), hint = package_manager_hint())]
    NotWritable { directory: PathBuf },

    #[error("handfast {current} is not older than the latest release {latest}")]
    NotNewer { current: Version, latest: Version },

    #[error("the download exceeds {0} bytes")]
    TooLarge(u64),

    #[error("the daemon did not stop")]
    DaemonRunning,

    #[error(
        "cannot remove {}: close the previous Handfast process and retry",
        .0.display()
    )]
    OldBusy(PathBuf),

    #[error("cannot rename {} to {}: {message}", from.display(), to.display())]
    Rename {
        from: PathBuf,
        to: PathBuf,
        message: String,
    },

    #[error("the update installed but the daemon did not restart: {0}")]
    Restart(String),

    #[error("failed to launch installer: {0}")]
    Installer(String),

    /// The control channel failed for a reason other than a stopped daemon.
    #[error("control: {0}")]
    Control(String),
}

/// The command that updates a package-managed install instead of the exe.
#[must_use]
pub fn package_manager_hint() -> &'static str {
    if cfg!(windows) {
        "install the update with the Handfast MSI"
    } else {
        "a package-managed install updates through the package manager, for example: sudo apt install --only-upgrade handfast"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::control::DaemonStatus;
    use crate::service::{CommandOutput, CommandRunner};

    struct NoCommands;

    impl CommandRunner for NoCommands {
        fn run(&self, _program: &str, _args: &[&str]) -> io::Result<CommandOutput> {
            Ok(CommandOutput::default())
        }
    }

    struct Stopped;

    impl DaemonControl for Stopped {
        fn status(&self) -> Result<DaemonStatus, ControlError> {
            Err(ControlError::NotRunning)
        }

        fn shutdown(&self) -> Result<(), ControlError> {
            Err(ControlError::NotRunning)
        }
    }

    struct FakeSource {
        release: Release,
        files: HashMap<String, Vec<u8>>,
    }

    impl ReleaseSource for FakeSource {
        fn latest_release(&self) -> Result<Release, UpdateError> {
            Ok(self.release.clone())
        }

        fn download(&self, url: &str, sink: &mut dyn Write) -> Result<u64, UpdateError> {
            let bytes = self
                .files
                .get(url)
                .ok_or_else(|| UpdateError::Http(format!("{url} is not served")))?;
            sink.write_all(bytes)?;
            Ok(bytes.len() as u64)
        }
    }

    struct Verifier(Result<(), &'static str>);

    impl SignatureVerifier for Verifier {
        fn verify(&self, _path: &Path) -> Result<(), UpdateError> {
            self.0
                .map_err(|message| UpdateError::Signature(message.to_string()))
        }
    }

    fn url_for(name: &str) -> String {
        format!("https://github.com/mheci/handfast/releases/download/v9.9.9/{name}")
    }

    fn hex(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut text = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            text.push(char::from(DIGITS[usize::from(*byte >> 4)]));
            text.push(char::from(DIGITS[usize::from(*byte & 0x0f)]));
        }
        text
    }

    fn sums_for(name: &str, contents: &[u8]) -> String {
        format!("{}  {name}\n", hex(Sha256::digest(contents).as_slice()))
    }

    fn fake(tag: &str, name: &str, contents: &[u8], sums: Option<String>) -> FakeSource {
        let mut assets = vec![Asset {
            name: name.to_string(),
            url: url_for(name),
        }];
        let mut files = HashMap::new();
        files.insert(url_for(name), contents.to_vec());
        if let Some(sums) = sums {
            assets.push(Asset {
                name: SUMS_ASSET.to_string(),
                url: url_for(SUMS_ASSET),
            });
            files.insert(url_for(SUMS_ASSET), sums.into_bytes());
        }
        FakeSource {
            release: Release {
                tag: tag.to_string(),
                assets,
            },
            files,
        }
    }

    fn with_updater<R>(
        source: &dyn ReleaseSource,
        verifier: &dyn SignatureVerifier,
        exe: &Path,
        run: impl FnOnce(&Updater<'_>) -> R,
    ) -> R {
        let commands = NoCommands;
        let directory = exe.parent().unwrap_or_else(|| Path::new("."));
        let service = Service::new(
            exe.to_path_buf(),
            directory.to_path_buf(),
            directory.join("handfast.log"),
            &commands,
        )
        .expect("describe the service");
        let control = Stopped;
        let updater = Updater::new(source, verifier, &control, &service);
        run(&updater)
    }

    fn test_exe() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().expect("a temp dir");
        let exe = directory
            .path()
            .join(format!("handfast{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&exe, b"old").expect("write the current exe");
        (directory, exe)
    }

    #[test]
    fn version_compare_orders_the_numeric_triple() {
        let older = Version::parse_tag("v0.2.0").expect("a version");
        let newer = Version::parse_tag("v0.10.0").expect("a version");
        let patch = Version::parse_tag("0.2.1").expect("a version");

        assert!(newer > older, "0.10.0 is newer than 0.2.0");
        assert!(patch > older, "a patch bump is newer");
        assert_eq!(
            Version::parse_tag("v0.3.0-alpha").expect("a version"),
            Version::parse_tag("v0.3.0").expect("a version"),
            "a pre-release suffix compares by the numeric triple"
        );
        assert_eq!(
            Version::parse_tag("v0.3.0+build").expect("a version"),
            Version::parse_tag("v0.3.0").expect("a version"),
        );
        assert!(Version::parse_tag("v0.3").is_err(), "two components");
        assert!(Version::parse_tag("latest").is_err(), "no components");
        assert!(Version::parse_tag("v0.3.0.1").is_err(), "four components");
        assert_eq!(older.to_string(), "0.2.0");
    }

    #[test]
    fn asset_selection_uses_the_target_and_exe_suffix() {
        assert_eq!(
            asset_name("x86_64-unknown-linux-gnu"),
            format!(
                "handfast-x86_64-unknown-linux-gnu{}",
                std::env::consts::EXE_SUFFIX
            )
        );
        let release = Release {
            tag: "v1.0.0".to_string(),
            assets: vec![Asset {
                name: "handfast-a".to_string(),
                url: url_for("handfast-a"),
            }],
        };
        assert!(release.asset("handfast-a").is_some());
        assert!(release.asset("handfast-b").is_none());
    }

    #[test]
    fn sums_parse_finds_the_exact_name_and_refuses_missing_duplicate_and_bad_lines() {
        let digest = "00".repeat(32);
        let text = format!("{digest}  handfast-linux\n{digest} *handfast.exe\n");
        let sums = Checksums::parse(&text).expect("parse the listing");
        assert_eq!(sums.get("handfast-linux").expect("a line"), [0u8; 32]);
        assert_eq!(sums.get("handfast.exe").expect("a line"), [0u8; 32]);
        assert!(
            matches!(sums.get("handfast-other"), Err(UpdateError::MissingSum(_))),
            "a missing line refuses"
        );

        let duplicate = format!("{digest}  handfast\n{digest}  handfast\n");
        assert!(
            matches!(Checksums::parse(&duplicate), Err(UpdateError::Duplicate(_))),
            "a duplicate name refuses"
        );
        assert!(Checksums::parse("not-a-digest  handfast\n").is_err());
        assert!(Checksums::parse("handfast\n").is_err());
    }

    #[test]
    fn the_host_allowlist_accepts_github_and_refuses_everything_else() {
        for url in [
            "https://github.com/mheci/handfast/releases/download/v1/handfast-x",
            "https://api.github.com/repos/mheci/handfast/releases/latest",
            "https://objects.githubusercontent.com/github-production-asset/x",
            "https://release-assets.githubusercontent.com/github-production-release-asset/x",
        ] {
            assert!(check_url(url).is_ok(), "{url} is allowed");
        }
        for url in [
            "http://github.com/x",
            "https://evil.com/github.com",
            "https://github.com.evil.com/x",
            "https://evilgithubusercontent.com/x",
            "https://raw.githubusercontent.com/attacker/repo/main/bin",
            "https://foo.githubusercontent.com/x",
            "https://raw.githubusercontent.com.evil.com/x",
            "https://user@github.com/x",
        ] {
            assert!(check_url(url).is_err(), "{url} is refused");
        }
        assert!(resolve_redirect(
            "https://github.com/mheci/handfast/releases/download/v1/a",
            "https://evil.com/a"
        )
        .is_err());
        assert!(resolve_redirect(
            "https://github.com/mheci/handfast/releases/download/v1/a",
            "https://release-assets.githubusercontent.com/a"
        )
        .is_ok());
    }

    #[test]
    fn check_reports_an_available_update() {
        let name = asset_name(env!("HANDFAST_TARGET"));
        let source = fake("v99.0.0", &name, b"new", None);
        let (_directory, exe) = test_exe();
        let check = with_updater(&source, &Verifier(Ok(())), &exe, |updater| {
            updater.check().expect("read the release")
        });

        assert!(check.update_available());
        assert_eq!(check.asset, name);
        assert_eq!(
            check.to_string(),
            format!("update available: {} -> 99.0.0 ({name})", current_version())
        );
    }

    #[test]
    fn check_reports_up_to_date_for_the_same_version() {
        let name = asset_name(env!("HANDFAST_TARGET"));
        let tag = format!("v{}", env!("CARGO_PKG_VERSION"));
        let source = fake(&tag, &name, b"new", None);
        let (_directory, exe) = test_exe();
        let check = with_updater(&source, &Verifier(Ok(())), &exe, |updater| {
            updater.check().expect("read the release")
        });

        assert!(!check.update_available());
        assert_eq!(
            check.to_string(),
            format!("up to date ({})", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn replace_rolls_back_when_the_new_file_cannot_land() {
        let (_directory, exe) = test_exe();
        let missing = exe.with_file_name("missing-update");

        let error = replace(&exe, &missing).expect_err("refuse a missing download");

        assert!(matches!(error, UpdateError::Rename { .. }), "{error}");
        assert_eq!(
            std::fs::read(&exe).expect("read the exe"),
            b"old",
            "the rollback restores the executable name"
        );
        assert!(!old_path(&exe).exists(), "the old copy is renamed back");
    }

    #[test]
    fn apply_refuses_a_busy_old_copy_and_removes_the_temp() {
        let name = asset_name(env!("HANDFAST_TARGET"));
        let source = fake("v99.0.0", &name, b"new", Some(sums_for(&name, b"new")));
        let (_directory, exe) = test_exe();
        std::fs::create_dir(old_path(&exe)).expect("block the old path");

        let error = with_updater(&source, &Verifier(Ok(())), &exe, |updater| {
            updater.apply(&exe).expect_err("refuse the busy old path")
        });

        assert!(matches!(error, UpdateError::OldBusy(_)), "{error}");
        assert!(
            !temp_path(&exe).exists(),
            "a failed replace removes the download"
        );
        assert_eq!(std::fs::read(&exe).expect("read the exe"), b"old");
    }

    #[test]
    fn apply_replaces_the_exe_and_removes_the_old_copy() {
        let name = asset_name(env!("HANDFAST_TARGET"));
        let source = fake("v99.0.0", &name, b"new", Some(sums_for(&name, b"new")));
        let (_directory, exe) = test_exe();
        let applied = with_updater(&source, &Verifier(Ok(())), &exe, |updater| {
            updater.apply(&exe).expect("install the update")
        });

        assert_eq!(
            applied.version,
            Version {
                major: 99,
                minor: 0,
                patch: 0
            }
        );
        assert_eq!(applied.asset, name);
        assert!(!applied.restarted, "the daemon was not running");
        assert_eq!(std::fs::read(&exe).expect("read the exe"), b"new");
        assert!(!old_path(&exe).exists(), "the old copy is removed");
        assert!(!temp_path(&exe).exists(), "the temp file is consumed");
    }

    #[test]
    fn cleanup_old_removes_a_leftover_copy_and_ignores_a_missing_one() {
        let (_directory, exe) = test_exe();
        assert!(cleanup_old(&exe).is_ok(), "a missing copy is not an error");

        std::fs::write(old_path(&exe), b"old").expect("leave a copy");
        assert!(old_path(&exe).exists());
        cleanup_old(&exe).expect("remove the leftover");
        assert!(!old_path(&exe).exists());
    }

    #[test]
    fn apply_refuses_a_checksum_mismatch_and_keeps_the_current_exe() {
        let name = asset_name(env!("HANDFAST_TARGET"));
        let source = fake(
            "v99.0.0",
            &name,
            b"new",
            Some(format!("{}  {name}\n", "11".repeat(32))),
        );
        let (_directory, exe) = test_exe();
        let error = with_updater(&source, &Verifier(Ok(())), &exe, |updater| {
            updater.apply(&exe).expect_err("refuse the download")
        });

        assert!(matches!(error, UpdateError::Checksum(_)), "{error}");
        assert_eq!(std::fs::read(&exe).expect("read the exe"), b"old");
        assert!(
            !temp_path(&exe).exists(),
            "the rejected download is removed"
        );
    }

    #[test]
    fn apply_refuses_a_failed_signature_and_keeps_the_current_exe() {
        let name = asset_name(env!("HANDFAST_TARGET"));
        let source = fake("v99.0.0", &name, b"new", Some(sums_for(&name, b"new")));
        let (_directory, exe) = test_exe();
        let error = with_updater(&source, &Verifier(Err("unsigned")), &exe, |updater| {
            updater.apply(&exe).expect_err("refuse the signature")
        });

        assert!(matches!(error, UpdateError::Signature(_)), "{error}");
        assert_eq!(std::fs::read(&exe).expect("read the exe"), b"old");
        assert!(
            !temp_path(&exe).exists(),
            "the rejected download is removed"
        );
    }

    #[test]
    fn apply_refuses_when_the_latest_is_not_newer() {
        let name = asset_name(env!("HANDFAST_TARGET"));
        let tag = format!("v{}", env!("CARGO_PKG_VERSION"));
        let source = fake(&tag, &name, b"new", Some(sums_for(&name, b"new")));
        let (_directory, exe) = test_exe();
        let error = with_updater(&source, &Verifier(Ok(())), &exe, |updater| {
            updater.apply(&exe).expect_err("refuse an equal version")
        });

        assert!(matches!(error, UpdateError::NotNewer { .. }), "{error}");
        assert_eq!(std::fs::read(&exe).expect("read the exe"), b"old");
    }

    #[test]
    fn apply_refuses_a_release_without_the_target_asset() {
        let source = fake("v99.0.0", "handfast-other", b"new", None);
        let (_directory, exe) = test_exe();
        let error = with_updater(&source, &Verifier(Ok(())), &exe, |updater| {
            updater.apply(&exe).expect_err("refuse a missing asset")
        });

        assert!(matches!(error, UpdateError::MissingAsset(_)), "{error}");
        assert_eq!(std::fs::read(&exe).expect("read the exe"), b"old");
    }

    #[test]
    fn apply_refuses_a_release_without_a_checksum_file() {
        let name = asset_name(env!("HANDFAST_TARGET"));
        let source = fake("v99.0.0", &name, b"new", None);
        let (_directory, exe) = test_exe();
        let error = with_updater(&source, &Verifier(Ok(())), &exe, |updater| {
            updater
                .apply(&exe)
                .expect_err("refuse a missing checksum file")
        });

        assert!(matches!(error, UpdateError::MissingAsset(_)), "{error}");
        assert_eq!(std::fs::read(&exe).expect("read the exe"), b"old");
    }

    #[test]
    fn resolve_redirect_rejects_protocol_relative_and_disallowed_hosts() {
        let base = "https://github.com/mheci/handfast/releases/download/v0.3.0/asset";
        assert!(resolve_redirect(base, "//evil.example/asset").is_err());
        assert!(resolve_redirect(base, "https://evil.example/asset").is_err());
        assert_eq!(
            resolve_redirect(base, "/mheci/handfast/releases/other").unwrap(),
            "https://github.com/mheci/handfast/releases/other"
        );
    }

    #[test]
    fn check_url_rejects_non_443_ports_control_chars_and_backslashes() {
        assert!(check_url("https://github.com:443/mheci/handfast").is_ok());
        assert!(check_url("https://github.com:8443/mheci/handfast").is_err());
        assert!(check_url("https://github.com:abc/mheci/handfast").is_err());
        assert!(check_url("https://github.com\\@evil.example/asset").is_err());
        assert!(check_url("https://github.com/mheci\r\nHost: evil").is_err());
        assert!(check_url("https://github.com/mheci/handfast ").is_err());
    }

    struct RecordingMsiLauncher {
        launched: std::sync::Mutex<Vec<PathBuf>>,
        fail: Option<&'static str>,
    }

    impl RecordingMsiLauncher {
        fn ok() -> Self {
            Self {
                launched: std::sync::Mutex::new(Vec::new()),
                fail: None,
            }
        }

        fn failing(message: &'static str) -> Self {
            Self {
                launched: std::sync::Mutex::new(Vec::new()),
                fail: Some(message),
            }
        }
    }

    impl MsiLauncher for RecordingMsiLauncher {
        fn launch(&self, msi_path: &Path) -> Result<(), UpdateError> {
            self.launched
                .lock()
                .expect("lock launched")
                .push(msi_path.to_path_buf());
            if let Some(message) = self.fail {
                return Err(UpdateError::Installer(message.to_string()));
            }
            Ok(())
        }
    }

    #[test]
    fn check_sets_asset_available_only_when_asset_and_sums_exist() {
        let name = asset_name(env!("HANDFAST_TARGET"));
        let (_directory, exe) = test_exe();

        let missing_sums = fake("v99.0.0", &name, b"new", None);
        let chk_missing = with_updater(&missing_sums, &Verifier(Ok(())), &exe, |updater| {
            updater.check().expect("check without sums")
        });
        assert!(chk_missing.update_available());
        assert!(!chk_missing.asset_available);

        let complete = fake("v99.0.0", &name, b"new", Some(sums_for(&name, b"new")));
        let chk_complete = with_updater(&complete, &Verifier(Ok(())), &exe, |updater| {
            updater.check().expect("check with sums")
        });
        assert!(chk_complete.update_available());
        assert!(chk_complete.asset_available);
    }

    #[test]
    fn apply_msi_verifies_prunes_stale_installers_and_launches_detached() {
        let version = Version {
            major: 99,
            minor: 0,
            patch: 0,
        };
        let msi_name = msi_asset_name(version);
        let payload = b"fake-msi-payload";
        let source = fake(
            "v99.0.0",
            &msi_name,
            payload,
            Some(sums_for(&msi_name, payload)),
        );
        let (_directory, exe) = test_exe();
        let data_dir = exe.parent().expect("parent");
        let updates_dir = data_dir.join("updates");
        std::fs::create_dir_all(&updates_dir).expect("create updates dir");
        let stale = updates_dir.join("handfast-0.1.0-x64.msi");
        std::fs::write(&stale, b"stale").expect("write stale msi");

        let launcher = RecordingMsiLauncher::ok();
        let commands = NoCommands;
        let service = Service::new(
            exe.clone(),
            data_dir.to_path_buf(),
            data_dir.join("handfast.log"),
            &commands,
        )
        .expect("service");
        let control = Stopped;
        let verifier = Verifier(Ok(()));
        let updater =
            Updater::new(&source, &verifier, &control, &service).with_msi_launcher(&launcher);

        let asset = source.release.asset(&msi_name).expect("msi asset");
        let sums = source.release.asset(SUMS_ASSET).expect("sums asset");
        let applied = updater
            .apply_msi(version, asset, sums)
            .expect("apply msi succeeds");

        assert_eq!(applied.version, version);
        assert_eq!(applied.asset, msi_name);
        assert!(applied.installer_launched);
        assert!(applied.restarted);
        assert_eq!(
            applied.to_string(),
            format!("launched installer for 99.0.0 ({msi_name})")
        );
        assert!(!stale.exists(), "stale MSI should be pruned");

        let launched = launcher.launched.lock().expect("lock");
        assert_eq!(launched.len(), 1);
        assert_eq!(launched[0], updates_dir.join(&msi_name));
        assert_eq!(
            std::fs::read(&launched[0]).expect("read staged msi"),
            payload
        );
    }

    #[test]
    fn apply_msi_deletes_staged_file_when_launcher_fails() {
        let version = Version {
            major: 99,
            minor: 0,
            patch: 0,
        };
        let msi_name = msi_asset_name(version);
        let payload = b"fake-msi-payload";
        let source = fake(
            "v99.0.0",
            &msi_name,
            payload,
            Some(sums_for(&msi_name, payload)),
        );
        let (_directory, exe) = test_exe();
        let data_dir = exe.parent().expect("parent");
        let launcher = RecordingMsiLauncher::failing("msiexec boom");
        let commands = NoCommands;
        let service = Service::new(
            exe.clone(),
            data_dir.to_path_buf(),
            data_dir.join("handfast.log"),
            &commands,
        )
        .expect("service");
        let control = Stopped;
        let verifier = Verifier(Ok(()));
        let updater =
            Updater::new(&source, &verifier, &control, &service).with_msi_launcher(&launcher);

        let asset = source.release.asset(&msi_name).expect("msi asset");
        let sums = source.release.asset(SUMS_ASSET).expect("sums asset");
        let err = updater
            .apply_msi(version, asset, sums)
            .expect_err("launcher failure must propagate");
        assert!(matches!(err, UpdateError::Installer(_)), "{err}");
        assert!(
            !data_dir.join("updates").join(&msi_name).exists(),
            "failed launch must remove staged MSI"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_unified_desktop_install_always_selects_msi_asset() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("Handfast.exe");
        std::fs::write(&exe, b"exe").expect("exe");
        std::fs::write(dir.path().join("handfast_daemon.dll"), b"dll").expect("dll");
        std::fs::write(dir.path().join("Microsoft.ui.xaml.dll"), b"xaml").expect("xaml");

        let msi_name = msi_asset_name(Version {
            major: 99,
            minor: 0,
            patch: 0,
        });
        let target_name = asset_name(env!("HANDFAST_TARGET"));
        let mut source = fake(
            "v99.0.0",
            &msi_name,
            b"msi",
            Some(sums_for(&msi_name, b"msi")),
        );
        // Even if the release also publishes a bare CLI .exe, desktop installs MUST choose the .msi.
        source.release.assets.push(Asset {
            name: target_name.clone(),
            url: url_for(&target_name),
        });
        source.files.insert(url_for(&target_name), b"cli".to_vec());

        let launcher = RecordingMsiLauncher::ok();
        let commands = NoCommands;
        let service = Service::new(
            exe.clone(),
            dir.path().to_path_buf(),
            dir.path().join("handfast.log"),
            &commands,
        )
        .expect("service");
        let control = Stopped;
        let verifier = Verifier(Ok(()));
        let updater =
            Updater::new(&source, &verifier, &control, &service).with_msi_launcher(&launcher);

        let check = updater.check().expect("check");
        assert_eq!(check.asset, msi_name);
        assert!(check.asset_available);

        let applied = updater.apply(&exe).expect("apply");
        assert!(applied.installer_launched);
        assert_eq!(applied.asset, msi_name);
        assert_eq!(launcher.launched.lock().expect("lock").len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn windows_headless_falls_back_to_msi_when_only_msi_is_published() {
        let (_dir, exe) = test_exe();
        let msi_name = msi_asset_name(Version {
            major: 99,
            minor: 0,
            patch: 0,
        });
        let source = fake(
            "v99.0.0",
            &msi_name,
            b"msi",
            Some(sums_for(&msi_name, b"msi")),
        );
        let check = with_updater(&source, &Verifier(Ok(())), &exe, |updater| {
            updater.check().expect("check headless fallback")
        });
        assert_eq!(check.asset, msi_name);
        assert!(check.asset_available);
    }
}
