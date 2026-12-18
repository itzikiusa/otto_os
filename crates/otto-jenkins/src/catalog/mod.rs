//! The step catalogue the Jenkinsfile language server completes and hovers
//! from (design `jenkins-devops.md` §4 "Layer 1", §6 budget).
//!
//! Built from the bound controller's own pages, settled live on Jenkins
//! 2.580.3: the GDSL (`pipeline-syntax/gdsl`, which steps take a body and
//! which need a node — [`steps::parse_gdsl`]), the reference page
//! (`pipeline-syntax/html`: every step incl. metasteps such as
//! `archiveArtifacts`, required / optional parameters, types, help) and the
//! globals page (`env`, `params`, `currentBuild`… and the environment
//! variables). The Declarative directive values (options, agent types, `when`
//! conditions, `post` conditions, triggers, parameter and tool types) come
//! from the controller's linter, which lists the valid ones when it meets an
//! unknown one. The step -> plugin mapping is not exposed to a read-only
//! user, so items name the catalogue they came from instead.
//!
//! The daemon writes it to `<data_dir>/jenkins/<controller-id>/catalog.json`
//! ([`ensure`]): fetched on first use and refetched when it is older than
//! [`CHECK_EVERY`] (6 h) or on request; the fingerprint says whether the
//! plugins changed what it holds. The language server only reads that file
//! ([`load`]) and falls back to the bundled baseline generated from the
//! sandbox controller (`assets/baseline-catalog.json`, `tests/catalog_live.rs`).

pub mod html;

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use axum::extract::{Path as AxPath, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};

use crate::client::{JResult, JenkinsClient};
use crate::http::ApiResult;
use crate::{controllers, pipeline, steps, JenkinsCtx};

/// How long a fetched catalogue is used before the controller is asked again (design §6: ≤ every 6 h).
pub const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

/// A step parameter.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    /// As Jenkins names it: `String`, `boolean`, `int`, `List`, `Object`…
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ty: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
}

/// A step of the catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CatStep {
    pub name: String,
    /// Jenkins' one-line title ("Shell Script").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Help as Markdown.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Param>,
    /// Takes a `{ … }` body (`withCredentials`, `timeout`, `dir`…).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub block: bool,
    /// Needs a node / agent workspace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub node: bool,
    /// Listed under "Advanced/Deprecated Steps".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub advanced: bool,
}

/// A global or environment variable.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Named {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
}

/// The Declarative directive values the controller accepts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Directives {
    pub options: Vec<String>,
    pub stage_options: Vec<String>,
    pub agents: Vec<String>,
    pub when: Vec<String>,
    pub post: Vec<String>,
    pub triggers: Vec<String>,
    pub parameters: Vec<String>,
    pub tools: Vec<String>,
}

/// Where a catalogue came from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Origin {
    /// `controller` or `baseline`.
    pub kind: String,
    /// The controller's name in Otto (`baseline`: the sandbox it was made on).
    pub name: String,
    /// The controller's URL when it was fetched (a changed URL refetches).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Jenkins' version (`X-Jenkins`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub jenkins: String,
    /// The baseline's plugin set (`artifactId:version`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
}

/// The catalogue file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    pub origin: Origin,
    /// Unix seconds: when this content was first fetched / last confirmed.
    pub fetched_at: i64,
    pub checked_at: i64,
    /// Hash of the content: a change means the plugins changed it.
    pub fingerprint: String,
    pub steps: Vec<CatStep>,
    pub globals: Vec<Named>,
    pub env_vars: Vec<Named>,
    pub directives: Directives,
}

impl Catalog {
    pub fn step(&self, name: &str) -> Option<&CatStep> {
        self.steps
            .binary_search_by(|s| s.name.as_str().cmp(name))
            .ok()
            .map(|idx| &self.steps[idx])
    }

    pub fn is_baseline(&self) -> bool {
        self.origin.kind == "baseline"
    }

    /// Where its items come from, for completion details and hovers:
    /// "sandbox catalogue · 2 h old" / "bundled baseline (Jenkins 2.580.3)".
    pub fn label(&self, now: i64) -> String {
        if self.is_baseline() {
            return format!("bundled baseline (Jenkins {})", self.origin.jenkins);
        }
        format!(
            "{} catalogue · {}",
            self.origin.name,
            age(now - self.checked_at)
        )
    }

    fn content_hash(&self) -> String {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&self.steps, &self.globals, &self.env_vars, &self.directives).hash(&mut h);
        format!("{:016x}", h.finish())
    }
}

/// "just now", "12 min old", "2 h old", "3 days old".
pub fn age(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min old", s / 60),
        s if s < 2 * 86_400 => format!("{} h old", s / 3600),
        s => format!("{} days old", s / 86_400),
    }
}

/// Merge the three pages into steps / globals / environment variables.
pub fn build(
    gdsl: &str,
    reference: &str,
    globals_page: &str,
) -> (Vec<CatStep>, Vec<Named>, Vec<Named>) {
    let gdsl = steps::parse_gdsl(gdsl);
    // Index first GDSL entry per step name for O(1) lookup while merging HTML steps.
    let mut gdsl_steps: HashMap<&str, &steps::Step> = HashMap::with_capacity(gdsl.len());
    for g in gdsl.iter().filter(|g| g.kind == "step") {
        gdsl_steps.entry(g.name.as_str()).or_insert(g);
    }
    let html_steps = html::steps(reference);
    let mut out: Vec<CatStep> = Vec::with_capacity(html_steps.len() + gdsl_steps.len());
    let mut known: HashSet<String> = HashSet::with_capacity(html_steps.len());
    for h in html_steps {
        let g = gdsl_steps.get(h.name.as_str()).copied();
        known.insert(h.name.clone());
        out.push(CatStep {
            block: g.is_some_and(|g| g.signatures.iter().any(|s| s.contains("body: Closure"))),
            node: g.is_some_and(|g| g.requires_node),
            name: h.name,
            title: h.title,
            doc: h.doc,
            params: h.params,
            advanced: h.advanced,
        });
    }
    for g in gdsl
        .iter()
        .filter(|g| g.kind == "step" && !known.contains(&g.name))
    {
        out.push(CatStep {
            name: g.name.clone(),
            title: g.doc.clone(),
            doc: String::new(),
            params: Vec::new(),
            block: g.signatures.iter().any(|s| s.contains("body: Closure")),
            node: g.requires_node,
            advanced: false,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    let (mut globals, env) = html::globals(globals_page);
    let mut global_names: HashSet<String> = globals.iter().map(|v| v.name.clone()).collect();
    for g in gdsl.iter().filter(|g| g.kind == "variable") {
        if global_names.insert(g.name.clone()) {
            globals.push(Named {
                name: g.name.clone(),
                doc: String::new(),
            });
        }
    }
    (out, globals, env)
}

/// An unknown name the linter is asked about.
const PROBE: &str = "ottoProbeUnknown";

/// The Jenkinsfile that makes the linter list the valid values of one directive.
fn probe_text(which: &str) -> String {
    let stage =
        |inner: &str| format!("stages {{ stage('a') {{ {inner}\n steps {{ echo 'x' }} }} }}");
    match which {
        "options" => format!(
            "pipeline {{ agent none\n options {{ {PROBE}() }}\n {} }}",
            stage("")
        ),
        "stage_options" => format!(
            "pipeline {{ agent none\n {} }}",
            stage(&format!("options {{ {PROBE}() }}"))
        ),
        "agents" => format!("pipeline {{ agent {{ {PROBE} 'x' }}\n {} }}", stage("")),
        "when" => format!(
            "pipeline {{ agent none\n {} }}",
            stage(&format!("when {{ {PROBE} 'x' }}"))
        ),
        "post" => format!(
            "pipeline {{ agent none\n {}\n post {{ {PROBE} {{ echo 'x' }} }} }}",
            stage("")
        ),
        "triggers" => format!(
            "pipeline {{ agent none\n triggers {{ {PROBE}('x') }}\n {} }}",
            stage("")
        ),
        "parameters" => format!(
            "pipeline {{ agent none\n parameters {{ {PROBE}(name: 'x') }}\n {} }}",
            stage("")
        ),
        _ => format!(
            "pipeline {{ agent none\n tools {{ {PROBE} 'x' }}\n {} }}",
            stage("")
        ),
    }
}

/// The values a linter error lists: `Valid option types: [a, b] @ line …`,
/// `Must be one of [any, label, none]`, `Valid conditionals are: a, b @ line …`.
/// Class names (`hudson.model.JDK`) are left out.
pub fn listed(message: &str) -> Vec<String> {
    let msg = message.split(" @ line").next().unwrap_or(message);
    let list = match (msg.rfind('['), msg.rfind(']')) {
        (Some(a), Some(b)) if a < b => &msg[a + 1..b],
        _ => msg.rsplit_once(": ").map_or("", |(_, l)| l),
    };
    list.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .map(str::to_string)
        .collect()
}

/// Ask the controller's linter for every directive list concurrently; a list it
/// does not give (another message, an older Jenkins) keeps the baseline's.
async fn directives(c: &JenkinsClient) -> JResult<Directives> {
    let probe = |which: &'static str| async move {
        let lint = pipeline::lint(c, &probe_text(which)).await?;
        Ok::<Option<Vec<String>>, crate::client::JenkinsError>(
            lint.errors
                .iter()
                .map(|e| listed(&e.message))
                .find(|l| !l.is_empty()),
        )
    };
    let (options, stage_options, agents, when, post, triggers, parameters, tools) = tokio::try_join!(
        probe("options"),
        probe("stage_options"),
        probe("agents"),
        probe("when"),
        probe("post"),
        probe("triggers"),
        probe("parameters"),
        probe("tools"),
    )?;
    let base = &baseline().directives;
    Ok(Directives {
        options: options.unwrap_or_else(|| base.options.clone()),
        stage_options: stage_options.unwrap_or_else(|| base.stage_options.clone()),
        agents: agents.unwrap_or_else(|| base.agents.clone()),
        when: when.unwrap_or_else(|| base.when.clone()),
        post: post.unwrap_or_else(|| base.post.clone()),
        triggers: triggers.unwrap_or_else(|| base.triggers.clone()),
        parameters: parameters.unwrap_or_else(|| base.parameters.clone()),
        tools: tools.unwrap_or_else(|| base.tools.clone()),
    })
}

/// Fetch a catalogue from the controller (three pages and eight linter calls,
/// all run concurrently).
pub async fn fetch(c: &JenkinsClient, controller_name: &str, now: i64) -> JResult<Catalog> {
    let url = c.url("").map(|u| u.to_string()).unwrap_or_default();
    let (gdsl, reference, globals_reply, directives) = tokio::try_join!(
        pipeline::gdsl(c),
        c.get("pipeline-syntax/html"),
        c.get("pipeline-syntax/globals"),
        directives(c),
    )?;
    let jenkins = reference
        .header("x-jenkins")
        .unwrap_or_default()
        .to_string();
    let reference_text = reference.into_text();
    let globals_page = globals_reply.into_text();
    let (steps, globals, env_vars) = build(&gdsl, &reference_text, &globals_page);
    let mut cat = Catalog {
        origin: Origin {
            kind: "controller".into(),
            name: controller_name.to_string(),
            url,
            jenkins,
            plugins: Vec::new(),
        },
        fetched_at: now,
        checked_at: now,
        fingerprint: String::new(),
        steps,
        globals,
        env_vars,
        directives,
    };
    cat.fingerprint = cat.content_hash();
    Ok(cat)
}

/// `<data_dir>/jenkins`: where the daemon keeps one folder per controller.
pub fn cache_root() -> Option<PathBuf> {
    otto_core::secret_paths::otto_data_dirs()
        .into_iter()
        .next()
        .map(|d| d.join("jenkins"))
}

/// A controller id as a folder name (Otto's ids are letters, digits and `-`).
fn safe_id(id: &str) -> Option<&str> {
    (!id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
    .then_some(id)
}

pub fn cache_path(root: &Path, controller_id: &str) -> Option<PathBuf> {
    safe_id(controller_id).map(|id| root.join(id).join("catalog.json"))
}

fn parse(bytes: &[u8]) -> Option<Catalog> {
    let mut cat: Catalog = serde_json::from_slice(bytes).ok()?;
    if !cat.steps.windows(2).all(|w| w[0].name <= w[1].name) {
        cat.steps.sort_by(|a, b| a.name.cmp(&b.name));
    }
    Some(cat)
}

fn parse_reader<R: std::io::Read>(reader: R) -> Option<Catalog> {
    let mut cat: Catalog = serde_json::from_reader(reader).ok()?;
    if !cat.steps.windows(2).all(|w| w[0].name <= w[1].name) {
        cat.steps.sort_by(|a, b| a.name.cmp(&b.name));
    }
    Some(cat)
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Written through a unique temporary file, in a folder only the daemon user can read.
async fn write_private(path: &Path, cat: &Catalog) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(path);
    tokio::fs::create_dir_all(dir).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).await?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("catalog.json");
    let tmp = dir.join(format!("{file_name}.{}.{seq}.tmp", std::process::id()));
    let path_owned = path.to_path_buf();
    let cat_owned = cat.clone();
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        use std::io::Write;
        let write_res = (|| -> std::io::Result<()> {
            let file = std::fs::File::create(&tmp)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            let mut writer = std::io::BufWriter::new(file);
            serde_json::to_writer(&mut writer, &cat_owned)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            writer.flush()?;
            writer
                .into_inner()
                .map_err(|e| e.into_error())?
                .sync_all()?;
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = std::fs::rename(&tmp, &path_owned) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    })
    .await
    .map_err(std::io::Error::other)?
}

/// What the IDE shows about the catalogue a project's Jenkinsfiles complete from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CatalogMeta {
    /// `controller` (its cached catalogue) or `baseline` (none cached yet).
    pub source: String,
    pub jenkins_version: String,
    pub steps: usize,
    /// Unix milliseconds; absent for the baseline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<i64>,
    /// This call fetched content that differs from what was cached.
    pub changed: bool,
    /// Why the controller could not be asked (the cached or bundled catalogue is used).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn meta(cat: &Catalog, changed: bool, error: Option<String>) -> CatalogMeta {
    let baseline = cat.is_baseline();
    CatalogMeta {
        source: cat.origin.kind.clone(),
        jenkins_version: cat.origin.jenkins.clone(),
        steps: cat.steps.len(),
        fetched_at: (!baseline).then_some(cat.fetched_at * 1000),
        checked_at: (!baseline).then_some(cat.checked_at * 1000),
        changed,
        error,
    }
}

/// File revision `(mtime, len)` used to skip rereading/parsing an unchanged
/// `catalog.json` on cache hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileRev {
    mtime: Option<SystemTime>,
    len: u64,
}

impl FileRev {
    fn from_meta(m: &std::fs::Metadata) -> Self {
        Self {
            mtime: m.modified().ok(),
            len: m.len(),
        }
    }
}

struct CachedCatalog {
    rev: FileRev,
    cat: Arc<Catalog>,
}

const MAX_CACHED_CATALOGS: usize = 32;

static CATALOG_MEM_CACHE: LazyLock<Mutex<HashMap<PathBuf, CachedCatalog>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cache_get_by_rev(path: &Path, rev: FileRev) -> Option<Arc<Catalog>> {
    let guard = CATALOG_MEM_CACHE.lock().ok()?;
    guard
        .get(path)
        .filter(|entry| entry.rev == rev)
        .map(|entry| Arc::clone(&entry.cat))
}

fn cache_put_with_rev(path: PathBuf, rev: FileRev, cat: Arc<Catalog>) {
    if let Ok(mut guard) = CATALOG_MEM_CACHE.lock() {
        if guard.len() >= MAX_CACHED_CATALOGS && !guard.contains_key(&path) {
            guard.clear();
        }
        guard.insert(path, CachedCatalog { rev, cat });
    }
}

fn cache_remove(path: &Path) {
    if let Ok(mut guard) = CATALOG_MEM_CACHE.lock() {
        guard.remove(path);
    }
}

/// Async read of `path` that checks `(mtime, len)` against [`CATALOG_MEM_CACHE`]
/// before reading and parsing the JSON file.
async fn read_cached_async(path: &Path) -> Option<Arc<Catalog>> {
    let Ok(meta) = tokio::fs::metadata(path).await else {
        cache_remove(path);
        return None;
    };
    let rev = FileRev::from_meta(&meta);
    if let Some(hit) = cache_get_by_rev(path, rev) {
        return Some(hit);
    }
    let bytes = tokio::fs::read(path).await.ok()?;
    let cat = Arc::new(parse(&bytes)?);
    // Re-stat after read so the cached revision matches the bytes we parsed.
    let final_rev = tokio::fs::metadata(path)
        .await
        .ok()
        .map(|m| FileRev::from_meta(&m))
        .unwrap_or(rev);
    cache_put_with_rev(path.to_path_buf(), final_rev, Arc::clone(&cat));
    Some(cat)
}

/// Sync read of `path` for [`load`] that checks `(mtime, len)` before reading/parsing.
#[allow(clippy::disallowed_methods)]
fn read_cached_sync(path: &Path) -> Option<Arc<Catalog>> {
    let Ok(meta) = std::fs::metadata(path) else {
        cache_remove(path);
        return None;
    };
    let rev = FileRev::from_meta(&meta);
    if let Some(hit) = cache_get_by_rev(path, rev) {
        return Some(hit);
    }
    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(file);
    let cat = Arc::new(parse_reader(reader)?);
    let final_rev = std::fs::metadata(path)
        .ok()
        .map(|m| FileRev::from_meta(&m))
        .unwrap_or(rev);
    cache_put_with_rev(path.to_path_buf(), final_rev, Arc::clone(&cat));
    Some(cat)
}

type CatalogFlight = (
    String,
    String,
    tokio::sync::watch::Receiver<Option<CatalogMeta>>,
);
static INFLIGHT_REFRESHES: LazyLock<Mutex<HashMap<PathBuf, CatalogFlight>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct InflightGuard {
    path: PathBuf,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = INFLIGHT_REFRESHES.lock() {
            guard.remove(&self.path);
        }
    }
}

async fn ensure_leader(
    c: JenkinsClient,
    controller_name: &str,
    controller_url: &str,
    path: &Path,
    refresh: bool,
    now: i64,
) -> CatalogMeta {
    let old = read_cached_async(path).await;
    let old = old.filter(|o| o.origin.url == controller_url);
    if let Some(old) = old.as_deref().filter(|o| {
        !refresh
            && now - o.checked_at < CHECK_EVERY.as_secs() as i64
            && o.origin.name == controller_name
            && o.origin.url == controller_url
    }) {
        return meta(old, false, None);
    }
    let mut cat = match fetch(&c, controller_name, now).await {
        Ok(cat) => cat,
        Err(e) => {
            return meta(
                old.as_deref().unwrap_or(baseline()),
                false,
                Some(e.to_string()),
            )
        }
    };
    let changed = old
        .as_deref()
        .is_none_or(|o| o.fingerprint != cat.fingerprint);
    if let Some(o) = old.as_deref().filter(|_| !changed) {
        cat.fetched_at = o.fetched_at;
    }
    if let Err(e) = write_private(path, &cat).await {
        return meta(
            &cat,
            changed,
            Some(format!("Couldn't save the catalogue ({e}).")),
        );
    }
    let out = meta(&cat, changed, None);
    if let Ok(m) = tokio::fs::metadata(path).await {
        cache_put_with_rev(path.to_path_buf(), FileRev::from_meta(&m), Arc::new(cat));
    }
    out
}

enum InflightSlot {
    Lead(
        tokio::sync::watch::Sender<Option<CatalogMeta>>,
        InflightGuard,
    ),
    Join(tokio::sync::watch::Receiver<Option<CatalogMeta>>, bool),
}

/// Make sure the controller's catalogue is cached and at most [`CHECK_EVERY`]
/// old (`refresh`: ask now; a renamed or moved controller is asked again).
/// Concurrent refreshes for the same controller coalesce onto one upstream
/// fetch and publish atomically through a unique temp file. A controller that
/// cannot be asked leaves the cache as it is; the answer then names what the
/// editor falls back to.
pub async fn ensure(
    c: Result<JenkinsClient, String>,
    controller_id: &str,
    controller_name: &str,
    controller_url: &str,
    root: &Path,
    refresh: bool,
    now: i64,
) -> CatalogMeta {
    let Some(path) = cache_path(root, controller_id) else {
        return meta(baseline(), false, Some("Invalid controller id.".into()));
    };
    let old = read_cached_async(&path).await;
    let old = old.filter(|o| o.origin.url == controller_url);
    if let Some(old) = old.as_deref().filter(|o| {
        !refresh
            && now - o.checked_at < CHECK_EVERY.as_secs() as i64
            && o.origin.name == controller_name
            && o.origin.url == controller_url
    }) {
        return meta(old, false, None);
    }
    let client = match c {
        Ok(client) => client,
        Err(e) => return meta(old.as_deref().unwrap_or(baseline()), false, Some(e)),
    };

    loop {
        let slot = {
            let mut map = INFLIGHT_REFRESHES.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((name, url, rx)) = map.get(&path) {
                InflightSlot::Join(rx.clone(), name == controller_name && url == controller_url)
            } else {
                let (tx, rx) = tokio::sync::watch::channel(None);
                map.insert(
                    path.clone(),
                    (controller_name.into(), controller_url.into(), rx),
                );
                InflightSlot::Lead(tx, InflightGuard { path: path.clone() })
            }
        };
        match slot {
            InflightSlot::Lead(tx, _guard) => {
                let out =
                    ensure_leader(client, controller_name, controller_url, &path, refresh, now)
                        .await;
                let _ = tx.send(Some(out.clone()));
                return out;
            }
            InflightSlot::Join(mut rx, same_origin) => {
                if !same_origin {
                    // Wait for the previous origin's publication and slot drop
                    // before starting a read against the new URL.
                    while rx.changed().await.is_ok() {}
                } else if rx.wait_for(|v| v.is_some()).await.is_ok() {
                    if let Some(out) = rx.borrow().clone() {
                        return out;
                    }
                }
            }
        }
    }
}

/// Remove a deleted controller's cached catalogue.
pub async fn forget(controller_id: &str) {
    if let (Some(root), Some(id)) = (cache_root(), safe_id(controller_id)) {
        if let Some(path) = cache_path(&root, id) {
            cache_remove(&path);
        }
        let _ = tokio::fs::remove_dir_all(root.join(id)).await;
    }
}

/// The catalogue the language server uses: the controller's cached one, else
/// the bundled baseline.
pub fn load(root: Option<&Path>, controller_id: Option<&str>) -> Catalog {
    root.zip(controller_id)
        .and_then(|(r, id)| cache_path(r, id))
        .and_then(|p| read_cached_sync(&p))
        .map(|c| (*c).clone())
        .unwrap_or_else(|| baseline().clone())
}

/// The bundled baseline (generated from the sandbox controller).
pub fn baseline() -> &'static Catalog {
    static BASELINE: LazyLock<Catalog> = LazyLock::new(|| {
        let mut cat: Catalog =
            serde_json::from_str(include_str!("../../assets/baseline-catalog.json"))
                .expect("assets/baseline-catalog.json is a catalogue");
        if !cat.steps.windows(2).all(|w| w[0].name <= w[1].name) {
            cat.steps.sort_by(|a, b| a.name.cmp(&b.name));
        }
        cat
    });
    &BASELINE
}

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new().route("/jenkins/controllers/{id}/catalog", get(catalog_route))
}

#[derive(Deserialize)]
struct CatalogQ {
    refresh: Option<bool>,
}

/// GET /jenkins/controllers/{id}/catalog?refresh= — jenkins:View. Caches the
/// controller's catalogue for the Jenkinsfile language server ([`ensure`]).
async fn catalog_route(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    AxPath(id): AxPath<Id>,
    Query(q): Query<CatalogQ>,
) -> ApiResult<Json<CatalogMeta>> {
    Ok(Json(
        ensure_for(ctx.as_ref(), &id, q.refresh.unwrap_or(false))
            .await?
            .0,
    ))
}

/// [`ensure`] for controller `id`, and the cache root it wrote under.
pub async fn ensure_for(
    ctx: &dyn JenkinsCtx,
    id: &Id,
    refresh: bool,
) -> otto_core::Result<(CatalogMeta, PathBuf)> {
    let ctl = controllers::get(&ctx.pool(), id).await?;
    let root = cache_root().ok_or_else(|| Error::Internal("Otto has no data directory.".into()))?;
    let client = controllers::client_for(ctx, &ctl)
        .await
        .map_err(|e| e.to_string());
    let now = chrono::Utc::now().timestamp();
    let meta = ensure(client, &ctl.id, &ctl.name, &ctl.url, &root, refresh, now).await;
    Ok((meta, root))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod rev_cache_tests {
    use super::*;

    #[tokio::test]
    async fn read_cached_reuses_arc_when_mtime_and_len_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = cache_path(dir.path(), "ctrl-rev-test").unwrap();
        let mut cat = baseline().clone();
        cat.origin.kind = "controller".into();
        cat.origin.name = "prod".into();
        cat.origin.url = "https://jenkins.example".into();
        cat.checked_at = 1_700_000_000;
        write_private(&path, &cat).await.unwrap();

        let first = read_cached_async(&path).await.unwrap();
        let second = read_cached_async(&path).await.unwrap();
        assert!(
            Arc::ptr_eq(&first, &second),
            "unchanged (mtime, len) must hit in-memory cache without re-parsing"
        );
        let sync_hit = read_cached_sync(&path).unwrap();
        assert!(Arc::ptr_eq(&first, &sync_hit));

        // Changing the file length invalidates the cached revision.
        cat.origin.name = "prod-renamed-longer".into();
        write_private(&path, &cat).await.unwrap();
        let updated = read_cached_async(&path).await.unwrap();
        assert!(!Arc::ptr_eq(&first, &updated));
        assert_eq!(updated.origin.name, "prod-renamed-longer");
        cache_remove(&path);
    }
}
