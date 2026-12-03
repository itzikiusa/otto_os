//! High-level workspace filesystem and platform detection methods on [`TargetManager`].

#[path = "manager_search.rs"]
mod manager_search;

use std::collections::BTreeMap;
use std::time::Duration;

use otto_core::{Error, Result};

use crate::types::{
    IdeFileReadResp, IdeFileWriteResp, IdeFsMutateOp, IdeFsMutateResp, IdeFsTreeListing,
    IdeFsTreeResp, IdeGitBaseResp, IdePlatformInfo,
};

use super::fs_ops::{
    build_file_read_resp_owned, build_remote_tree_entries, invalidate_dir_listing_cache,
    list_local_dir_canonical_sync, mutate_local_fs_in_roots, mutate_remote_fs, normalize_arch_name,
    normalize_os_name, parse_uname_output, read_local_file_sync, resolve_local_existing_in_roots,
    sha256_hex, verify_local_expected_sha, verify_remote_expected_sha, write_local_atomic,
    HistoryWriteOpts,
};
use super::sdk_paths::{
    is_virtual_archive_uri, read_virtual_java_archive, resolve_local_readable_lazy,
};
use super::{
    remote_parent, resolve_local_prospective_in_roots, resolve_remote_in_roots,
    resolve_remote_in_roots_or_sdk, ResolvedTarget, TargetManager, MAX_FILE_READ_BYTES,
};

impl TargetManager {
    /// Detect `(os, arch)` of `target` (`macos`/`linux` × `aarch64`/`x86_64`).
    pub async fn detect_platform(&self, target: &ResolvedTarget) -> Result<IdePlatformInfo> {
        match target {
            ResolvedTarget::Local { .. } => Ok(IdePlatformInfo {
                os: normalize_os_name(std::env::consts::OS),
                arch: normalize_arch_name(std::env::consts::ARCH),
            }),
            ResolvedTarget::Ssh { .. } => {
                let key = target.cache_key();
                if let Some(cached) = self.ssh_platform_cache.get(&key) {
                    return Ok(cached.clone());
                }
                let out = self
                    .exec_command(
                        target,
                        "uname",
                        &["-s".into(), "-m".into()],
                        Some("/"),
                        &BTreeMap::new(),
                        Duration::from_secs(12),
                    )
                    .await?;
                if !out.success() {
                    return Err(Error::Upstream(format!(
                        "remote uname failed: {}",
                        out.stderr.trim()
                    )));
                }
                let info = parse_uname_output(&out.stdout);
                if self.ssh_platform_cache.len() >= 64 {
                    self.ssh_platform_cache.clear();
                }
                self.ssh_platform_cache.insert(key, info.clone());
                Ok(info)
            }
        }
    }

    /// Shallow 1-level directory listing on `target`; locally one batched `git check-ignore`
    /// marks the ignored entries (SSH listings carry no ignored marks).
    pub async fn list_tree(
        &self,
        target: &ResolvedTarget,
        path: Option<&str>,
        show_hidden: bool,
    ) -> Result<IdeFsTreeResp> {
        let platform = self.detect_platform(target).await?;
        match target {
            ResolvedTarget::Local {
                root,
                additional_roots,
                is_root_user,
                actor_id,
                ..
            } => {
                let root_buf = root.clone();
                let add_roots_buf = additional_roots.clone();
                let is_root = *is_root_user;
                let path_owned = path.unwrap_or("").to_string();
                let path_is_empty = path_owned.trim().is_empty();
                // Collapse canonicalize + read_dir + in-process gitignore evaluation
                // into a single spawn_blocking hop.
                let (resolved_dir, matched_root, mut entries, fallback_cands) =
                    tokio::task::spawn_blocking(move || {
                        let (resolved_dir, matched_root) = resolve_local_existing_in_roots(
                            &root_buf,
                            &add_roots_buf,
                            is_root,
                            &path_owned,
                        )?;
                        let mut entries =
                            list_local_dir_canonical_sync(&resolved_dir, show_hidden, !is_root)?;
                        let fallback =
                            super::tree_ignored::mark_git_ignored_sync(&resolved_dir, &mut entries);
                        Ok::<_, Error>((resolved_dir, matched_root, entries, fallback))
                    })
                    .await
                    .map_err(|e| Error::Internal(format!("list_tree join: {e}")))??;
                if path_is_empty {
                    if let Some(pool) = &self.lsp_pool {
                        pool.evict_detached_other_roots_for_user(
                            actor_id,
                            &matched_root,
                            root,
                            additional_roots,
                        );
                    }
                }
                if let Some(cands) = fallback_cands {
                    super::tree_ignored::finish_git_ignored_fallback(
                        &resolved_dir,
                        &mut entries,
                        cands,
                    )
                    .await;
                }
                let parent = if resolved_dir == matched_root {
                    None
                } else {
                    resolved_dir
                        .parent()
                        .filter(|p| p.starts_with(&matched_root))
                        .map(|p| p.to_string_lossy().into_owned())
                };
                Ok(IdeFsTreeResp {
                    root: matched_root.to_string_lossy().into_owned(),
                    path: resolved_dir.to_string_lossy().into_owned(),
                    parent,
                    target_os: platform.os,
                    target_arch: platform.arch,
                    entries,
                    listings: Vec::new(),
                })
            }
            ResolvedTarget::Ssh {
                spec,
                root,
                additional_roots,
                actor_id,
            } => {
                let (remote_dir, matched_root) =
                    resolve_remote_in_roots(root, additional_roots, path.unwrap_or(""))?;
                let sftp = self.acquire_sftp(actor_id, spec)?;
                let (raw_entries, _) = sftp.list_capped(&remote_dir, 5_000).await?;
                let entries = build_remote_tree_entries(&remote_dir, raw_entries, show_hidden);
                let parent = if remote_dir == matched_root {
                    None
                } else {
                    remote_parent(&remote_dir).filter(|p| p.starts_with(matched_root.as_str()))
                };
                Ok(IdeFsTreeResp {
                    root: matched_root,
                    path: remote_dir,
                    parent,
                    target_os: platform.os,
                    target_arch: platform.arch,
                    entries,
                    listings: Vec::new(),
                })
            }
        }
    }

    /// Shallow 1-level directory listing for `path` plus up to `more` extra folders in ONE
    /// batched `git check-ignore` per distinct local git repo root (collapsing up to 201
    /// `git` subprocess spawns into 1).
    pub async fn list_tree_with_more(
        &self,
        target: &ResolvedTarget,
        path: Option<&str>,
        more: Vec<String>,
        show_hidden: bool,
    ) -> Result<IdeFsTreeResp> {
        if more.is_empty() {
            return self.list_tree(target, path, show_hidden).await;
        }
        let platform = self.detect_platform(target).await?;
        match target {
            ResolvedTarget::Local {
                root,
                additional_roots,
                is_root_user,
                actor_id,
                ..
            } => {
                let root_buf = root.clone();
                let add_roots_buf = additional_roots.clone();
                let is_root = *is_root_user;
                let path_owned = path.unwrap_or("").to_string();
                let path_is_empty = path_owned.trim().is_empty();
                // Collapse path resolution, directory listing, and in-process gitignore
                // evaluation for primary + all extra dirs into ONE spawn_blocking hop.
                let (resolved_dir, matched_root, req_paths, mut batch, fallbacks) =
                    tokio::task::spawn_blocking(move || {
                        let (resolved_dir, matched_root) = resolve_local_existing_in_roots(
                            &root_buf,
                            &add_roots_buf,
                            is_root,
                            &path_owned,
                        )?;
                        let restricted = !is_root;
                        let primary =
                            list_local_dir_canonical_sync(&resolved_dir, show_hidden, restricted)?;
                        let mut batch: Vec<(std::path::PathBuf, Vec<crate::types::IdeFsEntry>)> =
                            Vec::with_capacity(1 + more.len());
                        let mut req_paths: Vec<String> = Vec::with_capacity(more.len());
                        batch.push((resolved_dir.clone(), primary));
                        if more.len() >= 8 {
                            // Bounded scan concurrency for large expanded-folder batches (`I09`),
                            // preserving exact `more` input order.
                            let worker_count = std::thread::available_parallelism()
                                .map(|n| n.get())
                                .unwrap_or(4)
                                .clamp(2, 4)
                                .min(more.len());
                            type TreeScanSlot =
                                Option<(String, std::path::PathBuf, Vec<crate::types::IdeFsEntry>)>;
                            let next = std::sync::atomic::AtomicUsize::new(0);
                            let slots: Vec<std::sync::Mutex<TreeScanSlot>> = (0..more.len())
                                .map(|_| std::sync::Mutex::new(None))
                                .collect();
                            std::thread::scope(|scope| {
                                for _ in 0..worker_count {
                                    let more_ref = &more;
                                    let slots_ref = &slots;
                                    let next_ref = &next;
                                    let root_ref = &root_buf;
                                    let add_ref = &add_roots_buf;
                                    scope.spawn(move || loop {
                                        let idx = next_ref
                                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        if idx >= more_ref.len() {
                                            break;
                                        }
                                        let raw = &more_ref[idx];
                                        if let Ok((dir, _)) = resolve_local_existing_in_roots(
                                            root_ref, add_ref, is_root, raw,
                                        ) {
                                            if let Ok(entries) = list_local_dir_canonical_sync(
                                                &dir,
                                                show_hidden,
                                                restricted,
                                            ) {
                                                *slots_ref[idx]
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner()) =
                                                    Some((raw.clone(), dir, entries));
                                            }
                                        }
                                    });
                                }
                            });
                            for slot in slots {
                                if let Some((raw, dir, entries)) =
                                    slot.into_inner().unwrap_or_else(|e| e.into_inner())
                                {
                                    req_paths.push(raw);
                                    batch.push((dir, entries));
                                }
                            }
                        } else {
                            for raw in more {
                                if let Ok((dir, _)) = resolve_local_existing_in_roots(
                                    &root_buf,
                                    &add_roots_buf,
                                    is_root,
                                    &raw,
                                ) {
                                    if let Ok(entries) =
                                        list_local_dir_canonical_sync(&dir, show_hidden, restricted)
                                    {
                                        req_paths.push(raw);
                                        batch.push((dir, entries));
                                    }
                                }
                            }
                        }
                        let fallbacks =
                            super::tree_ignored::mark_git_ignored_batch_sync(&mut batch);
                        Ok::<_, Error>((resolved_dir, matched_root, req_paths, batch, fallbacks))
                    })
                    .await
                    .map_err(|e| Error::Internal(format!("list_tree_with_more join: {e}")))??;

                if path_is_empty {
                    if let Some(pool) = &self.lsp_pool {
                        pool.evict_detached_other_roots_for_user(
                            actor_id,
                            &matched_root,
                            root,
                            additional_roots,
                        );
                    }
                }
                if !fallbacks.is_empty() {
                    super::tree_ignored::finish_git_ignored_fallback_batch(&mut batch, fallbacks)
                        .await;
                }

                let mut batch_iter = batch.into_iter();
                let entries = batch_iter.next().map(|(_, e)| e).unwrap_or_default();
                let listings: Vec<IdeFsTreeListing> = req_paths
                    .into_iter()
                    .zip(batch_iter)
                    .map(|(req_path, (_, dir_entries))| IdeFsTreeListing {
                        path: req_path,
                        entries: dir_entries,
                    })
                    .collect();

                let parent = if resolved_dir == matched_root {
                    None
                } else {
                    resolved_dir
                        .parent()
                        .filter(|p| p.starts_with(&matched_root))
                        .map(|p| p.to_string_lossy().into_owned())
                };
                Ok(IdeFsTreeResp {
                    root: matched_root.to_string_lossy().into_owned(),
                    path: resolved_dir.to_string_lossy().into_owned(),
                    parent,
                    target_os: platform.os,
                    target_arch: platform.arch,
                    entries,
                    listings,
                })
            }
            ResolvedTarget::Ssh { .. } => {
                use futures_util::StreamExt;
                let mut resp = self.list_tree(target, path, show_hidden).await?;
                resp.listings = futures_util::stream::iter(more)
                    .map(|p| async move {
                        self.list_tree(target, Some(&p), show_hidden)
                            .await
                            .ok()
                            .map(|l| IdeFsTreeListing {
                                path: p,
                                entries: l.entries,
                            })
                    })
                    .buffered(8)
                    .filter_map(std::future::ready)
                    .collect()
                    .await;
                Ok(resp)
            }
        }
    }

    /// Read a UTF-8 file from `target` (including attached folders, allowlisted
    /// read-only external SDK/module paths, and Java `jar:file://`/`jdt://` archives).
    pub async fn read_file(&self, target: &ResolvedTarget, path: &str) -> Result<IdeFileReadResp> {
        match target {
            ResolvedTarget::Local {
                root,
                additional_roots,
                readonly_roots,
                is_root_user,
                ..
            } => {
                if is_virtual_archive_uri(path) {
                    return read_virtual_java_archive(
                        root,
                        additional_roots,
                        readonly_roots.as_slice(),
                        *is_root_user,
                        path,
                    )
                    .await;
                }
                let root_buf = root.clone();
                let add_roots_buf = additional_roots.clone();
                let ro_roots = readonly_roots.clone();
                let is_root = *is_root_user;
                let path_owned = path.to_string();
                tokio::task::spawn_blocking(move || {
                    let (canonical, force_readonly) = resolve_local_readable_lazy(
                        &root_buf,
                        &add_roots_buf,
                        &ro_roots,
                        is_root,
                        &path_owned,
                    )?;
                    read_local_file_sync(&canonical, MAX_FILE_READ_BYTES, force_readonly)
                })
                .await
                .map_err(|e| Error::Internal(format!("read_file join: {e}")))?
            }
            ResolvedTarget::Ssh {
                spec,
                root,
                additional_roots,
                actor_id,
            } => {
                let (remote_path, matched_root) =
                    resolve_remote_in_roots_or_sdk(root, additional_roots, path)?;
                let force_ro = matched_root.is_none();
                let sftp = self.acquire_sftp(actor_id, spec)?;
                let tmp = tempfile::NamedTempFile::new()
                    .map_err(|e| Error::Internal(format!("temp file: {e}")))?;
                let tmp_path = tmp.path().to_string_lossy().into_owned();
                let truncated = sftp
                    .download_prefix(&remote_path, &tmp_path, MAX_FILE_READ_BYTES)
                    .await?;
                let bytes = tokio::fs::read(tmp.path())
                    .await
                    .map_err(|e| Error::Internal(format!("read downloaded temp: {e}")))?;
                let size = if truncated {
                    sftp.file_size(&remote_path)
                        .await
                        .unwrap_or(bytes.len() as u64)
                } else {
                    bytes.len() as u64
                };
                build_file_read_resp_owned(remote_path, bytes, size, force_ro, truncated)
            }
        }
    }

    /// Atomically write a UTF-8 file to `target` with optional `expected_sha256`
    /// optimistic concurrency check (`409 Conflict` on mismatch) and Local History capture.
    pub async fn write_file(
        &self,
        target: &ResolvedTarget,
        path: &str,
        content: &str,
        expected_sha256: Option<&str>,
        create_dirs: bool,
    ) -> Result<IdeFileWriteResp> {
        self.write_file_with_history(
            target,
            path,
            content,
            expected_sha256,
            create_dirs,
            HistoryWriteOpts::default(),
        )
        .await
    }

    /// Read the clean `HEAD` Git base blob for `path` (`GET /ide/fs/git-base`),
    /// following staged index renames (`R`) and rejecting broad non-project roots.
    pub async fn read_git_base(
        &self,
        target: &ResolvedTarget,
        path: &str,
    ) -> Result<IdeGitBaseResp> {
        super::git_base::read_git_base_for_target(self, target, path).await
    }

    /// Atomically write a UTF-8 file honoring explicit [`HistoryWriteOpts`] preferences.
    pub async fn write_file_with_history(
        &self,
        target: &ResolvedTarget,
        path: &str,
        content: &str,
        expected_sha256: Option<&str>,
        create_dirs: bool,
        history_opts: HistoryWriteOpts,
    ) -> Result<IdeFileWriteResp> {
        self.write_file_with_options(
            target,
            path,
            content,
            expected_sha256,
            create_dirs,
            false,
            history_opts,
        )
        .await
    }

    /// Atomically write a UTF-8 file, refusing to overwrite an existing `> 4 MiB`
    /// file unless `allow_overwrite_large` is explicitly `true`.
    #[allow(clippy::too_many_arguments)]
    pub async fn write_file_with_options(
        &self,
        target: &ResolvedTarget,
        path: &str,
        content: &str,
        expected_sha256: Option<&str>,
        create_dirs: bool,
        allow_overwrite_large: bool,
        history_opts: HistoryWriteOpts,
    ) -> Result<IdeFileWriteResp> {
        if is_virtual_archive_uri(path) {
            return Err(Error::Forbidden(
                "archive and external SDK files are read-only".into(),
            ));
        }
        let new_bytes = content.as_bytes();
        let new_sha = sha256_hex(new_bytes);
        match target {
            ResolvedTarget::Local {
                root,
                additional_roots,
                is_root_user,
                ..
            } => {
                let (dest, matched_root) = resolve_local_prospective_in_roots(
                    root,
                    additional_roots,
                    *is_root_user,
                    path,
                    create_dirs,
                )
                .await?;
                if !allow_overwrite_large {
                    if let Ok(meta) = tokio::fs::metadata(&dest).await {
                        if meta.is_file() && meta.len() > MAX_FILE_READ_BYTES {
                            return Err(Error::Conflict(
                                "refusing to overwrite >4 MiB file from a truncated buffer".into(),
                            ));
                        }
                    }
                }
                if let Some(exp) = expected_sha256.filter(|s| !s.is_empty()) {
                    verify_local_expected_sha(&dest, exp).await?;
                }
                if history_opts.enabled {
                    if let Some(hist) = &self.history {
                        let hist_clone = hist.clone();
                        let mr = matched_root.clone();
                        let dest_clone = dest.clone();
                        let ret = history_opts.retention_days;
                        let _ = tokio::task::spawn_blocking(move || {
                            if dest_clone.is_file() {
                                let _ = hist_clone.record_existing_file_with_retention_sync(
                                    &mr,
                                    &dest_clone,
                                    "external",
                                    "Before edit",
                                    true,
                                    ret,
                                );
                            }
                        })
                        .await;
                    }
                }
                write_local_atomic(&dest, new_bytes, self.lsp_pool.as_deref()).await?;
                if matches!(
                    dest.file_name().and_then(|n| n.to_str()),
                    Some("go.mod" | "go.work")
                ) {
                    self.invalidate_local_resolve_cache();
                }
                if history_opts.enabled {
                    if let Some(hist) = &self.history {
                        let hist_clone = hist.clone();
                        let mr = matched_root.clone();
                        let dest_clone = dest.clone();
                        let saved_bytes = new_bytes.to_vec();
                        let ret = history_opts.retention_days;
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = hist_clone.record_bytes_with_retention_sync(
                                &mr,
                                &dest_clone,
                                &saved_bytes,
                                "saved",
                                "Saved",
                                true,
                                ret,
                            );
                        })
                        .await;
                    }
                }
                Ok(IdeFileWriteResp {
                    path: dest.to_string_lossy().into_owned(),
                    size: new_bytes.len() as u64,
                    sha256: new_sha,
                })
            }
            ResolvedTarget::Ssh {
                spec,
                root,
                additional_roots,
                actor_id,
            } => {
                let (remote_path, matched_root) =
                    resolve_remote_in_roots(root, additional_roots, path)?;
                let sftp = self.acquire_sftp(actor_id, spec)?;
                if !allow_overwrite_large {
                    if let Ok(existing_sz) = sftp.file_size(&remote_path).await {
                        if existing_sz > MAX_FILE_READ_BYTES {
                            return Err(Error::Conflict(
                                "refusing to overwrite >4 MiB file from a truncated buffer".into(),
                            ));
                        }
                    }
                }
                if let Some(exp) = expected_sha256.filter(|s| !s.is_empty()) {
                    verify_remote_expected_sha(&sftp, &remote_path, exp).await?;
                }
                if create_dirs {
                    if let Some(parent) = remote_parent(&remote_path) {
                        // Confine the nearest existing ancestor BEFORE creating
                        // missing directories so `mkdir -p` cannot traverse a
                        // remote symlink outside `matched_root`.
                        self.confine_remote_nearest_ancestor(target, &matched_root, &remote_path)
                            .await?;
                        let mkdir_args = super::remote_realpath::remote_mkdir_args(parent);
                        let _ = self
                            .exec_command(
                                target,
                                "mkdir",
                                &mkdir_args,
                                None,
                                &BTreeMap::new(),
                                Duration::from_secs(10),
                            )
                            .await;
                    }
                }
                // The lexical check above can't see remote symlinks.
                self.confine_remote_write(target, &matched_root, &remote_path)
                    .await?;
                let tmp = tempfile::NamedTempFile::new()
                    .map_err(|e| Error::Internal(format!("temp upload file: {e}")))?;
                tokio::fs::write(tmp.path(), new_bytes)
                    .await
                    .map_err(|e| Error::Internal(format!("write temp upload file: {e}")))?;
                let tmp_str = tmp.path().to_string_lossy().into_owned();
                sftp.upload(&tmp_str, &remote_path).await?;
                Ok(IdeFileWriteResp {
                    path: remote_path,
                    size: new_bytes.len() as u64,
                    sha256: new_sha,
                })
            }
        }
    }

    /// Perform filesystem tree mutations (`mkdir`, `create_file`, `rename`,
    /// `delete`, `duplicate`) across both local and SSH targets.
    pub async fn mutate_fs(
        &self,
        target: &ResolvedTarget,
        op: IdeFsMutateOp,
        path: &str,
        dest_path: Option<&str>,
    ) -> Result<IdeFsMutateResp> {
        self.mutate_fs_with_history(target, op, path, dest_path, HistoryWriteOpts::default())
            .await
    }

    /// Perform filesystem tree mutations honoring explicit [`HistoryWriteOpts`].
    pub async fn mutate_fs_with_history(
        &self,
        target: &ResolvedTarget,
        op: IdeFsMutateOp,
        path: &str,
        dest_path: Option<&str>,
        history_opts: HistoryWriteOpts,
    ) -> Result<IdeFsMutateResp> {
        match target {
            ResolvedTarget::Local {
                root,
                additional_roots,
                is_root_user,
                ..
            } => {
                let resp = mutate_local_fs_in_roots(
                    root,
                    additional_roots,
                    *is_root_user,
                    op,
                    path,
                    dest_path,
                    self.history.as_ref(),
                    history_opts,
                    self.lsp_pool.as_deref(),
                )
                .await?;
                invalidate_dir_listing_cache(std::path::Path::new(&resp.path));
                invalidate_dir_listing_cache(root);
                Ok(resp)
            }
            ResolvedTarget::Ssh {
                spec,
                root,
                additional_roots,
                actor_id,
            } => {
                let sftp = self.acquire_sftp(actor_id, spec)?;
                mutate_remote_fs(
                    self,
                    target,
                    &sftp,
                    root,
                    additional_roots,
                    op,
                    path,
                    dest_path,
                )
                .await
            }
        }
    }
}
