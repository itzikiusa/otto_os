//! Encrypted secrets file: ONE random 256-bit master key in the macOS Keychain
//! (a single generic-password item), every secret in `<data_dir>/secrets.enc`
//! sealed with it (AES-256-GCM via `ring`, authenticated — a flipped byte or a
//! wrong key fails to open instead of yielding garbage).
//!
//! Why not one Keychain item per secret: an ad-hoc re-signed `ottod` fails the
//! item ACL match on every rebuild, so per-item storage re-prompts once PER
//! SECRET. With a master key it is at most one prompt per rebuild, and the
//! values are never on disk in plaintext.
//!
//! File format: `MAGIC (8) ‖ nonce (12) ‖ ciphertext ‖ tag (16)`; the AAD is
//! `MAGIC`, the plaintext a JSON object `{key: value}`. Writes are atomic
//! (temp sibling, `fsync`, `rename`, directory `fsync`) and 0600.
//!
//! Keychain access never blocks a caller indefinitely: [`MasterKeyCell`] runs
//! the Keychain call on its own thread and waits at most a bounded time; a
//! dialog still waiting for the user surfaces as a "locked" error (and as
//! `key_state: "locked"` in the status), not a parked thread.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use otto_core::secrets::SecretStore;
use otto_core::{Error, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};

/// File name of the encrypted store under the data dir.
pub const ENCRYPTED_FILE: &str = "secrets.enc";
/// Keychain account (under [`crate::SERVICE_NAME`]) holding the master key.
pub const MASTER_KEY_ACCOUNT: &str = "otto-secrets-master-key-v1";
/// Leading bytes of every encrypted file (also the AEAD associated data).
const MAGIC: &[u8; 8] = b"OTTOSEC1";
const TAG_LEN: usize = 16;
/// How long a caller waits for the Keychain before getting "locked".
pub const DEFAULT_KEY_TIMEOUT: Duration = Duration::from_secs(8);
/// After a failed Keychain read (denied, error) don't re-ask more often than this.
const KEY_RETRY_AFTER: Duration = Duration::from_secs(30);

/// 256-bit master key. Zeroed on drop (best effort — copies made by the
/// allocator or the Keychain framework are out of our reach).
pub struct MasterKey([u8; 32]);

impl MasterKey {
    pub fn from_bytes(b: [u8; 32]) -> Self {
        Self(b)
    }

    /// A fresh key from the OS CSPRNG.
    pub fn generate() -> Result<Self> {
        let mut b = [0u8; 32];
        SystemRandom::new()
            .fill(&mut b)
            .map_err(|_| Error::Internal("secrets: no system randomness".into()))?;
        Ok(Self(b))
    }

    fn aead(&self) -> Result<LessSafeKey> {
        let k = UnboundKey::new(&AES_256_GCM, &self.0)
            .map_err(|_| Error::Internal("secrets: bad master key".into()))?;
        Ok(LessSafeKey::new(k))
    }

    pub(crate) fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    fn from_hex(s: &str) -> Result<Self> {
        let v = hex::decode(s.trim())
            .map_err(|_| Error::Internal("secrets: master key item is malformed".into()))?;
        let b: [u8; 32] = v
            .try_into()
            .map_err(|_| Error::Internal("secrets: master key item has the wrong length".into()))?;
        Ok(Self(b))
    }
}

/// Redacted: a key must never reach a log line.
impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey(<redacted>)")
    }
}

impl Drop for MasterKey {
    fn drop(&mut self) {
        for b in self.0.iter_mut() {
            // SAFETY: `b` is a valid, aligned &mut u8; volatile so the wipe
            // isn't optimised away as a dead store.
            unsafe { std::ptr::write_volatile(b, 0) };
        }
    }
}

/// Where the master key lives. Production: [`KeychainMasterKey`]; tests use an
/// in-memory source.
pub trait MasterKeySource: Send + Sync {
    /// The stored key, or `None` when none was ever created.
    fn load(&self) -> Result<Option<MasterKey>>;
    /// Store `key` as the master key (first use only).
    fn store(&self, key: &MasterKey) -> Result<()>;
}

/// The single Keychain item holding the master key.
#[derive(Debug, Default, Clone)]
pub struct KeychainMasterKey;

impl KeychainMasterKey {
    fn entry() -> Result<keyring::Entry> {
        keyring::Entry::new(crate::SERVICE_NAME, MASTER_KEY_ACCOUNT)
            .map_err(|e| Error::Internal(format!("keychain master-key entry: {e}")))
    }
}

impl MasterKeySource for KeychainMasterKey {
    fn load(&self) -> Result<Option<MasterKey>> {
        match Self::entry()?.get_password() {
            Ok(v) => MasterKey::from_hex(&v).map(Some),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Internal(format!("keychain master-key read: {e}"))),
        }
    }

    fn store(&self, key: &MasterKey) -> Result<()> {
        Self::entry()?
            .set_password(&key.to_hex())
            .map_err(|e| Error::Internal(format!("keychain master-key write: {e}")))
    }
}

/// Why the master key isn't available right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    /// The Keychain didn't answer in time (locked, or a dialog is waiting for
    /// the user). Retrying later may succeed; nothing was changed.
    Locked,
    /// No master key exists yet (and the caller didn't ask to create one).
    Missing,
    /// The Keychain refused or failed (message has no secret material).
    Failed(String),
}

impl From<KeyError> for Error {
    fn from(e: KeyError) -> Self {
        match e {
            KeyError::Locked => Error::Upstream(
                "secret store locked: the macOS Keychain did not answer (locked, or an \
                 access prompt is waiting) — unlock it / approve the prompt and retry"
                    .into(),
            ),
            KeyError::Missing => Error::Conflict(
                "secret store: secrets.enc exists but its master key is missing from the \
                 Keychain — restore the \"Otto\" Keychain item (picked up within a minute), \
                 or use Settings → Secrets → Reset secret store (the unreadable file is \
                 moved aside, not deleted)"
                    .into(),
            ),
            KeyError::Failed(m) => Error::Internal(format!("secret store: {m}")),
        }
    }
}

enum KeyState {
    Idle,
    Loading,
    Ready(Arc<MasterKey>),
    /// No key, as of `Instant` — re-probed after the retry interval, so a
    /// restored Keychain item is picked up without a daemon restart (S7-305).
    Missing(Instant),
    Failed(String, Instant),
}

struct CellInner {
    state: Mutex<KeyState>,
    cv: Condvar,
}

/// Lazily-loaded master key with a bounded wait. The Keychain call runs on a
/// dedicated thread; callers wait at most `timeout` for it and otherwise get
/// [`KeyError::Locked`] while the call keeps going in the background (one in
/// flight at a time — a later caller joins it instead of stacking prompts).
pub struct MasterKeyCell {
    source: Arc<dyn MasterKeySource>,
    timeout: Duration,
    /// How long a `Missing` / `Failed` answer is cached before the Keychain
    /// is asked again.
    retry_after: Duration,
    inner: Arc<CellInner>,
}

impl MasterKeyCell {
    pub fn new(source: Arc<dyn MasterKeySource>, timeout: Duration) -> Self {
        Self {
            source,
            timeout,
            retry_after: KEY_RETRY_AFTER,
            inner: Arc::new(CellInner {
                state: Mutex::new(KeyState::Idle),
                cv: Condvar::new(),
            }),
        }
    }

    /// Override how long a `Missing` / `Failed` answer is cached (tests).
    pub fn with_retry_after(mut self, retry_after: Duration) -> Self {
        self.retry_after = retry_after;
        self
    }

    /// `"unlocked"` (key in memory), `"locked"` (a Keychain call is waiting),
    /// `"not_loaded"` (never asked / no key yet) or `"error"`.
    pub fn state_label(&self) -> &'static str {
        match &*self.inner.state.lock().unwrap_or_else(|p| p.into_inner()) {
            KeyState::Ready(_) => "unlocked",
            KeyState::Loading => "locked",
            KeyState::Idle | KeyState::Missing(_) => "not_loaded",
            KeyState::Failed(..) => "error",
        }
    }

    /// The master key. With `create`, a missing key is generated and stored
    /// (first secret ever written); without it, a missing key is
    /// [`KeyError::Missing`].
    pub fn fetch(&self, create: bool) -> std::result::Result<Arc<MasterKey>, KeyError> {
        let deadline = Instant::now() + self.timeout;
        let mut st = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            match &*st {
                KeyState::Ready(k) => return Ok(k.clone()),
                KeyState::Missing(at) if !create && at.elapsed() < self.retry_after => {
                    return Err(KeyError::Missing)
                }
                KeyState::Failed(m, at) if at.elapsed() < self.retry_after => {
                    return Err(KeyError::Failed(m.clone()))
                }
                KeyState::Loading => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(KeyError::Locked);
                    }
                    let (g, _) = self
                        .inner
                        .cv
                        .wait_timeout(st, deadline - now)
                        .unwrap_or_else(|p| p.into_inner());
                    st = g;
                }
                // Idle, Missing+create, or a Missing/Failed past its back-off.
                _ => {
                    *st = KeyState::Loading;
                    let source = self.source.clone();
                    let inner = self.inner.clone();
                    let spawned = std::thread::Builder::new()
                        .name("otto-keychain-master".into())
                        .spawn(move || {
                            let next = match load_or_create(&*source, create) {
                                Ok(Some(k)) => KeyState::Ready(Arc::new(k)),
                                Ok(None) => KeyState::Missing(Instant::now()),
                                Err(e) => KeyState::Failed(e.to_string(), Instant::now()),
                            };
                            *inner.state.lock().unwrap_or_else(|p| p.into_inner()) = next;
                            inner.cv.notify_all();
                        });
                    if let Err(e) = spawned {
                        *st = KeyState::Idle;
                        return Err(KeyError::Failed(format!("keychain thread: {e}")));
                    }
                }
            }
        }
    }
}

fn load_or_create(src: &dyn MasterKeySource, create: bool) -> Result<Option<MasterKey>> {
    if let Some(k) = src.load()? {
        return Ok(Some(k));
    }
    if !create {
        return Ok(None);
    }
    let k = MasterKey::generate()?;
    src.store(&k)?;
    // Read it back: a store that "succeeded" but can't be read would make
    // every later secret unrecoverable.
    match src.load()? {
        Some(back) if back.0 == k.0 => Ok(Some(k)),
        _ => Err(Error::Internal(
            "keychain master key did not read back after creation".into(),
        )),
    }
}

// ---------------------------------------------------------------------------
// Sealing
// ---------------------------------------------------------------------------

/// Encrypt a secrets map into the on-disk format.
pub fn seal(key: &MasterKey, map: &BTreeMap<String, String>) -> Result<Vec<u8>> {
    let mut plain =
        serde_json::to_vec(map).map_err(|e| Error::Internal(format!("secrets serialize: {e}")))?;
    let mut nonce = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| Error::Internal("secrets: no system randomness".into()))?;
    let r = key.aead()?.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(MAGIC),
        &mut plain,
    );
    if r.is_err() {
        wipe(&mut plain);
        return Err(Error::Internal("secrets: encryption failed".into()));
    }
    let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + plain.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&plain);
    Ok(out)
}

/// Decrypt + authenticate the on-disk format. Any tampering (or a different
/// key) is an error — never a partially-decoded map.
pub fn open(key: &MasterKey, bytes: &[u8]) -> Result<BTreeMap<String, String>> {
    if bytes.len() < MAGIC.len() + NONCE_LEN + TAG_LEN || &bytes[..MAGIC.len()] != MAGIC {
        return Err(Error::Internal(
            "secrets.enc is not an Otto encrypted secrets file".into(),
        ));
    }
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&bytes[MAGIC.len()..MAGIC.len() + NONCE_LEN]);
    let mut buf = bytes[MAGIC.len() + NONCE_LEN..].to_vec();
    let parsed = match key.aead()?.open_in_place(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(MAGIC),
        &mut buf,
    ) {
        Ok(plain) => serde_json::from_slice::<BTreeMap<String, String>>(plain)
            .map_err(|e| Error::Internal(format!("secrets.enc payload: {e}"))),
        Err(_) => Err(Error::Internal(
            "secrets.enc failed authentication (tampered, truncated or wrong key)".into(),
        )),
    };
    wipe(&mut buf);
    parsed
}

fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: valid &mut u8; volatile keeps the wipe from being elided.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
}

/// Atomically replace `path` with `bytes` (0600): temp sibling, fsync,
/// rename, fsync the directory. A crash leaves either the old or the new file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path
        .parent()
        .ok_or_else(|| Error::Internal("secrets path has no parent".into()))?;
    std::fs::create_dir_all(dir).map_err(|e| Error::Internal(format!("secrets dir: {e}")))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "secrets".into());
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.tmp.{}.{seq}", std::process::id()));
    let res = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Internal(format!("secrets write {name}: {e}")));
    }
    Ok(())
}

/// Read + decrypt an encrypted file; `Ok(None)` when it doesn't exist.
pub(crate) fn read_sealed(
    path: &Path,
    key: &MasterKey,
) -> Result<Option<BTreeMap<String, String>>> {
    match std::fs::read(path) {
        Ok(b) => open(key, &b).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::Internal(format!("secrets.enc read: {e}"))),
    }
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

struct CachedMap {
    stamp: Option<(std::time::SystemTime, u64)>,
    map: BTreeMap<String, String>,
}

fn file_stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// [`SecretStore`] over `secrets.enc`. Reads when the file doesn't exist yet
/// answer "absent" without touching the Keychain, so a fresh install with no
/// secrets never prompts; the master key is created on the first `put`.
///
/// The decrypted map is cached in memory keyed by the file's `(mtime, len)`
/// and updated/invalidated on every write so repeated reads avoid re-reading
/// and decrypting `secrets.enc`.
pub struct EncryptedFileStore {
    path: PathBuf,
    key: Arc<MasterKeyCell>,
    cache: Mutex<Option<CachedMap>>,
    #[cfg(test)]
    write_count: std::sync::atomic::AtomicUsize,
}

impl EncryptedFileStore {
    pub fn new(dir: &Path, key: Arc<MasterKeyCell>) -> Self {
        Self {
            path: dir.join(ENCRYPTED_FILE),
            key,
            cache: Mutex::new(None),
            #[cfg(test)]
            write_count: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load_cached<'a>(
        &self,
        key: &MasterKey,
        cache: &'a mut Option<CachedMap>,
    ) -> Result<&'a mut BTreeMap<String, String>> {
        let stamp = file_stamp(&self.path);
        let hit = stamp.is_some() && cache.as_ref().is_some_and(|c| c.stamp == stamp);
        if !hit {
            let map = read_sealed(&self.path, key)?.unwrap_or_default();
            *cache = Some(CachedMap { stamp, map });
        }
        cache
            .as_mut()
            .map(|c| &mut c.map)
            .ok_or_else(|| Error::Internal("secrets cache unavailable".into()))
    }

    fn persist_locked(
        &self,
        mk: &MasterKey,
        cache: &mut Option<CachedMap>,
        map: BTreeMap<String, String>,
    ) -> Result<()> {
        let sealed = seal(mk, &map)?;
        if let Err(e) = write_atomic(&self.path, &sealed) {
            *cache = None;
            return Err(e);
        }
        #[cfg(test)]
        self.write_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *cache = Some(CachedMap {
            stamp: file_stamp(&self.path),
            map,
        });
        Ok(())
    }

    /// Store multiple secrets atomically in a single lock acquisition, a single
    /// AEAD reseal, and a single atomic temp-write + fsync + rename (Codex #18).
    ///
    /// An empty slice is a no-op (never touches the Keychain or disk). When
    /// duplicate keys appear in `entries`, later values win (matching sequential
    /// [`SecretStore::put`] calls).
    pub fn set_batch(&self, entries: &[(&str, &str)]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        // Fetch the master key BEFORE acquiring the file lock (perf2/03 N2).
        // Mint a master key ONLY when there is no sealed file yet (S7-11).
        let mk = self.key.fetch(!self.path.exists())?;
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let file_exists = self.path.exists();
        let current = self.load_cached(&mk, &mut cache)?;
        let mut map = current.clone();
        for &(k, v) in entries {
            map.insert(k.to_string(), v.to_string());
        }
        if file_exists && map == *current {
            return Ok(());
        }
        self.persist_locked(&mk, &mut cache, map)
    }

    /// Delete multiple secrets atomically in a single lock acquisition, reseal,
    /// and atomic file replacement. No-op when the file does not exist or none
    /// of `keys` are present.
    pub fn delete_batch(&self, keys: &[&str]) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        if !self.path.exists() {
            *self.cache.lock().unwrap_or_else(|p| p.into_inner()) = None;
            return Ok(());
        }
        let mk = self.key.fetch(false)?;
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let current = self.load_cached(&mk, &mut cache)?;
        if !keys.iter().any(|k| current.contains_key(*k)) {
            return Ok(());
        }
        let mut map = current.clone();
        for &k in keys {
            map.remove(k);
        }
        self.persist_locked(&mk, &mut cache, map)
    }

    /// Recovery for an orphaned store: when `secrets.enc` can't be opened —
    /// its Keychain master key is gone, or the file doesn't decrypt under the
    /// current one — move it aside to `secrets.enc.orphaned-<unix secs>`
    /// (never deleted: restoring the old key makes it readable again) so new
    /// secrets can be stored. Refuses (`Conflict`) while the file is readable.
    /// Returns the set-aside path, `None` when there was no file.
    pub fn set_aside_unreadable(&self) -> Result<Option<PathBuf>> {
        let readable = match self.key.fetch(false) {
            Ok(mk) => {
                let _g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
                read_sealed(&self.path, &mk).is_ok()
            }
            Err(KeyError::Missing) => false,
            Err(e) => return Err(e.into()),
        };
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        if !self.path.exists() {
            *cache = None;
            return Ok(None);
        }
        if readable {
            return Err(Error::Conflict(
                "secrets.enc is readable with the current master key; nothing to reset".into(),
            ));
        }
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let aside = self
            .path
            .with_file_name(format!("{ENCRYPTED_FILE}.orphaned-{secs}"));
        std::fs::rename(&self.path, &aside)
            .map_err(|e| Error::Internal(format!("secrets.enc set aside: {e}")))?;
        *cache = None;
        Ok(Some(aside))
    }
}

impl SecretStore for EncryptedFileStore {
    // The master key is fetched BEFORE the file lock (perf2/03 N2): the fetch
    // can wait up to the Keychain timeout, and under the lock N concurrent
    // callers would each wait their own full timeout in turn. Outside it they
    // all share the one in-flight `MasterKeyCell` load and its deadline.
    fn put(&self, key: &str, value: &str) -> Result<()> {
        self.set_batch(&[(key, value)])
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        if !self.path.exists() {
            *self.cache.lock().unwrap_or_else(|p| p.into_inner()) = None;
            return Ok(None);
        }
        let mk = self.key.fetch(false)?;
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        Ok(self.load_cached(&mk, &mut cache)?.get(key).cloned())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.delete_batch(&[key])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MemKeySource {
        key: Mutex<Option<[u8; 32]>>,
        loads: AtomicUsize,
    }

    impl MemKeySource {
        fn new() -> Self {
            Self {
                key: Mutex::new(None),
                loads: AtomicUsize::new(0),
            }
        }
    }

    impl MasterKeySource for MemKeySource {
        fn load(&self) -> Result<Option<MasterKey>> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            Ok(self.key.lock().unwrap().map(MasterKey::from_bytes))
        }

        fn store(&self, key: &MasterKey) -> Result<()> {
            *self.key.lock().unwrap() = Some(key.0);
            Ok(())
        }
    }

    #[test]
    fn set_batch_writes_and_reseals_once_for_many_entries() {
        let dir = std::env::temp_dir().join(format!(
            "otto-keychain-batch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let src = Arc::new(MemKeySource::new());
        let cell = Arc::new(MasterKeyCell::new(src.clone(), Duration::from_secs(2)));
        let store = EncryptedFileStore::new(&dir, cell.clone());

        // Empty batch is a strict no-op (no keychain load, no file write).
        store.set_batch(&[]).unwrap();
        assert_eq!(src.loads.load(Ordering::SeqCst), 0);
        assert_eq!(store.write_count.load(Ordering::SeqCst), 0);
        assert!(!store.path().exists());

        // Batched write of 4 entries (including a duplicate key) performs ONE atomic write.
        store
            .set_batch(&[
                ("k1", "v1"),
                ("k2", "v2"),
                ("k3", "v3"),
                ("k2", "v2-updated"),
            ])
            .unwrap();
        assert_eq!(store.write_count.load(Ordering::SeqCst), 1);
        assert_eq!(store.get("k1").unwrap().as_deref(), Some("v1"));
        assert_eq!(store.get("k2").unwrap().as_deref(), Some("v2-updated"));
        assert_eq!(store.get("k3").unwrap().as_deref(), Some("v3"));

        // Re-writing identical values skips resealing and rewriting.
        store
            .set_batch(&[("k1", "v1"), ("k2", "v2-updated")])
            .unwrap();
        assert_eq!(store.write_count.load(Ordering::SeqCst), 1);

        // Fresh store decrypts all batched secrets cleanly.
        let reader = EncryptedFileStore::new(&dir, cell);
        assert_eq!(reader.get("k1").unwrap().as_deref(), Some("v1"));
        assert_eq!(reader.get("k2").unwrap().as_deref(), Some("v2-updated"));
        assert_eq!(reader.get("k3").unwrap().as_deref(), Some("v3"));

        // Batched delete removes multiple keys in a single atomic write.
        store.delete_batch(&["k1", "k3", "missing"]).unwrap();
        assert_eq!(store.write_count.load(Ordering::SeqCst), 2);
        assert_eq!(store.get("k1").unwrap(), None);
        assert_eq!(store.get("k2").unwrap().as_deref(), Some("v2-updated"));
        assert_eq!(store.get("k3").unwrap(), None);

        // Deleting absent keys is a no-op.
        store.delete_batch(&["k1", "k3"]).unwrap();
        assert_eq!(store.write_count.load(Ordering::SeqCst), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
