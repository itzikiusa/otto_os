//! A waiting item's attachments: checked like a start's, kept on disk with
//! the runs' evidence (never in the database, nor where an agent can write)
//! and handed to the run when it starts, which keeps its own copy.

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use otto_core::agent_runtime::PromptImage;
use otto_core::{Error, Result};
use otto_flows::factory_hooks as hooks;

use crate::service::Factory;
use crate::store::{ItemRow, KeptFile};

/// A folder younger than this may belong to a create that is still running.
const SETTLED: Duration = Duration::from_secs(60 * 60);

impl Factory {
    fn files_dir(&self, item: &str) -> PathBuf {
        hooks::attachments_dir(self.flows()).join(item)
    }

    /// Replace the item's files with `images`.
    pub(crate) async fn keep_files(
        &self,
        item: &str,
        images: Vec<PromptImage>,
    ) -> Result<Vec<KeptFile>> {
        let decoded = hooks::decode_attachments(images).await?;
        let io = |e: std::io::Error| Error::Internal(format!("storing an attachment: {e}"));
        // New files first, under names of their own: a failure half way
        // leaves the old set whole.
        let batch = otto_core::new_id();
        let dir = self.files_dir(item);
        if !decoded.is_empty() {
            tokio::fs::create_dir_all(&dir).await.map_err(io)?;
        }
        let mut kept = Vec::with_capacity(decoded.len());
        for (n, (name, mime, bytes)) in decoded.into_iter().enumerate() {
            let file = format!("{batch}-{n}");
            otto_core::fs_atomic::write_atomic_async(&dir.join(&file), &bytes)
                .await
                .map_err(io)?;
            kept.push(KeptFile {
                name: name.map(|n| crate::honest::clip(&n, 255)),
                mime,
                bytes: bytes.len() as u64,
                file,
            });
        }
        Ok(kept)
    }

    /// The kept files as a start request carries them.
    pub(crate) async fn load_files(&self, item: &ItemRow) -> Result<Vec<PromptImage>> {
        let dir = self.files_dir(&item.id);
        let mut images = Vec::with_capacity(item.extras.attachments.len());
        for kept in &item.extras.attachments {
            let bytes = tokio::fs::read(dir.join(&kept.file)).await.map_err(|_| {
                Error::Conflict("an attachment of this item is gone; add it again".into())
            })?;
            images.push(PromptImage {
                mime: kept.mime.clone(),
                data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                name: kept.name.clone(),
            });
        }
        Ok(images)
    }

    /// Remove the item's files that `kept` replaced.
    pub(crate) async fn prune_files(&self, item: &str, kept: &[KeptFile]) {
        let Ok(mut files) = tokio::fs::read_dir(self.files_dir(item)).await else {
            return;
        };
        while let Ok(Some(file)) = files.next_entry().await {
            let name = file.file_name();
            if !kept.iter().any(|k| *k.file == *name) {
                let _ = tokio::fs::remove_file(file.path()).await;
            }
        }
    }

    /// The item is done or deleted: the files are not needed any more. Until
    /// then it may start over.
    pub(crate) async fn drop_files(&self, item: &str) {
        let _ = tokio::fs::remove_dir_all(self.files_dir(item)).await;
    }

    /// Remove files whose item can no longer start (a crash between the two).
    pub(crate) async fn sweep_files(&self) {
        let Ok(mut dirs) = tokio::fs::read_dir(hooks::attachments_dir(self.flows())).await else {
            return;
        };
        while let Ok(Some(dir)) = dirs.next_entry().await {
            let old = (dir.metadata().await.ok())
                .and_then(|m| m.modified().ok())
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age > SETTLED);
            let Ok(id) = dir.file_name().into_string() else {
                continue;
            };
            let waits = match self.store.item(&id).await {
                Ok(item) => item.state != crate::types::FactoryState::Done,
                Err(Error::NotFound(_)) => false,
                Err(_) => true,
            };
            if old && !waits {
                self.drop_files(&id).await;
            }
        }
    }
}
