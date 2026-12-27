//! Staged lockfile synthesizer for manifests & dev-scopes Trivy's filesystem scanner skips.
//!
//! Trivy 0.77 skips:
//! 1. Development packages in `pnpm-lock.yaml` (no `--include-dev-deps` support for pnpm)
//! 2. Unpinned `package.json` when no sibling lockfile exists
//! 3. `build.gradle` / `build.gradle.kts` when no sibling `gradle.lockfile` exists
//! 4. `pom.xml` `<scope>test</scope>` dependencies (when `include_tests` is enabled) and
//!    `<dependencyManagement>`-inherited versions
//! 5. `*.csproj` when no sibling `packages.lock.json` exists
//! 6. `composer.json` when no sibling `composer.lock` exists
//! 7. `pyproject.toml` when no sibling Python lockfile exists
//! 8. Bounded non-`==` pins (`~=`, `===`, `<=`, `>=X,<Y`) in `requirements*.txt`
//!
//! Every such manifest is synthesized into a Trivy-native lockfile inside the scan's scratch
//! folder, scanned by a SINGLE Trivy invocation (running concurrently with the main Trivy run),
//! and mapped back to its real workspace-relative path before parsing and deduplication.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use otto_core::{Error, Result};
use serde_json::{json, Map, Value};

use crate::sca_graph::{
    load_lockfile_graph, parse_python_requirement_detailed, safe_read_contained_lockfile,
    LockfileEcosystem, LockfileGraph,
};
use crate::{Check, Finding, ScanSettings};

const NPM_LOCKFILE: &str = "package-lock.json";
const GRADLE_LOCKFILE: &str = "gradle.lockfile";
const NUGET_LOCKFILE: &str = "packages.lock.json";
const PHP_LOCKFILE: &str = "composer.lock";
const PY_LOCKFILE: &str = "requirements.txt";

const SYNTH_FILENAMES: &[&str] = &[
    NPM_LOCKFILE,
    GRADLE_LOCKFILE,
    NUGET_LOCKFILE,
    PHP_LOCKFILE,
    PY_LOCKFILE,
];

pub(crate) struct Staged {
    pub(crate) dir: PathBuf,
    /// The real workspace-relative manifest/lockfile path behind folder `0`, `1`, ...
    paths: Vec<String>,
}

/// Writes one synthetic lockfile per Trivy-blind manifest/lockfile below `dir`.
/// Returns `None` when nothing needs staging.
pub(crate) fn stage(root: &Path, settings: &ScanSettings, dir: &Path) -> Result<Option<Staged>> {
    let files = crate::cve_packages::lockfiles(root, settings);
    stage_from_list(root, settings, dir, &files)
}

pub(crate) fn stage_from_list(
    root: &Path,
    settings: &ScanSettings,
    dir: &Path,
    files: &[(String, LockfileEcosystem)],
) -> Result<Option<Staged>> {
    if !settings.checks.contains(&Check::Vulnerability) {
        return Ok(None);
    }
    let Ok(root_canon) = std::fs::canonicalize(root) else {
        return Ok(None);
    };
    let failed = |e: std::io::Error| Error::Internal(format!("manifest lockfile staging: {e}"));
    let mut paths = Vec::new();

    for (path, kind) in files {
        let fname = Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let abs = root.join(path);

        let staged_payload: Option<(&str, String)> = match kind {
            LockfileEcosystem::Pnpm if settings.include_tests => {
                load_lockfile_graph(&root_canon, path, &abs, *kind)
                    .map(|g| (NPM_LOCKFILE, npm_lockfile(&g, true).to_string()))
            }
            LockfileEcosystem::Npm if fname == "package.json" => {
                load_lockfile_graph(&root_canon, path, &abs, *kind).and_then(|g| {
                    let has_any = g
                        .nodes
                        .iter()
                        .any(|n| !n.is_root && (settings.include_tests || !n.is_dev));
                    has_any.then(|| {
                        (
                            NPM_LOCKFILE,
                            npm_lockfile(&g, settings.include_tests).to_string(),
                        )
                    })
                })
            }
            LockfileEcosystem::Gradle if fname == "build.gradle" || fname == "build.gradle.kts" => {
                load_lockfile_graph(&root_canon, path, &abs, *kind).and_then(|g| {
                    gradle_lockfile(&g, settings.include_tests).map(|s| (GRADLE_LOCKFILE, s))
                })
            }
            LockfileEcosystem::Maven if fname == "pom.xml" => {
                // Stage pom.xml dependencies as gradle.lockfile so `<scope>test</scope>`
                // (when `include_tests`) AND `<dependencyManagement>` / `<properties>` versions
                // are checked against Trivy's Maven advisory DB (merge dedupes any overlap).
                load_lockfile_graph(&root_canon, path, &abs, *kind).and_then(|g| {
                    let needs_staging = g.nodes.iter().any(|n| {
                        !n.is_root && !n.version.is_empty() && (settings.include_tests && n.is_dev)
                    }) || safe_read_contained_lockfile(&root_canon, &abs)
                        .is_some_and(|c| c.contains("<dependencyManagement>"));
                    if !needs_staging {
                        return None;
                    }
                    gradle_lockfile(&g, settings.include_tests).map(|s| (GRADLE_LOCKFILE, s))
                })
            }
            LockfileEcosystem::NuGet if fname.ends_with(".csproj") => {
                load_lockfile_graph(&root_canon, path, &abs, *kind)
                    .and_then(|g| nuget_lockfile(&g).map(|s| (NUGET_LOCKFILE, s)))
            }
            LockfileEcosystem::Php if fname == "composer.json" => {
                load_lockfile_graph(&root_canon, path, &abs, *kind).and_then(|g| {
                    composer_lockfile(&g, settings.include_tests).map(|s| (PHP_LOCKFILE, s))
                })
            }
            LockfileEcosystem::Python if fname == "pipfile.lock" && settings.include_tests => {
                // Trivy 0.77 omits `develop` entries in `Pipfile.lock` even with `--include-dev-deps`.
                load_lockfile_graph(&root_canon, path, &abs, *kind).and_then(|g| {
                    let mut dev_lines = Vec::new();
                    for node in g.nodes.iter().filter(|n| {
                        !n.is_root
                            && n.is_dev
                            && !n.version.is_empty()
                            && n.version.as_bytes()[0].is_ascii_digit()
                    }) {
                        dev_lines.push(format!("{}=={}", node.name, node.version));
                    }
                    (!dev_lines.is_empty()).then(|| (PY_LOCKFILE, dev_lines.join("\n") + "\n"))
                })
            }
            LockfileEcosystem::Python if fname == "pyproject.toml" => {
                load_lockfile_graph(&root_canon, path, &abs, *kind).and_then(|g| {
                    requirements_lockfile(&g, settings.include_tests).map(|s| (PY_LOCKFILE, s))
                })
            }
            LockfileEcosystem::Python
                if fname.starts_with("requirements") && fname.ends_with(".txt") =>
            {
                let file_is_dev = fname.contains("dev") || fname.contains("test");
                if file_is_dev && !settings.include_tests {
                    None
                } else {
                    safe_read_contained_lockfile(&root_canon, &abs)
                        .and_then(|c| requirements_non_exact_pins(&c))
                        .map(|s| (PY_LOCKFILE, s))
                }
            }
            _ => None,
        };

        if let Some((synth_name, body)) = staged_payload {
            let folder = dir.join(paths.len().to_string());
            std::fs::create_dir_all(&folder).map_err(failed)?;
            std::fs::write(folder.join(synth_name), body).map_err(failed)?;
            paths.push(path.clone());
        }
    }
    Ok((!paths.is_empty()).then(|| Staged {
        dir: dir.to_path_buf(),
        paths,
    }))
}

fn npm_lockfile(graph: &LockfileGraph, include_dev: bool) -> Value {
    let mut packages = Map::new();
    packages.insert(String::new(), json!({ "name": "staged" }));
    let released = |v: &str| v.starts_with(|c: char| c.is_ascii_digit());
    for node in graph
        .nodes
        .iter()
        .filter(|n| !n.is_root && (include_dev || !n.is_dev) && released(&n.version))
    {
        // One parent per package keeps two versions of one name apart.
        packages.insert(
            format!("node_modules/p{}/node_modules/{}", node.id, node.name),
            json!({ "version": node.version }),
        );
    }
    json!({ "name": "staged", "lockfileVersion": 3, "requires": true, "packages": packages })
}

fn gradle_lockfile(graph: &LockfileGraph, include_dev: bool) -> Option<String> {
    let mut lines = Vec::new();
    for node in graph.nodes.iter().filter(|n| {
        !n.is_root
            && (include_dev || !n.is_dev)
            && n.name.contains(':')
            && !n.version.is_empty()
            && !n.version.contains('$')
    }) {
        let cfg = if node.is_dev {
            "testCompileClasspath"
        } else {
            "compileClasspath,runtimeClasspath"
        };
        lines.push(format!("{}:{}={cfg}", node.name, node.version));
    }
    if lines.is_empty() {
        return None;
    }
    lines.push("empty=".into());
    Some(lines.join("\n") + "\n")
}

fn nuget_lockfile(graph: &LockfileGraph) -> Option<String> {
    let mut deps = Map::new();
    for node in graph
        .nodes
        .iter()
        .filter(|n| !n.is_root && !n.version.is_empty() && !n.version.contains("$("))
    {
        deps.insert(
            node.name.clone(),
            json!({
                "type": "Direct",
                "requested": format!("[{}, )", node.version),
                "resolved": node.version
            }),
        );
    }
    (!deps.is_empty())
        .then(|| json!({ "version": 1, "dependencies": { "net8.0": deps } }).to_string())
}

fn composer_lockfile(graph: &LockfileGraph, include_dev: bool) -> Option<String> {
    let mut prod = Vec::new();
    let mut dev = Vec::new();
    for node in graph
        .nodes
        .iter()
        .filter(|n| !n.is_root && (include_dev || !n.is_dev) && !n.version.is_empty())
    {
        let entry = json!({ "name": node.name, "version": node.version });
        if node.is_dev {
            dev.push(entry);
        } else {
            prod.push(entry);
        }
    }
    if prod.is_empty() && dev.is_empty() {
        return None;
    }
    Some(json!({ "packages": prod, "packages-dev": dev }).to_string())
}

fn requirements_lockfile(graph: &LockfileGraph, include_dev: bool) -> Option<String> {
    let mut lines = Vec::new();
    for node in graph.nodes.iter().filter(|n| {
        !n.is_root
            && (include_dev || !n.is_dev)
            && !n.version.is_empty()
            && n.version.as_bytes()[0].is_ascii_digit()
    }) {
        lines.push(format!("{}=={}", node.name, node.version));
    }
    (!lines.is_empty()).then(|| lines.join("\n") + "\n")
}

/// Extract non-`==` bounded pins (`~=`, `===`, `<=`, `>=X,<Y`) from `requirements*.txt`
/// as exact `name==ver` lines for Trivy (since Trivy only parses `==` in requirements.txt).
fn requirements_non_exact_pins(content: &str) -> Option<String> {
    let mut lines = Vec::new();
    for raw_line in content.lines() {
        let code = raw_line.split('#').next().unwrap_or("").trim();
        if code.is_empty()
            || code.starts_with('-')
            || code.starts_with("http://")
            || code.starts_with("https://")
            || code.starts_with("git+")
        {
            continue;
        }
        let spec = code
            .split(';')
            .next()
            .unwrap_or("")
            .trim_end_matches('\\')
            .trim();
        let (name, ver, is_exact_eq, is_bounded) = parse_python_requirement_detailed(spec);
        if !name.is_empty()
            && !ver.is_empty()
            && ver.as_bytes()[0].is_ascii_digit()
            && !is_exact_eq
            && is_bounded
        {
            lines.push(format!("{name}=={ver}"));
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n") + "\n")
}

/// Adds what Trivy found in the staged lockfiles and did not already report itself.
pub(crate) fn merge(
    staged: &Staged,
    report: &[u8],
    root: &Path,
    findings: &mut Vec<Finding>,
) -> Result<()> {
    let mut report: Value = serde_json::from_slice(report)
        .map_err(|_| Error::internal_public("Trivy returned an unreadable report."))?;
    // Named after the real lockfile/manifest first, so a finding has the identity it would have had there.
    for target in report["Results"].as_array_mut().into_iter().flatten() {
        let path = target["Target"]
            .as_str()
            .and_then(|t| {
                let prefix = SYNTH_FILENAMES
                    .iter()
                    .find_map(|name| t.strip_suffix(name))?;
                prefix.trim_end_matches('/').rsplit('/').next()
            })
            .and_then(|number| staged.paths.get(number.parse::<usize>().ok()?));
        target["Target"] = json!(path.map_or("", String::as_str));
    }
    let data = crate::store::encode(&report)?;
    let norm_ver = |v: &Option<String>| {
        v.as_deref()
            .map(|s| s.trim().strip_prefix('v').unwrap_or(s.trim()).to_owned())
    };
    let key = |f: &Finding| {
        (
            f.path.clone(),
            f.rule.to_ascii_uppercase(),
            f.package_name.as_deref().map(str::to_ascii_lowercase),
            norm_ver(&f.installed_version),
        )
    };
    let mut known: HashSet<_> = findings.iter().map(key).collect();
    for finding in crate::report::parse_report(data.as_ref(), root)? {
        if known.insert(key(&finding)) {
            findings.push(finding);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK: &str = "lockfileVersion: '9.0'

importers:

  .:
    dependencies:
      left:
        specifier: ^1.0.0
        version: 1.0.0
    devDependencies:
      braces:
        specifier: ^3.0.0
        version: 3.0.2

packages:

  left@1.0.0:
    resolution: {integrity: sha512-a}

  braces@3.0.2:
    resolution: {integrity: sha512-b}

  braces@2.3.0:
    resolution: {integrity: sha512-c}

snapshots:

  left@1.0.0: {}

  braces@3.0.2: {}

  braces@2.3.0: {}
";

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("web")).unwrap();
        std::fs::write(dir.path().join("web/pnpm-lock.yaml"), LOCK).unwrap();
        dir
    }

    #[test]
    fn development_packages_of_pnpm_lockfiles_are_scanned_as_an_npm_lockfile() {
        let (dir, out) = (project(), tempfile::tempdir().unwrap());
        let staged = stage(dir.path(), &ScanSettings::default(), out.path())
            .unwrap()
            .unwrap();
        let lock: Value =
            serde_json::from_slice(&std::fs::read(staged.dir.join("0/package-lock.json")).unwrap())
                .unwrap();
        let mut packages: Vec<_> = lock["packages"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(path, _)| !path.is_empty())
            .map(|(path, p)| {
                let name = path.rsplit("node_modules/").next().unwrap();
                format!("{name}@{}", p["version"].as_str().unwrap())
            })
            .collect();
        packages.sort();
        assert_eq!(packages, ["braces@2.3.0", "braces@3.0.2", "left@1.0.0"]);

        let production = ScanSettings {
            include_tests: false,
            ..ScanSettings::default()
        };
        assert!(stage(dir.path(), &production, out.path())
            .unwrap()
            .is_none());
    }

    #[test]
    fn staged_findings_point_at_the_pnpm_lockfile_and_are_added_once() {
        let (dir, out) = (project(), tempfile::tempdir().unwrap());
        let staged = stage(dir.path(), &ScanSettings::default(), out.path())
            .unwrap()
            .unwrap();
        let report = |target: &str| {
            json!({ "Results": [{ "Target": target, "Vulnerabilities": [{
                "VulnerabilityID": "CVE-2024-4068", "PkgName": "braces",
                "InstalledVersion": "3.0.2", "FixedVersion": "3.0.3", "Severity": "HIGH",
                "Title": "braces" }] }] })
            .to_string()
        };
        let (staged_report, own) = (report("0/package-lock.json"), report("web/pnpm-lock.yaml"));
        let mut findings = Vec::new();
        merge(&staged, staged_report.as_bytes(), dir.path(), &mut findings).unwrap();
        merge(&staged, staged_report.as_bytes(), dir.path(), &mut findings).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].path, "web/pnpm-lock.yaml");
        // The same finding Trivy would make itself.
        let direct = crate::report::parse_report(own.as_bytes(), dir.path()).unwrap();
        assert_eq!(findings[0].fingerprint, direct[0].fingerprint);
        // A folder that was never staged is dropped.
        let other = report("7/package-lock.json");
        merge(&staged, other.as_bytes(), dir.path(), &mut findings).unwrap();
        assert_eq!(findings.len(), 1);
    }

    #[test]
    fn stages_unpinned_package_json_gradle_csproj_composer_pyproject_and_pom_test_deps() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("js_unpinned")).unwrap();
        std::fs::write(
            dir.path().join("js_unpinned/package.json"),
            r#"{"name":"a","dependencies":{"lodash":"^4.17.15"},"devDependencies":{"minimist":"1.2.5"}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("js_locked")).unwrap();
        std::fs::write(
            dir.path().join("js_locked/package.json"),
            r#"{"name":"b","dependencies":{"lodash":"^4.17.15"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("js_locked/package-lock.json"),
            r#"{"name":"b","lockfileVersion":3,"packages":{"":{},"node_modules/lodash":{"version":"4.17.21"}}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("dotnet")).unwrap();
        std::fs::write(
            dir.path().join("dotnet/App.csproj"),
            r#"<Project><ItemGroup><PackageReference Include="Newtonsoft.Json" Version="12.0.1" /></ItemGroup></Project>"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("gradle")).unwrap();
        std::fs::write(
            dir.path().join("gradle/build.gradle"),
            "dependencies {\n  implementation 'org.apache.logging.log4j:log4j-core:2.14.1'\n}\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("php")).unwrap();
        std::fs::write(
            dir.path().join("php/composer.json"),
            r#"{"require":{"symfony/http-foundation":"5.4.0"}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("py")).unwrap();
        std::fs::write(
            dir.path().join("py/pyproject.toml"),
            "[project]\nname = \"app\"\ndependencies = [\"urllib3==1.26.4\"]\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("py_req")).unwrap();
        std::fs::write(
            dir.path().join("py_req/requirements.txt"),
            "urllib3==1.26.4\nrequests~=2.25.0\n",
        )
        .unwrap();

        let out = tempfile::tempdir().unwrap();
        let staged = stage(dir.path(), &ScanSettings::default(), out.path())
            .unwrap()
            .expect("staged manifests");
        assert!(staged
            .paths
            .contains(&"js_unpinned/package.json".to_owned()));
        assert!(
            !staged.paths.contains(&"js_locked/package.json".to_owned()),
            "locked package.json must NOT be staged as fallback"
        );
        assert!(staged.paths.contains(&"dotnet/App.csproj".to_owned()));
        assert!(staged.paths.contains(&"gradle/build.gradle".to_owned()));
        assert!(staged.paths.contains(&"php/composer.json".to_owned()));
        assert!(staged.paths.contains(&"py/pyproject.toml".to_owned()));
        assert!(staged.paths.contains(&"py_req/requirements.txt".to_owned()));

        // Production-only scan (`include_tests: false`) still stages production deps of
        // `js_unpinned/package.json` while omitting its `devDependencies`.
        let out_prod = tempfile::tempdir().unwrap();
        let prod_settings = ScanSettings {
            include_tests: false,
            ..ScanSettings::default()
        };
        let staged_prod = stage(dir.path(), &prod_settings, out_prod.path())
            .unwrap()
            .expect("prod staged manifests");
        let idx = staged_prod
            .paths
            .iter()
            .position(|p| p == "js_unpinned/package.json")
            .unwrap();
        let raw_lock =
            std::fs::read_to_string(staged_prod.dir.join(format!("{idx}/package-lock.json")))
                .unwrap();
        assert!(raw_lock.contains("lodash"));
        assert!(!raw_lock.contains("minimist"));
    }
}
