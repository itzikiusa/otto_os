// Exercise the HTTP adapter, auth checks, interrupted job registry and SFTP
// binary protocol together. Both profiles use the same simulated bastion.
use super::*;
use serde_json::{json, Value};

async fn profile(f: &Fixture, host: &str) -> Connection {
    f.ctx
        .svc
        .create(
            None,
            &f.user.id,
            otto_core::api::UpsertConnectionReq {
                name: host.into(),
                kind: otto_core::domain::ConnectionKind::Ssh,
                params: json!({"host":host,"jump":"shared-fixture"}),
                secret: None,
                first_command: None,
                section_id: None,
                environment: None,
                read_only: None,
            },
        )
        .await
        .unwrap()
}

async fn post(
    f: &Fixture,
    conn: &Connection,
    body: Value,
    overwrite: bool,
) -> std::result::Result<SftpTransfer, Error> {
    start_route(
        State(Arc::new(f.ctx.clone()) as Arc<dyn ConnectionsCtx>),
        Extension(AuthUser(f.user.clone())),
        Path(conn.id.clone()),
        Query(SftpTransferQuery { overwrite }),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|(_, Json(t))| t)
    .map_err(|e| e.0)
}
async fn settled(f: &Fixture, job: &SftpTransfer) -> SftpTransfer {
    f.wait(&job.id, |j| {
        !matches!(j.status.as_str(), "running" | "finalizing")
    })
    .await
}

#[tokio::test]
async fn verified_resume_rejects_changed_sources_and_partial_bytes_and_never_switches_profiles() {
    let mut f = Fixture::new().await;
    std::fs::write(f.root.join("sftp-fixture"), include_str!("test_sftp.py")).unwrap();
    f.connection = profile(&f, "isolated-fixture").await;
    let other = profile(&f, "alternate-fixture").await;
    let target = json!({"id":f.connection.id,"params":f.connection.params,"environment":f.connection.environment});
    let dir = f.root.join("remote");
    std::fs::create_dir(&dir).unwrap();
    let data = vec![0x63; 10 * 65536];
    for scenario in ["source", "partial", "resume"] {
        let src = f.root.join(scenario);
        let dst = dir.join(scenario);
        std::fs::write(&src, &data).unwrap();
        std::fs::write(&dst, b"existing").unwrap();
        std::fs::write(f.root.join("drop"), "").unwrap();
        let req = json!({"local_path":src,"remote_dir":dir,"target":target,"checksum":true,"folder":false});
        let Json(plan) = preview(
            State(Arc::new(f.ctx.clone()) as Arc<dyn ConnectionsCtx>),
            Extension(AuthUser(f.user.clone())),
            Path(f.connection.id.clone()),
            Json(serde_json::from_value(req).unwrap()),
        )
        .await
        .map_err(|e| e.0)
        .unwrap();
        let preview = serde_json::to_value(plan).unwrap();
        assert_eq!(preview["available"], 40000 * 1024);
        assert_eq!(preview["atomic"], true);
        let row = &preview["files"][0];
        assert_ne!(row["local_hash"], row["remote_hash"]);
        let mut body = json!({"local_path":src,"remote_path":dst,"direction":"upload",
            "verify":{"target":target,"reviewed":row,"preserve_time":true}});
        assert!(post(&f, &other, body.clone(), true).await.is_err());
        let job = post(&f, &f.connection, body.clone(), true).await.unwrap();
        let failed = settled(&f, &job).await;
        assert!(failed.resumable, "{failed:?}");
        let stage = staging_path(dst.to_str().unwrap(), &job.id);
        assert_eq!(std::fs::metadata(&stage).unwrap().len(), 7 * 65536);
        assert_eq!(std::fs::read(&dst).unwrap(), b"existing");
        match scenario {
            "source" => std::fs::write(&src, vec![0x64; data.len()]).unwrap(),
            "partial" => std::fs::write(&stage, vec![0x61; 7 * 65536]).unwrap(),
            _ => {}
        }
        body["resume_id"] = json!(job.id);
        body["verify"] = Value::Null;
        assert!(post(&f, &other, body.clone(), false).await.is_err());
        std::fs::write(f.root.join("offsets"), "").unwrap();
        let resumed = post(&f, &f.connection, body, false).await.unwrap();
        let done = settled(&f, &resumed).await;
        let offsets = std::fs::read_to_string(f.root.join("offsets")).unwrap();
        if scenario == "resume" {
            assert_eq!(
                std::fs::read_to_string(f.root.join("metadata-flags")).unwrap(),
                "12"
            );
            assert!(done.verified, "{done:?}");
            assert_eq!(offsets.lines().next(), Some("458752"));
            assert_eq!(std::fs::read(&dst).unwrap(), data);
            assert_eq!(
                std::fs::metadata(&src)
                    .unwrap()
                    .modified()
                    .unwrap()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
                std::fs::metadata(&dst)
                    .unwrap()
                    .modified()
                    .unwrap()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
            );
        } else {
            assert_eq!(done.status, "failed", "{done:?}");
            assert!(!done.resumable);
            assert!(offsets.is_empty());
            assert_eq!(std::fs::read(&dst).unwrap(), b"existing");
        }
    }
    let session = open_sftp(
        &f.ctx,
        &f.user,
        &f.connection.id,
        WorkspaceRole::Viewer,
        "sftp_read",
    )
    .await
    .map_err(|e| e.0)
    .unwrap();
    let link = dir.join("literal -> link");
    std::os::unix::fs::symlink("resume", &link).unwrap();
    assert_eq!(
        session
            .channel()
            .await
            .unwrap()
            .readlink(link.to_str().unwrap())
            .await
            .unwrap(),
        "resume"
    );
    let download = f.root.join("downloaded");
    std::fs::write(f.root.join("get-drop"), "").unwrap();
    let mut request = json!({"direction":"download","remote_path":dir.join("resume"),
        "local_path":download,"verify":{"target":target}});
    let job = post(&f, &f.connection, request.clone(), false)
        .await
        .unwrap();
    let stopped = settled(&f, &job).await;
    assert!(stopped.resumable, "{stopped:?}");
    assert_eq!(stopped.bytes, 7 * 65536);
    assert!(!download.exists());
    request["resume_id"] = json!(job.id);
    request["verify"] = Value::Null;
    assert!(post(&f, &other, request.clone(), false).await.is_err());
    let resumed = post(&f, &f.connection, request, false).await.unwrap();
    assert!(settled(&f, &resumed).await.verified);
    assert_eq!(std::fs::read(download).unwrap(), data);
    assert!(std::fs::read_to_string(f.root.join("hosts"))
        .unwrap()
        .lines()
        .all(|host| host == "isolated-fixture"));
}

#[tokio::test]
async fn reviewed_folder_limits_speed_excludes_links_and_defaults_to_fresh_times() {
    let mut f = Fixture::new().await;
    std::fs::write(f.root.join("sftp-fixture"), include_str!("test_sftp.py")).unwrap();
    f.connection = profile(&f, "isolated-fixture").await;
    let target = json!({"id":f.connection.id,"params":f.connection.params,"environment":f.connection.environment});
    let local = f.root.join("artifacts");
    let dir = f.root.join("deploy");
    std::fs::create_dir(&local).unwrap();
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(local.join("app"), vec![1; 65536]).unwrap();
    std::os::unix::fs::symlink("app", local.join("link")).unwrap();
    let req =
        json!({"local_path":local,"remote_dir":dir,"target":target,"checksum":false,"folder":true});
    let Json(plan) = preview(
        State(Arc::new(f.ctx.clone()) as Arc<dyn ConnectionsCtx>),
        Extension(AuthUser(f.user.clone())),
        Path(f.connection.id.clone()),
        Json(serde_json::from_value(req).unwrap()),
    )
    .await
    .map_err(|e| e.0)
    .unwrap();
    let preview = serde_json::to_value(plan).unwrap();
    assert_eq!(preview["excluded"], 1);
    let row = &preview["files"][0];
    let request = json!({"direction":"upload","local_path":row["local_path"],"remote_path":row["remote_path"],
        "verify":{"target":target,"reviewed":row,"kib_per_second":256}});
    let start = Instant::now();
    let job = post(&f, &f.connection, request, false).await.unwrap();
    assert!(settled(&f, &job).await.verified);
    // 64 KiB in each direction, including the verification pass.
    assert!(start.elapsed() >= Duration::from_millis(500));
    assert_eq!(
        std::fs::read_to_string(f.root.join("metadata-flags")).unwrap(),
        "4"
    );
    assert!(!dir.join("link").exists());
}
