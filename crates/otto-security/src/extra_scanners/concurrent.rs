//! Concurrent per-tool orchestration with per-root / per-module result caching
//! for `extra_scanners`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use otto_core::Result;
use tokio_util::sync::CancellationToken;

use super::{
    cargo_advisory_db_stamp, cargo_files_fingerprint, collect_govulncheck_for_module,
    engine_run_with_mode, extra_cache_path, git_head_stamp, go_mod_has_requires,
    go_module_fingerprint, local_engine_version, lockfiles_fingerprint, read_cached_findings,
    read_cached_govulncheck, root_snapshot_fingerprint, run_cargo_audit_for_root,
    run_gitleaks_for_root, run_gosec_for_root, run_grype_for_root, run_osv_scanner_for_root,
    write_cached_findings, write_cached_govulncheck, write_cached_govulncheck_fallback,
    ExtraScannerCtx, ResolvedTool, ToolRunStats, EXTRA_CACHE_VERSION, EXTRA_MULTI_CONCURRENCY,
};
use crate::relevance::RuntimeHints;
use crate::{EngineNote, EngineRun, Finding, ScanMode, ScanSettings};

pub(super) type ToolScanBatch = (Option<EngineRun>, Vec<Finding>, Vec<EngineNote>, bool);
pub(super) type GovulnBatch = (
    Option<EngineRun>,
    Vec<(PathBuf, PathBuf, crate::reachability::go::GovulncheckReport)>,
    Vec<EngineNote>,
);

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_gosec_batch(
    gosec_tool: Option<ResolvedTool>,
    discovered_go_modules: &[(PathBuf, PathBuf)],
    settings: &ScanSettings,
    hints: &RuntimeHints,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    toolchains: &Path,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<ToolScanBatch> {
    let mut findings = Vec::new();
    let mut skipped = Vec::new();
    let mut truncated = false;
    let started = Instant::now();
    let run = if let Some(tool) = gosec_tool {
        let futs: Vec<_> = discovered_go_modules
            .iter()
            .map(|(scan_root, mod_dir)| {
                let tool_bin = tool.binary.clone();
                let tool_ver = tool.version.version.clone();
                let scan_root = scan_root.clone();
                let mod_dir = mod_dir.clone();
                let root_idx = index.and_then(|idx| idx.get(&scan_root)).cloned();
                async move {
                    let effective_excludes = settings.effective_excludes_for_root(&scan_root);
                    let cache_key = if let Some(idx) = root_idx {
                        let sr = scan_root.clone();
                        let md = mod_dir.clone();
                        let c = cancel.clone();
                        let fp = tokio::task::spawn_blocking(move || {
                            go_module_fingerprint(&sr, &md, Some(&idx), &c)
                        })
                        .await
                        .ok()
                        .flatten();
                        fp.and_then(|fp| {
                            crate::store::encode(&(
                                EXTRA_CACHE_VERSION,
                                "gosec",
                                &tool_ver,
                                settings.include_tests,
                                &effective_excludes,
                                &fp,
                            ))
                            .ok()
                        })
                    } else {
                        None
                    };
                    let cache_path = extra_cache_path(toolchains, "gosec", &mod_dir);
                    if let Some(ref key) = cache_key {
                        if let Some(cached) = read_cached_findings(&cache_path, key).await {
                            return Ok::<_, otto_core::Error>((
                                cached,
                                Vec::new(),
                                false,
                                true,
                                true,
                            ));
                        }
                    }
                    let mut local_findings = Vec::new();
                    let mut local_skipped = Vec::new();
                    let mut local_stats = ToolRunStats::default();
                    let mut ctx = ExtraScannerCtx {
                        settings,
                        hints,
                        timeout,
                        findings: &mut local_findings,
                        skipped: &mut local_skipped,
                        progress: None,
                        cancel,
                        truncated: false,
                    };
                    run_gosec_for_root(&tool_bin, &scan_root, &mod_dir, &mut ctx, &mut local_stats)
                        .await?;
                    let local_trunc = ctx.truncated;
                    if local_stats.any_ok {
                        if let Some(key) = cache_key {
                            write_cached_findings(&cache_path, key, &local_findings).await;
                        }
                    }
                    Ok((
                        local_findings,
                        local_skipped,
                        local_trunc,
                        local_stats.any_ok,
                        false,
                    ))
                }
            })
            .collect();
        let results = crate::engine::try_join_bounded(futs, EXTRA_MULTI_CONCURRENCY).await?;
        let mut any_ok = false;
        let mut any_uncached = false;
        for (mut f, mut s, t, ok, cached) in results {
            findings.append(&mut f);
            skipped.append(&mut s);
            truncated |= t;
            any_ok |= ok;
            if ok && !cached {
                any_uncached = true;
            }
        }
        let mode = if any_uncached {
            ScanMode::Full
        } else {
            ScanMode::Cached
        };
        any_ok.then(|| {
            engine_run_with_mode(
                "gosec",
                tool.version,
                started.elapsed().as_millis() as u64,
                mode,
            )
        })
    } else {
        None
    };
    Ok((run, findings, skipped, truncated))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_gitleaks_batch(
    gitleaks_tool: Option<ResolvedTool>,
    roots: &[PathBuf],
    settings: &ScanSettings,
    hints: &RuntimeHints,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    toolchains: &Path,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<ToolScanBatch> {
    let mut findings = Vec::new();
    let mut skipped = Vec::new();
    let mut truncated = false;
    let started = Instant::now();
    let run = if let Some(tool) = gitleaks_tool {
        let futs: Vec<_> = roots
            .iter()
            .map(|root| {
                let tool_bin = tool.binary.clone();
                let tool_ver = tool.version.version.clone();
                let root = root.clone();
                let root_idx = index.and_then(|idx| idx.get(&root)).cloned();
                async move {
                    let effective_excludes = settings.effective_excludes_for_root(&root);
                    let cache_key = if let Some(idx) = root_idx {
                        let r = root.clone();
                        let c = cancel.clone();
                        let fp = tokio::task::spawn_blocking(move || {
                            let snap = root_snapshot_fingerprint(Some(&idx), &c)?;
                            let head = git_head_stamp(&r);
                            Some((snap, head))
                        })
                        .await
                        .ok()
                        .flatten();
                        fp.and_then(|(snap, head)| {
                            crate::store::encode(&(
                                EXTRA_CACHE_VERSION,
                                "gitleaks",
                                &tool_ver,
                                &effective_excludes,
                                &head,
                                &snap,
                            ))
                            .ok()
                        })
                    } else {
                        None
                    };
                    let cache_path = extra_cache_path(toolchains, "gitleaks", &root);
                    if let Some(ref key) = cache_key {
                        if let Some(cached) = read_cached_findings(&cache_path, key).await {
                            return Ok::<_, otto_core::Error>((
                                cached,
                                Vec::new(),
                                false,
                                true,
                                true,
                            ));
                        }
                    }
                    let mut local_findings = Vec::new();
                    let mut local_skipped = Vec::new();
                    let mut local_stats = ToolRunStats::default();
                    let mut ctx = ExtraScannerCtx {
                        settings,
                        hints,
                        timeout,
                        findings: &mut local_findings,
                        skipped: &mut local_skipped,
                        progress: None,
                        cancel,
                        truncated: false,
                    };
                    run_gitleaks_for_root(&tool_bin, &root, &mut ctx, &mut local_stats).await?;
                    let local_trunc = ctx.truncated;
                    if local_stats.any_ok {
                        if let Some(key) = cache_key {
                            write_cached_findings(&cache_path, key, &local_findings).await;
                        }
                    }
                    Ok((
                        local_findings,
                        local_skipped,
                        local_trunc,
                        local_stats.any_ok,
                        false,
                    ))
                }
            })
            .collect();
        let results = crate::engine::try_join_bounded(futs, EXTRA_MULTI_CONCURRENCY).await?;
        let mut any_ok = false;
        let mut any_uncached = false;
        for (mut f, mut s, t, ok, cached) in results {
            findings.append(&mut f);
            skipped.append(&mut s);
            truncated |= t;
            any_ok |= ok;
            if ok && !cached {
                any_uncached = true;
            }
        }
        let mode = if any_uncached {
            ScanMode::Full
        } else {
            ScanMode::Cached
        };
        any_ok.then(|| {
            engine_run_with_mode(
                "gitleaks",
                tool.version,
                started.elapsed().as_millis() as u64,
                mode,
            )
        })
    } else {
        None
    };
    Ok((run, findings, skipped, truncated))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_osv_batch(
    osv_scanner_bin: Option<PathBuf>,
    roots: &[PathBuf],
    settings: &ScanSettings,
    hints: &RuntimeHints,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    toolchains: &Path,
    db_bucket: u64,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<ToolScanBatch> {
    let mut findings = Vec::new();
    let mut skipped = Vec::new();
    let mut truncated = false;
    let started = Instant::now();
    let run = if let Some(bin) = osv_scanner_bin {
        let futs: Vec<_> = roots
            .iter()
            .map(|root| {
                let bin = bin.clone();
                let root = root.clone();
                let root_idx = index.and_then(|idx| idx.get(&root)).cloned();
                async move {
                    let effective_excludes = settings.effective_excludes_for_root(&root);
                    let cache_key = if let Some(idx) = root_idx {
                        let c = cancel.clone();
                        let fp = tokio::task::spawn_blocking(move || {
                            lockfiles_fingerprint(Some(&idx), &c)
                        })
                        .await
                        .ok()
                        .flatten();
                        fp.and_then(|fp| {
                            crate::store::encode(&(
                                EXTRA_CACHE_VERSION,
                                "osv-scanner",
                                db_bucket,
                                &effective_excludes,
                                &fp,
                            ))
                            .ok()
                        })
                    } else {
                        None
                    };
                    let cache_path = extra_cache_path(toolchains, "osv-scanner", &root);
                    if let Some(ref key) = cache_key {
                        if let Some(cached) = read_cached_findings(&cache_path, key).await {
                            return Ok::<_, otto_core::Error>((
                                cached,
                                Vec::new(),
                                false,
                                true,
                                true,
                            ));
                        }
                    }
                    let mut local_findings = Vec::new();
                    let mut local_skipped = Vec::new();
                    let mut local_stats = ToolRunStats::default();
                    let mut ctx = ExtraScannerCtx {
                        settings,
                        hints,
                        timeout,
                        findings: &mut local_findings,
                        skipped: &mut local_skipped,
                        progress: None,
                        cancel,
                        truncated: false,
                    };
                    run_osv_scanner_for_root(&bin, &root, &mut ctx, &mut local_stats).await?;
                    let local_trunc = ctx.truncated;
                    if local_stats.any_ok {
                        if let Some(key) = cache_key {
                            write_cached_findings(&cache_path, key, &local_findings).await;
                        }
                    }
                    Ok((
                        local_findings,
                        local_skipped,
                        local_trunc,
                        local_stats.any_ok,
                        false,
                    ))
                }
            })
            .collect();
        let results = crate::engine::try_join_bounded(futs, EXTRA_MULTI_CONCURRENCY).await?;
        let mut any_ok = false;
        let mut any_uncached = false;
        for (mut f, mut s, t, ok, cached) in results {
            findings.append(&mut f);
            skipped.append(&mut s);
            truncated |= t;
            any_ok |= ok;
            if ok && !cached {
                any_uncached = true;
            }
        }
        let mode = if any_uncached {
            ScanMode::Full
        } else {
            ScanMode::Cached
        };
        any_ok.then(|| {
            engine_run_with_mode(
                "osv-scanner",
                local_engine_version("local"),
                started.elapsed().as_millis() as u64,
                mode,
            )
        })
    } else {
        None
    };
    Ok((run, findings, skipped, truncated))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_cargo_audit_batch(
    cargo_audit_bin: Option<PathBuf>,
    cargo_audit_roots: &[&PathBuf],
    settings: &ScanSettings,
    hints: &RuntimeHints,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    toolchains: &Path,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<ToolScanBatch> {
    let mut findings = Vec::new();
    let mut skipped = Vec::new();
    let mut truncated = false;
    let started = Instant::now();
    let run = if let Some(bin) = cargo_audit_bin {
        let db_stamp = cargo_advisory_db_stamp();
        let futs: Vec<_> = cargo_audit_roots
            .iter()
            .map(|root| {
                let bin = bin.clone();
                let root = (*root).clone();
                let db_stamp = db_stamp.clone();
                let root_idx = index.and_then(|idx| idx.get(&root)).cloned();
                async move {
                    let cache_key = if let Some(idx) = root_idx {
                        let c = cancel.clone();
                        let fp = tokio::task::spawn_blocking(move || {
                            cargo_files_fingerprint(Some(&idx), &c)
                        })
                        .await
                        .ok()
                        .flatten();
                        fp.and_then(|fp| {
                            crate::store::encode(&(
                                EXTRA_CACHE_VERSION,
                                "cargo-audit",
                                settings.include_tests,
                                &db_stamp,
                                &fp,
                            ))
                            .ok()
                        })
                    } else {
                        None
                    };
                    let cache_path = extra_cache_path(toolchains, "cargo-audit", &root);
                    if let Some(ref key) = cache_key {
                        if let Some(cached) = read_cached_findings(&cache_path, key).await {
                            return Ok::<_, otto_core::Error>((
                                cached,
                                Vec::new(),
                                false,
                                true,
                                true,
                            ));
                        }
                    }
                    let mut local_findings = Vec::new();
                    let mut local_skipped = Vec::new();
                    let mut local_stats = ToolRunStats::default();
                    let mut ctx = ExtraScannerCtx {
                        settings,
                        hints,
                        timeout,
                        findings: &mut local_findings,
                        skipped: &mut local_skipped,
                        progress: None,
                        cancel,
                        truncated: false,
                    };
                    run_cargo_audit_for_root(&bin, &root, &mut ctx, &mut local_stats).await?;
                    let local_trunc = ctx.truncated;
                    if local_stats.any_ok {
                        if let Some(key) = cache_key {
                            write_cached_findings(&cache_path, key, &local_findings).await;
                        }
                    }
                    Ok((
                        local_findings,
                        local_skipped,
                        local_trunc,
                        local_stats.any_ok,
                        false,
                    ))
                }
            })
            .collect();
        let results = crate::engine::try_join_bounded(futs, EXTRA_MULTI_CONCURRENCY).await?;
        let mut any_ok = false;
        let mut any_uncached = false;
        for (mut f, mut s, t, ok, cached) in results {
            findings.append(&mut f);
            skipped.append(&mut s);
            truncated |= t;
            any_ok |= ok;
            if ok && !cached {
                any_uncached = true;
            }
        }
        let mode = if any_uncached {
            ScanMode::Full
        } else {
            ScanMode::Cached
        };
        any_ok.then(|| {
            engine_run_with_mode(
                "cargo-audit",
                local_engine_version("local"),
                started.elapsed().as_millis() as u64,
                mode,
            )
        })
    } else {
        None
    };
    Ok((run, findings, skipped, truncated))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_grype_batch(
    grype_bin: Option<PathBuf>,
    roots: &[PathBuf],
    settings: &ScanSettings,
    hints: &RuntimeHints,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    toolchains: &Path,
    db_bucket: u64,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<ToolScanBatch> {
    let mut findings = Vec::new();
    let mut skipped = Vec::new();
    let mut truncated = false;
    let started = Instant::now();
    let run = if let Some(bin) = grype_bin {
        let futs: Vec<_> = roots
            .iter()
            .map(|root| {
                let bin = bin.clone();
                let root = root.clone();
                let root_idx = index.and_then(|idx| idx.get(&root)).cloned();
                async move {
                    let effective_excludes = settings.effective_excludes_for_root(&root);
                    let cache_key = if let Some(idx) = root_idx {
                        let c = cancel.clone();
                        let fp = tokio::task::spawn_blocking(move || {
                            lockfiles_fingerprint(Some(&idx), &c)
                        })
                        .await
                        .ok()
                        .flatten();
                        fp.and_then(|fp| {
                            crate::store::encode(&(
                                EXTRA_CACHE_VERSION,
                                "grype",
                                db_bucket,
                                &effective_excludes,
                                &fp,
                            ))
                            .ok()
                        })
                    } else {
                        None
                    };
                    let cache_path = extra_cache_path(toolchains, "grype", &root);
                    if let Some(ref key) = cache_key {
                        if let Some(cached) = read_cached_findings(&cache_path, key).await {
                            return Ok::<_, otto_core::Error>((
                                cached,
                                Vec::new(),
                                false,
                                true,
                                true,
                            ));
                        }
                    }
                    let mut local_findings = Vec::new();
                    let mut local_skipped = Vec::new();
                    let mut local_stats = ToolRunStats::default();
                    let mut ctx = ExtraScannerCtx {
                        settings,
                        hints,
                        timeout,
                        findings: &mut local_findings,
                        skipped: &mut local_skipped,
                        progress: None,
                        cancel,
                        truncated: false,
                    };
                    run_grype_for_root(&bin, &root, &mut ctx, &mut local_stats).await?;
                    let local_trunc = ctx.truncated;
                    if local_stats.any_ok {
                        if let Some(key) = cache_key {
                            write_cached_findings(&cache_path, key, &local_findings).await;
                        }
                    }
                    Ok((
                        local_findings,
                        local_skipped,
                        local_trunc,
                        local_stats.any_ok,
                        false,
                    ))
                }
            })
            .collect();
        let results = crate::engine::try_join_bounded(futs, EXTRA_MULTI_CONCURRENCY).await?;
        let mut any_ok = false;
        let mut any_uncached = false;
        for (mut f, mut s, t, ok, cached) in results {
            findings.append(&mut f);
            skipped.append(&mut s);
            truncated |= t;
            any_ok |= ok;
            if ok && !cached {
                any_uncached = true;
            }
        }
        let mode = if any_uncached {
            ScanMode::Full
        } else {
            ScanMode::Cached
        };
        any_ok.then(|| {
            engine_run_with_mode(
                "grype",
                local_engine_version("local"),
                started.elapsed().as_millis() as u64,
                mode,
            )
        })
    } else {
        None
    };
    Ok((run, findings, skipped, truncated))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_govuln_batch(
    govulncheck_tool: Option<ResolvedTool>,
    discovered_go_modules: &[(PathBuf, PathBuf)],
    settings: &ScanSettings,
    hints: &RuntimeHints,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    toolchains: &Path,
    db_bucket: u64,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<GovulnBatch> {
    let mut reports = Vec::new();
    let mut skipped = Vec::new();
    let started = Instant::now();
    if !settings.checks.contains(&crate::Check::Vulnerability) {
        return Ok((None, reports, skipped));
    }
    let active_modules: Vec<&(PathBuf, PathBuf)> = discovered_go_modules
        .iter()
        .filter(|(_, mod_dir)| go_mod_has_requires(mod_dir))
        .collect();
    if active_modules.is_empty() {
        return Ok((None, reports, skipped));
    }

    // Load the static Go VulnDB index (`modules.json.gz`, ~71 KiB, cached 6h) once per
    // batch for both fast-skipping clean Go 1.17+ modules and module-level fallback when
    // `govulncheck ./...` cannot compile (e.g. `missing go.sum entry` or Go absent).
    let vulndb_index = crate::govulndb::load_module_index(toolchains, cancel).await;
    if govulncheck_tool.is_none() && vulndb_index.is_none() {
        return Ok((None, reports, skipped));
    }

    let tool_version = govulncheck_tool
        .as_ref()
        .map(|t| t.version.clone())
        .unwrap_or_else(|| local_engine_version("vulndb"));
    let tool_bin_opt = govulncheck_tool.as_ref().map(|t| t.binary.clone());
    // Use package-level source reachability (`-scan=package`, `-test=false`): compiles the exact
    // Go import graph in ~0.5-1s (15-20x faster than whole-program VTA `-scan=symbol`), soundly
    // marks unimported vulnerable packages `Unreachable`, and surfaces every Go VulnDB advisory.
    let args = vec![
        "-json".to_owned(),
        "-scan=package".to_owned(),
        "./...".to_owned(),
    ];

    let futs: Vec<_> = active_modules
        .into_iter()
        .map(|(scan_root, mod_dir)| {
            let tool_bin = tool_bin_opt.clone();
            let tool_ver = tool_version.version.clone();
            let args = args.clone();
            let scan_root = scan_root.clone();
            let mod_dir = mod_dir.clone();
            let root_idx = index.and_then(|idx| idx.get(&scan_root)).cloned();
            let vulndb_index = vulndb_index.clone();
            async move {
                let cache_key = if let Some(idx) = root_idx {
                    let sr = scan_root.clone();
                    let md = mod_dir.clone();
                    let c = cancel.clone();
                    let fp = tokio::task::spawn_blocking(move || {
                        go_module_fingerprint(&sr, &md, Some(&idx), &c)
                    })
                    .await
                    .ok()
                    .flatten();
                    fp.and_then(|fp| {
                        crate::store::encode(&(
                            EXTRA_CACHE_VERSION,
                            "govulncheck",
                            &tool_ver,
                            settings.include_tests,
                            db_bucket,
                            &fp,
                        ))
                        .ok()
                    })
                } else {
                    None
                };
                let cache_path = extra_cache_path(toolchains, "govulncheck", &mod_dir);
                if let Some(ref key) = cache_key {
                    if let Some(cached) = read_cached_govulncheck(&cache_path, key).await {
                        return Ok::<_, otto_core::Error>((
                            Some((scan_root, mod_dir, cached)),
                            Vec::new(),
                            true,
                            true,
                        ));
                    }
                }

                // Fast-skip clean Go 1.17+ modules with zero third-party candidates in
                // the static Go VulnDB index (no `go.work` workspace override).
                if let Some(ref idx) = vulndb_index {
                    if !mod_dir.join("go.work").exists() && !scan_root.join("go.work").exists() {
                        if let Ok(raw_mod) = tokio::fs::read_to_string(mod_dir.join("go.mod")).await
                        {
                            let parsed = crate::govulndb::parse_go_mod_deps(&raw_mod);
                            if parsed.go_version.is_some_and(|v| v >= (1, 17))
                                && idx.candidates_for(&parsed.requires).is_empty()
                            {
                                const EMPTY_SYMBOL: &[u8] =
                                    br#"{"config":{"scan_mode":"source","scan_level":"symbol"}}"#;
                                if let Some(key) = cache_key {
                                    write_cached_govulncheck(&cache_path, key, EMPTY_SYMBOL).await;
                                }
                                return Ok((
                                    Some((
                                        scan_root,
                                        mod_dir,
                                        crate::reachability::go::parse_govulncheck_stream(
                                            EMPTY_SYMBOL,
                                        ),
                                    )),
                                    Vec::new(),
                                    true,
                                    false,
                                ));
                            }
                        }
                    }
                }

                let mut local_skipped = Vec::new();
                let mut local_stats = ToolRunStats::default();
                if let Some(ref bin) = tool_bin {
                    let collected = collect_govulncheck_for_module(
                        bin,
                        &args,
                        &mod_dir,
                        hints,
                        vulndb_index.is_some(),
                        timeout,
                        cancel,
                        &mut local_skipped,
                        &mut local_stats,
                    )
                    .await?;
                    if let Some((report, raw_stdout)) = collected {
                        if let Some(key) = cache_key {
                            write_cached_govulncheck(&cache_path, key, &raw_stdout).await;
                        }
                        return Ok((
                            Some((scan_root, mod_dir, report)),
                            local_skipped,
                            local_stats.any_ok,
                            false,
                        ));
                    }
                }

                // Build-level `govulncheck ./...` failed (e.g. `missing go.sum entry`) or
                // binary is unavailable: fall back to verified Go VulnDB module-level
                // matching and cache the result so warm scans stay instant.
                if let Some(ref idx) = vulndb_index {
                    let matches =
                        crate::govulndb::match_go_mod(toolchains, &mod_dir, idx, cancel).await;
                    let fallback_report =
                        crate::reachability::go::GovulncheckReport::from_vulndb_fallback(&matches);
                    if let Some(key) = cache_key {
                        write_cached_govulncheck_fallback(&cache_path, key, &matches).await;
                    }
                    for note in &mut local_skipped {
                        note.failed = false;
                        note.reason.push_str(" (used Go VulnDB module fallback)");
                    }
                    return Ok((
                        Some((scan_root, mod_dir, fallback_report)),
                        local_skipped,
                        true,
                        false,
                    ));
                }

                Ok((None, local_skipped, local_stats.any_ok, false))
            }
        })
        .collect();
    let results = crate::engine::try_join_bounded(futs, EXTRA_MULTI_CONCURRENCY).await?;
    let mut any_ok = false;
    let mut any_uncached = false;
    for (opt_rep, mut s, ok, cached) in results {
        if let Some(rep) = opt_rep {
            reports.push(rep);
        }
        skipped.append(&mut s);
        any_ok |= ok;
        if ok && !cached {
            any_uncached = true;
        }
    }
    let mode = if any_uncached {
        ScanMode::Full
    } else {
        ScanMode::Cached
    };
    let run = any_ok.then(|| {
        engine_run_with_mode(
            "govulncheck",
            tool_version,
            started.elapsed().as_millis() as u64,
            mode,
        )
    });
    Ok((run, reports, skipped))
}
