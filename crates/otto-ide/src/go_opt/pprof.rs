//! Profiling with pprof: capture a CPU / heap / allocs / goroutine / block /
//! mutex profile from a test or benchmark (`go test -cpuprofile …`) or from a
//! running service's `/debug/pprof` endpoint (`go tool pprof -proto`), keep it
//! under the IDE's data for the project (size-capped), and read it back through
//! `go tool pprof -raw` into a top-functions table and a flame graph.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{run_go, tail, GO_OPT_TIMEOUT};
use crate::types::IdeTargetSpec;

/// Profiles kept per project; the oldest go first.
pub const MAX_PROFILES: usize = 30;
/// Bytes of profiles kept per project.
pub const MAX_PROFILE_BYTES_TOTAL: u64 = 256 * 1024 * 1024;
/// Largest single profile kept.
pub const MAX_PROFILE_BYTES: u64 = 64 * 1024 * 1024;
/// Rows of the top table.
pub const TOP_ROWS: usize = 300;
/// Flame graph nodes below this share of the total are dropped.
const FLAME_MIN_SHARE: f64 = 0.001;
const FLAME_MAX_DEPTH: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoProfileKind {
    Cpu,
    Heap,
    Allocs,
    Goroutine,
    Block,
    Mutex,
}

impl GoProfileKind {
    /// The `/debug/pprof/<name>` endpoint.
    fn endpoint(self) -> &'static str {
        match self {
            Self::Cpu => "profile",
            Self::Heap => "heap",
            Self::Allocs => "allocs",
            Self::Goroutine => "goroutine",
            Self::Block => "block",
            Self::Mutex => "mutex",
        }
    }

    /// The `go test` flag that writes this profile.
    fn test_flag(self) -> Result<&'static str> {
        match self {
            Self::Cpu => Ok("-cpuprofile"),
            Self::Heap | Self::Allocs => Ok("-memprofile"),
            Self::Block => Ok("-blockprofile"),
            Self::Mutex => Ok("-mutexprofile"),
            Self::Goroutine => Err(Error::Invalid(
                "go test can't write a goroutine profile; capture it from a running service".into(),
            )),
        }
    }
}

/// Where a profile comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum GoProfileSource {
    /// `go test` in `package` (a folder), with `-run` / `-bench`.
    Test {
        package: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bench: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        benchtime: Option<String>,
    },
    /// A running service: `http(s)://host:port` or a full `/debug/pprof/…` URL.
    Url {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seconds: Option<u32>,
    },
}

/// `POST /ide/go-opt/profiles/capture`.
#[derive(Debug, Clone, Deserialize)]
pub struct GoProfileCaptureReq {
    pub target: IdeTargetSpec,
    pub kind: GoProfileKind,
    #[serde(flatten)]
    pub source: GoProfileSource,
    #[serde(default)]
    pub run_id: Option<String>,
}

/// A stored profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoProfileMeta {
    pub id: String,
    pub kind: GoProfileKind,
    #[serde(flatten)]
    pub source: GoProfileSource,
    /// Unix milliseconds.
    pub created_at: i64,
    pub bytes: u64,
    /// What the list shows ("BenchmarkParse · ./parser", "localhost:6060").
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GoProfilesResp {
    pub profiles: Vec<GoProfileMeta>,
}

/// `POST /ide/go-opt/profiles/view` / `…/delete`.
#[derive(Debug, Clone, Deserialize)]
pub struct GoProfileReq {
    pub target: IdeTargetSpec,
    pub id: String,
    /// A sample type (`alloc_space`, `inuse_space`, `cpu`…); default: the profile's own.
    #[serde(default)]
    pub sample_index: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GoProfileTopRow {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    pub line: u32,
    pub flat: i64,
    pub cum: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GoFlameNode {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    pub line: u32,
    pub value: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<GoFlameNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GoProfileView {
    pub meta: GoProfileMeta,
    /// `name/unit` of every sample type, e.g. `alloc_space/bytes`.
    pub sample_types: Vec<String>,
    /// The one shown.
    pub sample_index: String,
    pub unit: String,
    pub total: i64,
    pub top: Vec<GoProfileTopRow>,
    pub flame: GoFlameNode,
}

/// One frame (inlined frames are their own frames).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub func: String,
    pub file: String,
    pub line: u32,
}

/// What `go tool pprof -raw` prints, parsed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawProfile {
    /// `(name, unit)` per sample type.
    pub sample_types: Vec<(String, String)>,
    /// The `[dflt]` type, when marked.
    pub default_index: Option<usize>,
    /// Values per sample type and location ids, leaf first.
    pub samples: Vec<(Vec<i64>, Vec<u64>)>,
    /// Frames per location id, leaf (innermost inline) first.
    pub locations: HashMap<u64, Vec<Frame>>,
}

/// `func /abs/file.go:12:0 s=10` → frame; `func` alone when unsymbolized.
fn parse_frame(text: &str) -> Frame {
    let t = text.trim();
    let t = match t.rsplit_once(" s=") {
        Some((head, start)) if start.chars().all(|c| c.is_ascii_digit()) => head,
        _ => t,
    };
    let positioned = t.rsplit_once(':').and_then(|(head, col)| {
        col.parse::<u32>().ok()?;
        let (head, line) = head.rsplit_once(':')?;
        Some((head, line.parse::<u32>().ok()?))
    });
    let Some((head, line)) = positioned else {
        return Frame {
            func: t.to_string(),
            file: String::new(),
            line: 0,
        };
    };
    let split = head.find(" /").or_else(|| head.rfind(' '));
    match split {
        Some(at) => Frame {
            func: head[..at].to_string(),
            file: head[at + 1..].to_string(),
            line,
        },
        None => Frame {
            func: head.to_string(),
            file: String::new(),
            line,
        },
    }
}

/// Parse `go tool pprof -raw` (profile.Profile's text form).
pub fn parse_raw(text: &str) -> RawProfile {
    enum At {
        Head,
        Types,
        Samples,
        Locations,
        Done,
    }
    let mut p = RawProfile::default();
    let mut at = At::Head;
    let mut loc: Option<u64> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        match at {
            At::Head if trimmed == "Samples:" => at = At::Types,
            At::Head | At::Done => {}
            At::Types if !trimmed.is_empty() => {
                for (i, tok) in trimmed.split_whitespace().enumerate() {
                    let (tok, dflt) = match tok.strip_suffix("[dflt]") {
                        Some(t) => (t, true),
                        None => (tok, false),
                    };
                    let (name, unit) = tok.split_once('/').unwrap_or((tok, "count"));
                    p.sample_types.push((name.to_string(), unit.to_string()));
                    if dflt {
                        p.default_index = Some(i);
                    }
                }
                at = At::Samples;
            }
            At::Types => {}
            At::Samples if trimmed == "Locations" => at = At::Locations,
            At::Samples => {
                // `v1 v2: loc loc …`; label lines (`bytes:[16]`, `{k=v}`) don't parse.
                let Some((vals, locs)) = trimmed.split_once(':') else {
                    continue;
                };
                let vals: Option<Vec<i64>> =
                    vals.split_whitespace().map(|v| v.parse().ok()).collect();
                let locs: Option<Vec<u64>> =
                    locs.split_whitespace().map(|v| v.parse().ok()).collect();
                if let (Some(vals), Some(locs)) = (vals, locs) {
                    if !vals.is_empty() && vals.len() == p.sample_types.len() {
                        p.samples.push((vals, locs));
                    }
                }
            }
            At::Locations if trimmed.starts_with("Mappings") => at = At::Done,
            At::Locations => {
                // `  7: 0x1007 M=1 func file:line:col s=N`, then indented inline frames.
                let head = trimmed
                    .split_once(": ")
                    .filter(|(id, _)| id.chars().all(|c| c.is_ascii_digit()));
                if let Some((id, rest)) = head {
                    let id: u64 = id.parse().unwrap_or(0);
                    let mut toks = rest.splitn(2, ' ');
                    let _addr = toks.next();
                    let mut rest = toks.next().unwrap_or("");
                    if let Some(r) = rest.strip_prefix("M=") {
                        rest = r.split_once(' ').map(|(_, r)| r).unwrap_or("");
                    }
                    let frames = p.locations.entry(id).or_default();
                    if !rest.trim().is_empty() {
                        frames.push(parse_frame(rest));
                    }
                    loc = Some(id);
                } else if let (Some(id), false) = (loc, trimmed.is_empty()) {
                    p.locations
                        .entry(id)
                        .or_default()
                        .push(parse_frame(trimmed));
                }
            }
        }
    }
    p
}

#[derive(Default)]
struct Node {
    file: String,
    line: u32,
    value: i64,
    children: BTreeMap<String, Node>,
}

fn finish(name: String, node: Node, min: i64, depth: usize) -> GoFlameNode {
    let mut children: Vec<GoFlameNode> = if depth >= FLAME_MAX_DEPTH {
        Vec::new()
    } else {
        (node.children.into_iter())
            .filter(|(_, c)| c.value >= min && c.value > 0)
            .map(|(n, c)| finish(n, c, min, depth + 1))
            .collect()
    };
    children.sort_by(|a, b| b.value.cmp(&a.value).then_with(|| a.name.cmp(&b.name)));
    GoFlameNode {
        name,
        file: node.file,
        line: node.line,
        value: node.value,
        children,
    }
}

/// The top table and the flame graph for sample type `index`.
pub fn summarize(p: &RawProfile, index: usize) -> (i64, Vec<GoProfileTopRow>, GoFlameNode) {
    let unknown = || {
        vec![Frame {
            func: "?".into(),
            file: String::new(),
            line: 0,
        }]
    };
    let mut total = 0i64;
    let mut root = Node::default();
    let mut rows: HashMap<String, GoProfileTopRow> = HashMap::new();
    for (vals, locs) in &p.samples {
        let v = vals.get(index).copied().unwrap_or(0);
        if v == 0 {
            continue;
        }
        total += v;
        // Leaf first: location order, and inline frames within a location.
        let stack: Vec<Frame> = (locs.iter())
            .flat_map(|id| {
                p.locations
                    .get(id)
                    .filter(|f| !f.is_empty())
                    .cloned()
                    .unwrap_or_else(unknown)
            })
            .collect();
        let mut seen: HashSet<&str> = HashSet::with_capacity(stack.len());
        for (i, f) in stack.iter().enumerate() {
            let row = if let Some(existing) = rows.get_mut(f.func.as_str()) {
                existing
            } else {
                rows.entry(f.func.clone())
                    .or_insert_with(|| GoProfileTopRow {
                        name: f.func.clone(),
                        file: f.file.clone(),
                        line: f.line,
                        flat: 0,
                        cum: 0,
                    })
            };
            if i == 0 {
                row.flat = row.flat.saturating_add(v);
            }
            if seen.insert(f.func.as_str()) {
                row.cum = row.cum.saturating_add(v);
            }
        }
        fn child_mut<'a>(node: &'a mut Node, f: &Frame) -> Option<&'a mut Node> {
            if !node.children.contains_key(f.func.as_str()) {
                node.children.insert(
                    f.func.clone(),
                    Node {
                        file: f.file.clone(),
                        line: f.line,
                        ..Node::default()
                    },
                );
            }
            node.children.get_mut(f.func.as_str())
        }
        let mut node = &mut root;
        node.value = node.value.saturating_add(v);
        for f in stack.iter().rev() {
            let Some(child) = child_mut(node, f) else {
                break;
            };
            node = child;
            node.value = node.value.saturating_add(v);
        }
    }
    let mut top: Vec<GoProfileTopRow> = rows.into_values().collect();
    top.sort_by(|a, b| {
        b.flat
            .cmp(&a.flat)
            .then(b.cum.cmp(&a.cum))
            .then_with(|| a.name.cmp(&b.name))
    });
    top.truncate(TOP_ROWS);
    let raw_min = (total.unsigned_abs() as f64) * FLAME_MIN_SHARE;
    let min = if raw_min.is_finite() && raw_min > 0.0 {
        raw_min.min(i64::MAX as f64) as i64
    } else {
        0
    };
    (total, top, finish("root".into(), root, min, 0))
}

/// `<data>/ide-go-profiles/<project hash>/`.
pub fn profile_dir(data_dir: &Path, target: &IdeTargetSpec) -> PathBuf {
    let key = hex::encode(Sha256::digest(target.project_key().as_bytes()));
    data_dir.join("ide-go-profiles").join(&key[..16])
}

fn valid_id(id: &str) -> Result<&str> {
    if !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric()) {
        Ok(id)
    } else {
        Err(Error::Invalid("bad profile id".into()))
    }
}

/// Stored profiles, newest first.
#[allow(clippy::disallowed_methods)]
pub fn list_profiles(dir: &Path) -> Vec<GoProfileMeta> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<GoProfileMeta> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let f = std::fs::File::open(e.path()).ok()?;
            serde_json::from_reader(std::io::BufReader::new(f)).ok()
        })
        .collect();
    out.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    out
}

#[allow(clippy::disallowed_methods)]
pub fn delete_profile(dir: &Path, id: &str) -> Result<()> {
    let id = valid_id(id)?;
    let _ = std::fs::remove_file(dir.join(format!("{id}.pb.gz")));
    std::fs::remove_file(dir.join(format!("{id}.json")))
        .map_err(|_| Error::NotFound(format!("profile {id}")))
}

/// Drop the oldest profiles past [`MAX_PROFILES`] / [`MAX_PROFILE_BYTES_TOTAL`].
pub fn prune(dir: &Path) {
    let mut kept = 0u64;
    for (i, m) in list_profiles(dir).iter().enumerate() {
        kept += m.bytes;
        if i >= MAX_PROFILES || kept > MAX_PROFILE_BYTES_TOTAL {
            let _ = delete_profile(dir, &m.id);
        }
    }
}

fn pprof_url(raw: &str, kind: GoProfileKind) -> Result<String> {
    let url = raw.trim();
    let mut parsed =
        reqwest::Url::parse(url).map_err(|e| Error::Invalid(format!("bad URL: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::Invalid("the profile URL must be http(s)".into()));
    }
    otto_netguard::precheck_url_allow_local(parsed.as_str()).map_err(Error::Invalid)?;
    if parsed.path().contains("/debug/pprof/") {
        return Ok(parsed.to_string());
    }
    let base_path = parsed.path().trim_end_matches('/');
    let new_path = format!("{base_path}/debug/pprof/{}", kind.endpoint());
    parsed.set_path(&new_path);
    Ok(parsed.to_string())
}

/// Per-capture temp directory guard for `PPROF_TMPDIR`: cleans up ONLY its own
/// `.tmp-<id>` directory on drop/finish so concurrent captures never clobber
/// each other.
struct CaptureTmpGuard {
    dir: PathBuf,
    cleaned: bool,
}

impl CaptureTmpGuard {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            cleaned: false,
        }
    }

    fn path(&self) -> &Path {
        &self.dir
    }

    async fn cleanup(mut self) {
        if !self.cleaned {
            self.cleaned = true;
            let _ = tokio::fs::remove_dir_all(&self.dir).await;
        }
    }
}

impl Drop for CaptureTmpGuard {
    fn drop(&mut self) {
        if !self.cleaned {
            self.cleaned = true;
            let p = std::mem::take(&mut self.dir);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = tokio::fs::remove_dir_all(p).await;
                });
            }
        }
    }
}

fn label_of(source: &GoProfileSource) -> String {
    match source {
        GoProfileSource::Test {
            package,
            run,
            bench,
            ..
        } => {
            let what = bench
                .as_deref()
                .or(run.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or("tests");
            format!("{what} · {package}")
        }
        GoProfileSource::Url { url, .. } => reqwest::Url::parse(url)
            .ok()
            .and_then(|u| {
                Some(format!(
                    "{}{}",
                    u.host_str()?,
                    u.port().map(|p| format!(":{p}")).unwrap_or_default()
                ))
            })
            .unwrap_or_else(|| url.clone()),
    }
}

/// Capture a profile into `dir` and record it. `module_dir` + `package_dir`
/// are the test's module and package folders (resolved by the caller).
#[allow(clippy::too_many_arguments)]
pub async fn capture(
    go: &Path,
    env: &BTreeMap<String, String>,
    dir: &Path,
    kind: GoProfileKind,
    source: GoProfileSource,
    module_dir: Option<&Path>,
    package_pattern: Option<&str>,
    now_ms: i64,
) -> Result<GoProfileMeta> {
    (tokio::fs::create_dir_all(dir).await)
        .map_err(|e| Error::Internal(format!("profile dir: {e}")))?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let out_path = dir.join(format!("{id}.pb.gz"));
    let mut env = env.clone();
    let (args, cwd, timeout, scratch, pprof_tmp_guard) = match &source {
        GoProfileSource::Test {
            run,
            bench,
            benchtime,
            ..
        } => {
            let (Some(module_dir), Some(pattern)) = (module_dir, package_pattern) else {
                return Err(Error::Invalid(
                    "a test profile needs a package folder".into(),
                ));
            };
            let scratch = dir.join(format!(".{id}.test"));
            let bench = bench.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let run = run.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let mut a: Vec<String> = vec!["test".into(), "-count=1".into()];
            a.extend([
                "-run".into(),
                run.unwrap_or(if bench.is_some() { "^$" } else { "." })
                    .into(),
            ]);
            if let Some(b) = bench {
                a.extend(["-bench".into(), b.into()]);
                if let Some(t) = benchtime
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    a.extend(["-benchtime".into(), t.into()]);
                }
            }
            a.extend([
                kind.test_flag()?.into(),
                out_path.to_string_lossy().into_owned(),
            ]);
            a.extend([
                "-o".into(),
                scratch.to_string_lossy().into_owned(),
                pattern.into(),
            ]);
            (
                a,
                module_dir.to_path_buf(),
                GO_OPT_TIMEOUT,
                Some(scratch),
                None,
            )
        }
        GoProfileSource::Url { url, seconds } => {
            let url = pprof_url(url, kind)?;
            otto_netguard::check_url_allow_local(&url)
                .await
                .map_err(Error::Invalid)?;
            let secs = seconds.unwrap_or(30).clamp(1, 600);
            let mut a: Vec<String> = ["tool", "pprof", "-proto", "-output"]
                .map(String::from)
                .to_vec();
            a.push(out_path.to_string_lossy().into_owned());
            if kind == GoProfileKind::Cpu {
                a.extend(["-seconds".into(), secs.to_string()]);
            }
            a.push(url);
            // pprof also saves every fetched profile under $HOME/pprof unless told otherwise.
            // Use a per-capture directory so concurrent captures never wipe each other.
            let pprof_tmp = CaptureTmpGuard::new(dir.join(format!(".tmp-{id}")));
            env.insert(
                "PPROF_TMPDIR".into(),
                pprof_tmp.path().to_string_lossy().into_owned(),
            );
            (
                a,
                dir.to_path_buf(),
                Duration::from_secs(u64::from(secs) + 120),
                None,
                Some(pprof_tmp),
            )
        }
    };
    let res = run_go(go, &args, &cwd, &env, timeout).await;
    if let Some(s) = scratch {
        let _ = tokio::fs::remove_file(s).await;
    }
    if let Some(tmp_guard) = pprof_tmp_guard {
        tmp_guard.cleanup().await;
    }
    let out = res?;
    let bytes = tokio::fs::metadata(&out_path)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    if !out.success() || bytes == 0 {
        let _ = tokio::fs::remove_file(&out_path).await;
        let what = tail(&format!("{}\n{}", out.stdout, out.stderr), 4000);
        return Err(Error::Invalid(format!("no profile was written:\n{what}")));
    }
    if bytes > MAX_PROFILE_BYTES {
        let _ = tokio::fs::remove_file(&out_path).await;
        return Err(Error::PayloadTooLarge(format!(
            "the profile is {} MB; the limit is {} MB",
            bytes / (1024 * 1024),
            MAX_PROFILE_BYTES / (1024 * 1024)
        )));
    }
    let meta = GoProfileMeta {
        id: id.clone(),
        kind,
        label: label_of(&source),
        source,
        created_at: now_ms,
        bytes,
    };
    crate::atomic_fs::atomic_write_json_async(dir.join(format!("{id}.json")), meta.clone(), true)
        .await
        .map_err(|e| Error::Internal(format!("write profile record: {e}")))?;
    let d = dir.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || prune(&d)).await;
    Ok(meta)
}

/// Read a stored profile back as a top table + flame graph.
pub async fn view(
    go: &Path,
    env: &BTreeMap<String, String>,
    dir: &Path,
    id: &str,
    sample_index: Option<&str>,
) -> Result<GoProfileView> {
    let id = valid_id(id)?;
    let meta: GoProfileMeta = (tokio::fs::read(dir.join(format!("{id}.json"))).await)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| Error::NotFound(format!("profile {id}")))?;
    let file = format!("{id}.pb.gz");
    let args: Vec<String> = vec!["tool".into(), "pprof".into(), "-raw".into(), file];
    let out = run_go(go, &args, dir, env, Duration::from_secs(120)).await?;
    if !out.success() {
        return Err(Error::Invalid(format!(
            "go tool pprof failed:\n{}",
            tail(&out.stderr, 4000)
        )));
    }
    let raw = tokio::task::spawn_blocking(move || parse_raw(&out.stdout))
        .await
        .map_err(|e| Error::Internal(format!("pprof parse worker: {e}")))?;
    if raw.sample_types.is_empty() {
        return Err(Error::Invalid("go tool pprof printed no samples".into()));
    }
    let index = sample_index
        .and_then(|want| raw.sample_types.iter().position(|(n, _)| n == want))
        .or_else(|| raw.default_index.filter(|&i| i < raw.sample_types.len()))
        .unwrap_or_else(|| raw.sample_types.len().saturating_sub(1));
    let (total, top, flame) = summarize(&raw, index);
    let (name, unit) = raw.sample_types[index].clone();
    Ok(GoProfileView {
        meta,
        sample_types: raw
            .sample_types
            .iter()
            .map(|(n, u)| format!("{n}/{u}"))
            .collect(),
        sample_index: name,
        unit,
        total,
        top,
        flame,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pprof_url_blocks_metadata_ips_and_preserves_query_string() {
        assert!(pprof_url(
            "http://169.254.169.254/latest/meta-data",
            GoProfileKind::Heap
        )
        .is_err());
        assert!(pprof_url("http://[fe80::1]/debug/pprof/heap", GoProfileKind::Heap).is_err());

        let got = pprof_url("http://127.0.0.1:6060?foo=1", GoProfileKind::Heap).unwrap();
        assert_eq!(got, "http://127.0.0.1:6060/debug/pprof/heap?foo=1");

        let explicit = pprof_url(
            "http://127.0.0.1:6060/debug/pprof/profile?seconds=5",
            GoProfileKind::Cpu,
        )
        .unwrap();
        assert_eq!(
            explicit,
            "http://127.0.0.1:6060/debug/pprof/profile?seconds=5"
        );
    }

    #[tokio::test]
    async fn concurrent_capture_tmp_guards_are_isolated() {
        let dir = tempfile::tempdir().unwrap();
        let g1 = CaptureTmpGuard::new(dir.path().join(".tmp-cap1"));
        let g2 = CaptureTmpGuard::new(dir.path().join(".tmp-cap2"));
        tokio::fs::create_dir_all(g1.path()).await.unwrap();
        tokio::fs::create_dir_all(g2.path()).await.unwrap();
        tokio::fs::write(g2.path().join("in-flight.pb.gz"), b"data")
            .await
            .unwrap();

        g1.cleanup().await;
        assert!(!dir.path().join(".tmp-cap1").exists());
        assert!(
            g2.path().join("in-flight.pb.gz").exists(),
            "finishing capture 1 must leave capture 2's PPROF_TMPDIR intact"
        );
        g2.cleanup().await;
        assert!(!dir.path().join(".tmp-cap2").exists());
    }
}
