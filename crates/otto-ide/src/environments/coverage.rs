//! "Run with Coverage": the reports a coverage step wrote — Go coverprofile, lcov (Jest,
//! Vitest, cargo-llvm-cov, coverage.py), JaCoCo XML and Cobertura XML — read into one
//! per-file line report (covered, partly covered, missed) for the editor gutter and the Run
//! panel's coverage tree. Local targets only, like the JUnit XML reports.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

use regex::Regex;

use super::runner::ActiveRunHandle;
use crate::types::{IdeCoverageFile, IdeCoverageReport, IdeRunnerKind};

const MAX_REPORT_FILES: usize = 5_000;
/// A bigger report (a `-coverpkg=./...` profile of a huge module) is skipped, not read.
const MAX_REPORT_BYTES: u64 = 256 << 20;

/// One line across a report: `hit` when it ran; `missed_part` when a branch or block on it
/// did not (partly covered).
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct LineCov {
    hit: bool,
    missed_part: bool,
}

impl LineCov {
    /// The same line from another report (another package or step): covered by either.
    fn merge(&mut self, o: LineCov) {
        self.missed_part = match (self.hit, o.hit) {
            (true, true) => self.missed_part && o.missed_part,
            (true, false) => self.missed_part,
            (false, _) => o.missed_part,
        };
        self.hit |= o.hit;
    }
}

type Raw = HashMap<PathBuf, BTreeMap<u32, LineCov>>;

fn put(raw: &mut Raw, path: PathBuf, lines: BTreeMap<u32, LineCov>) {
    let file = raw.entry(path).or_default();
    for (n, c) in lines {
        file.entry(n).or_default().merge(c);
    }
}

/// Where the reports Otto asks for go: one directory per run, removed once read.
pub(super) fn report_dir(run_id: &str) -> PathBuf {
    std::env::temp_dir().join("otto-coverage").join(run_id)
}

/// Point the coverage flags the runner command already carries at [`report_dir`], in a
/// format this module reads. Other runners write their reports to the usual place.
pub(super) fn request_reports(runner: IdeRunnerKind, args: &mut Vec<String>, dir: &Path) {
    // `go test` and pytest-cov do not create the report's directory.
    let _ = std::fs::create_dir_all(dir);
    let file = |name: &str| dir.join(name).to_string_lossy().into_owned();
    match runner {
        IdeRunnerKind::GoTest => {
            if let Some(a) = args.iter_mut().find(|a| *a == "-cover") {
                *a = format!("-coverprofile={}", file("go.coverprofile"));
            }
        }
        IdeRunnerKind::CargoTest if args.first().is_some_and(|a| a == "llvm-cov") => {
            args.splice(
                1..1,
                [
                    "--lcov".into(),
                    "--output-path".into(),
                    file("lcov.info"),
                    "--ignore-run-fail".into(),
                ],
            );
        }
        IdeRunnerKind::Pytest
            if args
                .iter()
                .any(|a| a == "--cov-report=term-missing:skip-covered") =>
        {
            args.push(format!("--cov-report=lcov:{}", file("lcov.info")));
        }
        // Vitest's default reporters plus lcov, in the project's own coverage folder
        // (found there like Jest's); a reporter flag replaces the configured list.
        IdeRunnerKind::Vitest => {
            if let Some(i) = args.iter().position(|a| a == "--coverage") {
                let reporters = ["text", "html", "clover", "json", "lcov"]
                    .map(|r| format!("--coverage.reporter={r}"));
                args.splice(
                    i..=i,
                    [
                        "--coverage.enabled=true".into(),
                        "--coverage.reportOnFailure=true".into(),
                    ]
                    .into_iter()
                    .chain(reporters),
                );
            }
        }
        _ => {}
    }
}

/// After a coverage step: read its reports and keep the merged report on the run.
pub(super) async fn adopt_coverage(
    handle: &ActiveRunHandle,
    runner: IdeRunnerKind,
    args: &[String],
    cwd: &str,
    root: &str,
    since: SystemTime,
) {
    let dir = report_dir(&handle.run_id());
    let (args, cwd, root, d) = (
        args.to_vec(),
        PathBuf::from(cwd),
        PathBuf::from(root),
        dir.clone(),
    );
    let report =
        tokio::task::spawn_blocking(move || collect_report(runner, &args, &cwd, &root, &d, since))
            .await
            .ok()
            .flatten();
    let _ = tokio::fs::remove_dir_all(&dir).await;
    if let Some(report) = report {
        handle.set_coverage(report);
    }
}

/// Merge `next` (a later step) into `prev`: a file both name keeps the later lines.
pub(super) fn merge_reports(
    prev: &IdeCoverageReport,
    next: IdeCoverageReport,
) -> IdeCoverageReport {
    let mut files: BTreeMap<String, IdeCoverageFile> = prev
        .files
        .iter()
        .map(|f| (f.path.clone(), f.clone()))
        .collect();
    for f in next.files {
        files.insert(f.path.clone(), f);
    }
    totals(files.into_values().collect())
}

/// The reports one step wrote: those in `dir`, a Go `-coverprofile` named in `args`, else
/// the usual report files under `cwd` written since `since`. Blocking.
#[allow(clippy::disallowed_methods)] // bounded walk, run inside spawn_blocking
pub(super) fn collect_report(
    runner: IdeRunnerKind,
    args: &[String],
    cwd: &Path,
    root: &Path,
    dir: &Path,
    since: SystemTime,
) -> Option<IdeCoverageReport> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    for (i, a) in args.iter().enumerate() {
        let p = a
            .strip_prefix("-coverprofile=")
            .or_else(|| (a == "-coverprofile").then(|| args.get(i + 1).map(String::as_str))?);
        if let Some(p) = p {
            found.push(cwd.join(p));
        }
    }
    if found.is_empty() && !matches!(runner, IdeRunnerKind::GoTest | IdeRunnerKind::CargoTest) {
        walk_reports(cwd, 0, since, &mut found);
    }
    found.sort();
    found.dedup();
    let mut raw = Raw::new();
    for path in &found {
        if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_REPORT_BYTES) {
            tracing::warn!(path = %path.display(), "coverage report over 256 MiB skipped");
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(path) {
            parse_report(&text, path, cwd, &mut raw);
        }
    }
    (!raw.is_empty()).then(|| build_report(raw, root))
}

#[allow(clippy::disallowed_methods)] // bounded walk, run inside spawn_blocking
fn walk_reports(dir: &Path, depth: u8, since: SystemTime, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            let skip = name.starts_with('.')
                || matches!(&*name, "src" | "node_modules" | "venv" | "__pycache__");
            if depth < 6 && !skip {
                walk_reports(&entry.path(), depth + 1, since, out);
            }
        } else if is_report_name(&name)
            && entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|m| m >= since)
        {
            out.push(entry.path());
        }
    }
}

fn is_report_name(name: &str) -> bool {
    matches!(
        name,
        "lcov.info"
            | "coverage.xml"
            | "cobertura.xml"
            | "coverage.cobertura.xml"
            | "jacoco.xml"
            | "jacocoTestReport.xml"
    ) || name.ends_with(".lcov")
}

/// Read one report, telling the format from its content.
fn parse_report(text: &str, path: &Path, cwd: &Path, raw: &mut Raw) {
    let head = text.trim_start();
    if head.starts_with("mode:") {
        parse_go_profile(text, cwd, raw);
    } else if head.starts_with('<') {
        if text.contains("<sourcefile") {
            parse_jacoco(text, path, raw);
        } else if text.contains("<coverage") {
            parse_cobertura(text, path, cwd, raw);
        }
    } else if text.contains("SF:") {
        parse_lcov(text, path, cwd, raw);
    }
}

/// A relative report path: from the run's directory, else from the report's.
fn resolve(p: &str, cwd: &Path, report: &Path) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let from_cwd = cwd.join(path);
    match report.parent().map(|d| d.join(path)) {
        Some(from_report) if !from_cwd.exists() && from_report.exists() => from_report,
        _ => from_cwd,
    }
}

/// `go test -coverprofile`: `import/path/file.go:12.2,14.3 2 1` blocks (statements, count).
/// A line some block ran is covered; one a block on it did not run as well is partly covered.
fn parse_go_profile(text: &str, cwd: &Path, raw: &mut Raw) {
    let module = go_module(cwd);
    // The same block twice (`-coverpkg` across test binaries) counts once, run if either ran.
    let mut blocks: BTreeMap<(&str, u32, u32, &str), bool> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.starts_with("mode:")) {
        let mut it = line.rsplitn(3, ' ');
        let (Some(count), Some(stmts), Some(loc)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        let Some((file, range)) = loc.rsplit_once(':') else {
            continue;
        };
        let Some((start, end)) = range.split_once(',') else {
            continue;
        };
        let line_of = |s: &str| s.split('.').next()?.parse::<u32>().ok();
        let (Some(start), Some(end)) = (line_of(start), line_of(end)) else {
            continue;
        };
        if stmts == "0" {
            continue;
        }
        let ran = count.parse::<u64>().is_ok_and(|c| c > 0);
        *blocks.entry((file, start, end, range)).or_insert(false) |= ran;
    }
    // Bound a single block's line expansion so a corrupt coverprofile cannot
    // trigger multi-gigabyte allocations via `start..=end`.
    const MAX_GO_BLOCK_SPAN: u32 = 100_000;
    let mut files: HashMap<&str, BTreeMap<u32, LineCov>> = HashMap::new();
    for ((file, start, end, _), ran) in blocks {
        if start == 0 || end < start || end - start > MAX_GO_BLOCK_SPAN {
            continue;
        }
        let lines = files.entry(file).or_default();
        for n in start..=end {
            let c = lines.entry(n).or_default();
            c.missed_part |= !ran;
            c.hit |= ran;
        }
    }
    let module_prefix = module
        .as_ref()
        .map(|(root, name)| (root.as_path(), format!("{name}/")));
    for (file, mut lines) in files {
        let path = match &module_prefix {
            Some((root, prefix)) if file.starts_with(prefix.as_str()) => {
                root.join(&file[prefix.len()..])
            }
            _ if Path::new(file).is_absolute() => PathBuf::from(file),
            _ => continue,
        };
        for c in lines.values_mut() {
            c.missed_part &= c.hit;
        }
        put(raw, path, lines);
    }
}

/// The nearest `go.mod` at or above `cwd`: its directory and module path.
fn go_module(cwd: &Path) -> Option<(PathBuf, String)> {
    cwd.ancestors().find_map(|d| {
        let text = std::fs::read_to_string(d.join("go.mod")).ok()?;
        let name = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("module "))?
            .trim()
            .trim_matches('"');
        Some((d.to_path_buf(), name.to_string()))
    })
}

/// lcov: `SF:` per file, `DA:line,hits`, `BRDA:line,block,branch,taken` (`-` = never).
fn parse_lcov(text: &str, report: &Path, cwd: &Path, raw: &mut Raw) {
    let mut file: Option<PathBuf> = None;
    let mut lines: BTreeMap<u32, LineCov> = BTreeMap::new();
    for l in text.lines().map(str::trim) {
        if let Some(p) = l.strip_prefix("SF:") {
            file = Some(resolve(p.trim(), cwd, report));
            lines.clear();
        } else if let Some(d) = l.strip_prefix("DA:") {
            let mut it = d.split(',');
            if let (Some(Ok(n)), Some(hits)) = (it.next().map(str::parse::<u32>), it.next()) {
                lines.entry(n).or_default().hit |= hits
                    .trim()
                    .parse::<f64>()
                    .is_ok_and(|h| h.is_finite() && h > 0.0);
            }
        } else if let Some(b) = l.strip_prefix("BRDA:") {
            let mut it = b.split(',');
            if let (Some(Ok(n)), Some(taken)) = (it.next().map(str::parse::<u32>), it.nth(2)) {
                if matches!(taken.trim(), "-" | "0") {
                    lines.entry(n).or_default().missed_part = true;
                }
            }
        } else if l == "end_of_record" {
            if let Some(f) = file.take() {
                let mut done = std::mem::take(&mut lines);
                for c in done.values_mut() {
                    c.missed_part &= c.hit;
                }
                put(raw, f, done);
            }
        }
    }
}

/// Zero-allocation XML attribute value slice lookup for `key="value"` pairs.
fn xml_attr_raw<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let kbytes = key.as_bytes();
    let klen = kbytes.len();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'-') {
            i += 1;
        }
        let name_end = i;
        if i + 1 < bytes.len() && bytes[i] == b'=' && bytes[i + 1] == b'"' {
            let val_start = i + 2;
            let Some(rel_end) = attrs[val_start..].find('"') else {
                break;
            };
            let val_end = val_start + rel_end;
            if name_end - name_start == klen && &bytes[name_start..name_end] == kbytes {
                return Some(&attrs[val_start..val_end]);
            }
            i = val_end + 1;
        } else {
            // Advance past any unexpected token character.
            i = i.max(name_start + 1);
        }
    }
    None
}

fn xml_attr(attrs: &str, key: &str) -> Option<String> {
    let raw = xml_attr_raw(attrs, key)?;
    if !raw.contains('&') {
        return Some(raw.to_string());
    }
    Some(
        raw.replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&lt;", "<")
            .replace("&gt;", ">"),
    )
}

/// JaCoCo XML (`jacoco:report`, `jacocoTestReport`): `<package name="a/b">` >
/// `<sourcefile name="C.java">` > `<line nr mi ci mb cb/>`. Sources are found under the
/// build module's `src/main/<lang>`.
fn parse_jacoco(xml: &str, report: &Path, raw: &mut Raw) {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"<(package|sourcefile|line)\s([^>]*)>").expect("valid static regex")
    });
    let re = &*RE;
    let module = report.ancestors().skip(1).find(|d| {
        ["pom.xml", "build.gradle", "build.gradle.kts"]
            .iter()
            .any(|f| d.join(f).is_file())
    });
    let Some(module) = module else { return };
    let mut package = String::new();
    let mut file: Option<(PathBuf, BTreeMap<u32, LineCov>)> = None;
    let num = |attrs: &str, k: &str| {
        xml_attr_raw(attrs, k)
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
    };
    for c in re.captures_iter(xml) {
        let attrs = &c[2];
        match &c[1] {
            "package" => package = xml_attr(attrs, "name").unwrap_or_default(),
            "sourcefile" => {
                if let Some((p, lines)) = file.take() {
                    put(raw, p, lines);
                }
                let name = xml_attr(attrs, "name").unwrap_or_default();
                file = ["java", "kotlin", "scala", "groovy"]
                    .iter()
                    .map(|lang| {
                        module
                            .join("src/main")
                            .join(lang)
                            .join(&package)
                            .join(&name)
                    })
                    .find(|p| p.is_file())
                    .map(|p| (p, BTreeMap::new()));
            }
            _ => {
                let Some((_, lines)) = file.as_mut() else {
                    continue;
                };
                let Some(nr) = xml_attr_raw(attrs, "nr").and_then(|v| v.parse::<u32>().ok()) else {
                    continue;
                };
                let hit = num(attrs, "ci") > 0;
                let missed_part = hit && (num(attrs, "mi") > 0 || num(attrs, "mb") > 0);
                lines
                    .entry(nr)
                    .or_default()
                    .merge(LineCov { hit, missed_part });
            }
        }
    }
    if let Some((p, lines)) = file {
        put(raw, p, lines);
    }
}

/// Cobertura XML (coverage.py `xml`, coverlet): `<source>` roots, `<class filename>` >
/// `<line number hits branch condition-coverage="50% (1/2)">`.
fn parse_cobertura(xml: &str, report: &Path, cwd: &Path, raw: &mut Raw) {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<(class|line)\s([^>]*)>").expect("valid static regex"));
    static RE_SRC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<source>([^<]*)</source>").expect("valid static regex"));
    let re = &*RE;
    let re_src = &*RE_SRC;
    let sources: Vec<PathBuf> = re_src
        .captures_iter(xml)
        .map(|c| resolve(c[1].trim(), cwd, report))
        .collect();
    let mut file: Option<(PathBuf, BTreeMap<u32, LineCov>)> = None;
    for c in re.captures_iter(xml) {
        let attrs = &c[2];
        if &c[1] == "class" {
            if let Some((p, lines)) = file.take() {
                put(raw, p, lines);
            }
            let Some(name) = xml_attr(attrs, "filename") else {
                continue;
            };
            let path = sources
                .iter()
                .map(|s| s.join(&name))
                .find(|p| p.is_file())
                .unwrap_or_else(|| resolve(&name, cwd, report));
            file = Some((path, BTreeMap::new()));
        } else if let Some((_, lines)) = file.as_mut() {
            let Some(n) = xml_attr_raw(attrs, "number").and_then(|v| v.parse::<u32>().ok()) else {
                continue;
            };
            let hit = xml_attr_raw(attrs, "hits")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                > 0;
            let missed_part = hit
                && xml_attr_raw(attrs, "condition-coverage")
                    .is_some_and(|cc| !cc.starts_with("100%"));
            lines
                .entry(n)
                .or_default()
                .merge(LineCov { hit, missed_part });
        }
    }
    if let Some((p, lines)) = file {
        put(raw, p, lines);
    }
}

/// Files that exist, relative to `root` when under it, sorted, capped.
fn build_report(raw: Raw, root: &Path) -> IdeCoverageReport {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut by_path: BTreeMap<String, BTreeMap<u32, LineCov>> = BTreeMap::new();
    for (path, lines) in raw.into_iter().filter(|(_, lines)| !lines.is_empty()) {
        let Ok(real) = std::fs::canonicalize(&path) else {
            continue;
        };
        let shown = real
            .strip_prefix(&root)
            .map(Path::to_path_buf)
            .unwrap_or(real)
            .to_string_lossy()
            .into_owned();
        let file = by_path.entry(shown).or_default();
        for (n, c) in lines {
            file.entry(n).or_default().merge(c);
        }
    }
    let files = by_path
        .into_iter()
        .take(MAX_REPORT_FILES)
        .map(|(path, lines)| {
            let mut f = IdeCoverageFile {
                path,
                ..Default::default()
            };
            for (n, c) in lines {
                match (c.hit, c.missed_part) {
                    (false, _) => f.missed.push(n),
                    (true, true) => f.partial.push(n),
                    (true, false) => f.covered.push(n),
                }
            }
            f
        })
        .collect();
    totals(files)
}

fn totals(files: Vec<IdeCoverageFile>) -> IdeCoverageReport {
    let covered_lines = files.iter().fold(0u64, |acc, f| {
        acc.saturating_add(f.covered.len().saturating_add(f.partial.len()) as u64)
    });
    let missed_lines = files
        .iter()
        .fold(0u64, |acc, f| acc.saturating_add(f.missed.len() as u64));
    let total_lines = covered_lines.saturating_add(missed_lines);
    let pct = if total_lines == 0 {
        0.0
    } else {
        (covered_lines as f64 * 1000.0 / total_lines as f64).round() / 10.0
    };
    IdeCoverageReport {
        pct,
        covered_lines,
        total_lines,
        files,
    }
}

/// The run's badge text: `82.5% lines`.
pub(super) fn summary(report: &IdeCoverageReport) -> String {
    format!("{:.1}% lines", report.pct)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_go_profile_skips_unbounded_and_invalid_ranges() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("go.mod"), "module example.com/app\n").unwrap();
        let src = dir.path().join("a.go");
        std::fs::write(&src, "package app\n").unwrap();

        let profile = "\
mode: set
example.com/app/a.go:1.1,4000000000.1 1 1
example.com/app/a.go:0.1,2.1 1 1
example.com/app/a.go:10.1,5.1 1 1
example.com/app/a.go:3.1,4.5 2 1
";
        let mut raw = Raw::new();
        parse_go_profile(profile, dir.path(), &mut raw);
        let lines = raw.get(&src).expect("valid block must still be parsed");
        assert_eq!(lines.len(), 2);
        assert!(lines.contains_key(&3) && lines.contains_key(&4));
    }

    #[test]
    fn parse_lcov_rejects_non_finite_hit_counts() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.rs");
        std::fs::write(&src, "fn main() {}\n").unwrap();
        let report = dir.path().join("lcov.info");

        let lcov = format!(
            "SF:{}\nDA:1,inf\nDA:2,NaN\nDA:3,2\nend_of_record\n",
            src.display()
        );
        let mut raw = Raw::new();
        parse_lcov(&lcov, &report, dir.path(), &mut raw);
        let lines = raw.get(&src).expect("file entry parsed");
        assert!(!lines[&1].hit, "inf must not count as covered");
        assert!(!lines[&2].hit, "NaN must not count as covered");
        assert!(lines[&3].hit, "finite positive hits count as covered");
    }

    #[test]
    fn totals_computes_percentage_and_handles_empty() {
        let empty = totals(vec![]);
        assert_eq!(empty.total_lines, 0);
        assert_eq!(empty.pct, 0.0);

        let rep = totals(vec![IdeCoverageFile {
            path: "a.rs".into(),
            covered: vec![1, 2],
            partial: vec![3],
            missed: vec![4],
        }]);
        assert_eq!(rep.covered_lines, 3);
        assert_eq!(rep.total_lines, 4);
        assert_eq!(rep.pct, 75.0);
    }
}
