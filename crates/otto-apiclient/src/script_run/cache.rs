//! Compiled scripts, kept in Otto's data folder: one folder per language,
//! tool, processor, library and text of a script. The digest of what the
//! compiler left there is kept elsewhere ([`Digests`]): whoever changes a
//! program does not change what it is compared with. Few and small; what was
//! not used for the longest time goes first.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use otto_core::Result;
use otto_state::ApiClientRepo;
use sha2::{Digest, Sha256};

const MOST_ENTRIES: usize = 100;
const MOST_BYTES: u64 = 256 * 1024 * 1024;
/// Go's own cache of compiled packages.
const MOST_GO_BYTES: u64 = 512 * 1024 * 1024;
/// It may be running right now.
const IN_USE: Duration = Duration::from_secs(120);

pub(super) fn go_build(dir: &Path) -> PathBuf {
    dir.join("go-build")
}

fn compiled(dir: &Path) -> PathBuf {
    dir.join("compiled")
}

/// The folder for what is compiled from `parts`.
pub(super) fn entry(dir: &Path, parts: &[&str]) -> PathBuf {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    compiled(dir).join(hex::encode(hash.finalize()))
}

/// The digests of the entries, by the name of their folder: in the database.
#[async_trait::async_trait]
pub trait Digests: Send + Sync {
    async fn get(&self, entry: &str) -> Result<Option<String>>;
    async fn put(&self, entry: &str, digest: &str) -> Result<()>;
    /// Forget all but `entries`.
    async fn retain(&self, entries: &[String]) -> Result<()>;
}

#[async_trait::async_trait]
impl Digests for ApiClientRepo {
    async fn get(&self, entry: &str) -> Result<Option<String>> {
        self.script_program(entry).await
    }
    async fn put(&self, entry: &str, digest: &str) -> Result<()> {
        self.keep_script_program(entry, digest).await
    }
    async fn retain(&self, entries: &[String]) -> Result<()> {
        self.forget_script_programs(entries).await
    }
}

/// What [`Digests`] calls `entry`.
pub(super) fn name(entry: &Path) -> String {
    let name = entry.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Whether `entry` is there as it was compiled; marks it as used.
pub(super) fn hit(entry: &Path, kept: &str) -> bool {
    if digest(entry).ok().as_deref() != Some(kept) {
        return false;
    }
    if let Ok(folder) = std::fs::File::open(entry) {
        let _ = folder.set_modified(SystemTime::now());
    }
    true
}

/// Move what was compiled in `fresh` to `entry`, in place of a damaged one.
#[allow(clippy::disallowed_methods)] // on the blocking pool
pub(super) fn keep(fresh: &Path, entry: &Path) -> std::io::Result<()> {
    if entry.exists() {
        std::fs::remove_dir_all(entry)?;
    }
    std::fs::rename(fresh, entry)
}

/// Of the names and contents of all files below `folder`.
#[allow(clippy::disallowed_methods)] // on the blocking pool
pub(super) fn digest(folder: &Path) -> std::io::Result<String> {
    let (mut files, mut folders) = (Vec::new(), vec![folder.to_path_buf()]);
    while let Some(next) = folders.pop() {
        for entry in std::fs::read_dir(next)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(entry.path());
            } else if !kind.is_file() {
                return Err(std::io::Error::other("not a file"));
            } else {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    let mut hash = Sha256::new();
    for path in files {
        let name = path.strip_prefix(folder).unwrap_or(&path);
        for part in [name.as_os_str().as_encoded_bytes(), &std::fs::read(&path)?] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        }
    }
    Ok(hex::encode(hash.finalize()))
}

/// An empty folder beside the entries, to compile into and then move there.
pub(super) fn fresh(dir: &Path) -> std::io::Result<tempfile::TempDir> {
    let all = compiled(dir);
    std::fs::create_dir_all(&all)?;
    tempfile::Builder::new().prefix("new-").tempdir_in(all)
}

/// Remove what is too much; the names of the entries that stay. Only while
/// nothing is compiled.
#[allow(clippy::disallowed_methods)] // on the blocking pool
pub(super) fn trim(dir: &Path) -> Vec<String> {
    let mut entries: Vec<(SystemTime, PathBuf, u64)> = std::fs::read_dir(compiled(dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let used = entry.metadata().ok()?.modified().ok()?;
            let size = size(&entry.path(), u64::MAX);
            Some((used, entry.path(), size))
        })
        .collect();
    entries.sort_by_key(|(used, ..)| std::cmp::Reverse(*used));
    let (mut count, mut bytes, mut left) = (0, 0, Vec::new());
    for (used, path, size) in entries {
        count += 1;
        bytes += size;
        let old = used.elapsed().is_ok_and(|age| age > IN_USE);
        if old && (count > MOST_ENTRIES || bytes > MOST_BYTES) {
            let _ = std::fs::remove_dir_all(path);
        } else {
            left.push(name(&path));
        }
    }
    let go = go_build(dir);
    if size_over(&go, MOST_GO_BYTES) {
        let _ = std::fs::remove_dir_all(go);
    }
    left
}

pub(super) fn size_over(folder: &Path, most: u64) -> bool {
    size(folder, most) > most
}

#[allow(clippy::disallowed_methods)] // sync: `trim`, and a script's small folder
/// The bytes of all files below `folder`, counted until there are `enough`.
fn size(folder: &Path, enough: u64) -> u64 {
    let mut total = 0;
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                folders.push(entry.path());
            }
            // An empty file takes room as well, and time to look at.
            total += meta.len().max(4096);
            if total > enough {
                return total;
            }
        }
    }
    total
}
