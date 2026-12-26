//! Embedded state for Handfast.
//!
//! `redb` is a pure-Rust ACID key-value store. Keeping state in Rust avoids a
//! system SQLite dependency and keeps the Windows/Linux build identical. The
//! schema is versioned by table name; v2 P0 stores devices, plugin enablement,
//! settings and the daemon identity. Notification, contact and transfer tables
//! are added in the phases that use them.

#![deny(missing_docs)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use redb::{
    Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, Table, TableDefinition,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// Device records, keyed by device ID, JSON-encoded.
const DEVICES: TableDefinition<&str, &[u8]> = TableDefinition::new("devices_v1");
const MAX_UNTRUSTED_DEVICES: usize = 1024;
/// Plugin enablement, keyed by `device_id + 0x1f + plugin`.
const PLUGIN_STATE: TableDefinition<&str, u8> = TableDefinition::new("plugin_state_v1");
/// Settings, keyed by name.
const SETTINGS: TableDefinition<&str, &str> = TableDefinition::new("settings_v1");
/// Daemon identity, singleton key `1`.
const IDENTITY: TableDefinition<u8, &[u8]> = TableDefinition::new("identity_v1");

/// Store errors.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Database open or close failed.
    #[error("database: {0}")]
    Database(#[from] redb::DatabaseError),

    /// A transaction could not start.
    #[error("transaction: {0}")]
    Transaction(#[from] redb::TransactionError),

    /// A table could not be opened.
    #[error("table: {0}")]
    Table(#[from] redb::TableError),

    /// A read or write failed.
    #[error("storage: {0}")]
    Storage(#[from] redb::StorageError),

    /// A commit failed.
    #[error("commit: {0}")]
    Commit(#[from] redb::CommitError),

    /// Stored JSON could not be decoded.
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),

    /// The requested state is invalid.
    #[error("data: {0}")]
    Data(String),

    /// A blocking store task failed to join.
    #[error("blocking task failed: {0}")]
    TaskJoin(String),
}

/// Result alias for store operations.
pub type Result<T> = std::result::Result<T, StoreError>;

/// A known device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    /// Device identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Device type string.
    pub device_type: String,
    /// Legacy display flag. Trust is the certificate pin, not this field.
    pub paired: bool,
    /// Last seen Unix timestamp in seconds.
    pub last_seen: Option<i64>,
    /// SHA-256 of the peer's DER certificate, the only cryptographic trust.
    #[serde(default)]
    pub certificate_fingerprint: Option<[u8; 32]>,
}

/// Persisted daemon identity. The key is private material, so this must not
/// implement `Debug`, and the key is zeroized on drop.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct IdentityRecord {
    /// Device identifier.
    pub device_id: String,
    /// DER-encoded certificate.
    pub cert_der: Vec<u8>,
    /// DER-encoded private key.
    pub key_der: Vec<u8>,
}

impl<'de> Deserialize<'de> for IdentityRecord {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Wire {
            device_id: String,
            cert_der: Vec<u8>,
            #[serde(deserialize_with = "deserialize_key_der")]
            key_der: Zeroizing<Vec<u8>>,
        }

        let Wire {
            device_id,
            cert_der,
            mut key_der,
        } = Wire::deserialize(deserializer)?;
        Ok(Self {
            device_id,
            cert_der,
            key_der: std::mem::take(&mut *key_der),
        })
    }
}

/// Read the key into a buffer that zeroizes when decoding fails part way.
fn deserialize_key_der<'de, D>(deserializer: D) -> std::result::Result<Zeroizing<Vec<u8>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct KeyVisitor;

    impl<'de> serde::de::Visitor<'de> for KeyVisitor {
        type Value = Zeroizing<Vec<u8>>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("a byte array")
        }

        fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            let mut key = Zeroizing::new(Vec::new());
            while let Some(byte) = seq.next_element::<u8>()? {
                key.push(byte);
            }
            Ok(key)
        }
    }

    deserializer.deserialize_seq(KeyVisitor)
}

impl Zeroize for IdentityRecord {
    fn zeroize(&mut self) {
        self.key_der.zeroize();
    }
}

impl Drop for IdentityRecord {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl ZeroizeOnDrop for IdentityRecord {}

/// Consolidated snapshot of GUI-relevant persistent state read in one `redb`
/// read transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuiStateSnapshot {
    /// All paired (certificate-pinned) devices sorted by device ID.
    pub paired_devices: Vec<DeviceRecord>,
    /// Global default plugin enable/disable overrides.
    pub global_plugin_overrides: Vec<(String, bool)>,
    /// Per-device plugin enable/disable overrides for paired devices.
    pub device_plugin_overrides: Vec<(String, Vec<(String, bool)>)>,
    /// Optional persisted custom device name.
    pub configured_device_name: Option<String>,
    /// Optional persisted custom incoming directory path string.
    pub configured_incoming_dir: Option<String>,
}

/// Compact diagnostic summary of the embedded database, read in one `redb`
/// read transaction without exposing private keys or peer secrets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreStats {
    /// Database file size in bytes on disk (`0` if metadata cannot be read).
    pub file_bytes: u64,
    /// Total device rows stored (paired and discovered).
    pub device_count: usize,
    /// Devices with a cryptographic certificate pin.
    pub paired_count: usize,
    /// Total plugin override rows (global and per-device).
    pub plugin_override_count: usize,
    /// Total key-value setting rows.
    pub setting_count: usize,
    /// Whether a daemon identity record is present.
    pub has_identity: bool,
}

/// Default file-size threshold (`2 MiB`) above which startup opens compact the
/// embedded database in place to reclaim freelist pages.
pub const AUTO_COMPACT_THRESHOLD_BYTES: u64 = 2 * 1024 * 1024;

/// Embedded `redb` page cache budget (`512 KiB` instead of `redb`'s `1 GiB`
/// default) to keep resident memory minimal for small device/plugin tables.
const STORE_CACHE_BYTES: usize = 512 * 1024;

#[derive(Deserialize)]
struct PinProbe {
    #[serde(default)]
    certificate_fingerprint: Option<[u8; 32]>,
}

struct CachedPluginOverrides {
    global: HashMap<String, bool>,
    per_device: HashMap<String, HashMap<String, bool>>,
}

impl CachedPluginOverrides {
    fn resolve(&self, device_id: &str, plugin_names: &[&'static str]) -> Vec<(&'static str, bool)> {
        let per_dev = self.per_device.get(device_id);
        let mut overrides = Vec::new();
        for &name in plugin_names {
            let enabled = per_dev
                .and_then(|map| map.get(name))
                .or_else(|| self.global.get(name))
                .copied();
            if let Some(enabled) = enabled {
                overrides.push((name, enabled));
            }
        }
        overrides
    }
}

#[derive(Default)]
struct StoreReadCache {
    generation: u64,
    gui_state_snapshot: Option<GuiStateSnapshot>,
    plugin_overrides: Option<CachedPluginOverrides>,
}

/// Embedded state.
pub struct Store {
    database: Database,
    path: PathBuf,
    read_cache: Mutex<StoreReadCache>,
}

impl Store {
    /// Open or create a database file and initialize tables.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be opened or initialized.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let database = Database::builder()
            .set_cache_size(STORE_CACHE_BYTES)
            .create(&path)?;
        let store = Self {
            database,
            path,
            read_cache: Mutex::new(StoreReadCache::default()),
        };
        store.initialize()?;
        Ok(store)
    }

    fn invalidate_cache(&self) {
        let mut guard = self
            .read_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.generation = guard.generation.wrapping_add(1);
        guard.gui_state_snapshot = None;
        guard.plugin_overrides = None;
    }

    /// Open or create a database file and compact it in place when its current
    /// on-disk size exceeds `compact_threshold_bytes`.
    ///
    /// Returns `(store, compacted)` where `compacted` is `true` when the file
    /// exceeded the threshold and `redb` reclaimed unused pages.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be opened, initialized, or compacted.
    pub fn open_with_auto_compact(
        path: impl AsRef<Path>,
        compact_threshold_bytes: u64,
    ) -> Result<(Self, bool)> {
        let mut store = Self::open(path)?;
        let file_bytes = std::fs::metadata(&store.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        if file_bytes > compact_threshold_bytes {
            let compacted = store.compact()?;
            return Ok((store, compacted));
        }
        Ok((store, false))
    }

    /// Return the path to the backing `redb` database file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read compact database statistics in one `redb` read transaction.
    ///
    /// No private keys, certificate bytes, or peer secrets are included.
    ///
    /// # Errors
    ///
    /// Fails when the read transaction or table scan fails.
    pub fn stats(&self) -> Result<StoreStats> {
        let read = self.database.begin_read()?;
        let mut device_count = 0usize;
        let mut paired_count = 0usize;
        {
            let table = read.open_table(DEVICES)?;
            for entry in table.iter()? {
                let (_, value) = entry?;
                let probe: PinProbe = serde_json::from_slice(value.value())?;
                device_count += 1;
                if probe.certificate_fingerprint.is_some() {
                    paired_count += 1;
                }
            }
        }
        let plugin_override_count = read.open_table(PLUGIN_STATE)?.len()? as usize;
        let setting_count = read.open_table(SETTINGS)?.len()? as usize;
        let has_identity = {
            let table = read.open_table(IDENTITY)?;
            let present = table.get(&1u8)?.is_some();
            present
        };
        let file_bytes = std::fs::metadata(&self.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        Ok(StoreStats {
            file_bytes,
            device_count,
            paired_count,
            plugin_override_count,
            setting_count,
            has_identity,
        })
    }

    /// Reclaim unused database pages in place when no other transaction holds
    /// exclusive access. Returns `true` if compaction freed space.
    ///
    /// # Errors
    ///
    /// Fails when `redb` cannot compact the database file.
    pub fn compact(&mut self) -> Result<bool> {
        let compacted = self
            .database
            .compact(redb::CompactionMode::Balanced)
            .map_err(|error| StoreError::Data(format!("compaction failed: {error}")))?;
        self.invalidate_cache();
        Ok(compacted)
    }

    /// Create every table if it does not exist.
    ///
    /// # Errors
    ///
    /// Fails when a transaction cannot be committed.
    pub fn initialize(&self) -> Result<()> {
        if let Ok(read) = self.database.begin_read() {
            if read.open_table(DEVICES).is_ok()
                && read.open_table(PLUGIN_STATE).is_ok()
                && read.open_table(SETTINGS).is_ok()
                && read.open_table(IDENTITY).is_ok()
            {
                return Ok(());
            }
        }
        let write = self.database.begin_write()?;
        {
            let _ = write.open_table(DEVICES)?;
            let _ = write.open_table(PLUGIN_STATE)?;
            let _ = write.open_table(SETTINGS)?;
            let _ = write.open_table(IDENTITY)?;
        }
        write.commit()?;
        self.invalidate_cache();
        Ok(())
    }

    /// Insert or update a device.
    ///
    /// # Errors
    ///
    /// Fails when the record cannot be serialized or written.
    pub fn upsert_device(&self, device: &DeviceRecord) -> Result<()> {
        let value = serde_json::to_vec(device)?;
        let write = self.database.begin_write()?;
        {
            let mut table = write.open_table(DEVICES)?;
            table.insert(device.id.as_str(), value.as_slice())?;
        }
        write.commit()?;
        self.invalidate_cache();
        Ok(())
    }

    /// Record a discovery sighting. Discovery is unauthenticated, so an
    /// existing record only gets a fresh `last_seen`. Name, type, pairing and
    /// the trust pin change only through the authenticated paths.
    ///
    /// # Errors
    ///
    /// Fails when the existing record cannot be read, or the update cannot be
    /// serialized or written.
    pub fn record_discovery(
        &self,
        id: &str,
        name: &str,
        device_type: &str,
        last_seen: Option<i64>,
    ) -> Result<()> {
        // Fast path: skip the write transaction and fsync when the existing
        // record already carries the exact same `last_seen` timestamp.
        {
            let read = self.database.begin_read()?;
            let table = read.open_table(DEVICES)?;
            if let Some(value) = table.get(id)? {
                let device: DeviceRecord = serde_json::from_slice(value.value())?;
                if device.last_seen == last_seen {
                    return Ok(());
                }
            };
        }
        let write = self.database.begin_write()?;
        {
            let mut table = write.open_table(DEVICES)?;
            let existing = match table.get(id)? {
                Some(value) => {
                    let mut device: DeviceRecord = serde_json::from_slice(value.value())?;
                    if device.last_seen == last_seen {
                        return Ok(());
                    }
                    device.last_seen = last_seen;
                    Some(device)
                }
                None => None,
            };
            match existing {
                Some(device) => {
                    let value = serde_json::to_vec(&device)?;
                    table.insert(id, value.as_slice())?;
                }
                None => {
                    Self::insert_untrusted_device(&mut table, id, name, device_type, last_seen)?;
                }
            }
        }
        write.commit()?;
        self.invalidate_cache();
        Ok(())
    }

    fn evict_oldest_untrusted(table: &mut Table<'_, &str, &[u8]>) -> Result<()> {
        if (table.len()? as usize) < MAX_UNTRUSTED_DEVICES {
            return Ok(());
        }
        let mut untrusted = 0usize;
        let mut oldest: Option<(String, Option<i64>)> = None;
        for entry in table.iter()? {
            let (key, value) = entry?;
            let device: DeviceRecord = serde_json::from_slice(value.value())?;
            if device.paired || device.certificate_fingerprint.is_some() {
                continue;
            }
            untrusted += 1;
            if oldest
                .as_ref()
                .is_none_or(|(_, last_seen)| device.last_seen < *last_seen)
            {
                oldest = Some((key.value().to_string(), device.last_seen));
            }
        }
        if untrusted < MAX_UNTRUSTED_DEVICES {
            return Ok(());
        }
        if let Some((oldest, _)) = oldest {
            table.remove(oldest.as_str())?;
        }
        Ok(())
    }

    fn insert_untrusted_device(
        table: &mut Table<'_, &str, &[u8]>,
        id: &str,
        name: &str,
        device_type: &str,
        last_seen: Option<i64>,
    ) -> Result<()> {
        Self::evict_oldest_untrusted(table)?;
        let value = serde_json::to_vec(&DeviceRecord {
            id: id.to_string(),
            name: name.to_string(),
            device_type: device_type.to_string(),
            paired: false,
            last_seen,
            certificate_fingerprint: None,
        })?;
        table.insert(id, value.as_slice())?;
        Ok(())
    }

    /// Read one device.
    ///
    /// # Errors
    ///
    /// Fails when the stored record cannot be decoded.
    pub fn device(&self, id: &str) -> Result<Option<DeviceRecord>> {
        let read = self.database.begin_read()?;
        let table = read.open_table(DEVICES)?;
        let Some(value) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_slice(value.value())?))
    }

    /// Load the persisted daemon identity.
    ///
    /// # Errors
    ///
    /// Fails when the stored record cannot be decoded.
    pub fn identity(&self) -> Result<Option<IdentityRecord>> {
        let read = self.database.begin_read()?;
        let table = read.open_table(IDENTITY)?;
        let Some(value) = table.get(&1u8)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_slice(value.value())?))
    }

    /// Serialize the identity into a buffer that is zeroized on drop.
    fn serialize_identity(record: &IdentityRecord) -> Result<Zeroizing<Vec<u8>>> {
        Ok(Zeroizing::new(serde_json::to_vec(record)?))
    }

    /// Store the daemon identity, replacing any previous value.
    ///
    /// # Errors
    ///
    /// Fails when the record cannot be serialized or written.
    pub fn set_identity(&self, record: &IdentityRecord) -> Result<()> {
        let value = Self::serialize_identity(record)?;
        let write = self.database.begin_write()?;
        {
            let mut table = write.open_table(IDENTITY)?;
            table.insert(&1u8, value.as_slice())?;
        }
        write.commit()?;
        self.invalidate_cache();
        Ok(())
    }

    /// Set or clear a device's certificate pin. The legacy pairing flag is
    /// derived from the pin, and both fields are written in one transaction.
    ///
    /// # Errors
    ///
    /// Fails when the read or write fails.
    pub fn set_trusted(&self, id: &str, pin: Option<[u8; 32]>) -> Result<bool> {
        let write = self.database.begin_write()?;
        {
            let mut table = write.open_table(DEVICES)?;
            let Some(value) = table.get(id)? else {
                return Ok(false);
            };
            let mut device: DeviceRecord = serde_json::from_slice(value.value())?;
            drop(value);
            device.paired = pin.is_some();
            device.certificate_fingerprint = pin;
            let value = serde_json::to_vec(&device)?;
            table.insert(id, value.as_slice())?;
        }
        write.commit()?;
        self.invalidate_cache();
        Ok(true)
    }

    /// List every device with a trust pin. A record with `paired = true` and no
    /// pin is not trusted and is absent.
    ///
    /// # Errors
    ///
    /// Fails when the read fails or a stored record cannot be decoded.
    pub fn trust_table(&self) -> Result<Vec<(String, [u8; 32])>> {
        let read = self.database.begin_read()?;
        let table = read.open_table(DEVICES)?;
        let mut pins = Vec::new();
        for entry in table.iter()? {
            let (key, value) = entry?;
            let device: DeviceRecord = serde_json::from_slice(value.value())?;
            if let Some(pin) = device.certificate_fingerprint {
                pins.push((key.value().to_string(), pin));
            }
        }
        Ok(pins)
    }

    /// Update a device's name and type from an authenticated identity. Trust
    /// and `last_seen` are preserved, and an unknown device is inserted
    /// unpaired.
    ///
    /// # Errors
    ///
    /// Fails when the record cannot be decoded or written.
    pub fn record_authenticated_identity(
        &self,
        id: &str,
        name: &str,
        device_type: &str,
    ) -> Result<()> {
        // Fast path: skip the write transaction and fsync when the stored name
        // and device type already match.
        {
            let read = self.database.begin_read()?;
            let table = read.open_table(DEVICES)?;
            if let Some(value) = table.get(id)? {
                let device: DeviceRecord = serde_json::from_slice(value.value())?;
                if device.name == name && device.device_type == device_type {
                    return Ok(());
                }
            };
        }
        let write = self.database.begin_write()?;
        {
            let mut table = write.open_table(DEVICES)?;
            let existing = match table.get(id)? {
                Some(value) => {
                    let mut device: DeviceRecord = serde_json::from_slice(value.value())?;
                    if device.name == name && device.device_type == device_type {
                        return Ok(());
                    }
                    device.name = name.to_string();
                    device.device_type = device_type.to_string();
                    Some(device)
                }
                None => None,
            };
            match existing {
                Some(device) => {
                    let value = serde_json::to_vec(&device)?;
                    table.insert(id, value.as_slice())?;
                }
                None => {
                    Self::insert_untrusted_device(&mut table, id, name, device_type, None)?;
                }
            }
        }
        write.commit()?;
        self.invalidate_cache();
        Ok(())
    }

    fn plugin_key(device_id: &str, plugin: &str) -> String {
        format!("{device_id}\u{1f}{plugin}")
    }

    fn global_plugin_key(plugin: &str) -> String {
        format!("*\u{1f}{plugin}")
    }

    fn plugin_prefix_range(prefix: &str) -> (String, String) {
        let start = format!("{prefix}\u{1f}");
        let end = format!("{prefix}\u{20}");
        (start, end)
    }

    /// List every paired (certificate-pinned) device in one read transaction,
    /// sorted by device ID.
    ///
    /// # Errors
    ///
    /// Fails when the read fails or a stored record cannot be decoded.
    pub fn paired_devices(&self) -> Result<Vec<DeviceRecord>> {
        let read = self.database.begin_read()?;
        let table = read.open_table(DEVICES)?;
        let mut paired = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            let device: DeviceRecord = serde_json::from_slice(value.value())?;
            if device.certificate_fingerprint.is_some() {
                paired.push(device);
            }
        }
        paired.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(paired)
    }

    /// Read all paired devices, global/per-device plugin overrides, and
    /// configurable daemon settings in a single `redb` read transaction using
    /// B-tree prefix range scans on `PLUGIN_STATE`.
    ///
    /// # Errors
    ///
    /// Fails when the read fails or a stored record cannot be decoded.
    pub fn gui_state_snapshot(&self) -> Result<GuiStateSnapshot> {
        let observed_gen = {
            let guard = self
                .read_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(ref cached) = guard.gui_state_snapshot {
                return Ok(cached.clone());
            }
            guard.generation
        };

        let read = self.database.begin_read()?;
        let devices_table = read.open_table(DEVICES)?;
        let mut paired_devices = Vec::new();
        for entry in devices_table.iter()? {
            let (_key, value) = entry?;
            let device: DeviceRecord = serde_json::from_slice(value.value())?;
            if device.certificate_fingerprint.is_some() {
                paired_devices.push(device);
            }
        }
        paired_devices.sort_by(|left, right| left.id.cmp(&right.id));

        let plugins_table = read.open_table(PLUGIN_STATE)?;
        let (global_start, global_end) = Self::plugin_prefix_range("*");
        let mut global_plugin_overrides = Vec::new();
        for entry in plugins_table.range(global_start.as_str()..global_end.as_str())? {
            let (key, value) = entry?;
            if let Some(plugin) = key.value().strip_prefix(global_start.as_str()) {
                global_plugin_overrides.push((plugin.to_string(), value.value() != 0));
            }
        }

        let mut device_plugin_overrides = Vec::with_capacity(paired_devices.len());
        for device in &paired_devices {
            let (dev_start, dev_end) = Self::plugin_prefix_range(&device.id);
            let mut overrides = Vec::new();
            for entry in plugins_table.range(dev_start.as_str()..dev_end.as_str())? {
                let (key, value) = entry?;
                if let Some(plugin) = key.value().strip_prefix(dev_start.as_str()) {
                    overrides.push((plugin.to_string(), value.value() != 0));
                }
            }
            if !overrides.is_empty() {
                device_plugin_overrides.push((device.id.clone(), overrides));
            }
        }

        let settings_table = read.open_table(SETTINGS)?;
        let configured_device_name = settings_table
            .get("device_name")?
            .map(|value| value.value().trim().to_string())
            .filter(|value| !value.is_empty());
        let configured_incoming_dir = settings_table
            .get("incoming_dir")?
            .map(|value| value.value().trim().to_string())
            .filter(|value| !value.is_empty());

        let snapshot = GuiStateSnapshot {
            paired_devices,
            global_plugin_overrides,
            device_plugin_overrides,
            configured_device_name,
            configured_incoming_dir,
        };
        {
            let mut guard = self
                .read_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.generation == observed_gen {
                guard.gui_state_snapshot = Some(snapshot.clone());
            }
        }
        Ok(snapshot)
    }

    /// List all stored device records sorted by device ID.
    ///
    /// # Errors
    ///
    /// Fails when the read fails or a stored record cannot be decoded.
    pub fn devices(&self) -> Result<Vec<DeviceRecord>> {
        let read = self.database.begin_read()?;
        let table = read.open_table(DEVICES)?;
        let mut records = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            let device: DeviceRecord = serde_json::from_slice(value.value())?;
            records.push(device);
        }
        Ok(records)
    }

    /// Set per-device plugin enablement.
    ///
    /// # Errors
    ///
    /// Fails when the device does not exist or the write fails.
    pub fn set_plugin_enabled(&self, device_id: &str, plugin: &str, enabled: bool) -> Result<()> {
        let key = Self::plugin_key(device_id, plugin);
        let write = self.database.begin_write()?;
        {
            let devices = write.open_table(DEVICES)?;
            if devices.get(device_id)?.is_none() {
                return Err(StoreError::Data(format!("unknown device {device_id}")));
            }
        }
        {
            let mut table = write.open_table(PLUGIN_STATE)?;
            table.insert(key.as_str(), u8::from(enabled))?;
        }
        write.commit()?;
        self.invalidate_cache();
        Ok(())
    }

    /// Clear a per-device plugin enablement override so it falls back to global
    /// or registry defaults.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn clear_plugin_enabled(&self, device_id: &str, plugin: &str) -> Result<bool> {
        let key = Self::plugin_key(device_id, plugin);
        let write = self.database.begin_write()?;
        let removed = {
            let mut table = write.open_table(PLUGIN_STATE)?;
            let existed = table.remove(key.as_str())?.is_some();
            existed
        };
        write.commit()?;
        if removed {
            self.invalidate_cache();
        }
        Ok(removed)
    }

    /// Read per-device plugin enablement.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn plugin_enabled(&self, device_id: &str, plugin: &str) -> Result<Option<bool>> {
        let key = Self::plugin_key(device_id, plugin);
        let read = self.database.begin_read()?;
        let table = read.open_table(PLUGIN_STATE)?;
        let enabled = table.get(key.as_str())?.map(|value| value.value() != 0);
        Ok(enabled)
    }

    /// List all per-device plugin overrides for `device_id`.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn device_plugin_overrides(&self, device_id: &str) -> Result<Vec<(String, bool)>> {
        let (start, end) = Self::plugin_prefix_range(device_id);
        let read = self.database.begin_read()?;
        let table = read.open_table(PLUGIN_STATE)?;
        let mut overrides = Vec::new();
        for entry in table.range(start.as_str()..end.as_str())? {
            let (key, value) = entry?;
            if let Some(plugin) = key.value().strip_prefix(start.as_str()) {
                overrides.push((plugin.to_string(), value.value() != 0));
            }
        }
        Ok(overrides)
    }

    /// Read global default enablement for `plugin`.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn global_plugin_enabled(&self, plugin: &str) -> Result<Option<bool>> {
        let key = Self::global_plugin_key(plugin);
        let read = self.database.begin_read()?;
        let table = read.open_table(PLUGIN_STATE)?;
        let enabled = table.get(key.as_str())?.map(|value| value.value() != 0);
        Ok(enabled)
    }

    /// Set or clear global default enablement for `plugin`.
    ///
    /// Accepts `true`/`false` directly as well as `Some(bool)` or `None` (which
    /// clears the global override).
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn set_global_plugin_enabled(
        &self,
        plugin: &str,
        enabled: impl Into<Option<bool>>,
    ) -> Result<()> {
        if plugin.is_empty() || plugin.chars().any(char::is_control) {
            return Err(StoreError::Data("invalid plugin name".to_string()));
        }
        let key = Self::global_plugin_key(plugin);
        let write = self.database.begin_write()?;
        {
            let mut table = write.open_table(PLUGIN_STATE)?;
            match enabled.into() {
                Some(flag) => {
                    table.insert(key.as_str(), u8::from(flag))?;
                }
                None => {
                    let _ = table.remove(key.as_str())?;
                }
            }
        }
        write.commit()?;
        self.invalidate_cache();
        Ok(())
    }

    /// List all global plugin enablement overrides.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn global_plugin_overrides(&self) -> Result<Vec<(String, bool)>> {
        let (start, end) = Self::plugin_prefix_range("*");
        let read = self.database.begin_read()?;
        let table = read.open_table(PLUGIN_STATE)?;
        let mut overrides = Vec::new();
        for entry in table.range(start.as_str()..end.as_str())? {
            let (key, value) = entry?;
            if let Some(plugin) = key.value().strip_prefix(start.as_str()) {
                overrides.push((plugin.to_string(), value.value() != 0));
            }
        }
        Ok(overrides)
    }

    /// Resolve effective persisted enablement for `(device_id, plugin)`:
    /// per-device override wins over global default, returning `None` when
    /// neither is set.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn effective_plugin_enabled(&self, device_id: &str, plugin: &str) -> Result<Option<bool>> {
        let device_key = Self::plugin_key(device_id, plugin);
        let global_key = Self::global_plugin_key(plugin);
        let read = self.database.begin_read()?;
        let table = read.open_table(PLUGIN_STATE)?;
        if let Some(value) = table.get(device_key.as_str())? {
            return Ok(Some(value.value() != 0));
        }
        let enabled = table
            .get(global_key.as_str())?
            .map(|value| value.value() != 0);
        Ok(enabled)
    }

    /// Resolve all effective persisted plugin overrides for `device_id` across
    /// `plugin_names` in one single `redb` read transaction (per-device override
    /// takes precedence over global default).
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn effective_plugin_overrides(
        &self,
        device_id: &str,
        plugin_names: &[&'static str],
    ) -> Result<Vec<(&'static str, bool)>> {
        let observed_gen = {
            let guard = self
                .read_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(ref cached) = guard.plugin_overrides {
                return Ok(cached.resolve(device_id, plugin_names));
            }
            guard.generation
        };

        let read = self.database.begin_read()?;
        let table = read.open_table(PLUGIN_STATE)?;
        let mut global = HashMap::new();
        let mut per_device: HashMap<String, HashMap<String, bool>> = HashMap::new();
        for entry in table.iter()? {
            let (key, value) = entry?;
            if let Some((scope, plugin)) = key.value().split_once('\u{1f}') {
                let flag = value.value() != 0;
                if scope == "*" {
                    global.insert(plugin.to_string(), flag);
                } else {
                    per_device
                        .entry(scope.to_string())
                        .or_default()
                        .insert(plugin.to_string(), flag);
                }
            }
        }
        let cache = CachedPluginOverrides { global, per_device };
        let overrides = cache.resolve(device_id, plugin_names);
        {
            let mut guard = self
                .read_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.generation == observed_gen {
                guard.plugin_overrides = Some(cache);
            }
        }
        Ok(overrides)
    }

    /// Read a setting.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        let read = self.database.begin_read()?;
        let table = read.open_table(SETTINGS)?;
        let setting = table.get(key)?.map(|value| value.value().to_string());
        Ok(setting)
    }

    /// Write or clear a setting.
    ///
    /// Accepts `"value"`, `Some("value")`, or `None` (which removes `key`).
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn set_setting<'a>(&self, key: &str, value: impl Into<Option<&'a str>>) -> Result<()> {
        let write = self.database.begin_write()?;
        {
            let mut table = write.open_table(SETTINGS)?;
            match value.into() {
                Some(val) => {
                    table.insert(key, val)?;
                }
                None => {
                    let _ = table.remove(key)?;
                }
            }
        }
        write.commit()?;
        self.invalidate_cache();
        Ok(())
    }

    /// Remove a setting by key, returning whether an entry existed.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn remove_setting(&self, key: &str) -> Result<bool> {
        let write = self.database.begin_write()?;
        let removed = {
            let mut table = write.open_table(SETTINGS)?;
            let existed = table.remove(key)?.is_some();
            existed
        };
        write.commit()?;
        if removed {
            self.invalidate_cache();
        }
        Ok(removed)
    }

    /// List all stored `(key, value)` settings in sorted key order.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn settings(&self) -> Result<Vec<(String, String)>> {
        let read = self.database.begin_read()?;
        let table = read.open_table(SETTINGS)?;
        let mut entries = Vec::new();
        for entry in table.iter()? {
            let (key, value) = entry?;
            entries.push((key.value().to_string(), value.value().to_string()));
        }
        Ok(entries)
    }

    /// Run a blocking store operation on the blocking pool.
    ///
    /// Use this from async device tasks. Direct calls block the Tokio worker
    /// while redb waits for the write lock.
    ///
    /// # Errors
    ///
    /// Fails when the operation fails or the blocking task cannot be joined.
    pub async fn run_blocking<T, F>(self: Arc<Self>, operation: F) -> Result<T>
    where
        F: FnOnce(&Store) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        tokio::task::spawn_blocking(move || operation(&self))
            .await
            .map_err(|error| StoreError::TaskJoin(error.to_string()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path().join("state.db")).unwrap();
        (directory, store)
    }

    fn device(id: &str, name: &str) -> DeviceRecord {
        DeviceRecord {
            id: id.to_string(),
            name: name.to_string(),
            device_type: "phone".to_string(),
            paired: false,
            last_seen: Some(1_700_000_000),
            certificate_fingerprint: None,
        }
    }

    fn identity_record() -> IdentityRecord {
        IdentityRecord {
            device_id: "a".repeat(32),
            cert_der: vec![1, 2, 3],
            key_der: vec![4, 5, 6],
        }
    }

    /// Write the v0.2.0 schema: devices, plugin state and settings, with no
    /// `identity_v1` table and no `certificate_fingerprint` field.
    fn write_v020_state(path: &Path, paired: bool) {
        let database = Database::create(path).unwrap();
        let write = database.begin_write().unwrap();
        {
            let device_id = "a".repeat(32);
            let mut devices = write.open_table(DEVICES).unwrap();
            let record = serde_json::json!({
                "id": "a",
                "name": "Phone",
                "device_type": "phone",
                "paired": paired,
                "last_seen": 1_700_000_000_i64,
            });
            let value = serde_json::to_vec(&record).unwrap();
            devices.insert("a", value.as_slice()).unwrap();

            let mut plugins = write.open_table(PLUGIN_STATE).unwrap();
            plugins.insert("a\u{1f}ping", 1).unwrap();

            let mut settings = write.open_table(SETTINGS).unwrap();
            settings.insert("device_id", device_id.as_str()).unwrap();
        }
        write.commit().unwrap();
    }

    #[test]
    fn initialize_is_idempotent() {
        let (_directory, store) = test_store();
        store.initialize().unwrap();
        store.initialize().unwrap();
    }

    #[test]
    fn devices_round_trip() {
        let (_directory, store) = test_store();
        let mut record = device("a", "Phone");
        store.upsert_device(&record).unwrap();
        assert_eq!(store.device("a").unwrap(), Some(record.clone()));

        record.name = "Renamed".to_string();
        record.paired = true;
        store.upsert_device(&record).unwrap();
        assert_eq!(store.device("a").unwrap(), Some(record));
    }

    #[test]
    fn discovery_update_preserves_pairing_trust_and_identity() {
        let (_directory, store) = test_store();
        store.upsert_device(&device("a", "Phone")).unwrap();
        let pin = [9u8; 32];
        assert!(store.set_trusted("a", Some(pin)).unwrap());

        store
            .record_discovery("a", "Spoofed name", "laptop", Some(1_700_000_100))
            .unwrap();

        let record = store.device("a").unwrap().unwrap();
        assert!(record.paired);
        assert_eq!(record.certificate_fingerprint, Some(pin));
        assert_eq!(record.id, "a");
        assert_eq!(record.name, "Phone");
        assert_eq!(record.device_type, "phone");
        assert_eq!(record.last_seen, Some(1_700_000_100));
    }

    #[test]
    fn paired_devices_and_gui_state_snapshot_read_in_single_txn() {
        let (_directory, store) = test_store();
        store.upsert_device(&device("b_dev", "Phone B")).unwrap();
        store.upsert_device(&device("a_dev", "Phone A")).unwrap();
        store.upsert_device(&device("u_dev", "Unpaired")).unwrap();
        store.set_trusted("b_dev", Some([0xBB; 32])).unwrap();
        store.set_trusted("a_dev", Some([0xAA; 32])).unwrap();
        store.set_global_plugin_enabled("ping", false).unwrap();
        store.set_plugin_enabled("a_dev", "ping", true).unwrap();
        store.set_plugin_enabled("a_dev", "battery", false).unwrap();
        store.set_setting("device_name", "Lab Box").unwrap();
        store.set_setting("incoming_dir", "  /tmp/in  ").unwrap();

        let paired = store.paired_devices().unwrap();
        assert_eq!(paired.len(), 2);
        assert_eq!(paired[0].id, "a_dev");
        assert_eq!(paired[1].id, "b_dev");

        let snap = store.gui_state_snapshot().unwrap();
        assert_eq!(snap.paired_devices, paired);
        assert_eq!(
            snap.global_plugin_overrides,
            vec![("ping".to_string(), false)]
        );
        assert_eq!(
            snap.device_plugin_overrides,
            vec![(
                "a_dev".to_string(),
                vec![("battery".to_string(), false), ("ping".to_string(), true)]
            )]
        );
        assert_eq!(snap.configured_device_name.as_deref(), Some("Lab Box"));
        assert_eq!(snap.configured_incoming_dir.as_deref(), Some("/tmp/in"));
    }

    #[test]
    fn discovery_inserts_an_unpaired_device() {
        let (_directory, store) = test_store();
        store
            .record_discovery("b", "Tablet", "tablet", Some(1_700_000_200))
            .unwrap();

        let record = store.device("b").unwrap().unwrap();
        assert_eq!(record.name, "Tablet");
        assert_eq!(record.device_type, "tablet");
        assert!(!record.paired);
        assert_eq!(record.certificate_fingerprint, None);
        assert_eq!(record.last_seen, Some(1_700_000_200));
    }

    fn untrusted_id(index: usize) -> String {
        format!("u{index:031x}")
    }

    #[test]
    fn discovery_evicts_the_oldest_untrusted_device_at_the_cap() {
        let (_directory, store) = test_store();

        let mut paired = device("paired", "Paired");
        paired.paired = true;
        paired.last_seen = Some(0);
        store.upsert_device(&paired).unwrap();

        let mut trusted = device("trusted", "Trusted");
        trusted.last_seen = Some(0);
        store.upsert_device(&trusted).unwrap();
        assert!(store.set_trusted("trusted", Some([4u8; 32])).unwrap());

        for index in 0..=MAX_UNTRUSTED_DEVICES {
            store
                .record_discovery(
                    &untrusted_id(index),
                    "Phone",
                    "phone",
                    Some(index as i64 + 1),
                )
                .unwrap();
        }

        assert!(
            store.device(&untrusted_id(0)).unwrap().is_none(),
            "the oldest unpaired device is evicted"
        );
        let next = store.device(&untrusted_id(1)).unwrap().unwrap();
        assert_eq!(next.last_seen, Some(2));
        let newest = store
            .device(&untrusted_id(MAX_UNTRUSTED_DEVICES))
            .unwrap()
            .unwrap();
        assert_eq!(newest.last_seen, Some(MAX_UNTRUSTED_DEVICES as i64 + 1));
        assert!(
            store.device("paired").unwrap().unwrap().paired,
            "a paired row older than every unpaired row is kept"
        );
        let trusted = store.device("trusted").unwrap().unwrap();
        assert_eq!(trusted.certificate_fingerprint, Some([4u8; 32]));
    }

    #[test]
    fn authenticated_identity_insert_evicts_the_oldest_untrusted_device() {
        let (_directory, store) = test_store();

        let mut paired = device("paired", "Paired");
        paired.paired = true;
        paired.last_seen = Some(0);
        store.upsert_device(&paired).unwrap();

        let mut trusted = device("trusted", "Trusted");
        trusted.last_seen = Some(0);
        store.upsert_device(&trusted).unwrap();
        assert!(store.set_trusted("trusted", Some([5u8; 32])).unwrap());

        for index in 0..MAX_UNTRUSTED_DEVICES {
            store
                .record_discovery(
                    &untrusted_id(index),
                    "Phone",
                    "phone",
                    Some(index as i64 + 1),
                )
                .unwrap();
        }

        store
            .record_authenticated_identity("authenticated", "New phone", "phone")
            .unwrap();

        assert!(
            store.device(&untrusted_id(0)).unwrap().is_none(),
            "the oldest unpaired, unpinned device is evicted"
        );
        assert!(store.device(&untrusted_id(1)).unwrap().is_some());
        let inserted = store.device("authenticated").unwrap().unwrap();
        assert_eq!(inserted.name, "New phone");
        assert!(!inserted.paired);
        assert_eq!(inserted.certificate_fingerprint, None);
        assert!(
            store.device("paired").unwrap().unwrap().paired,
            "a paired row is kept"
        );
        assert_eq!(
            store
                .device("trusted")
                .unwrap()
                .unwrap()
                .certificate_fingerprint,
            Some([5u8; 32]),
            "a pinned row is kept"
        );
    }

    #[test]
    fn trust_writes_pairing_and_pin_together() {
        let (_directory, store) = test_store();
        store.upsert_device(&device("a", "Phone")).unwrap();
        let pin = [7u8; 32];

        assert!(store.set_trusted("a", Some(pin)).unwrap());
        let record = store.device("a").unwrap().unwrap();
        assert!(record.paired);
        assert_eq!(record.certificate_fingerprint, Some(pin));
        assert_eq!(store.trust_table().unwrap(), vec![("a".to_string(), pin)]);

        assert!(store.set_trusted("a", None).unwrap());
        let record = store.device("a").unwrap().unwrap();
        assert!(!record.paired);
        assert_eq!(record.certificate_fingerprint, None);
        assert!(store.trust_table().unwrap().is_empty());

        assert!(!store.set_trusted("missing", Some(pin)).unwrap());
    }

    #[test]
    fn authenticated_identity_updates_name_and_type_without_clearing_trust() {
        let (_directory, store) = test_store();
        store.upsert_device(&device("a", "Phone")).unwrap();
        let pin = [3u8; 32];
        assert!(store.set_trusted("a", Some(pin)).unwrap());

        store
            .record_authenticated_identity("a", "Phone (TLS)", "laptop")
            .unwrap();

        let record = store.device("a").unwrap().unwrap();
        assert_eq!(record.name, "Phone (TLS)");
        assert_eq!(record.device_type, "laptop");
        assert!(record.paired);
        assert_eq!(record.certificate_fingerprint, Some(pin));
        assert_eq!(record.last_seen, Some(1_700_000_000));

        store
            .record_authenticated_identity("b", "New phone", "phone")
            .unwrap();
        let record = store.device("b").unwrap().unwrap();
        assert_eq!(record.name, "New phone");
        assert!(!record.paired);
        assert_eq!(record.certificate_fingerprint, None);
        assert_eq!(record.last_seen, None);
    }

    #[test]
    #[allow(unsafe_code)]
    fn identity_record_zeroizes_its_key_on_drop() {
        // Observing freed memory is unsafe, so this checks the function Drop
        // calls and the marker trait that guards the contract.
        fn assert_zeroize_on_drop<T: ZeroizeOnDrop>() {}
        assert_zeroize_on_drop::<IdentityRecord>();

        let mut record = identity_record();
        let key_len = record.key_der.len();
        record.zeroize();
        assert!(record.key_der.is_empty(), "zeroize clears the key Vec");
        let zeroed = record.key_der.spare_capacity_mut();
        assert!(
            zeroed.len() >= key_len,
            "the clear exposes the key allocation"
        );
        for (index, byte) in zeroed[..key_len].iter().enumerate() {
            // SAFETY: zeroize wrote zeros to the first key_len bytes before it
            // cleared the Vec, and the Vec still owns the allocation.
            assert_eq!(
                unsafe { *byte.assume_init_ref() },
                0,
                "key byte {index} is zero"
            );
        }
    }

    #[test]
    fn identity_round_trips_and_persists_across_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.db");
        let record = identity_record();
        {
            let store = Store::open(&path).unwrap();
            assert!(store.identity().unwrap().is_none());
            store.set_identity(&record).unwrap();

            let loaded = store.identity().unwrap().expect("saved identity loads");
            assert_eq!(loaded.device_id, record.device_id);
            assert_eq!(loaded.cert_der, record.cert_der);
            assert_eq!(loaded.key_der, record.key_der);
        }

        let store = Store::open(&path).unwrap();
        let loaded = store.identity().unwrap().expect("identity survives reopen");
        assert_eq!(loaded.device_id, record.device_id);
        assert_eq!(loaded.cert_der, record.cert_der);
        assert_eq!(loaded.key_der, record.key_der);
    }

    #[test]
    fn identity_serialization_buffer_is_zeroizing() {
        // The buffer type is the guard: any early return in set_identity drops
        // it through Zeroizing, which zeroizes the serialized key.
        let record = identity_record();
        let buffer: Zeroizing<Vec<u8>> = Store::serialize_identity(&record).unwrap();
        assert_eq!(
            buffer.as_slice(),
            serde_json::to_vec(&record).unwrap().as_slice(),
            "the zeroizing buffer carries the bytes the store writes"
        );
    }

    #[test]
    fn identity_schema_round_trips_unchanged() {
        let record = identity_record();
        let json = serde_json::json!({
            "device_id": record.device_id.as_str(),
            "cert_der": [1, 2, 3],
            "key_der": [4, 5, 6],
        });
        assert_eq!(serde_json::to_value(&record).unwrap(), json);
        let decoded: IdentityRecord = serde_json::from_value(json).unwrap();
        assert!(decoded == record, "round trip preserves the record");
    }

    #[test]
    fn malformed_identity_record_is_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.db");
        {
            let database = Database::create(&path).unwrap();
            let write = database.begin_write().unwrap();
            {
                let malformed = br#"{"device_id":"a","key_der":[4,5,6],"cert_der":"not bytes"}"#;
                let mut identity = write.open_table(IDENTITY).unwrap();
                identity.insert(&1u8, &malformed[..]).unwrap();
            }
            write.commit().unwrap();
        }

        let store = Store::open(&path).unwrap();
        assert!(matches!(store.identity(), Err(StoreError::Json(_))));
    }

    #[test]
    fn malformed_identity_key_is_rejected() {
        let record = br#"{"device_id":"a","cert_der":[1],"key_der":[4,5,300]}"#;
        assert!(serde_json::from_slice::<IdentityRecord>(record).is_err());
    }

    #[test]
    fn v020_state_opens_without_identity() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.db");
        write_v020_state(&path, false);

        let store = Store::open(&path).unwrap();
        // identity() opens the table, so this also proves initialize created it.
        assert!(store.identity().unwrap().is_none());
        let device_id = "a".repeat(32);
        assert_eq!(
            store.setting("device_id").unwrap().as_deref(),
            Some(device_id.as_str())
        );
        assert_eq!(store.plugin_enabled("a", "ping").unwrap(), Some(true));
        let record = store.device("a").unwrap().expect("device survives");
        assert_eq!(record.name, "Phone");
        assert_eq!(record.certificate_fingerprint, None);
    }

    #[test]
    fn v020_paired_device_without_pin_is_untrusted() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.db");
        write_v020_state(&path, true);

        let store = Store::open(&path).unwrap();
        let record = store.device("a").unwrap().unwrap();
        assert!(record.paired);
        assert_eq!(record.certificate_fingerprint, None);
        assert!(store.trust_table().unwrap().is_empty());
    }

    #[test]
    fn pre_audit_identity_v1_loads() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.db");
        let device_id = "b".repeat(32);
        {
            let database = Database::create(&path).unwrap();
            let write = database.begin_write().unwrap();
            {
                let record = serde_json::json!({
                    "device_id": device_id.as_str(),
                    "cert_der": [1, 2, 3],
                    "key_der": [4, 5, 6],
                });
                let value = serde_json::to_vec(&record).unwrap();
                let mut identity = write.open_table(IDENTITY).unwrap();
                identity.insert(&1u8, value.as_slice()).unwrap();

                let mut settings = write.open_table(SETTINGS).unwrap();
                settings.insert("device_id", device_id.as_str()).unwrap();
            }
            write.commit().unwrap();
        }

        let store = Store::open(&path).unwrap();
        let record = store.identity().unwrap().expect("pre-audit identity loads");
        assert_eq!(record.device_id, device_id);
        assert_eq!(record.cert_der, vec![1, 2, 3]);
        assert_eq!(record.key_der, vec![4, 5, 6]);
    }

    #[test]
    fn plugin_state_is_per_device() {
        let (_directory, store) = test_store();
        store.upsert_device(&device("a", "Phone")).unwrap();
        assert_eq!(store.plugin_enabled("a", "ping").unwrap(), None);
        store.set_plugin_enabled("a", "ping", false).unwrap();
        assert_eq!(store.plugin_enabled("a", "ping").unwrap(), Some(false));
        store.set_plugin_enabled("a", "ping", true).unwrap();
        assert_eq!(store.plugin_enabled("a", "ping").unwrap(), Some(true));
    }

    #[test]
    fn plugin_state_requires_known_device() {
        let (_directory, store) = test_store();
        assert!(store.set_plugin_enabled("missing", "ping", true).is_err());
    }

    #[test]
    fn settings_round_trip_and_removal() {
        let (_directory, store) = test_store();
        assert_eq!(store.setting("device_id").unwrap(), None);
        store.set_setting("device_id", "abc").unwrap();
        assert_eq!(store.setting("device_id").unwrap().as_deref(), Some("abc"));
        store.set_setting("device_id", Some("def")).unwrap();
        assert_eq!(store.setting("device_id").unwrap().as_deref(), Some("def"));
        store.set_setting("device_name", "Workstation").unwrap();
        assert_eq!(
            store.settings().unwrap(),
            vec![
                ("device_id".to_string(), "def".to_string()),
                ("device_name".to_string(), "Workstation".to_string()),
            ]
        );
        store.set_setting("device_id", None).unwrap();
        assert_eq!(store.setting("device_id").unwrap(), None);
        assert!(store.remove_setting("device_name").unwrap());
        assert!(!store.remove_setting("device_name").unwrap());
        assert!(store.settings().unwrap().is_empty());
    }

    #[test]
    fn global_and_per_device_plugin_defaults_precedence() {
        let (_directory, store) = test_store();
        store.upsert_device(&device("dev1", "Phone")).unwrap();

        assert_eq!(store.global_plugin_enabled("ping").unwrap(), None);
        assert_eq!(
            store.effective_plugin_enabled("dev1", "ping").unwrap(),
            None
        );

        store.set_global_plugin_enabled("ping", false).unwrap();
        store
            .set_global_plugin_enabled("share", Some(true))
            .unwrap();
        assert_eq!(store.global_plugin_enabled("ping").unwrap(), Some(false));
        assert_eq!(
            store.effective_plugin_enabled("dev1", "ping").unwrap(),
            Some(false)
        );
        assert_eq!(
            store.global_plugin_overrides().unwrap(),
            vec![("ping".to_string(), false), ("share".to_string(), true)]
        );

        // Per-device override takes precedence over global default.
        store.set_plugin_enabled("dev1", "ping", true).unwrap();
        assert_eq!(
            store.effective_plugin_enabled("dev1", "ping").unwrap(),
            Some(true)
        );
        assert_eq!(
            store.device_plugin_overrides("dev1").unwrap(),
            vec![("ping".to_string(), true)]
        );

        // Clearing per-device override falls back to global default.
        assert!(store.clear_plugin_enabled("dev1", "ping").unwrap());
        assert_eq!(
            store.effective_plugin_enabled("dev1", "ping").unwrap(),
            Some(false)
        );

        // Clearing global override returns None.
        store.set_global_plugin_enabled("ping", None).unwrap();
        assert_eq!(store.global_plugin_enabled("ping").unwrap(), None);
        assert_eq!(
            store.effective_plugin_enabled("dev1", "ping").unwrap(),
            None
        );
        assert!(store.set_global_plugin_enabled("", true).is_err());
    }

    #[tokio::test]
    async fn blocking_operations_can_run_off_the_async_worker() {
        let (_directory, store) = test_store();
        let store = Arc::new(store);
        store
            .clone()
            .run_blocking(|store| store.set_setting("mode", "async"))
            .await
            .unwrap();
        assert_eq!(store.setting("mode").unwrap().as_deref(), Some("async"));
    }

    #[test]
    fn file_store_persists() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.db");
        {
            let store = Store::open(&path).unwrap();
            store.upsert_device(&device("a", "Phone")).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.device("a").unwrap().unwrap().name, "Phone");
    }

    #[test]
    fn store_reopens_recovers_and_compacts_cleanly() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.db");
        {
            let store = Store::open(&path).unwrap();
            let mut dev = device("dev-paired", "Phone");
            dev.paired = true;
            dev.certificate_fingerprint = Some([7u8; 32]);
            store.upsert_device(&dev).unwrap();
            store
                .set_global_plugin_enabled("ping", Some(false))
                .unwrap();
            store
                .set_global_plugin_enabled("share", Some(true))
                .unwrap();
            store
                .set_plugin_enabled("dev-paired", "ping", true)
                .unwrap();

            // Churn temporary settings + global overrides to create free pages.
            for idx in 0..80 {
                let id = format!("churn-{idx:03}");
                store.set_setting(&id, "payload-data-padding").unwrap();
                store.set_global_plugin_enabled(&id, Some(true)).unwrap();
            }
            for idx in 0..80 {
                let id = format!("churn-{idx:03}");
                store.set_setting(&id, None).unwrap();
                store.set_global_plugin_enabled(&id, None).unwrap();
            }
        }

        let mut reopened = Store::open(&path).unwrap();
        let _compacted = reopened.compact().expect("compaction succeeds");

        assert_eq!(reopened.paired_devices().unwrap().len(), 1);
        assert_eq!(
            reopened
                .effective_plugin_overrides("dev-paired", &["ping", "share", "battery"])
                .unwrap(),
            vec![("ping", true), ("share", true)]
        );
        assert_eq!(reopened.devices().unwrap().len(), 1);
    }

    #[test]
    fn store_concurrent_reads_and_writes_stay_consistent() {
        let (_directory, store) = test_store();
        let store = Arc::new(store);
        let mut dev = device("dev-conc", "Phone");
        dev.paired = true;
        dev.certificate_fingerprint = Some([3u8; 32]);
        store.upsert_device(&dev).unwrap();
        store
            .set_global_plugin_enabled("ping", Some(false))
            .unwrap();

        let writer_store = Arc::clone(&store);
        let writer = std::thread::spawn(move || {
            for idx in 0..40u32 {
                let val = format!("Desktop-{idx}");
                writer_store
                    .set_setting("device_name", val.as_str())
                    .unwrap();
                writer_store
                    .set_plugin_enabled("dev-conc", "ping", idx % 2 == 0)
                    .unwrap();
            }
        });

        let mut readers = Vec::new();
        for _ in 0..8 {
            let reader_store = Arc::clone(&store);
            readers.push(std::thread::spawn(move || {
                for _ in 0..40 {
                    let snap = reader_store.gui_state_snapshot().unwrap();
                    assert_eq!(snap.paired_devices.len(), 1);
                    assert_eq!(snap.paired_devices[0].id, "dev-conc");
                    let eff = reader_store
                        .effective_plugin_overrides("dev-conc", &["ping", "share"])
                        .unwrap();
                    assert_eq!(eff.len(), 1);
                    assert_eq!(eff[0].0, "ping");
                }
            }));
        }

        writer.join().unwrap();
        for reader in readers {
            reader.join().unwrap();
        }
    }

    #[test]
    fn stats_reports_counts_and_file_size_in_one_txn() {
        let (_directory, store) = test_store();
        let initial = store.stats().unwrap();
        assert!(initial.file_bytes > 0);
        assert_eq!(initial.device_count, 0);
        assert_eq!(initial.paired_count, 0);
        assert_eq!(initial.plugin_override_count, 0);
        assert_eq!(initial.setting_count, 0);
        assert!(!initial.has_identity);

        store.upsert_device(&device("paired-1", "Phone")).unwrap();
        store.set_trusted("paired-1", Some([0x11; 32])).unwrap();
        store
            .upsert_device(&device("unpaired-1", "Tablet"))
            .unwrap();
        store.set_global_plugin_enabled("ping", false).unwrap();
        store.set_plugin_enabled("paired-1", "ping", true).unwrap();
        store.set_setting("device_name", "Workstation").unwrap();
        store.set_identity(&identity_record()).unwrap();

        let stats = store.stats().unwrap();
        assert!(stats.file_bytes > 0);
        assert_eq!(stats.device_count, 2);
        assert_eq!(stats.paired_count, 1);
        assert_eq!(stats.plugin_override_count, 2);
        assert_eq!(stats.setting_count, 1);
        assert!(stats.has_identity);
    }

    #[test]
    fn open_with_auto_compact_respects_threshold_and_preserves_data() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.db");
        {
            let store = Store::open(&path).unwrap();
            store.upsert_device(&device("keep-me", "Phone")).unwrap();
            store.set_trusted("keep-me", Some([0x22; 32])).unwrap();
            for idx in 0..40 {
                let key = format!("temp-{idx:03}");
                store.set_setting(&key, "padding-bytes-0123456789").unwrap();
            }
            for idx in 0..40 {
                let key = format!("temp-{idx:03}");
                store.set_setting(&key, None).unwrap();
            }
        }

        // High threshold skips compaction cleanly.
        {
            let (store, compacted) =
                Store::open_with_auto_compact(&path, u64::MAX).expect("open high threshold");
            assert!(!compacted);
            assert_eq!(store.stats().unwrap().paired_count, 1);
        }

        // Low threshold invokes compaction without losing persisted records.
        {
            let (store, _compacted) =
                Store::open_with_auto_compact(&path, 1).expect("open low threshold");
            let stats = store.stats().unwrap();
            assert_eq!(stats.device_count, 1);
            assert_eq!(stats.paired_count, 1);
            assert_eq!(stats.setting_count, 0);
            assert_eq!(store.device("keep-me").unwrap().unwrap().name, "Phone");
        }
    }
}
