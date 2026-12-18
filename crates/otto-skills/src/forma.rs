//! Embedded `forma-3d` skill used by Otto's Product 3D Studio and Story 3D
//! Design agent turns. Integrates external Forma (`wrong-nebula/forma`, invoked
//! strictly out-of-process via native `forma` CLI, `npx -y forma-3d@latest`, or
//! the `forma-3d-mcp` stdio MCP server) as the fast, high-accuracy, low-token
//! alternative alongside Blender.

use std::io;
use std::path::Path;

use crate::blender::{blender_skills_prompt_section, bundled_blender_skill_names};
use crate::{bundled_body, bundled_dir, replace_tree, seed_dir};

/// Bundled skill name for Otto's original Forma 3D workflow skill.
pub const FORMA_SKILL_NAME: &str = "forma-3d";

/// Materialize the embedded `forma-3d` skill package into `dir` under both:
///
/// - `<dir>/skills/forma-3d/` — provider-neutral path for explicit reads
/// - `<dir>/.claude/skills/forma-3d/` — Claude Code workspace skill auto-discovery
///
/// Atomic via `replace_tree`, so re-staging into a reused artifact turn
/// directory refreshes cleanly without `AlreadyExists` errors.
pub fn stage_forma_skill(dir: &Path) -> io::Result<bool> {
    let Some(skill_dir) = bundled_dir(FORMA_SKILL_NAME) else {
        return Ok(false);
    };
    replace_tree(&dir.join("skills").join(FORMA_SKILL_NAME), |tmp| {
        seed_dir(skill_dir, tmp)
    })?;
    replace_tree(
        &dir.join(".claude").join("skills").join(FORMA_SKILL_NAME),
        |tmp| seed_dir(skill_dir, tmp),
    )?;
    Ok(true)
}

/// Concise prompt section introducing Forma (`forma-3d`) as the fast,
/// high-accuracy, low-token pure-Rust headless 3D alternative alongside
/// Blender for Product 3D / Story 3D turns.
pub fn forma_skills_prompt_section() -> String {
    if bundled_body(FORMA_SKILL_NAME)
        .filter(|b| !b.trim().is_empty())
        .is_none()
    {
        return String::new();
    }
    "EMBEDDED FORMA 3D SKILL (staged in `./skills/forma-3d/SKILL.md` and `./.claude/skills/forma-3d/SKILL.md`):\n\
     For parametric, mechanical, hard-surface, product, and architectural 3D models, prefer **Forma** \
     (`forma-3d`) FIRST over Blender: it achieves higher geometric accuracy, watertight pass rates, and \
     volumetric IoU alongside ~17 ms eval, ~6–14 MB RAM, zero GPU, and 3.5–15× fewer tokens. Reserve \
     Blender (`blender-core`) for organic sculpting, character rigging/animation, or Cycles photoreal shading.\n\
     - Invoke native `forma` if on PATH (check `forma --version`; update or prefer `@latest` when newer features are needed), \
       otherwise run zero-install `npx -y forma-3d@latest` so Forma stays automatically up to date.\n\
     - Optional stdio MCP server: `npx -y -p forma-3d@latest forma-3d-mcp` (tools: `eval`, `inspect`, `tx`, `export`).\n\
     - Workflow: read `./skills/forma-3d/SKILL.md`, run `forma spec` (or `npx -y forma-3d@latest spec`) if needed, \
       then evaluate with `--strict --out model.glb --render preview.png --draw blueprint.svg script.forma`, \
       inspect `preview.png`, and deliver the verified `.glb`.\n\n"
        .to_string()
}

/// Preferred 3D engine inferred dynamically from a user's prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreeDEngineIntent {
    /// User explicitly asked for Forma or parametric/CAD/mechanical modeling.
    Forma,
    /// User explicitly asked for Blender or organic/sculpt/rig/Cycles workflows.
    Blender,
    /// Neither engine explicitly named — present dynamic router without
    /// dumping the full `blender-core` body on every turn.
    Auto,
}

fn contains_any_token(lower: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| lower.contains(n))
}

/// Classify a 3D prompt so Otto only inlines the active engine's full skill
/// body instead of dumping `blender-core` onto low-token Forma turns.
pub fn detect_three_d_engine(user_prompt: &str) -> ThreeDEngineIntent {
    let lower = user_prompt.to_ascii_lowercase();
    let wants_blender = contains_any_token(
        &lower,
        &[
            "blender",
            "bpy",
            "cycles",
            "eevee",
            "sculpt",
            "rigging",
            "armature",
            "geometry nodes",
            "grease pencil",
            "compositor",
            "shader nodes",
            "uv unwrap",
            "cloth sim",
            "fluid sim",
        ],
    );
    let wants_forma = contains_any_token(
        &lower,
        &[
            "forma",
            ".forma",
            "forma-3d",
            "parametric",
            "blueprint",
            "enclosure",
            "bracket",
            "flange",
            "gearbox",
            "manifold",
            "3d print",
            "3d-print",
        ],
    );
    match (wants_forma, wants_blender) {
        (true, false) => ThreeDEngineIntent::Forma,
        (false, true) => ThreeDEngineIntent::Blender,
        _ => ThreeDEngineIntent::Auto,
    }
}

/// Dynamic 3D skills prompt section for Product 3D Studio & Story 3D Design.
///
/// Both `forma-3d` and all 28 `blender-*` skills are always staged on disk in
/// `./skills/` and `./.claude/skills/`, so the agent can switch engines at any
/// time. This helper keeps prompt token usage tight:
/// - **Forma intent**: inlines `forma-3d` directly and keeps Blender as a 2-line
///   on-demand fallback pointer (avoiding ~2.5k tokens of `blender-core`).
/// - **Blender intent**: inlines `blender-core` + specialized skill index and
///   keeps Forma as a concise option for parametric sub-parts.
/// - **Auto intent**: emits a compact dynamic engine router (Forma first for
///   parametric/hard-surface/architectural/product models; Blender on demand via
///   `./skills/blender-core/SKILL.md` for organic/rigging/Cycles) without
///   unconditionally dumping `blender-core`.
pub fn three_d_skills_prompt_section(user_prompt: &str) -> String {
    let blender_names = bundled_blender_skill_names();
    let blender_specialized: Vec<&str> = blender_names
        .iter()
        .map(String::as_str)
        .filter(|n| *n != "blender-core")
        .collect();
    match detect_three_d_engine(user_prompt) {
        ThreeDEngineIntent::Blender => {
            let mut out = forma_skills_prompt_section();
            out.push_str(&blender_skills_prompt_section());
            out
        }
        ThreeDEngineIntent::Forma => {
            use std::fmt::Write as _;
            let mut out = forma_skills_prompt_section();
            if let Some(body) = bundled_body(FORMA_SKILL_NAME).filter(|b| !b.trim().is_empty()) {
                let _ = write!(out, "SKILL `forma-3d` — follow it:\n{}\n\n", body.trim());
            }
            if !blender_names.is_empty() {
                let _ = write!(
                    out,
                    "FALLBACK BLENDER SKILLS ({} skills staged on disk in `./skills/blender-*/`):\n\
                     Not needed for this Forma turn. Only read `./skills/blender-core/SKILL.md` if you \
                     explicitly switch to Blender for organic sculpting, rigging, or Cycles rendering.\n\n",
                    blender_names.len()
                );
            }
            out
        }
        ThreeDEngineIntent::Auto => {
            use std::fmt::Write as _;
            let mut out = forma_skills_prompt_section();
            if !blender_names.is_empty() {
                let _ = write!(
                    out,
                    "EMBEDDED BLENDER SKILLS (on-demand — {} skills staged in `./skills/blender-*/` and `./.claude/skills/blender-*/`):\n\
                     Do NOT load Blender skills if Forma handles the request. Only if the request requires \
                     organic sculpting, character rigging/animation, simulations, or Cycles photoreal shading, \
                     read `./skills/blender-core/SKILL.md` first and load only the matching specialized skill \
                     from `./skills/`: ",
                    blender_names.len(),
                );
                for (i, s) in blender_specialized.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(s);
                }
                out.push_str(".\n\n");
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::list_bundled;

    #[test]
    fn bundled_forma_skill_exists() {
        let skill = list_bundled()
            .into_iter()
            .find(|s| s.name == FORMA_SKILL_NAME)
            .expect("forma-3d bundled");
        assert_eq!(skill.category, "design");
        assert!(skill.version >= 1);
        assert!(!skill.description.is_empty());

        let body = bundled_body(FORMA_SKILL_NAME).expect("forma-3d body");
        assert!(body.contains("npx -y forma-3d@latest"));
        assert!(body.contains("npx -y -p forma-3d@latest forma-3d-mcp"));
        assert!(body.contains("forma --version"));
        assert!(body.contains("--strict"));
        assert!(body.contains("volumetric IoU"));
    }

    #[test]
    fn stage_forma_skill_materializes_both_views_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        assert!(stage_forma_skill(dir.path()).unwrap());
        let neutral = dir.path().join("skills/forma-3d/SKILL.md");
        let claude = dir.path().join(".claude/skills/forma-3d/SKILL.md");
        assert!(neutral.is_file());
        assert!(claude.is_file());
        let content = std::fs::read_to_string(&neutral).unwrap();
        assert!(content.contains("npx -y forma-3d@latest"));
        // Re-staging into a reused artifact turn dir refreshes cleanly.
        assert!(stage_forma_skill(dir.path()).unwrap());
        assert_eq!(std::fs::read_to_string(&claude).unwrap(), content);
    }

    #[test]
    fn forma_prompt_section_guides_agent() {
        let section = forma_skills_prompt_section();
        assert!(section.contains("EMBEDDED FORMA 3D SKILL"));
        assert!(section.contains("./skills/forma-3d/SKILL.md"));
        assert!(section.contains("npx -y forma-3d@latest"));
        assert!(section.contains("npx -y -p forma-3d@latest forma-3d-mcp"));
        assert!(section.contains("forma --version"));
        assert!(section.contains("watertight pass rates"));
        assert!(section.contains("volumetric IoU"));
    }

    #[test]
    fn dynamic_three_d_routing_avoids_dumping_blender_core_for_forma_and_auto() {
        assert_eq!(
            detect_three_d_engine("build a parametric aluminum enclosure in Forma"),
            ThreeDEngineIntent::Forma
        );
        assert_eq!(
            detect_three_d_engine("sculpt an organic character in Blender with Cycles"),
            ThreeDEngineIntent::Blender
        );
        assert_eq!(
            detect_three_d_engine("design a clean desktop kiosk"),
            ThreeDEngineIntent::Auto
        );

        let forma = three_d_skills_prompt_section("build a parametric bracket in forma");
        assert!(forma.contains("SKILL `forma-3d`"));
        assert!(!forma.contains("SKILL `blender-core`"));
        assert!(forma.contains("./skills/blender-core/SKILL.md"));

        let auto = three_d_skills_prompt_section("design a kiosk");
        assert!(auto.contains("EMBEDDED FORMA 3D SKILL"));
        assert!(auto.contains("EMBEDDED BLENDER SKILLS (on-demand"));
        assert!(!auto.contains("SKILL `blender-core`"));

        let blender = three_d_skills_prompt_section("refine shader nodes in blender");
        assert!(blender.contains("SKILL `blender-core`"));
        assert!(blender.contains("EMBEDDED FORMA 3D SKILL"));
    }
}
