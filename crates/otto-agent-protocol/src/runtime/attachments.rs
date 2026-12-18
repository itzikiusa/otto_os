//! Prompt attachment validation, single-pass base64 decoding, storage, and retrieval.

use std::borrow::Cow;
use std::path::PathBuf;

use otto_core::agent_runtime::{Attachment, AttachmentKind, RuntimePromptReq, TurnItemKind};
use otto_core::{new_id, Error, Id, Result};

use super::AgentRuntime;

pub(crate) struct DecodedAttachment {
    kind: AttachmentKind,
    mime: String,
    name: Option<String>,
    bytes: Vec<u8>,
}

impl AgentRuntime {
    /// The session's attachment folder.
    pub(super) fn attachments(&self, id: &Id) -> PathBuf {
        self.inner.config.attachments_dir.join(id)
    }

    /// `req` with each file's stored path (in order), for an agent that
    /// takes a file only as a path to read. Borrows `req` without cloning
    /// when there are no file attachments (avoids cloning up to 32 MiB of
    /// base64 image payloads).
    pub(super) fn with_paths<'a>(
        &self,
        id: &Id,
        req: &'a RuntimePromptReq,
        stored: &[Attachment],
    ) -> Cow<'a, RuntimePromptReq> {
        if req.files.is_empty() || !stored.iter().any(|a| a.kind == AttachmentKind::File) {
            return Cow::Borrowed(req);
        }
        let mut owned = req.clone();
        let files = stored.iter().filter(|a| a.kind == AttachmentKind::File);
        for (f, a) in owned.files.iter_mut().zip(files) {
            f.path = Some(
                self.attachments(id)
                    .join(&a.id)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        Cow::Owned(owned)
    }

    pub(super) async fn validate_and_decode_attachments(
        req: &RuntimePromptReq,
    ) -> Result<Vec<DecodedAttachment>> {
        let total = req.images.len() + req.files.len();
        if total == 0 {
            return Ok(Vec::new());
        }
        let inputs: Vec<(AttachmentKind, String, Option<String>, String)> = req
            .images
            .iter()
            .map(|i| {
                (
                    AttachmentKind::Image,
                    i.mime.clone(),
                    i.name.clone(),
                    i.data_base64.clone(),
                )
            })
            .chain(req.files.iter().map(|f| {
                (
                    AttachmentKind::File,
                    f.mime.clone(),
                    Some(f.name.clone()),
                    f.data_base64.clone(),
                )
            }))
            .collect();
        tokio::task::spawn_blocking(move || {
            let mut out = Vec::with_capacity(inputs.len());
            for (kind, mime, name, b64) in inputs {
                let bytes = crate::http::drafts::validate_attachment_bytes(&mime, &b64)?;
                out.push(DecodedAttachment {
                    kind,
                    mime,
                    name,
                    bytes,
                });
            }
            Ok(out)
        })
        .await
        .map_err(|e| Error::Internal(format!("attachment decode task failed: {e}")))?
    }

    /// Write the prompt's images and files under the session's folder. A
    /// file keeps its extension, so an agent that reads it from disk sees
    /// what it is.
    pub(super) async fn store_attachments_from(
        &self,
        id: &Id,
        req: &RuntimePromptReq,
        predecoded: Option<Vec<DecodedAttachment>>,
    ) -> Result<Vec<Attachment>> {
        let decoded = match predecoded {
            Some(v) => v,
            None => Self::validate_and_decode_attachments(req).await?,
        };
        if decoded.is_empty() {
            return Ok(Vec::new());
        }
        let dir = self.attachments(id);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| Error::Internal(format!("could not store an attachment: {e}")))?;
        let mut out = Vec::with_capacity(decoded.len());
        for d in decoded {
            let ext = match (d.kind, d.mime.as_str()) {
                (AttachmentKind::File, "application/pdf") => ".pdf",
                _ => "",
            };
            let a = Attachment {
                id: format!("{}{ext}", new_id()),
                kind: d.kind,
                mime: d.mime,
                name: d.name,
            };
            otto_core::fs_atomic::write_atomic_async(&dir.join(&a.id), &d.bytes)
                .await
                .map_err(|e| Error::Internal(format!("could not store an attachment: {e}")))?;
            out.push(a);
        }
        Ok(out)
    }

    /// A stored attachment of `id`: its mime type and bytes.
    pub async fn attachment(&self, id: &Id, attachment_id: &str) -> Result<(String, Vec<u8>)> {
        let mime = {
            let live = self.live(id).await?;
            let found = live.lock().proj.items.values().find_map(|i| match &i.kind {
                TurnItemKind::UserMessage { attachments, .. } => attachments
                    .iter()
                    .find(|a| a.id == attachment_id)
                    .map(|a| a.mime.clone()),
                _ => None,
            });
            found
        };
        let mime = mime.ok_or_else(|| Error::NotFound("no such attachment".into()))?;
        let bytes = tokio::fs::read(self.attachments(id).join(attachment_id))
            .await
            .map_err(|_| Error::NotFound("the attachment is gone".into()))?;
        Ok((mime, bytes))
    }
}
