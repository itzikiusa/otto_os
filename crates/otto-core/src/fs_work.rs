//! Blocking work on files a person named: bounded, off the async runtime, with
//! the system's own words when it fails. Shared by `/fs/*`, the session files
//! and the local pages of the Browser.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::{Error, Result};

/// Keep OS errors actionable, rather than turning denied access into "not found".
pub fn filesystem_error(action: &str, path: &Path, error: std::io::Error) -> Error {
    let message = format!("cannot {action} {}: {error}", path.display());
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => {
            Error::Forbidden(format!("OS permission denied: {message}"))
        }
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
            Error::NotFound(message)
        }
        _ => Error::Invalid(message),
    }
}

/// Tells one content of a file from the next without reading it: its
/// modification time and size. `None` for anything but a regular file.
pub fn file_version(metadata: &std::fs::Metadata) -> Option<String> {
    if !metadata.is_file() {
        return None;
    }
    let modified = metadata.modified().ok()?;
    let at = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    Some(format!("{at:x}-{:x}", metadata.len()))
}

/// Request lifetime is separate from the lifetime of an in-flight OS syscall.
struct BrowseCancel(Arc<AtomicBool>);
impl Drop for BrowseCancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Run blocking filesystem work under `admission` (busy → 409), a `deadline`
/// (→ 504) and a cancel flag the request's drop sets. Shared with the
/// session-scoped Files routes (`session_files`).
pub async fn filesystem_work<T, F>(
    admission: Arc<tokio::sync::Semaphore>,
    deadline: Duration,
    work: F,
) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(Arc<AtomicBool>) -> Result<T> + Send + 'static,
{
    let permit = admission
        .try_acquire_owned()
        .map_err(|_| Error::Conflict("Filesystem access is busy. Retry shortly.".into()))?;
    let cancel = BrowseCancel(Arc::new(AtomicBool::new(false)));
    let flag = cancel.0.clone();
    let task = tokio::task::spawn_blocking(move || {
        // A canceled/timed-out request cannot release capacity while its actual
        // blocking operation is still running. There is no unbounded task queue.
        let _permit = permit;
        work(flag)
    });
    match tokio::time::timeout(deadline, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(Error::Internal(format!("Filesystem task failed: {error}"))),
        Err(_) => Err(Error::Upstream(
            "Filesystem access timed out. Retry or choose another path.".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn filesystem_work_keeps_capacity_until_canceled_blocking_job_exits() {
        use std::sync::{Arc, Condvar, Mutex};
        use std::time::Duration;
        let admission = Arc::new(tokio::sync::Semaphore::new(1));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (started_tx, started) = tokio::sync::oneshot::channel();
        let worker_gate = gate.clone();
        let worker_admission = admission.clone();
        let caller = tokio::spawn(async move {
            super::filesystem_work(worker_admission, Duration::from_secs(10), move |cancel| {
                let _ = started_tx.send(cancel.clone());
                let (lock, wake) = &*worker_gate;
                let mut ready = lock.lock().unwrap();
                while !*ready {
                    ready = wake.wait(ready).unwrap();
                }
                Ok(())
            })
            .await
        });
        let cancel = started.await.unwrap();
        caller.abort();
        let _ = caller.await;
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(admission.available_permits(), 0);
        let busy = super::filesystem_work(admission.clone(), Duration::from_secs(1), |_| Ok(()))
            .await
            .unwrap_err();
        assert!(matches!(busy, crate::Error::Conflict(_)));
        let (lock, wake) = &*gate;
        *lock.lock().unwrap() = true;
        wake.notify_one();
        tokio::time::timeout(Duration::from_secs(3), async {
            while admission.available_permits() != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn filesystem_work_timeout_leaves_async_runtime_responsive() {
        use std::sync::Arc;
        use std::time::Duration;
        let admission = Arc::new(tokio::sync::Semaphore::new(1));
        let result = super::filesystem_work(admission, Duration::from_millis(10), |_| {
            std::thread::sleep(Duration::from_millis(100));
            Ok(())
        })
        .await;
        assert!(matches!(result.unwrap_err(), crate::Error::Upstream(_)));
    }

    #[test]
    fn os_permission_errors_keep_the_attempted_path() {
        let path = Path::new("/synthetic/denied");
        let error = super::filesystem_error(
            "list directory",
            path,
            std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        );
        assert!(
            matches!(error, crate::Error::Forbidden(ref message) if message.contains("OS permission denied") && message.contains("/synthetic/denied"))
        );
    }
}
