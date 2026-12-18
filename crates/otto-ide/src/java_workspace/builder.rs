//! Multi-module Java source compilation (`javac -g`) and `-classpath` assembly
//! prioritizing in-project workspace modules ahead of `~/.m2` / Gradle JARs.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use otto_core::{Error, Result};
use regex::Regex;
use sha2::{Digest, Sha256};

use super::{
    parse_pom_module, resolve_external_dep_jar, resolve_m2_repo, scan_java_workspace,
    JavaWorkspaceGraph, WorkspaceJavaModule,
};
use crate::environments::shell_env::collect_safe_non_root_base_env;
use crate::proc_group::{HelperGroup, BUILD_STEP_TIMEOUT, HELPER_OUTPUT_CAP};

thread_local! {
    /// Cancel flag of the [`prepare_java_execution_cancellable`] call running on
    /// this (blocking-pool) thread; every `javac` it starts polls it.
    static JAVAC_CANCEL: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// How often a running `javac` checks for cancellation.
const JAVAC_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone)]
pub struct JavaExecutionPlan {
    pub main_class: String,
    pub classpath: String,
    pub source_roots: Vec<PathBuf>,
    pub compiler_output: String,
}

/// [`prepare_java_execution`] whose `javac` runs are killed (whole process
/// group) once `cancel` is set — the async caller sets it when Stop drops it.
#[allow(clippy::too_many_arguments)]
pub fn prepare_java_execution_cancellable(
    target_file_or_dir: &Path,
    explicit_main_class: Option<&str>,
    include_tests: bool,
    project_roots: &[PathBuf],
    env_map: &BTreeMap<String, String>,
    javac_bin: &str,
    out_base_dir: &Path,
    cancel: Arc<AtomicBool>,
) -> Result<JavaExecutionPlan> {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            JAVAC_CANCEL.with(|c| *c.borrow_mut() = None);
        }
    }
    JAVAC_CANCEL.with(|c| *c.borrow_mut() = Some(cancel));
    let _reset = Reset;
    prepare_java_execution(
        target_file_or_dir,
        explicit_main_class,
        include_tests,
        project_roots,
        env_map,
        javac_bin,
        out_base_dir,
    )
}

/// Compile in-project workspace modules FIRST (`javac -g`) and assemble `-classpath`
/// with in-project classes BEFORE `.m2` / Gradle JARs.
pub fn prepare_java_execution(
    target_file_or_dir: &Path,
    explicit_main_class: Option<&str>,
    include_tests: bool,
    project_roots: &[PathBuf],
    env_map: &BTreeMap<String, String>,
    javac_bin: &str,
    out_base_dir: &Path,
) -> Result<JavaExecutionPlan> {
    let cp_sep = if cfg!(windows) { ";" } else { ":" };
    // A main in test sources (Spring Boot's `TestApplication`) runs from the test source set.
    let target_str = target_file_or_dir.to_string_lossy();
    let include_tests = include_tests
        || target_str.contains("/src/test/java")
        || target_str.contains("/src/test/kotlin");
    let graph = scan_java_workspace(project_roots);
    let m2_repo = resolve_m2_repo(env_map);
    fs::create_dir_all(out_base_dir)
        .map_err(|e| Error::Internal(format!("create java build dir: {e}")))?;

    let mut in_project_cp: Vec<String> = Vec::new();
    let mut external_jars: Vec<String> = Vec::new();
    let mut source_roots: Vec<PathBuf> = Vec::new();
    let mut compiler_logs: Vec<String> = Vec::new();

    if let Some(owner) = graph.owning_module(target_file_or_dir) {
        let build_cp_res =
            maven_module_classpath(owner, &graph, env_map, out_base_dir, include_tests).or_else(
                || gradle_module_classpath(owner, &graph, env_map, out_base_dir, include_tests),
            );
        // A module whose deps Maven/Gradle can't resolve (an attached repo that was never
        // installed) still gets the javac/kotlinc build below; if that fails too, the build
        // tool's error is the one to show.
        let build_tool_err = match build_cp_res {
            Some(Err(e)) => Some(e),
            Some(Ok(cp)) => {
                let mut srcs = Vec::new();
                for dir in owner.main_src_dirs.iter().chain(&owner.test_src_dirs) {
                    if dir.is_dir() {
                        collect_jvm_files_rec(dir, &mut srcs);
                    }
                }
                // Every workspace module's sources, so stepping into a sibling module maps.
                for m in &graph.modules {
                    source_roots.extend(m.main_src_dirs.iter().chain(&m.test_src_dirs).cloned());
                }
                let main_class =
                    resolve_main_class(explicit_main_class, target_file_or_dir, &srcs)?;
                return Ok(JavaExecutionPlan {
                    main_class,
                    classpath: cp.join(cp_sep),
                    source_roots,
                    compiler_output: String::new(),
                });
            }
            None => None,
        };
        let mut compiled_mods: HashMap<String, PathBuf> = HashMap::new();
        let mut visiting: HashSet<String> = HashSet::new();
        let legacy = (|| -> Result<JavaExecutionPlan> {
            compile_dep_tree(
                owner,
                &graph,
                m2_repo.as_deref(),
                javac_bin,
                env_map,
                out_base_dir,
                cp_sep,
                &mut visiting,
                &mut compiled_mods,
                &mut in_project_cp,
                &mut external_jars,
                &mut source_roots,
                &mut compiler_logs,
            )?;

            let owner_out = out_base_dir.join(sanitize_slug(&owner.key));
            fs::create_dir_all(&owner_out)
                .map_err(|e| Error::Internal(format!("create target module classes dir: {e}")))?;
            let mut owner_srcs = Vec::new();
            let mut owner_kt_srcs = Vec::new();
            for sdir in &owner.main_src_dirs {
                if sdir.is_dir() {
                    source_roots.push(sdir.clone());
                    collect_java_files_rec(sdir, &mut owner_srcs);
                    collect_kotlin_files_rec(sdir, &mut owner_kt_srcs);
                }
            }
            if include_tests {
                for tdir in &owner.test_src_dirs {
                    if tdir.is_dir() {
                        source_roots.push(tdir.clone());
                        collect_java_files_rec(tdir, &mut owner_srcs);
                        collect_kotlin_files_rec(tdir, &mut owner_kt_srcs);
                    }
                }
            }
            if target_file_or_dir.is_file() {
                match target_file_or_dir.extension().and_then(|s| s.to_str()) {
                    Some("java")
                        if !owner_srcs.iter().any(|p| same_file(p, target_file_or_dir)) =>
                    {
                        owner_srcs.push(target_file_or_dir.to_path_buf());
                    }
                    Some("kt")
                        if !owner_kt_srcs
                            .iter()
                            .any(|p| same_file(p, target_file_or_dir)) =>
                    {
                        owner_kt_srcs.push(target_file_or_dir.to_path_buf());
                    }
                    _ => {}
                }
            }

            let mut build_cp: Vec<String> = Vec::new();
            build_cp.extend(in_project_cp.iter().cloned());
            build_cp.extend(external_jars.iter().cloned());
            for existing_rel in [
                "target/classes",
                "build/classes/kotlin/main",
                "build/classes/java/main",
                "build/resources/main",
            ] {
                let ex = owner.dir.join(existing_rel);
                if ex.is_dir() {
                    build_cp.push(ex.to_string_lossy().into_owned());
                }
            }
            if !owner_srcs.is_empty() {
                run_javac(
                    javac_bin,
                    &owner_out,
                    &build_cp.join(cp_sep),
                    &owner_srcs,
                    env_map,
                    &mut compiler_logs,
                )?;
            }
            let mut kt_runtime_jars: Vec<String> = Vec::new();
            if !owner_kt_srcs.is_empty() {
                let mut kt_cp = vec![owner_out.to_string_lossy().into_owned()];
                kt_cp.extend(build_cp.iter().cloned());
                let kotlinc_bin = resolve_kotlinc_bin(env_map).ok_or_else(|| {
                    Error::Invalid(
                        "Kotlin sources require Gradle (`./gradlew`/`gradle`) or `kotlinc` (install Kotlin SDK via IDE → Toolchains)".into(),
                    )
                })?;
                run_kotlinc(
                    &kotlinc_bin,
                    &owner_out,
                    &kt_cp.join(cp_sep),
                    &owner_kt_srcs,
                    false,
                    env_map,
                    &mut compiler_logs,
                )?;
                kt_runtime_jars.extend(kotlin_stdlib_jars_for(&kotlinc_bin, env_map));
            }

            let mut final_cp = Vec::with_capacity(
                1 + owner.resource_dirs.len()
                    + in_project_cp.len()
                    + external_jars.len()
                    + kt_runtime_jars.len(),
            );
            final_cp.push(owner_out.to_string_lossy().into_owned());
            let test_resources = include_tests.then(|| owner.dir.join("src/test/resources"));
            for rdir in test_resources.iter().chain(&owner.resource_dirs) {
                if rdir.is_dir() {
                    final_cp.push(rdir.to_string_lossy().into_owned());
                }
            }
            final_cp.extend(in_project_cp);
            final_cp.extend(external_jars);
            if !kt_runtime_jars.is_empty() {
                let mut seen_cp: std::collections::HashSet<String> =
                    final_cp.iter().cloned().collect();
                for jar in kt_runtime_jars {
                    if seen_cp.insert(jar.clone()) {
                        final_cp.push(jar);
                    }
                }
            }
            for existing_rel in [
                "target/classes",
                "target/test-classes",
                "build/classes/kotlin/test",
                "build/classes/kotlin/main",
                "build/classes/java/test",
                "build/classes/java/main",
                "build/resources/test",
                "build/resources/main",
            ] {
                let ex = owner.dir.join(existing_rel);
                if ex.is_dir() && (include_tests || !existing_rel.contains("test")) {
                    let s = ex.to_string_lossy().into_owned();
                    if !final_cp.contains(&s) {
                        final_cp.push(s);
                    }
                }
            }

            let mut all_srcs = owner_srcs;
            all_srcs.extend(owner_kt_srcs);
            let main_class =
                resolve_main_class(explicit_main_class, target_file_or_dir, &all_srcs)?;
            Ok(JavaExecutionPlan {
                main_class,
                classpath: final_cp.join(cp_sep),
                source_roots,
                compiler_output: compiler_logs.join("\n"),
            })
        })();
        return match (legacy, build_tool_err) {
            (Err(_), Some(bt_err)) => Err(bt_err),
            (legacy, _) => legacy,
        };
    }

    // Standalone `.java` or `.kt` file / directory (no `pom.xml` or `build.gradle`)
    let target_file = if target_file_or_dir.is_file() {
        target_file_or_dir.to_path_buf()
    } else {
        let mut found = Vec::new();
        collect_jvm_files_rec(target_file_or_dir, &mut found);
        found.into_iter().next().ok_or_else(|| {
            Error::Invalid(format!(
                "no .java or .kt source files found in '{}'",
                target_file_or_dir.display()
            ))
        })?
    };
    let parent_dir = target_file
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    source_roots.push(parent_dir.clone());
    let is_kt_target = target_file
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e == "kt");
    if is_kt_target {
        let mut peer_kt = Vec::new();
        collect_kotlin_files_shallow(&parent_dir, &mut peer_kt);
        if !peer_kt.iter().any(|p| same_file(p, &target_file)) {
            peer_kt.push(target_file.clone());
        }
        let kotlinc_bin = resolve_kotlinc_bin(env_map).ok_or_else(|| {
            Error::Invalid(
                "kotlinc not found; install the Kotlin SDK via IDE → Toolchains to run/debug standalone .kt files".into(),
            )
        })?;
        let out_jar = out_base_dir.join(format!(
            "__standalone_{}.jar",
            sanitize_slug(
                target_file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("main")
            )
        ));
        run_kotlinc(
            &kotlinc_bin,
            &out_jar,
            "",
            &peer_kt,
            true,
            env_map,
            &mut compiler_logs,
        )?;
        let main_class = resolve_main_class(explicit_main_class, &target_file, &peer_kt)?;
        return Ok(JavaExecutionPlan {
            main_class,
            classpath: out_jar.to_string_lossy().into_owned(),
            source_roots,
            compiler_output: compiler_logs.join("\n"),
        });
    }
    let mut peer_srcs = Vec::new();
    collect_java_files_shallow(&parent_dir, &mut peer_srcs);
    if !peer_srcs.iter().any(|p| same_file(p, &target_file)) {
        peer_srcs.push(target_file.clone());
    }
    let out_single = out_base_dir.join("__standalone");
    fs::create_dir_all(&out_single)
        .map_err(|e| Error::Internal(format!("create standalone classes dir: {e}")))?;
    run_javac(
        javac_bin,
        &out_single,
        "",
        &peer_srcs,
        env_map,
        &mut compiler_logs,
    )?;
    let main_class = resolve_main_class(explicit_main_class, &target_file, &peer_srcs)?;
    Ok(JavaExecutionPlan {
        main_class,
        classpath: out_single.to_string_lossy().into_owned(),
        source_roots,
        compiler_output: compiler_logs.join("\n"),
    })
}

/// How many lines of build-tool output an error carries (the rest is noise).
const ERROR_LINES: usize = 20;

fn first_lines(text: &str) -> String {
    let lines: Vec<&str> = text.trim().lines().collect();
    let mut out = lines[..lines.len().min(ERROR_LINES)].join("\n");
    if lines.len() > ERROR_LINES {
        out.push_str(&format!("\n… ({} more lines)", lines.len() - ERROR_LINES));
    }
    out
}

/// Maven's own classpath for a module with a `pom.xml`: `target/classes:<deps but test>`
/// after `compile` for an app launch (BUG2-6), or
/// `target/test-classes:target/classes:<test deps>` after `test-compile` for a test.
/// Maven resolves parents, BOMs and transitive deps, which a
/// hand-built javac classpath gets wrong. `None` when the module has no pom, no
/// `mvnw` / `mvn` is available, or it depends on an attached module outside its
/// reactor (the caller falls back to javac).
fn maven_module_classpath(
    owner: &WorkspaceJavaModule,
    graph: &JavaWorkspaceGraph,
    env_map: &BTreeMap<String, String>,
    out_base_dir: &Path,
    include_tests: bool,
) -> Option<Result<Vec<String>>> {
    let module_dir = owner.dir.as_path();
    if !module_dir.join("pom.xml").is_file() {
        return None;
    }
    let reactor = crate::lsp_host::servers::climb_to_build_root("java", module_dir, &|_| true);
    // Maven would build against that module's `~/.m2` copy and run stale code (or spend
    // a failed resolve first); the javac build puts its local sources first.
    if depends_outside(owner, graph, &reactor) {
        return None;
    }
    let mvn = crate::environments::find_build_wrapper(
        &module_dir.to_string_lossy(),
        "mvnw",
        &["pom.xml"],
    )
    .map(PathBuf::from)
    .or_else(|| {
        let path = env_map.get("PATH")?;
        crate::toolchains::find_executable_in(
            &std::env::split_paths(path).collect::<Vec<_>>(),
            &["mvn"],
        )
    })?;
    let cp_file = out_base_dir.join(format!(
        "{}.classpath",
        sanitize_slug(&module_dir.to_string_lossy())
    ));
    let _ = fs::remove_file(&cp_file);
    let mut cmd = Command::new(&mvn);
    // Build from the reactor root (`-pl <module> -am`) so sibling modules come from
    // their sources, not from a stale or missing `~/.m2` copy. With `-am` every
    // upstream module writes the output file first; the target module writes it last.
    cmd.current_dir(&reactor);
    if let Ok(rel) = module_dir.strip_prefix(&reactor) {
        if !rel.as_os_str().is_empty() {
            cmd.arg("-pl").arg(rel).arg("-am");
        }
    }
    // An app launch gets every scope but test (provided too, as spring-boot:run does). The
    // plugin can't exclude test scope alone, so `dependency:list` names the test JARs to drop.
    let list_file = cp_file.with_extension("scopes");
    let _ = fs::remove_file(&list_file);
    let phase = if include_tests {
        "test-compile"
    } else {
        "compile"
    };
    cmd.args(["-q", "-B", phase, "dependency:build-classpath"]);
    if !include_tests {
        cmd.arg("dependency:list");
        cmd.arg(format!("-DoutputFile={}", list_file.display()));
        cmd.arg("-DoutputAbsoluteArtifactFilename=true");
    }
    cmd.arg(format!("-Dmdep.outputFile={}", cp_file.display()));
    // The javac fallback reads the same repo, so both resolve the same JARs.
    if let Some(repo) = super::explicit_m2_repo(env_map) {
        cmd.arg(format!("-Dmaven.repo.local={}", repo.display()));
    }
    Some((|| {
        let (status, output) = run_build_tool(cmd, env_map, "mvn")?;
        if !status.success() {
            return Err(Error::Invalid(format!(
                "Maven could not build the module (mvn {phase} dependency:build-classpath):\n{}",
                first_lines(&output)
            )));
        }
        let deps = fs::read_to_string(&cp_file).unwrap_or_default();
        // `   g:a:jar:1.0:test:/m2/…/a-1.0.jar -- module a [auto]`
        let scopes = fs::read_to_string(&list_file).unwrap_or_default();
        let test_jars: HashSet<&str> = scopes
            .lines()
            .filter_map(|l| {
                let l = l.split(" -- ").next()?.trim();
                let (coords, path) = l.split_at(l.find(":/")?);
                (coords.rsplit(':').next() == Some("test")).then_some(&path[1..])
            })
            .collect();
        let outputs: &[&str] = if include_tests {
            &["target/test-classes", "target/classes"]
        } else {
            &["target/classes"]
        };
        let mut cp: Vec<String> = outputs
            .iter()
            .map(|d| module_dir.join(d).to_string_lossy().into_owned())
            .collect();
        cp.extend(
            deps.trim()
                .split(if cfg!(windows) { ';' } else { ':' })
                .filter(|s| !s.is_empty() && !test_jars.contains(s))
                .map(str::to_string),
        );
        Ok(cp)
    })())
}

/// Gradle's own classpath for a module with `build.gradle` / `build.gradle.kts`:
/// runs `classes` (or `testClasses`) + a lightweight init-script task that writes
/// the resolved runtime classpath (compiling Kotlin + Java + resources) to a file.
fn gradle_module_classpath(
    owner: &WorkspaceJavaModule,
    graph: &JavaWorkspaceGraph,
    env_map: &BTreeMap<String, String>,
    out_base_dir: &Path,
    include_tests: bool,
) -> Option<Result<Vec<String>>> {
    let module_dir = owner.dir.as_path();
    if !module_dir.join("build.gradle.kts").is_file() && !module_dir.join("build.gradle").is_file()
    {
        return None;
    }
    let gradle_root = find_owning_gradle_root(module_dir).unwrap_or_else(|| {
        crate::lsp_host::servers::climb_to_build_root("kotlin", module_dir, &|_| true)
    });
    if depends_outside(owner, graph, &gradle_root) {
        return None;
    }
    let root_wrapper = gradle_root.join("gradlew");
    let gradle_bin = if crate::toolchains::is_executable_file(&root_wrapper) {
        Some(root_wrapper)
    } else {
        crate::environments::find_build_wrapper(
            &module_dir.to_string_lossy(),
            "gradlew",
            &[
                "build.gradle.kts",
                "build.gradle",
                "settings.gradle.kts",
                "settings.gradle",
            ],
        )
        .map(PathBuf::from)
    }
    .or_else(|| {
        let path = env_map.get("PATH")?;
        crate::toolchains::find_executable_in(
            &std::env::split_paths(path).collect::<Vec<_>>(),
            &["gradle"],
        )
    })?;

    let slug = sanitize_slug(&module_dir.to_string_lossy());
    let cp_file = out_base_dir.join(format!("{slug}.gradle.classpath"));
    let init_script = out_base_dir.join(format!("{slug}.otto-cp.init.gradle"));
    let _ = fs::remove_file(&cp_file);
    let escaped_cp = cp_file
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('\'', "\\'");
    // BUG2-6: select ONLY `main` sourceSet for application launches (`include_tests == false`)
    // so `src/test/resources` never overrides production config; reserve `test` for test runs.
    // BUG2-7: compute `cpValue` during configuration (never call `project.extensions` inside
    // `doLast`) AND pass `--no-configuration-cache` when supported (Gradle >= 6.6, BUG3-4).
    let source_set_expr = if include_tests {
        r#"ss.findByName("test") ?: ss.findByName("main")"#
    } else {
        r#"ss.findByName("main")"#
    };
    let init_body = format!(
        r#"allprojects {{
    tasks.register("ottoPrintClasspath") {{
        def outFile = new File('{escaped_cp}')
        def ss = project.extensions.findByName("sourceSets")
        def cpValue = ""
        if (ss != null) {{
            def target = {source_set_expr}
            if (target != null) {{
                cpValue = target.runtimeClasspath.asPath
            }}
        }}
        doLast {{
            outFile.text = cpValue
        }}
    }}
}}
"#
    );
    if let Err(e) = crate::atomic_fs::atomic_write_bytes(&init_script, init_body.as_bytes()) {
        return Some(Err(Error::Internal(format!(
            "write gradle classpath init script: {e}"
        ))));
    }

    let task_prefix = resolve_gradle_project_path(&gradle_root, module_dir);
    let compile_task = if include_tests {
        format!("{task_prefix}testClasses")
    } else {
        format!("{task_prefix}classes")
    };
    let print_task = format!("{task_prefix}ottoPrintClasspath");

    let try_no_cfg_cache = gradle_wrapper_supports_no_configuration_cache(&gradle_root);
    let build_cmd = |with_no_cfg_cache: bool| {
        let mut cmd = Command::new(&gradle_bin);
        cmd.current_dir(&gradle_root);
        cmd.args(["-q", "--console=plain"]);
        if with_no_cfg_cache {
            cmd.arg("--no-configuration-cache");
        }
        cmd.arg("--init-script");
        cmd.arg(&init_script);
        cmd.arg(&compile_task);
        cmd.arg(&print_task);
        cmd
    };

    Some((|| {
        let (mut status, mut output) =
            run_build_tool(build_cmd(try_no_cfg_cache), env_map, "gradle")?;
        // BUG3-4: older Gradle (< 6.6, e.g. 6.5.1) rejects `--no-configuration-cache` because
        // configuration-cache was an enum option before 6.6. Retry cleanly without that flag.
        if !status.success()
            && try_no_cfg_cache
            && output.contains("Unknown command-line option '--no-configuration-cache'")
        {
            let _ = fs::remove_file(&cp_file);
            (status, output) = run_build_tool(build_cmd(false), env_map, "gradle")?;
        }
        if !status.success() {
            return Err(Error::Invalid(format!(
                "Gradle could not build the module (gradle {compile_task}):\n{}",
                first_lines(&output)
            )));
        }
        let deps = fs::read_to_string(&cp_file).unwrap_or_default();
        let mut cp: Vec<String> = Vec::new();
        let output_rels: &[&str] = if include_tests {
            &[
                "build/classes/kotlin/test",
                "build/classes/java/test",
                "build/resources/test",
                "build/classes/kotlin/main",
                "build/classes/java/main",
                "build/resources/main",
            ]
        } else {
            &[
                "build/classes/kotlin/main",
                "build/classes/java/main",
                "build/resources/main",
            ]
        };
        for rel in output_rels {
            let d = module_dir.join(rel);
            if d.is_dir() {
                cp.push(d.to_string_lossy().into_owned());
            }
        }
        for entry in deps
            .trim()
            .split(if cfg!(windows) { ';' } else { ':' })
            .filter(|s| !s.is_empty())
        {
            if !cp.iter().any(|c| c == entry) {
                cp.push(entry.to_string());
            }
        }
        Ok(cp)
    })())
}

/// Returns `false` when `gradle/wrapper/gradle-wrapper.properties` pins a Gradle release
/// older than 6.6 (which predates the boolean `--no-configuration-cache` option, BUG3-4).
pub(crate) fn gradle_wrapper_supports_no_configuration_cache(gradle_root: &Path) -> bool {
    let props_path = gradle_root.join("gradle/wrapper/gradle-wrapper.properties");
    let Ok(raw) = fs::read_to_string(&props_path) else {
        return true;
    };
    static RE_GRADLE_WRAPPER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"gradle-(\d+)\.(\d+)(?:\.\d+)?(?:-[A-Za-z0-9.]+)?\.zip")
            .expect("valid static regex")
    });
    let re = &*RE_GRADLE_WRAPPER;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        if let Some(cap) = re.captures(trimmed) {
            if let (Ok(maj), Ok(min)) = (cap[1].parse::<u32>(), cap[2].parse::<u32>()) {
                return (maj, min) >= (6, 6);
            }
        }
    }
    true
}

/// Strip `//` line comments and `/* ... */` block comments from Groovy/Kotlin Gradle
/// settings files while preserving single- and double-quoted string literals (BUG3-3).
pub(super) fn strip_gradle_comments(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut in_dq = false;
    let mut in_sq = false;
    let mut block_depth = 0usize;
    while i < len {
        let b = bytes[i];
        if block_depth > 0 {
            if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                block_depth += 1;
                i += 2;
            } else if b == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                block_depth -= 1;
                out.push(' ');
                i += 2;
            } else {
                if b == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        if in_dq {
            if b == b'\\' && i + 1 < len {
                out.push(bytes[i] as char);
                out.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if b == b'"' {
                in_dq = false;
            }
            if let Some(ch) = raw[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                i += 1;
            }
            continue;
        }
        if in_sq {
            if b == b'\\' && i + 1 < len {
                out.push(bytes[i] as char);
                out.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if b == b'\'' {
                in_sq = false;
            }
            if let Some(ch) = raw[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            block_depth = 1;
            i += 2;
            continue;
        }
        if b == b'"' {
            in_dq = true;
            out.push('"');
            i += 1;
            continue;
        }
        if b == b'\'' {
            in_sq = true;
            out.push('\'');
            i += 1;
            continue;
        }
        if let Some(ch) = raw[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            i += 1;
        }
    }
    out
}

fn normalize_gradle_project_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches(':');
    if trimmed.is_empty() {
        ":".to_string()
    } else {
        format!(":{trimmed}")
    }
}

/// Parse active (uncommented) `include(...)` / `include '...'` project paths from
/// already comment-stripped Gradle settings text.
fn parse_gradle_included_projects_stripped(stripped: &str) -> Vec<String> {
    static RE_Q: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"['"]([^'"]+)['"]"#).expect("valid static regex"));
    static RE_PAREN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)\binclude\s*\(([^)]+)\)"#).expect("valid static regex"));
    static RE_GROOVY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?m)\binclude\s+([^(\n]+)"#).expect("valid static regex"));
    let q_re = &*RE_Q;
    let paren_re = &*RE_PAREN;
    let groovy_re = &*RE_GROOVY;
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for cap in paren_re.captures_iter(stripped) {
        for q in q_re.captures_iter(&cap[1]) {
            let p = normalize_gradle_project_path(&q[1]);
            if seen.insert(p.clone()) {
                out.push(p);
            }
        }
    }
    for cap in groovy_re.captures_iter(stripped) {
        for q in q_re.captures_iter(&cap[1]) {
            let p = normalize_gradle_project_path(&q[1]);
            if seen.insert(p.clone()) {
                out.push(p);
            }
        }
    }
    out
}

/// Parse active (uncommented) `include(...)` / `include '...'` project paths from
/// `settings.gradle` / `settings.gradle.kts` (BUG3-3).
pub(super) fn parse_gradle_included_projects(raw: &str) -> Vec<String> {
    let stripped = strip_gradle_comments(raw);
    parse_gradle_included_projects_stripped(&stripped)
}

/// Parse explicit, active (uncommented) `project(":api").projectDir = file("services/backend")`
/// remappings AND included project list from a single comment-strip pass.
fn parse_gradle_settings_projects(raw: &str) -> (Vec<String>, Vec<(String, String)>) {
    static RE_PROJ_DIR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"project\s*\(\s*['"](:[^'"]+)['"]\s*\)\s*\.projectDir\s*=\s*(?:new\s+)?(?:file|File)\s*\(\s*(?:(?:rootDir|settingsDir)\s*,\s*)?['"]([^'"]+)['"]\s*\)"#,
        )
        .expect("valid static regex")
    });
    let re = &*RE_PROJ_DIR;
    let stripped = strip_gradle_comments(raw);
    let included = parse_gradle_included_projects_stripped(&stripped);
    let included_set: HashSet<&str> = included.iter().map(String::as_str).collect();
    let overrides = re
        .captures_iter(&stripped)
        .filter_map(|cap| {
            let proj = normalize_gradle_project_path(&cap[1]);
            if !included_set.is_empty() && !included_set.contains(proj.as_str()) {
                return None;
            }
            Some((proj, cap[2].trim().to_string()))
        })
        .collect();
    (included, overrides)
}

/// Parse explicit, active (uncommented) `project(":api").projectDir = file("services/backend")`
/// remappings from `settings.gradle` / `settings.gradle.kts`, restricted strictly to projects
/// that are actually included by an active `include(...)` statement (BUG3-3).
pub(super) fn parse_gradle_project_dir_overrides(raw: &str) -> Vec<(String, String)> {
    parse_gradle_settings_projects(raw).1
}

/// Find the owning Gradle build root for `module_dir` even when intermediate parent
/// folders (e.g. `services/` in `project(":api").projectDir = file("services/backend")`)
/// contain no Gradle build markers themselves (BUG-14).
pub(crate) fn find_owning_gradle_root(module_dir: &Path) -> Option<PathBuf> {
    let canon_mod = fs::canonicalize(module_dir).unwrap_or_else(|_| module_dir.to_path_buf());
    if canon_mod.join("settings.gradle.kts").is_file()
        || canon_mod.join("settings.gradle").is_file()
    {
        return Some(canon_mod);
    }
    let mut cur = canon_mod.parent();
    for _ in 0..8 {
        let Some(anc) = cur else {
            break;
        };
        for fname in ["settings.gradle.kts", "settings.gradle"] {
            let sp = anc.join(fname);
            let Ok(raw) = fs::read_to_string(&sp) else {
                continue;
            };
            let (included, overrides) = parse_gradle_settings_projects(&raw);
            let override_set: HashSet<&str> = overrides.iter().map(|(p, _)| p.as_str()).collect();
            for (_, raw_dir) in &overrides {
                let cand = if Path::new(raw_dir).is_absolute() {
                    PathBuf::from(raw_dir)
                } else {
                    anc.join(raw_dir)
                };
                let canon_cand = fs::canonicalize(&cand).unwrap_or(cand);
                if canon_cand == canon_mod {
                    return Some(anc.to_path_buf());
                }
            }
            for inc in included {
                if override_set.contains(inc.as_str()) {
                    continue;
                }
                let default_dir = anc.join(inc.replace(':', "/").trim_start_matches('/'));
                let canon_def = fs::canonicalize(&default_dir).unwrap_or(default_dir);
                if canon_def == canon_mod {
                    return Some(anc.to_path_buf());
                }
            }
        }
        cur = anc.parent();
    }
    None
}

/// Resolve the Gradle task prefix (`""` for root project, `":api:"` for a subproject),
/// honoring explicit active `project(":api").projectDir = file("backend")` remappings in
/// `settings.gradle.kts` / `settings.gradle` before falling back to relative directory paths.
pub(crate) fn resolve_gradle_project_path(gradle_root: &Path, module_dir: &Path) -> String {
    let canon_root = fs::canonicalize(gradle_root).unwrap_or_else(|_| gradle_root.to_path_buf());
    let canon_mod = fs::canonicalize(module_dir).unwrap_or_else(|_| module_dir.to_path_buf());
    if canon_mod == canon_root {
        return String::new();
    }
    for fname in ["settings.gradle.kts", "settings.gradle"] {
        let Ok(raw) = fs::read_to_string(gradle_root.join(fname)) else {
            continue;
        };
        for (proj_path, raw_dir) in parse_gradle_project_dir_overrides(&raw) {
            let cand = if Path::new(&raw_dir).is_absolute() {
                PathBuf::from(&raw_dir)
            } else {
                gradle_root.join(&raw_dir)
            };
            let canon_cand = fs::canonicalize(&cand).unwrap_or(cand);
            if canon_cand == canon_mod {
                let clean = proj_path.trim_end_matches(':');
                return format!("{clean}:");
            }
        }
    }
    match canon_mod.strip_prefix(&canon_root) {
        Ok(rel) if !rel.as_os_str().is_empty() => {
            let segs: Vec<String> = rel
                .components()
                .filter_map(|c| c.as_os_str().to_str().map(String::from))
                .collect();
            if segs.is_empty() {
                String::new()
            } else {
                format!(":{}:", segs.join(":"))
            }
        }
        _ => String::new(),
    }
}

fn resolve_kotlinc_bin(env_map: &BTreeMap<String, String>) -> Option<String> {
    if let Some(kh) = env_map.get("KOTLIN_HOME").filter(|s| !s.trim().is_empty()) {
        let cand = Path::new(kh.trim().trim_end_matches('/')).join("bin/kotlinc");
        if crate::toolchains::is_executable_file(&cand) {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    if let Some(path) = env_map.get("PATH") {
        let dirs: Vec<PathBuf> = std::env::split_paths(path).collect();
        if let Some(hit) = crate::toolchains::find_executable_in(&dirs, &["kotlinc"]) {
            return Some(hit.to_string_lossy().into_owned());
        }
    }
    None
}

fn kotlin_stdlib_jars_for(kotlinc_bin: &str, env_map: &BTreeMap<String, String>) -> Vec<String> {
    let mut dirs = Vec::new();
    if let Some(kh) = env_map.get("KOTLIN_HOME").filter(|s| !s.trim().is_empty()) {
        dirs.push(Path::new(kh.trim().trim_end_matches('/')).join("lib"));
    }
    if let Some(lib) = Path::new(kotlinc_bin)
        .parent()
        .and_then(|b| b.parent())
        .map(|home| home.join("lib"))
    {
        dirs.push(lib);
    }
    let mut jars = Vec::new();
    for d in dirs {
        for name in ["kotlin-stdlib.jar", "kotlin-reflect.jar"] {
            let j = d.join(name);
            if j.is_file() {
                let s = j.to_string_lossy().into_owned();
                if !jars.contains(&s) {
                    jars.push(s);
                }
            }
        }
    }
    jars
}

fn run_kotlinc(
    kotlinc_bin: &str,
    out_target: &Path,
    cp: &str,
    srcs: &[PathBuf],
    include_runtime: bool,
    env_map: &BTreeMap<String, String>,
    logs: &mut Vec<String>,
) -> Result<()> {
    let mut cmd = Command::new(kotlinc_bin);
    if include_runtime {
        cmd.arg("-include-runtime");
    }
    cmd.arg("-d").arg(out_target);
    if !cp.is_empty() {
        cmd.arg("-cp").arg(cp);
    }
    for s in srcs {
        cmd.arg(s);
    }
    let (status, combined) = run_build_tool(cmd, env_map, "kotlinc")?;
    if !combined.trim().is_empty() {
        logs.push(combined.trim().to_string());
    }
    if !status.success() {
        return Err(Error::Invalid(format!(
            "kotlinc compilation failed:\n{}",
            first_lines(&combined)
        )));
    }
    Ok(())
}

/// Whether `owner` (transitively) depends on a workspace module outside `reactor`.
fn depends_outside(
    owner: &WorkspaceJavaModule,
    graph: &JavaWorkspaceGraph,
    reactor: &Path,
) -> bool {
    let mut seen = HashSet::new();
    let mut stack = vec![owner];
    while let Some(m) = stack.pop() {
        for d in &m.dependencies {
            let Some(dep) = graph.find_dep(&d.group_id, &d.artifact_id) else {
                continue;
            };
            if !dep.dir.starts_with(reactor) {
                return true;
            }
            if seen.insert(&dep.key) {
                stack.push(dep);
            }
        }
    }
    false
}

/// Run a build tool in its own process group with the run env, cancellable
/// like `javac`; returns its exit status and combined (tail-capped) output.
fn run_build_tool(
    mut cmd: Command,
    env_map: &BTreeMap<String, String>,
    label: &str,
) -> Result<(std::process::ExitStatus, String)> {
    cmd.env_clear();
    if !env_map.contains_key("PATH") {
        cmd.envs(collect_safe_non_root_base_env());
    }
    cmd.envs(env_map);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let child = cmd
        .spawn()
        .map_err(|e| Error::Internal(format!("failed to execute '{label}': {e}")))?;
    let cancel = JAVAC_CANCEL.with(|c| c.borrow().clone());
    let output = wait_javac(child, BUILD_STEP_TIMEOUT, cancel.as_deref())?;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status, combined))
}

#[allow(clippy::too_many_arguments)]
fn compile_dep_tree(
    module: &WorkspaceJavaModule,
    graph: &JavaWorkspaceGraph,
    m2_repo: Option<&Path>,
    javac_bin: &str,
    env_map: &BTreeMap<String, String>,
    out_base_dir: &Path,
    cp_sep: &str,
    visiting: &mut HashSet<String>,
    compiled_mods: &mut HashMap<String, PathBuf>,
    in_project_cp: &mut Vec<String>,
    external_jars: &mut Vec<String>,
    source_roots: &mut Vec<PathBuf>,
    compiler_logs: &mut Vec<String>,
) -> Result<()> {
    if !visiting.insert(module.key.clone()) {
        return Ok(());
    }
    for dep in &module.dependencies {
        if let Some(in_proj) = graph.find_dep(&dep.group_id, &dep.artifact_id) {
            if in_proj.dir != module.dir {
                compile_dep_tree(
                    in_proj,
                    graph,
                    m2_repo,
                    javac_bin,
                    env_map,
                    out_base_dir,
                    cp_sep,
                    visiting,
                    compiled_mods,
                    in_project_cp,
                    external_jars,
                    source_roots,
                    compiler_logs,
                )?;
                let out_dir = if let Some(existing) = compiled_mods.get(&in_proj.key) {
                    existing.clone()
                } else {
                    let mod_out = out_base_dir.join(sanitize_slug(&in_proj.key));
                    fs::create_dir_all(&mod_out).map_err(|e| {
                        Error::Internal(format!("create module out '{}': {e}", in_proj.key))
                    })?;
                    let mut srcs = Vec::new();
                    for sdir in &in_proj.main_src_dirs {
                        if sdir.is_dir() {
                            if !source_roots.contains(sdir) {
                                source_roots.push(sdir.clone());
                            }
                            collect_java_files_rec(sdir, &mut srcs);
                        }
                    }
                    if !srcs.is_empty() {
                        let mut dep_cp = in_project_cp.clone();
                        dep_cp.extend(external_jars.iter().cloned());
                        run_javac(
                            javac_bin,
                            &mod_out,
                            &dep_cp.join(cp_sep),
                            &srcs,
                            env_map,
                            compiler_logs,
                        )?;
                    }
                    compiled_mods.insert(in_proj.key.clone(), mod_out.clone());
                    mod_out
                };
                let out_str = out_dir.to_string_lossy().into_owned();
                if !in_project_cp.contains(&out_str) {
                    in_project_cp.push(out_str);
                }
                for rdir in &in_proj.resource_dirs {
                    if rdir.is_dir() {
                        let rs = rdir.to_string_lossy().into_owned();
                        if !in_project_cp.contains(&rs) {
                            in_project_cp.push(rs);
                        }
                    }
                }
                continue;
            }
        }
        if let Some(jar) = resolve_external_dep_jar(dep, m2_repo, false) {
            let js = jar.to_string_lossy().into_owned();
            if !external_jars.contains(&js) {
                external_jars.push(js);
            }
            let pom_in_m2 = jar.with_extension("pom");
            if let Ok(pom_raw) = fs::read_to_string(&pom_in_m2) {
                let (m2_mod, _) = parse_pom_module(
                    pom_in_m2.parent().unwrap_or_else(|| Path::new(".")),
                    &pom_raw,
                );
                let mut seen_ext: std::collections::HashSet<String> =
                    external_jars.iter().cloned().collect();
                for trans in &m2_mod.dependencies {
                    if graph
                        .find_dep(&trans.group_id, &trans.artifact_id)
                        .is_none()
                    {
                        if let Some(tjar) = resolve_external_dep_jar(trans, m2_repo, false) {
                            let ts = tjar.to_string_lossy().into_owned();
                            if seen_ext.insert(ts.clone()) {
                                external_jars.push(ts);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn compute_javac_stamp(javac_bin: &str, cp: &str, srcs: &[PathBuf]) -> String {
    let mut sorted: Vec<String> = srcs
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    sorted.sort();
    let mut hasher = Sha256::new();
    hasher.update(javac_bin.as_bytes());
    hasher.update(b"\0");
    hasher.update(cp.as_bytes());
    hasher.update(b"\0");
    for sp in &sorted {
        hasher.update(sp.as_bytes());
        if let Ok(meta) = fs::metadata(sp) {
            hasher.update(meta.len().to_le_bytes());
            let nanos = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            hasher.update(nanos.to_le_bytes());
        }
        hasher.update(b"\0");
    }
    hex::encode(hasher.finalize())
}

fn has_any_class_file(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() && has_any_class_file(&p) {
            return true;
        }
        if p.extension().and_then(|s| s.to_str()) == Some("class") {
            return true;
        }
    }
    false
}

pub(super) fn run_javac(
    javac_bin: &str,
    out_dir: &Path,
    cp: &str,
    srcs: &[PathBuf],
    env_map: &BTreeMap<String, String>,
    logs: &mut Vec<String>,
) -> Result<()> {
    let stamp = compute_javac_stamp(javac_bin, cp, srcs);
    let stamp_file = out_dir.join(".otto-javac.stamp");
    if fs::read_to_string(&stamp_file)
        .ok()
        .is_some_and(|prev| prev.trim() == stamp)
        && has_any_class_file(out_dir)
    {
        return Ok(());
    }

    let mut cmd = Command::new(javac_bin);
    cmd.arg("-g")
        .arg("-encoding")
        .arg("UTF-8")
        .arg("-d")
        .arg(out_dir);
    if !cp.is_empty() {
        cmd.arg("-cp").arg(cp);
    }
    for s in srcs {
        cmd.arg(s);
    }
    let (status, combined) = run_build_tool(cmd, env_map, javac_bin)?;
    if !combined.trim().is_empty() {
        logs.push(combined.trim().to_string());
    }
    if !status.success() {
        return Err(Error::Invalid(format!(
            "javac compilation failed:\n{}",
            first_lines(&combined)
        )));
    }
    if let Err(e) = crate::atomic_fs::atomic_write_bytes(&stamp_file, stamp.as_bytes()) {
        tracing::debug!(error = %e, path = %stamp_file.display(), "java workspace: failed to write javac stamp");
    }
    Ok(())
}

/// Wait for `javac` (spawned in its own process group) on this blocking thread:
/// stdout/stderr are drained by reader threads keeping their last
/// [`HELPER_OUTPUT_CAP`] bytes, and the whole group is killed on `cancel`, on
/// `limit`, and after exit (stragglers).
fn wait_javac(
    mut child: std::process::Child,
    limit: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<std::process::Output> {
    fn drain<R: Read + Send + 'static>(r: Option<R>) -> Option<std::thread::JoinHandle<Vec<u8>>> {
        r.map(|mut r| {
            std::thread::spawn(move || {
                let mut out = Vec::new();
                let mut chunk = [0u8; 16 * 1024];
                loop {
                    match r.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            out.extend_from_slice(&chunk[..n]);
                            if out.len() > HELPER_OUTPUT_CAP * 2 {
                                let drop_n = out.len().saturating_sub(HELPER_OUTPUT_CAP);
                                out.drain(..drop_n);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
                if out.len() > HELPER_OUTPUT_CAP {
                    let drop_n = out.len().saturating_sub(HELPER_OUTPUT_CAP);
                    out.drain(..drop_n);
                }
                out
            })
        })
    }
    let mut group = HelperGroup::track(Some(child.id()));
    let out_t = drain(child.stdout.take());
    let err_t = drain(child.stderr.take());
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                group.kill();
                return Err(Error::Internal(format!("waiting for javac: {e}")));
            }
        }
        let stop = if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            Some("javac cancelled".to_string())
        } else if started.elapsed() >= limit {
            Some(format!("javac timed out after {}s", limit.as_secs()))
        } else {
            None
        };
        if let Some(msg) = stop {
            group.kill();
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Invalid(msg));
        }
        std::thread::sleep(JAVAC_POLL);
    };
    group.kill();
    let join = |t: Option<std::thread::JoinHandle<Vec<u8>>>| {
        t.and_then(|t| t.join().ok()).unwrap_or_default()
    };
    Ok(std::process::Output {
        status,
        stdout: join(out_t),
        stderr: join(err_t),
    })
}

pub fn infer_java_fqcn_from_file(java_file: &Path) -> Option<String> {
    let simple = java_file.file_stem()?.to_str()?.trim();
    if simple.is_empty() {
        return None;
    }
    let is_kt = java_file
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e == "kt" || e == "kts");
    let src = fs::read_to_string(java_file).ok();
    let pkg = src
        .as_deref()
        .and_then(|s| {
            s.lines().find_map(|line| {
                let t = line.trim();
                t.strip_prefix("package ")
                    .and_then(|rest| rest.split(';').next())
                    .map(|p| p.trim().to_string())
            })
        })
        .filter(|p| !p.is_empty());
    let cls = if is_kt {
        src.as_deref()
            .map(|s| crate::dap::java_bridge::infer_kotlin_class_stem(simple, s))
            .unwrap_or_else(|| simple.to_string())
    } else {
        simple.to_string()
    };
    Some(match pkg {
        Some(p) => format!("{p}.{cls}"),
        None => cls,
    })
}

fn main_method_regex() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:\bpublic\s+static\s+void\s+main\s*\(|\bfun\s+main\s*\()")
            .expect("valid static regex")
    });
    &RE
}

fn resolve_main_class(
    explicit: Option<&str>,
    target_file_or_dir: &Path,
    srcs: &[PathBuf],
) -> Result<String> {
    if let Some(exp) = explicit.map(str::trim).filter(|s| {
        !s.is_empty() && !s.ends_with(".java") && !s.ends_with(".kt") && !s.contains('/')
    }) {
        return Ok(exp.to_string());
    }
    if target_file_or_dir.is_file()
        && matches!(
            target_file_or_dir.extension().and_then(|s| s.to_str()),
            Some("java" | "kt" | "kts")
        )
    {
        if let Some(fqcn) = infer_java_fqcn_from_file(target_file_or_dir) {
            return Ok(fqcn);
        }
    }
    let main_re = main_method_regex();
    for src in srcs {
        if let Ok(content) = fs::read_to_string(src) {
            if main_re.is_match(&content) {
                if let Some(fqcn) = infer_java_fqcn_from_file(src) {
                    return Ok(fqcn);
                }
            }
        }
    }
    Err(Error::Invalid(
        "could not determine Java main class; pass target .java file or main class name".into(),
    ))
}

pub fn collect_java_files_rec(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_java_files_rec(&p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("java") {
            out.push(p);
        }
    }
}

fn collect_kotlin_files_rec(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_kotlin_files_rec(&p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("kt") {
            out.push(p);
        }
    }
}

fn collect_jvm_files_rec(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_jvm_files_rec(&p, out);
        } else if matches!(p.extension().and_then(|s| s.to_str()), Some("java" | "kt")) {
            out.push(p);
        }
    }
}

fn collect_java_files_shallow(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("java") {
            out.push(p);
        }
    }
}

fn collect_kotlin_files_shallow(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("kt") {
            out.push(p);
        }
    }
}

fn sanitize_slug(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || (fs::canonicalize(a).ok().is_some()
            && fs::canonicalize(a).ok() == fs::canonicalize(b).ok())
}

#[cfg(all(test, unix))]
mod javac_process_tests {
    #![allow(clippy::disallowed_methods)] // test fixtures in a temp dir
    use super::*;
    use std::os::unix::process::CommandExt;

    fn fake_javac(dir: &Path, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("fake-javac");
        fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn wait_pid_gone(pid: u32) -> bool {
        for _ in 0..50 {
            let alive = std::process::Command::new("/bin/kill")
                .args(["-0", &pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !alive {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Stop sets the cancel flag: javac's whole process group dies at once
    /// instead of compiling to the end on a blocking thread.
    #[test]
    fn cancelled_javac_is_killed_with_its_process_group() {
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("child.pid");
        let javac = fake_javac(
            tmp.path(),
            &format!("sleep 60 & echo $! > '{}'; wait", pid_file.display()),
        );
        let out_dir = tmp.path().join("out");
        fs::create_dir_all(&out_dir).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let setter = Arc::clone(&cancel);
        let set_cancel = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(4);
            let pid = loop {
                if let Some(pid) = fs::read_to_string(&pid_file)
                    .ok()
                    .and_then(|contents| contents.trim().parse::<u32>().ok())
                {
                    break Some(pid);
                }
                if Instant::now() >= deadline {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            setter.store(true, Ordering::Release);
            pid
        });
        JAVAC_CANCEL.with(|c| *c.borrow_mut() = Some(cancel));
        let started = Instant::now();
        let mut logs = Vec::new();
        let src = tmp.path().join("Main.java");
        fs::write(&src, "class Main {}").unwrap();
        let err = run_javac(&javac, &out_dir, "", &[src], &BTreeMap::new(), &mut logs)
            .expect_err("cancelled javac must fail the step");
        JAVAC_CANCEL.with(|c| *c.borrow_mut() = None);
        assert!(err.to_string().contains("cancelled"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));
        let pid = set_cancel.join().unwrap().expect("javac child started");
        assert!(wait_pid_gone(pid), "javac child {pid} survived the cancel");
    }

    #[test]
    fn javac_wait_is_bounded_by_its_timeout_and_keeps_output_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let javac = fake_javac(tmp.path(), "sleep 60");
        let child = Command::new(&javac)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let err = wait_javac(child, Duration::from_millis(300), None).unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");

        let loud = fake_javac(
            tmp.path(),
            "i=0; while [ $i -lt 3000 ]; do echo err-$i >&2; i=$((i+1)); done; exit 1",
        );
        let child = Command::new(&loud)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let out = wait_javac(child, Duration::from_secs(30), None).unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).ends_with("err-2999\n"));
    }

    fn maven_module(tmp: &Path) -> (PathBuf, PathBuf) {
        // A reactor (`tmp/pom.xml`) with one module, `svc`.
        fs::write(
            tmp.join("pom.xml"),
            "<project><modules><module>svc</module></modules></project>",
        )
        .unwrap();
        let module = tmp.join("svc");
        let src = module.join("src/main/java/com/acme");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            module.join("pom.xml"),
            "<project><groupId>com.acme</groupId><artifactId>svc</artifactId><version>1</version></project>",
        )
        .unwrap();
        let app = src.join("App.java");
        fs::write(
            &app,
            "package com.acme;\npublic class App { public static void main(String[] a) {} }\n",
        )
        .unwrap();
        (module, app)
    }

    fn fake_bin(dir: &Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn path_env(bin: &Path) -> BTreeMap<String, String> {
        BTreeMap::from([(
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", bin.display()),
        )])
    }

    #[test]
    fn a_maven_module_runs_on_mavens_classpath_and_never_on_otto_javac() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (module, app) = maven_module(&root);
        let bin = root.join("bin");
        let seen = root.join("mvn-call");
        // The fake mvn writes the classpath to -Dmdep.outputFile=… and the scoped
        // dependency list to -DoutputFile=… like the real plugin.
        fake_bin(
            &bin,
            "mvn",
            &format!(
                r#"echo "$PWD $*" > {}; for a in "$@"; do case "$a" in -Dmdep.outputFile=*) printf '/m2/a.jar:/m2/provided.jar:/m2/junit.jar' > "${{a#-Dmdep.outputFile=}}";; -DoutputFile=*) printf '%s\n' 'The following files have been resolved:' '   com.acme:a:jar:1:compile:/m2/a.jar' '   javax.servlet:provided:jar:4:provided:/m2/provided.jar' '   junit:junit:jar:4.13.2:test:/m2/junit.jar -- module junit [auto]' > "${{a#-DoutputFile=}}";; esac; done"#,
                seen.display()
            ),
        );
        let javac_hit = root.join("javac-was-called");
        let javac = fake_bin(
            &bin,
            "javac",
            &format!("touch {}; exit 1", javac_hit.display()),
        );
        let plan = prepare_java_execution(
            &app,
            None,
            false,
            std::slice::from_ref(&module),
            &path_env(&bin),
            &javac,
            &root.join("out"),
        )
        .unwrap();
        assert_eq!(plan.main_class, "com.acme.App");
        let t = |d: &str| module.join(d).to_string_lossy().into_owned();
        // An app launch builds and runs main sources on every scope but test: provided
        // stays (a WAR app's embedded server), test classes and test JARs never.
        assert_eq!(
            plan.classpath,
            format!("{}:/m2/a.jar:/m2/provided.jar", t("target/classes"))
        );
        assert!(
            !javac_hit.exists(),
            "Otto's own javac must not run for a Maven module"
        );
        let call = fs::read_to_string(&seen).unwrap();
        assert!(
            call.starts_with(&format!(
                "{} -pl svc -am -q -B compile dependency:build-classpath dependency:list",
                root.display()
            )),
            "built from the reactor root: {call}"
        );
        assert!(!call.contains("-Dmaven.repo.local"), "{call}");

        // A test target runs on the test classpath, test classes first.
        let test_dir = module.join("src/test/java/com/acme");
        fs::create_dir_all(&test_dir).unwrap();
        let test_src = test_dir.join("AppTest.java");
        fs::write(&test_src, "package com.acme;\npublic class AppTest {}\n").unwrap();
        let test_plan = prepare_java_execution(
            &test_src,
            None,
            false,
            std::slice::from_ref(&module),
            &path_env(&bin),
            &javac,
            &root.join("out"),
        )
        .unwrap();
        assert_eq!(
            test_plan.classpath,
            format!(
                "{}:{}:/m2/a.jar:/m2/provided.jar:/m2/junit.jar",
                t("target/test-classes"),
                t("target/classes")
            )
        );
        let call = fs::read_to_string(&seen).unwrap();
        assert!(
            call.contains(" -q -B test-compile dependency:build-classpath -Dmdep.outputFile="),
            "{call}"
        );

        // A run env that names the local repo hands it to Maven too.
        let mut env = path_env(&bin);
        env.insert("MAVEN_REPO_LOCAL".into(), "/custom/m2".into());
        prepare_java_execution(
            &app,
            None,
            false,
            std::slice::from_ref(&module),
            &env,
            &javac,
            &root.join("out"),
        )
        .unwrap();
        let call = fs::read_to_string(&seen).unwrap();
        assert!(call.ends_with(" -Dmaven.repo.local=/custom/m2\n"), "{call}");
    }

    #[test]
    fn an_attached_module_outside_the_reactor_skips_maven_for_local_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("svc-repo")).unwrap();
        let (module, app) = maven_module(&root.join("svc-repo"));
        fs::write(
            module.join("pom.xml"),
            "<project><groupId>com.acme</groupId><artifactId>svc</artifactId><version>1</version>\
             <dependencies><dependency><groupId>com.acme</groupId><artifactId>tk</artifactId>\
             <version>1</version></dependency></dependencies></project>",
        )
        .unwrap();
        let tk = root.join("tk");
        fs::create_dir_all(tk.join("src/main/java/com/acme/tk")).unwrap();
        fs::write(
            tk.join("pom.xml"),
            "<project><groupId>com.acme</groupId><artifactId>tk</artifactId><version>1</version></project>",
        )
        .unwrap();
        fs::write(
            tk.join("src/main/java/com/acme/tk/G.java"),
            "package com.acme.tk;\npublic class G {}\n",
        )
        .unwrap();
        let bin = root.join("bin");
        let seen = root.join("mvn-call");
        fake_bin(&bin, "mvn", &format!("touch {}", seen.display()));
        let javac = fake_bin(&bin, "javac", "exit 0");
        let plan = prepare_java_execution(
            &app,
            None,
            false,
            &[module.clone(), tk.clone()],
            &path_env(&bin),
            &javac,
            &root.join("out"),
        )
        .unwrap();
        assert!(!seen.exists(), "Maven would build against tk's ~/.m2 copy");
        assert!(
            plan.source_roots.iter().any(|r| r.starts_with(&tk)),
            "tk's local sources are on the build: {:?}",
            plan.source_roots
        );
    }

    #[test]
    fn the_javac_fallback_keeps_test_outputs_off_an_app_launch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (module, app) = maven_module(&root);
        fs::write(
            module.join("pom.xml"),
            "<project><groupId>com.acme</groupId><artifactId>svc</artifactId><version>1</version>\
             <dependencies><dependency><groupId>com.acme</groupId><artifactId>tk</artifactId>\
             <version>1</version></dependency></dependencies></project>",
        )
        .unwrap();
        let tk = root.join("tk");
        fs::create_dir_all(tk.join("src/main/java/com/acme/tk")).unwrap();
        fs::write(
            tk.join("pom.xml"),
            "<project><groupId>com.acme</groupId><artifactId>tk</artifactId><version>1</version></project>",
        )
        .unwrap();
        fs::write(
            tk.join("src/main/java/com/acme/tk/G.java"),
            "package com.acme.tk;\npublic class G {}\n",
        )
        .unwrap();
        for d in [
            module.join("src/main/resources"),
            module.join("src/test/resources"),
            module.join("target/test-classes"),
            module.join("src/test/java/com/acme"),
            tk.join("src/test/resources"),
        ] {
            fs::create_dir_all(d).unwrap();
        }
        let test_src = module.join("src/test/java/com/acme/AppTest.java");
        fs::write(&test_src, "package com.acme;\npublic class AppTest {}\n").unwrap();
        // No mvn on PATH: Otto's own javac builds the module.
        let bin = root.join("bin");
        let javac = fake_bin(&bin, "javac", "exit 0");
        let plan = |target: &Path| {
            prepare_java_execution(
                target,
                None,
                false,
                &[module.clone(), tk.clone()],
                &path_env(&bin),
                &javac,
                &root.join("out"),
            )
            .unwrap()
            .classpath
        };
        let app_cp = plan(&app);
        assert!(app_cp.contains("svc/src/main/resources"), "{app_cp}");
        for test_out in [
            "svc/src/test/resources",
            "svc/target/test-classes",
            "tk/src/test/resources",
        ] {
            assert!(!app_cp.contains(test_out), "{test_out} on {app_cp}");
        }
        let test_cp = plan(&test_src);
        assert!(
            test_cp.contains("svc/src/test/resources")
                && test_cp.contains("svc/target/test-classes"),
            "{test_cp}"
        );
        assert!(!test_cp.contains("tk/src/test/resources"), "{test_cp}");
    }

    #[test]
    fn a_failing_maven_build_falls_back_to_javac_and_reports_a_capped_error() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (module, app) = maven_module(&root);
        let bin = root.join("bin");
        fake_bin(
            &bin,
            "mvn",
            "i=0; while [ $i -lt 500 ]; do echo \"[ERROR] line-$i\"; i=$((i+1)); done; exit 1",
        );
        let prepare = |javac: &str| {
            prepare_java_execution(
                &app,
                None,
                false,
                std::slice::from_ref(&module),
                &path_env(&bin),
                javac,
                &root.join("out"),
            )
        };
        // An attached repo Maven can't resolve still builds with javac.
        let ok_javac = fake_bin(&bin, "javac-ok", "exit 0");
        assert_eq!(prepare(&ok_javac).unwrap().main_class, "com.acme.App");
        // When javac fails too, Maven's error is shown, capped.
        let bad_javac = fake_bin(&bin, "javac-bad", "echo boom >&2; exit 1");
        let err = prepare(&bad_javac).unwrap_err().to_string();
        assert!(err.contains("line-0") && err.contains("line-19"), "{err}");
        assert!(
            !err.contains("line-20") && err.contains("480 more lines"),
            "{err}"
        );
    }
}
