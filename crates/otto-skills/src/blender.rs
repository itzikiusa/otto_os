//! Embedded Blender workflow skills (`blender-core` + 27 specialized `blender-*`
//! skills from `EL4CTEO/blender-skills`, MIT) used by Otto's Product 3D Studio
//! and Story 3D Design agent turns.

use std::io;
use std::path::Path;

use crate::{bundled_body, bundled_dir, list_bundled, replace_tree, seed_dir};

/// All embedded `blender-*` skill names, sorted alphabetically.
pub fn bundled_blender_skill_names() -> Vec<String> {
    let mut names: Vec<String> = list_bundled()
        .into_iter()
        .filter(|s| s.name.starts_with("blender-"))
        .map(|s| s.name)
        .collect();
    names.sort();
    names
}

/// Materialize every embedded `blender-*` skill package (full `SKILL.md`,
/// `references/`, `scripts/`, and `assets/`) into `dir` under both:
///
/// - `<dir>/skills/<name>/` — provider-neutral path for explicit reads and scripts
/// - `<dir>/.claude/skills/<name>/` — Claude Code workspace skill auto-discovery
///
/// Atomic per skill via `replace_tree`, so re-staging into a reused artifact
/// turn directory refreshes cleanly without `AlreadyExists` errors.
pub fn stage_blender_skills(dir: &Path) -> io::Result<Vec<String>> {
    let names = bundled_blender_skill_names();
    let neutral_root = dir.join("skills");
    let claude_root = dir.join(".claude").join("skills");
    let mut staged = Vec::with_capacity(names.len());
    for name in names {
        let Some(skill_dir) = bundled_dir(&name) else {
            continue;
        };
        replace_tree(&neutral_root.join(&name), |tmp| seed_dir(skill_dir, tmp))?;
        replace_tree(&claude_root.join(&name), |tmp| seed_dir(skill_dir, tmp))?;
        staged.push(name);
    }
    Ok(staged)
}

/// Prompt section introducing the embedded `blender-*` skill suite for Product
/// 3D / Blender turns. Inlines `blender-core` (which holds the routing table to
/// all specialized skills) and points to the staged directories.
pub fn blender_skills_prompt_section() -> String {
    let names = bundled_blender_skill_names();
    if names.is_empty() {
        return String::new();
    }
    let specialized: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|n| *n != "blender-core")
        .collect();
    let mut out = format!(
        "EMBEDDED BLENDER SKILLS ({} skills staged in `./skills/blender-*/` and `./.claude/skills/blender-*/`):\n\
         When using Blender (via Blender MCP or headless `blender -b --python`), follow `blender-core` \
         below and load the matching specialized skill's `SKILL.md`, `references/`, and `scripts/` from \
         `./skills/<skill-name>/` before writing `bpy` code.\n\
         Specialized skills available in `./skills/`: {}\n\n",
        names.len(),
        specialized.join(", "),
    );
    if let Some(core) = bundled_body("blender-core").filter(|b| !b.trim().is_empty()) {
        use std::fmt::Write as _;
        let _ = write!(
            out,
            "SKILL `blender-core` — follow it:\n{}\n\n",
            core.trim()
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bundled_file, bundled_files};

    #[test]
    fn all_blender_skills_are_embedded_in_design_category() {
        let all = list_bundled();
        let blender: Vec<_> = all
            .iter()
            .filter(|s| s.name.starts_with("blender-"))
            .collect();
        assert_eq!(blender.len(), 28, "expected all 28 blender-* skills");
        for s in &blender {
            assert_eq!(s.category, "design", "{} wrong category", s.name);
            assert!(!s.description.is_empty(), "{} missing description", s.name);
            assert!(s.version >= 1, "{} bad version", s.name);
        }
        assert!(bundled_file("blender-core", "references/api-changes-5x.md").is_some());
        assert!(bundled_file("blender-core", "scripts/run_in_blender.py").is_some());
        assert!(bundled_files("blender-asset-qa")
            .iter()
            .any(|p| p == "scripts/qa_check.py"));
    }

    #[test]
    fn stage_blender_skills_materializes_both_views_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let first = stage_blender_skills(dir.path()).unwrap();
        assert_eq!(first.len(), 28);
        assert!(dir.path().join("skills/blender-core/SKILL.md").is_file());
        assert!(dir
            .path()
            .join("skills/blender-core/scripts/run_in_blender.py")
            .is_file());
        assert!(dir
            .path()
            .join(".claude/skills/blender-core/SKILL.md")
            .is_file());
        assert!(dir
            .path()
            .join("skills/blender-pbr-materials/SKILL.md")
            .is_file());
        // Second call into the same reused turn dir refreshes cleanly.
        let second = stage_blender_skills(dir.path()).unwrap();
        assert_eq!(second, first);
    }

    #[test]
    fn blender_prompt_section_inlines_core_and_lists_specialized_skills() {
        let section = blender_skills_prompt_section();
        assert!(section.contains("EMBEDDED BLENDER SKILLS (28 skills"));
        assert!(section.contains("SKILL `blender-core`"));
        assert!(section.contains("blender-pbr-materials"));
        assert!(section.contains("blender-export-pipelines"));
        assert!(section.contains("blender-asset-qa"));
    }
}
