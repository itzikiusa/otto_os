//! Gutter Run & Debug detectors for scripting languages, JSON task maps, and plugins.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use regex::Regex;

use crate::types::{
    IdeGutterItem, IdeGutterKind, IdeQuickRunSpec, IdeRunnerKind, PluginGutterDetector,
};

// ---------------------------------------------------------------------------
// 4. Python (`if __name__ == "__main__":`, `class Test*`, `def test_*`)
// ---------------------------------------------------------------------------

pub(super) fn detect_python(path: &str, dir: &str, content: &str, out: &mut Vec<IdeGutterItem>) {
    static RE_MAIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*if\s+__name__\s*==\s*['"]__main__['"]\s*:"#).expect("valid static regex")
    });
    static RE_CLASS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\s*)class\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:\(([^)]*)\))?\s*:")
            .expect("valid static regex")
    });
    static RE_DEF: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\s*)(?:async\s+)?def\s+(test_[A-Za-z0-9_]*|[A-Za-z0-9_]+_test)\s*\(")
            .expect("valid static regex")
    });

    let re_main = &*RE_MAIN;
    let re_class = &*RE_CLASS;
    let re_def = &*RE_DEF;

    let mut active_test_class: Option<(String, usize)> = None;

    for (idx, line) in content.lines().enumerate() {
        let line_no = (idx + 1) as u32;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.chars().take_while(|c| c.is_whitespace()).count();
        if let Some((_, cls_indent)) = &active_test_class {
            if indent <= *cls_indent && !trimmed.starts_with('@') {
                active_test_class = None;
            }
        }

        if re_main.is_match(line) {
            let (args, cwd) = python_main_invocation(path, dir);
            out.push(IdeGutterItem {
                line: line_no,
                kind: IdeGutterKind::Main,
                // The menu reads "Run 'review.py'" / "Debug 'review.py'": labels
                // name the target; the verb is the menu's.
                label: std::path::Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("__main__")
                    .to_string(),
                language: "python".into(),
                note: None,
                run_spec: IdeQuickRunSpec {
                    runner: IdeRunnerKind::Python,
                    command: Some("python3".into()),
                    args,
                    cwd: Some(cwd),
                    target_path: Some(path.to_string()),
                    test_filter: None,
                    debug_program: Some(path.to_string()),
                    debug_test_name: None,
                    test_path: None,
                },
            });
            continue;
        }

        if let Some(cap) = re_class.captures(line) {
            let cls_indent = cap[1].chars().count();
            let cls_name = &cap[2];
            let bases = cap.get(3).map(|m| m.as_str()).unwrap_or("");
            if cls_name.starts_with("Test") || bases.contains("TestCase") {
                active_test_class = Some((cls_name.to_string(), cls_indent));
                let node_id = format!("{path}::{cls_name}");
                out.push(IdeGutterItem {
                    line: line_no,
                    kind: IdeGutterKind::Suite,
                    label: cls_name.to_string(),
                    language: "python".into(),
                    note: None,
                    run_spec: IdeQuickRunSpec {
                        runner: IdeRunnerKind::Pytest,
                        command: Some("pytest".into()),
                        args: vec![node_id.clone(), "-v".into()],
                        cwd: Some(dir.to_string()),
                        target_path: Some(path.to_string()),
                        test_filter: Some(node_id.clone()),
                        debug_program: Some(path.to_string()),
                        debug_test_name: Some(node_id),
                        test_path: None,
                    },
                });
            }
            continue;
        }

        if let Some(cap) = re_def.captures(line) {
            let def_indent = cap[1].chars().count();
            let fn_name = &cap[2];
            let node_id = match &active_test_class {
                Some((cls, cls_indent)) if def_indent > *cls_indent => {
                    format!("{path}::{cls}::{fn_name}")
                }
                _ => format!("{path}::{fn_name}"),
            };
            out.push(IdeGutterItem {
                line: line_no,
                kind: IdeGutterKind::Test,
                label: fn_name.to_string(),
                language: "python".into(),
                note: None,
                run_spec: IdeQuickRunSpec {
                    runner: IdeRunnerKind::Pytest,
                    command: Some("pytest".into()),
                    args: vec![node_id.clone(), "-v".into()],
                    cwd: Some(dir.to_string()),
                    target_path: Some(path.to_string()),
                    test_filter: Some(node_id.clone()),
                    debug_program: Some(path.to_string()),
                    debug_test_name: Some(node_id),
                    test_path: None,
                },
            });
        }
    }
}

/// A package's `__main__.py` runs as `python3 -m <pkg>` from above the package, so its own
/// imports resolve; any other file runs as itself from its folder.
fn python_main_invocation(path: &str, dir: &str) -> (Vec<String>, String) {
    let file = std::path::Path::new(path);
    if file.file_name().and_then(|n| n.to_str()) != Some("__main__.py") {
        return (vec![path.to_string()], dir.to_string());
    }
    let mut pkg_dir = std::path::Path::new(dir);
    let mut module = Vec::new();
    while let (Some(name), Some(parent)) = (pkg_dir.file_name(), pkg_dir.parent()) {
        module.push(name.to_string_lossy().into_owned());
        pkg_dir = parent;
        if !pkg_dir.join("__init__.py").is_file() {
            break;
        }
    }
    module.reverse();
    let cwd = pkg_dir.to_string_lossy().into_owned();
    (vec!["-m".into(), module.join(".")], cwd)
}

// ---------------------------------------------------------------------------
// 5. JavaScript / TypeScript (`describe`, `it`, `test`, `package.json`)
// ---------------------------------------------------------------------------

pub(super) fn detect_js_ts(
    path: &str,
    dir: &str,
    lang: &str,
    content: &str,
    out: &mut Vec<IdeGutterItem>,
) {
    static RE_SUITE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"^\s*(?:(?:test\.)?(?:describe|fdescribe|xdescribe)|suite)(?:\.(?:only|skip|fixme|serial|parallel|concurrent|sequential))?\s*\(\s*(?:'([^']+)'|"([^"]+)"|`([^`]+)`)"#,
        )
        .expect("valid static regex")
    });
    static RE_TEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"^\s*(?:it|fit|xit|test)(?:\.(?:only|skip|fixme|concurrent|todo))?\s*\(\s*(?:'([^']+)'|"([^"]+)"|`([^`]+)`)"#,
        )
        .expect("valid static regex")
    });

    let re_suite = &*RE_SUITE;
    let re_test = &*RE_TEST;

    let uses_node_test = content.contains("node:test");
    let uses_playwright = content.contains("@playwright/test");
    let extract_title = |cap: &regex::Captures<'_>| -> Option<String> {
        cap.get(1)
            .or_else(|| cap.get(2))
            .or_else(|| cap.get(3))
            .map(|m| m.as_str().to_string())
    };

    // Enclosing suites by indentation: Jasmine names a spec by its suites' titles
    // and its own, joined by spaces (Karma's `debug.html?spec=`).
    let mut suites: Vec<(usize, String)> = Vec::new();
    // Resolve `package.json` / runner / Angular workspace at most once per file
    // (lazily on the first matching test or suite line) instead of per line.
    let mut resolved_pkg: Option<ResolvedJsPackage> = None;
    for (idx, line) in content.lines().enumerate() {
        let line_no = (idx + 1) as u32;
        let (kind, title) =
            if let Some(title) = re_suite.captures(line).and_then(|c| extract_title(&c)) {
                (IdeGutterKind::Suite, title)
            } else if let Some(title) = re_test.captures(line).and_then(|c| extract_title(&c)) {
                (IdeGutterKind::Test, title)
            } else {
                continue;
            };
        let indent = line.len() - line.trim_start().len();
        suites.retain(|(i, _)| *i < indent);
        let full_name = suites
            .iter()
            .map(|(_, t)| t.as_str())
            .chain(std::iter::once(title.as_str()))
            .collect::<Vec<_>>()
            .join(" ");
        let pkg_info = resolved_pkg.get_or_insert_with(|| resolve_js_package_once(path, dir));
        out.push(build_js_test_item(
            path,
            lang,
            line_no,
            kind,
            (&title, &full_name),
            uses_node_test,
            uses_playwright,
            pkg_info,
        ));
        if kind == IdeGutterKind::Suite {
            suites.push((indent, title));
        }
    }
}

struct ResolvedJsPackage {
    package: Option<JsTestPackage>,
    cwd: String,
    file: String,
    angular: bool,
}

fn resolve_js_package_once(path: &str, dir: &str) -> ResolvedJsPackage {
    let package = js_test_package(path);
    // Run from the package root so its config (`include`, environment) applies.
    let (cwd, file) = match &package {
        Some(pkg) => (
            pkg.dir.to_string_lossy().into_owned(),
            std::path::Path::new(path)
                .strip_prefix(&pkg.dir)
                .map_or_else(|_| path.to_string(), |r| r.to_string_lossy().into_owned()),
        ),
        None => (dir.to_string(), path.to_string()),
    };
    let angular = package
        .as_ref()
        .is_some_and(|p| p.dir.ancestors().any(|d| d.join("angular.json").is_file()));
    ResolvedJsPackage {
        package,
        cwd,
        file,
        angular,
    }
}

/// Which JS/TS test runner owns a package/file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JsTestRunnerKind {
    Vitest,
    Jest,
    Playwright,
    Karma,
}

/// The JS test runner that owns a test file: its nearest `package.json` folder and which
/// runner (`Vitest`, `Jest`, `Playwright`, `Karma`) handles it.
pub(crate) struct JsTestPackage {
    pub dir: std::path::PathBuf,
    pub runner: JsTestRunnerKind,
    pub is_angular: bool,
}

pub(crate) fn js_test_package(file: &str) -> Option<JsTestPackage> {
    let dir = std::path::Path::new(file)
        .ancestors()
        .skip(1)
        .find(|d| d.join("package.json").is_file())?;
    let manifest = std::fs::read_to_string(dir.join("package.json")).unwrap_or_default();
    let is_angular = dir.join("angular.json").is_file() || manifest.contains("\"@angular/core\"");
    let has_playwright_cfg = [
        "playwright.config.ts",
        "playwright.config.js",
        "playwright.config.mjs",
    ]
    .iter()
    .any(|f| dir.join(f).is_file())
        || manifest.contains("\"@playwright/test\"");
    let file_low = file.to_ascii_lowercase();
    let looks_like_e2e = file_low.contains("/e2e/")
        || file_low.contains("/playwright/")
        || file_low.ends_with(".e2e.ts")
        || file_low.ends_with(".e2e.js")
        || file_low.ends_with(".e2e-spec.ts");
    let has_vitest = manifest.contains("\"vitest\"")
        || ["vitest.config.ts", "vitest.config.js", "vitest.config.mts"]
            .iter()
            .any(|f| dir.join(f).is_file());
    let has_jest = manifest.contains("\"jest\"")
        || [
            "jest.config.ts",
            "jest.config.js",
            "jest.config.cjs",
            "jest.config.mjs",
        ]
        .iter()
        .any(|f| dir.join(f).is_file());
    let has_karma = manifest.contains("\"karma\"")
        || dir.join("karma.conf.js").is_file()
        || dir.join("karma.conf.ts").is_file()
        || (is_angular && !has_jest && !has_vitest);

    let runner =
        if has_playwright_cfg && (looks_like_e2e || (!has_vitest && !has_jest && !has_karma)) {
            JsTestRunnerKind::Playwright
        } else if has_karma && !has_vitest && !has_jest {
            JsTestRunnerKind::Karma
        } else if has_jest && !has_vitest {
            JsTestRunnerKind::Jest
        } else {
            JsTestRunnerKind::Vitest
        };
    Some(JsTestPackage {
        dir: dir.to_path_buf(),
        runner,
        is_angular,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_js_test_item(
    path: &str,
    lang: &str,
    line_no: u32,
    kind: IdeGutterKind,
    (title, full_name): (&str, &str),
    uses_node_test: bool,
    uses_playwright: bool,
    pkg_info: &ResolvedJsPackage,
) -> IdeGutterItem {
    // Runners take the name as a regex: "returns 5xx (retry)" must match literally.
    let pattern = regex::escape(title);
    let package = &pkg_info.package;
    let cwd = pkg_info.cwd.clone();
    let file = pkg_info.file.clone();
    // `--no-install`: a missing runner fails instead of downloading one from the registry.
    let (runner, command, args) = if uses_node_test {
        (
            IdeRunnerKind::Node,
            "node",
            vec![
                "--test".into(),
                format!("--test-name-pattern={pattern}"),
                file,
            ],
        )
    } else if uses_playwright
        || package
            .as_ref()
            .is_some_and(|p| p.runner == JsTestRunnerKind::Playwright)
    {
        (
            IdeRunnerKind::Playwright,
            "npx",
            vec![
                "--no-install".into(),
                "playwright".into(),
                "test".into(),
                file,
                "-g".into(),
                pattern,
            ],
        )
    } else if package
        .as_ref()
        .is_some_and(|p| p.runner == JsTestRunnerKind::Karma)
    {
        let is_ng = package.as_ref().is_some_and(|p| p.is_angular);
        let karma_args = if is_ng {
            vec![
                "--no-install".into(),
                "ng".into(),
                "test".into(),
                "--watch=false".into(),
                format!("--include={file}"),
            ]
        } else {
            vec![
                "--no-install".into(),
                "karma".into(),
                "start".into(),
                "--single-run".into(),
            ]
        };
        (IdeRunnerKind::Karma, "npx", karma_args)
    } else if package
        .as_ref()
        .is_some_and(|p| p.runner == JsTestRunnerKind::Jest)
    {
        (
            IdeRunnerKind::Jest,
            "npx",
            vec![
                "--no-install".into(),
                "jest".into(),
                file,
                "-t".into(),
                pattern,
            ],
        )
    } else {
        (
            IdeRunnerKind::Vitest,
            "npx",
            vec![
                "--no-install".into(),
                "vitest".into(),
                "run".into(),
                file,
                "-t".into(),
                pattern,
            ],
        )
    };
    // Playwright and Angular Karma debug through js-debug; plain Karma stays Run-only.
    let supports_debug = runner != IdeRunnerKind::Karma || pkg_info.angular;
    // Karma (Jasmine) selects a spec by its full name; the others by its own title.
    let debug_name = if runner == IdeRunnerKind::Karma {
        full_name
    } else {
        title
    };
    IdeGutterItem {
        line: line_no,
        kind,
        label: title.to_string(),
        language: lang.to_string(),
        note: None,
        run_spec: IdeQuickRunSpec {
            runner,
            command: Some(command.into()),
            args,
            cwd: Some(cwd),
            target_path: Some(path.to_string()),
            test_filter: Some(title.to_string()),
            debug_program: supports_debug.then(|| path.to_string()),
            debug_test_name: supports_debug.then(|| debug_name.to_string()),
            test_path: None,
        },
    }
}

pub(super) fn detect_package_json_scripts(
    path: &str,
    dir: &str,
    content: &str,
    out: &mut Vec<IdeGutterItem>,
) {
    detect_json_task_map(
        path,
        dir,
        content,
        "scripts",
        IdeRunnerKind::Npm,
        "npm",
        &["run"],
        out,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn detect_json_task_map(
    path: &str,
    dir: &str,
    content: &str,
    section_key: &str,
    runner: IdeRunnerKind,
    cmd_bin: &str,
    sub_args: &[&str],
    out: &mut Vec<IdeGutterItem>,
) {
    let cleaned = strip_jsonc_line_comments(content);
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&cleaned) else {
        return;
    };
    let Some(scripts) = parsed.get(section_key).and_then(|v| v.as_object()) else {
        return;
    };
    if scripts.is_empty() {
        return;
    }

    let lines: Vec<&str> = content.lines().collect();
    let header_needle = format!("\"{section_key}\"");
    let scripts_header_idx = lines
        .iter()
        .position(|l| l.contains(&header_needle))
        .unwrap_or(0);

    for key in scripts.keys() {
        let needle = format!("\"{key}\"");
        let found_line = lines
            .get(scripts_header_idx + 1..)
            .unwrap_or(&[])
            .iter()
            .position(|l| {
                l.trim_start()
                    .strip_prefix(&needle)
                    .is_some_and(|rest| rest.trim_start().starts_with(':'))
            })
            .map(|rel| (scripts_header_idx + 1 + rel + 1) as u32)
            .unwrap_or((scripts_header_idx + 1) as u32);

        let kind = if key.contains("test") {
            IdeGutterKind::Test
        } else {
            IdeGutterKind::Main
        };

        let mut args: Vec<String> = sub_args.iter().map(|s| (*s).to_string()).collect();
        args.push(key.clone());
        let label_sub = sub_args.first().copied().unwrap_or("run");

        out.push(IdeGutterItem {
            line: found_line,
            kind,
            label: format!("{cmd_bin} {label_sub} {key}"),
            language: "json".into(),
            note: None,
            run_spec: IdeQuickRunSpec {
                runner,
                command: Some(cmd_bin.to_string()),
                args,
                cwd: Some(dir.to_string()),
                target_path: Some(path.to_string()),
                test_filter: Some(key.clone()),
                debug_program: Some(path.to_string()),
                debug_test_name: Some(key.clone()),
                test_path: None,
            },
        });
    }
}

fn strip_jsonc_line_comments(content: &str) -> String {
    content
        .lines()
        .map(|l| {
            let trimmed = l.trim_start();
            if trimmed.starts_with("//") {
                ""
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// 6. Shell (`.sh`, `.bash`, `.zsh`, `.bats` — script entrypoint, functions, Bats)
// ---------------------------------------------------------------------------

pub(super) fn detect_shell(
    path: &str,
    dir: &str,
    base_name: &str,
    content: &str,
    out: &mut Vec<IdeGutterItem>,
) {
    static RE_BATS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*@test\s+(?:"([^"]+)"|'([^']+)')\s*\{"#).expect("valid static regex")
    });
    static RE_SH_FN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^\s*(?:function\s+([A-Za-z_][A-Za-z0-9_-]*)(?:\s*\(\s*\))?|([A-Za-z_][A-Za-z0-9_-]*)\s*\(\s*\))\s*\{?",
        )
        .expect("valid static regex")
    });
    let re_bats = &*RE_BATS;
    let re_sh_fn = &*RE_SH_FN;

    if base_name.ends_with(".bats") {
        let mut has_any = false;
        for (idx, line) in content.lines().enumerate() {
            let line_no = (idx + 1) as u32;
            if let Some(cap) = re_bats.captures(line) {
                let Some(desc) = cap.get(1).or_else(|| cap.get(2)).map(|m| m.as_str()) else {
                    continue;
                };
                if !has_any {
                    has_any = true;
                    out.push(IdeGutterItem {
                        line: 1,
                        kind: IdeGutterKind::Suite,
                        label: base_name.to_string(),
                        language: "shell".into(),
                        note: None,
                        run_spec: IdeQuickRunSpec {
                            runner: IdeRunnerKind::Shell,
                            command: Some("bats".into()),
                            args: vec![path.to_string()],
                            cwd: Some(dir.to_string()),
                            target_path: Some(path.to_string()),
                            test_filter: None,
                            debug_program: Some(path.to_string()),
                            debug_test_name: None,
                            test_path: None,
                        },
                    });
                }
                out.push(IdeGutterItem {
                    line: line_no,
                    kind: IdeGutterKind::Test,
                    label: desc.to_string(),
                    language: "shell".into(),
                    note: None,
                    run_spec: IdeQuickRunSpec {
                        runner: IdeRunnerKind::Shell,
                        command: Some("bats".into()),
                        args: vec!["-f".into(), desc.to_string(), path.to_string()],
                        cwd: Some(dir.to_string()),
                        target_path: Some(path.to_string()),
                        test_filter: Some(desc.to_string()),
                        debug_program: Some(path.to_string()),
                        debug_test_name: Some(desc.to_string()),
                        test_path: None,
                    },
                });
            }
        }
        return;
    }

    let shell_bin = infer_shell_interpreter(base_name, content);
    let non_empty = content
        .lines()
        .any(|l| !l.trim().is_empty() && (!l.trim().starts_with('#') || l.starts_with("#!")));
    if non_empty {
        out.push(IdeGutterItem {
            line: 1,
            kind: IdeGutterKind::Main,
            label: base_name.to_string(),
            language: "shell".into(),
            note: None,
            run_spec: IdeQuickRunSpec {
                runner: IdeRunnerKind::Shell,
                command: Some(shell_bin.to_string()),
                args: vec![path.to_string()],
                cwd: Some(dir.to_string()),
                target_path: Some(path.to_string()),
                test_filter: None,
                debug_program: Some(path.to_string()),
                debug_test_name: None,
                test_path: None,
            },
        });
    }

    // `Run fn()` sources the file first, so only offer it when that runs nothing else.
    if !sourcing_only_defines(content, re_sh_fn) {
        return;
    }
    for (idx, line) in content.lines().enumerate() {
        let line_no = (idx + 1) as u32;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(cap) = re_sh_fn.captures(line) {
            let Some(fn_name) = cap.get(1).or_else(|| cap.get(2)).map(|m| m.as_str()) else {
                continue;
            };
            if matches!(fn_name, "if" | "for" | "while" | "case" | "select") {
                continue;
            }
            let invoke = format!(". {} && {}", shell_words::quote(path), fn_name);
            out.push(IdeGutterItem {
                line: line_no,
                kind: IdeGutterKind::Main,
                label: format!("{fn_name}()"),
                language: "shell".into(),
                note: None,
                run_spec: IdeQuickRunSpec {
                    runner: IdeRunnerKind::Shell,
                    command: Some(shell_bin.to_string()),
                    args: vec!["-c".into(), invoke],
                    cwd: Some(dir.to_string()),
                    target_path: Some(path.to_string()),
                    test_filter: Some(fn_name.to_string()),
                    debug_program: Some(path.to_string()),
                    debug_test_name: Some(fn_name.to_string()),
                    test_path: None,
                },
            });
        }
    }
}

/// True when sourcing the script only defines things: its top level (outside function
/// bodies) holds just function definitions, assignments, `set`/`shopt`/`export`/`readonly`/
/// `declare`, `source`/`.` and comments, or it guards its entry point with `BASH_SOURCE[0]`.
/// A script ending in `main "$@"` would run `main` before the chosen function.
fn sourcing_only_defines(content: &str, re_sh_fn: &Regex) -> bool {
    static RE_ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*(\[[^\]]*\])?\+?=").expect("valid static regex")
    });
    let re_assign = &*RE_ASSIGN;
    if content.contains("BASH_SOURCE[0]") {
        return true;
    }
    let mut depth = 0i32;
    for line in content.lines() {
        let t = line.trim();
        let at_top = depth == 0;
        depth += t.matches('{').count() as i32 - t.matches('}').count() as i32;
        if !at_top || t.is_empty() || t.starts_with('#') || t.starts_with('{') {
            continue;
        }
        let first = t.split_whitespace().next().unwrap_or("");
        let defines = re_sh_fn.is_match(line)
            || re_assign.is_match(t)
            || matches!(
                first,
                "set" | "shopt" | "export" | "readonly" | "declare" | "typeset" | "source" | "."
            );
        if !defines {
            return false;
        }
    }
    true
}

fn infer_shell_interpreter(base_name: &str, content: &str) -> &'static str {
    if let Some(first) = content.lines().next() {
        if let Some(shebang) = first.strip_prefix("#!") {
            if shebang.contains("zsh") {
                return "zsh";
            }
            if shebang.contains("bash") {
                return "bash";
            }
            if shebang.contains("/sh") || shebang.ends_with(" sh") {
                return "sh";
            }
        }
    }
    if base_name.ends_with(".zsh") || base_name.starts_with(".zsh") {
        "zsh"
    } else {
        "bash"
    }
}

// ---------------------------------------------------------------------------
// 7. Runtime Plugin Gutter Detectors
// ---------------------------------------------------------------------------

fn cached_plugin_regex(pattern: &str) -> Option<Regex> {
    static CACHE: LazyLock<Mutex<HashMap<String, Option<Regex>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    {
        let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.get(pattern) {
            return hit.clone();
        }
    }
    let compiled = regex::RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
        .ok();
    {
        let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(pattern.to_string(), compiled.clone());
    }
    compiled
}

pub(super) fn apply_plugin_detectors(
    path: &str,
    dir: &str,
    base_name: &str,
    lang: &str,
    content: &str,
    detectors: &[PluginGutterDetector],
    out: &mut Vec<IdeGutterItem>,
) {
    let ext = base_name
        .rsplit_once('.')
        .map(|(_, e)| format!(".{}", e.to_ascii_lowercase()));

    for det in detectors {
        let lang_matches = !det.language.is_empty() && det.language.eq_ignore_ascii_case(lang);
        let ext_matches = det.extensions.iter().any(|candidate| {
            let c = candidate.trim();
            if c.starts_with('.') {
                ext.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(c))
            } else {
                base_name.eq_ignore_ascii_case(c)
            }
        });
        if !lang_matches && !ext_matches {
            continue;
        }
        let Some(re) = cached_plugin_regex(&det.pattern) else {
            continue;
        };

        for (idx, line) in content.lines().enumerate() {
            let Some(cap) = re.captures(line) else {
                continue;
            };
            // The first group that matched (a pattern may offer alternatives), else the line.
            let name = cap
                .iter()
                .skip(1)
                .flatten()
                .next()
                .or_else(|| cap.get(0))
                .map(|m| m.as_str().trim())
                .unwrap_or("target");
            let subst = |tmpl: &str| {
                tmpl.replace("{file}", path)
                    .replace("{dir}", dir)
                    .replace("{name}", name)
            };
            let prefix = det.label_prefix.as_deref().unwrap_or("").trim();
            let cmd = if det.command_template.is_empty() {
                None
            } else {
                Some(subst(&det.command_template))
            };
            let args: Vec<String> = det.args_template.iter().map(|a| subst(a)).collect();
            // Only a test item filters: a runner adds it (`--tests`) to a `run` task too.
            let filter = (det.kind == IdeGutterKind::Test).then(|| name.to_string());

            out.push(IdeGutterItem {
                line: (idx + 1) as u32,
                kind: det.kind,
                label: if prefix.is_empty() {
                    name.to_string()
                } else {
                    format!("{prefix} {name}")
                },
                language: det.language.clone(),
                note: None,
                run_spec: IdeQuickRunSpec {
                    runner: det.runner,
                    command: cmd,
                    args,
                    cwd: Some(dir.to_string()),
                    target_path: Some(path.to_string()),
                    test_filter: filter.clone(),
                    debug_program: Some(path.to_string()),
                    debug_test_name: filter,
                    test_path: None,
                },
            });
        }
    }
}
