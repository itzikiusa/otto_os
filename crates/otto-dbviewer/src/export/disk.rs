//! Local exports share a volume with drafts and SQLite on many installations.
//! Keep the check inside the blocking file consumer so both the masked and
//! native driver paths stop draining their bounded channel on low space.
use std::io::{self, BufWriter, Write};
use std::path::Path;

const MIB: u64 = 1024 * 1024;
const RESERVE: u64 = 512 * MIB;
const INTERVAL: u64 = 4 * MIB;

#[cfg(unix)]
fn available(dir: &Path) -> io::Result<u64> {
    #[cfg(target_os = "macos")]
    {
        // Darwin statvfs can truncate counts on large volumes.
        let stats = nix::sys::statfs::statfs(dir)?;
        Ok(stats
            .blocks_available()
            .saturating_mul(u64::from(stats.block_size())))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let stats = nix::sys::statvfs::statvfs(dir)?;
        Ok((stats.blocks_available() as u64).saturating_mul(stats.fragment_size() as u64))
    }
}

#[cfg(not(unix))]
fn available(_: &Path) -> io::Result<u64> {
    Err(io::ErrorKind::Unsupported.into())
}

#[derive(Debug)]
struct ReserveError(Option<u64>);

impl std::fmt::Display for ReserveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(free) => write!(f, "Export stopped. Only {} MiB free. Otto reserves 512 MiB for drafts and local state. Free space or choose another volume, then retry.", free / MIB),
            None => write!(f, "Export stopped. Otto couldn’t check free space. Check the destination or choose another volume, then retry."),
        }
    }
}
impl std::error::Error for ReserveError {}

pub(crate) fn write_error(e: io::Error) -> otto_core::Error {
    if let Some(note) = e
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<ReserveError>())
    {
        return otto_core::Error::internal_public(note.to_string());
    }
    if e.kind() == io::ErrorKind::StorageFull {
        return otto_core::Error::internal_public("Export stopped. The destination volume is full. Free space or choose another volume, then retry.");
    }
    otto_core::Error::Internal(format!("write export file: {e}"))
}

struct Guarded<W, F> {
    file: W,
    measure: F,
    left: u64,
}

fn allowance(measure: &mut impl FnMut() -> io::Result<u64>) -> io::Result<u64> {
    let free = measure().map_err(|_| io::Error::other(ReserveError(None)))?;
    if free <= RESERVE {
        return Err(io::Error::other(ReserveError(Some(free))));
    }
    Ok((free - RESERVE).min(INTERVAL))
}

impl<W: Write, F: FnMut() -> io::Result<u64>> Write for Guarded<W, F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            self.left = allowance(&mut self.measure)?;
        }
        let n = self
            .file
            .write(&bytes[..bytes.len().min(self.left as usize)])?;
        self.left -= n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn open<W: Write, F: FnMut() -> io::Result<u64>>(
    mut measure: F,
    create: impl FnOnce() -> io::Result<W>,
) -> io::Result<Guarded<W, F>> {
    let left = allowance(&mut measure)?;
    Ok(Guarded {
        file: create()?,
        measure,
        left,
    })
}

pub(super) fn create(path: &Path, exclusive: bool) -> io::Result<impl Write + '_> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let file = open(
        move || available(parent),
        || {
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .create_new(exclusive)
                .truncate(!exclusive)
                .open(path)
        },
    )?;
    Ok(BufWriter::with_capacity(256 * 1024, file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_or_failed_measurement_never_opens_the_file() {
        for free in [
            Ok(RESERVE),
            Ok(RESERVE - 1),
            Err(io::Error::other("sensitive mount path")),
        ] {
            let err = open(
                || {
                    free.as_ref()
                        .copied()
                        .map_err(|e| io::Error::other(e.to_string()))
                },
                || -> io::Result<Vec<u8>> { panic!("opened before preflight") },
            )
            .err()
            .unwrap();
            let note = write_error(err).public_message();
            assert!(note.contains("Export stopped") && note.contains("retry"));
            assert!(!note.contains("sensitive"));
        }
    }

    #[test]
    fn short_writes_and_large_rows_cannot_overrun_the_remaining_space() {
        let mut sizes = [RESERVE + 3, RESERVE].into_iter();
        let mut sink = open(|| Ok(sizes.next().unwrap()), || Ok(Vec::new())).unwrap();
        let error = sink.write_all(b"abcdef").unwrap_err();
        assert_eq!(sink.file, b"abc");
        assert!(write_error(error).public_message().contains("512 MiB"));
    }

    #[tokio::test]
    async fn filling_volume_cancels_staging_and_preserves_existing_file_and_draft() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("saved.csv");
        let draft = dir.path().join("workbench.txt");
        let stage = super::super::export_staging_path(&dest);
        std::fs::write(&dest, b"old").unwrap();
        std::fs::write(&draft, b"SELECT 1").unwrap();
        let mut samples = [RESERVE + INTERVAL * 8, RESERVE - MIB].into_iter();
        let mut sink = open(
            || Ok(samples.next().unwrap()),
            || std::fs::File::create(&stage),
        )
        .unwrap();
        let e = sink.write_all(&vec![1; INTERVAL as usize + 1]).unwrap_err();
        drop(sink);
        assert_eq!(std::fs::metadata(&stage).unwrap().len(), INTERVAL);
        let result = super::super::finalize_staged_export(Err(write_error(e)), &stage, &dest).await;
        assert!(result.err().unwrap().public_message().contains("511 MiB"));
        assert_eq!(std::fs::read(&dest).unwrap(), b"old");
        assert_eq!(std::fs::read(&draft).unwrap(), b"SELECT 1");
        assert!(!stage.exists());
    }
}
