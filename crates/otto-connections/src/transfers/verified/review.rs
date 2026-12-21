//! Read-only preflight. Checksum comparison is opt-in because a server with
//! only SFTP available needs a complete read of each matching remote file.
use super::*;
use serde::Serialize;

#[derive(Deserialize)]
pub(crate) struct PreviewRequest {
    target: Target,
    local_path: String,
    remote_dir: String,
    folder: bool,
    checksum: bool,
    kib_per_second: Option<u32>,
}
#[derive(Deserialize, Serialize)]
pub(super) struct Row {
    pub local_path: PathBuf,
    pub remote_path: String,
    pub local: Attributes,
    pub remote: Option<Attributes>,
    pub local_hash: Option<String>,
    pub remote_hash: Option<String>,
}
#[derive(Serialize)]
pub(crate) struct Preview {
    atomic: bool,
    available: Option<u64>,
    files: Vec<Row>,
    excluded: usize,
}

pub(crate) async fn preview(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<PreviewRequest>,
) -> std::result::Result<Json<Preview>, ApiErr> {
    crate::http::require_root_for_host_path(&ctx, &user).await?;
    let (conn, session) =
        open_sftp_with_connection(&ctx, &user, &id, WorkspaceRole::Editor, "sftp_read").await?;
    req.target.check(&conn)?;
    let local = expand_home(&req.local_path)?;
    if !local.is_absolute() || !req.remote_dir.starts_with('/') {
        return Err(Error::Invalid("Select absolute folder paths".into()).into());
    }
    let work = compare(req, local, session);
    tokio::pin!(work);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut timeout = Box::pin(tokio::time::sleep(Duration::from_secs(600)));
    loop {
        tokio::select! {
            _=&mut timeout=>return Err(Error::Upstream("Comparison timed out".into()).into()),
            _=tick.tick()=>authorize_transfer(&ctx,&user.id,&id,&conn.params,"sftp_read").await?,
            result=&mut work=>{
                let plan=result?;
                authorize_transfer(&ctx,&user.id,&id,&conn.params,"sftp_read").await?;
                return Ok(Json(plan));
            }
        }
    }
}

async fn compare(
    req: PreviewRequest,
    local: PathBuf,
    session: Arc<SftpSession>,
) -> Result<Preview> {
    let mut limit = Limit::new(req.kib_per_second)?;
    let mut paths = Vec::new();
    let mut excluded = 0;
    if req.folder {
        let mut dir = fs::read_dir(local).await.map_err(local_error)?;
        while let Some(entry) = dir.next_entry().await.map_err(local_error)? {
            if !entry.file_type().await.map_err(local_error)?.is_file() {
                excluded += 1;
                continue;
            }
            if paths.len() == 256 {
                return Err(Error::Invalid(
                    "Choose a folder with at most 256 regular files.".into(),
                ));
            }
            paths.push(entry.path());
        }
        paths.sort();
    } else {
        paths.push(local);
    }
    let mut wire = session.channel().await?;
    if !wire
        .attrs(&req.remote_dir)
        .await?
        .is_some_and(|info| info.directory())
    {
        return Err(Error::Invalid(
            "Select a remote folder, without following links.".into(),
        ));
    }
    let available = wire.available(&req.remote_dir).await?;
    let mut files = Vec::new();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::Invalid("File name must be UTF-8".into()))?;
        let remote_path = format!("{}/{}", req.remote_dir.trim_end_matches('/'), name);
        let local = local_info(&path).await?;
        let remote = wire.attrs(&remote_path).await?;
        let (local_hash, remote_hash) =
            if let Some(other) = remote.as_ref().filter(|a| req.checksum && a.file()) {
                (
                    Some(digest(&path, local.size).await?),
                    Some(remote_digest(&mut wire, &remote_path, other.size, &mut limit).await?),
                )
            } else {
                (None, None)
            };
        files.push(Row {
            local_path: path,
            remote_path,
            local,
            remote,
            local_hash,
            remote_hash,
        });
    }
    Ok(Preview {
        atomic: wire.atomic,
        available,
        files,
        excluded,
    })
}
