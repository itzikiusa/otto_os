//! Human-only composer persistence; never returns another person's draft.
use super::*;
use base64::Engine;
use otto_core::runtime_drafts::{RuntimeDraftContent, RuntimeDraftRecord, SaveRuntimeDraftReq};

pub(super) async fn get(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> ApiResult<Json<RuntimeDraftRecord>> {
    require_human(&ctx, &auth)?;
    let session = authorized(&ctx, &user, &id).await?;
    Ok(Json(
        ctx.agent_runtime()
            .repo()
            .composer_draft(&user.id, &session.workspace_id, &id)
            .await?,
    ))
}
pub(super) async fn put(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    Json(req): Json<SaveRuntimeDraftReq>,
) -> ApiResult<Json<RuntimeDraftRecord>> {
    require_human(&ctx, &auth)?;
    let session = authorized(&ctx, &user, &id).await?;
    ctx.roles()
        .check(&user, &session.workspace_id, WorkspaceRole::Editor)
        .await?;
    validate(&req.draft)?;
    Ok(Json(
        ctx.agent_runtime()
            .repo()
            .save_composer_draft(
                &user.id,
                &session.workspace_id,
                &id,
                req.revision,
                &req.draft,
            )
            .await?,
    ))
}
pub(crate) fn validate_model_name(model: &str) -> otto_core::Result<()> {
    let trimmed = model.trim();
    if trimmed.len() > 256 || trimmed.starts_with('-') {
        return Err(Error::Invalid("Invalid model selection.".into()));
    }
    Ok(())
}

/// A prompt attachment's bytes: PNG, JPEG, GIF, WebP or PDF, at most 10 MiB,
/// content matching its type (415 for another type).
pub fn validate_attachment_bytes(mime: &str, data_base64: &str) -> otto_core::Result<Vec<u8>> {
    if data_base64.len() > 4 * (10_usize * 1024 * 1024).div_ceil(3) {
        return Err(Error::PayloadTooLarge(
            "Attachment exceeds its size limit.".into(),
        ));
    }
    if ![
        "image/png",
        "image/jpeg",
        "image/gif",
        "image/webp",
        "application/pdf",
    ]
    .contains(&mime)
    {
        return Err(Error::UnsupportedMedia(
            "Attachments support PNG, JPEG, GIF, WebP and PDF.".into(),
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_base64)
        .map_err(|_| Error::Invalid("Attachment has invalid base64.".into()))?;
    if bytes.len() > 10 * 1024 * 1024 {
        return Err(Error::PayloadTooLarge("Attachment exceeds 10 MiB.".into()));
    }
    let valid = match mime {
        "application/pdf" => bytes.starts_with(b"%PDF-"),
        _ => crate::tool_images::image_mime(&bytes) == Some(mime),
    };
    if !valid {
        return Err(Error::Invalid(
            "Attachment content does not match its type.".into(),
        ));
    }
    Ok(bytes)
}

fn validate(draft: &RuntimeDraftContent) -> otto_core::Result<()> {
    if draft.text.len() > 1024 * 1024 || draft.images.len() > 20 || draft.context.len() > 32 {
        return Err(Error::PayloadTooLarge(
            "Draft allows 1 MiB text, 20 attachments and 32 context chips.".into(),
        ));
    }
    if let Some(m) = draft.model.as_deref() {
        validate_model_name(m)?;
    }
    if draft.account_id.as_deref().is_some_and(|a| a.len() > 256) {
        return Err(Error::Invalid("Invalid account selection.".into()));
    }
    if draft.effort.as_ref().is_some_and(|v| {
        !v.is_empty() && !otto_core::agent_runtime::EFFORT_RANK.contains(&v.as_str())
    }) {
        return Err(Error::Invalid("Invalid model or effort selection.".into()));
    }
    for item in &draft.context {
        if item.id.len() > 512
            || item.label.len() > 1024
            || item.text.len() > 128 * 1024
            || item.url.as_ref().is_some_and(|s| s.len() > 4096)
            || item.path.as_ref().is_some_and(|s| s.len() > 4096)
            || item.author.as_ref().is_some_and(|s| s.len() > 1024)
        {
            return Err(Error::PayloadTooLarge(
                "Review context is too large. Select a smaller excerpt.".into(),
            ));
        }
    }
    for image in &draft.images {
        if image.name.len() > 1024 {
            return Err(Error::PayloadTooLarge(
                "Draft attachment exceeds its size limit.".into(),
            ));
        }
        validate_attachment_bytes(&image.mime, &image.data_base64)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::agent_runtime::PromptFile;
    #[test]
    fn drafts_reject_malformed_and_mislabeled_attachments() {
        let mut draft = RuntimeDraftContent::default();
        draft.images.push(PromptFile {
            path: None,
            name: "a.png".into(),
            mime: "image/png".into(),
            data_base64: "not base64!".into(),
        });
        assert!(matches!(validate(&draft), Err(Error::Invalid(_))));
        draft.images[0].data_base64 = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.7");
        assert!(matches!(validate(&draft), Err(Error::Invalid(_))));
        draft.images[0].mime = "application/pdf".into();
        assert!(validate(&draft).is_ok());
        draft.images[0].mime = "image/svg+xml".into();
        assert!(matches!(validate(&draft), Err(Error::UnsupportedMedia(_))));
    }

    #[test]
    fn drafts_accept_every_effort_a_driver_offers() {
        for effort in ["", "none", "minimal", "low", "ultra", "persistent"] {
            let draft = RuntimeDraftContent {
                effort: Some(effort.into()),
                ..Default::default()
            };
            assert!(validate(&draft).is_ok(), "{effort}");
        }
        let draft = RuntimeDraftContent {
            effort: Some("turbo".into()),
            ..Default::default()
        };
        assert!(matches!(validate(&draft), Err(Error::Invalid(_))));
    }

    #[test]
    fn drafts_allow_up_to_twenty_attachments_and_reject_twenty_first() {
        let png = PromptFile {
            path: None,
            name: "shot.png".into(),
            mime: "image/png".into(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nok"),
        };
        let mut draft = RuntimeDraftContent {
            images: vec![png.clone(); 20],
            ..Default::default()
        };
        assert!(validate(&draft).is_ok());
        draft.images.push(png);
        assert!(matches!(validate(&draft), Err(Error::PayloadTooLarge(_))));
    }
}
