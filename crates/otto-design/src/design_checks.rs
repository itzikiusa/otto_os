//! Design Hall typography, accessibility contrast, brand-divergence audit,
//! translated-label overflow, component spec export, and offline preview
//! preflight checks (OT-34.09, OT-34.10, OT-34.11, OT-34.13, OT-34.14,
//! OT-34.15).

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};

use crate::brand::contrast::{level as contrast_level, ratio as contrast_ratio};
use crate::brand::doc::{normalize_hex, BrandModel};
use crate::http::DesignCtx;
use crate::site::export::PinnedRef;

// ---------------------------------------------------------------------------
// OT-34.09 — Preview missing fonts and their actual fallback metrics
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontMetrics {
    pub family: String,
    pub avg_char_width_em: f64,
    pub x_height_em: f64,
    pub cap_height_em: f64,
    pub ascent_em: f64,
    pub descent_em: f64,
    pub line_height_em: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontFallbackFinding {
    pub role: String,
    pub declared_stack: String,
    pub primary_family: String,
    pub primary_available: bool,
    pub resolved_fallback: String,
    pub primary_metrics: FontMetrics,
    pub fallback_metrics: FontMetrics,
    pub width_delta_pct: f64,
    pub x_height_delta_pct: f64,
    pub line_height_delta_pct: f64,
    pub reflow_risk: String,
    pub css_size_adjust_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontFallbackReport {
    pub version_seq: Option<i64>,
    pub missing_count: usize,
    pub findings: Vec<FontFallbackFinding>,
}

/// Built-in normalized metrics table (em units) for common brand & system fonts.
pub fn known_font_metrics(family: &str) -> FontMetrics {
    let key = family
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase();
    match key.as_str() {
        "inter" => FontMetrics {
            family: "Inter".into(),
            avg_char_width_em: 0.515,
            x_height_em: 0.545,
            cap_height_em: 0.727,
            ascent_em: 0.969,
            descent_em: 0.242,
            line_height_em: 1.211,
        },
        "sf pro" | "sf pro text" | "-apple-system" | "system-ui" => FontMetrics {
            family: "SF Pro".into(),
            avg_char_width_em: 0.502,
            x_height_em: 0.525,
            cap_height_em: 0.705,
            ascent_em: 0.952,
            descent_em: 0.241,
            line_height_em: 1.193,
        },
        "helvetica neue" | "helvetica" => FontMetrics {
            family: "Helvetica Neue".into(),
            avg_char_width_em: 0.518,
            x_height_em: 0.517,
            cap_height_em: 0.714,
            ascent_em: 0.952,
            descent_em: 0.213,
            line_height_em: 1.165,
        },
        "arial" | "sans-serif" => FontMetrics {
            family: "Arial".into(),
            avg_char_width_em: 0.522,
            x_height_em: 0.519,
            cap_height_em: 0.716,
            ascent_em: 0.905,
            descent_em: 0.212,
            line_height_em: 1.150,
        },
        "playfair display" => FontMetrics {
            family: "Playfair Display".into(),
            avg_char_width_em: 0.468,
            x_height_em: 0.482,
            cap_height_em: 0.708,
            ascent_em: 1.082,
            descent_em: 0.251,
            line_height_em: 1.333,
        },
        "georgia" | "serif" => FontMetrics {
            family: "Georgia".into(),
            avg_char_width_em: 0.538,
            x_height_em: 0.481,
            cap_height_em: 0.693,
            ascent_em: 0.917,
            descent_em: 0.219,
            line_height_em: 1.136,
        },
        "jetbrains mono" => FontMetrics {
            family: "JetBrains Mono".into(),
            avg_char_width_em: 0.600,
            x_height_em: 0.550,
            cap_height_em: 0.730,
            ascent_em: 1.020,
            descent_em: 0.300,
            line_height_em: 1.320,
        },
        "menlo" | "monospace" | "ui-monospace" => FontMetrics {
            family: "Menlo".into(),
            avg_char_width_em: 0.602,
            x_height_em: 0.547,
            cap_height_em: 0.729,
            ascent_em: 0.928,
            descent_em: 0.236,
            line_height_em: 1.164,
        },
        _ => FontMetrics {
            family: family.trim().trim_matches(|c| c == '"' || c == '\'').into(),
            avg_char_width_em: 0.500,
            x_height_em: 0.520,
            cap_height_em: 0.710,
            ascent_em: 0.940,
            descent_em: 0.230,
            line_height_em: 1.200,
        },
    }
}

/// Analyze declared CSS font stacks against `available_fonts`, returning which
/// primary fonts are missing, the actual resolved fallback, metric deltas, and
/// CSS `size-adjust` compensation.
pub fn analyze_font_fallbacks(
    stacks: &[(&str, &str)],
    available_fonts: &[&str],
    version_seq: Option<i64>,
) -> FontFallbackReport {
    let available: HashSet<String> = available_fonts
        .iter()
        .map(|f| f.trim().to_ascii_lowercase())
        .collect();

    let mut findings = Vec::with_capacity(stacks.len());
    let mut missing_count = 0usize;

    for (role, stack) in stacks {
        let families: Vec<String> = stack
            .split(',')
            .map(|part| {
                part.trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_string()
            })
            .filter(|s| !s.is_empty())
            .collect();
        let primary = families
            .first()
            .cloned()
            .unwrap_or_else(|| "sans-serif".to_string());
        let primary_available = is_generic_or_available(&primary, &available);

        let resolved = families
            .iter()
            .find(|f| is_generic_or_available(f, &available))
            .cloned()
            .unwrap_or_else(|| "Arial".to_string());

        if !primary_available {
            missing_count += 1;
        }

        let pm = known_font_metrics(&primary);
        let fm = known_font_metrics(&resolved);

        let width_delta_pct = pct_delta(fm.avg_char_width_em, pm.avg_char_width_em);
        let x_height_delta_pct = pct_delta(fm.x_height_em, pm.x_height_em);
        let line_height_delta_pct = pct_delta(fm.line_height_em, pm.line_height_em);
        let css_size_adjust_pct = if fm.avg_char_width_em > 0.0 {
            round1((pm.avg_char_width_em / fm.avg_char_width_em) * 100.0)
        } else {
            100.0
        };

        let max_abs_delta = width_delta_pct
            .abs()
            .max(line_height_delta_pct.abs())
            .max(x_height_delta_pct.abs());
        let reflow_risk = if primary_available {
            "none"
        } else if max_abs_delta >= 10.0 {
            "high"
        } else if max_abs_delta >= 4.0 {
            "medium"
        } else {
            "low"
        };

        findings.push(FontFallbackFinding {
            role: (*role).to_string(),
            declared_stack: (*stack).to_string(),
            primary_family: primary,
            primary_available,
            resolved_fallback: fm.family.clone(),
            primary_metrics: pm,
            fallback_metrics: fm,
            width_delta_pct,
            x_height_delta_pct,
            line_height_delta_pct,
            reflow_risk: reflow_risk.to_string(),
            css_size_adjust_pct,
        });
    }

    FontFallbackReport {
        version_seq,
        missing_count,
        findings,
    }
}

fn is_generic_or_available(family: &str, available: &HashSet<String>) -> bool {
    let lower = family.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "sans-serif" | "serif" | "monospace" | "system-ui" | "-apple-system" | "ui-monospace"
    ) || available.contains(&lower)
}

// ---------------------------------------------------------------------------
// OT-34.10 — Validate contrast for every interactive state in a component
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InteractiveStateSpec {
    /// `default` | `hover` | `active` | `focus` | `disabled` | `selected`.
    pub state: String,
    pub fg_hex: String,
    pub bg_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_ring_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adjacent_surface_hex: Option<String>,
    #[serde(default)]
    pub large_text: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateContrastResult {
    pub state: String,
    pub text_ratio: f64,
    pub text_level: String,
    pub text_required: f64,
    pub text_passes: bool,
    pub focus_ring_ratio: Option<f64>,
    pub focus_ring_passes: Option<bool>,
    pub passes: bool,
    pub issue: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentContrastReport {
    pub component: String,
    pub version_seq: Option<i64>,
    pub all_states_pass: bool,
    pub failing_states: Vec<String>,
    pub states: Vec<StateContrastResult>,
}

/// Validate WCAG 2.1 contrast across every interactive state of a component.
/// Checks text contrast (4.5:1 AA normal, 3.0:1 AA large) and focus ring /
/// non-text UI contrast (3.0:1 against adjacent surface) when present.
pub fn validate_component_state_contrast(
    component: &str,
    version_seq: Option<i64>,
    specs: &[InteractiveStateSpec],
) -> ComponentContrastReport {
    let mut results = Vec::with_capacity(specs.len());
    let mut failing = Vec::new();

    for spec in specs {
        let is_disabled = spec.state.eq_ignore_ascii_case("disabled");
        let text_required = if is_disabled || spec.large_text {
            3.0
        } else {
            4.5
        };
        let text_ratio = contrast_ratio(&spec.fg_hex, &spec.bg_hex).unwrap_or(1.0);
        let text_level = contrast_level(text_ratio).to_string();
        let text_passes = text_ratio >= text_required;

        let (focus_ring_ratio, focus_ring_passes) = match (
            spec.focus_ring_hex.as_deref(),
            spec.adjacent_surface_hex.as_deref(),
        ) {
            (Some(ring), Some(surface)) => {
                let r = contrast_ratio(ring, surface).unwrap_or(1.0);
                (Some(r), Some(r >= 3.0))
            }
            _ => (None, None),
        };

        let passes = text_passes && focus_ring_passes.unwrap_or(true);
        let issue = if !text_passes {
            Some(format!(
                "{} state text contrast {:.2}:1 is below {:.1}:1 ({} on {})",
                spec.state, text_ratio, text_required, spec.fg_hex, spec.bg_hex
            ))
        } else if focus_ring_passes == Some(false) {
            Some(format!(
                "{} state focus ring contrast {:.2}:1 is below 3.0:1",
                spec.state,
                focus_ring_ratio.unwrap_or(1.0)
            ))
        } else {
            None
        };

        if !passes {
            failing.push(spec.state.clone());
        }

        results.push(StateContrastResult {
            state: spec.state.clone(),
            text_ratio,
            text_level,
            text_required,
            text_passes,
            focus_ring_ratio,
            focus_ring_passes,
            passes,
            issue,
        });
    }

    ComponentContrastReport {
        component: component.to_string(),
        version_seq,
        all_states_pass: failing.is_empty(),
        failing_states: failing,
        states: results,
    }
}

// ---------------------------------------------------------------------------
// OT-34.11 — Find hardcoded colors diverging from the active brand kit
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardcodedColorFinding {
    pub line: usize,
    pub raw_value: String,
    pub normalized_hex: String,
    /// `exact_token_match` | `near_token_match` | `divergent`.
    pub classification: String,
    pub nearest_token: Option<String>,
    pub nearest_token_hex: Option<String>,
    pub rgb_distance: Option<f64>,
    pub suggested_replacement: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardcodedColorAudit {
    pub brand_name: String,
    pub version_seq: Option<i64>,
    pub total_hardcoded: usize,
    pub divergent_count: usize,
    pub findings: Vec<HardcodedColorFinding>,
}

/// Scan CSS/HTML/SVG/JSON text for hardcoded hex colors and compare them
/// against the active brand kit palette.
pub fn find_hardcoded_diverging_colors(
    source: &str,
    brand: &BrandModel,
    version_seq: Option<i64>,
) -> HardcodedColorAudit {
    let mut findings = Vec::new();
    let mut divergent_count = 0usize;

    for (idx, line) in source.lines().enumerate() {
        let line_no = idx + 1;
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'#' {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                }
                let raw = &line[start..i];
                let hex_len = raw.len().saturating_sub(1);
                if !matches!(hex_len, 3 | 6 | 8) {
                    continue;
                }
                let Some(norm) = normalize_hex(raw) else {
                    continue;
                };
                let (classification, nearest_tok, nearest_hex, dist) =
                    classify_against_brand(&norm, brand);
                if classification == "divergent" {
                    divergent_count += 1;
                }
                let suggested_replacement = nearest_tok
                    .as_ref()
                    .map(|tok| format!("var(--brand-color-{tok})"));
                findings.push(HardcodedColorFinding {
                    line: line_no,
                    raw_value: raw.to_string(),
                    normalized_hex: norm,
                    classification: classification.to_string(),
                    nearest_token: nearest_tok,
                    nearest_token_hex: nearest_hex,
                    rgb_distance: dist,
                    suggested_replacement,
                });
            } else {
                i += 1;
            }
        }
    }

    HardcodedColorAudit {
        brand_name: brand.name.clone(),
        version_seq,
        total_hardcoded: findings.len(),
        divergent_count,
        findings,
    }
}

fn classify_against_brand(
    norm_hex: &str,
    brand: &BrandModel,
) -> (&'static str, Option<String>, Option<String>, Option<f64>) {
    let target_rgb = parse_rgb(norm_hex);
    let mut best: Option<(String, String, f64)> = None;
    for tok in &brand.colors {
        if tok.hex.eq_ignore_ascii_case(norm_hex) {
            return (
                "exact_token_match",
                Some(tok.name.clone()),
                Some(tok.hex.clone()),
                Some(0.0),
            );
        }
        if let (Some(a), Some(b)) = (target_rgb, parse_rgb(&tok.hex)) {
            let d = rgb_distance(a, b);
            if best.as_ref().is_none_or(|(_, _, prev)| d < *prev) {
                best = Some((tok.name.clone(), tok.hex.clone(), d));
            }
        }
    }
    match best {
        Some((name, hex, dist)) if dist <= 28.0 => (
            "near_token_match",
            Some(name),
            Some(hex),
            Some(round1(dist)),
        ),
        Some((name, hex, dist)) => ("divergent", Some(name), Some(hex), Some(round1(dist))),
        None => ("divergent", None, None, None),
    }
}

fn parse_rgb(norm_hex: &str) -> Option<(f64, f64, f64)> {
    let h = norm_hex.strip_prefix('#')?;
    if h.len() < 6 {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()? as f64;
    let g = u8::from_str_radix(&h[2..4], 16).ok()? as f64;
    let b = u8::from_str_radix(&h[4..6], 16).ok()? as f64;
    Some((r, g, b))
}

fn rgb_distance(a: (f64, f64, f64), b: (f64, f64, f64)) -> f64 {
    let dr = a.0 - b.0;
    let dg = a.1 - b.1;
    let db = a.2 - b.2;
    (dr * dr + dg * dg + db * db).sqrt()
}

// ---------------------------------------------------------------------------
// OT-34.13 — Flag layouts that clip translated button labels
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ButtonLayoutSpec {
    pub id: String,
    pub label: String,
    pub container_width_px: f64,
    pub padding_inline_px: f64,
    pub icon_width_px: f64,
    pub font_size_px: f64,
    #[serde(default)]
    pub allow_wrap: bool,
    /// Optional explicit translations keyed by locale code (e.g. `"de"`).
    #[serde(default)]
    pub translations: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocaleButtonClipFinding {
    pub button_id: String,
    pub locale: String,
    pub rtl: bool,
    pub translated_label: String,
    pub estimated_text_width_px: f64,
    pub available_width_px: f64,
    pub overflow_px: f64,
    pub clipped: bool,
    pub recommended_min_width_px: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ButtonClipReport {
    pub version_seq: Option<i64>,
    pub clipped_count: usize,
    pub findings: Vec<LocaleButtonClipFinding>,
}

/// Evaluate button containers across target locales (e.g. `["de", "fr", "fi", "ar"]`)
/// and flag layouts that clip translated labels.
pub fn flag_clipped_translated_buttons(
    buttons: &[ButtonLayoutSpec],
    locales: &[&str],
    version_seq: Option<i64>,
) -> ButtonClipReport {
    let mut findings = Vec::new();
    let mut clipped_count = 0usize;

    for btn in buttons {
        let available =
            (btn.container_width_px - btn.padding_inline_px - btn.icon_width_px).max(0.0);
        for locale in locales {
            let loc = locale.to_ascii_lowercase();
            let rtl = matches!(loc.as_str(), "ar" | "he" | "fa" | "ur");
            let factor = locale_expansion_factor(&loc);
            let translated = btn
                .translations
                .get(&loc)
                .cloned()
                .unwrap_or_else(|| btn.label.clone());
            let effective_chars = if btn.translations.contains_key(&loc) {
                translated.chars().count() as f64
            } else {
                (btn.label.chars().count() as f64) * factor
            };
            let estimated_text_width = round1(effective_chars * btn.font_size_px * 0.56);
            let overflow = if btn.allow_wrap {
                0.0
            } else {
                round1((estimated_text_width - available).max(0.0))
            };
            let clipped = overflow > 0.0;
            if clipped {
                clipped_count += 1;
            }
            let recommended_min_width =
                round1(estimated_text_width + btn.padding_inline_px + btn.icon_width_px + 8.0);
            findings.push(LocaleButtonClipFinding {
                button_id: btn.id.clone(),
                locale: loc,
                rtl,
                translated_label: translated,
                estimated_text_width_px: estimated_text_width,
                available_width_px: round1(available),
                overflow_px: overflow,
                clipped,
                recommended_min_width_px: recommended_min_width,
            });
        }
    }

    ButtonClipReport {
        version_seq,
        clipped_count,
        findings,
    }
}

fn locale_expansion_factor(locale: &str) -> f64 {
    match locale {
        "de" => 1.35,
        "fi" => 1.40,
        "fr" | "es" | "pt" => 1.25,
        "ar" | "he" => 1.20,
        "ja" | "zh" | "ko" => 1.15,
        _ => 1.0,
    }
}

// ---------------------------------------------------------------------------
// OT-34.14 — Export spacing and typography values for a selected component
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentSpecInput {
    pub component_id: String,
    pub component_name: String,
    pub version_seq: Option<i64>,
    pub padding_block_px: f64,
    pub padding_inline_px: f64,
    pub margin_block_px: f64,
    pub margin_inline_px: f64,
    pub gap_px: f64,
    pub radius_px: f64,
    pub font_family: String,
    pub font_size_px: f64,
    pub font_weight: u16,
    pub line_height_px: f64,
    pub letter_spacing_em: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentSpecExport {
    pub component_id: String,
    pub component_name: String,
    pub version_seq: Option<i64>,
    pub css: String,
    pub design_tokens_json: String,
}

/// Export logical CSS spacing and typography values alongside W3C Design Tokens
/// JSON for a selected component.
pub fn export_component_spacing_and_typography(input: &ComponentSpecInput) -> ComponentSpecExport {
    let slug = sanitize_slug(&input.component_name);
    let ver_comment = input
        .version_seq
        .map(|s| format!(" (v{s})"))
        .unwrap_or_default();
    let css = format!(
        "/* Component spec: {name}{ver_comment} */\n\
         .{slug} {{\n\
           padding-block: {pb}px;\n\
           padding-inline: {pi}px;\n\
           margin-block: {mb}px;\n\
           margin-inline: {mi}px;\n\
           gap: {gap}px;\n\
           border-radius: {rad}px;\n\
           font-family: {ff};\n\
           font-size: {fs}px;\n\
           font-weight: {fw};\n\
           line-height: {lh}px;\n\
           letter-spacing: {ls}em;\n\
         }}\n",
        name = input.component_name,
        pb = input.padding_block_px,
        pi = input.padding_inline_px,
        mb = input.margin_block_px,
        mi = input.margin_inline_px,
        gap = input.gap_px,
        rad = input.radius_px,
        ff = input.font_family,
        fs = input.font_size_px,
        fw = input.font_weight,
        lh = input.line_height_px,
        ls = input.letter_spacing_em,
    );

    let tokens = serde_json::json!({
        "component": {
            "id": input.component_id,
            "name": input.component_name,
            "version_seq": input.version_seq,
        },
        "spacing": {
            "paddingBlock": { "$type": "dimension", "$value": format!("{}px", input.padding_block_px) },
            "paddingInline": { "$type": "dimension", "$value": format!("{}px", input.padding_inline_px) },
            "marginBlock": { "$type": "dimension", "$value": format!("{}px", input.margin_block_px) },
            "marginInline": { "$type": "dimension", "$value": format!("{}px", input.margin_inline_px) },
            "gap": { "$type": "dimension", "$value": format!("{}px", input.gap_px) },
            "borderRadius": { "$type": "dimension", "$value": format!("{}px", input.radius_px) },
        },
        "typography": {
            "fontFamily": { "$type": "fontFamily", "$value": input.font_family },
            "fontSize": { "$type": "dimension", "$value": format!("{}px", input.font_size_px) },
            "fontWeight": { "$type": "fontWeight", "$value": input.font_weight },
            "lineHeight": { "$type": "dimension", "$value": format!("{}px", input.line_height_px) },
            "letterSpacing": { "$type": "dimension", "$value": format!("{}em", input.letter_spacing_em) },
        }
    });
    let design_tokens_json = serde_json::to_string_pretty(&tokens).unwrap_or_default();

    ComponentSpecExport {
        component_id: input.component_id.clone(),
        component_name: input.component_name.clone(),
        version_seq: input.version_seq,
        css,
        design_tokens_json,
    }
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "component".to_string()
    } else {
        trimmed.to_string()
    }
}

// ---------------------------------------------------------------------------
// OT-34.15 — Show missing linked assets before creating an offline preview
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingAssetFinding {
    pub role: String,
    pub uri: String,
    pub artifact_id: String,
    pub title: String,
    pub policy: String,
    pub remediation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflinePreviewPreflight {
    pub site_version_seq: Option<i64>,
    pub total_linked_assets: usize,
    pub resolved_assets: usize,
    pub missing_assets: Vec<MissingAssetFinding>,
    pub ready_for_offline: bool,
    pub summary: String,
}

/// Inspect a site export's pinned references BEFORE building an offline preview
/// or ZIP so every missing linked asset is surfaced cleanly up front.
pub fn preflight_offline_preview(
    site_version_seq: Option<i64>,
    pinned: &[PinnedRef],
) -> OfflinePreviewPreflight {
    let linked: Vec<&PinnedRef> = pinned.iter().filter(|r| r.role != "site").collect();
    let total_linked_assets = linked.len();
    let mut missing_assets = Vec::new();
    let mut resolved_assets = 0usize;

    for r in linked {
        if r.missing {
            let remediation = match r.role.as_str() {
                "brand" => "Relink an accessible Brand Kit or approve a version before exporting.",
                "embed" => "Restore or relink the missing 3D embed artifact before creating the offline preview.",
                "image" => "Re-upload or relink the missing image asset so offline HTML has no broken images.",
                _ => "Relink or remove the missing asset reference before creating the offline preview.",
            };
            missing_assets.push(MissingAssetFinding {
                role: r.role.clone(),
                uri: r.uri.clone(),
                artifact_id: r.artifact_id.clone(),
                title: r.title.clone(),
                policy: r.policy.clone(),
                remediation: remediation.to_string(),
            });
        } else {
            resolved_assets += 1;
        }
    }

    let ready_for_offline = missing_assets.is_empty();
    let summary = if ready_for_offline {
        format!("All {total_linked_assets} linked asset(s) resolved and ready for offline preview.")
    } else {
        format!(
            "{} of {total_linked_assets} linked asset(s) missing — resolve before creating an offline preview.",
            missing_assets.len()
        )
    };

    OfflinePreviewPreflight {
        site_version_seq,
        total_linked_assets,
        resolved_assets,
        missing_assets,
        ready_for_offline,
        summary,
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn pct_delta(actual: f64, expected: f64) -> f64 {
    if expected <= 0.0 {
        return 0.0;
    }
    round1(((actual - expected) / expected) * 100.0)
}

// ---------------------------------------------------------------------------
// REST routes (OT-34.09 .. OT-34.14)
// ---------------------------------------------------------------------------

struct CheckErr(Error);

impl From<Error> for CheckErr {
    fn from(e: Error) -> Self {
        Self(e)
    }
}

impl IntoResponse for CheckErr {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(crate::mirror::problem(&self.0))).into_response()
    }
}

type CheckResult<T> = std::result::Result<T, CheckErr>;

#[derive(Deserialize)]
struct CheckIdPath {
    id: Id,
}

#[derive(Deserialize)]
struct FontCheckReq {
    stacks: Vec<(String, String)>,
    available_fonts: Vec<String>,
    #[serde(default)]
    version_seq: Option<i64>,
}

#[derive(Deserialize)]
struct ContrastCheckReq {
    component: String,
    specs: Vec<InteractiveStateSpec>,
    #[serde(default)]
    version_seq: Option<i64>,
}

#[derive(Deserialize)]
struct ColorAuditReq {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    brand_kit_id: Option<Id>,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Deserialize)]
struct ButtonClipReq {
    buttons: Vec<ButtonLayoutSpec>,
    locales: Vec<String>,
    #[serde(default)]
    version_seq: Option<i64>,
}

/// Design-check routes merged into [`crate::http::router`].
pub fn routes() -> Router<Arc<dyn DesignCtx>> {
    Router::new()
        .route(
            "/design/artifacts/{id}/checks/fonts",
            post(check_fonts_route),
        )
        .route(
            "/design/artifacts/{id}/checks/contrast",
            post(check_contrast_route),
        )
        .route(
            "/design/artifacts/{id}/checks/colors",
            post(check_colors_route),
        )
        .route(
            "/design/artifacts/{id}/checks/i18n-clip",
            post(check_i18n_clip_route),
        )
        .route(
            "/design/artifacts/{id}/checks/component-spec",
            post(check_component_spec_route),
        )
}

async fn check_fonts_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(CheckIdPath { id }): Path<CheckIdPath>,
    Json(req): Json<FontCheckReq>,
) -> CheckResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let stack_refs: Vec<(&str, &str)> = req
        .stacks
        .iter()
        .map(|(r, s)| (r.as_str(), s.as_str()))
        .collect();
    let avail_refs: Vec<&str> = req.available_fonts.iter().map(String::as_str).collect();
    Ok(Json(analyze_font_fallbacks(
        &stack_refs,
        &avail_refs,
        req.version_seq.or(art.head_seq),
    ))
    .into_response())
}

async fn check_contrast_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(CheckIdPath { id }): Path<CheckIdPath>,
    Json(req): Json<ContrastCheckReq>,
) -> CheckResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(validate_component_state_contrast(
        &req.component,
        req.version_seq.or(art.head_seq),
        &req.specs,
    ))
    .into_response())
}

async fn check_colors_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(CheckIdPath { id }): Path<CheckIdPath>,
    Json(req): Json<ColorAuditReq>,
) -> CheckResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;

    let (source_text, seq) = match req.source {
        Some(src) => (src, art.head_seq),
        None => {
            let (v, bytes) = match req.version.as_deref() {
                Some(sel) => {
                    let ver = svc.resolve_version(&art, sel).await?;
                    let b = svc.version_bytes(&ver).await?;
                    (ver, b)
                }
                None => svc.head_content(&art).await?,
            };
            (String::from_utf8_lossy(&bytes).to_string(), Some(v.seq))
        }
    };

    // Locate the active brand kit: explicit id, project kit, or outgoing `uses_tokens` link.
    let kit_id = match req.brand_kit_id {
        Some(kid) => Some(kid),
        None => {
            let from_proj = match art.project_id.as_deref() {
                Some(pid) => svc
                    .store()
                    .get_project(pid)
                    .await?
                    .and_then(|p| p.brand_kit_id),
                None => None,
            };
            match from_proj {
                Some(kid) => Some(kid),
                None => svc
                    .store()
                    .links_out(&art.id)
                    .await?
                    .into_iter()
                    .find(|l| l.rel == "uses_tokens" && l.dst_kind == "artifact")
                    .map(|l| l.dst_id),
            }
        }
    };
    let Some(kid) = kit_id else {
        return Err(CheckErr(Error::NotFound(
            "no active brand kit linked to this artifact or project".into(),
        )));
    };
    let kit_art = svc.store().require_artifact(&kid).await?;
    ctx.roles()
        .check(&user, &kit_art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let (_, kit_bytes) = svc.head_content(&kit_art).await?;
    let kit_val: serde_json::Value = serde_json::from_slice(&kit_bytes)
        .map_err(|e| Error::Invalid(format!("brand kit is not valid JSON: {e}")))?;
    let brand = BrandModel::from_value(&kit_val);
    Ok(Json(find_hardcoded_diverging_colors(&source_text, &brand, seq)).into_response())
}

async fn check_i18n_clip_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(CheckIdPath { id }): Path<CheckIdPath>,
    Json(req): Json<ButtonClipReq>,
) -> CheckResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let loc_refs: Vec<&str> = req.locales.iter().map(String::as_str).collect();
    Ok(Json(flag_clipped_translated_buttons(
        &req.buttons,
        &loc_refs,
        req.version_seq.or(art.head_seq),
    ))
    .into_response())
}

async fn check_component_spec_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(CheckIdPath { id }): Path<CheckIdPath>,
    Json(mut req): Json<ComponentSpecInput>,
) -> CheckResult<Response> {
    let svc = ctx.design();
    let art = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &art.workspace_id, WorkspaceRole::Viewer)
        .await?;
    if req.version_seq.is_none() {
        req.version_seq = art.head_seq;
    }
    Ok(Json(export_component_spacing_and_typography(&req)).into_response())
}

// ---------------------------------------------------------------------------
// Unit tests (OT-34.09 .. OT-34.11, OT-34.13 .. OT-34.15)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brand::doc::ColorTok;

    #[test]
    fn ot_34_09_preview_missing_fonts_and_fallback_metrics() {
        let v1_stacks = [("display", "\"Playfair Display\", Georgia, serif")];
        let report_v1 = analyze_font_fallbacks(&v1_stacks, &["Georgia", "Arial"], Some(1));
        assert_eq!(report_v1.missing_count, 1);
        assert!(!report_v1.findings[0].primary_available);
        assert_eq!(report_v1.findings[0].resolved_fallback, "Georgia");
        assert_eq!(report_v1.findings[0].reflow_risk, "high");
        assert!(report_v1.findings[0].width_delta_pct > 10.0);

        // v2 installs Playfair Display -> no missing fonts.
        let report_v2 = analyze_font_fallbacks(
            &v1_stacks,
            &["Playfair Display", "Georgia", "Arial"],
            Some(2),
        );
        assert_eq!(report_v2.missing_count, 0);
        assert!(report_v2.findings[0].primary_available);
        assert_eq!(report_v2.findings[0].reflow_risk, "none");
    }

    #[test]
    fn ot_34_10_validate_contrast_every_interactive_state() {
        let states_v1 = vec![
            InteractiveStateSpec {
                state: "default".into(),
                fg_hex: "#FFFFFF".into(),
                bg_hex: "#4338CA".into(),
                focus_ring_hex: None,
                adjacent_surface_hex: None,
                large_text: false,
            },
            InteractiveStateSpec {
                state: "hover".into(),
                fg_hex: "#E5E7EB".into(),
                bg_hex: "#CBD5E1".into(), // fails contrast!
                focus_ring_hex: None,
                adjacent_surface_hex: None,
                large_text: false,
            },
            InteractiveStateSpec {
                state: "focus".into(),
                fg_hex: "#FFFFFF".into(),
                bg_hex: "#4338CA".into(),
                focus_ring_hex: Some("#E2E8F0".into()),
                adjacent_surface_hex: Some("#FFFFFF".into()), // low focus ring contrast!
                large_text: false,
            },
        ];
        let r_v1 = validate_component_state_contrast("PrimaryButton", Some(1), &states_v1);
        assert!(!r_v1.all_states_pass);
        assert_eq!(r_v1.failing_states, vec!["hover", "focus"]);

        // v2 fixes hover + focus ring.
        let mut states_v2 = states_v1.clone();
        states_v2[1].fg_hex = "#111827".into();
        states_v2[2].focus_ring_hex = Some("#1D4ED8".into());
        let r_v2 = validate_component_state_contrast("PrimaryButton", Some(2), &states_v2);
        assert!(r_v2.all_states_pass);
    }

    #[test]
    fn ot_34_11_find_hardcoded_colors_diverging_from_brand_kit() {
        let brand = BrandModel {
            name: "Acme".into(),
            colors: vec![
                ColorTok {
                    name: "primary".into(),
                    hex: "#5B3DF5".into(),
                    description: None,
                },
                ColorTok {
                    name: "ink".into(),
                    hex: "#111827".into(),
                    description: None,
                },
            ],
            ..BrandModel::default()
        };
        let v1_css = ".btn { background: #5B3DF5; color: #FF1188; }\n";
        let audit_v1 = find_hardcoded_diverging_colors(v1_css, &brand, Some(1));
        assert_eq!(audit_v1.total_hardcoded, 2);
        assert_eq!(audit_v1.divergent_count, 1);
        assert_eq!(audit_v1.findings[0].classification, "exact_token_match");
        assert_eq!(audit_v1.findings[1].classification, "divergent");
        assert_eq!(audit_v1.findings[1].normalized_hex, "#FF1188");
    }

    #[test]
    fn ot_34_13_flag_layouts_clipping_translated_buttons() {
        let mut translations = BTreeMap::new();
        translations.insert("de".into(), "Einstellungen speichern".into());
        let btn_v1 = ButtonLayoutSpec {
            id: "save-btn".into(),
            label: "Save".into(),
            container_width_px: 100.0,
            padding_inline_px: 24.0,
            icon_width_px: 16.0,
            font_size_px: 14.0,
            allow_wrap: false,
            translations: translations.clone(),
        };
        let r_v1 =
            flag_clipped_translated_buttons(std::slice::from_ref(&btn_v1), &["en", "de"], Some(1));
        assert_eq!(r_v1.clipped_count, 1);
        assert!(r_v1.findings[1].clipped);
        assert!(r_v1.findings[1].overflow_px > 0.0);

        // v2 widens container to recommended width -> passes.
        let mut btn_v2 = btn_v1;
        btn_v2.container_width_px = r_v1.findings[1].recommended_min_width_px;
        let r_v2 = flag_clipped_translated_buttons(&[btn_v2], &["en", "de"], Some(2));
        assert_eq!(r_v2.clipped_count, 0);
    }

    #[test]
    fn ot_34_14_export_component_spacing_and_typography() {
        let spec_v1 = ComponentSpecInput {
            component_id: "cmp-cta".into(),
            component_name: "Primary CTA".into(),
            version_seq: Some(1),
            padding_block_px: 10.0,
            padding_inline_px: 20.0,
            margin_block_px: 0.0,
            margin_inline_px: 0.0,
            gap_px: 8.0,
            radius_px: 10.0,
            font_family: "\"Inter\", sans-serif".into(),
            font_size_px: 14.0,
            font_weight: 600,
            line_height_px: 20.0,
            letter_spacing_em: 0.01,
        };
        let exported = export_component_spacing_and_typography(&spec_v1);
        assert!(exported.css.contains("padding-block: 10px;"));
        assert!(exported.css.contains("padding-inline: 20px;"));
        assert!(exported.css.contains("font-size: 14px;"));
        assert!(exported.design_tokens_json.contains("\"paddingInline\""));
    }

    #[test]
    fn ot_34_15_show_missing_linked_assets_before_offline_preview() {
        let pinned_v1 = vec![
            PinnedRef {
                role: "site".into(),
                uri: "otto://design/site-1@v1".into(),
                artifact_id: "site-1".into(),
                version_id: Some("v1".into()),
                seq: Some(1),
                title: "Launch Site".into(),
                policy: "pinned".into(),
                missing: false,
                poster_pinned: false,
                poster_blob: None,
            },
            PinnedRef {
                role: "image".into(),
                uri: "otto://design/hero-img@approved".into(),
                artifact_id: "hero-img".into(),
                version_id: None,
                seq: None,
                title: "Hero Illustration".into(),
                policy: "follow_approved".into(),
                missing: true,
                poster_pinned: false,
                poster_blob: None,
            },
        ];
        let pre = preflight_offline_preview(Some(1), &pinned_v1);
        assert!(!pre.ready_for_offline);
        assert_eq!(pre.total_linked_assets, 1);
        assert_eq!(pre.missing_assets.len(), 1);
        assert_eq!(pre.missing_assets[0].artifact_id, "hero-img");
    }
}
