//! Go to Definition (`POST /ide/lsp/definition`) & Go to Implementation (`POST /ide/lsp/implementation`)
//! across all 8 first-class IDE languages (Go, Rust, TypeScript/JavaScript, Python, Java,
//! Shell, JSON/JSONC/JSONL, CSV/TSV) — including Multi-Folder Projects & External Read-Only SDKs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use otto_core::domain::User;
use otto_core::{Error, Result};

use crate::target::ResolvedTarget;
use crate::types::{IdeReferenceLocation, IdeReferencesReq, IdeReferencesResp, IdeTargetSpec};
use crate::IdeCtx;

use super::navigation_ext::{
    resolve_external_java_definition, search_external_rust_crates_with_opts,
};
use super::navigation_go_recv::{
    classify_go_same_pkg_receiver, extract_go_selector_chain, is_chained_selector_on_line,
    passes_go_recv_filter, read_sibling_go_sources, GoRecvFilter,
};
use super::navigation_imports::{
    collect_shell_sourced_files, format_result_path, push_unique_loc,
    resolve_local_language_imports, resolve_origin_abs,
};
use super::navigation_matchers::{
    extract_go_interface_methods, find_definitions_with_matcher,
    find_go_package_level_definitions_with_matcher, find_implementations_with_matcher,
    CompiledGoPkgDefMatcher, CompiledImplMatcher,
};
pub(crate) use super::navigation_matchers::{
    extract_symbol_and_qualifier, find_definitions_in_content, CompiledDefMatcher,
};
use super::navigation_refs::{
    find_json_key_definitions, navigate_csv_column, try_path_or_ref_navigation,
};
use super::{
    build_formatter_env, collect_candidate_files, read_candidates_raw_parallel, resolve_language,
};

/// Verify that `canon` resides inside one of the authorized `project_roots` or
/// `readonly_roots` on the target, never touches denied credential paths, and
/// passes `enforce_non_root_path` for non-root callers.
pub(super) fn is_confined_nav_path(
    canon: &Path,
    project_roots: &[PathBuf],
    readonly_roots: &[PathBuf],
    is_root_user: bool,
) -> bool {
    let within_allowed = project_roots
        .iter()
        .chain(readonly_roots.iter())
        .any(|r| canon.starts_with(r));
    if !within_allowed {
        return false;
    }
    if otto_core::secret_paths::is_denied_file(canon)
        || otto_core::secret_paths::is_denied_dir(canon)
    {
        return false;
    }
    if !is_root_user && crate::target::enforce_non_root_path(canon).is_err() {
        return false;
    }
    true
}

/// Canonicalize and read a local file ONLY if it passes [`is_confined_nav_path`].
#[allow(clippy::disallowed_methods)]
pub(super) fn read_confined_nav_file(
    candidate: &Path,
    project_roots: &[PathBuf],
    readonly_roots: &[PathBuf],
    is_root_user: bool,
) -> Option<(PathBuf, String)> {
    let canon = candidate.canonicalize().ok()?;
    if !canon.is_file()
        || !is_confined_nav_path(&canon, project_roots, readonly_roots, is_root_user)
    {
        return None;
    }
    let text = std::fs::read_to_string(&canon).ok()?;
    Some((canon, text))
}

/// `POST /ide/lsp/definition` — Resolve local, multi-folder, and external read-only SDK definitions.
pub async fn goto_definition(
    ctx: &dyn IdeCtx,
    user: &User,
    req: IdeReferencesReq,
) -> Result<IdeReferencesResp> {
    goto_definition_upto(ctx, user, req, 32, None, false).await
}

/// [`goto_definition`] that stops reading workspace candidates once it holds
/// `max_locations` (hover shows only the first one). When `pre_resolved` is
/// provided (e.g. from `hover`), skips redundant `targets.resolve` and path checks.
pub(super) async fn goto_definition_upto(
    ctx: &dyn IdeCtx,
    user: &User,
    mut req: IdeReferencesReq,
    max_locations: usize,
    pre_resolved: Option<ResolvedTarget>,
    hover_fallback: bool,
) -> Result<IdeReferencesResp> {
    req.target.absorb_project_folders(&req.project_folders);
    let resolved = match pre_resolved {
        Some(resolved) => resolved,
        None => {
            let resolved = ctx.ide().targets.resolve(ctx, user, &req.target).await?;
            if !req.path.trim().is_empty() {
                let _ = ctx
                    .ide()
                    .targets
                    .resolve_readable_or_prospective_path(&resolved, &req.path)
                    .await?;
            }
            resolved
        }
    };
    let col = req.effective_column().max(1);
    let content = match req.content.clone() {
        Some(c) => c,
        None => {
            ctx.ide()
                .targets
                .read_file(&resolved, &req.path)
                .await?
                .content
        }
    };
    let lang = resolve_language(ctx, &req.path, None);

    // 1. Path / `$ref` / `source` / `import '...` literal navigation under cursor.
    if let Some(resp) =
        try_path_or_ref_navigation(ctx, &resolved, &req.path, &lang, &content, req.line, col).await
    {
        return Ok(resp);
    }

    // 2. CSV / TSV header column jump.
    if matches!(lang.as_str(), "csv" | "tsv") {
        if let Some(resp) = navigate_csv_column(&req.path, &lang, &content, req.line, col) {
            return Ok(resp);
        }
    }

    // 2b. Spring Boot bidirectional navigation between `@Value` / `@ConfigurationProperties`
    // and `application*.{properties,yml,yaml}` configuration keys.
    if let ResolvedTarget::Local { is_root_user, .. } = &resolved {
        if crate::spring_boot::props::is_spring_config_path(&req.path)
            || matches!(lang.as_str(), "java" | "kotlin")
        {
            let project_roots = resolved.local_project_roots();
            let is_root = *is_root_user;
            let path_c = req.path.clone();
            let content_c = content.clone();
            let line_no = req.line;
            if let Ok(Some((symbol, locations))) = tokio::task::spawn_blocking(move || {
                crate::spring_boot::props::navigate_spring_config(
                    &path_c,
                    &content_c,
                    line_no,
                    &project_roots,
                    is_root,
                )
            })
            .await
            {
                return Ok(IdeReferencesResp { symbol, locations });
            }
        }
    }

    let (symbol, qualifier) =
        extract_symbol_and_qualifier(req.symbol.as_deref(), &lang, &content, req.line, col)
            .ok_or_else(|| {
                Error::Invalid(format!(
                    "no navigable symbol at {}:{} in '{}'",
                    req.line, col, req.path
                ))
            })?;

    // JSON key self-definition within current document.
    if matches!(lang.as_str(), "json" | "jsonc" | "jsonl") {
        let locations = find_json_key_definitions(&req.path, &content, &[symbol.as_str()]);
        return Ok(IdeReferencesResp { symbol, locations });
    }

    let mut locations = Vec::new();
    let keep_abs = req.path.starts_with('/') || req.path.starts_with("file://");
    let mut cached_env_map: Option<BTreeMap<String, String>> = None;

    // 3. Language-aware cross-module resolution over workspace `project_roots` FIRST
    //    (passing empty `readonly_roots` so local workspace definitions never pay for
    //    walking external SDK / crate / GOROOT caches unless workspace resolution misses).
    let mut deferred_readonly_imports = false;
    if let ResolvedTarget::Local {
        root,
        readonly_roots,
        is_root_user,
        ..
    } = &resolved
    {
        let project_roots = resolved.local_project_roots();
        let origin_abs = resolve_origin_abs(&req.path, &project_roots, root);
        let is_root = *is_root_user;

        // Only build formatter env when the language import resolver actually consults it (Go).
        let env_map = if lang == "go" {
            let m = build_formatter_env(ctx, user, &resolved, &req.target).await;
            cached_env_map = Some(m.clone());
            m
        } else {
            BTreeMap::new()
        };

        // Search workspace roots first and defer `readonly_roots` to step 6 if still empty
        // (except Rust `std::`/`core::`/`alloc::`, which always live in readonly stdlib roots).
        let force_ro_now = lang == "rust"
            && qualifier
                .as_deref()
                .is_some_and(|q| matches!(q, "std" | "core" | "alloc"));
        if force_ro_now || lang != "rust" {
            let lang_c = lang.clone();
            let content_c = content.clone();
            let sym_c = symbol.clone();
            let qual_c = qualifier.clone();
            let root_c = root.clone();
            let ro_opt = if force_ro_now {
                Some(readonly_roots.clone())
            } else {
                deferred_readonly_imports = true;
                None
            };
            if let Ok(found) = tokio::task::spawn_blocking(move || {
                let ro_slice = ro_opt.as_ref().map(|r| r.as_slice()).unwrap_or(&[]);
                resolve_local_language_imports(
                    &lang_c,
                    &content_c,
                    &sym_c,
                    qual_c.as_deref(),
                    &origin_abs,
                    &root_c,
                    keep_abs,
                    &project_roots,
                    ro_slice,
                    &env_map,
                    is_root,
                )
            })
            .await
            {
                locations.extend(found);
            }
        } else {
            deferred_readonly_imports = true;
        }
    }

    let go_recv_filter = if lang == "go" {
        if let Some(q) = qualifier.as_deref() {
            let chained = is_chained_selector_on_line(&content, req.line, col, q);
            let chain = extract_go_selector_chain(&content, req.line, col, q);
            let sibling_go_sources = if chained && chain.len() >= 2 {
                if let ResolvedTarget::Local {
                    root,
                    readonly_roots,
                    is_root_user,
                    ..
                } = &resolved
                {
                    let project_roots = resolved.local_project_roots();
                    let origin_abs = resolve_origin_abs(&req.path, &project_roots, root);
                    let ro_c = readonly_roots.clone();
                    let is_root = *is_root_user;
                    tokio::task::spawn_blocking(move || {
                        let ro_slice = ro_c.as_slice();
                        origin_abs
                            .parent()
                            .and_then(|p| p.canonicalize().ok())
                            .filter(|d| is_confined_nav_path(d, &project_roots, ro_slice, is_root))
                            .map(|pkg_dir| {
                                read_sibling_go_sources(
                                    &pkg_dir,
                                    &origin_abs,
                                    &project_roots,
                                    ro_slice,
                                    is_root,
                                )
                            })
                            .unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            Some(classify_go_same_pkg_receiver(
                &content,
                &sibling_go_sources,
                req.line,
                q,
                chained,
                &chain,
            ))
        } else {
            None
        }
    } else {
        None
    };

    // 4. Same-file definitions (skip if `qualifier` explicitly targeted another package/module and already matched).
    if locations.is_empty() || qualifier.is_none() {
        let same_file = find_definitions_in_content(&req.path, &lang, &content, &symbol);
        for loc in same_file {
            if passes_go_recv_filter(&loc, go_recv_filter.as_ref()) {
                push_unique_loc(&mut locations, loc);
            }
        }
    }

    // 5. Same-package (Go) & workspace multi-root definitions.
    if let ResolvedTarget::Local {
        root,
        readonly_roots,
        is_root_user,
        ..
    } = &resolved
    {
        let project_roots = resolved.local_project_roots();
        let origin_abs = resolve_origin_abs(&req.path, &project_roots, root);
        let is_root = *is_root_user;
        if lang == "go"
            && (locations.is_empty() || qualifier.is_none())
            && !matches!(go_recv_filter, Some(GoRecvFilter::External))
        {
            if let Some(pkg_dir) = origin_abs
                .parent()
                .and_then(|p| p.canonicalize().ok())
                .filter(|d| {
                    is_confined_nav_path(d, &project_roots, readonly_roots.as_slice(), is_root)
                })
            {
                let sym_c = symbol.clone();
                let root_c = root.clone();
                let pr_c = project_roots.clone();
                let ro_c = readonly_roots.clone();
                let origin_c = origin_abs.clone();
                let allow_methods = qualifier.is_some();
                if let Ok(found) = tokio::task::spawn_blocking(move || {
                    let ro_slice = ro_c.as_slice();
                    super::go_mod_resolve::search_same_dir_go_siblings(
                        &pkg_dir,
                        &origin_c,
                        &sym_c,
                        allow_methods,
                    )
                    .into_iter()
                    .filter(|loc| {
                        is_confined_nav_path(Path::new(&loc.path), &pr_c, ro_slice, is_root)
                    })
                    .map(|mut loc| {
                        loc.path = format_result_path(Path::new(&loc.path), &root_c, keep_abs);
                        loc
                    })
                    .collect::<Vec<_>>()
                })
                .await
                {
                    for loc in found {
                        if passes_go_recv_filter(&loc, go_recv_filter.as_ref()) {
                            push_unique_loc(&mut locations, loc);
                        }
                    }
                }
            }
        }
    }

    if locations.is_empty()
        && !matches!(
            go_recv_filter,
            Some(GoRecvFilter::External | GoRecvFilter::Exact(_))
        )
    {
        let candidates: Vec<String> =
            collect_candidate_files(ctx, &resolved, &req.target, &symbol, &req.path)
                .await?
                .into_iter()
                .filter(|p| p != &req.path)
                .collect();
        let mut matchers: BTreeMap<String, CompiledDefMatcher> = BTreeMap::new();
        let go_pkg_matcher = CompiledGoPkgDefMatcher::new(&symbol, qualifier.is_some());
        for chunk in candidates.chunks(32) {
            let raw_files = read_candidates_raw_parallel(ctx, &resolved, chunk).await;
            for file in raw_files {
                let file_lang = resolve_language(ctx, &file.req_path, None);
                if file_lang == "go" {
                    // Never match function-local `:=` short variable declarations across
                    // unrelated Go packages; only package-level declarations qualify.
                    if let Some(ref go_m) = go_pkg_matcher {
                        for loc in find_go_package_level_definitions_with_matcher(
                            &file.req_path,
                            &file.content,
                            &symbol,
                            go_m,
                        ) {
                            push_unique_loc(&mut locations, loc);
                        }
                    }
                } else {
                    if !matchers.contains_key(&file_lang) {
                        if let Some(m) = CompiledDefMatcher::new(&file_lang, &symbol) {
                            matchers.insert(file_lang.clone(), m);
                        }
                    }
                    if let Some(matcher) = matchers.get(&file_lang) {
                        for loc in find_definitions_with_matcher(
                            &file.req_path,
                            &file.content,
                            &symbol,
                            matcher,
                        ) {
                            push_unique_loc(&mut locations, loc);
                        }
                    }
                }
                if locations.len() >= max_locations {
                    break;
                }
            }
            if locations.len() >= max_locations {
                break;
            }
        }
    }

    // 6. External `readonly_roots` imports + stdlib/JAR/crate fallback (only after
    //    same-file and workspace root searches found nothing).
    if locations.is_empty() {
        search_external_readonly_definitions(
            ctx,
            user,
            &resolved,
            &req.target,
            &req.path,
            &lang,
            &content,
            &symbol,
            qualifier.as_deref(),
            keep_abs,
            deferred_readonly_imports,
            hover_fallback,
            max_locations,
            cached_env_map.take(),
            &mut locations,
        )
        .await;
    }

    Ok(IdeReferencesResp { symbol, locations })
}

#[allow(clippy::too_many_arguments)]
async fn search_external_readonly_definitions(
    ctx: &dyn IdeCtx,
    user: &User,
    resolved: &ResolvedTarget,
    target: &IdeTargetSpec,
    req_path: &str,
    lang: &str,
    content: &str,
    symbol: &str,
    qualifier: Option<&str>,
    keep_abs: bool,
    deferred_readonly_imports: bool,
    hover_fallback: bool,
    max_locations: usize,
    cached_env_map: Option<BTreeMap<String, String>>,
    locations: &mut Vec<IdeReferenceLocation>,
) {
    let ResolvedTarget::Local {
        root,
        readonly_roots,
        is_root_user,
        ..
    } = resolved
    else {
        return;
    };
    let env_map = match cached_env_map {
        Some(m) => m,
        None => build_formatter_env(ctx, user, resolved, target).await,
    };
    let project_roots = resolved.local_project_roots();
    let origin_abs = resolve_origin_abs(req_path, &project_roots, root);
    let is_root = *is_root_user;
    let lang_c = lang.to_string();
    let content_c = content.to_string();
    let sym_c = symbol.to_string();
    let qual_c = qualifier.map(str::to_string);
    let root_c = root.clone();
    let ro_c = readonly_roots.clone();
    let allow_unqualified_rust_std = !hover_fallback;
    let rust_max_results = max_locations.clamp(1, 16);
    if let Ok(found) = tokio::task::spawn_blocking(move || {
        let ro_slice = ro_c.as_slice();
        if deferred_readonly_imports {
            let ro_imports = resolve_local_language_imports(
                &lang_c,
                &content_c,
                &sym_c,
                qual_c.as_deref(),
                &origin_abs,
                &root_c,
                keep_abs,
                &project_roots,
                ro_slice,
                &env_map,
                is_root,
            );
            if !ro_imports.is_empty() {
                return ro_imports;
            }
        }
        match lang_c.as_str() {
            "rust" => search_external_rust_crates_with_opts(
                qual_c.as_deref(),
                &sym_c,
                ro_slice,
                is_root,
                allow_unqualified_rust_std,
                rust_max_results,
            ),
            "java" | "kotlin" => resolve_external_java_definition(
                &content_c,
                &sym_c,
                qual_c.as_deref(),
                &project_roots,
                ro_slice,
                &env_map,
                is_root,
            ),
            "shell" => {
                let mut out = Vec::new();
                for sourced in
                    collect_shell_sourced_files(&content_c, &origin_abs, &project_roots, is_root)
                {
                    if let Some((canon_src, text)) =
                        read_confined_nav_file(&sourced, &project_roots, ro_slice, is_root)
                    {
                        let p = format_result_path(&canon_src, &root_c, keep_abs);
                        out.extend(find_definitions_in_content(&p, "shell", &text, &sym_c));
                    }
                }
                out
            }
            _ => Vec::new(),
        }
    })
    .await
    {
        for loc in found {
            push_unique_loc(locations, loc);
        }
    }
}

/// `POST /ide/lsp/implementation` — Concrete implementations of interfaces, traits, & base classes.
pub async fn goto_implementation(
    ctx: &dyn IdeCtx,
    user: &User,
    mut req: IdeReferencesReq,
) -> Result<IdeReferencesResp> {
    req.target.absorb_project_folders(&req.project_folders);
    let resolved = ctx.ide().targets.resolve(ctx, user, &req.target).await?;
    if !req.path.trim().is_empty() {
        let _ = ctx
            .ide()
            .targets
            .resolve_readable_or_prospective_path(&resolved, &req.path)
            .await?;
    }
    let col = req.effective_column().max(1);
    let content = match req.content.clone() {
        Some(c) => c,
        None => {
            ctx.ide()
                .targets
                .read_file(&resolved, &req.path)
                .await?
                .content
        }
    };
    let lang = resolve_language(ctx, &req.path, None);
    let Some((symbol, _)) =
        extract_symbol_and_qualifier(req.symbol.as_deref(), &lang, &content, req.line, col)
    else {
        return goto_definition(ctx, user, req).await;
    };

    let go_iface_methods = if lang == "go" {
        extract_go_interface_methods(&content, &symbol)
    } else {
        Vec::new()
    };

    let search_term = go_iface_methods
        .first()
        .map(String::as_str)
        .unwrap_or(&symbol);
    let candidates =
        collect_candidate_files(ctx, &resolved, &req.target, search_term, &req.path).await?;
    let mut locations = Vec::new();
    let mut impl_matchers: BTreeMap<String, CompiledImplMatcher> = BTreeMap::new();

    for chunk in candidates.chunks(32) {
        let to_read: Vec<String> = chunk.iter().filter(|p| *p != &req.path).cloned().collect();
        let raw_by_path: std::collections::HashMap<String, String> =
            read_candidates_raw_parallel(ctx, &resolved, &to_read)
                .await
                .into_iter()
                .map(|r| (r.req_path, r.content))
                .collect();
        for path in chunk {
            let file_content = if path == &req.path {
                content.as_str()
            } else if let Some(c) = raw_by_path.get(path) {
                c.as_str()
            } else {
                continue;
            };
            let file_lang = resolve_language(ctx, path, None);
            if !impl_matchers.contains_key(&file_lang) {
                if let Some(m) = CompiledImplMatcher::new(&file_lang, &symbol, &go_iface_methods) {
                    impl_matchers.insert(file_lang.clone(), m);
                }
            }
            if let Some(matcher) = impl_matchers.get(&file_lang) {
                for loc in find_implementations_with_matcher(path, file_content, &symbol, matcher) {
                    if !(loc.path == req.path && loc.line == req.line) {
                        push_unique_loc(&mut locations, loc);
                    }
                }
            }
            if locations.len() >= 100 {
                break;
            }
        }
        if locations.len() >= 100 {
            break;
        }
    }

    if locations.is_empty() {
        return goto_definition(ctx, user, req).await;
    }
    Ok(IdeReferencesResp { symbol, locations })
}
