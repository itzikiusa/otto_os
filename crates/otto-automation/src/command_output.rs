//! Shared bounded pipe capture for scheduled and verification commands.

/// Keep a bounded preview while continuing to drain each pipe. Discarding the
/// excess is essential: a full stderr pipe must not stall a stdout-heavy child.
pub(crate) const STREAM_BYTES: usize = 512 * 1024;
pub(crate) async fn drain(
    mut stream: impl tokio::io::AsyncRead + Unpin,
    stop: impl std::future::Future<Output = ()>,
) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut kept = Vec::new();
    let mut omitted = 0u64;
    let mut chunk = [0u8; 8192];
    tokio::pin!(stop);
    loop {
        let n = tokio::select! {
            biased;
            _ = &mut stop => break,
            n = stream.read(&mut chunk) => n?,
        };
        if n == 0 {
            break;
        }
        let take = n.min(STREAM_BYTES - kept.len());
        kept.extend_from_slice(&chunk[..take]);
        omitted = omitted.saturating_add((n - take) as u64);
    }
    if omitted > 0 {
        kept.extend_from_slice(format!("\n[{} bytes omitted]\n", omitted).as_bytes());
    }
    Ok(kept)
}

/// A bounded tail owned by the caller so a canceled read keeps its output.
#[derive(Default)]
pub(crate) struct Tail {
    kept: Vec<u8>,
    omitted: usize,
}

impl Tail {
    fn append(&mut self, chunk: &[u8], cap: usize) {
        self.kept.extend_from_slice(chunk);
        // Compact only past twice the cap, so the copy stays amortized O(n).
        if self.kept.len() > cap.saturating_mul(2) {
            self.trim(cap);
        }
    }

    fn trim(&mut self, cap: usize) {
        let excess = self.kept.len().saturating_sub(cap);
        self.kept.drain(..excess);
        self.omitted += excess;
    }

    pub(crate) fn finish(mut self, cap: usize) -> Vec<u8> {
        self.trim(cap);
        if self.omitted == 0 {
            return self.kept;
        }
        let mut out = format!("[{} bytes omitted]\n", self.omitted).into_bytes();
        out.extend_from_slice(&self.kept);
        out
    }
}

/// Drain into the newest `cap` bytes and append each chunk to the optional log.
pub(crate) async fn drain_tail(
    mut stream: impl tokio::io::AsyncRead + Unpin,
    tail: &mut Tail,
    cap: usize,
    log: Option<&tokio::sync::Mutex<tokio::io::BufWriter<tokio::fs::File>>>,
    stop: impl std::future::Future<Output = ()>,
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut chunk = [0u8; 8192];
    tokio::pin!(stop);
    loop {
        let n = tokio::select! {
            biased;
            _ = &mut stop => break,
            n = stream.read(&mut chunk) => n?,
        };
        if n == 0 {
            break;
        }
        tail.append(&chunk[..n], cap);
        if let Some(log) = log {
            log.lock().await.write_all(&chunk[..n]).await?;
        }
    }
    Ok(())
}
