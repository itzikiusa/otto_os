use super::*;
use crate::toolchains_catalog::JAVA_DEBUG_JAR_NAME;
use crate::types::{IdeInstallComponent, IdeInstallJobStatus};
use installer::make_executable;

#[test]
fn discovers_otto_managed_sdks_lsps_daps_and_marks_active_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let tc = tmp.path().join("toolchains");

    let jdk_home = tc.join("java/jdks/jdk-21/Contents/Home");
    std::fs::create_dir_all(jdk_home.join("bin")).unwrap();
    std::fs::write(jdk_home.join("bin/java"), "#!/bin/sh\n").unwrap();
    make_executable(&jdk_home.join("bin/java")).unwrap();
    std::fs::write(jdk_home.join("release"), "JAVA_VERSION=\"21.0.6\"\n").unwrap();

    let jdtls = tc.join("java/lsp/bin/jdtls");
    std::fs::create_dir_all(jdtls.parent().unwrap()).unwrap();
    std::fs::write(&jdtls, "#!/bin/sh\n").unwrap();
    make_executable(&jdtls).unwrap();

    let java_dbg = tc.join("java/dap").join(JAVA_DEBUG_JAR_NAME);
    std::fs::create_dir_all(java_dbg.parent().unwrap()).unwrap();
    std::fs::write(&java_dbg, b"jar").unwrap();

    let goroot = tc.join("go/sdks/1.24.1/go");
    std::fs::create_dir_all(goroot.join("bin")).unwrap();
    std::fs::write(goroot.join("bin/go"), "#!/bin/sh\n").unwrap();
    make_executable(&goroot.join("bin/go")).unwrap();
    std::fs::write(goroot.join("VERSION"), "go1.24.1\n").unwrap();

    let dlv = tc.join("go/bin/dlv");
    std::fs::create_dir_all(dlv.parent().unwrap()).unwrap();
    std::fs::write(&dlv, "#!/bin/sh\n").unwrap();
    make_executable(&dlv).unwrap();

    let shfmt = tc.join("shell/bin/shfmt");
    std::fs::create_dir_all(shfmt.parent().unwrap()).unwrap();
    std::fs::write(&shfmt, "#!/bin/sh\n").unwrap();
    make_executable(&shfmt).unwrap();

    let jq = tc.join("json/bin/jq");
    std::fs::create_dir_all(jq.parent().unwrap()).unwrap();
    std::fs::write(&jq, "#!/bin/sh\n").unwrap();
    make_executable(&jq).unwrap();

    let roots = vec![tc];
    let mut java_sdks = discover_local_sdks(&roots, EcosystemKind::Java);
    let env = IdeProjectEnvironment {
        java_home: Some(jdk_home.to_string_lossy().into_owned()),
        ..Default::default()
    };
    mark_active_sdk(&mut java_sdks, EcosystemKind::Java, Some(&env));
    let otto_java = java_sdks.iter().find(|s| s.source == "otto").unwrap();
    assert_eq!(otto_java.version, "21.0.6");
    assert!(otto_java.active);
    assert!(discover_local_lsp(&roots, EcosystemKind::Java).available);
    assert!(discover_local_dap(&roots, EcosystemKind::Java).available);

    let go_sdks = discover_local_sdks(&roots, EcosystemKind::Go);
    assert!(go_sdks
        .iter()
        .any(|s| s.source == "otto" && s.version == "1.24.1"));
    assert!(discover_local_dap(&roots, EcosystemKind::Go).available);

    let shell_sdks = discover_local_sdks(&roots, EcosystemKind::Shell);
    assert!(shell_sdks.iter().any(|s| s.source == "otto"));
    let json_sdks = discover_local_sdks(&roots, EcosystemKind::Json);
    assert!(json_sdks.iter().any(|s| s.source == "otto"));

    let detected = scan_detected_sdks(&roots, &[]);
    assert!(detected
        .iter()
        .any(|d| d.ecosystem == IdeEcosystemKind::Java && d.version == "21.0.6"));
    assert!(detected
        .iter()
        .any(|d| d.ecosystem == IdeEcosystemKind::Go && d.version == "1.24.1"));
}

#[test]
fn detects_otto_managed_android_sdk_under_data_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let toolchains_root = tmp.path().join("toolchains");
    let android_sdk = tmp.path().join("android-sdk");
    std::fs::create_dir_all(&toolchains_root).unwrap();
    std::fs::create_dir_all(android_sdk.join("platform-tools")).unwrap();
    std::fs::write(android_sdk.join("platform-tools/adb"), "#!/bin/sh\n").unwrap();
    std::fs::create_dir_all(android_sdk.join("platforms/android-35")).unwrap();

    let detected = scan_detected_sdks(&[toolchains_root], &[]);
    let sdk_str = android_sdk.to_string_lossy().into_owned();
    assert!(
        detected.iter().any(|d| {
            d.ecosystem == IdeEcosystemKind::Android
                && d.source == "otto"
                && d.path == sdk_str
                && d.version == "API 35"
        }),
        "expected Otto-managed Android SDK under <data_dir>/android-sdk to be detected, got: {detected:?}"
    );
}

#[test]
fn parses_batched_ssh_probe_for_remote_linux_aarch64() {
    let sample = concat!(
        "UNAME:Linux aarch64\n",
        "SDK:go:otto:1.24.1:/home/dev/.otto/toolchains/go/sdks/1.24.1/go\n",
        "SDK:go:system:1.23.4:/usr/local/go/bin/go\n",
        "SDK:java:system:21.0.6:/usr/lib/jvm/java-21-openjdk\n",
        "SDK:python:system:3.12.8:/usr/bin/python3\n",
        "LSP:go:/home/dev/.otto/toolchains/go/bin/gopls\n",
        "DAP:go:/usr/local/bin/dlv\n",
        "LSP:shell:/usr/local/bin/bash-language-server\n",
        "LSP:kotlin:/home/dev/.otto/toolchains/kotlin/bin/kotlin-language-server\n",
    );
    let (platform, map) = parse_ssh_probe_output(sample);
    assert_eq!(platform.os.as_str(), "linux");
    assert_eq!(platform.arch.as_str(), "aarch64");
    let go = map.get(&EcosystemKind::Go).unwrap();
    assert_eq!(go.installed[0].source, "otto");
    assert_eq!(go.installed[0].version, "1.24.1");
    assert_eq!(
        go.installed[0].path,
        "/home/dev/.otto/toolchains/go/sdks/1.24.1/go"
    );
    assert_eq!(go.installed[1].source, "system");
    assert_eq!(go.installed[1].version, "1.23.4");
    assert_eq!(go.installed[1].path, "/usr/local/go");
    assert!(go.lsp.as_ref().unwrap().available);
    assert!(go.dap.as_ref().unwrap().available);

    let java = map.get(&EcosystemKind::Java).unwrap();
    assert_eq!(java.installed[0].version, "21.0.6");
    assert_eq!(java.installed[0].path, "/usr/lib/jvm/java-21-openjdk");

    let py = map.get(&EcosystemKind::Python).unwrap();
    assert_eq!(py.installed[0].version, "3.12.8");
    assert_eq!(py.installed[0].path, "/usr/bin/python3");

    let sh = map.get(&EcosystemKind::Shell).unwrap();
    assert!(sh.lsp.as_ref().unwrap().available);

    // The SSH install is fwcd's server: the row names it, not kotlin-lsp.
    let kotlin = map.get(&EcosystemKind::Kotlin).unwrap();
    assert_eq!(kotlin.lsp.as_ref().unwrap().name, "kotlin-language-server");
}

#[test]
fn parses_legacy_three_field_ssh_probe_lines_and_normalizes_sdk_home() {
    let sample = "UNAME:Linux x86_64\nSDK:go:system:/usr/local/go/bin/go\nSDK:python:system:/usr/bin/python3\n";
    let (platform, map) = parse_ssh_probe_output(sample);
    assert_eq!(platform.arch.as_str(), "x86_64");
    let go = map.get(&EcosystemKind::Go).unwrap();
    assert_eq!(go.installed[0].path, "/usr/local/go");
    assert_eq!(go.installed[0].version, "system");
    let py = map.get(&EcosystemKind::Python).unwrap();
    assert_eq!(py.installed[0].path, "/usr/bin/python3");
    assert_eq!(py.installed[0].version, "3");
}

#[tokio::test]
async fn register_and_remove_local_sdk_round_trip_persists_and_surfaces_in_fast_list() {
    let tmp = tempfile::tempdir().unwrap();
    let db = otto_state::open(&tmp.path().join("ide_tc.db"))
        .await
        .unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();

    let custom_go = tmp.path().join("custom-go-1.23.7");
    std::fs::create_dir_all(custom_go.join("bin")).unwrap();
    std::fs::write(custom_go.join("bin/go"), "#!/bin/sh\n").unwrap();
    make_executable(&custom_go.join("bin/go")).unwrap();
    std::fs::write(custom_go.join("VERSION"), "go1.23.7\n").unwrap();

    let mgr = ToolchainManager::new(tmp.path().join("data"));
    let targets = TargetManager::new();
    let target = IdeTargetSpec::local(ws.to_string_lossy().into_owned());

    let registered = mgr
        .register_local_sdk(
            &db,
            IdeRegisterLocalSdkReq {
                target: target.clone(),
                ecosystem: IdeEcosystemKind::Go,
                path: custom_go.to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    assert_eq!(registered.source, "local");
    assert_eq!(registered.version, "1.23.7");

    let requests_before = mgr.catalog_request_count();
    let resp = mgr
        .list_toolchains_with_opts(Some(&db), &targets, &target, None, None, false)
        .await
        .unwrap();
    assert_eq!(
        mgr.catalog_request_count(),
        requests_before,
        "non-catalog list_toolchains must not make network requests"
    );
    assert_eq!(resp.ecosystems.len(), EcosystemKind::ALL.len());
    assert!(!resp.detected.is_empty());
    let go_eco = resp
        .ecosystems
        .iter()
        .find(|e| e.ecosystem == IdeEcosystemKind::Go)
        .unwrap();
    assert!(go_eco
        .installed
        .iter()
        .any(|s| s.source == "local" && s.version == "1.23.7"));

    mgr.remove_local_sdk(&db, &target, None, Some(&registered.path))
        .await
        .unwrap();
    let resp_after = mgr
        .list_toolchains_with_opts(Some(&db), &targets, &target, None, None, false)
        .await
        .unwrap();
    let go_after = resp_after
        .ecosystems
        .iter()
        .find(|e| e.ecosystem == IdeEcosystemKind::Go)
        .unwrap();
    assert!(!go_after
        .installed
        .iter()
        .any(|s| s.source == "local" && s.version == "1.23.7"));
}

#[test]
fn finished_install_jobs_are_bounded_to_prevent_memory_leak() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = ToolchainManager::new(tmp.path().to_path_buf());
    for i in 0..30 {
        let id = format!("tcjob_{i:02}");
        mgr.jobs.insert(
            id.clone(),
            IdeInstallJob {
                id: id.clone(),
                ecosystem: IdeEcosystemKind::Go,
                component: IdeInstallComponent::Lsp,
                version: None,
                target_os: "darwin".into(),
                target_arch: "aarch64".into(),
                status: IdeInstallJobStatus::Running,
                progress_pct: 50,
                log_lines: std::collections::VecDeque::from(["working".into()]),
                installed_path: None,
                error: None,
            },
        );
        mgr.finish_job(&id, Ok("/tmp/gopls".into()));
    }
    assert!(mgr.jobs.len() <= MAX_FINISHED_JOBS);
}

#[tokio::test]
async fn downloader_enforces_companion_sha256_and_removes_corrupt_archive() {
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let payload = b"fake-uv-tarball-bytes";
    let valid_hex = hex::encode(Sha256::digest(payload));
    let wrong_hex = "0000000000000000000000000000000000000000000000000000000000000000";

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let valid_sha_body = format!("{valid_hex}  uv.tar.gz\n");
    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 1024];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req_line = String::from_utf8_lossy(&buf[..n]);
            let body: &[u8] = if req_line.contains("GET /uv.tar.gz.sha256 ") {
                valid_sha_body.as_bytes()
            } else {
                payload.as_slice()
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes()).await;
            let _ = stream.write_all(body).await;
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    let mgr = ToolchainManager::new(tmp.path().join("data"));
    mgr.allow_test_loopback.store(true, Ordering::Relaxed);
    let url = format!("http://{addr}/uv.tar.gz");

    let fetched_sha = installer::fetch_companion_sha256(&mgr, &url)
        .await
        .expect("fetch .sha256 companion");
    assert_eq!(fetched_sha, valid_hex);

    let corrupt_dest = tmp.path().join("corrupt.tar.gz");
    let err = installer::download_https_to_file(
        &mgr,
        "job_bad",
        &url,
        &corrupt_dest,
        Some(wrong_hex),
        10,
    )
    .await
    .expect_err("corrupt sha256 must fail");
    assert!(err.contains("SHA-256 checksum mismatch"));
    assert!(
        !corrupt_dest.exists(),
        "corrupted download must be unlinked immediately"
    );

    let ok_dest = tmp.path().join("verified.tar.gz");
    installer::download_https_to_file(&mgr, "job_ok", &url, &ok_dest, Some(&fetched_sha), 10)
        .await
        .expect("matching sha256 must succeed");
    assert_eq!(tokio::fs::read(&ok_dest).await.unwrap(), payload);
    let _ = server.await;
}

#[test]
fn a_symlinked_path_go_resolves_to_its_real_goroot_not_the_brew_prefix() {
    let tmp = tempfile::tempdir().unwrap();
    let brew = tmp.path().join("homebrew");
    let goroot = brew.join("Cellar/go/1.27.2/libexec");
    std::fs::create_dir_all(goroot.join("bin")).unwrap();
    std::fs::create_dir_all(goroot.join("src/runtime")).unwrap();
    std::fs::write(goroot.join("VERSION"), "go1.27.2\n").unwrap();
    std::fs::write(goroot.join("bin/go"), "#!/bin/sh\n").unwrap();
    make_executable(&goroot.join("bin/go")).unwrap();
    std::fs::create_dir_all(brew.join("bin")).unwrap();
    std::os::unix::fs::symlink(goroot.join("bin/go"), brew.join("bin/go")).unwrap();

    // The PATH scan's prefix: symlinks resolved, then `<prefix>/bin/go`.
    let prefix = discovery::bin_prefix(&brew.join("bin/go")).unwrap();
    assert_eq!(prefix, std::fs::canonicalize(&goroot).unwrap());
    assert!(discovery::is_goroot(&prefix));
    // The unresolved grandparent has a `bin/go` but no standard library.
    assert!(
        !discovery::is_goroot(&brew),
        "the brew prefix is not a GOROOT"
    );
    // Both spellings of the SDK are one row.
    assert_eq!(
        discovery::canonical_key(&goroot.to_string_lossy()),
        discovery::canonical_key(&prefix.to_string_lossy())
    );
}

#[test]
fn path_python_reports_its_real_version_and_a_bare_python_debugs_with_the_bridge() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("python3.13");
    std::fs::write(&real, "#!/bin/sh\nexit 1\n").unwrap();
    make_executable(&real).unwrap();
    let link = tmp.path().join("python3");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(discovery::python_bin_version(&link), "3.13");

    let st = |path: &std::path::Path| crate::types::IdeToolBinaryStatus {
        name: "debugpy".into(),
        available: true,
        path: Some(path.to_string_lossy().into_owned()),
        version: None,
        outdated: None,
    };
    // `import debugpy` fails (the stub exits 1): the bdb bridge is what debugs.
    let bare = discovery::label_builtin_dap(EcosystemKind::Python, st(&link));
    assert_eq!(bare.name, "built-in bdb bridge");
    assert!(bare.available);
    let ok = tmp.path().join("python-ok");
    std::fs::write(&ok, "#!/bin/sh\nexit 0\n").unwrap();
    make_executable(&ok).unwrap();
    assert_eq!(
        discovery::label_builtin_dap(EcosystemKind::Python, st(&ok)).name,
        "debugpy"
    );
    let shell =
        discovery::label_builtin_dap(EcosystemKind::Shell, st(std::path::Path::new("/bin/zsh")));
    assert_eq!(shell.name, "built-in otto-sh-dap");
}

#[test]
fn a_delve_built_with_an_older_go_than_the_project_is_outdated() {
    let tmp = tempfile::tempdir().unwrap();
    let goroot = tmp.path().join("go1.25");
    std::fs::create_dir_all(goroot.join("bin")).unwrap();
    std::fs::write(goroot.join("VERSION"), "go1.25.1\n").unwrap();
    // `go version <bin>` prints `<bin>: go1.22.3` (what the fake dlv was built with).
    std::fs::write(goroot.join("bin/go"), "#!/bin/sh\necho \"$2: go1.22.3\"\n").unwrap();
    make_executable(&goroot.join("bin/go")).unwrap();
    let dlv = tmp.path().join("dlv");
    std::fs::write(&dlv, "#!/bin/sh\n").unwrap();
    let status = || crate::types::IdeToolBinaryStatus {
        name: "dlv".into(),
        available: true,
        path: Some(dlv.to_string_lossy().into_owned()),
        version: None,
        outdated: None,
    };
    let mut st = status();
    discovery::mark_go_tool_outdated(&mut st, Some(&goroot));
    assert_eq!(st.version.as_deref(), Some("go1.22.3"));
    assert_eq!(
        st.outdated.as_deref(),
        Some("built with go1.22, project uses go1.25")
    );

    std::fs::write(goroot.join("VERSION"), "go1.22.9\n").unwrap();
    let mut same = status();
    discovery::mark_go_tool_outdated(&mut same, Some(&goroot));
    assert_eq!(same.outdated, None, "same major.minor is fine");
    let mut no_go = status();
    discovery::mark_go_tool_outdated(&mut no_go, None);
    assert_eq!(
        (no_go.version, no_go.outdated),
        (None, None),
        "no project Go: nothing to compare"
    );
}

#[test]
fn versioned_managed_zls_resolves_per_project_zig_minor_without_clobbering() {
    let tmp = tempfile::tempdir().unwrap();
    let tc_root = tmp.path().join("toolchains");
    let zls_013 = tc_root.join("zig/zls/0.13/zls");
    let zls_014 = tc_root.join("zig/zls/0.14/zls");
    let global_bin = tc_root.join("zig/bin/zls");
    for (p, ver) in [(&zls_013, "0.13.0"), (&zls_014, "0.14.0")] {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, format!("#!/bin/sh\necho \"{ver}\"\n")).unwrap();
        make_executable(p).unwrap();
    }
    std::fs::create_dir_all(global_bin.parent().unwrap()).unwrap();
    // Simulate project 2 (0.14) having most recently updated the global symlink.
    #[cfg(unix)]
    std::os::unix::fs::symlink(&zls_014, &global_bin).unwrap();

    let roots = vec![tc_root];
    let pick_013 =
        discovery::resolve_managed_zls_for_zig_version(&roots, Some("0.13.0")).expect("0.13 zls");
    assert_eq!(pick_013, zls_013);
    let mut st_013 = crate::types::IdeToolBinaryStatus {
        name: "zls".into(),
        available: true,
        path: Some(pick_013.to_string_lossy().into_owned()),
        version: None,
        outdated: None,
    };
    discovery::mark_zig_tool_outdated(&mut st_013, None, Some("0.13.0"));
    assert_eq!(st_013.version.as_deref(), Some("0.13.0"));
    assert_eq!(st_013.outdated, None);

    let pick_014 =
        discovery::resolve_managed_zls_for_zig_version(&roots, Some("0.14.1")).expect("0.14 zls");
    assert_eq!(pick_014, zls_014);
    let mut st_014 = crate::types::IdeToolBinaryStatus {
        name: "zls".into(),
        available: true,
        path: Some(pick_014.to_string_lossy().into_owned()),
        version: None,
        outdated: None,
    };
    discovery::mark_zig_tool_outdated(&mut st_014, None, Some("0.14.1"));
    assert_eq!(st_014.version.as_deref(), Some("0.14.0"));
    assert_eq!(st_014.outdated, None);
}

#[tokio::test]
async fn zig_local_lsp_install_refuses_unverified_fallback_when_selector_unavailable() {
    let tmp = tempfile::tempdir().unwrap();
    let tc_root = tmp.path().join("toolchains");
    let mgr = ToolchainManager::new(tmp.path().to_path_buf());
    // Using a version with no matching upstream release (or offline catalog) must fail
    // rather than falling back to an unverified GitHub download with no SHA-256.
    let fake_zig_dir = tmp.path().join("zig-fake");
    std::fs::create_dir_all(&fake_zig_dir).unwrap();
    let fake_zig = fake_zig_dir.join("zig");
    std::fs::write(&fake_zig, "#!/bin/sh\necho \"0.0.0-nonexistent\"\n").unwrap();
    make_executable(&fake_zig).unwrap();

    let err = super::installer_tools::install_local_lsp(
        &mgr,
        "job_unverified",
        &tc_root,
        EcosystemKind::Zig,
        TargetPlatform::host(),
        None,
        Some(&fake_zig_dir),
        None,
    )
    .await
    .expect_err("must fail without verified ZLS release metadata and SHA-256");
    assert!(
        err.contains("verified ZLS release checksum"),
        "unexpected error: {err}"
    );
    assert!(!tc_root.join("zig/bin/zls").exists());
}

#[test]
fn zig_install_all_uses_newly_installed_sdk_and_job_scoped_zls_staging() {
    // BUG-3: Newly installed Zig 0.13 SDK path must override stale/old zig_home for ZLS selection.
    let picked = super::jobs::resolve_lsp_zig_home(
        Some("/data/toolchains/zig/sdks/0.13.0"),
        Some("/opt/homebrew/opt/zig"),
    );
    assert_eq!(
        picked.as_deref(),
        Some(std::path::Path::new("/data/toolchains/zig/sdks/0.13.0"))
    );
    let fallback = super::jobs::resolve_lsp_zig_home(None, Some("/opt/homebrew/opt/zig"));
    assert_eq!(
        fallback.as_deref(),
        Some(std::path::Path::new("/opt/homebrew/opt/zig"))
    );

    // CONC-3: Concurrent LSP-only and Full Setup jobs must get disjoint staging directories.
    let tmp = std::path::Path::new("/tmp/tc/.downloads");
    let stage_a = super::installer_tools::zls_stage_dir(tmp, "tcjob_lsp");
    let stage_b = super::installer_tools::zls_stage_dir(tmp, "tcjob_all");
    assert_ne!(stage_a, stage_b);
    assert!(stage_a.starts_with(tmp) && stage_b.starts_with(tmp));
}

#[test]
fn ssh_zig_version_probe_resolves_bin_zig_layout_before_falling_back_to_current() {
    use std::os::unix::fs::PermissionsExt;

    // BUG-2: Selected remote Zig SDK using `<home>/bin/zig` layout must win over a
    // different `$HOME/.otto/toolchains/zig/current/zig` compiler.
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("home");
    let current_zig = fake_home.join(".otto/toolchains/zig/current/zig");
    let selected_home = tmp.path().join("custom-zig-0.13");
    let selected_bin = selected_home.join("bin/zig");
    std::fs::create_dir_all(current_zig.parent().unwrap()).unwrap();
    std::fs::create_dir_all(selected_bin.parent().unwrap()).unwrap();
    std::fs::write(&current_zig, "#!/bin/sh\necho 0.14.0\n").unwrap();
    std::fs::write(&selected_bin, "#!/bin/sh\necho 0.13.0\n").unwrap();
    std::fs::set_permissions(&current_zig, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&selected_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let cmd =
        super::jobs::build_remote_zig_version_probe_cmd(Some(&selected_home.to_string_lossy()));
    #[allow(clippy::disallowed_methods)]
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(&cmd)
        .env("HOME", &fake_home)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(out.status.success(), "probe failed: {:?}", out);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("INSTALLED_PATH:0.13.0"),
        "expected bin/zig layout (0.13.0) to beat current (0.14.0), got: {stdout}"
    );
}

#[test]
fn ssh_probe_selects_active_zig_minor_zls_slot_over_clobbered_global_link() {
    // BUG-4: Remote probe must surface per-minor ZLS slots and select the slot
    // matching the active Zig SDK even after a newer minor replaced `zig/bin/zls`.
    assert!(super::remote_probe::REMOTE_PROBE_SCRIPT.contains("LSP_SLOT:zig:"));
    let raw = "\
UNAME:Linux:x86_64
SDK:zig:otto:0.13.0:/home/dev/.otto/toolchains/zig/sdks/0.13.0
SDK:zig:otto:0.14.0:/home/dev/.otto/toolchains/zig/sdks/0.14.0
LSP:zig:/home/dev/.otto/toolchains/zig/bin/zls
LSP_SLOT:zig:0.13:/home/dev/.otto/toolchains/zig/zls/0.13/zls
LSP_SLOT:zig:0.14:/home/dev/.otto/toolchains/zig/zls/0.14/zls
";
    let (_, mut eco_map) = super::remote_probe::parse_ssh_probe_output(raw);
    let probed = eco_map.remove(&EcosystemKind::Zig).expect("zig eco");
    let mut installed = probed.installed.clone();
    for s in &mut installed {
        s.active = s.version == "0.13.0";
    }
    let status = super::remote_probe::resolve_remote_zig_lsp_status(&installed, &probed);
    assert!(status.available);
    assert_eq!(
        status.path.as_deref(),
        Some("/home/dev/.otto/toolchains/zig/zls/0.13/zls")
    );
}

/// Toolchains names the Kotlin server it found: kotlin-lsp first, fwcd's otherwise.
#[test]
fn kotlin_lsp_status_prefers_kotlin_lsp_and_names_the_server_found() {
    let tmp = tempfile::tempdir().unwrap();
    let tc = tmp.path().join("toolchains");
    let bin = tc.join("kotlin/bin");
    std::fs::create_dir_all(&bin).unwrap();
    for name in ["kotlin-language-server", "kotlin-lsp"] {
        std::fs::write(bin.join(name), "#!/bin/sh\n").unwrap();
        make_executable(&bin.join(name)).unwrap();
        let status = discover_local_lsp(std::slice::from_ref(&tc), EcosystemKind::Kotlin);
        assert_eq!(status.name, name);
        assert_eq!(
            status.path,
            Some(bin.join(name).to_string_lossy().into_owned())
        );
    }
}
