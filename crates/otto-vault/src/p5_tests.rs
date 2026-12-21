//! Pass 5 verification tests for OT-31.04 .. OT-31.25.
//! Every test exercises a real temporary vault on disk with linked notes,
//! rename behavior, content integrity, and explicit missing-target handling.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use tempfile::TempDir;

use crate::engine::VaultEngine;
use crate::types::*;

const WS: &str = "ws-p5";

async fn setup_vault(files: &[(&str, &str)]) -> (Arc<VaultEngine>, TempDir, i64) {
    let eng = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, body).unwrap();
    }
    let id = eng
        .store()
        .create_vault(WS, "P5 Vault", dir.path().to_str().unwrap(), true)
        .await
        .unwrap();
    eng.scan(id).await.unwrap();
    (eng, dir, id)
}

#[tokio::test]
async fn ot_31_04_preview_backlinks_affected_by_moving_folder() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "services/auth.md",
            "---\ntype: Service\ntitle: Auth\n---\n# Auth\nOriginal auth content.\n",
        ),
        (
            "guides/overview.md",
            "---\ntype: Guide\ntitle: Overview\n---\n# Overview\nDepends on [[services/auth]] and [[missing-note]].\n",
        ),
    ])
    .await;

    let preview = eng
        .preview_folder_move(
            WS,
            id,
            &MovePreviewReq {
                from: "services".into(),
                to: "platform/services".into(),
            },
        )
        .await
        .unwrap();
    assert!(preview.is_dir);
    assert_eq!(
        preview.moved_notes,
        vec![(
            "services/auth.md".into(),
            "platform/services/auth.md".into()
        )]
    );
    assert_eq!(preview.affected_backlinks.len(), 1);
    assert_eq!(
        preview.affected_backlinks[0].source_path,
        "guides/overview.md"
    );
    assert_eq!(
        preview.affected_backlinks[0].new_resolved.as_deref(),
        Some("platform/services/auth.md")
    );
    // Preview did not mutate disk; now perform the actual rename and confirm content + links.
    let ren = eng
        .rename(WS, id, "services", "platform/services")
        .await
        .unwrap();
    assert_eq!(ren.links_updated, 1);
    let moved_note = eng.note(WS, id, "platform/services/auth.md").await.unwrap();
    assert!(moved_note.raw.contains("Original auth content."));
    let overview = eng.note(WS, id, "guides/overview.md").await.unwrap();
    assert!(overview
        .outgoing
        .iter()
        .any(|l| l.dst_path.as_deref() == Some("platform/services/auth.md")));
    assert!(overview
        .outgoing
        .iter()
        .any(|l| l.raw_target == "missing-note" && l.dst_path.is_none()));
}

#[tokio::test]
async fn ot_31_05_rank_ambiguous_wikilinks_by_project_and_save_qualified_link() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "payments/Auth.md",
            "---\ntype: Service\nproject: payments\ntitle: Payments Auth\n---\n# Payments Auth\n",
        ),
        (
            "identity/Auth.md",
            "---\ntype: Service\nproject: identity\ntitle: Identity Auth\n---\n# Identity Auth\n",
        ),
        (
            "payments/checkout.md",
            "---\ntype: Flow\nproject: payments\ntitle: Checkout\n---\n# Checkout\nCalls [[Auth]] before charging.\n",
        ),
    ])
    .await;

    let amb = eng
        .find_ambiguous_wikilinks(WS, id, Some("payments/checkout.md"))
        .await
        .unwrap();
    assert_eq!(amb.len(), 1);
    assert_eq!(amb[0].raw_target, "Auth");
    assert_eq!(amb[0].candidates[0].path, "payments/Auth.md");
    assert_eq!(amb[0].candidates[1].path, "identity/Auth.md");
    assert!(amb[0].candidates[0].rank_score > amb[0].candidates[1].rank_score);

    let saved = eng
        .qualify_wikilink(
            WS,
            id,
            &QualifyWikilinkReq {
                path: "payments/checkout.md".into(),
                raw_target: "Auth".into(),
                chosen_path: "payments/Auth.md".into(),
                preserve_alias: false,
                if_hash: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(saved.resolved_path.as_deref(), Some("payments/Auth.md"));
    assert!(!saved.missing_target);
    let note = eng.note(WS, id, "payments/checkout.md").await.unwrap();
    assert!(note.raw.contains("[[payments/Auth]]"));
    assert!(note.raw.contains("before charging."));
    // Rename target and verify link rewrites and stays resolved.
    eng.rename(WS, id, "payments/Auth.md", "payments/AuthV2.md")
        .await
        .unwrap();
    let after = eng.note(WS, id, "payments/checkout.md").await.unwrap();
    assert!(after
        .outgoing
        .iter()
        .any(|l| l.dst_path.as_deref() == Some("payments/AuthV2.md")));
}

#[tokio::test]
async fn ot_31_06_show_orphan_notes_with_recent_readership_before_archiving() {
    let (eng, _dir, id) = setup_vault(&[
        ("hub.md", "# Hub\nLinks to [[linked]].\n"),
        ("linked.md", "# Linked\nSaved linked content.\n"),
        ("orphan-active.md", "# Active Orphan\nRead frequently.\n"),
        ("orphan-cold.md", "# Cold Orphan\nNever read.\n"),
    ])
    .await;

    eng.record_note_read(WS, id, "orphan-active.md", None)
        .await
        .unwrap();
    eng.record_note_read(WS, id, "orphan-active.md", None)
        .await
        .unwrap();

    let orphans = eng.list_orphans_with_readership(WS, id, 30).await.unwrap();
    let active = orphans
        .iter()
        .find(|o| o.path == "orphan-active.md")
        .unwrap();
    assert!(active.archive_caution);
    assert_eq!(active.recent_reads, 2);
    let cold = orphans.iter().find(|o| o.path == "orphan-cold.md").unwrap();
    assert!(!cold.archive_caution);
    assert!(!orphans.iter().any(|o| o.path == "linked.md"));
}

#[tokio::test]
async fn ot_31_07_filter_search_by_document_verification_status() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "verified-human.md",
            "---\ntype: Reference\ntitle: Auth Policy\nverified:\n  - by: human:alice\n    at: \"2026-04-01T10:00:00Z\"\n---\n# Auth Policy\nToken rotation policy.\n",
        ),
        (
            "verified-machine.md",
            "---\ntype: Reference\ntitle: Machine Policy\nverified:\n  - by: ci:validator\n    at: \"2026-04-01T10:00:00Z\"\n---\n# Machine Policy\nToken rotation policy.\n",
        ),
        (
            "unverified.md",
            "---\ntype: Reference\ntitle: Draft Policy\n---\n# Draft Policy\nToken rotation policy.\n",
        ),
    ])
    .await;

    let human_hits = eng
        .search(
            WS,
            id,
            &SearchReq {
                query: "verified:human rotation".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(human_hits.len(), 1);
    assert_eq!(human_hits[0].path, "verified-human.md");

    let unverified_hits = eng
        .search(
            WS,
            id,
            &SearchReq {
                query: "verified:unverified rotation".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(unverified_hits.len(), 1);
    assert_eq!(unverified_hits[0].path, "unverified.md");
}

#[tokio::test]
async fn ot_31_08_search_headings_separately_from_code_blocks() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "heading-only.md",
            "# Deploy Pipeline\n\n## retry_backoff_ms\nExplains backoff strategy.\n",
        ),
        (
            "code-only.md",
            "# Config Example\n\n```toml\n# retry_backoff_ms comment inside code\nretry_backoff_ms = 250\n```\n",
        ),
    ])
    .await;

    let heading_hits = eng
        .search_scoped(
            WS,
            id,
            &ScopedSearchReq {
                query: "retry_backoff_ms".into(),
                scope: SearchScope::Headings,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(heading_hits.len(), 1);
    assert_eq!(heading_hits[0].path, "heading-only.md");
    assert_eq!(heading_hits[0].scope, SearchScope::Headings);

    let code_hits = eng
        .search_scoped(
            WS,
            id,
            &ScopedSearchReq {
                query: "retry_backoff_ms".into(),
                scope: SearchScope::Code,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(code_hits.len(), 1);
    assert_eq!(code_hits[0].path, "code-only.md");
    assert_eq!(code_hits[0].code_lang.as_deref(), Some("toml"));
}

#[tokio::test]
async fn ot_31_09_trace_generated_paragraph_to_source_revision() {
    let (eng, _dir, id) = setup_vault(&[(
        "orders-api.md",
        "---\ntype: Reference\ntitle: Orders API\ngenerated:\n  by: agent:docs\n  at: \"2026-04-02T12:00:00Z\"\n  revision: docrev000\nsources:\n  - resource: crates/orders/src/http.rs\n    section: Response Schema\n    revision: rev9911aa\n---\n## Response Schema\nReturns order_id and total_cents.\n\n## Auth Notes\n<!-- otto:source path=crates/auth/src/lib.rs rev=rev7722bb -->\nRequires bearer token.\n",
    )])
    .await;

    let prov = eng
        .trace_paragraph_revisions(WS, id, "orders-api.md")
        .await
        .unwrap();
    let resp_para = prov
        .iter()
        .find(|p| p.heading.as_deref() == Some("Response Schema"))
        .unwrap();
    assert_eq!(resp_para.source_revision.as_deref(), Some("rev9911aa"));
    assert_eq!(resp_para.level, AttributionLevel::Section);

    let auth_para = prov
        .iter()
        .find(|p| p.heading.as_deref() == Some("Auth Notes"))
        .unwrap();
    assert_eq!(auth_para.source_revision.as_deref(), Some("rev7722bb"));
    assert_eq!(auth_para.level, AttributionLevel::Inline);
}

#[tokio::test]
async fn ot_31_10_flag_examples_referring_to_deleted_config_keys() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "stale-example.md",
            "# Cache Setup\n```yaml\nlegacy_cache_ttl: 60\nactive_cache_ttl: 120\n```\n",
        ),
        (
            "clean-example.md",
            "# Clean Setup\n```yaml\nactive_cache_ttl: 120\n```\n",
        ),
    ])
    .await;

    let mut replacements = HashMap::new();
    replacements.insert("legacy_cache_ttl".into(), "active_cache_ttl".into());
    let report = eng
        .audit_deleted_config_keys(
            WS,
            id,
            &ConfigKeyAuditReq {
                deleted_keys: vec!["legacy_cache_ttl".into()],
                replacements,
                path_prefix: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].path, "stale-example.md");
    assert_eq!(report.findings[0].key, "legacy_cache_ttl");
    assert_eq!(
        report.findings[0].replacement.as_deref(),
        Some("active_cache_ttl")
    );
}

#[tokio::test]
async fn ot_31_11_compare_two_api_doc_versions_by_changed_fields() {
    let v1 = "## Order Response\n| Field | Type | Required | Description |\n|---|---|---|---|\n| order_id | string | yes | Unique id |\n| legacy_total | integer | yes | Old total |\n| status | string | no | Status |\n";
    let v2 = "## Order Response\n| Field | Type | Required | Description |\n|---|---|---|---|\n| order_id | uuid | yes | Unique id |\n| status | string | yes | Updated status |\n| currency | string | no | ISO code |\n";
    let (eng, _dir, id) = setup_vault(&[("api-v1.md", v1), ("api-v2.md", v2)]).await;

    let diff = eng
        .compare_api_doc_versions(
            WS,
            id,
            &ApiDocDiffReq {
                before_path: Some("api-v1.md".into()),
                after_path: Some("api-v2.md".into()),
                before_content: None,
                after_content: None,
            },
        )
        .await
        .unwrap();
    assert!(diff
        .changes
        .iter()
        .any(|c| c.field == "legacy_total" && c.kind == ApiFieldChangeKind::Removed && c.breaking));
    assert!(diff
        .changes
        .iter()
        .any(|c| c.field == "order_id" && c.kind == ApiFieldChangeKind::TypeChanged && c.breaking));
    assert!(diff
        .changes
        .iter()
        .any(|c| c.field == "currency" && c.kind == ApiFieldChangeKind::Added && !c.breaking));
    assert!(diff.breaking_count >= 2);
}

#[tokio::test]
async fn ot_31_12_suggest_shared_extraction_for_repeated_runbook_sections() {
    let repeated = "## Verify Cluster Health\nRun `kubectl get pods -A` and verify every pod reports Running and Ready before draining nodes.\n";
    let (eng, _dir, id) = setup_vault(&[
        ("runbooks/failover.md", &format!("# Failover\n\n{repeated}")),
        ("runbooks/upgrade.md", &format!("# Upgrade\n\n{repeated}")),
    ])
    .await;

    let suggestions = eng
        .suggest_shared_runbook_extractions(WS, id)
        .await
        .unwrap();
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].occurrences.len(), 2);
    assert!(suggestions[0]
        .suggested_embed
        .contains("runbooks/shared/verify-cluster-health"));
}

#[tokio::test]
async fn ot_31_13_validate_relative_asset_links_before_exporting() {
    let (eng, _dir, id) = setup_vault(&[
        ("assets/arch.png", "PNGDATA"),
        (
            "docs/guide.md",
            "# Guide\n![Arch](../assets/arch.png)\n![Missing](../assets/missing.png)\n",
        ),
    ])
    .await;

    let report = eng
        .validate_export_assets(
            WS,
            id,
            &ValidateExportAssetsReq {
                paths: vec!["docs/guide.md".into()],
            },
        )
        .await
        .unwrap();
    assert!(!report.export_ready);
    assert_eq!(report.resolved_assets.len(), 1);
    assert_eq!(report.broken_assets.len(), 1);
    assert!(report.broken_assets[0]
        .error
        .as_deref()
        .unwrap_or("")
        .contains("missing asset target"));
}

#[tokio::test]
async fn ot_31_14_keep_handwritten_annotations_across_template_upgrades() {
    let existing = "---\ntype: Runbook\ntitle: DB Failover\n---\n## Overview\nOld boilerplate.\n\n<!-- otto:annotation:start ops-tip -->\nAlways verify replication lag < 50ms before failover.\n<!-- otto:annotation:end -->\n";
    let new_tpl = "---\ntype: Runbook\ntitle: DB Failover\ntemplate_version: 2\n---\n## Overview\nNew v2 boilerplate.\n\n## Escalation\nPage on-call SRE.\n";
    let (eng, _dir, id) = setup_vault(&[("runbooks/db.md", existing)]).await;

    let resp = eng
        .upgrade_note_template(
            WS,
            id,
            &TemplateUpgradeReq {
                path: "runbooks/db.md".into(),
                new_template: new_tpl.into(),
                if_hash: None,
                dry_run: false,
            },
        )
        .await
        .unwrap();
    assert!(resp.applied);
    assert_eq!(resp.preserved_annotations.len(), 1);
    assert!(resp
        .upgraded_content
        .contains("Always verify replication lag < 50ms"));
    assert!(resp.upgraded_content.contains("New v2 boilerplate."));
}

#[tokio::test]
async fn ot_31_15_preview_automatic_frontmatter_repairs_before_saving() {
    let raw = "# Payment Flow\nHandles checkout authorization and links [[other]].\n";
    let (eng, _dir, id) = setup_vault(&[("flow.md", raw), ("other.md", "# Other\n")]).await;

    let preview = eng
        .preview_frontmatter_repairs(
            WS,
            id,
            &FrontmatterRepairReq {
                path: "flow.md".into(),
                content_override: None,
                if_hash: None,
            },
        )
        .await
        .unwrap();
    assert!(preview.needs_repair);
    assert!(preview.body_intact);
    assert!(preview.changes.iter().any(|c| c.field == "type"));
    // Disk was NOT mutated by preview.
    assert_eq!(eng.note(WS, id, "flow.md").await.unwrap().raw, raw);
    // Apply and verify body + links survive intact.
    eng.apply_frontmatter_repairs(
        WS,
        id,
        &FrontmatterRepairReq {
            path: "flow.md".into(),
            content_override: None,
            if_hash: None,
        },
    )
    .await
    .unwrap();
    let after = eng.note(WS, id, "flow.md").await.unwrap();
    assert!(after.meta.has_frontmatter);
    assert!(after.raw.contains("Handles checkout authorization"));
}

#[tokio::test]
async fn ot_31_16_report_graph_clusters_disconnected_by_recent_move() {
    let (eng, _dir, id) = setup_vault(&[
        ("a.md", "# A\nLinks to [[sub/b]].\n"),
        ("sub/b.md", "# B\nLinks to [C](./c.md).\n"),
        ("sub/c.md", "# C\n"),
    ])
    .await;

    let impact = eng
        .analyze_move_cluster_impact(
            WS,
            id,
            &MoveClusterImpactReq {
                from: "sub/b.md".into(),
                to: "archive/b-moved.md".into(),
                rewrite_links: false,
                previous_snapshot: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(impact.components_before, 1);
    assert!(impact.components_after > 1);
    assert!(!impact.newly_disconnected_clusters.is_empty());
    assert!(!impact.broken_edges.is_empty());
}

#[tokio::test]
async fn ot_31_17_limit_graph_expansion_by_relationship_type() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "focus.md",
            "---\ntype: Decision\nsuperseded_by: \"[[new-decision]]\"\n---\n# Focus\nSee [[wiki-peer]] and ![[embed-note]].\n",
        ),
        ("wiki-peer.md", "# Wiki Peer\n"),
        ("embed-note.md", "# Embed Note\n"),
        ("new-decision.md", "# New Decision\n"),
    ])
    .await;

    let only_supersedes = eng
        .expand_graph_by_relationship(
            WS,
            id,
            &GraphExpandReq {
                focus_path: "focus.md".into(),
                depth: 1,
                relationships: vec![RelationshipKind::Supersedes],
            },
        )
        .await
        .unwrap();
    assert!(only_supersedes.nodes.contains(&"new-decision.md".into()));
    assert!(!only_supersedes.nodes.contains(&"wiki-peer.md".into()));
    assert!(!only_supersedes.nodes.contains(&"embed-note.md".into()));
}

#[tokio::test]
async fn ot_31_18_show_documentation_coverage_by_repository_package() {
    let repo = TempDir::new().unwrap();
    std::fs::create_dir_all(repo.path().join("crates/pkg-a/src")).unwrap();
    std::fs::write(
        repo.path().join("crates/pkg-a/Cargo.toml"),
        "[package]\nname = \"pkg-a\"\n",
    )
    .unwrap();
    std::fs::write(
        repo.path().join("crates/pkg-a/src/lib.rs"),
        "pub fn a() {}\n",
    )
    .unwrap();
    std::fs::create_dir_all(repo.path().join("crates/pkg-b/src")).unwrap();
    std::fs::write(
        repo.path().join("crates/pkg-b/Cargo.toml"),
        "[package]\nname = \"pkg-b\"\n",
    )
    .unwrap();
    std::fs::write(
        repo.path().join("crates/pkg-b/src/lib.rs"),
        "pub fn b() {}\n",
    )
    .unwrap();

    let (eng, _dir, id) = setup_vault(&[(
        "docs/pkg-a.md",
        "---\ntype: Reference\ntitle: Pkg A\nsources:\n  - resource: crates/pkg-a/src/lib.rs\n---\n# Pkg A\n",
    )])
    .await;

    let report = eng
        .compute_package_coverage(
            WS,
            id,
            &PackageCoverageReq {
                repo_root: repo.path().to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    let a = report
        .packages
        .iter()
        .find(|p| p.package_name == "pkg-a")
        .unwrap();
    let b = report
        .packages
        .iter()
        .find(|p| p.package_name == "pkg-b")
        .unwrap();
    assert_eq!(a.coverage_pct, 100.0);
    assert_eq!(b.coverage_pct, 0.0);
}

#[tokio::test]
async fn ot_31_19_distinguish_unsupported_parsers_from_files_without_symbols() {
    let repo = TempDir::new().unwrap();
    std::fs::write(repo.path().join("with_syms.rs"), "pub fn compute() {}\n").unwrap();
    std::fs::write(repo.path().join("empty.rs"), "// comment only file\n").unwrap();
    std::fs::write(repo.path().join("schema.proto"), "syntax = \"proto3\";\n").unwrap();

    let (eng, _dir, id) = setup_vault(&[("a.md", "# A\n")]).await;
    let res = eng
        .classify_file_symbols(
            WS,
            id,
            &ClassifyFilesReq {
                repo_root: repo.path().to_string_lossy().into_owned(),
                paths: vec![
                    "with_syms.rs".into(),
                    "empty.rs".into(),
                    "schema.proto".into(),
                ],
            },
        )
        .await
        .unwrap();
    assert_eq!(res[0].outcome, FileSymbolScanOutcome::ParsedWithSymbols);
    assert_eq!(res[1].outcome, FileSymbolScanOutcome::ParsedNoSymbols);
    assert_eq!(res[2].outcome, FileSymbolScanOutcome::UnsupportedParser);
}

#[tokio::test]
async fn ot_31_20_explain_why_referenced_file_was_excluded_from_scanning() {
    let (eng, dir, id) =
        setup_vault(&[(".gitignore", "generated/\n"), ("docs/a.md", "# A\n")]).await;
    std::fs::create_dir_all(dir.path().join("node_modules/pkg")).unwrap();
    std::fs::write(dir.path().join("node_modules/pkg/readme.md"), "# NM\n").unwrap();
    std::fs::write(dir.path().join(".env"), "SECRET=1\n").unwrap();
    std::fs::write(dir.path().join("server.pem"), "PRIVATE KEY").unwrap();
    std::fs::create_dir_all(dir.path().join("generated")).unwrap();
    std::fs::write(dir.path().join("generated/out.md"), "# Gen\n").unwrap();
    eng.scan(id).await.unwrap();

    let indexed: std::collections::HashSet<String> = eng
        .store()
        .all_note_frontmatters(id)
        .await
        .unwrap()
        .into_iter()
        .map(|(p, _, _, _)| p)
        .collect();

    let nm = eng
        .explain_scan_exclusion(WS, id, "node_modules/pkg/readme.md")
        .await
        .unwrap();
    assert!(nm.excluded);
    assert_eq!(nm.rule_code, "skipped_directory");
    assert!(!indexed.contains("node_modules/pkg/readme.md"));

    let env_ex = eng.explain_scan_exclusion(WS, id, ".env").await.unwrap();
    assert!(env_ex.excluded);
    assert_eq!(env_ex.rule_code, "hidden_file");
    assert!(!indexed.contains(".env"));

    let pem_ex = eng
        .explain_scan_exclusion(WS, id, "server.pem")
        .await
        .unwrap();
    assert!(pem_ex.excluded);
    assert_eq!(pem_ex.rule_code, "secret_file");

    // `scan::walk` does NOT consult `.gitignore`, so `generated/out.md` IS
    // indexed and the explainer MUST report it as included (matching reality!).
    let gi = eng
        .explain_scan_exclusion(WS, id, "generated/out.md")
        .await
        .unwrap();
    assert!(indexed.contains("generated/out.md"));
    assert!(!gi.excluded);
    assert_eq!(gi.rule_code, "included");
}

#[tokio::test]
async fn ot_31_21_collect_outstanding_reviewer_disagreements_by_document() {
    let (eng, _dir, id) = setup_vault(&[(
        "rfcs/cache.md",
        "---\ntype: Decision\ntitle: Cache RFC\nreview_disagreements:\n  - id: d1\n    section: Eviction\n    reviewers: [alice, bob]\n    summary: LRU vs LFU trade-off\n    status: open\n  - id: d2\n    status: resolved\n    summary: Already resolved\n---\n# Cache RFC\n## Eviction\n<!-- review:disagreement reviewer=carol status=open Need p99 benchmark -->\n",
    )])
    .await;

    let docs = eng.collect_reviewer_disagreements(WS, id).await.unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].path, "rfcs/cache.md");
    assert_eq!(docs[0].open_count, 2);
}

#[tokio::test]
async fn ot_31_22_allow_documentation_retries_for_one_failed_section() {
    let (eng, _dir, id) = setup_vault(&[(
        "service.md",
        "---\ntype: Reference\ntitle: Billing\n---\n## Overview\nStable overview linking [[other]].\n\n## Error Codes\n<!-- otto:section-status status=failed reason=\"timeout\" -->\nGeneration failed.\n\n## Examples\nVerified example stays untouched.\n",
    ), ("other.md", "# Other\n")])
    .await;

    let retried = eng
        .retry_failed_section(
            WS,
            id,
            &RetrySectionReq {
                path: "service.md".into(),
                heading: "Error Codes".into(),
                replacement_body: "- `402` Payment required\n- `409` Conflict".into(),
                if_hash: None,
                section_index: None,
            },
        )
        .await
        .unwrap();
    assert!(retried.section_replaced);
    assert!(retried.untouched_sections.contains(&"Overview".into()));
    assert!(retried.untouched_sections.contains(&"Examples".into()));
    let after = eng.note(WS, id, "service.md").await.unwrap();
    assert!(after.raw.contains("`402` Payment required"));
    assert!(after.raw.contains("Stable overview linking [[other]]."));
    assert!(after.raw.contains("Verified example stays untouched."));
}

#[tokio::test]
async fn ot_31_23_mark_archived_decisions_superseded_by_newer_note() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "decisions/adr-001.md",
            "---\ntype: Decision\ntitle: Legacy Auth\nstatus: stable\n---\n# Legacy Auth\nHistorical context.\n",
        ),
        (
            "decisions/adr-002.md",
            "---\ntype: Decision\ntitle: OIDC Auth\nstatus: stable\n---\n# OIDC Auth\nNew auth design.\n",
        ),
    ])
    .await;

    let res = eng
        .mark_decision_superseded(
            WS,
            id,
            &SupersedeDecisionReq {
                archived_path: "decisions/adr-001.md".into(),
                replacement_path: "decisions/adr-002.md".into(),
                reason: Some("Migrated to OIDC".into()),
                if_hash: None,
            },
        )
        .await
        .unwrap();
    assert!(res.replacement_exists);
    let old = eng.note(WS, id, "decisions/adr-001.md").await.unwrap();
    assert_eq!(old.meta.frontmatter["status"], "deprecated");
    assert!(old.raw.contains("Superseded by [[decisions/adr-002]]"));
    assert!(old.raw.contains("Historical context."));
    let newer = eng.note(WS, id, "decisions/adr-002.md").await.unwrap();
    assert!(newer.meta.frontmatter["supersedes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some("[[decisions/adr-001]]")));
}

#[tokio::test]
async fn ot_31_24_link_operational_incidents_back_to_runbook_step() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "runbooks/db-failover.md",
            "---\ntype: Runbook\ntitle: DB Failover\n---\n# DB Failover\n## Step 1: Drain Traffic\nDrain.\n## Step 2: Promote Replica\nPromote.\n",
        ),
        (
            "incidents/inc-404.md",
            "---\ntype: Incident\ntitle: INC-404\n---\n# INC-404\nReplica lag spike.\n",
        ),
    ])
    .await;

    let linked = eng
        .link_incident_to_runbook_step(
            WS,
            id,
            &LinkIncidentStepReq {
                incident_path: "incidents/inc-404.md".into(),
                runbook_path: "runbooks/db-failover.md".into(),
                step_heading: "Step 2: Promote Replica".into(),
                incident_id: Some("INC-404".into()),
                summary: Some("Replica lag delayed promotion".into()),
            },
        )
        .await
        .unwrap();
    assert!(linked.step_exists);
    assert!(linked.missing_target.is_none());

    let listed = eng
        .list_runbook_incidents(WS, id, "runbooks/db-failover.md")
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].step_heading, "Step 2: Promote Replica");
    assert!(listed[0].step_exists);
}

#[tokio::test]
async fn ot_31_25_offer_printable_offline_bundle_of_selected_linked_procedures() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "runbooks/primary.md",
            "---\ntype: Runbook\ntitle: Primary Failover\n---\n# Primary Failover\nFollow [[runbooks/secondary]] and check [[missing-checklist]].\n",
        ),
        (
            "runbooks/secondary.md",
            "---\ntype: Runbook\ntitle: Secondary Verification\n---\n# Secondary Verification\nConfirm metrics.\n",
        ),
    ])
    .await;

    let bundle = eng
        .build_offline_procedure_bundle(
            WS,
            id,
            &OfflineBundleReq {
                paths: vec!["runbooks/primary.md".into()],
                include_linked_depth: 1,
                title: Some("DR Runbook Pack".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(bundle.documents.len(), 2);
    assert!(bundle.missing_targets.contains(&"missing-checklist".into()));
    assert!(bundle.printable_html.contains("@media print"));
    assert!(bundle.printable_html.contains("DR Runbook Pack"));
    assert!(bundle.printable_html.contains("missing-target"));
    assert!(bundle.markdown.contains("Primary Failover"));
    assert!(bundle.markdown.contains("Secondary Verification"));
}

#[test]
fn ot_31_07_and_08_pure_helpers_smoke() {
    let fm = serde_json::json!({
        "verified": [{ "by": "human:bob", "at": "2026-04-01T00:00:00Z" }]
    });
    assert_eq!(
        crate::search_ops::classify_verification(&fm, Utc::now()),
        VerificationStatus::HumanVerified
    );
}

// ---------------------------------------------------------------------------
// Round 2 regression tests for all OT-31 review findings
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ot_31_04_preview_matches_actual_rename_when_destination_shadowed() {
    let (eng, _dir, id) = setup_vault(&[
        ("old/auth.md", "# Old Auth\nMoved target.\n"),
        ("guides/new/auth.md", "# Shadow Auth\nSibling shadow.\n"),
        ("guides/a.md", "# Guide A\nLinks to [[old/auth]].\n"),
    ])
    .await;

    let preview = eng
        .preview_folder_move(
            WS,
            id,
            &MovePreviewReq {
                from: "old".into(),
                to: "new".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(preview.affected_backlinks.len(), 1);
    let bl = &preview.affected_backlinks[0];
    assert_eq!(bl.proposed_target, "/new/auth");
    assert_eq!(bl.new_resolved.as_deref(), Some("new/auth.md"));
    assert!(!bl.missing_target);

    // Execute actual rename and assert preview & rename agree identically.
    eng.rename(WS, id, "old", "new").await.unwrap();
    let after = eng.note(WS, id, "guides/a.md").await.unwrap();
    assert!(after.raw.contains("[[/new/auth]]"));
    assert!(after
        .outgoing
        .iter()
        .any(|l| l.raw_target == "/new/auth" && l.dst_path.as_deref() == Some("new/auth.md")));
}

#[tokio::test]
async fn ot_31_07_verification_filter_pages_past_unverified_candidates() {
    let (eng, _dir, id) = setup_vault(&[
        ("a.md", "---\ntype: Reference\ntitle: A\n---\nUnverified A.\n"),
        ("b.md", "---\ntype: Reference\ntitle: B\n---\nUnverified B.\n"),
        ("c.md", "---\ntype: Reference\ntitle: C\n---\nUnverified C.\n"),
        ("d.md", "---\ntype: Reference\ntitle: D\n---\nUnverified D.\n"),
        (
            "z.md",
            "---\ntype: Reference\ntitle: Z\nverified:\n  - by: human:alice\n    at: \"2026-04-01T10:00:00Z\"\n---\nVerified Z.\n",
        ),
    ])
    .await;

    let hits = eng
        .search(
            WS,
            id,
            &SearchReq {
                query: "verified:human".into(),
                limit: 1,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "z.md");
}

#[tokio::test]
async fn ot_31_08_scope_operators_page_past_higher_ranked_out_of_scope_hits() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "c1.md",
            "# One\n```rust\nretry retry retry retry retry\n```\n",
        ),
        ("c2.md", "# Two\n```rust\nretry retry retry retry\n```\n"),
        ("c3.md", "# Three\n```rust\nretry retry retry\n```\n"),
        ("c4.md", "# Four\n```rust\nretry retry\n```\n"),
        ("h5.md", "# Guide\n## Retry Strategy\nBackoff overview.\n"),
    ])
    .await;

    let heading_hits = eng
        .search(
            WS,
            id,
            &SearchReq {
                query: "in:headings retry".into(),
                limit: 1,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(heading_hits.len(), 1);
    assert_eq!(heading_hits[0].path, "h5.md");

    // Reverse: four heading-only notes + one code-only note -> `in:code retry` with limit 1.
    let (eng2, _dir2, id2) = setup_vault(&[
        ("h1.md", "## retry retry retry retry\nProse.\n"),
        ("h2.md", "## retry retry retry\nProse.\n"),
        ("h3.md", "## retry retry\nProse.\n"),
        ("h4.md", "## retry\nProse.\n"),
        ("code5.md", "# Setup\n```bash\nretry --max=3\n```\n"),
    ])
    .await;
    let code_hits = eng2
        .search(
            WS,
            id2,
            &SearchReq {
                query: "in:code retry".into(),
                limit: 1,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(code_hits.len(), 1);
    assert_eq!(code_hits[0].path, "code5.md");
}

#[test]
fn ot_31_09_inline_source_does_not_inherit_unrelated_section_revision() {
    let md = r#"---
type: Reference
title: Orders API
generated:
  by: agent:docs
  revision: docrev999
sources:
  - resource: src/A.rs
    section: Response
    revision: A1
---
## Response
[source:src/B.rs] Unrelated inline file without revision.

[source:src/A.rs] Matching inline file inherits A1.
"#;
    let prov = crate::doc_intelligence::trace_note_paragraph_revisions(md);
    assert_eq!(prov.len(), 2);
    assert_eq!(prov[0].source_resource.as_deref(), Some("src/B.rs"));
    assert_eq!(prov[0].source_revision, None);
    assert_eq!(prov[0].level, AttributionLevel::Inline);

    assert_eq!(prov[1].source_resource.as_deref(), Some("src/A.rs"));
    assert_eq!(prov[1].source_revision.as_deref(), Some("A1"));
    assert_eq!(prov[1].level, AttributionLevel::Inline);
}

#[test]
fn ot_31_11_api_diff_tracks_repeated_response_subheadings_by_ancestry() {
    let before = r#"# API
## GET /orders
### Response
| Field | Type | Required | Description |
| --- | --- | --- | --- |
| id | string | yes | Order ID |

## GET /users
### Response
| Field | Type | Required | Description |
| --- | --- | --- | --- |
| id | string | yes | User ID |
"#;
    let after = r#"# API
## GET /orders
### Response
| Field | Type | Required | Description |
| --- | --- | --- | --- |
| id | integer | yes | Order ID |

## GET /users
### Response
| Field | Type | Required | Description |
| --- | --- | --- | --- |
| id | string | yes | User ID |
"#;
    let diff = crate::doc_intelligence::diff_api_doc_markdown(before, after);
    assert_eq!(diff.changes.len(), 1);
    assert_eq!(diff.changes[0].scope, "API > GET /orders > Response");
    assert_eq!(diff.changes[0].field, "id");
    assert_eq!(diff.changes[0].kind, ApiFieldChangeKind::TypeChanged);
    assert!(diff.changes[0].breaking);
}

#[tokio::test]
async fn ot_31_13_relative_markdown_asset_strictly_resolves_from_source_dir() {
    let (eng, dir, id) = setup_vault(&[(
        "docs/a.md",
        "# A\nSee [diagram](diagram.png) and ![pic](diagram.png).\n",
    )])
    .await;
    std::fs::create_dir_all(dir.path().join("other")).unwrap();
    std::fs::write(dir.path().join("other/diagram.png"), b"PNG").unwrap();
    eng.scan(id).await.unwrap();

    let report = eng
        .validate_export_assets(
            WS,
            id,
            &ValidateExportAssetsReq {
                paths: vec!["docs/a.md".into()],
            },
        )
        .await
        .unwrap();
    assert!(!report.export_ready);
    assert_eq!(report.broken_assets.len(), 2);
    assert!(report
        .broken_assets
        .iter()
        .all(|b| b.source_path == "docs/a.md" && b.raw_link == "diagram.png"));
}

#[tokio::test]
async fn ot_31_14_template_upgrade_preserves_fenced_shell_comments_and_trailing_text() {
    let existing = r#"---
type: Runbook
title: Cache Ops
---
## Overview
Old overview.

## Handwritten Annotations
```sh
# Check service
systemctl status cache-d
```

Trailing handwritten note after the shell example.
"#;
    let template = "---\ntype: Runbook\ntitle: Cache Ops v2\n---\n## Overview\nNew overview.\n";
    let (eng, _dir, id) = setup_vault(&[("ops.md", existing)]).await;
    let resp = eng
        .upgrade_note_template(
            WS,
            id,
            &TemplateUpgradeReq {
                path: "ops.md".into(),
                new_template: template.into(),
                if_hash: None,
                dry_run: false,
            },
        )
        .await
        .unwrap();
    assert!(resp.applied);
    let saved = eng.note(WS, id, "ops.md").await.unwrap();
    assert!(saved.raw.contains("# Check service"));
    assert!(saved.raw.contains("systemctl status cache-d"));
    assert!(saved
        .raw
        .contains("Trailing handwritten note after the shell example."));
}

#[tokio::test]
async fn ot_31_15_frontmatter_repair_respects_okf_reserved_note_rules() {
    let (eng, _dir, id) = setup_vault(&[
        ("index.md", "---\nokf_version: \"0.2\"\n---\n# Root\n"),
        ("docs/index.md", "# Docs Index\n- [[docs/guide]]\n"),
        ("docs/log.md", "## 2026-04-01\n- Added guide\n"),
        (
            "docs/guide.md",
            "---\ntype: Guide\ntitle: Guide\ndescription: A guide.\ntimestamp: \"2026-04-01T00:00:00Z\"\n---\n# Guide\nBody.\n",
        ),
    ])
    .await;

    let preview_dir_idx = eng
        .preview_frontmatter_repairs(
            WS,
            id,
            &FrontmatterRepairReq {
                path: "docs/index.md".into(),
                content_override: None,
                if_hash: None,
            },
        )
        .await
        .unwrap();
    assert!(!preview_dir_idx.needs_repair);

    let preview_log = eng
        .preview_frontmatter_repairs(
            WS,
            id,
            &FrontmatterRepairReq {
                path: "docs/log.md".into(),
                content_override: None,
                if_hash: None,
            },
        )
        .await
        .unwrap();
    assert!(!preview_log.needs_repair);

    let preview_root = eng
        .preview_frontmatter_repairs(
            WS,
            id,
            &FrontmatterRepairReq {
                path: "index.md".into(),
                content_override: Some(
                    "---\nokf_version: \"0.2\"\ntype: Concept\ntitle: Bad\n---\n# Root\n".into(),
                ),
                if_hash: None,
            },
        )
        .await
        .unwrap();
    assert!(preview_root.needs_repair);
    assert!(preview_root.repaired_content.contains("okf_version"));
    assert!(!preview_root.repaired_content.contains("type:"));

    // Apply on docs/index.md does not introduce E3 errors in okf_validate.
    let _ = eng
        .apply_frontmatter_repairs(
            WS,
            id,
            &FrontmatterRepairReq {
                path: "docs/index.md".into(),
                content_override: None,
                if_hash: None,
            },
        )
        .await
        .unwrap();
    let report = eng.okf_validate(WS, id).await.unwrap();
    assert!(
        !report.errors.iter().any(|e| e.rule == "E3"),
        "expected no E3 errors, got {:?}",
        report.errors
    );
}

#[tokio::test]
async fn ot_31_16_move_cluster_impact_detects_split_after_external_rename_and_rescan() {
    let (eng, dir, id) = setup_vault(&[
        ("a.md", "# A\nLinks to [[sub/b]].\n"),
        ("sub/b.md", "# B\nConnected node.\n"),
    ])
    .await;

    // Externally move `sub/b.md` -> `archive/b-moved.md` without rewriting `a.md`, then rescan.
    std::fs::create_dir_all(dir.path().join("archive")).unwrap();
    std::fs::rename(
        dir.path().join("sub/b.md"),
        dir.path().join("archive/b-moved.md"),
    )
    .unwrap();
    eng.scan(id).await.unwrap();

    let impact = eng
        .analyze_move_cluster_impact(
            WS,
            id,
            &MoveClusterImpactReq {
                from: "sub/b.md".into(),
                to: "archive/b-moved.md".into(),
                rewrite_links: false,
                previous_snapshot: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(impact.components_before, 1);
    assert_eq!(impact.components_after, 2);
    assert_eq!(impact.newly_disconnected_clusters.len(), 2);
    assert!(impact
        .broken_edges
        .iter()
        .any(|(src, raw)| src == "a.md" && raw == "sub/b"));
}

#[tokio::test]
async fn ot_31_18_nested_packages_assign_each_source_file_once() {
    let repo = TempDir::new().unwrap();
    std::fs::create_dir_all(repo.path().join("src")).unwrap();
    std::fs::write(repo.path().join("package.json"), r#"{"name":"root-app"}"#).unwrap();
    std::fs::write(repo.path().join("src/a.ts"), "export const a = 1;\n").unwrap();

    std::fs::create_dir_all(repo.path().join("packages/b/src")).unwrap();
    std::fs::write(
        repo.path().join("packages/b/package.json"),
        r#"{"name":"pkg-b"}"#,
    )
    .unwrap();
    std::fs::write(
        repo.path().join("packages/b/src/b.ts"),
        "export const b = 2;\n",
    )
    .unwrap();

    let (eng, _dir, id) = setup_vault(&[(
        "docs/b.md",
        "---\ntype: Reference\ntitle: Pkg B\nsources:\n  - resource: packages/b/src/b.ts\n---\n# Pkg B\n",
    )])
    .await;

    let report = eng
        .compute_package_coverage(
            WS,
            id,
            &PackageCoverageReq {
                repo_root: repo.path().to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    let root_pkg = report
        .packages
        .iter()
        .find(|p| p.package_name == "root-app")
        .unwrap();
    let b_pkg = report
        .packages
        .iter()
        .find(|p| p.package_name == "pkg-b")
        .unwrap();
    assert_eq!(root_pkg.total_files, 1);
    assert_eq!(root_pkg.documented_files, 0);
    assert_eq!(root_pkg.coverage_pct, 0.0);
    assert_eq!(b_pkg.total_files, 1);
    assert_eq!(b_pkg.documented_files, 1);
    assert_eq!(b_pkg.coverage_pct, 100.0);
    assert_eq!(report.overall_coverage_pct, 50.0);
}

#[tokio::test]
async fn ot_31_19_rust_same_line_attributes_and_distinguishable_read_failures() {
    let repo = TempDir::new().unwrap();
    std::fs::write(
        repo.path().join("attr.rs"),
        "#[inline] pub fn compute() {}\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("empty.rs"), "// no symbols\n").unwrap();
    std::fs::write(repo.path().join("data.bin"), "opaque").unwrap();

    let (eng, _dir, id) = setup_vault(&[("a.md", "# A\n")]).await;
    let res = eng
        .classify_file_symbols(
            WS,
            id,
            &ClassifyFilesReq {
                repo_root: repo.path().to_string_lossy().into_owned(),
                paths: vec![
                    "attr.rs".into(),
                    "empty.rs".into(),
                    "data.bin".into(),
                    "missing.rs".into(),
                ],
            },
        )
        .await
        .unwrap();
    assert_eq!(res[0].outcome, FileSymbolScanOutcome::ParsedWithSymbols);
    assert_eq!(res[0].symbols, vec!["compute".to_string()]);
    assert_eq!(res[1].outcome, FileSymbolScanOutcome::ParsedNoSymbols);
    assert_eq!(res[2].outcome, FileSymbolScanOutcome::UnsupportedParser);
    assert_eq!(res[3].outcome, FileSymbolScanOutcome::ReadFailed);
}

#[test]
fn ot_31_21_quoted_resolved_disagreement_markers_excluded() {
    let md = r#"---
type: Decision
title: Cache
---
## Policy
<!-- review:disagreement reviewer="alice" status="resolved" Already agreed -->
<!-- review:disagreement reviewer="bob" status="open" Needs benchmark -->
"#;
    let items = crate::maintenance::extract_note_disagreements("cache.md", md);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].reviewers, vec!["bob".to_string()]);
}

#[tokio::test]
async fn ot_31_22_retry_section_rejects_ambiguous_and_targets_second_response_byte_identically() {
    let original = "---\ntype: Reference\ntitle: Endpoints\n---\n# Endpoint A\n## Response\nEndpoint A response body.\n\n# Endpoint B\n## Response\nFailed generation.\n";
    let (eng, _dir, id) = setup_vault(&[("api.md", original)]).await;

    // Bare "Response" is ambiguous and MUST be rejected before writing.
    let amb = eng
        .retry_failed_section(
            WS,
            id,
            &RetrySectionReq {
                path: "api.md".into(),
                heading: "Response".into(),
                replacement_body: "Replaced".into(),
                if_hash: None,
                section_index: None,
            },
        )
        .await;
    assert!(matches!(amb, Err(otto_core::Error::Invalid(_))));
    assert_eq!(eng.note(WS, id, "api.md").await.unwrap().raw, original);

    // Full heading ancestry targets ONLY Endpoint B's Response, keeping Endpoint A byte-identical.
    let ok = eng
        .retry_failed_section(
            WS,
            id,
            &RetrySectionReq {
                path: "api.md".into(),
                heading: "Endpoint B > Response".into(),
                replacement_body: "Endpoint B fixed response.".into(),
                if_hash: None,
                section_index: None,
            },
        )
        .await
        .unwrap();
    assert!(ok.section_replaced);
    let updated = eng.note(WS, id, "api.md").await.unwrap().raw;
    let prefix_a = "# Endpoint A\n## Response\nEndpoint A response body.\n\n";
    assert!(updated.contains(prefix_a));
    assert!(updated.contains("# Endpoint B\n## Response\nEndpoint B fixed response.\n"));
}

#[tokio::test]
async fn ot_31_23_self_supersede_rejected_without_modifying_disk() {
    let raw = "---\ntype: Decision\ntitle: ADR 1\nstatus: stable\n---\n# ADR 1\nOriginal.\n";
    let (eng, _dir, id) = setup_vault(&[("decisions/adr-001.md", raw)]).await;

    let err = eng
        .mark_decision_superseded(
            WS,
            id,
            &SupersedeDecisionReq {
                archived_path: "decisions/adr-001.md".into(),
                replacement_path: "decisions/adr-001.md".into(),
                reason: None,
                if_hash: None,
            },
        )
        .await;
    assert!(matches!(err, Err(otto_core::Error::Invalid(_))));
    assert_eq!(
        eng.note(WS, id, "decisions/adr-001.md").await.unwrap().raw,
        raw,
        "failed self-supersede must leave note byte-identical"
    );
}

#[tokio::test]
async fn ot_31_24_incident_body_link_persisted_and_updated_across_real_runbook_rename() {
    let (eng, _dir, id) = setup_vault(&[
        (
            "runbooks/db-failover.md",
            "---\ntype: Runbook\ntitle: DB Failover\n---\n# DB Failover\n## Promote Replica\nSteps.\n",
        ),
        (
            "incidents/inc-500.md",
            "---\ntype: Incident\ntitle: INC-500\n---\n# INC-500\nNo prior runbook reference.\n",
        ),
    ])
    .await;

    eng.link_incident_to_runbook_step(
        WS,
        id,
        &LinkIncidentStepReq {
            incident_path: "incidents/inc-500.md".into(),
            runbook_path: "runbooks/db-failover.md".into(),
            step_heading: "Promote Replica".into(),
            incident_id: Some("INC-500".into()),
            summary: None,
        },
    )
    .await
    .unwrap();

    let linked_note = eng.note(WS, id, "incidents/inc-500.md").await.unwrap();
    let (_, body) = crate::parse::split_frontmatter(&linked_note.raw);
    assert!(
        body.contains("[[runbooks/db-failover#Promote Replica]]"),
        "navigable step link must be written into note body, got: {body}"
    );
    assert!(linked_note.outgoing.iter().any(|l| {
        l.dst_path.as_deref() == Some("runbooks/db-failover.md")
            && l.anchor.as_deref() == Some("Promote Replica")
    }));

    // Real rename of the runbook updates BOTH the outgoing body link AND frontmatter metadata!
    eng.rename(
        WS,
        id,
        "runbooks/db-failover.md",
        "runbooks/db-failover-v2.md",
    )
    .await
    .unwrap();
    let after = eng.note(WS, id, "incidents/inc-500.md").await.unwrap();
    assert!(after.outgoing.iter().any(|l| {
        l.dst_path.as_deref() == Some("runbooks/db-failover-v2.md")
            && l.anchor.as_deref() == Some("Promote Replica")
    }));
    assert_eq!(
        after.meta.frontmatter["runbook_step"].as_str(),
        Some("[[runbooks/db-failover-v2#Promote Replica]]")
    );
}

#[tokio::test]
async fn ot_31_25_offline_bundle_rewrites_markdown_and_wiki_links_in_both_formats() {
    let (eng, _dir, id) = setup_vault(&[
        ("a.md", "# Proc A\nGo to [Next](b.md).\n"),
        ("b.md", "# Proc B\nBack to [[a|Start]].\n"),
    ])
    .await;

    let bundle = eng
        .build_offline_procedure_bundle(
            WS,
            id,
            &OfflineBundleReq {
                paths: vec!["a.md".into()],
                include_linked_depth: 1,
                title: Some("Offline Pack".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(bundle.documents.len(), 2);
    let b_anchor = &bundle
        .documents
        .iter()
        .find(|d| d.path == "b.md")
        .unwrap()
        .anchor_id;
    let a_anchor = &bundle
        .documents
        .iter()
        .find(|d| d.path == "a.md")
        .unwrap()
        .anchor_id;
    assert!(
        bundle
            .printable_html
            .contains(&format!("<a href=\"#{b_anchor}\">Next</a>")),
        "HTML must rewrite Markdown link to anchor: {}",
        bundle.printable_html
    );
    assert!(bundle
        .printable_html
        .contains(&format!("id=\"{b_anchor}\"")));
    assert!(
        bundle.markdown.contains(&format!("[Next](#{b_anchor})")),
        "Markdown bundle must rewrite filename link to local anchor: {}",
        bundle.markdown
    );
    assert!(!bundle.markdown.contains("[Next](b.md)"));
    assert!(bundle
        .printable_html
        .contains(&format!("<a href=\"#{a_anchor}\">Start</a>")));
}

#[tokio::test]
async fn ot_31_26_supersede_action_followed_by_knowledge_search_surfaces_current_and_hides_restricted(
) {
    let (eng, _dir, id) = setup_vault(&[
        (
            "decisions/old.md",
            "---\ntype: Decision\ntitle: Legacy Token Format\nstatus: stable\n---\n# Legacy Token Format\nUnique legacy phrase: xylophonelegacytoken.\n",
        ),
        (
            "decisions/new.md",
            "---\ntype: Decision\ntitle: Modern OIDC Tokens\nstatus: stable\n---\n# Modern OIDC Tokens\nUses OIDC JWTs.\n",
        ),
        (
            "decisions/restricted-new.md",
            "---\ntype: Decision\ntitle: Top Secret Migration\nvisibility: private\nowner: user-admin\nstatus: stable\n---\n# Top Secret Migration\nConfidential details.\n",
        ),
    ])
    .await;

    // 1. Supersede old.md with new.md using the shipped action.
    eng.mark_decision_superseded(
        WS,
        id,
        &SupersedeDecisionReq {
            archived_path: "decisions/old.md".into(),
            replacement_path: "decisions/new.md".into(),
            reason: Some("Migrated".into()),
            if_hash: None,
        },
    )
    .await
    .unwrap();

    let access_user = crate::knowledge_search::KnowledgeAccess {
        user_id: "user-viewer".into(),
        is_root: false,
        can_vault: true,
        can_memory: false,
        can_design: false,
    };

    // Search for a phrase unique to old.md -> MUST surface new.md (Current) ranked ahead of old.md!
    let resp = eng
        .search_knowledge(
            WS,
            &access_user,
            &KnowledgeSearchReq {
                query: "xylophonelegacytoken".into(),
                sources: vec![KnowledgeSource::Vault],
                vault_id: Some(id),
                include_superseded: Some(true),
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(resp.hits.len(), 2);
    assert_eq!(resp.hits[0].title, "Modern OIDC Tokens");
    assert_eq!(resp.hits[0].status, KnowledgeStatus::Current);
    assert_eq!(resp.hits[1].title, "Legacy Token Format");
    assert_eq!(resp.hits[1].status, KnowledgeStatus::Superseded);

    // 2. If replacement is restricted, non-owner MUST NOT see replacement's title or snippet!
    let (eng2, _dir2, id2) = setup_vault(&[
        (
            "old-sec.md",
            "---\ntype: Decision\ntitle: Old Public Decision\nstatus: stable\n---\nUnique old phrase: quartzonlyoldphrase.\n",
        ),
        (
            "secret-new.md",
            "---\ntype: Decision\ntitle: Restricted Replacement Title\ndescription: Secret snippet\nvisibility: private\nowner: user-admin\nstatus: stable\n---\nRestricted body.\n",
        ),
    ])
    .await;
    eng2.mark_decision_superseded(
        WS,
        id2,
        &SupersedeDecisionReq {
            archived_path: "old-sec.md".into(),
            replacement_path: "secret-new.md".into(),
            reason: None,
            if_hash: None,
        },
    )
    .await
    .unwrap();

    let resp_restricted = eng2
        .search_knowledge(
            WS,
            &access_user,
            &KnowledgeSearchReq {
                query: "quartzonlyoldphrase".into(),
                sources: vec![KnowledgeSource::Vault],
                vault_id: Some(id2),
                include_superseded: Some(true),
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(resp_restricted.hits.len(), 1);
    assert_eq!(resp_restricted.hits[0].title, "Old Public Decision");
    assert!(!resp_restricted
        .hits
        .iter()
        .any(|h| h.title.contains("Restricted") || h.snippet.contains("Secret")));
}

#[tokio::test]
async fn ot_31_05_qualify_root_target_uses_slash_prefix_and_clears_ambiguity() {
    let (eng, _dir, id) = setup_vault(&[
        ("Auth.md", "# Root Auth\nRoot authentication contract.\n"),
        (
            "project/Auth.md",
            "# Project Auth\nProject-scoped auth note.\n",
        ),
        ("guide.md", "# Guide\nSee [[Auth]] for details.\n"),
    ])
    .await;

    let before = eng
        .find_ambiguous_wikilinks(WS, id, Some("guide.md"))
        .await
        .unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].raw_target, "Auth");

    let saved = eng
        .qualify_wikilink(
            WS,
            id,
            &QualifyWikilinkReq {
                path: "guide.md".into(),
                raw_target: "Auth".into(),
                chosen_path: "Auth.md".into(),
                preserve_alias: false,
                if_hash: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(saved.qualified_target, "/Auth");
    assert_eq!(saved.resolved_path.as_deref(), Some("Auth.md"));
    assert!(!saved.missing_target);

    let note = eng.note(WS, id, "guide.md").await.unwrap();
    assert!(
        note.raw.contains("[[/Auth]]"),
        "expected [[/Auth]] in saved guide.md, got:\n{}",
        note.raw
    );
    assert!(note
        .outgoing
        .iter()
        .any(|l| l.dst_path.as_deref() == Some("Auth.md")));

    // Reload ambiguity list: must no longer flag guide.md!
    let after = eng
        .find_ambiguous_wikilinks(WS, id, Some("guide.md"))
        .await
        .unwrap();
    assert!(
        after.is_empty(),
        "expected zero remaining ambiguities after qualifying root Auth.md, got {after:?}"
    );
}

#[tokio::test]
async fn ot_31_22_retry_second_repeated_heading_under_same_parent_with_section_index() {
    let (eng, _dir, id) = setup_vault(&[(
        "api.md",
        "# API\n\n## Response\nFirst response body.\n\n## Response\nSecond broken body.\n",
    )])
    .await;

    // Exact panel payload: ancestryPath + section_index for the second ## Response.
    let res = eng
        .retry_failed_section(
            WS,
            id,
            &RetrySectionReq {
                path: "api.md".into(),
                heading: "API > Response".into(),
                replacement_body: "Second fixed body.".into(),
                if_hash: None,
                section_index: Some(2),
            },
        )
        .await
        .unwrap();
    assert!(res.section_replaced);
    let updated = eng.note(WS, id, "api.md").await.unwrap();
    assert!(updated.raw.contains("## Response\nFirst response body."));
    assert!(updated.raw.contains("## Response\nSecond fixed body."));
    assert!(!updated.raw.contains("Second broken body."));

    // Also verify `#2` occurrence selector with section_index 2 succeeds and
    // a mismatched occurrence `#1` with section_index 2 is rejected.
    let res_hash = eng
        .retry_failed_section(
            WS,
            id,
            &RetrySectionReq {
                path: "api.md".into(),
                heading: "API > Response#2".into(),
                replacement_body: "Second fixed again.".into(),
                if_hash: None,
                section_index: Some(2),
            },
        )
        .await
        .unwrap();
    assert!(res_hash.section_replaced);
    let updated2 = eng.note(WS, id, "api.md").await.unwrap();
    assert!(updated2.raw.contains("## Response\nFirst response body."));
    assert!(updated2.raw.contains("## Response\nSecond fixed again."));

    let mismatch = eng
        .retry_failed_section(
            WS,
            id,
            &RetrySectionReq {
                path: "api.md".into(),
                heading: "API > Response#1".into(),
                replacement_body: "Wrong target.".into(),
                if_hash: None,
                section_index: Some(2),
            },
        )
        .await;
    assert!(mismatch.is_err());
}
