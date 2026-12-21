//! Bind an approved Slack upload to the exact bytes, account and recipient.
//! Keep bytes out of MCP arguments, audit rows and the approval queue.
use super::*;
use crate::attach_guard::{AttachmentPolicy, MAX_ATTACHMENT_BYTES};
use std::io::Read;
use std::path::Path as FsPath;

struct Attachment {
    path: String,
    filename: String,
    bytes: Vec<u8>,
    sha256: String,
}

fn read_attachment(root: &str, raw: &str) -> Result<Attachment, Error> {
    if !FsPath::new(root).is_absolute()
        || raw.trim().is_empty()
        || raw.chars().any(char::is_control)
    {
        return Err(Error::Invalid(
            "Choose a file inside a local workspace.".into(),
        ));
    }
    let (path, file) = AttachmentPolicy::for_session(root)
        .open_vetted(raw, root)
        .map_err(Error::Invalid)?;
    let root = FsPath::new(root)
        .canonicalize()
        .map_err(|_| Error::Invalid("Workspace is unavailable.".into()))?;
    if !path.starts_with(root) {
        return Err(Error::Invalid("File is outside this workspace.".into()));
    }
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.chars().any(char::is_control))
        .ok_or_else(|| Error::Invalid("Invalid attachment name.".into()))?
        .to_owned();
    let path = path
        .into_os_string()
        .into_string()
        .map_err(|_| Error::Invalid("Invalid attachment path.".into()))?;
    let mut bytes = Vec::new();
    file.take(MAX_ATTACHMENT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Invalid("Cannot read attachment.".into()))?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
        return Err(Error::Invalid(
            "Choose a non-empty file up to 20 MiB.".into(),
        ));
    }
    Ok(Attachment {
        path,
        filename,
        sha256: otto_core::text::bytes_sha256(&bytes),
        bytes,
    })
}

#[derive(Deserialize)]
pub(super) struct Upload {
    path: String,
    channel: String,
    team: Option<String>,
    thread_ts: Option<String>,
    initial_comment: Option<String>,
    slack_member_id: Option<String>,
    slack_audience: Option<audience::Audience>,
    sha256: Option<String>,
    #[serde(rename = "as")]
    actor: Option<String>,
}

impl Upload {
    async fn attachment(&self, s: &dyn ChannelsCtx, ws: &Id) -> Result<Attachment, Error> {
        if self
            .actor
            .as_deref()
            .is_some_and(|a| !matches!(a.trim(), "user" | "me"))
        {
            return Err(Error::Invalid(
                "Upload with your personal Slack account.".into(),
            ));
        }
        if self.channel.trim().is_empty()
            || self
                .thread_ts
                .as_deref()
                .is_some_and(|t| !slack_api::valid_ts(t))
        {
            return Err(Error::Invalid("Invalid Slack channel or thread_ts.".into()));
        }
        if self
            .initial_comment
            .as_deref()
            .is_some_and(|c| c.chars().count() > slack_api::MAX_POST_CHARS)
        {
            return Err(Error::Invalid("Slack comment is too long.".into()));
        }
        let root = s.workspaces().get(ws).await?.root_path;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || read_attachment(&root, &path))
            .await
            .map_err(|e| Error::Internal(e.to_string()))?
    }
}

pub(super) async fn bind(s: &dyn ChannelsCtx, ws: &Id, args: &mut Value) -> Result<(), Error> {
    if args.get("sha256").is_some() || args.get("size_bytes").is_some() {
        return Err(Error::Invalid(
            "Otto computes the attachment digest and size.".into(),
        ));
    }
    let req: Upload =
        serde_json::from_value(args.clone()).map_err(|e| Error::Invalid(e.to_string()))?;
    let file = req.attachment(s, ws).await?;
    args["as"] = json!("user");
    args["path"] = json!(file.path);
    args["sha256"] = json!(file.sha256);
    args["size_bytes"] = json!(file.bytes.len());
    Ok(())
}

pub(super) async fn send(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws): Path<Id>,
    Json(req): Json<Upload>,
) -> ApiResult<Json<Value>> {
    s.roles().check(&user.0, &ws, WorkspaceRole::Editor).await?;
    refuse_agent_as_me_write(&auth, true, "slack_upload_file")?;
    let file = req.attachment(&s, &ws).await?;
    // The name Slack will publish comes from the canonical path. A swapped
    // symlink must not rename the attachment, even when the bytes match.
    if req
        .sha256
        .as_ref()
        .is_some_and(|hash| hash != &file.sha256 || req.path != file.path)
    {
        return Err(Error::Conflict(
            "File changed after approval. Review the new file and retry.".into(),
        )
        .into());
    }
    let (api, me) = identity(&s, &ws, &user, &auth, true, req.team.as_deref()).await?;
    check_sender(&api, me.as_ref(), req.slack_member_id.as_deref()).await?;
    let channel = api.resolve_channel(true, &req.channel).await?;
    if let Some(expected) = req.slack_audience {
        expected.recheck(&api, &channel).await?;
    }
    let id = api
        .upload_adapter()
        .upload_external(
            &channel,
            req.thread_ts.as_deref(),
            &file.filename,
            &file.bytes,
            req.initial_comment.as_deref(),
        )
        .await
        .map_err(|e| {
            Error::Upstream(format!(
                "Slack upload failed ({e}). Check files:write and access to the conversation."
            ))
        })?;
    Ok(Json(with_actor(
        json!({
            "channel": channel, "file_id": id, "filename": file.filename, "size_bytes": file.bytes.len()
        }),
        &me,
    )))
}
