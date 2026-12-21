use std::collections::BTreeMap;

use super::*;
use crate::types::{
    IdeFsEntryKind, IdeFsMutateOp, IdeReplaceReq, IdeSearchItemKind, IdeSearchMode, IdeSearchReq,
};

#[tokio::test]
async fn local_tree_read_write_conflict_and_mutate_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let root_str = tmp.path().to_string_lossy().into_owned();
    let mgr = TargetManager::new();
    let spec = IdeTargetSpec::local(&root_str);
    let target = mgr.resolve_local(&spec, true).unwrap();

    let platform = mgr.detect_platform(&target).await.unwrap();
    assert!(!platform.os.is_empty());
    assert!(!platform.arch.is_empty());

    // Write a new file with create_dirs:
    let written = mgr
        .write_file(
            &target,
            "src/calc.go",
            "package calc\n\nfunc Add(a, b int) int { return a + b }\n",
            None,
            true,
        )
        .await
        .unwrap();
    assert_eq!(written.size, 54);

    // Read back and verify sha256 + language + line_count:
    let read = mgr.read_file(&target, "src/calc.go").await.unwrap();
    assert_eq!(read.language, "go");
    assert_eq!(read.sha256, written.sha256);
    assert_eq!(read.line_count, 3);

    // Stale expected_sha256 must fail with Error::Conflict (HTTP 409):
    let err = mgr
        .write_file(
            &target,
            "src/calc.go",
            "overwritten",
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            false,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Conflict(_)),
        "expected Conflict, got {err:?}"
    );

    // Matching expected_sha256 succeeds:
    let updated = mgr
        .write_file(
            &target,
            "src/calc.go",
            "package calc\n\nfunc Add(a, b int) int { return a + b + 0 }\n",
            Some(&read.sha256),
            false,
        )
        .await
        .unwrap();
    assert_ne!(updated.sha256, read.sha256);

    // Tree listing shows `src` dir:
    let t0 = Instant::now();
    let tree = mgr.list_tree(&target, None, false).await.unwrap();
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "shallow list_tree took {:?}",
        t0.elapsed()
    );
    assert_eq!(tree.entries.len(), 1);
    assert_eq!(tree.entries[0].name, "src");
    assert_eq!(tree.entries[0].kind, IdeFsEntryKind::Dir);

    // Creating a new `.go` file auto-populates sibling `package calc` header:
    let created = mgr
        .mutate_fs(&target, IdeFsMutateOp::CreateFile, "src/sub.go", None)
        .await
        .unwrap();
    let created_read = mgr.read_file(&target, &created.path).await.unwrap();
    assert!(
        created_read.content.starts_with("package calc"),
        "expected auto package header, got {:?}",
        created_read.content
    );

    // Mutate: duplicate -> rename -> delete:
    mgr.mutate_fs(
        &target,
        IdeFsMutateOp::Duplicate,
        "src/calc.go",
        Some("src/calc_copy.go"),
    )
    .await
    .unwrap();
    mgr.mutate_fs(
        &target,
        IdeFsMutateOp::Rename,
        "src/calc_copy.go",
        Some("src/calc_v2.go"),
    )
    .await
    .unwrap();
    let sub_tree = mgr.list_tree(&target, Some("src"), false).await.unwrap();
    assert_eq!(sub_tree.entries.len(), 3);

    mgr.mutate_fs(&target, IdeFsMutateOp::Delete, "src/calc_v2.go", None)
        .await
        .unwrap();
    mgr.mutate_fs(&target, IdeFsMutateOp::Delete, "src/sub.go", None)
        .await
        .unwrap();
    let after_del = mgr.list_tree(&target, Some("src"), false).await.unwrap();
    assert_eq!(after_del.entries.len(), 1);
}

#[tokio::test]
async fn rename_refuses_an_existing_destination_and_symlinks_act_on_the_link() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("a.txt"), "a").unwrap();
    std::fs::write(root.join("b.txt"), "b").unwrap();
    std::fs::create_dir_all(root.join("shared/docs")).unwrap();
    std::fs::write(root.join("shared/docs/keep.md"), "keep").unwrap();
    std::os::unix::fs::symlink(root.join("shared/docs"), root.join("docs")).unwrap();
    std::os::unix::fs::symlink(root.join("a.txt"), root.join("a-link")).unwrap();

    let mgr = TargetManager::new();
    let spec = IdeTargetSpec::local(root.to_string_lossy().into_owned());
    let target = mgr.resolve_local(&spec, true).unwrap();

    let err = mgr
        .mutate_fs(&target, IdeFsMutateOp::Rename, "a.txt", Some("b.txt"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Conflict(_)), "got {err:?}");
    assert_eq!(std::fs::read_to_string(root.join("b.txt")).unwrap(), "b");
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a");

    // The same inode (here the path itself; on APFS also a case-only rename) is not a conflict.
    mgr.mutate_fs(&target, IdeFsMutateOp::Rename, "a.txt", Some("a.txt"))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a");

    mgr.mutate_fs(&target, IdeFsMutateOp::Rename, "a-link", Some("c-link"))
        .await
        .unwrap();
    assert!(std::fs::symlink_metadata(root.join("c-link"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a");

    mgr.mutate_fs(&target, IdeFsMutateOp::Delete, "docs", None)
        .await
        .unwrap();
    assert!(std::fs::symlink_metadata(root.join("docs")).is_err());
    assert_eq!(
        std::fs::read_to_string(root.join("shared/docs/keep.md")).unwrap(),
        "keep"
    );
}

#[tokio::test]
async fn non_root_secret_files_and_path_traversal_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join(".env"), "SECRET=1\n").unwrap();
    std::fs::write(tmp.path().join("id_rsa"), "PRIVATE KEY\n").unwrap();
    std::fs::write(tmp.path().join("main.py"), "print('ok')\n").unwrap();

    let mgr = TargetManager::new();
    let spec = IdeTargetSpec::local(tmp.path().to_string_lossy().into_owned());
    let non_root_target = mgr.resolve_local(&spec, false).unwrap();

    // Reading denied secret files as non-root fails with Forbidden:
    assert!(matches!(
        mgr.read_file(&non_root_target, ".env").await.unwrap_err(),
        Error::Forbidden(_)
    ));
    assert!(matches!(
        mgr.read_file(&non_root_target, "id_rsa").await.unwrap_err(),
        Error::Forbidden(_)
    ));
    // Normal source file succeeds:
    assert!(mgr.read_file(&non_root_target, "main.py").await.is_ok());

    // Path traversal escaping workspace root is refused even for root:
    let root_target = mgr.resolve_local(&spec, true).unwrap();
    assert!(mgr.read_file(&root_target, "../outside.txt").await.is_err());
    assert!(mgr
        .write_file(&root_target, "../../escape.txt", "x", None, false)
        .await
        .is_err());
}

#[tokio::test]
async fn multi_folder_additional_roots_and_readonly_sdk_allowlist_work() {
    let primary = tempfile::tempdir().unwrap();
    let attached = tempfile::tempdir().unwrap();
    let fake_sdk = tempfile::tempdir().unwrap();

    std::fs::write(
        primary.path().join("main.go"),
        "package main\nfunc main() {}\n",
    )
    .unwrap();
    std::fs::write(
        attached.path().join("kit.go"),
        "package kit\nfunc SharedCheck() bool { return true }\n",
    )
    .unwrap();

    // Simulate Go module cache path with `@v1.2.3` (`%40` in `file://` URIs):
    let mod_dir = fake_sdk
        .path()
        .join("toolchains/go/pkg/mod/acme.io/auth@v1.2.3");
    std::fs::create_dir_all(&mod_dir).unwrap();
    let sdk_file = mod_dir.join("verify.go");
    std::fs::write(&sdk_file, "package auth\nfunc Verify() {}\n").unwrap();
    let sdk_secret = fake_sdk.path().join("toolchains/.env");
    std::fs::write(&sdk_secret, "SECRET=nope\n").unwrap();

    let mgr = TargetManager::new();
    let mut spec = IdeTargetSpec::local(primary.path().to_string_lossy().into_owned());
    spec.additional_roots = vec![attached.path().to_string_lossy().into_owned()];

    let target = mgr
        .resolve_local_with_sdks(&spec, false, &[fake_sdk.path().join("toolchains")])
        .unwrap();

    // Attached root file can be read and edited:
    let kit_path = attached
        .path()
        .join("kit.go")
        .to_string_lossy()
        .into_owned();
    let kit_read = mgr.read_file(&target, &kit_path).await.unwrap();
    assert!(!kit_read.read_only);
    assert!(kit_read.content.contains("SharedCheck"));

    // Deleting the attached root directory itself is refused:
    assert!(matches!(
        mgr.mutate_fs(
            &target,
            IdeFsMutateOp::Delete,
            &attached.path().to_string_lossy(),
            None
        )
        .await
        .unwrap_err(),
        Error::Forbidden(_)
    ));

    // External SDK file via percent-encoded `file://` URI opens `read_only: true`:
    let encoded_uri = format!("file://{}", sdk_file.to_string_lossy().replace("@", "%40"));
    let sdk_read = mgr.read_file(&target, &encoded_uri).await.unwrap();
    assert!(sdk_read.read_only);
    assert_eq!(sdk_read.language, "go");
    assert!(sdk_read.content.contains("func Verify()"));

    // Writing to an external SDK file MUST fail with Error::Forbidden:
    assert!(matches!(
        mgr.write_file(&target, &sdk_file.to_string_lossy(), "hacked", None, false)
            .await
            .unwrap_err(),
        Error::Forbidden(_)
    ));

    // Secret filename inside external SDK dir is STILL denied:
    assert!(matches!(
        mgr.read_file(&target, &sdk_secret.to_string_lossy())
            .await
            .unwrap_err(),
        Error::Forbidden(_)
    ));

    // Search spans both primary and attached roots:
    let hits = mgr
        .search(
            &target,
            &IdeSearchReq {
                target: spec,
                query: "SharedCheck".into(),
                mode: IdeSearchMode::All,
                case_sensitive: true,
                regex: false,
                whole_word: true,
                file_glob: Some("*.go".into()),
                scope_path: None,
                limit: Some(50),
                exclude_dependency_trees: false,
            },
        )
        .await
        .unwrap();
    assert!(hits.items.iter().any(|i| i.path.ends_with("kit.go")));
}

#[tokio::test]
async fn search_and_replace_whole_word_glob_scope_and_dry_run_work() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("pkg")).unwrap();
    std::fs::create_dir_all(tmp.path().join("other")).unwrap();
    std::fs::write(
        tmp.path().join("pkg/service.rs"),
        "pub struct OrderEngine {}\npub fn compute_total() -> i32 { compute_total_v2() }\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("pkg/helper.rs"),
        "pub fn run() -> i32 { compute_total() + 1 }\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("other/skip.rs"),
        "pub fn ignored() -> i32 { compute_total() }\n",
    )
    .unwrap();

    let mgr = TargetManager::new();
    let spec = IdeTargetSpec::local(tmp.path().to_string_lossy().into_owned());
    let target = mgr.resolve_local(&spec, true).unwrap();

    let sym_hits = mgr
        .search(
            &target,
            &IdeSearchReq {
                target: spec.clone(),
                query: "OrderEngine".into(),
                mode: IdeSearchMode::Symbols,
                case_sensitive: false,
                regex: false,
                whole_word: false,
                file_glob: None,
                scope_path: None,
                limit: Some(50),
                exclude_dependency_trees: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(sym_hits.items.len(), 1);
    assert_eq!(sym_hits.items[0].kind, IdeSearchItemKind::Symbol);

    // Dry-run whole_word replace scoped to `pkg` replaces `compute_total` but NOT `compute_total_v2` or `other/skip.rs`:
    let preview = mgr
        .replace(
            &target,
            &IdeReplaceReq {
                target: spec.clone(),
                query: "compute_total".into(),
                replacement: "calculate_sum".into(),
                case_sensitive: true,
                regex: false,
                whole_word: true,
                file_glob: Some("*.rs".into()),
                scope_path: Some("pkg".into()),
                paths: None,
                dry_run: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(preview.files_changed, 2);
    assert_eq!(preview.replacements, 2);
    let unchanged = mgr.read_file(&target, "pkg/service.rs").await.unwrap();
    assert!(unchanged.content.contains("compute_total"));

    // Apply replace updates only `pkg/*.rs` and preserves `compute_total_v2` and `other/skip.rs`:
    let applied = mgr
        .replace(
            &target,
            &IdeReplaceReq {
                target: spec,
                query: "compute_total".into(),
                replacement: "calculate_sum".into(),
                case_sensitive: true,
                regex: false,
                whole_word: true,
                file_glob: Some("*.rs".into()),
                scope_path: Some("pkg".into()),
                paths: None,
                dry_run: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(applied.files_changed, 2);
    let after = mgr.read_file(&target, "pkg/service.rs").await.unwrap();
    assert!(after.content.contains("pub fn calculate_sum()"));
    assert!(after.content.contains("compute_total_v2()"));
    let untouched_other = mgr.read_file(&target, "other/skip.rs").await.unwrap();
    assert!(untouched_other.content.contains("compute_total()"));
}

#[test]
fn ssh_validation_and_piped_command_builder_reject_unsafe_inputs() {
    let mgr = TargetManager::new();
    let bad_ssh = IdeSshSpec {
        connection_id: "c1".into(),
        name: "bad".into(),
        host: "-oProxyCommand=evil".into(),
        port: Some(22),
        user: "ubuntu".into(),
        identity_file: None,
        proxy_jump: None,
        environment: None,
    };
    let spec = IdeTargetSpec::ssh("c1".into(), "/srv/app");
    assert!(mgr.resolve_with_ssh(&spec, "u1", bad_ssh).is_err());

    let bad_identity = IdeSshSpec {
        connection_id: "c1".into(),
        name: "bad-id".into(),
        host: "dev.internal".into(),
        port: Some(22),
        user: "ubuntu".into(),
        identity_file: Some("-oProxyCommand=evil".into()),
        proxy_jump: None,
        environment: None,
    };
    assert!(mgr.resolve_with_ssh(&spec, "u1", bad_identity).is_err());

    let good_ssh = IdeSshSpec {
        connection_id: "c1".into(),
        name: "devbox".into(),
        host: "dev.internal".into(),
        port: Some(2222),
        user: "ubuntu".into(),
        identity_file: Some("/Users/me/.ssh/id_ed25519".into()),
        proxy_jump: Some("bastion.internal:22".into()),
        environment: None,
    };
    let resolved = mgr.resolve_with_ssh(&spec, "u1", good_ssh).unwrap();
    let mut env = BTreeMap::new();
    env.insert("GOFLAGS".into(), "-mod=readonly".into());
    let (cmd, preamble) = mgr
        .build_piped_command_with_preamble(
            &resolved,
            "dlv",
            &["dap".into(), "--listen=127.0.0.1:0".into()],
            Some("/srv/app/cmd"),
            &env,
        )
        .unwrap();
    assert!(
        preamble.is_some(),
        "non-PATH env travels on stdin, not argv"
    );
    assert_eq!(cmd.as_std().get_program(), "ssh");

    // Bad env variable key must be rejected:
    let mut bad_env = BTreeMap::new();
    bad_env.insert("BAD;KEY".into(), "1".into());
    assert!(mgr
        .build_piped_command_with_preamble(&resolved, "dlv", &[], None, &bad_env)
        .is_err());
}

#[tokio::test]
async fn replace_preserves_executable_mode_and_supports_multiline_regex() {
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("deploy.sh");
    std::fs::write(&script, "#!/bin/sh\nFOO=old\necho $FOO\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mgr = TargetManager::new();
    let spec = IdeTargetSpec::local(tmp.path().to_string_lossy().into_owned());
    let target = mgr.resolve_local(&spec, true).unwrap();

    // Whitespace-only query is rejected:
    let ws_err = mgr
        .replace(
            &target,
            &IdeReplaceReq {
                target: spec.clone(),
                query: "   ".into(),
                replacement: "x".into(),
                case_sensitive: true,
                regex: false,
                whole_word: false,
                file_glob: None,
                scope_path: None,
                paths: None,
                dry_run: false,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(ws_err, Error::Invalid(_)));

    // Line-anchored regex `^FOO=old$` matches interior line:
    let res = mgr
        .replace(
            &target,
            &IdeReplaceReq {
                target: spec,
                query: "^FOO=old$".into(),
                replacement: "FOO=new".into(),
                case_sensitive: true,
                regex: true,
                whole_word: false,
                file_glob: Some("*.sh".into()),
                scope_path: None,
                paths: None,
                dry_run: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(res.files_changed, 1);
    assert_eq!(res.replacements, 1);
    let updated = std::fs::read_to_string(&script).unwrap();
    assert_eq!(updated, "#!/bin/sh\nFOO=new\necho $FOO\n");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&script).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "executable mode must survive replace");
    }
}

#[tokio::test]
async fn ot16_18_read_file_line_range_reads_distant_window_without_whole_file_payload() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let big = root.join("huge.log");
    // Write 12,000 lines (~1.2 MiB) and place a distant hit at line 10,500.
    let mut content = String::with_capacity(1_300_000);
    for i in 1..=12_000 {
        if i == 10_500 {
            content.push_str("DISTANT_HIT_LINE_10500: needle=invoice_42\n");
        } else {
            content.push_str(&format!(
                "line_{i:05}_padding_payload_0123456789abcdefghijklmnopqrstuvwxyz0123456789\n"
            ));
        }
    }
    std::fs::write(&big, &content).unwrap();

    let mgr = TargetManager::new();
    let spec = IdeTargetSpec::local(root.to_string_lossy().into_owned());
    let target = mgr.resolve_local(&spec, true).unwrap();

    let range = mgr
        .read_file_line_range(&target, big.to_str().unwrap(), 10_498, 10_502)
        .await
        .unwrap();
    assert_eq!(range.start_line, 10_498);
    assert_eq!(range.end_line, 10_502);
    assert_eq!(range.total_lines, 12_000);
    assert_eq!(range.total_bytes, content.len() as u64);
    assert_eq!(range.lines.len(), 5);
    assert_eq!(range.lines[2], "DISTANT_HIT_LINE_10500: needle=invoice_42");
}

#[tokio::test]
async fn ot16_20_exclude_dependency_trees_applied_before_search_limit_finds_81st_match() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let vendor_dir = root.join("vendor");
    let src_dir = root.join("src");
    std::fs::create_dir_all(&vendor_dir).unwrap();
    std::fs::create_dir_all(&src_dir).unwrap();

    // Seed 85 matches in `vendor/` (which sort before `src/`) and 1 match in `src/billing.ts`.
    for i in 0..85 {
        std::fs::write(
            vendor_dir.join(format!("dep_{i:03}.ts")),
            format!("export const token_{i} = 'UNIQUE_OT1620_TOKEN';\n"),
        )
        .unwrap();
    }
    std::fs::write(
        src_dir.join("billing.ts"),
        "export const realMatch = 'UNIQUE_OT1620_TOKEN';\n",
    )
    .unwrap();

    let mgr = TargetManager::new();
    let spec = IdeTargetSpec::local(root.to_string_lossy().into_owned());
    let target = mgr.resolve_local(&spec, true).unwrap();

    // One-shot search excluding dependency trees MUST exclude vendor/ BEFORE applying limit=80.
    let excluded_resp = mgr
        .search(
            &target,
            &IdeSearchReq {
                target: spec.clone(),
                query: "UNIQUE_OT1620_TOKEN".into(),
                mode: IdeSearchMode::Text,
                limit: Some(80),
                exclude_dependency_trees: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(excluded_resp.items.len(), 1);
    assert!(excluded_resp.items[0].path.ends_with("src/billing.ts"));

    // Subsequent ordinary search (exclude_dependency_trees=false) still includes vendor/ matches.
    let ordinary_resp = mgr
        .search(
            &target,
            &IdeSearchReq {
                target: spec,
                query: "UNIQUE_OT1620_TOKEN".into(),
                mode: IdeSearchMode::Text,
                limit: Some(80),
                exclude_dependency_trees: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(ordinary_resp.items.len(), 80);
    assert!(ordinary_resp
        .items
        .iter()
        .any(|it| it.path.contains("/vendor/")));
}
