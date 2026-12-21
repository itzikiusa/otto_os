//! Context inspection, budgeting, reference auditing, bundle comparison,
//! provider-skip diagnostics, ignored-file reporting, repeated-injection cost
//! estimation, and parent/child drift detection (Pass 5: OT-07.04..06, 09..10,
//! 13, 15..18, 21, 24..25).
//!
//! Every analysis runs directly on top of [`crate::materialize`]'s real
//! section assembly and provider rules so dry-run previews, token budgets,
//! side-by-side provider comparisons, and spawn-time materialization never
//! diverge. All records carry explicit `workspace_id` boundaries so projects
//! with overlapping filenames stay isolated across refreshes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{DateTime, Utc};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use otto_core::api::{LibrarySkill, WorkspaceContextConfig};
use serde::{Deserialize, Serialize};

use crate::library::Library;
use crate::materialize::{self, ContextSection, SkillIndex};

/// Default context window assumed when a caller does not specify one.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: usize = 128_000;

/// Default minimum token reservation kept free for the user's actual request
/// (OT-07.06).
pub const DEFAULT_MIN_USER_REQUEST_TOKENS: usize = 4_096;

/// Default headroom reserved for the model's response.
pub const DEFAULT_RESPONSE_HEADROOM_TOKENS: usize = 4_096;

/// Default file size cap above which workspace files are flagged as excluded
/// from context scans (256 KiB, matching `repomap::RepoMapOptions`).
pub const DEFAULT_IGNORED_SCAN_MAX_BYTES: usize = 256 * 1024;

/// Maximum persisted entries in the in-memory one-turn omission registry.
const MAX_OMISSION_ENTRIES: usize = 512;

/// Maximum persisted entries in the reference read ledger.
const MAX_REFERENCE_READ_ENTRIES: usize = 2_048;

// ---------------------------------------------------------------------------
// Deterministic token & hash helpers
// ---------------------------------------------------------------------------

/// Estimate token count for a markdown/code snippet using a fast, deterministic
/// heuristic (character- and word-aware, bounded safely for empty strings).
pub fn estimate_tokens(text: &str) -> usize {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let chars = trimmed.chars().count();
    let words = trimmed.split_whitespace().count();
    let char_est = chars.div_ceil(4);
    let word_est = (words.saturating_mul(4)).div_ceil(3);
    char_est.max(word_est)
}

/// Deterministic 64-bit hex fingerprint for content/bundle comparison.
pub fn content_fingerprint(text: &str) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn confine_relative_path(root: &Path, rel: &str) -> Option<PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return None;
    }
    let mut out = root.to_path_buf();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// OT-07.04: Side-by-side provider instruction order preview
// ---------------------------------------------------------------------------

/// One ordered instruction item in a provider's final materialized context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionOrderItem {
    pub index: usize,
    pub section_id: String,
    pub title: String,
    pub category: String,
    pub origin: String,
    pub scope: String,
    pub delivery_channel: String,
    pub optional: bool,
    pub included: bool,
    pub line_count: usize,
    pub byte_count: usize,
    pub estimated_tokens: usize,
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_reason: Option<String>,
}

/// Final ordered instruction layout for one provider in a specific workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInstructionOrder {
    pub workspace_id: String,
    pub cwd: String,
    pub provider: String,
    pub skipped: bool,
    pub delivery_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions_file: Option<String>,
    pub context_version: i64,
    pub items: Vec<InstructionOrderItem>,
    pub total_tokens: usize,
    pub total_lines: usize,
    pub bundle_hash: String,
}

/// A concrete difference between two providers' final instruction order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderDifference {
    pub section_id: String,
    pub left_index: Option<usize>,
    pub right_index: Option<usize>,
    pub detail: String,
}

/// Side-by-side comparison of final instruction order for two providers
/// (OT-07.04).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideBySideOrderPreview {
    pub workspace_id: String,
    pub left: ProviderInstructionOrder,
    pub right: ProviderInstructionOrder,
    pub differences: Vec<OrderDifference>,
}

fn provider_delivery_mode(provider: &str, block_bytes: usize) -> String {
    match provider {
        "claude" => "append_system_prompt_file + native_skills + settings_hooks".to_string(),
        "codex" if block_bytes > materialize::MAX_CODEX_INLINE_BYTES => {
            "codex_file_pointer + shadow_codex_home".to_string()
        }
        "codex" => "developer_instructions_inline + shadow_codex_home".to_string(),
        "agy" => "acp_system_prompt_append (OTTO_AGY_CONTEXT_DIR)".to_string(),
        "grok" => "rules_flag + indexed_skills".to_string(),
        "opencode" => "opencode_config_instructions + indexed_skills".to_string(),
        "pi" => "append_system_prompt + skill_flag".to_string(),
        "gemini" | "muse" => "optional_threads_background_only".to_string(),
        _ => "unsupported_skipped".to_string(),
    }
}

fn provider_delivery_channel(provider: &str, section_id: &str) -> String {
    if section_id == "native_skills" {
        return match provider {
            "claude" => "--add-dir/.claude/skills".to_string(),
            "agy" => "OTTO_AGY_CONTEXT_DIR/.agents/skills".to_string(),
            "pi" => "--skill/skills".to_string(),
            _ => "skills_dir".to_string(),
        };
    }
    if section_id == "claude_hooks" {
        return "--settings/settings.json".to_string();
    }
    match provider {
        "claude" => "--append-system-prompt-file/CONTEXT.md".to_string(),
        "codex" => "-c developer_instructions (CONTEXT.md)".to_string(),
        "agy" => "ACP systemPrompt.append (AGENTS.md)".to_string(),
        "grok" => "--rules/CONTEXT.md".to_string(),
        "opencode" => "OPENCODE_CONFIG/CONTEXT.md".to_string(),
        "pi" => "--append-system-prompt/CONTEXT.md".to_string(),
        _ => "skipped".to_string(),
    }
}

/// One section after applying optional request-budget reservation AND the
/// `MAX_CONTEXT_LINES` line cap (identical to `materialize::build_block`,
/// OT-07.04 + OT-07.05).
struct DeliveredSectionSlice<'a> {
    section: &'a ContextSection,
    included: bool,
    truncated: bool,
    line_count: usize,
    byte_count: usize,
    estimated_tokens: usize,
}

/// Apply optional [`RequestBudgetReservation`] and [`materialize::MAX_CONTEXT_LINES`]
/// to `sections`, returning BOTH per-section delivered metrics AND the exact
/// final rendered string produced by `materialize::enforce_line_budget`.
fn deliver_sections_under_line_cap<'a>(
    sections: &'a [ContextSection],
    request_budget: Option<RequestBudgetReservation>,
) -> (Vec<DeliveredSectionSlice<'a>>, String) {
    // 1. Apply request budget reservation (if configured), tracking per-section
    //    markdown after budget trimming/dropping.
    let budgeted_md: Vec<(Option<String>, bool)> = if let Some(reservation) = request_budget {
        let plan = apply_request_budget_reservation(sections, reservation);
        // Re-derive per-section markdown consistently using the same budget logic.
        let mut active: Vec<Option<String>> =
            sections.iter().map(|s| Some(s.markdown.clone())).collect();
        let original_tokens: Vec<usize> = sections
            .iter()
            .map(|s| estimate_tokens(&s.markdown))
            .collect();
        let mut current_tokens = original_tokens.clone();
        let mut total: usize = current_tokens.iter().sum();
        let max_context = reservation.max_context_tokens();
        let mut indices: Vec<usize> = (0..sections.len()).collect();
        indices.sort_by(|&a, &b| {
            sections[b]
                .optional
                .cmp(&sections[a].optional)
                .then_with(|| sections[b].priority.cmp(&sections[a].priority))
                .then_with(|| b.cmp(&a))
        });
        for idx in indices {
            if total <= max_context {
                break;
            }
            let excess = total - max_context;
            let sec_tokens = current_tokens[idx];
            if sec_tokens == 0 {
                continue;
            }
            if sec_tokens <= excess {
                total = total.saturating_sub(sec_tokens);
                current_tokens[idx] = 0;
                active[idx] = None;
            } else {
                let target_tokens = sec_tokens.saturating_sub(excess);
                if target_tokens < 12 {
                    total = total.saturating_sub(sec_tokens);
                    current_tokens[idx] = 0;
                    active[idx] = None;
                } else {
                    let truncated =
                        truncate_markdown_to_tokens(&sections[idx].markdown, target_tokens);
                    let new_tokens = estimate_tokens(&truncated);
                    total = total.saturating_sub(sec_tokens).saturating_add(new_tokens);
                    current_tokens[idx] = new_tokens;
                    active[idx] = Some(truncated);
                }
            }
        }
        let _ = plan;
        active
            .into_iter()
            .enumerate()
            .map(|(i, opt)| {
                let trimmed = match &opt {
                    None => true,
                    Some(md) => md != &sections[i].markdown,
                };
                (opt, trimmed)
            })
            .collect()
    } else {
        sections
            .iter()
            .map(|s| (Some(s.markdown.clone()), false))
            .collect()
    };

    let joined_before_cap = budgeted_md
        .iter()
        .filter_map(|(md, _)| md.as_deref())
        .collect::<Vec<_>>()
        .join("\n\n");
    let final_rendered = materialize::enforce_line_budget(joined_before_cap.clone());
    let total_raw_lines = joined_before_cap.lines().count();
    let cap_active = total_raw_lines > materialize::MAX_CONTEXT_LINES;
    let kept_line_limit = if cap_active {
        materialize::MAX_CONTEXT_LINES.saturating_sub(2)
    } else {
        usize::MAX
    };

    let mut slices = Vec::with_capacity(sections.len());
    let mut cursor = 0usize;
    let mut emitted_any = false;

    for (sec, (maybe_md, budget_trimmed)) in sections.iter().zip(budgeted_md) {
        let Some(md) = maybe_md else {
            slices.push(DeliveredSectionSlice {
                section: sec,
                included: false,
                truncated: true,
                line_count: 0,
                byte_count: 0,
                estimated_tokens: 0,
            });
            continue;
        };
        if emitted_any {
            // Blank separator line from `join("\n\n")` occupies 1 line in `.lines()`.
            cursor = cursor.saturating_add(1);
        }
        emitted_any = true;
        let sec_lines: Vec<&str> = md.lines().collect();
        let sec_line_count = sec_lines.len();
        if cursor >= kept_line_limit {
            slices.push(DeliveredSectionSlice {
                section: sec,
                included: false,
                truncated: true,
                line_count: 0,
                byte_count: 0,
                estimated_tokens: 0,
            });
            cursor = cursor.saturating_add(sec_line_count);
            continue;
        }
        let available = kept_line_limit.saturating_sub(cursor);
        let take_n = sec_line_count.min(available);
        let line_capped = take_n < sec_line_count;
        let delivered_md = if line_capped {
            sec_lines[..take_n].join("\n")
        } else {
            md
        };
        let bytes = delivered_md.len();
        let tokens = estimate_tokens(&delivered_md);
        slices.push(DeliveredSectionSlice {
            section: sec,
            included: take_n > 0,
            truncated: budget_trimmed || line_capped,
            line_count: take_n,
            byte_count: bytes,
            estimated_tokens: tokens,
        });
        cursor = cursor.saturating_add(sec_line_count);
    }

    (slices, final_rendered)
}

/// Build the ordered final instruction list for a single provider within a
/// workspace, using the EXACT delivered plan (post-request-budget and
/// post-`MAX_CONTEXT_LINES` truncation), marking omitted sections with
/// `included: false`, and hashing the final delivered instructions (OT-07.04).
#[allow(clippy::too_many_arguments)]
pub fn preview_provider_instruction_order(
    workspace_id: &str,
    library: &Library,
    cfg: &WorkspaceContextConfig,
    cwd: &str,
    provider: &str,
    ctx_root: &Path,
    memory_brief_md: Option<&str>,
    omit_optional_sections: Option<&[String]>,
    expected_latest_version: Option<i64>,
) -> ProviderInstructionOrder {
    preview_provider_instruction_order_with_budget(
        workspace_id,
        library,
        cfg,
        cwd,
        provider,
        ctx_root,
        memory_brief_md,
        omit_optional_sections,
        expected_latest_version,
        None,
    )
}

/// Like [`preview_provider_instruction_order`], accepting an optional
/// [`RequestBudgetReservation`] matching launch-time materialization.
#[allow(clippy::too_many_arguments)]
pub fn preview_provider_instruction_order_with_budget(
    workspace_id: &str,
    library: &Library,
    cfg: &WorkspaceContextConfig,
    cwd: &str,
    provider: &str,
    ctx_root: &Path,
    memory_brief_md: Option<&str>,
    omit_optional_sections: Option<&[String]>,
    expected_latest_version: Option<i64>,
    request_budget: Option<RequestBudgetReservation>,
) -> ProviderInstructionOrder {
    let skipped = !materialize::delivers_context(provider);
    if skipped {
        return ProviderInstructionOrder {
            workspace_id: workspace_id.to_string(),
            cwd: cwd.to_string(),
            provider: provider.to_string(),
            skipped: true,
            delivery_mode: provider_delivery_mode(provider, 0),
            instructions_file: None,
            context_version: cfg.context_version,
            items: Vec::new(),
            total_tokens: 0,
            total_lines: 0,
            bundle_hash: content_fingerprint(""),
        };
    }

    let skills = materialize::active_skills_for(library, cfg);
    let soul_name = materialize::active_soul_for(library, cfg);
    let bundle = materialize::bundle_dir(ctx_root, provider, cwd);
    let skills_dir = bundle.join(materialize::skills_subdir_for(provider));
    let index = if matches!(provider, "codex" | "grok" | "opencode") {
        SkillIndex::Indexed {
            skills_dir: &skills_dir,
        }
    } else {
        SkillIndex::None
    };

    let sections = materialize::assemble_context_sections(
        library,
        cfg,
        cwd,
        &soul_name,
        &skills,
        index,
        memory_brief_md,
        omit_optional_sections,
    );

    let (delivered_slices, final_rendered) =
        deliver_sections_under_line_cap(&sections, request_budget);

    let version_stale = expected_latest_version.is_some_and(|latest| cfg.context_version < latest);
    let version_stale_reason = expected_latest_version
        .filter(|&latest| cfg.context_version < latest)
        .map(|latest| {
            format!(
                "workspace context v{} is behind latest saved v{}",
                cfg.context_version, latest
            )
        });

    let mut items: Vec<InstructionOrderItem> = Vec::new();

    for slice in &delivered_slices {
        let sec = slice.section;
        let stale_reason = if !slice.included {
            Some(format!(
                "omitted by {}-line context budget or request reserve",
                materialize::MAX_CONTEXT_LINES
            ))
        } else {
            version_stale_reason.clone()
        };
        items.push(InstructionOrderItem {
            index: items.len() + 1,
            section_id: sec.id.clone(),
            title: sec.label.clone(),
            category: sec.category.clone(),
            origin: sec.origin.clone(),
            scope: sec.scope.clone(),
            delivery_channel: provider_delivery_channel(provider, &sec.id),
            optional: sec.optional,
            included: slice.included,
            line_count: slice.line_count,
            byte_count: slice.byte_count,
            estimated_tokens: slice.estimated_tokens,
            stale: version_stale,
            stale_reason,
        });
    }

    // Auto-loaded native skill directories (Claude / Agy / Pi) appear as an
    // explicit delivery entry so side-by-side comparison shows why Claude omits
    // the prompt-level Skills Index that Codex includes.
    if matches!(provider, "claude" | "agy" | "pi") && !skills.is_empty() {
        let skill_names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        let summary = format!("Native auto-loaded skills: {}", skill_names.join(", "));
        items.push(InstructionOrderItem {
            index: items.len() + 1,
            section_id: "native_skills".to_string(),
            title: format!("Native Skills ({})", skills.len()),
            category: "skills".to_string(),
            origin: skills_dir.to_string_lossy().into_owned(),
            scope: "library".to_string(),
            delivery_channel: provider_delivery_channel(provider, "native_skills"),
            optional: false,
            included: true,
            line_count: skills.len(),
            byte_count: summary.len(),
            estimated_tokens: estimate_tokens(&summary),
            stale: version_stale,
            stale_reason: version_stale_reason.clone(),
        });
    }

    // Claude enforces activity hooks via `--settings`.
    if provider == "claude" {
        items.push(InstructionOrderItem {
            index: items.len() + 1,
            section_id: "claude_hooks".to_string(),
            title: "Activity Hooks (enforced)".to_string(),
            category: "hooks".to_string(),
            origin: bundle.join("settings.json").to_string_lossy().into_owned(),
            scope: "provider".to_string(),
            delivery_channel: provider_delivery_channel(provider, "claude_hooks"),
            optional: false,
            included: true,
            line_count: 1,
            byte_count: 0,
            estimated_tokens: 0,
            stale: false,
            stale_reason: None,
        });
    }

    let total_tokens = items.iter().map(|i| i.estimated_tokens).sum();
    let total_lines = final_rendered.lines().count();
    let delivery_mode = provider_delivery_mode(provider, final_rendered.trim().len());
    let instructions_file = Some(materialize::context_file_name_for(provider).to_string());

    ProviderInstructionOrder {
        workspace_id: workspace_id.to_string(),
        cwd: cwd.to_string(),
        provider: provider.to_string(),
        skipped: false,
        delivery_mode,
        instructions_file,
        context_version: cfg.context_version,
        items,
        total_tokens,
        total_lines,
        bundle_hash: content_fingerprint(&final_rendered),
    }
}

/// Preview the final instruction order for two providers side by side and
/// compute every ordering, presence, and delivery difference (OT-07.04).
#[allow(clippy::too_many_arguments)]
pub fn preview_providers_side_by_side(
    workspace_id: &str,
    library: &Library,
    cfg: &WorkspaceContextConfig,
    cwd: &str,
    left_provider: &str,
    right_provider: &str,
    ctx_root: &Path,
    memory_brief_md: Option<&str>,
    expected_latest_version: Option<i64>,
) -> SideBySideOrderPreview {
    let left = preview_provider_instruction_order(
        workspace_id,
        library,
        cfg,
        cwd,
        left_provider,
        ctx_root,
        memory_brief_md,
        None,
        expected_latest_version,
    );
    let right = preview_provider_instruction_order(
        workspace_id,
        library,
        cfg,
        cwd,
        right_provider,
        ctx_root,
        memory_brief_md,
        None,
        expected_latest_version,
    );

    let left_map: HashMap<&str, &InstructionOrderItem> = left
        .items
        .iter()
        .map(|i| (i.section_id.as_str(), i))
        .collect();
    let right_map: HashMap<&str, &InstructionOrderItem> = right
        .items
        .iter()
        .map(|i| (i.section_id.as_str(), i))
        .collect();

    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut differences = Vec::new();
    for id in left
        .items
        .iter()
        .map(|i| i.section_id.as_str())
        .chain(right.items.iter().map(|i| i.section_id.as_str()))
    {
        if !seen.insert(id) {
            continue;
        }
        match (left_map.get(id), right_map.get(id)) {
            (Some(l), Some(r)) => {
                if l.index != r.index || l.delivery_channel != r.delivery_channel {
                    differences.push(OrderDifference {
                        section_id: id.to_string(),
                        left_index: Some(l.index),
                        right_index: Some(r.index),
                        detail: format!(
                            "`{}` is #{} via {} on {} vs #{} via {} on {}",
                            l.title,
                            l.index,
                            l.delivery_channel,
                            left.provider,
                            r.index,
                            r.delivery_channel,
                            right.provider
                        ),
                    });
                }
            }
            (Some(l), None) => {
                differences.push(OrderDifference {
                    section_id: id.to_string(),
                    left_index: Some(l.index),
                    right_index: None,
                    detail: format!(
                        "`{}` is delivered only on {} (not present on {})",
                        l.title, left.provider, right.provider
                    ),
                });
            }
            (None, Some(r)) => {
                differences.push(OrderDifference {
                    section_id: id.to_string(),
                    left_index: None,
                    right_index: Some(r.index),
                    detail: format!(
                        "`{}` is delivered only on {} (not present on {})",
                        r.title, right.provider, left.provider
                    ),
                });
            }
            (None, None) => {}
        }
    }

    SideBySideOrderPreview {
        workspace_id: workspace_id.to_string(),
        left,
        right,
        differences,
    }
}

// ---------------------------------------------------------------------------
// OT-07.05: Token consumption by individual context section
// ---------------------------------------------------------------------------

/// Token accounting for a single context section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectionTokenUsage {
    pub section_id: String,
    pub label: String,
    pub category: String,
    pub bytes: usize,
    pub lines: usize,
    pub estimated_tokens: usize,
    pub share_pct: f64,
    pub optional: bool,
    pub truncated: bool,
}

/// Complete section-by-section token breakdown for a workspace/provider context
/// preview (OT-07.05).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextTokenBreakdown {
    pub workspace_id: String,
    pub provider: String,
    pub total_tokens: usize,
    pub budget_tokens: usize,
    pub over_budget_tokens: usize,
    pub sections: Vec<SectionTokenUsage>,
}

/// Compute per-section token consumption from the FINAL delivered plan
/// (honoring the `MAX_CONTEXT_LINES` launch line cap so dropped/trimmed lines
/// are never overcounted, OT-07.05).
pub fn compute_section_token_breakdown(
    workspace_id: &str,
    provider: &str,
    sections: &[ContextSection],
    budget_tokens: usize,
) -> ContextTokenBreakdown {
    compute_section_token_breakdown_with_budget(
        workspace_id,
        provider,
        sections,
        budget_tokens,
        None,
    )
}

/// Like [`compute_section_token_breakdown`], also honoring an optional
/// [`RequestBudgetReservation`].
pub fn compute_section_token_breakdown_with_budget(
    workspace_id: &str,
    provider: &str,
    sections: &[ContextSection],
    budget_tokens: usize,
    request_budget: Option<RequestBudgetReservation>,
) -> ContextTokenBreakdown {
    let (slices, _final_rendered) = deliver_sections_under_line_cap(sections, request_budget);
    let total_tokens: usize = slices.iter().map(|s| s.estimated_tokens).sum();

    let items: Vec<SectionTokenUsage> = slices
        .into_iter()
        .map(|slice| {
            let share_pct = if total_tokens == 0 {
                0.0
            } else {
                ((slice.estimated_tokens as f64 / total_tokens as f64) * 1000.0).round() / 10.0
            };
            SectionTokenUsage {
                section_id: slice.section.id.clone(),
                label: slice.section.label.clone(),
                category: slice.section.category.clone(),
                bytes: slice.byte_count,
                lines: slice.line_count,
                estimated_tokens: slice.estimated_tokens,
                share_pct,
                optional: slice.section.optional,
                truncated: slice.truncated,
            }
        })
        .collect();

    ContextTokenBreakdown {
        workspace_id: workspace_id.to_string(),
        provider: provider.to_string(),
        total_tokens,
        budget_tokens,
        over_budget_tokens: total_tokens.saturating_sub(budget_tokens),
        sections: items,
    }
}

/// Convenience helper computing the token breakdown directly from a workspace's
/// context config and library.
#[allow(clippy::too_many_arguments)]
pub fn workspace_section_token_breakdown(
    workspace_id: &str,
    library: &Library,
    cfg: &WorkspaceContextConfig,
    cwd: &str,
    provider: &str,
    ctx_root: &Path,
    memory_brief_md: Option<&str>,
    budget_tokens: usize,
) -> ContextTokenBreakdown {
    workspace_section_token_breakdown_with_budget(
        workspace_id,
        library,
        cfg,
        cwd,
        provider,
        ctx_root,
        memory_brief_md,
        budget_tokens,
        None,
    )
}

/// Like [`workspace_section_token_breakdown`], also honoring a configured
/// [`RequestBudgetReservation`].
#[allow(clippy::too_many_arguments)]
pub fn workspace_section_token_breakdown_with_budget(
    workspace_id: &str,
    library: &Library,
    cfg: &WorkspaceContextConfig,
    cwd: &str,
    provider: &str,
    ctx_root: &Path,
    memory_brief_md: Option<&str>,
    budget_tokens: usize,
    request_budget: Option<RequestBudgetReservation>,
) -> ContextTokenBreakdown {
    let skills = materialize::active_skills_for(library, cfg);
    let soul_name = materialize::active_soul_for(library, cfg);
    let bundle = materialize::bundle_dir(ctx_root, provider, cwd);
    let skills_dir = bundle.join(materialize::skills_subdir_for(provider));
    let index = if matches!(provider, "codex" | "grok" | "opencode") {
        SkillIndex::Indexed {
            skills_dir: &skills_dir,
        }
    } else {
        SkillIndex::None
    };
    let sections = materialize::assemble_context_sections(
        library,
        cfg,
        cwd,
        &soul_name,
        &skills,
        index,
        memory_brief_md,
        None,
    );
    compute_section_token_breakdown_with_budget(
        workspace_id,
        provider,
        &sections,
        budget_tokens,
        request_budget,
    )
}

// ---------------------------------------------------------------------------
// OT-07.06: Reserve a configurable minimum for the user's actual request
// ---------------------------------------------------------------------------

/// Configurable token reservation that protects the user's actual request from
/// being crowded out by injected workspace context (OT-07.06).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestBudgetReservation {
    pub context_window_tokens: usize,
    pub min_user_request_tokens: usize,
    pub response_headroom_tokens: usize,
}

impl Default for RequestBudgetReservation {
    fn default() -> Self {
        Self {
            context_window_tokens: DEFAULT_CONTEXT_WINDOW_TOKENS,
            min_user_request_tokens: DEFAULT_MIN_USER_REQUEST_TOKENS,
            response_headroom_tokens: DEFAULT_RESPONSE_HEADROOM_TOKENS,
        }
    }
}

impl RequestBudgetReservation {
    /// Maximum tokens available for injected context while guaranteeing at
    /// least `min_user_request_tokens` + `response_headroom_tokens` remain free.
    pub fn max_context_tokens(&self) -> usize {
        self.context_window_tokens
            .saturating_sub(self.min_user_request_tokens)
            .saturating_sub(self.response_headroom_tokens)
    }
}

/// Disposition of a single context section under request-budget reservation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetedSectionOutcome {
    pub section_id: String,
    pub label: String,
    pub original_tokens: usize,
    pub final_tokens: usize,
    pub kept: bool,
    pub trimmed: bool,
    pub dropped: bool,
}

/// Output of applying [`RequestBudgetReservation`] to assembled context
/// sections (OT-07.06).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetedContextPlan {
    pub context_window_tokens: usize,
    pub reserved_user_request_tokens: usize,
    pub response_headroom_tokens: usize,
    pub max_context_tokens: usize,
    pub used_context_tokens: usize,
    pub remaining_for_user_request_tokens: usize,
    pub trimmed_sections: Vec<String>,
    pub dropped_sections: Vec<String>,
    pub outcomes: Vec<BudgetedSectionOutcome>,
    pub rendered_block: String,
}

/// Trim or drop lowest-priority sections first (Repo Map -> Memory -> Optional
/// references/artifacts -> Extra context -> higher priority sections) so at
/// least `reservation.min_user_request_tokens` stays free for the user's
/// prompt. Preserves original section order in `rendered_block`.
pub fn apply_request_budget_reservation(
    sections: &[ContextSection],
    reservation: RequestBudgetReservation,
) -> BudgetedContextPlan {
    let max_context = reservation.max_context_tokens();
    let mut active_markdown: Vec<Option<String>> =
        sections.iter().map(|s| Some(s.markdown.clone())).collect();
    let original_tokens: Vec<usize> = sections
        .iter()
        .map(|s| estimate_tokens(&s.markdown))
        .collect();
    let mut current_tokens = original_tokens.clone();
    let mut total: usize = current_tokens.iter().sum();

    // Trim order: highest `priority` number (= lowest importance) first; optional
    // sections before required sections; later sections before earlier ones.
    let mut indices: Vec<usize> = (0..sections.len()).collect();
    indices.sort_by(|&a, &b| {
        sections[b]
            .optional
            .cmp(&sections[a].optional)
            .then_with(|| sections[b].priority.cmp(&sections[a].priority))
            .then_with(|| b.cmp(&a))
    });

    let mut trimmed_sections = Vec::new();
    let mut dropped_sections = Vec::new();

    for idx in indices {
        if total <= max_context {
            break;
        }
        let excess = total - max_context;
        let sec_tokens = current_tokens[idx];
        if sec_tokens == 0 {
            continue;
        }
        if sec_tokens <= excess {
            total = total.saturating_sub(sec_tokens);
            current_tokens[idx] = 0;
            active_markdown[idx] = None;
            dropped_sections.push(sections[idx].id.clone());
        } else {
            let target_tokens = sec_tokens.saturating_sub(excess);
            if target_tokens < 12 {
                total = total.saturating_sub(sec_tokens);
                current_tokens[idx] = 0;
                active_markdown[idx] = None;
                dropped_sections.push(sections[idx].id.clone());
            } else {
                let truncated = truncate_markdown_to_tokens(&sections[idx].markdown, target_tokens);
                let new_tokens = estimate_tokens(&truncated);
                total = total.saturating_sub(sec_tokens).saturating_add(new_tokens);
                current_tokens[idx] = new_tokens;
                active_markdown[idx] = Some(truncated);
                trimmed_sections.push(sections[idx].id.clone());
            }
        }
    }

    let mut outcomes = Vec::with_capacity(sections.len());
    let mut rendered_parts = Vec::new();
    for (i, sec) in sections.iter().enumerate() {
        let final_tok = current_tokens[i];
        let dropped = active_markdown[i].is_none();
        let trimmed = !dropped && final_tok < original_tokens[i];
        if let Some(md) = &active_markdown[i] {
            rendered_parts.push(md.as_str());
        }
        outcomes.push(BudgetedSectionOutcome {
            section_id: sec.id.clone(),
            label: sec.label.clone(),
            original_tokens: original_tokens[i],
            final_tokens: final_tok,
            kept: !dropped,
            trimmed,
            dropped,
        });
    }

    let used_context_tokens: usize = current_tokens.iter().sum();
    let remaining_for_user_request_tokens = reservation
        .context_window_tokens
        .saturating_sub(reservation.response_headroom_tokens)
        .saturating_sub(used_context_tokens);

    BudgetedContextPlan {
        context_window_tokens: reservation.context_window_tokens,
        reserved_user_request_tokens: reservation.min_user_request_tokens,
        response_headroom_tokens: reservation.response_headroom_tokens,
        max_context_tokens: max_context,
        used_context_tokens,
        remaining_for_user_request_tokens,
        trimmed_sections,
        dropped_sections,
        outcomes,
        rendered_block: rendered_parts.join("\n\n"),
    }
}

fn truncate_markdown_to_tokens(md: &str, max_tokens: usize) -> String {
    if estimate_tokens(md) <= max_tokens {
        return md.to_string();
    }
    let marker = "\n_[trimmed to reserve user request budget]_";
    let marker_tokens = estimate_tokens(marker);
    let content_budget = max_tokens.saturating_sub(marker_tokens);
    let mut kept_lines: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for line in md.lines() {
        let line_tokens = estimate_tokens(line).max(1);
        if used + line_tokens > content_budget {
            break;
        }
        kept_lines.push(line);
        used += line_tokens;
    }
    if kept_lines.is_empty() {
        let char_cap = content_budget.saturating_mul(3).max(16);
        let head: String = md.chars().take(char_cap).collect();
        return format!("{}{}", head.trim_end(), marker);
    }
    format!("{}{}", kept_lines.join("\n"), marker)
}

// ---------------------------------------------------------------------------
// OT-07.09 & OT-07.10: Missing Vault document audit & path-only disclosure
// ---------------------------------------------------------------------------

/// Resolution status of a workspace reference against Vault and workspace roots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceAuditStatus {
    Present,
    MissingVaultDoc,
    MissingWorkspaceFile,
    ExternalUrl,
    InvalidPath,
}

/// Audit entry for one workspace reference (OT-07.09).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultReferenceAudit {
    pub workspace_id: String,
    pub reference: String,
    pub is_vault_ref: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_doc_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    pub status: ReferenceAuditStatus,
    pub detail: String,
}

/// How much of a reference is actually contributed to the agent's context
/// (OT-07.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceContributionMode {
    /// Only the path/URI string appears in context; file contents are not read
    /// or inlined.
    PathOnly,
    /// A bounded excerpt is inlined into context.
    InlinedExcerpt,
    /// Full document content is inlined into context.
    FullBody,
}

/// Explicit disclosure of whether a reference contributes only its path or
/// actual content bytes (OT-07.10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceContribution {
    pub workspace_id: String,
    pub reference: String,
    pub mode: ReferenceContributionMode,
    pub path_only: bool,
    pub inlined_bytes: usize,
    pub reason: String,
}

/// Extract a Vault document relative path from `vault://...` or `[[Doc Name]]`
/// syntax. Returns `None` for non-Vault references.
pub fn parse_vault_reference(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("vault://") {
        let cleaned = rest.trim().trim_start_matches('/');
        if cleaned.is_empty() {
            return None;
        }
        return Some(if cleaned.ends_with(".md") {
            cleaned.to_string()
        } else {
            format!("{cleaned}.md")
        });
    }
    if trimmed.starts_with("[[") && trimmed.ends_with("]]") && trimmed.len() > 4 {
        let inner = trimmed[2..trimmed.len() - 2]
            .split('|')
            .next()
            .unwrap_or("")
            .split('#')
            .next()
            .unwrap_or("")
            .trim();
        if inner.is_empty() {
            return None;
        }
        return Some(if inner.ends_with(".md") {
            inner.to_string()
        } else {
            format!("{inner}.md")
        });
    }
    None
}

/// Audit all configured references (and inline `[[wikilink]]` / `vault://`
/// tokens in workspace markdown) against `vault_root` and `workspace_root`,
/// flagging missing Vault documents (OT-07.09).
pub fn audit_vault_references(
    workspace_id: &str,
    cfg: &WorkspaceContextConfig,
    workspace_root: &Path,
    vault_root: Option<&Path>,
) -> Vec<VaultReferenceAudit> {
    let mut candidates: Vec<String> = cfg.references.clone();
    for blob in [
        cfg.extra_context_md.as_str(),
        cfg.decisions_md.as_str(),
        cfg.memory_md.as_str(),
        cfg.goal_md.as_str(),
    ] {
        for link in extract_inline_vault_links(blob) {
            if !candidates.contains(&link) {
                candidates.push(link);
            }
        }
    }

    let mut out = Vec::with_capacity(candidates.len());
    for raw in candidates {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            out.push(VaultReferenceAudit {
                workspace_id: workspace_id.to_string(),
                reference: raw,
                is_vault_ref: false,
                vault_doc_name: None,
                resolved_path: None,
                status: ReferenceAuditStatus::ExternalUrl,
                detail: "External URL reference (not fetched automatically)".to_string(),
            });
            continue;
        }

        if let Some(vault_rel) = parse_vault_reference(trimmed) {
            let base = vault_root.unwrap_or(workspace_root);
            match confine_relative_path(base, &vault_rel) {
                Some(target) => {
                    let exists = target.is_file()
                        && std::fs::canonicalize(base)
                            .ok()
                            .zip(std::fs::canonicalize(&target).ok())
                            .is_some_and(|(r, t)| t.starts_with(&r));
                    if exists {
                        out.push(VaultReferenceAudit {
                            workspace_id: workspace_id.to_string(),
                            reference: raw,
                            is_vault_ref: true,
                            vault_doc_name: Some(vault_rel),
                            resolved_path: Some(target.to_string_lossy().into_owned()),
                            status: ReferenceAuditStatus::Present,
                            detail: "Vault document exists".to_string(),
                        });
                    } else {
                        out.push(VaultReferenceAudit {
                            workspace_id: workspace_id.to_string(),
                            reference: raw,
                            is_vault_ref: true,
                            vault_doc_name: Some(vault_rel.clone()),
                            resolved_path: Some(target.to_string_lossy().into_owned()),
                            status: ReferenceAuditStatus::MissingVaultDoc,
                            detail: format!(
                                "Missing Vault document `{vault_rel}` in workspace `{workspace_id}`"
                            ),
                        });
                    }
                }
                None => {
                    out.push(VaultReferenceAudit {
                        workspace_id: workspace_id.to_string(),
                        reference: raw,
                        is_vault_ref: true,
                        vault_doc_name: Some(vault_rel),
                        resolved_path: None,
                        status: ReferenceAuditStatus::InvalidPath,
                        detail: "Vault reference escapes vault root and was rejected".to_string(),
                    });
                }
            }
            continue;
        }

        // Plain workspace-relative file reference.
        match confine_relative_path(workspace_root, trimmed) {
            Some(target) => {
                let exists = target.is_file()
                    && std::fs::canonicalize(workspace_root)
                        .ok()
                        .zip(std::fs::canonicalize(&target).ok())
                        .is_some_and(|(r, t)| t.starts_with(&r));
                let status = if exists {
                    ReferenceAuditStatus::Present
                } else {
                    ReferenceAuditStatus::MissingWorkspaceFile
                };
                let detail = if exists {
                    "Workspace file exists".to_string()
                } else {
                    format!(
                        "Referenced file `{trimmed}` was not found in workspace `{workspace_id}`"
                    )
                };
                out.push(VaultReferenceAudit {
                    workspace_id: workspace_id.to_string(),
                    reference: raw,
                    is_vault_ref: false,
                    vault_doc_name: None,
                    resolved_path: Some(target.to_string_lossy().into_owned()),
                    status,
                    detail,
                });
            }
            None => {
                out.push(VaultReferenceAudit {
                    workspace_id: workspace_id.to_string(),
                    reference: raw,
                    is_vault_ref: false,
                    vault_doc_name: None,
                    resolved_path: None,
                    status: ReferenceAuditStatus::InvalidPath,
                    detail: "Reference escapes workspace root or uses an unsafe path".to_string(),
                });
            }
        }
    }
    out
}

fn extract_inline_vault_links(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    // Match `[[...]]` wikilinks.
    let mut rest = text;
    while let Some(start) = rest.find("[[") {
        let after = &rest[start + 2..];
        if let Some(end) = after.find("]]") {
            let inner = after[..end].trim();
            if !inner.is_empty() && !inner.contains('\n') {
                out.push(format!("[[{inner}]]"));
            }
            rest = &after[end + 2..];
        } else {
            break;
        }
    }
    // Match `vault://...` URIs.
    for token in text.split_whitespace() {
        let clean =
            token.trim_matches(|c: char| matches!(c, '`' | '(' | ')' | ',' | '.' | '"' | '\''));
        if clean.starts_with("vault://") && clean.len() > "vault://".len() {
            out.push(clean.to_string());
        }
    }
    out
}

/// Explain whether each workspace reference / artifact / skill contributes
/// only its path or inlined body text (OT-07.10).
pub fn classify_reference_contributions(
    workspace_id: &str,
    cfg: &WorkspaceContextConfig,
    provider: &str,
    inlined_references: &HashMap<String, usize>,
    rendered_block_bytes: usize,
) -> Vec<ReferenceContribution> {
    let mut out = Vec::new();
    for reference in &cfg.references {
        if let Some(&bytes) = inlined_references.get(reference) {
            out.push(ReferenceContribution {
                workspace_id: workspace_id.to_string(),
                reference: reference.clone(),
                mode: if bytes > 0 {
                    ReferenceContributionMode::InlinedExcerpt
                } else {
                    ReferenceContributionMode::PathOnly
                },
                path_only: bytes == 0,
                inlined_bytes: bytes,
                reason: if bytes > 0 {
                    format!("Inlined {bytes} bytes of reference content into context")
                } else {
                    "Curated workspace reference contributes only its path; contents are not read automatically".to_string()
                },
            });
        } else {
            out.push(ReferenceContribution {
                workspace_id: workspace_id.to_string(),
                reference: reference.clone(),
                mode: ReferenceContributionMode::PathOnly,
                path_only: true,
                inlined_bytes: 0,
                reason: "Curated workspace reference contributes only its path; materialization never reads file or URL targets".to_string(),
            });
        }
    }

    for artifact in &cfg.artifacts {
        out.push(ReferenceContribution {
            workspace_id: workspace_id.to_string(),
            reference: artifact.clone(),
            mode: ReferenceContributionMode::PathOnly,
            path_only: true,
            inlined_bytes: 0,
            reason: "Workspace artifact entry contributes only its path/label".to_string(),
        });
    }

    if provider == "codex" && rendered_block_bytes > materialize::MAX_CODEX_INLINE_BYTES {
        out.push(ReferenceContribution {
            workspace_id: workspace_id.to_string(),
            reference: "CONTEXT.md".to_string(),
            mode: ReferenceContributionMode::PathOnly,
            path_only: true,
            inlined_bytes: 0,
            reason: format!(
                "Codex inline limit ({} bytes) exceeded by {rendered_block_bytes}-byte block; Codex receives only a path pointer to CONTEXT.md",
                materialize::MAX_CODEX_INLINE_BYTES
            ),
        });
    }
    out
}

// ---------------------------------------------------------------------------
// OT-07.13: Highlight identical rules supplied by multiple installed skills
// ---------------------------------------------------------------------------

/// One location where a duplicated rule appears inside an installed skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRuleOccurrence {
    pub skill_name: String,
    pub source_path: String,
    /// 1-based line number inside `SKILL.md`.
    pub line: usize,
    pub raw_text: String,
}

/// An identical rule supplied by two or more installed skills (OT-07.13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateSkillRule {
    pub normalized_rule: String,
    pub display_rule: String,
    pub occurrences: Vec<SkillRuleOccurrence>,
    pub redundant_tokens: usize,
}

/// Summary report of duplicate rules across installed skills.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateSkillRuleReport {
    pub skills_scanned: Vec<String>,
    pub duplicates: Vec<DuplicateSkillRule>,
    pub total_redundant_tokens: usize,
}

/// Scan active/installed skills and highlight identical rules supplied by 2+
/// skills (OT-07.13). Skips fenced code blocks, headings, and YAML frontmatter.
pub fn detect_duplicate_skill_rules(
    skills: &[LibrarySkill],
    library: &Library,
) -> DuplicateSkillRuleReport {
    let mut by_norm: BTreeMap<String, Vec<SkillRuleOccurrence>> = BTreeMap::new();
    let skills_scanned: Vec<String> = skills.iter().map(|s| s.name.clone()).collect();

    for skill in skills {
        let source_path = library
            .skill_dir(&skill.name)
            .map(|d| d.join("SKILL.md"))
            .unwrap_or_else(|| {
                library
                    .root
                    .join("skills")
                    .join(&skill.name)
                    .join("SKILL.md")
            })
            .to_string_lossy()
            .into_owned();

        let mut in_fence = false;
        let mut in_frontmatter = false;
        let mut seen_in_skill: HashSet<String> = HashSet::new();

        for (idx, raw_line) in skill.body.lines().enumerate() {
            let line_no = idx + 1;
            let trimmed = raw_line.trim();
            if line_no == 1 && trimmed == "---" {
                in_frontmatter = true;
                continue;
            }
            if in_frontmatter {
                if trimmed == "---" {
                    in_frontmatter = false;
                }
                continue;
            }
            if trimmed.starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence || trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some(norm) = normalize_rule_line(trimmed) else {
                continue;
            };
            if seen_in_skill.insert(norm.clone()) {
                by_norm.entry(norm).or_default().push(SkillRuleOccurrence {
                    skill_name: skill.name.clone(),
                    source_path: source_path.clone(),
                    line: line_no,
                    raw_text: trimmed.to_string(),
                });
            }
        }
    }

    let mut duplicates = Vec::new();
    let mut total_redundant_tokens = 0usize;
    for (norm, occurrences) in by_norm {
        let unique_skills: HashSet<&str> =
            occurrences.iter().map(|o| o.skill_name.as_str()).collect();
        if unique_skills.len() < 2 {
            continue;
        }
        let display_rule = occurrences
            .first()
            .map(|o| strip_bullet_prefix(&o.raw_text).to_string())
            .unwrap_or_else(|| norm.clone());
        let per_copy_tokens = estimate_tokens(&display_rule);
        let redundant = per_copy_tokens.saturating_mul(occurrences.len().saturating_sub(1));
        total_redundant_tokens += redundant;
        duplicates.push(DuplicateSkillRule {
            normalized_rule: norm,
            display_rule,
            occurrences,
            redundant_tokens: redundant,
        });
    }

    DuplicateSkillRuleReport {
        skills_scanned,
        duplicates,
        total_redundant_tokens,
    }
}

fn strip_bullet_prefix(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("• "))
    {
        return rest.trim();
    }
    // Strip numbered list prefix like `1. ` or `2) `.
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 && i + 1 < bytes.len() && matches!(bytes[i], b'.' | b')') && bytes[i + 1] == b' ' {
        return trimmed[i + 2..].trim();
    }
    trimmed
}

/// Short imperative / normative lead words that identify genuine 2-3 word
/// directives (e.g. `"Never publish automatically."`, `"Avoid force pushes"`)
/// while excluding short headings/labels and plain non-rule prose (OT-07.13).
const IMPERATIVE_RULE_LEADS: &[&str] = &[
    "never", "always", "avoid", "prefer", "require", "must", "do", "don't", "dont", "keep", "use",
    "run", "verify", "check", "test", "block", "forbid", "disallow", "allow", "enforce", "skip",
    "stop", "fail", "validate", "sanitize", "escape", "redact", "confirm", "ask", "wait",
    "preserve", "limit", "cap", "only", "no",
];

fn normalize_rule_line(line: &str) -> Option<String> {
    let core = strip_bullet_prefix(line);
    // Exclude section labels / key headings ending in ':'.
    if core.ends_with(':') {
        return None;
    }
    let words: Vec<String> = core
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| {
                !c.is_alphanumeric() && c != '_' && c != '-' && c != '/' && c != '\''
            })
            .to_ascii_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() >= 4 {
        return Some(words.join(" "));
    }
    if (2..=3).contains(&words.len())
        && words
            .first()
            .is_some_and(|lead| IMPERATIVE_RULE_LEADS.contains(&lead.as_str()))
    {
        return Some(words.join(" "));
    }
    None
}

// ---------------------------------------------------------------------------
// OT-07.15: One-turn omission of optional background documents
// ---------------------------------------------------------------------------

/// Optional background sections that may be omitted for a single turn without
/// modifying saved workspace settings (OT-07.15).
pub const OPTIONAL_BACKGROUND_SECTIONS: &[&str] = &[
    "extra_context",
    "workspace_memory",
    "references",
    "artifacts",
    "claude_memory",
    "memory_brief",
    "repo_map",
];

/// Scheduled one-turn omission entry for a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneTurnOmission {
    /// Monotonic revision assigned when scheduled, used by
    /// [`OneTurnOmissionRegistry::consume_if_matching`] so an in-flight turn
    /// finishing never consumes a newer replacement omission scheduled during
    /// that turn (OT-07.15).
    #[serde(default)]
    pub revision: u64,
    pub session_id: String,
    pub workspace_id: String,
    pub omitted_sections: Vec<String>,
    pub scheduled_by: String,
    pub scheduled_at: DateTime<Utc>,
    pub consumed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_at: Option<DateTime<Utc>>,
}

/// Thread-safe registry tracking one-turn background document omissions across
/// sessions. Consuming an omission returns the section IDs for that single turn
/// and immediately marks it consumed so subsequent turns automatically restore
/// normal background context.
#[derive(Debug, Default)]
pub struct OneTurnOmissionRegistry {
    next_revision: std::sync::atomic::AtomicU64,
    entries: Mutex<HashMap<(String, String), OneTurnOmission>>,
}

/// Process-wide one-turn omission registry shared by production `Provisioner`
/// and HTTP session routes (OT-07.15).
pub fn global_omission_registry() -> &'static Arc<OneTurnOmissionRegistry> {
    static REGISTRY: OnceLock<Arc<OneTurnOmissionRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Arc::new(OneTurnOmissionRegistry::new()))
}

impl OneTurnOmissionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Schedule optional background sections to be omitted on the next turn for
    /// `(workspace_id, session_id)`. Non-optional required sections (e.g.
    /// `soul`, `repo_rules`, `workspace_decisions`) are filtered out and
    /// returned in `rejected` so core safety/policy rules are never silently
    /// dropped.
    pub fn schedule(
        &self,
        workspace_id: &str,
        session_id: &str,
        section_ids: &[String],
        scheduled_by: &str,
    ) -> (OneTurnOmission, Vec<String>) {
        let mut accepted = Vec::new();
        let mut rejected = Vec::new();
        for id in section_ids {
            let norm = id.trim().to_ascii_lowercase();
            if OPTIONAL_BACKGROUND_SECTIONS.contains(&norm.as_str()) {
                if !accepted.contains(&norm) {
                    accepted.push(norm);
                }
            } else if !norm.is_empty() {
                rejected.push(id.clone());
            }
        }
        let revision = self
            .next_revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        let record = OneTurnOmission {
            revision,
            session_id: session_id.to_string(),
            workspace_id: workspace_id.to_string(),
            omitted_sections: accepted,
            scheduled_by: scheduled_by.to_string(),
            scheduled_at: Utc::now(),
            consumed: false,
            consumed_at: None,
        };
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_OMISSION_ENTRIES {
            guard.retain(|_, v| !v.consumed);
        }
        guard.insert(
            (workspace_id.to_string(), session_id.to_string()),
            record.clone(),
        );
        (record, rejected)
    }

    /// Peek at a pending (unconsumed) omission for `(workspace_id, session_id)`.
    pub fn peek(&self, workspace_id: &str, session_id: &str) -> Option<OneTurnOmission> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&(workspace_id.to_string(), session_id.to_string()))
            .filter(|e| !e.consumed)
            .cloned()
    }

    /// Non-consuming peek returning only the pending omitted section IDs
    /// (OT-07.15). Used when staging/rendering a turn before actual delivery
    /// succeeds so rendering never exhausts the omission flag prematurely.
    pub fn peek_sections(&self, workspace_id: &str, session_id: &str) -> Option<Vec<String>> {
        self.peek(workspace_id, session_id)
            .map(|e| e.omitted_sections)
    }

    /// Non-consuming peek returning `(revision, omitted_sections)` so the turn
    /// sender can later call [`Self::consume_if_matching`] after successful
    /// delivery without risking consuming a newer omission scheduled while the
    /// turn was in-flight (OT-07.15).
    pub fn peek_staged(&self, workspace_id: &str, session_id: &str) -> Option<(u64, Vec<String>)> {
        self.peek(workspace_id, session_id)
            .map(|e| (e.revision, e.omitted_sections))
    }

    /// Consume the pending omission ONLY if its monotonic `revision` matches
    /// `expected_revision` (and it has not already been consumed). If a newer
    /// replacement omission was scheduled while an in-flight turn was running,
    /// returns `None` and leaves the newer omission intact for the next turn
    /// (OT-07.15).
    pub fn consume_if_matching(
        &self,
        workspace_id: &str,
        session_id: &str,
        expected_revision: u64,
    ) -> Option<Vec<String>> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(&(workspace_id.to_string(), session_id.to_string()))?;
        if entry.consumed || entry.revision != expected_revision {
            return None;
        }
        entry.consumed = true;
        entry.consumed_at = Some(Utc::now());
        Some(entry.omitted_sections.clone())
    }

    /// Consume and return the omitted section IDs for one turn. Subsequent
    /// calls return `None` until another omission is scheduled.
    pub fn consume(&self, workspace_id: &str, session_id: &str) -> Option<Vec<String>> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(&(workspace_id.to_string(), session_id.to_string()))?;
        if entry.consumed {
            return None;
        }
        entry.consumed = true;
        entry.consumed_at = Some(Utc::now());
        Some(entry.omitted_sections.clone())
    }
}

/// Apply a one-turn omission directly to a list of sections (pure helper).
pub fn apply_one_turn_omission(
    sections: &[ContextSection],
    omitted_ids: &[String],
) -> (Vec<ContextSection>, Vec<String>) {
    let omit_set: HashSet<String> = omitted_ids
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    let mut kept = Vec::new();
    let mut actually_omitted = Vec::new();
    for sec in sections {
        if sec.optional && omit_set.contains(&sec.id.to_ascii_lowercase()) {
            actually_omitted.push(sec.id.clone());
        } else {
            kept.push(sec.clone());
        }
    }
    (kept, actually_omitted)
}

// ---------------------------------------------------------------------------
// OT-07.16: Compare materialized context to the last launched bundle
// ---------------------------------------------------------------------------

/// Fingerprint of a single section inside a launched bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleSectionFingerprint {
    pub heading: String,
    pub hash: String,
    pub line_count: usize,
    pub estimated_tokens: usize,
}

/// Snapshot of the last bundle launched for `(workspace_id, provider, cwd)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchedBundleRecord {
    pub workspace_id: String,
    pub provider: String,
    pub cwd: String,
    pub bundle_path: String,
    pub context_version: i64,
    pub context_hash: String,
    pub instructions_md: String,
    pub sections: Vec<BundleSectionFingerprint>,
    pub launched_at: DateTime<Utc>,
}

/// Section-level diff summary between the last launched bundle and the newly
/// materialized preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleSectionDiff {
    pub heading: String,
    pub before_tokens: usize,
    pub after_tokens: usize,
    pub before_lines: usize,
    pub after_lines: usize,
}

/// Comparison between current materialized context and the last launched
/// bundle (OT-07.16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleComparison {
    pub workspace_id: String,
    pub provider: String,
    pub has_previous_launch: bool,
    pub changed: bool,
    pub stale_since_launch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_hash: Option<String>,
    pub to_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_version: Option<i64>,
    pub to_version: i64,
    pub added_sections: Vec<String>,
    pub removed_sections: Vec<String>,
    pub modified_sections: Vec<BundleSectionDiff>,
    pub added_lines: usize,
    pub removed_lines: usize,
}

/// Parse top-level `## Heading` sections from a materialized context markdown
/// document into deterministic section fingerprints.
pub fn parse_markdown_sections(markdown: &str) -> Vec<(String, String)> {
    let mut sections: Vec<(String, Vec<&str>)> = Vec::new();
    let mut current_heading: Option<String> = None;
    let mut current_lines: Vec<&str> = Vec::new();

    for line in markdown.lines() {
        if let Some(h) = line.strip_prefix("## ") {
            if let Some(prev) = current_heading.take() {
                sections.push((prev, std::mem::take(&mut current_lines)));
            }
            current_heading = Some(h.trim().to_string());
            current_lines.push(line);
        } else {
            if current_heading.is_none() && !line.trim().is_empty() {
                current_heading = Some("Preamble".to_string());
            }
            if current_heading.is_some() {
                current_lines.push(line);
            }
        }
    }
    if let Some(prev) = current_heading {
        sections.push((prev, current_lines));
    }

    sections
        .into_iter()
        .map(|(h, lines)| (h, lines.join("\n").trim().to_string()))
        .collect()
}

/// Build a [`LaunchedBundleRecord`] from materialized instructions.
pub fn capture_launched_bundle(
    workspace_id: &str,
    provider: &str,
    cwd: &str,
    bundle_path: &Path,
    context_version: i64,
    instructions_md: &str,
) -> LaunchedBundleRecord {
    let sections = parse_markdown_sections(instructions_md)
        .into_iter()
        .map(|(heading, body)| BundleSectionFingerprint {
            heading,
            hash: content_fingerprint(&body),
            line_count: body.lines().count(),
            estimated_tokens: estimate_tokens(&body),
        })
        .collect();
    LaunchedBundleRecord {
        workspace_id: workspace_id.to_string(),
        provider: provider.to_string(),
        cwd: cwd.to_string(),
        bundle_path: bundle_path.to_string_lossy().into_owned(),
        context_version,
        context_hash: content_fingerprint(instructions_md),
        instructions_md: instructions_md.to_string(),
        sections,
        launched_at: Utc::now(),
    }
}

/// Compare a newly materialized context block against a recorded last-launched
/// bundle (OT-07.16).
pub fn compare_with_launched_bundle(
    workspace_id: &str,
    provider: &str,
    current_version: i64,
    current_instructions_md: &str,
    last_launched: Option<&LaunchedBundleRecord>,
) -> BundleComparison {
    let to_hash = content_fingerprint(current_instructions_md);
    let Some(prev) = last_launched.filter(|r| r.workspace_id == workspace_id) else {
        return BundleComparison {
            workspace_id: workspace_id.to_string(),
            provider: provider.to_string(),
            has_previous_launch: false,
            changed: !current_instructions_md.trim().is_empty(),
            stale_since_launch: false,
            from_hash: None,
            to_hash,
            from_version: None,
            to_version: current_version,
            added_sections: parse_markdown_sections(current_instructions_md)
                .into_iter()
                .map(|(h, _)| h)
                .collect(),
            removed_sections: Vec::new(),
            modified_sections: Vec::new(),
            added_lines: current_instructions_md.lines().count(),
            removed_lines: 0,
        };
    };

    let prev_sections: BTreeMap<String, String> = parse_markdown_sections(&prev.instructions_md)
        .into_iter()
        .collect();
    let next_sections: BTreeMap<String, String> = parse_markdown_sections(current_instructions_md)
        .into_iter()
        .collect();

    let mut added_sections = Vec::new();
    let mut removed_sections = Vec::new();
    let mut modified_sections = Vec::new();

    for (heading, next_body) in &next_sections {
        match prev_sections.get(heading) {
            None => added_sections.push(heading.clone()),
            Some(prev_body) if prev_body != next_body => {
                modified_sections.push(BundleSectionDiff {
                    heading: heading.clone(),
                    before_tokens: estimate_tokens(prev_body),
                    after_tokens: estimate_tokens(next_body),
                    before_lines: prev_body.lines().count(),
                    after_lines: next_body.lines().count(),
                });
            }
            Some(_) => {}
        }
    }
    for heading in prev_sections.keys() {
        if !next_sections.contains_key(heading) {
            removed_sections.push(heading.clone());
        }
    }

    let prev_lines: HashMap<&str, usize> = count_lines(&prev.instructions_md);
    let next_lines: HashMap<&str, usize> = count_lines(current_instructions_md);
    let mut added_lines = 0usize;
    let mut removed_lines = 0usize;
    for (line, &cnt) in &next_lines {
        let prev_cnt = prev_lines.get(line).copied().unwrap_or(0);
        if cnt > prev_cnt {
            added_lines += cnt - prev_cnt;
        }
    }
    for (line, &cnt) in &prev_lines {
        let next_cnt = next_lines.get(line).copied().unwrap_or(0);
        if cnt > next_cnt {
            removed_lines += cnt - next_cnt;
        }
    }

    let changed = prev.context_hash != to_hash;
    BundleComparison {
        workspace_id: workspace_id.to_string(),
        provider: provider.to_string(),
        has_previous_launch: true,
        changed,
        stale_since_launch: changed || current_version != prev.context_version,
        from_hash: Some(prev.context_hash.clone()),
        to_hash,
        from_version: Some(prev.context_version),
        to_version: current_version,
        added_sections,
        removed_sections,
        modified_sections,
        added_lines,
        removed_lines,
    }
}

/// Filename written inside a `(user, workspace, provider, cwd)` bundle dir ONLY
/// when an agent actually launches — never touched by dry-run previews or
/// standalone materializations (OT-07.16).
pub const LAST_LAUNCHED_BUNDLE_FILE: &str = ".otto-last-launched.json";

/// Compute the persisted launch snapshot path for `(ctx_root, provider, cwd)`.
pub fn launch_snapshot_path(ctx_root: &Path, provider: &str, cwd: &str) -> PathBuf {
    materialize::bundle_dir(ctx_root, provider, cwd).join(LAST_LAUNCHED_BUNDLE_FILE)
}

/// Persist a launched bundle record atomically to disk under `ctx_root`
/// (keyed by user/workspace via `ctx_root`, plus provider and cwd via
/// `bundle_dir`). Materializing without launching MUST NOT call this.
pub fn persist_launched_bundle(
    ctx_root: &Path,
    record: &LaunchedBundleRecord,
) -> std::io::Result<PathBuf> {
    let path = launch_snapshot_path(ctx_root, &record.provider, &record.cwd);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(record)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, body)?;
    fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Load the persisted last-launched bundle snapshot for `(workspace_id,
/// provider, cwd)` under `ctx_root`, validating workspace/provider/cwd match.
pub fn load_persisted_launched_bundle(
    ctx_root: &Path,
    workspace_id: &str,
    provider: &str,
    cwd: &str,
) -> Option<LaunchedBundleRecord> {
    let path = launch_snapshot_path(ctx_root, provider, cwd);
    let raw = fs::read_to_string(path).ok()?;
    let rec: LaunchedBundleRecord = serde_json::from_str(&raw).ok()?;
    if rec.workspace_id == workspace_id && rec.provider == provider && rec.cwd == cwd {
        Some(rec)
    } else {
        None
    }
}

/// Compare current materialized context against the persisted last-launched
/// bundle snapshot under `ctx_root` (OT-07.16). Materializing `CONTEXT.md` on
/// disk without launching NEVER advances this baseline.
pub fn compare_with_disk_bundle(
    workspace_id: &str,
    provider: &str,
    cwd: &str,
    ctx_root: &Path,
    current_version: i64,
    current_instructions_md: &str,
) -> BundleComparison {
    let persisted = load_persisted_launched_bundle(ctx_root, workspace_id, provider, cwd);
    compare_with_launched_bundle(
        workspace_id,
        provider,
        current_version,
        current_instructions_md,
        persisted.as_ref(),
    )
}

fn count_lines(text: &str) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for line in text.lines() {
        *counts.entry(line).or_insert(0) += 1;
    }
    counts
}

// ---------------------------------------------------------------------------
// OT-07.17: Identify provider adapters that skipped requested context
// ---------------------------------------------------------------------------

/// One requested context item that a provider adapter could not deliver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedContextItem {
    pub item_kind: String,
    pub label: String,
    pub reason: String,
}

/// Diagnostic explaining what requested workspace context a provider adapter
/// skipped and why (OT-07.17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSkipDiagnostic {
    pub workspace_id: String,
    pub provider: String,
    pub skipped_entirely: bool,
    pub skipped_items: Vec<SkippedContextItem>,
    pub delivery_mechanism: String,
    pub recommendation: String,
}

/// Evaluate each requested provider adapter against `cfg` and identify any
/// adapter that skipped all or part of the requested workspace context
/// (OT-07.17). Delegates to [`diagnose_skipped_provider_context_with_bytes`].
pub fn diagnose_skipped_provider_context(
    workspace_id: &str,
    library: &Library,
    cfg: &WorkspaceContextConfig,
    providers: &[String],
    named_codex_account: bool,
    agy_pty_mode: bool,
    rendered_block_bytes: usize,
) -> Vec<ProviderSkipDiagnostic> {
    diagnose_skipped_provider_context_with_bytes(
        workspace_id,
        library,
        cfg,
        providers,
        named_codex_account,
        agy_pty_mode,
        &HashMap::new(),
        rendered_block_bytes,
    )
}

/// Evaluate each requested provider adapter using EACH provider's own
/// independently measured final rendered instruction byte length (OT-07.17),
/// falling back to `fallback_block_bytes` only when a provider is absent from
/// `per_provider_bytes`.
#[allow(clippy::too_many_arguments)]
pub fn diagnose_skipped_provider_context_with_bytes(
    workspace_id: &str,
    library: &Library,
    cfg: &WorkspaceContextConfig,
    providers: &[String],
    named_codex_account: bool,
    agy_pty_mode: bool,
    per_provider_bytes: &HashMap<String, usize>,
    fallback_block_bytes: usize,
) -> Vec<ProviderSkipDiagnostic> {
    let has_soul = materialize::active_soul_for(library, cfg).is_some();
    let skills = materialize::active_skills_for(library, cfg);
    let has_skills = !skills.is_empty();
    let has_rules = !cfg.repo_rules_md.trim().is_empty();
    let has_text = !cfg.extra_context_md.trim().is_empty()
        || !cfg.goal_md.trim().is_empty()
        || !cfg.decisions_md.trim().is_empty()
        || !cfg.memory_md.trim().is_empty();

    let mut out = Vec::with_capacity(providers.len());
    for provider in providers {
        let rendered_block_bytes = per_provider_bytes
            .get(provider)
            .copied()
            .unwrap_or(fallback_block_bytes);
        let mut skipped_items = Vec::new();
        let mut skipped_entirely = false;
        let recommendation: String;

        match provider.as_str() {
            "claude" => {
                recommendation =
                    "All requested context, native skills, and activity hooks are delivered."
                        .to_string();
            }
            "codex" => {
                if named_codex_account && has_skills {
                    skipped_items.push(SkippedContextItem {
                        item_kind: "native_skills".to_string(),
                        label: format!("Native shadow CODEX_HOME skills ({})", skills.len()),
                        reason: "Named Codex accounts keep their real CODEX_HOME; skills fall back to prompt index paths.".to_string(),
                    });
                }
                if rendered_block_bytes > materialize::MAX_CODEX_INLINE_BYTES {
                    skipped_items.push(SkippedContextItem {
                        item_kind: "inline_instructions".to_string(),
                        label: "Inline developer_instructions".to_string(),
                        reason: format!(
                            "Context block ({rendered_block_bytes} bytes) exceeds {} byte inline cap; Codex receives only a file pointer.",
                            materialize::MAX_CODEX_INLINE_BYTES
                        ),
                    });
                }
                skipped_items.push(SkippedContextItem {
                    item_kind: "hooks".to_string(),
                    label: "Activity hooks (settings.json)".to_string(),
                    reason: "Codex CLI does not support Claude-style --settings activity hooks."
                        .to_string(),
                });
                recommendation = if skipped_items.len() > 1 {
                    "Trim injected context under 4 KiB to restore inline delivery, or use Claude for native hooks.".to_string()
                } else {
                    "Codex delivers instructions and skills; hooks are Claude-only.".to_string()
                };
            }
            "agy" => {
                if agy_pty_mode {
                    skipped_entirely = true;
                    skipped_items.push(SkippedContextItem {
                        item_kind: "bundle".to_string(),
                        label: "Out-of-tree context bundle".to_string(),
                        reason: "PTY agy skips Otto's bundle to avoid agy's alphabetical workspace-root override; use ACP runtime mode for full AGENTS.md + skills delivery.".to_string(),
                    });
                    recommendation =
                        "Run agy via structured ACP runtime so OTTO_AGY_CONTEXT_DIR is injected."
                            .to_string();
                } else {
                    skipped_items.push(SkippedContextItem {
                        item_kind: "hooks".to_string(),
                        label: "Activity hooks (settings.json)".to_string(),
                        reason: "Agy ACP does not consume Claude settings.json hooks.".to_string(),
                    });
                    recommendation =
                        "Agy ACP delivers AGENTS.md and skills index via systemPrompt.append."
                            .to_string();
                }
            }
            "grok" | "opencode" | "pi" => {
                if provider != "pi" && has_skills {
                    skipped_items.push(SkippedContextItem {
                        item_kind: "native_skills".to_string(),
                        label: format!("First-class skill discovery ({})", skills.len()),
                        reason: format!(
                            "{provider} has no native per-launch skill root; skills are provided via a prompt index only."
                        ),
                    });
                }
                skipped_items.push(SkippedContextItem {
                    item_kind: "hooks".to_string(),
                    label: "Activity hooks".to_string(),
                    reason: format!("{provider} adapter does not support activity hooks."),
                });
                recommendation = format!(
                    "{provider} delivers the context block; use Claude or Agy ACP if first-class skills/hooks are required."
                );
            }
            "gemini" | "muse" => {
                let threads_enabled = cfg
                    .thread_context_providers
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(provider));
                if !threads_enabled {
                    skipped_entirely = true;
                    skipped_items.push(SkippedContextItem {
                        item_kind: "workspace_text".to_string(),
                        label: "Workspace curated context".to_string(),
                        reason: format!(
                            "{provider} does not support out-of-tree CLI bundles and Threads workspace-text sharing is disabled for this workspace."
                        ),
                    });
                }
                if has_soul {
                    skipped_items.push(SkippedContextItem {
                        item_kind: "soul".to_string(),
                        label: "Active soul/persona".to_string(),
                        reason: format!("{provider} adapter cannot inject Otto souls."),
                    });
                }
                if has_skills {
                    skipped_items.push(SkippedContextItem {
                        item_kind: "skills".to_string(),
                        label: format!("Library skills ({})", skills.len()),
                        reason: format!("{provider} adapter skips library skills."),
                    });
                }
                if cfg.include_memory {
                    skipped_items.push(SkippedContextItem {
                        item_kind: "memory".to_string(),
                        label: "Automatic workspace memory brief".to_string(),
                        reason: format!("{provider} adapter skips automatic memory injection."),
                    });
                }
                if cfg.include_repo_map {
                    skipped_items.push(SkippedContextItem {
                        item_kind: "repo_map".to_string(),
                        label: "Repo map".to_string(),
                        reason: format!("{provider} adapter skips repo maps."),
                    });
                }
                if has_rules {
                    skipped_items.push(SkippedContextItem {
                        item_kind: "repo_rules".to_string(),
                        label: "Repo rules".to_string(),
                        reason: format!("{provider} adapter skips machine-managed repo rules."),
                    });
                }
                recommendation = if threads_enabled {
                    format!("Only curated Threads background text is shared with {provider}; switch to Claude/Codex/Agy ACP for souls, skills, and memory.")
                } else {
                    format!("Enable 'Share workspace text in Threads' for {provider} or choose Claude/Codex/Agy ACP.")
                };
            }
            other => {
                skipped_entirely = true;
                if has_soul || has_skills || has_text || has_rules || cfg.include_memory {
                    skipped_items.push(SkippedContextItem {
                        item_kind: "all_context".to_string(),
                        label: "All requested workspace context".to_string(),
                        reason: format!(
                            "Provider `{other}` does not implement Otto context bundle delivery and skipped every requested section."
                        ),
                    });
                }
                recommendation =
                    "Select a context-capable provider (claude, codex, agy ACP, grok, opencode, pi)."
                        .to_string();
            }
        }

        out.push(ProviderSkipDiagnostic {
            workspace_id: workspace_id.to_string(),
            provider: provider.clone(),
            skipped_entirely,
            skipped_items,
            delivery_mechanism: provider_delivery_mode(provider, rendered_block_bytes),
            recommendation,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// OT-07.18: Show the last successful read of a linked reference
// ---------------------------------------------------------------------------

/// Current freshness status of a linked reference relative to its last
/// successful read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceReadStatus {
    Fresh,
    StaleContentChanged,
    MissingNow,
    NeverRead,
}

/// Recorded last successful read of a linked reference (OT-07.18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceReadRecord {
    pub workspace_id: String,
    pub reference: String,
    pub resolved_path: String,
    pub last_read_at: DateTime<Utc>,
    pub content_hash: String,
    pub byte_size: usize,
    pub status: ReferenceReadStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_hash: Option<String>,
}

/// Project-scoped ledger tracking the last successful read of linked
/// references. Supports optional JSON persistence to disk so read timestamps
/// and staleness survive daemon/UI refreshes without cross-project collisions.
#[derive(Debug, Default)]
pub struct ReferenceReadLedger {
    records: Mutex<HashMap<(String, String), ReferenceReadRecord>>,
}

/// Persisted ledger filename inside a `(user, workspace)` context root
/// (OT-07.18).
pub const REFERENCE_READS_FILE: &str = "reference-reads.json";

/// Compute the workspace-scoped reference read ledger file path under
/// `scoped_ctx_root`.
pub fn reference_reads_path(scoped_ctx_root: &Path) -> PathBuf {
    scoped_ctx_root.join(REFERENCE_READS_FILE)
}

impl ReferenceReadLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read `reference` inside `workspace_root` (confined against traversal),
    /// record its timestamp + content hash, and return the fresh record.
    /// Returns `None` if the file cannot be read or escapes `workspace_root`.
    pub fn record_read_from_disk(
        &self,
        workspace_id: &str,
        workspace_root: &Path,
        reference: &str,
    ) -> Option<ReferenceReadRecord> {
        self.record_read_from_disk_in(workspace_id, workspace_root, None, reference)
            .map(|(rec, _)| rec)
    }

    /// Like [`Self::record_read_from_disk`], also supporting an authorized
    /// `vault_root` for `vault://` / `[[wikilink]]` references and returning
    /// both the recorded metadata and the read file contents (OT-07.18).
    pub fn record_read_from_disk_in(
        &self,
        workspace_id: &str,
        workspace_root: &Path,
        vault_root: Option<&Path>,
        reference: &str,
    ) -> Option<(ReferenceReadRecord, String)> {
        let (base_root, rel) = if let Some(vault_rel) = parse_vault_reference(reference) {
            (vault_root.unwrap_or(workspace_root), vault_rel)
        } else {
            (workspace_root, reference.trim().to_string())
        };
        let target = confine_relative_path(base_root, &rel)?;
        let canon_root = fs::canonicalize(base_root).ok()?;
        let canon_target = fs::canonicalize(&target).ok()?;
        if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
            return None;
        }
        let content = fs::read_to_string(&canon_target).ok()?;
        let hash = content_fingerprint(&content);
        let record = ReferenceReadRecord {
            workspace_id: workspace_id.to_string(),
            reference: reference.to_string(),
            resolved_path: canon_target.to_string_lossy().into_owned(),
            last_read_at: Utc::now(),
            content_hash: hash.clone(),
            byte_size: content.len(),
            status: ReferenceReadStatus::Fresh,
            current_hash: Some(hash),
        };
        self.insert(record.clone());
        Some((record, content))
    }

    /// Insert or update a read record directly (e.g. from persisted state).
    pub fn insert(&self, record: ReferenceReadRecord) {
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_REFERENCE_READ_ENTRIES {
            // Drop oldest entry deterministically.
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, v)| v.last_read_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            }
        }
        guard.insert(
            (record.workspace_id.clone(), record.reference.clone()),
            record,
        );
    }

    /// Inspect the last successful read of `reference` in `workspace_id`,
    /// re-hashing the file on disk to detect stale content changes or deletion.
    pub fn inspect(
        &self,
        workspace_id: &str,
        workspace_root: &Path,
        reference: &str,
    ) -> ReferenceReadRecord {
        self.inspect_in(workspace_id, workspace_root, None, reference)
    }

    /// Like [`Self::inspect`], resolving `vault://` / `[[wikilink]]` references
    /// against `vault_root` when provided (OT-07.18).
    pub fn inspect_in(
        &self,
        workspace_id: &str,
        workspace_root: &Path,
        vault_root: Option<&Path>,
        reference: &str,
    ) -> ReferenceReadRecord {
        let existing = {
            let guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .get(&(workspace_id.to_string(), reference.to_string()))
                .cloned()
        };

        let Some(mut rec) = existing else {
            return ReferenceReadRecord {
                workspace_id: workspace_id.to_string(),
                reference: reference.to_string(),
                resolved_path: String::new(),
                last_read_at: DateTime::<Utc>::UNIX_EPOCH,
                content_hash: String::new(),
                byte_size: 0,
                status: ReferenceReadStatus::NeverRead,
                current_hash: None,
            };
        };

        let (base_root, rel) = if let Some(vault_rel) = parse_vault_reference(reference) {
            (vault_root.unwrap_or(workspace_root), vault_rel)
        } else {
            (workspace_root, reference.trim().to_string())
        };
        let current = confine_relative_path(base_root, &rel)
            .and_then(|target| {
                let canon_root = fs::canonicalize(base_root).ok()?;
                let canon_target = fs::canonicalize(&target).ok()?;
                if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
                    return None;
                }
                fs::read_to_string(&canon_target).ok()
            })
            .map(|c| content_fingerprint(&c));

        match current {
            None => {
                rec.status = ReferenceReadStatus::MissingNow;
                rec.current_hash = None;
            }
            Some(cur) if cur != rec.content_hash => {
                rec.status = ReferenceReadStatus::StaleContentChanged;
                rec.current_hash = Some(cur);
            }
            Some(cur) => {
                rec.status = ReferenceReadStatus::Fresh;
                rec.current_hash = Some(cur);
            }
        }
        rec
    }

    /// Persist ledger entries for `workspace_id` to `path` so read history
    /// survives daemon/UI refresh.
    pub fn save_workspace_to_disk(&self, workspace_id: &str, path: &Path) -> std::io::Result<()> {
        let rows: Vec<ReferenceReadRecord> = {
            let guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .values()
                .filter(|r| r.workspace_id == workspace_id)
                .cloned()
                .collect()
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(&rows)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(path, body)
    }

    /// Load previously persisted ledger entries from `path`, enforcing
    /// `workspace_id` isolation so rows from another project are never loaded.
    pub fn load_workspace_from_disk(
        &self,
        workspace_id: &str,
        path: &Path,
    ) -> std::io::Result<usize> {
        let raw = fs::read_to_string(path)?;
        let rows: Vec<ReferenceReadRecord> = serde_json::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let mut loaded = 0usize;
        for row in rows {
            if row.workspace_id == workspace_id {
                self.insert(row);
                loaded += 1;
            }
        }
        Ok(loaded)
    }
}

// ---------------------------------------------------------------------------
// OT-07.21: Expose ignored files in a context preview with exclusion reasons
// ---------------------------------------------------------------------------

/// Specific reason a workspace file was excluded from context assembly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionReason {
    GitIgnored,
    OttoIgnored,
    SecretPattern,
    BinaryFile,
    SizeLimit,
    Symlink,
    OutsideWorkspace,
    HiddenVcsDir,
}

/// One ignored/excluded file reported in a context preview (OT-07.21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IgnoredContextFile {
    pub workspace_id: String,
    pub path: String,
    pub reason: ExclusionReason,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_size: Option<u64>,
}

/// Complete report of excluded files and their reasons for a workspace preview.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IgnoredFilesReport {
    pub workspace_id: String,
    pub scanned_files: usize,
    pub ignored: Vec<IgnoredContextFile>,
}

/// Scan `workspace_root` and report files excluded from context previews along
/// with their exact exclusion reason (`.gitignore`, `.ottoignore`, secret file
/// patterns, symlinks, binary files, size limits) (OT-07.21).
///
/// Uses `ignore::gitignore::GitignoreBuilder` — the same Git-compliant ignore
/// engine used by `repomap.rs` context collection — so last-match-wins
/// precedence, `!negation` re-inclusion, root-anchored `/path` rules, and
/// nested `.gitignore` / `.ottoignore` files match real context collection.
pub fn scan_ignored_context_files(
    workspace_id: &str,
    workspace_root: &Path,
    max_file_bytes: usize,
) -> IgnoredFilesReport {
    let mut report = IgnoredFilesReport {
        workspace_id: workspace_id.to_string(),
        scanned_files: 0,
        ignored: Vec::new(),
    };
    if !workspace_root.is_dir() {
        return report;
    }

    let root_gitignore = build_gitignore(workspace_root, ".gitignore");
    let root_ottoignore = build_gitignore(workspace_root, ".ottoignore");

    fn walk(
        workspace_id: &str,
        root: &Path,
        dir: &Path,
        max_file_bytes: usize,
        gitignores: &mut Vec<Gitignore>,
        ottoignores: &mut Vec<Gitignore>,
        report: &mut IgnoredFilesReport,
    ) {
        // Load nested `.gitignore` / `.ottoignore` in subdirectories so nested
        // directory rules and negations apply with Git precedence.
        let pushed_git = if dir != root {
            if let Some(gi) = build_gitignore(dir, ".gitignore") {
                gitignores.push(gi);
                true
            } else {
                false
            }
        } else {
            false
        };
        let pushed_otto = if dir != root {
            if let Some(oi) = build_gitignore(dir, ".ottoignore") {
                ottoignores.push(oi);
                true
            } else {
                false
            }
        } else {
            false
        };

        let Ok(entries) = fs::read_dir(dir) else {
            if pushed_git {
                gitignores.pop();
            }
            if pushed_otto {
                ottoignores.pop();
            }
            return;
        };
        let mut sorted: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        sorted.sort();

        for path in sorted {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();

            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                report.scanned_files += 1;
                report.ignored.push(IgnoredContextFile {
                    workspace_id: workspace_id.to_string(),
                    path: rel_str,
                    reason: ExclusionReason::Symlink,
                    detail: "Symlinks are excluded from context assembly to prevent traversal outside the workspace".to_string(),
                    matched_rule: Some("symlink-policy".to_string()),
                    byte_size: None,
                });
                continue;
            }
            if file_name == ".git" {
                report.ignored.push(IgnoredContextFile {
                    workspace_id: workspace_id.to_string(),
                    path: rel_str,
                    reason: ExclusionReason::HiddenVcsDir,
                    detail: "Version control metadata directory is never injected into context"
                        .to_string(),
                    matched_rule: Some(".git".to_string()),
                    byte_size: None,
                });
                continue;
            }

            if let Some(rule) = matched_ignore_stack(&path, meta.is_dir(), ottoignores) {
                report.scanned_files += 1;
                report.ignored.push(IgnoredContextFile {
                    workspace_id: workspace_id.to_string(),
                    path: rel_str,
                    reason: ExclusionReason::OttoIgnored,
                    detail: format!("Excluded by .ottoignore rule `{rule}`"),
                    matched_rule: Some(rule),
                    byte_size: meta.is_file().then_some(meta.len()),
                });
                continue;
            }

            if let Some(rule) = matched_ignore_stack(&path, meta.is_dir(), gitignores) {
                report.scanned_files += 1;
                report.ignored.push(IgnoredContextFile {
                    workspace_id: workspace_id.to_string(),
                    path: rel_str,
                    reason: ExclusionReason::GitIgnored,
                    detail: format!("Excluded by .gitignore rule `{rule}`"),
                    matched_rule: Some(rule),
                    byte_size: meta.is_file().then_some(meta.len()),
                });
                continue;
            }

            if meta.is_dir() {
                walk(
                    workspace_id,
                    root,
                    &path,
                    max_file_bytes,
                    gitignores,
                    ottoignores,
                    report,
                );
                continue;
            }

            if !meta.is_file() {
                continue;
            }
            report.scanned_files += 1;

            if let Some(pattern) = matches_secret_file_pattern(&rel_str, file_name) {
                report.ignored.push(IgnoredContextFile {
                    workspace_id: workspace_id.to_string(),
                    path: rel_str,
                    reason: ExclusionReason::SecretPattern,
                    detail: format!(
                        "Excluded by secret-file protection (`{pattern}`) so credentials never enter context"
                    ),
                    matched_rule: Some(pattern.to_string()),
                    byte_size: Some(meta.len()),
                });
                continue;
            }

            if meta.len() as usize > max_file_bytes {
                report.ignored.push(IgnoredContextFile {
                    workspace_id: workspace_id.to_string(),
                    path: rel_str,
                    reason: ExclusionReason::SizeLimit,
                    detail: format!(
                        "File size ({} bytes) exceeds context scan cap ({max_file_bytes} bytes)",
                        meta.len()
                    ),
                    matched_rule: Some(format!("max_bytes={max_file_bytes}")),
                    byte_size: Some(meta.len()),
                });
                continue;
            }

            if is_likely_binary(&path) {
                report.ignored.push(IgnoredContextFile {
                    workspace_id: workspace_id.to_string(),
                    path: rel_str,
                    reason: ExclusionReason::BinaryFile,
                    detail: "Binary content (NUL bytes) cannot be injected as text context"
                        .to_string(),
                    matched_rule: Some("binary-sniff".to_string()),
                    byte_size: Some(meta.len()),
                });
            }
        }

        if pushed_git {
            gitignores.pop();
        }
        if pushed_otto {
            ottoignores.pop();
        }
    }

    let mut gitignores = Vec::new();
    if let Some(gi) = root_gitignore {
        gitignores.push(gi);
    }
    let mut ottoignores = Vec::new();
    if let Some(oi) = root_ottoignore {
        ottoignores.push(oi);
    }
    walk(
        workspace_id,
        workspace_root,
        workspace_root,
        max_file_bytes,
        &mut gitignores,
        &mut ottoignores,
        &mut report,
    );
    report
}

fn build_gitignore(dir: &Path, filename: &str) -> Option<Gitignore> {
    let ignore_path = dir.join(filename);
    if !ignore_path.is_file() {
        return None;
    }
    let mut builder = GitignoreBuilder::new(dir);
    let _ = builder.add(&ignore_path);
    builder.build().ok()
}

/// Evaluate a stack of outer-to-inner ignore matchers (most specific directory
/// wins, respecting `!negation` whitelists and `/root` anchoring).
fn matched_ignore_stack(path: &Path, is_dir: bool, stack: &[Gitignore]) -> Option<String> {
    for matcher in stack.iter().rev() {
        match matcher.matched(path, is_dir) {
            ignore::Match::Ignore(glob) => return Some(glob.original().to_string()),
            ignore::Match::Whitelist(_) => return None,
            ignore::Match::None => continue,
        }
    }
    None
}

fn matches_secret_file_pattern(rel_path: &str, file_name: &str) -> Option<&'static str> {
    let lower = file_name.to_ascii_lowercase();
    let rel_lower = rel_path.to_ascii_lowercase();
    if lower == ".env" || lower.starts_with(".env.") {
        return Some(".env*");
    }
    for (suffix, label) in [
        (".pem", "*.pem"),
        (".key", "*.key"),
        (".p12", "*.p12"),
        (".pfx", "*.pfx"),
        ("id_rsa", "id_rsa"),
        ("id_ed25519", "id_ed25519"),
        ("credentials.json", "credentials.json"),
    ] {
        if lower.ends_with(suffix) || rel_lower.ends_with(suffix) {
            return Some(label);
        }
    }
    None
}

fn is_likely_binary(path: &Path) -> bool {
    use std::io::Read as _;
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 512];
    let Ok(n) = file.read(&mut buf) else {
        return false;
    };
    buf[..n].contains(&0)
}

// ---------------------------------------------------------------------------
// OT-07.24: Estimate the cost of injecting a large file repeatedly
// ---------------------------------------------------------------------------

/// Severity rating for repeated-injection token/cost impact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostSeverity {
    Low,
    Moderate,
    High,
    Critical,
}

/// Parameters for estimating repeated file injection cost (OT-07.24).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepeatedInjectionCostInput {
    pub workspace_id: String,
    pub file_path: String,
    pub byte_size: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sample: Option<String>,
    pub turns_per_session: usize,
    pub sessions_per_week: usize,
    /// Input token rate in USD per 1,000,000 tokens (e.g. `3.0` for Sonnet).
    pub input_price_per_million_usd: f64,
    /// Prompt-cache read multiplier for turns 2..N (e.g. `0.10` = 90% discount).
    pub cache_read_multiplier: f64,
    /// Fraction of repeat turns that hit prompt cache (`0.0..=1.0`).
    pub cache_hit_rate: f64,
}

/// Detailed repeated-injection token & cost estimate (OT-07.24).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepeatedInjectionCostEstimate {
    pub workspace_id: String,
    pub file_path: String,
    pub tokens_per_injection: usize,
    pub uncached_tokens_per_session: usize,
    pub effective_billed_tokens_per_session: f64,
    pub estimated_session_cost_usd: f64,
    pub estimated_weekly_cost_usd: f64,
    pub estimated_monthly_cost_usd: f64,
    pub uncached_weekly_cost_usd: f64,
    pub severity: CostSeverity,
    pub recommendation: String,
}

/// Estimate per-session, weekly, and monthly cost of repeatedly injecting a
/// large file across agent turns (OT-07.24).
pub fn estimate_repeated_injection_cost(
    input: &RepeatedInjectionCostInput,
) -> RepeatedInjectionCostEstimate {
    let tokens_per_injection = match input.content_sample.as_deref() {
        Some(sample) if !sample.is_empty() => {
            let sample_tokens = estimate_tokens(sample);
            if input.byte_size > sample.len() && !sample.is_empty() {
                let ratio = input.byte_size as f64 / sample.len() as f64;
                ((sample_tokens as f64) * ratio).ceil() as usize
            } else {
                sample_tokens
            }
        }
        _ => input.byte_size.div_ceil(4),
    };

    let turns = input.turns_per_session.max(1);
    let sessions = input.sessions_per_week.max(1);
    let price = if input.input_price_per_million_usd.is_finite() {
        input.input_price_per_million_usd.max(0.0)
    } else {
        0.0
    };
    let cache_mult = if input.cache_read_multiplier.is_finite() {
        input.cache_read_multiplier.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let hit_rate = if input.cache_hit_rate.is_finite() {
        input.cache_hit_rate.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let uncached_tokens_per_session = tokens_per_injection.saturating_mul(turns);
    // Turn 1 pays full uncached input rate; turns 2..N pay blended cached/uncached rate.
    let repeat_turns = turns.saturating_sub(1) as f64;
    let repeat_factor = (hit_rate * cache_mult) + ((1.0 - hit_rate) * 1.0);
    let effective_billed_tokens_per_session =
        (tokens_per_injection as f64) * (1.0 + repeat_turns * repeat_factor);

    let per_token_usd = price / 1_000_000.0;
    let estimated_session_cost_usd = round_usd(effective_billed_tokens_per_session * per_token_usd);
    let estimated_weekly_cost_usd = round_usd(estimated_session_cost_usd * sessions as f64);
    let estimated_monthly_cost_usd = round_usd(estimated_weekly_cost_usd * 4.33);
    let uncached_weekly_cost_usd =
        round_usd((uncached_tokens_per_session as f64) * (sessions as f64) * per_token_usd);

    let (severity, recommendation) = if tokens_per_injection >= 12_000
        || estimated_weekly_cost_usd >= 15.0
    {
        (
            CostSeverity::Critical,
            format!(
                "`{}` adds ~{} tokens every turn; convert to a path-only reference or extract a concise summary.",
                input.file_path, tokens_per_injection
            ),
        )
    } else if tokens_per_injection >= 4_000 || estimated_weekly_cost_usd >= 4.0 {
        (
            CostSeverity::High,
            format!(
                "`{}` is expensive to inject repeatedly (~{} tokens/turn); consider one-turn omission or summarizing key sections.",
                input.file_path, tokens_per_injection
            ),
        )
    } else if tokens_per_injection >= 1_000 || estimated_weekly_cost_usd >= 1.0 {
        (
            CostSeverity::Moderate,
            format!(
                "`{}` contributes moderate repeat token load (~{} tokens/turn); monitor if turn counts grow.",
                input.file_path, tokens_per_injection
            ),
        )
    } else {
        (
            CostSeverity::Low,
            format!(
                "`{}` has low repeated-injection cost (~{} tokens/turn).",
                input.file_path, tokens_per_injection
            ),
        )
    };

    RepeatedInjectionCostEstimate {
        workspace_id: input.workspace_id.clone(),
        file_path: input.file_path.clone(),
        tokens_per_injection,
        uncached_tokens_per_session,
        effective_billed_tokens_per_session,
        estimated_session_cost_usd,
        estimated_weekly_cost_usd,
        estimated_monthly_cost_usd,
        uncached_weekly_cost_usd,
        severity,
        recommendation,
    }
}

fn round_usd(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

// ---------------------------------------------------------------------------
// OT-07.25: Detect context drift between child and parent agents
// ---------------------------------------------------------------------------

/// Severity of context drift between a parent agent and its spawned child.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftSeverity {
    None,
    Minor,
    Major,
    CrossProjectViolation,
}

/// Snapshot of the context state active inside one parent or child agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentContextFingerprint {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<String>,
    pub workspace_id: String,
    pub cwd: String,
    pub provider: String,
    pub context_version: i64,
    pub bundle_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soul: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    pub decisions_hash: String,
    #[serde(default)]
    pub memory_ids: Vec<String>,
    pub captured_at: DateTime<Utc>,
}

/// Capture an [`AgentContextFingerprint`] from real launch inputs so parent
/// and child sessions can be compared after refresh (OT-07.25).
#[allow(clippy::too_many_arguments)]
pub fn capture_agent_context_fingerprint(
    agent_id: &str,
    parent_agent_id: Option<String>,
    workspace_id: &str,
    cwd: &str,
    provider: &str,
    cfg: &WorkspaceContextConfig,
    library: &Library,
    instructions_md: &str,
    memory_ids: Vec<String>,
) -> AgentContextFingerprint {
    let skills: Vec<String> = materialize::active_skills_for(library, cfg)
        .into_iter()
        .map(|s| s.name)
        .collect();
    let soul = materialize::active_soul_for(library, cfg);
    let decisions_hash = content_fingerprint(&format!(
        "{}\n---\n{}\n---\n{}",
        cfg.decisions_md.trim(),
        cfg.repo_rules_md.trim(),
        cfg.extra_context_md.trim()
    ));
    AgentContextFingerprint {
        agent_id: agent_id.to_string(),
        parent_agent_id,
        workspace_id: workspace_id.to_string(),
        cwd: cwd.to_string(),
        provider: provider.to_string(),
        context_version: cfg.context_version,
        bundle_hash: content_fingerprint(instructions_md),
        soul,
        skills,
        decisions_hash,
        memory_ids,
        captured_at: Utc::now(),
    }
}

fn agent_fingerprints_dir(base_ctx_root: &Path, viewer: Option<&str>) -> Option<PathBuf> {
    let scope = match viewer.map(str::trim).filter(|s| !s.is_empty()) {
        Some(uid) => {
            let safe_u = otto_core::paths::safe_component(uid)?;
            base_ctx_root.join("users").join(safe_u)
        }
        None => base_ctx_root.join("shared"),
    };
    Some(scope.join("agent-fingerprints"))
}

/// Persist an agent launch snapshot to disk scoped to `viewer` (or `shared`)
/// so parent/child drift checks survive refresh (OT-07.25).
pub fn persist_agent_fingerprint(
    base_ctx_root: &Path,
    viewer: Option<&str>,
    fp: &AgentContextFingerprint,
) -> std::io::Result<PathBuf> {
    let Some(dir) = agent_fingerprints_dir(base_ctx_root, viewer) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid viewer scope",
        ));
    };
    let Some(safe_id) = otto_core::paths::safe_component(&fp.agent_id) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid agent_id",
        ));
    };
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{safe_id}.json"));
    let body = serde_json::to_string_pretty(fp)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, body)?;
    fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Load a persisted agent launch snapshot for `agent_id` visible to `viewer`
/// (checking the viewer's own namespace first, then `shared`).
pub fn load_agent_fingerprint(
    base_ctx_root: &Path,
    viewer: Option<&str>,
    agent_id: &str,
) -> Option<AgentContextFingerprint> {
    let safe_id = otto_core::paths::safe_component(agent_id)?;
    let mut dirs = Vec::new();
    if let Some(d) = agent_fingerprints_dir(base_ctx_root, viewer) {
        dirs.push(d);
    }
    if viewer.is_some() {
        if let Some(shared) = agent_fingerprints_dir(base_ctx_root, None) {
            dirs.push(shared);
        }
    }
    for dir in dirs {
        let path = dir.join(format!("{safe_id}.json"));
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(fp) = serde_json::from_str::<AgentContextFingerprint>(&raw) {
                return Some(fp);
            }
        }
    }
    None
}

/// List all persisted launch snapshots belonging to `workspace_id` visible to
/// `viewer`, ordered newest-first (OT-07.25).
pub fn list_workspace_agent_fingerprints(
    base_ctx_root: &Path,
    viewer: Option<&str>,
    workspace_id: &str,
) -> Vec<AgentContextFingerprint> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut dirs = Vec::new();
    if let Some(d) = agent_fingerprints_dir(base_ctx_root, viewer) {
        dirs.push(d);
    }
    if viewer.is_some() {
        if let Some(shared) = agent_fingerprints_dir(base_ctx_root, None) {
            dirs.push(shared);
        }
    }
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(fp) = serde_json::from_str::<AgentContextFingerprint>(&raw) {
                    if fp.workspace_id == workspace_id && seen.insert(fp.agent_id.clone()) {
                        out.push(fp);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| {
        b.captured_at
            .cmp(&a.captured_at)
            .then_with(|| a.agent_id.cmp(&b.agent_id))
    });
    out
}

/// One specific aspect where a child agent drifted from its parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextDriftItem {
    pub field: String,
    pub parent_value: String,
    pub child_value: String,
    pub detail: String,
}

/// Result of comparing a child agent's context against its parent agent
/// (OT-07.25).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextDriftReport {
    pub workspace_id: String,
    pub parent_agent_id: String,
    pub child_agent_id: String,
    pub drifted: bool,
    pub cross_workspace_mismatch: bool,
    pub version_lag: i64,
    pub severity: DriftSeverity,
    pub differences: Vec<ContextDriftItem>,
    pub recommended_action: String,
}

/// Detect context drift between a parent agent and a child agent (OT-07.25).
/// Identifies cross-project boundary violations, stale `context_version`,
/// divergent decisions, soul mismatches, skill set drift, and memory divergence.
pub fn detect_parent_child_drift(
    parent: &AgentContextFingerprint,
    child: &AgentContextFingerprint,
) -> ContextDriftReport {
    let mut differences = Vec::new();
    let mut severity = DriftSeverity::None;

    let cross_workspace_mismatch = parent.workspace_id != child.workspace_id;
    if cross_workspace_mismatch {
        severity = DriftSeverity::CrossProjectViolation;
        differences.push(ContextDriftItem {
            field: "workspace_id".to_string(),
            parent_value: parent.workspace_id.clone(),
            child_value: child.workspace_id.clone(),
            detail: format!(
                "Child agent `{}` is bound to workspace `{}` instead of parent workspace `{}`",
                child.agent_id, child.workspace_id, parent.workspace_id
            ),
        });
    }

    let version_lag = parent.context_version - child.context_version;
    if version_lag != 0 {
        severity = severity.max(DriftSeverity::Major);
        differences.push(ContextDriftItem {
            field: "context_version".to_string(),
            parent_value: format!("v{}", parent.context_version),
            child_value: format!("v{}", child.context_version),
            detail: if version_lag > 0 {
                format!(
                    "Child context v{} lags parent v{} by {} revision(s)",
                    child.context_version, parent.context_version, version_lag
                )
            } else {
                format!(
                    "Child context v{} is ahead of parent v{} by {} revision(s)",
                    child.context_version, parent.context_version, -version_lag
                )
            },
        });
    }

    if parent.decisions_hash != child.decisions_hash {
        severity = severity.max(DriftSeverity::Major);
        differences.push(ContextDriftItem {
            field: "decisions_hash".to_string(),
            parent_value: parent.decisions_hash.clone(),
            child_value: child.decisions_hash.clone(),
            detail: "Shared workspace decisions diverged between parent and child agents"
                .to_string(),
        });
    }

    if parent.soul != child.soul {
        severity = severity.max(DriftSeverity::Major);
        differences.push(ContextDriftItem {
            field: "soul".to_string(),
            parent_value: parent.soul.clone().unwrap_or_else(|| "(none)".to_string()),
            child_value: child.soul.clone().unwrap_or_else(|| "(none)".to_string()),
            detail: "Active soul/persona differs between parent and child".to_string(),
        });
    }

    let parent_skills: BTreeSet<&str> = parent.skills.iter().map(String::as_str).collect();
    let child_skills: BTreeSet<&str> = child.skills.iter().map(String::as_str).collect();
    if parent_skills != child_skills {
        severity = severity.max(DriftSeverity::Minor);
        let missing: Vec<&str> = parent_skills.difference(&child_skills).copied().collect();
        let extra: Vec<&str> = child_skills.difference(&parent_skills).copied().collect();
        differences.push(ContextDriftItem {
            field: "skills".to_string(),
            parent_value: parent_skills.into_iter().collect::<Vec<_>>().join(", "),
            child_value: child_skills.into_iter().collect::<Vec<_>>().join(", "),
            detail: format!(
                "Skill set mismatch (missing on child: [{}]; extra on child: [{}])",
                missing.join(", "),
                extra.join(", ")
            ),
        });
    }

    let parent_mems: BTreeSet<&str> = parent.memory_ids.iter().map(String::as_str).collect();
    let child_mems: BTreeSet<&str> = child.memory_ids.iter().map(String::as_str).collect();
    if parent_mems != child_mems {
        severity = severity.max(DriftSeverity::Minor);
        let missing: Vec<&str> = parent_mems.difference(&child_mems).copied().collect();
        let extra: Vec<&str> = child_mems.difference(&parent_mems).copied().collect();
        differences.push(ContextDriftItem {
            field: "memory_ids".to_string(),
            parent_value: format!("{} memories", parent.memory_ids.len()),
            child_value: format!("{} memories", child.memory_ids.len()),
            detail: format!(
                "Recalled memory sets differ (missing on child: [{}]; extra on child: [{}])",
                missing.join(", "),
                extra.join(", ")
            ),
        });
    }

    if parent.bundle_hash != child.bundle_hash
        && differences.is_empty()
        && parent.provider == child.provider
    {
        severity = severity.max(DriftSeverity::Minor);
        differences.push(ContextDriftItem {
            field: "bundle_hash".to_string(),
            parent_value: parent.bundle_hash.clone(),
            child_value: child.bundle_hash.clone(),
            detail: "Materialized bundle hash changed since child agent launched".to_string(),
        });
    }

    let drifted = !differences.is_empty();
    let recommended_action = match severity {
        DriftSeverity::None => "Parent and child contexts are aligned.".to_string(),
        DriftSeverity::Minor => {
            "Review skill/memory differences before merging child outputs.".to_string()
        }
        DriftSeverity::Major => {
            "Send a reviewed decision delta update or re-provision the child bundle.".to_string()
        }
        DriftSeverity::CrossProjectViolation => {
            "Stop child agent immediately: child workspace boundary does not match parent workspace."
                .to_string()
        }
    };

    ContextDriftReport {
        workspace_id: parent.workspace_id.clone(),
        parent_agent_id: parent.agent_id.clone(),
        child_agent_id: child.agent_id.clone(),
        drifted,
        cross_workspace_mismatch,
        version_lag,
        severity,
        differences,
        recommended_action,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_library() -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path().to_path_buf());
        lib.put_soul(
            "calm-staff",
            "Be concise, verify everything, never fabricate.",
        )
        .unwrap();
        lib.put_skill(
            "release-ops",
            "---\ndescription: Release workflow\n---\n- Always run integration tests before tagging a release.\n- Keep changelogs sorted chronologically.\n",
        )
        .unwrap();
        lib.put_skill(
            "ci-hygiene",
            "---\ndescription: CI guardrails\n---\n- Always run integration tests before tagging a release.\n- Never bypass pre-commit hooks.\n",
        )
        .unwrap();
        (dir, lib)
    }

    fn overlapping_projects() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let alpha = root.path().join("project-alpha");
        let beta = root.path().join("project-beta");
        fs::create_dir_all(alpha.join("src")).unwrap();
        fs::create_dir_all(alpha.join("docs")).unwrap();
        fs::create_dir_all(beta.join("src")).unwrap();
        fs::create_dir_all(beta.join("docs")).unwrap();

        // Overlapping filenames across both projects with distinct content.
        fs::write(
            alpha.join("src/config.ts"),
            "export const PROJECT = 'alpha';\n",
        )
        .unwrap();
        fs::write(
            beta.join("src/config.ts"),
            "export const PROJECT = 'beta';\n",
        )
        .unwrap();
        fs::write(
            alpha.join("docs/arch.md"),
            "# Alpha Architecture\nUse Rust.\n",
        )
        .unwrap();
        fs::write(
            beta.join("docs/arch.md"),
            "# Beta Architecture\nUse TypeScript.\n",
        )
        .unwrap();
        (root, alpha, beta)
    }

    #[test]
    fn ot_07_04_and_05_side_by_side_order_and_section_tokens_preserve_project_boundaries() {
        let (_lib_dir, lib) = test_library();
        let (_proj_dir, alpha, beta) = overlapping_projects();
        let ctx_root = tempfile::tempdir().unwrap();

        let cfg_alpha = WorkspaceContextConfig {
            soul: Some("calm-staff".into()),
            skills: Some(vec!["release-ops".into()]),
            decisions_md: "Alpha: deploy only via blue/green.".into(),
            references: vec!["src/config.ts".into(), "docs/arch.md".into()],
            context_version: 2,
            include_memory: false,
            ..Default::default()
        };
        let cfg_beta = WorkspaceContextConfig {
            soul: Some("calm-staff".into()),
            skills: Some(vec!["ci-hygiene".into()]),
            decisions_md: "Beta: deploy via canary ring.".into(),
            references: vec!["src/config.ts".into(), "docs/arch.md".into()],
            context_version: 5,
            include_memory: false,
            ..Default::default()
        };

        let cmp_alpha = preview_providers_side_by_side(
            "ws-alpha",
            &lib,
            &cfg_alpha,
            &alpha.to_string_lossy(),
            "claude",
            "codex",
            ctx_root.path(),
            None,
            Some(3), // alpha v2 is stale vs v3
        );
        let cmp_beta = preview_providers_side_by_side(
            "ws-beta",
            &lib,
            &cfg_beta,
            &beta.to_string_lossy(),
            "claude",
            "codex",
            ctx_root.path(),
            None,
            Some(5), // beta is current
        );

        assert_eq!(cmp_alpha.workspace_id, "ws-alpha");
        assert_eq!(cmp_beta.workspace_id, "ws-beta");
        assert_ne!(cmp_alpha.left.bundle_hash, cmp_beta.left.bundle_hash);
        // Claude has native_skills + claude_hooks; Codex has skills_index.
        assert!(cmp_alpha
            .differences
            .iter()
            .any(|d| d.section_id == "skills_index" || d.section_id == "native_skills"));
        assert!(cmp_alpha
            .left
            .items
            .iter()
            .all(|i| i.stale || i.section_id == "claude_hooks"));
        assert!(cmp_beta.left.items.iter().all(|i| !i.stale));

        // OT-07.05: Section token breakdown sums cleanly.
        let breakdown = workspace_section_token_breakdown(
            "ws-alpha",
            &lib,
            &cfg_alpha,
            &alpha.to_string_lossy(),
            "codex",
            ctx_root.path(),
            None,
            1_000,
        );
        assert!(breakdown.total_tokens > 0);
        let sum: usize = breakdown.sections.iter().map(|s| s.estimated_tokens).sum();
        assert_eq!(sum, breakdown.total_tokens);
        assert!(breakdown
            .sections
            .iter()
            .any(|s| s.section_id == "skills_index"));
    }

    #[test]
    fn ot_07_06_reserves_configurable_minimum_for_user_request() {
        let sections = vec![
            ContextSection {
                id: "soul".into(),
                label: "Soul".into(),
                category: "core".into(),
                origin: "soul".into(),
                scope: "global".into(),
                optional: false,
                priority: 1,
                markdown: "## Soul\n\nFollow engineering rigor.".into(),
            },
            ContextSection {
                id: "workspace_decisions".into(),
                label: "Workspace decisions".into(),
                category: "decisions".into(),
                origin: "decisions_md".into(),
                scope: "workspace".into(),
                optional: false,
                priority: 2,
                markdown: "## Workspace decisions\n\nNever break API contracts.".into(),
            },
            ContextSection {
                id: "repo_map".into(),
                label: "Repo Map".into(),
                category: "background".into(),
                origin: "repomap".into(),
                scope: "workspace".into(),
                optional: true,
                priority: 9,
                markdown: format!("## Repo Map\n\n{}", "fn symbol_alpha() {}\n".repeat(120)),
            },
        ];

        let plan = apply_request_budget_reservation(
            &sections,
            RequestBudgetReservation {
                context_window_tokens: 1_000,
                min_user_request_tokens: 600,
                response_headroom_tokens: 300,
            },
        );
        assert_eq!(plan.max_context_tokens, 100);
        assert!(plan.used_context_tokens <= 100);
        assert!(plan.remaining_for_user_request_tokens >= 600);
        assert!(
            plan.dropped_sections.contains(&"repo_map".to_string())
                || plan.trimmed_sections.contains(&"repo_map".to_string())
        );
        assert!(plan.rendered_block.contains("## Soul"));
        assert!(plan.rendered_block.contains("## Workspace decisions"));
    }

    #[test]
    fn ot_07_09_and_10_flags_missing_vault_docs_and_path_only_contributions() {
        let (_root, alpha, _beta) = overlapping_projects();
        let vault = tempfile::tempdir().unwrap();
        fs::write(vault.path().join("Existing.md"), "# Existing Vault Note\n").unwrap();

        let cfg = WorkspaceContextConfig {
            references: vec![
                "vault://Existing".into(),
                "vault://MissingRunbook".into(),
                "[[Ghost Architecture]]".into(),
                "src/config.ts".into(),
            ],
            artifacts: vec!["dist/report.json".into()],
            ..Default::default()
        };

        let audit = audit_vault_references("ws-alpha", &cfg, &alpha, Some(vault.path()));
        assert!(audit.iter().any(
            |a| a.reference == "vault://Existing" && a.status == ReferenceAuditStatus::Present
        ));
        assert!(audit.iter().any(|a| a.reference == "vault://MissingRunbook"
            && a.status == ReferenceAuditStatus::MissingVaultDoc));
        assert!(audit.iter().any(|a| a.reference == "[[Ghost Architecture]]"
            && a.status == ReferenceAuditStatus::MissingVaultDoc));

        let contributions = classify_reference_contributions(
            "ws-alpha",
            &cfg,
            "codex",
            &HashMap::new(),
            materialize::MAX_CODEX_INLINE_BYTES + 128,
        );
        assert!(contributions
            .iter()
            .any(|c| c.reference == "src/config.ts" && c.path_only));
        assert!(contributions
            .iter()
            .any(|c| c.reference == "CONTEXT.md" && c.path_only));
    }

    #[test]
    fn ot_07_13_highlights_identical_rules_across_installed_skills() {
        let (_dir, lib) = test_library();
        let skills = lib.list_skills();
        let report = detect_duplicate_skill_rules(&skills, &lib);
        assert_eq!(report.duplicates.len(), 1);
        assert!(report.duplicates[0]
            .display_rule
            .contains("Always run integration tests before tagging a release"));
        assert_eq!(report.duplicates[0].occurrences.len(), 2);
        assert!(report.total_redundant_tokens > 0);
    }

    #[test]
    fn ot_07_15_one_turn_omission_applies_once_and_protects_required_sections() {
        let reg = OneTurnOmissionRegistry::new();
        let (rec, rejected) = reg.schedule(
            "ws-alpha",
            "sess-1",
            &["references".into(), "repo_map".into(), "soul".into()],
            "alice",
        );
        assert_eq!(rec.omitted_sections, vec!["references", "repo_map"]);
        assert_eq!(rejected, vec!["soul"]);

        // First turn consumes the omission.
        let turn1 = reg.consume("ws-alpha", "sess-1").expect("pending turn 1");
        assert_eq!(turn1, vec!["references", "repo_map"]);

        // Second turn automatically restores optional background documents.
        assert!(reg.consume("ws-alpha", "sess-1").is_none());
    }

    #[test]
    fn ot_07_16_compares_materialized_context_to_last_launched_bundle() {
        let bundle_dir = tempfile::tempdir().unwrap();
        let launched = capture_launched_bundle(
            "ws-alpha",
            "claude",
            "/repos/alpha",
            bundle_dir.path(),
            1,
            "## Soul\n\nCalm.\n\n## Workspace decisions\n\nUse SQLite.",
        );
        let cmp = compare_with_launched_bundle(
            "ws-alpha",
            "claude",
            2,
            "## Soul\n\nCalm.\n\n## Workspace decisions\n\nUse Postgres.\n\n## Repo Rules\n\nNo unwrap.",
            Some(&launched),
        );
        assert!(cmp.has_previous_launch);
        assert!(cmp.changed);
        assert!(cmp.stale_since_launch);
        assert_eq!(cmp.added_sections, vec!["Repo Rules"]);
        assert_eq!(cmp.modified_sections.len(), 1);
        assert_eq!(cmp.modified_sections[0].heading, "Workspace decisions");
    }

    #[test]
    fn ot_07_17_identifies_provider_adapters_that_skipped_requested_context() {
        let (_dir, lib) = test_library();
        let cfg = WorkspaceContextConfig {
            soul: Some("calm-staff".into()),
            skills: Some(vec!["release-ops".into()]),
            include_memory: true,
            include_repo_map: true,
            repo_rules_md: "Never force-push.".into(),
            ..Default::default()
        };
        let diags = diagnose_skipped_provider_context(
            "ws-alpha",
            &lib,
            &cfg,
            &[
                "claude".into(),
                "gemini".into(),
                "agy".into(),
                "shell".into(),
            ],
            false,
            true,
            1024,
        );
        let gemini = diags.iter().find(|d| d.provider == "gemini").unwrap();
        assert!(gemini.skipped_entirely);
        assert!(gemini.skipped_items.iter().any(|i| i.item_kind == "soul"));
        assert!(gemini.skipped_items.iter().any(|i| i.item_kind == "skills"));

        let agy = diags.iter().find(|d| d.provider == "agy").unwrap();
        assert!(agy.skipped_entirely);

        let claude = diags.iter().find(|d| d.provider == "claude").unwrap();
        assert!(!claude.skipped_entirely);
        assert!(claude.skipped_items.is_empty());
    }

    #[test]
    fn ot_07_18_tracks_last_successful_read_and_survives_refresh_with_project_isolation() {
        let (_root, alpha, beta) = overlapping_projects();
        let ledger = ReferenceReadLedger::new();
        let rec_a = ledger
            .record_read_from_disk("ws-alpha", &alpha, "src/config.ts")
            .expect("read alpha config");
        let rec_b = ledger
            .record_read_from_disk("ws-beta", &beta, "src/config.ts")
            .expect("read beta config");
        assert_ne!(rec_a.content_hash, rec_b.content_hash);

        let persist = tempfile::tempdir().unwrap();
        let alpha_state = persist.path().join("alpha-reads.json");
        ledger
            .save_workspace_to_disk("ws-alpha", &alpha_state)
            .unwrap();

        // Mutate alpha's file after persistence, then reload into a fresh ledger (simulating refresh).
        fs::write(
            alpha.join("src/config.ts"),
            "export const PROJECT = 'alpha-v2';\n",
        )
        .unwrap();
        let reloaded = ReferenceReadLedger::new();
        assert_eq!(
            reloaded
                .load_workspace_from_disk("ws-alpha", &alpha_state)
                .unwrap(),
            1
        );
        // Beta must NOT appear in alpha's persisted ledger.
        assert_eq!(
            reloaded.inspect("ws-beta", &beta, "src/config.ts").status,
            ReferenceReadStatus::NeverRead
        );
        let alpha_status = reloaded.inspect("ws-alpha", &alpha, "src/config.ts");
        assert_eq!(
            alpha_status.status,
            ReferenceReadStatus::StaleContentChanged
        );
        assert_ne!(
            alpha_status.current_hash.as_deref(),
            Some(alpha_status.content_hash.as_str())
        );
    }

    #[test]
    fn ot_07_21_exposes_ignored_files_with_exact_exclusion_reasons() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".gitignore"), "target/\n*.log\n").unwrap();
        fs::write(dir.path().join(".ottoignore"), "generated/\n").unwrap();
        fs::create_dir_all(dir.path().join("target")).unwrap();
        fs::create_dir_all(dir.path().join("generated")).unwrap();
        fs::write(dir.path().join("debug.log"), "noisy log\n").unwrap();
        fs::write(dir.path().join(".env.local"), "API_KEY=secret\n").unwrap();
        fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        fs::write(dir.path().join("big.txt"), "x".repeat(2048)).unwrap();
        fs::write(dir.path().join("src.rs"), "fn main() {}\n").unwrap();

        let report = scan_ignored_context_files("ws-alpha", dir.path(), 1024);
        assert!(report
            .ignored
            .iter()
            .any(|f| f.path == "debug.log" && f.reason == ExclusionReason::GitIgnored));
        assert!(report
            .ignored
            .iter()
            .any(|f| f.path == "generated" && f.reason == ExclusionReason::OttoIgnored));
        assert!(report
            .ignored
            .iter()
            .any(|f| f.path == ".env.local" && f.reason == ExclusionReason::SecretPattern));
        assert!(report
            .ignored
            .iter()
            .any(|f| f.path == "blob.bin" && f.reason == ExclusionReason::BinaryFile));
        assert!(report
            .ignored
            .iter()
            .any(|f| f.path == "big.txt" && f.reason == ExclusionReason::SizeLimit));
    }

    #[test]
    fn ot_07_24_estimates_repeated_large_file_injection_cost() {
        let est = estimate_repeated_injection_cost(&RepeatedInjectionCostInput {
            workspace_id: "ws-alpha".into(),
            file_path: "docs/monolith-spec.md".into(),
            byte_size: 80_000,
            content_sample: None,
            turns_per_session: 25,
            sessions_per_week: 20,
            input_price_per_million_usd: 3.0,
            cache_read_multiplier: 0.1,
            cache_hit_rate: 0.8,
        });
        assert_eq!(est.tokens_per_injection, 20_000);
        assert_eq!(est.uncached_tokens_per_session, 500_000);
        assert!(est.estimated_weekly_cost_usd > 0.0);
        assert!(est.uncached_weekly_cost_usd > est.estimated_weekly_cost_usd);
        assert_eq!(est.severity, CostSeverity::Critical);
    }

    #[test]
    fn ot_07_25_detects_parent_child_context_drift_and_cross_project_violation() {
        let now = Utc::now();
        let parent = AgentContextFingerprint {
            agent_id: "parent-1".into(),
            parent_agent_id: None,
            workspace_id: "ws-alpha".into(),
            cwd: "/repos/alpha".into(),
            provider: "claude".into(),
            context_version: 4,
            bundle_hash: "aaaa".into(),
            soul: Some("calm-staff".into()),
            skills: vec!["release-ops".into(), "ci-hygiene".into()],
            decisions_hash: "dec-v4".into(),
            memory_ids: vec!["m1".into(), "m2".into()],
            captured_at: now,
        };
        let stale_child = AgentContextFingerprint {
            agent_id: "child-1".into(),
            parent_agent_id: Some("parent-1".into()),
            context_version: 2,
            decisions_hash: "dec-v2".into(),
            skills: vec!["release-ops".into()],
            ..parent.clone()
        };
        let drift = detect_parent_child_drift(&parent, &stale_child);
        assert!(drift.drifted);
        assert!(!drift.cross_workspace_mismatch);
        assert_eq!(drift.version_lag, 2);
        assert_eq!(drift.severity, DriftSeverity::Major);

        let wrong_project_child = AgentContextFingerprint {
            agent_id: "child-2".into(),
            workspace_id: "ws-beta".into(),
            ..parent.clone()
        };
        let violation = detect_parent_child_drift(&parent, &wrong_project_child);
        assert!(violation.cross_workspace_mismatch);
        assert_eq!(violation.severity, DriftSeverity::CrossProjectViolation);
    }

    #[test]
    fn ot_07_04_and_05_line_cap_marks_omitted_sections_and_hashes_delivered_plan() {
        let (_dir, lib) = test_library();
        let (_root, alpha, _beta) = overlapping_projects();
        let ctx_root = tempfile::tempdir().unwrap();
        let huge_extra = (0..1_100)
            .map(|i| format!("Line {i}: extra context detail."))
            .collect::<Vec<_>>()
            .join("\n");
        let cfg = WorkspaceContextConfig {
            context_version: 1,
            extra_context_md: huge_extra,
            references: vec!["src/config.ts".into()],
            include_memory: false,
            ..Default::default()
        };
        let preview = materialize::preview(
            &lib,
            &cfg,
            &alpha.to_string_lossy(),
            "claude",
            ctx_root.path(),
        );
        let order = preview_provider_instruction_order(
            "ws-alpha",
            &lib,
            &cfg,
            &alpha.to_string_lossy(),
            "claude",
            ctx_root.path(),
            None,
            None,
            Some(2),
        );
        // References section falls past the 1000-line cap -> MUST be marked included: false!
        let ref_item = order
            .items
            .iter()
            .find(|i| i.section_id == "references")
            .unwrap();
        assert!(!ref_item.included);
        assert_eq!(ref_item.line_count, 0);
        // Hash & line count MUST match the actual delivered plan!
        assert_eq!(
            order.bundle_hash,
            content_fingerprint(&preview.generated_instructions)
        );
        assert!(order.total_lines <= materialize::MAX_CONTEXT_LINES);
        // Comparing v1 against expected v2 marks included items stale.
        let extra_item = order
            .items
            .iter()
            .find(|i| i.section_id == "extra_context")
            .unwrap();
        assert!(extra_item.stale);

        // OT-07.05: Token breakdown honors the same line cap and marks truncated sections.
        let breakdown = workspace_section_token_breakdown(
            "ws-alpha",
            &lib,
            &cfg,
            &alpha.to_string_lossy(),
            "claude",
            ctx_root.path(),
            None,
            10_000,
        );
        let ref_usage = breakdown
            .sections
            .iter()
            .find(|s| s.section_id == "references")
            .unwrap();
        assert!(ref_usage.truncated);
        assert_eq!(ref_usage.estimated_tokens, 0);
        let sum: usize = breakdown.sections.iter().map(|s| s.estimated_tokens).sum();
        assert_eq!(sum, breakdown.total_tokens);
    }

    #[test]
    fn ot_07_13_retains_three_word_imperative_duplicate_with_both_line_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path().join("lib"));
        lib.create_skill(
            "release-a",
            "ops",
            "Release A",
            Some("# Release A\n\n## Rules\n\n- Never publish automatically.\nSee docs.\n"),
        )
        .unwrap();
        lib.create_skill(
            "release-b",
            "ops",
            "Release B",
            Some("# Release B\n\nIntro line\n\nAnother note\n\n## Safety\n\n- Never publish automatically.\nSee docs.\n"),
        )
        .unwrap();
        let skills = lib.list_skills();
        let report = detect_duplicate_skill_rules(&skills, &lib);
        assert_eq!(report.duplicates.len(), 1);
        assert_eq!(
            report.duplicates[0].normalized_rule,
            "never publish automatically"
        );
        let lines: Vec<(&str, usize)> = report.duplicates[0]
            .occurrences
            .iter()
            .map(|o| (o.skill_name.as_str(), o.line))
            .collect();
        assert!(lines.contains(&("release-a", 5)), "lines: {lines:?}");
        assert!(lines.contains(&("release-b", 9)), "lines: {lines:?}");
    }

    #[test]
    fn ot_07_21_gitignore_honors_negation_and_root_anchoring() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".gitignore"), "*.log\n!keep.log\n/build/\n").unwrap();
        fs::write(dir.path().join("debug.log"), "noise\n").unwrap();
        fs::write(dir.path().join("keep.log"), "important\n").unwrap();
        fs::create_dir_all(dir.path().join("build")).unwrap();
        fs::write(dir.path().join("build/out.txt"), "artifact\n").unwrap();
        fs::create_dir_all(dir.path().join("src/build")).unwrap();
        fs::write(
            dir.path().join("src/build/file.ts"),
            "export const x = 1;\n",
        )
        .unwrap();

        let report = scan_ignored_context_files("ws-alpha", dir.path(), 4096);
        // debug.log ignored by *.log
        assert!(report
            .ignored
            .iter()
            .any(|f| f.path == "debug.log" && f.reason == ExclusionReason::GitIgnored));
        // keep.log re-included by !keep.log -> MUST NOT be reported ignored!
        assert!(
            !report.ignored.iter().any(|f| f.path == "keep.log"),
            "keep.log should be re-included by !keep.log: {:?}",
            report.ignored
        );
        // Root-anchored /build/ ignores top-level build
        assert!(report
            .ignored
            .iter()
            .any(|f| f.path == "build" && f.reason == ExclusionReason::GitIgnored));
        // Nested src/build/file.ts MUST NOT be ignored by root-anchored /build/
        assert!(
            !report
                .ignored
                .iter()
                .any(|f| f.path.starts_with("src/build")),
            "nested src/build should not match root-anchored /build/: {:?}",
            report.ignored
        );
    }

    #[test]
    fn ot_07_15_consume_if_matching_preserves_replacement_omission_scheduled_mid_turn() {
        let reg = OneTurnOmissionRegistry::new();
        let (first, _) = reg.schedule("ws-1", "sess-race", &["references".into()], "alice");
        assert!(first.revision >= 1);

        // Turn 1 stages revision 1 before sending.
        let (staged_rev, staged_secs) = reg.peek_staged("ws-1", "sess-race").unwrap();
        assert_eq!(staged_rev, first.revision);
        assert_eq!(staged_secs, vec!["references"]);

        // While turn 1 is in-flight, user schedules a replacement omission (revision 2).
        let (second, _) = reg.schedule("ws-1", "sess-race", &["repo_map".into()], "alice");
        assert!(second.revision > first.revision);

        // Turn 1 finishes and attempts revision-guarded commit for revision 1:
        // MUST NOT consume revision 2!
        assert_eq!(
            reg.consume_if_matching("ws-1", "sess-race", staged_rev),
            None
        );
        let still_pending = reg.peek("ws-1", "sess-race").expect("revision 2 preserved");
        assert_eq!(still_pending.revision, second.revision);
        assert_eq!(still_pending.omitted_sections, vec!["repo_map"]);

        // Turn 2 commits revision 2 cleanly and consumes it once.
        assert_eq!(
            reg.consume_if_matching("ws-1", "sess-race", second.revision),
            Some(vec!["repo_map".to_string()])
        );
        assert!(reg.peek("ws-1", "sess-race").is_none());
    }
}
