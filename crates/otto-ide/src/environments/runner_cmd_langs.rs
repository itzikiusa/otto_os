//! Per-ecosystem command builders (`Pytest`, `Python`/`Node`, `Npm`, `Vitest`,
//! `JavaMain`, `JavaJunit`/`Maven`, `Gradle`, `Shell`, `Compound`/`Custom`) for
//! [`super::build_runner_command`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::runner_java::GRADLE_BUILD_FILES;
use super::{csv_list, resolve_program_in_env};
use crate::environments::run_configs::is_valid_mobile_device_id;
use crate::toolchains::is_executable_file;
use crate::types::{IdeRunConfig, IdeRunnerKind, IdeTargetKind};

#[allow(clippy::disallowed_methods)]
fn local_python_has_pytest_cov(cwd: &str, env_map: &BTreeMap<String, String>) -> bool {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(venv) = env_map.get("VIRTUAL_ENV").filter(|s| !s.trim().is_empty()) {
        roots.push(PathBuf::from(venv));
    }
    let cwd_p = Path::new(cwd);
    roots.push(cwd_p.join(".venv"));
    roots.push(cwd_p.join("venv"));
    for root in roots {
        let lib_dir = root.join("lib");
        if let Ok(rd) = std::fs::read_dir(&lib_dir) {
            for entry in rd.flatten() {
                let sp = entry.path().join("site-packages");
                if sp.join("pytest_cov").is_dir() {
                    return true;
                }
            }
        }
        if root.join("Lib/site-packages/pytest_cov").is_dir() {
            return true;
        }
    }
    false
}

#[allow(clippy::disallowed_methods)]
fn read_local_manifest_head(target_kind: IdeTargetKind, cwd: &str, rel: &str) -> Option<String> {
    if target_kind != IdeTargetKind::Local {
        return None;
    }
    std::fs::read_to_string(Path::new(cwd).join(rel)).ok()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_pytest_cmd(
    cfg: &IdeRunConfig,
    target_kind: IdeTargetKind,
    cwd: &str,
    env_map: &BTreeMap<String, String>,
    cmd_opt: Option<&str>,
    mut args: Vec<String>,
    build_flags: Vec<String>,
    filter: Option<&str>,
) -> (String, Vec<String>) {
    let py = env_map
        .get("VIRTUAL_ENV")
        .map(|v| format!("{v}/bin/python"))
        .unwrap_or_else(|| "python3".into());
    let has_cov_flag = args.iter().any(|a| a == "--cov" || a.starts_with("--cov="))
        || build_flags
            .iter()
            .any(|a| a == "--cov" || a.starts_with("--cov="));
    if let Some(explicit) = cmd_opt {
        return (explicit.to_string(), args);
    }
    if target_kind == IdeTargetKind::Ssh {
        let mut p_args = vec!["-m".into(), "pytest".into()];
        if !args.iter().any(|a| a == "-v" || a == "-q") {
            p_args.push("-v".into());
        }
        p_args.extend(build_flags);
        if let Some(f) = filter {
            if !args.iter().any(|a| a == "-k") {
                p_args.extend(["-k".into(), f.to_string()]);
            }
        }
        p_args.extend(args);
        return (py, p_args);
    }
    let pytest_bin = resolve_program_in_env("pytest", env_map);
    if is_executable_file(&pytest_bin) {
        if !args.iter().any(|a| a == "-v") {
            args.insert(0, "-v".into());
        }
        if cfg.coverage && !has_cov_flag && local_python_has_pytest_cov(cwd, env_map) {
            args.extend([
                "--cov=.".into(),
                "--cov-report=term-missing:skip-covered".into(),
            ]);
        }
        args.extend(build_flags);
        if let Some(f) = filter {
            if !args.iter().any(|a| a == f) {
                args.extend(["-k".into(), f.to_string()]);
            }
        }
        ("pytest".into(), args)
    } else {
        let mut u = vec![
            "-m".into(),
            "unittest".into(),
            "discover".into(),
            "-v".into(),
        ];
        u.extend(build_flags);
        u.extend(args);
        (py, u)
    }
}

/// `flags`, the config's script, then its program arguments. Configs saved
/// before the script moved out of `args` still start with it: never pass it twice.
fn script_then_args(cfg: &IdeRunConfig, flags: Vec<String>, args: Vec<String>) -> Vec<String> {
    let mut out = flags;
    // Already named (a gutter `npx jest calc.test.js`): not passed twice.
    let named = |tp: &String| {
        args.iter()
            .any(|a| a == tp || (!a.is_empty() && std::path::Path::new(tp).ends_with(a)))
    };
    if let Some(tp) = cfg.target_path.as_ref().filter(|tp| !named(tp)) {
        out.push(tp.clone());
    }
    out.extend(args);
    out
}

pub(super) fn build_script_cmd(
    cfg: &IdeRunConfig,
    env_map: &BTreeMap<String, String>,
    cmd_opt: Option<&str>,
    args: Vec<String>,
    build_flags: Vec<String>,
) -> (String, Vec<String>) {
    let default_prog = if cfg.runner == IdeRunnerKind::Python {
        env_map
            .get("VIRTUAL_ENV")
            .map(|v| format!("{v}/bin/python"))
            .unwrap_or_else(|| "python3".into())
    } else {
        "node".into()
    };
    let prog = cmd_opt.map(str::to_string).unwrap_or(default_prog);
    (prog, script_then_args(cfg, build_flags, args))
}

pub(super) fn build_npm_cmd(
    cfg: &IdeRunConfig,
    target_kind: IdeTargetKind,
    cwd: &str,
    cmd_opt: Option<&str>,
    args: Vec<String>,
) -> (String, Vec<String>) {
    let mut npm_args = if args.is_empty() {
        vec!["test".into()]
    } else {
        args
    };
    if cfg.coverage && (npm_args == ["test"] || npm_args == ["run", "test"]) {
        if let Some(pkg_json) = read_local_manifest_head(target_kind, cwd, "package.json") {
            let has_test_cov_script = serde_json::from_str::<serde_json::Value>(&pkg_json)
                .ok()
                .and_then(|v| v.get("scripts")?.get("test:coverage").cloned())
                .is_some();
            if has_test_cov_script {
                npm_args = vec!["run".into(), "test:coverage".into()];
            } else if pkg_json.contains("vitest")
                || pkg_json.contains("jest")
                || pkg_json.contains("\"c8\"")
            {
                npm_args = vec!["test".into(), "--".into(), "--coverage".into()];
            }
        }
    }
    (cmd_opt.unwrap_or("npm").to_string(), npm_args)
}

pub(super) fn build_vitest_cmd(
    cfg: &IdeRunConfig,
    cmd_opt: Option<&str>,
    mut args: Vec<String>,
    build_flags: Vec<String>,
    filter: Option<&str>,
) -> (String, Vec<String>) {
    let prog = cmd_opt.unwrap_or("npx").to_string();
    // `npx --no-install vitest …` (a gutter item) is already a full command line.
    if !args.iter().take(2).any(|a| a == "vitest") {
        let mut v = vec!["vitest".into(), "run".into()];
        v.extend(build_flags);
        v.extend(args);
        args = v;
    }
    if let Some(f) = filter {
        if !args.iter().any(|a| a == "-t" || a == "--testNamePattern") {
            args.extend(["-t".into(), f.to_string()]);
        }
    }
    // Vitest's default reporter prints no per-test lines (nor console output)
    // without a TTY, so the run had no results and a filtered run read as "No
    // tests matched". The verbose reporter lists every test.
    if !args.iter().any(|a| a.starts_with("--reporter")) {
        args.push("--reporter=verbose".into());
    }
    if cfg.coverage
        && !args
            .iter()
            .any(|a| a == "--coverage" || a.starts_with("--coverage="))
    {
        args.push("--coverage".into());
    }
    (prog, args)
}

pub(super) fn build_jest_cmd(
    cfg: &IdeRunConfig,
    cmd_opt: Option<&str>,
    mut args: Vec<String>,
    build_flags: Vec<String>,
    filter: Option<&str>,
) -> (String, Vec<String>) {
    let prog = cmd_opt.unwrap_or("npx").to_string();
    if !args.iter().take(2).any(|a| a == "jest") {
        let mut v = vec!["--no-install".into(), "jest".into()];
        v.extend(build_flags);
        v.extend(args);
        args = v;
    }
    if let Some(f) = filter {
        if !args.iter().any(|a| a == "-t" || a == "--testNamePattern") {
            args.extend(["-t".into(), f.to_string()]);
        }
    }
    if !args.iter().any(|a| a == "--verbose") {
        args.push("--verbose".into());
    }
    if cfg.coverage && !args.iter().any(|a| a == "--coverage") {
        args.push("--coverage".into());
    }
    (prog, args)
}

pub(super) fn build_playwright_cmd(
    cfg: &IdeRunConfig,
    cmd_opt: Option<&str>,
    mut args: Vec<String>,
    build_flags: Vec<String>,
    filter: Option<&str>,
) -> (String, Vec<String>) {
    let prog = cmd_opt.unwrap_or("npx").to_string();
    if !args.iter().take(2).any(|a| a == "playwright") {
        let mut v = vec!["--no-install".into(), "playwright".into(), "test".into()];
        if let Some(tp) = cfg
            .target_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "package.json")
        {
            if !args.iter().any(|a| a == tp) {
                v.push(tp.to_string());
            }
        }
        v.extend(build_flags);
        v.extend(args);
        args = v;
    }
    if let Some(f) = filter {
        if !args.iter().any(|a| a == "-g" || a == "--grep") {
            args.extend(["-g".into(), f.to_string()]);
        }
    }
    if !args.iter().any(|a| a.starts_with("--reporter")) {
        args.push("--reporter=list".into());
    }
    (prog, args)
}

pub(super) fn build_karma_cmd(
    cfg: &IdeRunConfig,
    target_kind: IdeTargetKind,
    cwd: &str,
    cmd_opt: Option<&str>,
    mut args: Vec<String>,
    build_flags: Vec<String>,
) -> (String, Vec<String>) {
    let prog = cmd_opt.unwrap_or("npx").to_string();
    let is_angular =
        target_kind == IdeTargetKind::Local && Path::new(cwd).join("angular.json").is_file();
    if !args.iter().take(2).any(|a| a == "ng" || a == "karma") {
        let mut v = if is_angular {
            vec![
                "--no-install".into(),
                "ng".into(),
                "test".into(),
                "--watch=false".into(),
            ]
        } else {
            vec![
                "--no-install".into(),
                "karma".into(),
                "start".into(),
                "--single-run".into(),
            ]
        };
        if let Some(tp) = cfg
            .target_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "angular.json" && *s != "package.json")
        {
            if is_angular && !args.iter().any(|a| a.starts_with("--include")) {
                v.push(format!("--include={tp}"));
            }
        }
        v.extend(build_flags);
        v.extend(args);
        args = v;
    }
    if cfg.coverage && is_angular && !args.iter().any(|a| a.starts_with("--code-coverage")) {
        args.push("--code-coverage".into());
    }
    (prog, args)
}

pub(super) fn build_java_main_cmd(
    cfg: &IdeRunConfig,
    cmd_opt: Option<&str>,
    args: Vec<String>,
    build_flags: Vec<String>,
    filter: Option<&str>,
) -> (String, Vec<String>) {
    let spring_csv = csv_list(&cfg.spring_profiles);
    let prog = cmd_opt.unwrap_or("java").to_string();
    let mut out = build_flags;
    if !spring_csv.is_empty()
        && !out
            .iter()
            .any(|a| a.starts_with("-Dspring.profiles.active="))
    {
        out.push(format!("-Dspring.profiles.active={spring_csv}"));
    }
    if args.is_empty() {
        if let Some(fqcn) = filter {
            out.push(fqcn.to_string());
        } else if let Some(tp) = &cfg.target_path {
            out.push(tp.clone());
        }
    } else {
        out.extend(args);
    }
    (prog, out)
}

pub(super) fn build_maven_cmd(
    cfg: &IdeRunConfig,
    target_kind: IdeTargetKind,
    cwd: &str,
    cmd_opt: Option<&str>,
    mut args: Vec<String>,
    build_flags: Vec<String>,
    filter: Option<&str>,
) -> (String, Vec<String>) {
    let mvn_csv = csv_list(&cfg.maven_profiles);
    let spring_csv = csv_list(&cfg.spring_profiles);
    if args.is_empty() {
        args.push("test".into());
    }
    args.extend(build_flags);
    let pom = read_local_manifest_head(target_kind, cwd, "pom.xml");
    if cfg.coverage
        && pom
            .as_deref()
            .is_some_and(|s| crate::scratches::contains_ascii_ci_lower(s, b"jacoco"))
    {
        if !args.iter().any(|a| a.starts_with("-Djacoco.skip=")) {
            args.push("-Djacoco.skip=false".into());
        }
        if !args.iter().any(|a| a.contains("jacoco:report")) {
            args.push("jacoco:report".into());
        }
    }
    if !mvn_csv.is_empty() && !args.iter().any(|a| a.starts_with("-P")) {
        args.push(format!("-P{mvn_csv}"));
    }
    if !spring_csv.is_empty() {
        args.push(format!("-Dspring.profiles.active={spring_csv}"));
        if args.iter().any(|a| a.contains("spring-boot:run")) {
            args.push(format!("-Dspring-boot.run.profiles={spring_csv}"));
        }
    }
    if cfg.skip_tests && !args.iter().any(|a| a == "-DskipTests") {
        args.push("-DskipTests".into());
    }
    if cfg.offline && !args.iter().any(|a| a == "-o" || a == "--offline") {
        args.push("-o".into());
    }
    if let Some(f) = filter {
        args.push(format!("-Dtest={f}"));
        // From a reactor root, modules without the test must not fail the build.
        if pom.as_deref().is_some_and(|s| s.contains("<modules>")) {
            args.push("-Dsurefire.failIfNoSpecifiedTests=false".into());
        }
    }
    if let Some(explicit) = cmd_opt {
        return (explicit.to_string(), args);
    }
    if target_kind == IdeTargetKind::Ssh {
        let mut sh_args = vec![
            "-c".into(),
            ssh_wrapper_exec("mvnw", "mvn"),
            "otto-mvn".into(),
        ];
        sh_args.extend(args);
        return ("sh".into(), sh_args);
    }
    let prog = find_build_wrapper(cwd, "mvnw", &["pom.xml"]).unwrap_or_else(|| "mvn".into());
    (prog, args)
}

pub(super) fn build_gradle_cmd(
    cfg: &IdeRunConfig,
    target_kind: IdeTargetKind,
    cwd: &str,
    cmd_opt: Option<&str>,
    mut args: Vec<String>,
    build_flags: Vec<String>,
    filter: Option<&str>,
) -> (String, Vec<String>) {
    let mvn_csv = csv_list(&cfg.maven_profiles);
    let spring_csv = csv_list(&cfg.spring_profiles);
    if args.is_empty() {
        args.push("test".into());
    }
    args.extend(build_flags);
    if cfg.coverage {
        let has_jacoco = read_local_manifest_head(target_kind, cwd, "build.gradle")
            .is_some_and(|s| crate::scratches::contains_ascii_ci_lower(&s, b"jacoco"))
            || read_local_manifest_head(target_kind, cwd, "build.gradle.kts")
                .is_some_and(|s| crate::scratches::contains_ascii_ci_lower(&s, b"jacoco"));
        if has_jacoco && !args.iter().any(|a| a == "jacocoTestReport") {
            args.push("jacocoTestReport".into());
        }
    }
    if !mvn_csv.is_empty() {
        args.push(format!("-Pprofile={mvn_csv}"));
    }
    if !spring_csv.is_empty() {
        args.push(format!("-Dspring.profiles.active={spring_csv}"));
    }
    if cfg.skip_tests && !args.iter().any(|a| a == "-x") {
        args.extend(["-x".into(), "test".into()]);
    }
    if cfg.offline && !args.iter().any(|a| a == "--offline") {
        args.push("--offline".into());
    }
    if let Some(f) = filter {
        // Gradle selects a method as `Class.method`, not JUnit/Surefire's `Class#method`. A
        // bare method name (a plugin item) matches nothing on its own, so match it in any class.
        let f = f.replace('#', ".");
        let bare_method = !f.contains(['.', '*']) && f.starts_with(|c: char| !c.is_uppercase());
        args.extend([
            "--tests".into(),
            if bare_method { format!("*.{f}") } else { f },
        ]);
    }
    if let Some(explicit) = cmd_opt {
        return (explicit.to_string(), args);
    }
    if target_kind == IdeTargetKind::Ssh {
        let mut sh_args = vec![
            "-c".into(),
            ssh_wrapper_exec("gradlew", "gradle"),
            "otto-gradle".into(),
        ];
        sh_args.extend(args);
        return ("sh".into(), sh_args);
    }
    let prog =
        find_build_wrapper(cwd, "gradlew", &GRADLE_BUILD_FILES).unwrap_or_else(|| "gradle".into());
    (prog, args)
}

/// The remote twin of [`find_build_wrapper`]: a `sh` script that runs `wrapper "$@"` from
/// the nearest folder holding it between the working directory and the target root
/// (`OTTO_TARGET_ROOT`, set by the runner), never above the root; else `fallback` from PATH.
pub(super) fn ssh_wrapper_exec(wrapper: &str, fallback: &str) -> String {
    format!(
        r#"r=${{OTTO_TARGET_ROOT:-$PWD}}; r=${{r%/}}; d=$PWD; while [ ! -x "$d/{wrapper}" ] && [ "$d" != "$r" ] && [ "$d" != / ]; do d=$(dirname "$d"); done; if [ -x "$d/{wrapper}" ]; then exec "$d/{wrapper}" "$@"; fi; exec {fallback} "$@""#
    )
}

/// The build wrapper lives at the top of a multi-module build, above the module the build
/// runs in: look in `cwd`, then up while the parent still belongs to the build (or across
/// intermediate markerless folders for Gradle `projectDir` remappings such as `services/backend`).
pub(crate) fn find_build_wrapper(cwd: &str, wrapper: &str, build_files: &[&str]) -> Option<String> {
    let mut dir = Path::new(cwd);
    loop {
        let candidate = dir.join(wrapper);
        if is_executable_file(&candidate) {
            return Some(if dir == Path::new(cwd) {
                format!("./{wrapper}")
            } else {
                candidate.to_string_lossy().into_owned()
            });
        }
        let Some(parent) = dir.parent() else {
            break;
        };
        dir = parent;
        if !build_files.iter().any(|f| dir.join(f).is_file()) {
            break;
        }
    }
    if wrapper == "gradlew" {
        if let Some(root) = crate::java_workspace::find_owning_gradle_root(Path::new(cwd)) {
            let candidate = root.join(wrapper);
            if is_executable_file(&candidate) {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}

pub(super) fn build_shell_cmd(
    cfg: &IdeRunConfig,
    cmd_opt: Option<&str>,
    args: Vec<String>,
    build_flags: Vec<String>,
) -> (String, Vec<String>) {
    let is_bats = cfg
        .target_path
        .as_deref()
        .is_some_and(|p| p.ends_with(".bats"));
    let prog = cmd_opt
        .unwrap_or(if is_bats { "bats" } else { "bash" })
        .to_string();
    (prog, script_then_args(cfg, build_flags, args))
}

pub(super) fn build_xcode_cmd(
    env_map: &BTreeMap<String, String>,
    cmd_opt: Option<&str>,
    args: Vec<String>,
    build_flags: Vec<String>,
) -> (String, Vec<String>) {
    let prog = cmd_opt.unwrap_or("xcodebuild").to_string();
    let mut out = build_flags;
    out.extend(args);
    if prog == "xcodebuild" && !out.iter().any(|a| a == "-destination") {
        if let Some(udid) = env_map
            .get("OTTO_SIMULATOR_UDID")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| is_valid_mobile_device_id(s))
        {
            // Insert `-destination id=<udid>` right before the final action (`build`/`test`) if present.
            let insert_at = out
                .iter()
                .position(|a| matches!(a.as_str(), "build" | "test" | "clean"))
                .unwrap_or(out.len());
            out.splice(
                insert_at..insert_at,
                ["-destination".to_string(), format!("id={udid}")],
            );
        }
    }
    (prog, out)
}

pub(super) fn build_flutter_cmd(
    env_map: &BTreeMap<String, String>,
    cmd_opt: Option<&str>,
    args: Vec<String>,
    build_flags: Vec<String>,
) -> (String, Vec<String>) {
    let prog = cmd_opt.unwrap_or("flutter").to_string();
    let mut out = if args.is_empty() {
        vec!["run".into()]
    } else {
        args
    };
    out.extend(build_flags);
    let is_run = out.first().map(String::as_str) == Some("run");
    let has_device_flag = out
        .iter()
        .any(|a| a == "-d" || a == "--device-id" || a.starts_with("--device-id="));
    if is_run && !has_device_flag {
        if let Some(did) = env_map
            .get("OTTO_MOBILE_DEVICE_ID")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| is_valid_mobile_device_id(s))
        {
            out.extend(["-d".to_string(), did.to_string()]);
        }
    }
    (prog, out)
}

pub(super) fn build_react_native_cmd(
    env_map: &BTreeMap<String, String>,
    cmd_opt: Option<&str>,
    args: Vec<String>,
    build_flags: Vec<String>,
) -> (String, Vec<String>) {
    let prog = cmd_opt.unwrap_or("npx").to_string();
    let mut out = args;
    out.extend(build_flags);
    let udid = env_map
        .get("OTTO_SIMULATOR_UDID")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| is_valid_mobile_device_id(s));
    if let Some(udid) = udid {
        let is_rn_ios = out.iter().any(|a| a == "run-ios");
        let is_expo_ios = out.iter().any(|a| a == "run:ios");
        let is_cap_ios = out.windows(3).any(|w| w == ["cap", "run", "ios"]);
        if is_rn_ios
            && !out
                .iter()
                .any(|a| a == "--udid" || a.starts_with("--udid="))
        {
            out.extend(["--udid".to_string(), udid.to_string()]);
        } else if is_expo_ios
            && !out
                .iter()
                .any(|a| a == "--device" || a == "-d" || a.starts_with("--device="))
        {
            out.extend(["--device".to_string(), udid.to_string()]);
        } else if is_cap_ios
            && !out
                .iter()
                .any(|a| a == "--target" || a.starts_with("--target="))
        {
            out.extend(["--target".to_string(), udid.to_string()]);
        }
    }
    (prog, out)
}

pub(super) fn build_custom_cmd(
    cmd_opt: Option<&str>,
    args: Vec<String>,
    build_flags: Vec<String>,
) -> (String, Vec<String>) {
    let c = cmd_opt.unwrap_or("echo");
    if args.is_empty() && c.contains(' ') {
        ("sh".into(), vec!["-c".into(), c.to_string()])
    } else {
        let mut out = build_flags;
        out.extend(args);
        (c.to_string(), out)
    }
}
