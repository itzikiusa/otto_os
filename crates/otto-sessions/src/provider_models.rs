//! Live model-catalog discovery for `/api/v1/meta` (`MetaResp.provider_models`).
//!
//! Reads each CLI's local model cache / `models` command behind a 60 s
//! single-flight cache so `/meta` stays fast, and falls back to curated model
//! catalogs when a CLI's local cache is absent or unreachable.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use otto_core::api::ProviderModelOption;
use serde_json::Value;
use tokio::process::Command;
use tokio::time::timeout;

#[path = "provider_models_catalog.rs"]
mod provider_models_catalog;
pub use provider_models_catalog::*;

const MODELS_TTL: Duration = Duration::from_secs(60);
/// Short retry TTL when a CLI family (`opencode`, `pi`, `grok`, or `agy` live
/// discovery) returned an incomplete/fallback catalog on cold boot or pre-auth.
const MODELS_PROVISIONAL_TTL: Duration = Duration::from_secs(3);
/// Past [`MODELS_TTL`] a catalog is still served — and refreshed behind the
/// response — for this long. `/meta` is on the app's boot path, and `agy
/// models` is a process spawn; model lists change on CLI upgrades, not
/// between two launches.
const MODELS_MAX_STALE: Duration = Duration::from_secs(24 * 3600);
/// Default cold-cache inline wait budget before serving local disk/fallback
/// catalogs and letting slow CLI subprocesses (`opencode models`) finish behind.
const MODELS_COLD_BUDGET: Duration = Duration::from_millis(60);

/// What discovery needs: each enabled provider's catalog family
/// (`ProviderRegistry::model_families`) and the resolved programs of the CLIs
/// whose catalog comes from a `models` subcommand. Also the cache key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelProbe {
    /// `(provider, family)` — a custom provider wrapping `claude` lists
    /// Claude's models under its own name.
    pub families: Vec<(String, String)>,
    pub agy_program: Option<String>,
    pub grok_program: Option<String>,
    pub opencode_program: Option<String>,
    pub pi_program: Option<String>,
    pub muse_program: Option<String>,
    /// Extra `CLAUDE_CONFIG_DIR` roots configured/inferred for enabled
    /// Claude-family custom providers (e.g. `~/.claude-work`).
    pub claude_config_dirs: Vec<PathBuf>,
    /// The HOME the CLIs run under: agy and grok are asked only when they
    /// signed in there ([`otto_core::agent_runtime::cli_signed_in_here`]).
    pub home: PathBuf,
}

impl ModelProbe {
    /// Build a deterministic cache key from `model_families` and configured
    /// `tool_specs` without running synchronous PATH/filesystem `stat`s on
    /// `/meta` cache hits. Executable checks happen off-thread on refresh.
    pub fn from_tool_specs(
        families: Vec<(String, String)>,
        specs: &std::collections::BTreeMap<String, String>,
    ) -> Self {
        let program_of = |family: &str| {
            families
                .iter()
                .filter(|(_, f)| f == family)
                .find_map(|(p, _)| specs.get(p).cloned())
        };
        Self {
            agy_program: program_of("agy"),
            grok_program: program_of("grok"),
            opencode_program: program_of("opencode"),
            pi_program: program_of("pi"),
            muse_program: program_of("muse"),
            families,
            claude_config_dirs: Vec::new(),
            home: PathBuf::new(),
        }
    }

    pub fn with_claude_config_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.claude_config_dirs = dirs;
        self
    }

    /// The probe `/meta` lists `reg`'s enabled providers with. Every reader
    /// of the catalog builds it here, so they share ONE cache entry (any other
    /// probe would replace `/meta`'s).
    pub fn for_registry(reg: &crate::ProviderRegistry) -> Self {
        let names = reg.names();
        let specs =
            crate::tool_probe::tool_specs(names.iter().map(|n| (n.as_str(), reg.program_for(n))));
        let home = otto_transcript::roots::home_dir();
        let probe = Self::from_tool_specs(reg.model_families(), &specs)
            .with_claude_config_dirs(reg.active_claude_config_dirs(&home));
        Self { home, ..probe }
    }
}

type ModelsCache = Option<(
    u64,
    Instant,
    bool,
    ModelProbe,
    HashMap<String, Vec<ProviderModelOption>>,
)>;

static CACHE: tokio::sync::Mutex<ModelsCache> = tokio::sync::Mutex::const_new(None);
static CACHE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static REFRESHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Synchronously invalidate `/meta`'s in-memory model catalog cache (for one
/// `provider` or all providers when `None`) so `POST /providers/models/refresh`
/// forces immediate re-discovery on the next `/meta` call.
pub fn invalidate_provider_models_cache(provider: Option<&str>) {
    use std::sync::atomic::Ordering;
    let _ = provider;
    CACHE_GEN.fetch_add(1, Ordering::AcqRel);
    if let Ok(mut guard) = CACHE.try_lock() {
        *guard = None;
    }
}

/// Post-login cache invalidation hook: clears both the model catalog cache and
/// the tool availability cache so newly authenticated CLIs (`agy`, `opencode`,
/// `pi`, `grok`, `claude`, `codex`) immediately re-discover live models.
pub fn invalidate_caches_after_login(provider: Option<&str>) {
    invalidate_provider_models_cache(provider);
    crate::tool_probe::invalidate_tools_cache();
}

/// Whether background CLI model discovery is currently running.
pub fn is_provider_models_refreshing() -> bool {
    REFRESHING.load(std::sync::atomic::Ordering::Acquire)
}

/// Discover selectable models per provider at most once per [`MODELS_TTL`];
/// a stale catalog for the same inputs is served while ONE background
/// refresh replaces it.
pub async fn probe_provider_models_cached(
    probe: &ModelProbe,
) -> HashMap<String, Vec<ProviderModelOption>> {
    probe_provider_models_cached_with_status(probe).await.0
}

/// Like [`probe_provider_models_cached`], also returning whether the returned
/// catalog is provisional (`true` while cold CLI probes for `opencode`, `pi`,
/// `grok`, or live `agy` models are still in flight or fell back pre-auth).
pub async fn probe_provider_models_cached_with_status(
    probe: &ModelProbe,
) -> (HashMap<String, Vec<ProviderModelOption>>, bool) {
    probe_provider_models_within(probe, MODELS_COLD_BUDGET).await
}

/// Use the shared probe and cache, limiting how long this reader waits
/// for cold discovery before accepting a provisional snapshot.
pub async fn probe_provider_models_within(
    probe: &ModelProbe,
    budget: Duration,
) -> (HashMap<String, Vec<ProviderModelOption>>, bool) {
    use std::sync::atomic::Ordering;
    let cur_gen = {
        let mut slot = CACHE.lock().await;
        let cur_gen = CACHE_GEN.load(Ordering::Acquire);
        if slot.as_ref().is_some_and(|(g, _, _, _, _)| *g != cur_gen) {
            *slot = None;
        }
        if let Some((_, at, provisional, cached, models)) = slot.as_ref() {
            if cached == probe {
                let age = at.elapsed();
                let ttl = if *provisional {
                    MODELS_PROVISIONAL_TTL
                } else {
                    MODELS_TTL
                };
                if age < ttl {
                    let busy = *provisional || REFRESHING.load(Ordering::Acquire);
                    return (models.clone(), busy);
                }
                if age < MODELS_MAX_STALE {
                    if !REFRESHING.swap(true, Ordering::AcqRel) {
                        let probe = probe.clone();
                        let start_gen = cur_gen;
                        tokio::spawn(async move {
                            struct Done;
                            impl Drop for Done {
                                fn drop(&mut self) {
                                    REFRESHING.store(false, Ordering::Release);
                                }
                            }
                            let _done = Done;
                            let (fresh, incomplete) = discover_models_with_status(&probe).await;
                            let mut guard = CACHE.lock().await;
                            if CACHE_GEN.load(Ordering::Acquire) == start_gen {
                                *guard =
                                    Some((start_gen, Instant::now(), incomplete, probe, fresh));
                            }
                        });
                    }
                    return (models.clone(), *provisional);
                }
            }
        }
        if REFRESHING.swap(true, Ordering::AcqRel) {
            if let Some((_, _, _, cached, models)) = slot.as_ref() {
                if cached == probe {
                    return (models.clone(), true);
                }
            }
            drop(slot);
            return (fast_models(probe).await, true);
        }
        cur_gen
    };
    let probe_bg = probe.clone();
    let start_gen = cur_gen;
    let (tx, rx) =
        tokio::sync::oneshot::channel::<(HashMap<String, Vec<ProviderModelOption>>, bool)>();
    tokio::spawn(async move {
        struct Done;
        impl Drop for Done {
            fn drop(&mut self) {
                REFRESHING.store(false, Ordering::Release);
            }
        }
        let _done = Done;
        let (fresh, incomplete) = discover_models_with_status(&probe_bg).await;
        let _ = tx.send((fresh.clone(), incomplete));
        let mut guard = CACHE.lock().await;
        if CACHE_GEN.load(Ordering::Acquire) == start_gen {
            *guard = Some((start_gen, Instant::now(), incomplete, probe_bg, fresh));
        }
    });
    match timeout(budget, rx).await {
        Ok(Ok((out, incomplete))) => {
            let mut slot = CACHE.lock().await;
            if CACHE_GEN.load(Ordering::Acquire) == start_gen {
                *slot = Some((
                    start_gen,
                    Instant::now(),
                    incomplete,
                    probe.clone(),
                    out.clone(),
                ));
            }
            (out, incomplete)
        }
        _ => {
            let provisional = fast_models(probe).await;
            let stale_at = Instant::now()
                .checked_sub(MODELS_TTL + Duration::from_secs(1))
                .unwrap_or_else(Instant::now);
            let mut slot = CACHE.lock().await;
            if CACHE_GEN.load(Ordering::Acquire) == start_gen
                && slot
                    .as_ref()
                    .is_none_or(|(g, _, _, cached, _)| *g != start_gen || cached != probe)
            {
                *slot = Some((
                    start_gen,
                    stale_at,
                    true,
                    probe.clone(),
                    provisional.clone(),
                ));
            }
            (provisional, true)
        }
    }
}

async fn fast_models(probe: &ModelProbe) -> HashMap<String, Vec<ProviderModelOption>> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let codex_home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"));
    let mut by_family: HashMap<&str, Vec<ProviderModelOption>> = HashMap::new();
    for (_, family) in &probe.families {
        if by_family.contains_key(family.as_str()) {
            continue;
        }
        let models = match family.as_str() {
            "claude" => discover_claude_models(&home, &probe.claude_config_dirs).await,
            "codex" => discover_codex_models(&codex_home).await,
            "agy" => fallback_agy_models(),
            "gemini" => fallback_gemini_models(),
            _ => continue,
        };
        by_family.insert(family.as_str(), models);
    }
    probe
        .families
        .iter()
        .filter_map(|(provider, family)| {
            let models = by_family.get(family.as_str())?;
            (!models.is_empty()).then(|| (provider.clone(), models.clone()))
        })
        .collect()
}

#[cfg(test)]
async fn discover_models(probe: &ModelProbe) -> HashMap<String, Vec<ProviderModelOption>> {
    discover_models_with_status(probe).await.0
}

async fn discover_models_with_status(
    probe: &ModelProbe,
) -> (HashMap<String, Vec<ProviderModelOption>>, bool) {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let codex_home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"));

    // One discovery per FAMILY, spawned concurrently and shared by every provider of it.
    let mut seen_families = Vec::<String>::new();
    for (_, family) in &probe.families {
        if !seen_families.iter().any(|f| f == family) {
            seen_families.push(family.clone());
        }
    }
    let mut tasks = Vec::with_capacity(seen_families.len());
    for family in seen_families {
        let home = home.clone();
        let codex_home = codex_home.clone();
        let agy_program = probe.agy_program.clone();
        let grok_program = probe.grok_program.clone();
        let opencode_program = probe.opencode_program.clone();
        let pi_program = probe.pi_program.clone();
        let muse_program = probe.muse_program.clone();
        let claude_dirs = probe.claude_config_dirs.clone();
        let signed_in = otto_core::agent_runtime::cli_signed_in_here(&family, &probe.home);
        tasks.push(tokio::spawn(async move {
            let (models, incomplete) = match family.as_str() {
                "claude" => (discover_claude_models(&home, &claude_dirs).await, false),
                "codex" => (discover_codex_models(&codex_home).await, false),
                "agy" => {
                    let prog = resolve_cli_program(agy_program.filter(|_| signed_in)).await;
                    discover_agy_models_with_status(prog.as_deref()).await
                }
                "gemini" => (fallback_gemini_models(), false),
                "grok" => {
                    let prog = resolve_cli_program(grok_program.filter(|_| signed_in)).await;
                    let m = discover_grok_models(prog.as_deref()).await;
                    let inc = prog.is_some() && m.is_empty();
                    (m, inc)
                }
                "opencode" => {
                    let prog = resolve_cli_program(opencode_program).await;
                    let out = run_models(prog.as_deref(), &["models"], 20).await;
                    let m = parse_opencode_models_output(&out);
                    let inc = prog.is_some() && m.is_empty();
                    (m, inc)
                }
                "pi" => {
                    let prog = resolve_cli_program(pi_program).await;
                    let out =
                        run_models(prog.as_deref(), &["--offline", "--list-models"], 15).await;
                    let m = parse_pi_models_output(&out);
                    let inc = prog.is_some() && m.is_empty();
                    (m, inc)
                }
                "muse" => {
                    let prog = resolve_cli_program(muse_program).await;
                    let out = match prog.as_deref() {
                        Some(p) => run_muse_model_list(p, Duration::from_secs(15))
                            .await
                            .unwrap_or_default(),
                        None => String::new(),
                    };
                    let m = parse_muse_models_output(&out);
                    let inc = prog.is_some() && m.is_empty();
                    (m, inc)
                }
                _ => (Vec::new(), false),
            };
            (family, models, incomplete)
        }));
    }
    let mut by_family: HashMap<String, Vec<ProviderModelOption>> = HashMap::new();
    let mut any_incomplete = false;
    for task in tasks {
        if let Ok((family, models, incomplete)) = task.await {
            any_incomplete |= incomplete;
            by_family.insert(family, models);
        }
    }
    let map = probe
        .families
        .iter()
        .filter_map(|(provider, family)| {
            let models = by_family.get(family.as_str())?;
            (!models.is_empty()).then(|| (provider.clone(), models.clone()))
        })
        .collect();
    (map, any_incomplete)
}

fn default_efforts() -> Vec<String> {
    vec![
        "low".into(),
        "medium".into(),
        "high".into(),
        "xhigh".into(),
        "max".into(),
    ]
}

async fn resolve_cli_program(program: Option<String>) -> Option<String> {
    let prog = crate::tool_probe::extract_custom_cmd_executable(&program?)?;
    tokio::task::spawn_blocking(move || {
        (crate::tool_probe::executable_in_path_or_fs(&prog)
            || (!prog.contains('/') && crate::tool_probe::rc_defines_alias_or_fn(&prog)))
        .then_some(prog)
    })
    .await
    .ok()
    .flatten()
}

pub(super) fn cli_models_command(prog: &str, args: &[&str]) -> Command {
    let tokens = otto_transcript::claude_config::split_command_tokens(prog);
    let mut env_pairs = Vec::new();
    let mut bin: Option<String> = None;
    let mut extra_args: Vec<String> = Vec::new();
    for tok in tokens {
        if bin.is_none() {
            if tok == "env" {
                continue;
            }
            if let Some((k, v)) = otto_transcript::claude_config::parse_env_assignment(&tok) {
                env_pairs.push((k.to_string(), crate::tool_probe::expand_tilde(v)));
                continue;
            }
            bin = Some(crate::tool_probe::expand_tilde(&tok));
        } else {
            extra_args.push(tok);
        }
    }
    let bin = bin.unwrap_or_else(|| crate::tool_probe::expand_tilde(prog));
    extra_args.extend(args.iter().map(|s| (*s).to_string()));
    let mut cmd = if crate::tool_probe::executable_in_path_or_fs(&bin) {
        let mut c = Command::new(&bin);
        c.args(&extra_args);
        c
    } else {
        let (shell, wrapped) = crate::providers::shell_wrapped(&bin, extra_args);
        let mut c = Command::new(shell);
        c.args(wrapped);
        c
    };
    cmd.envs(env_pairs).kill_on_drop(true);
    cmd
}

async fn discover_claude_models(home: &Path, extra_dirs: &[PathBuf]) -> Vec<ProviderModelOption> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(env_dir) = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        roots.push(env_dir);
    }
    for d in extra_dirs {
        if !d.as_os_str().is_empty() && !roots.contains(d) {
            roots.push(d.clone());
        }
    }
    if !home.as_os_str().is_empty() {
        let def = home.join(".claude");
        if !roots.contains(&def) {
            roots.push(def);
        }
    }
    let mut candidates: Vec<(u64, String)> = Vec::new();
    for root in roots {
        let dir = root.join("cache/model-catalog");
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(e)) = entries.next_entry().await {
            let p = e.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with("-cc.json") && !name.ends_with("-ccd.json") {
                continue;
            };
            let Ok(raw) = tokio::fs::read_to_string(&p).await else {
                continue;
            };
            let fetched = serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|v| v.get("fetchedAt").and_then(Value::as_u64))
                .unwrap_or(0);
            // Prefer `-cc.json` (CLI surface) slightly over `-ccd.json` when timestamps tie.
            let bonus = u64::from(name.ends_with("-cc.json"));
            candidates.push((fetched.saturating_mul(2).saturating_add(bonus), raw));
        }
    }
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, raw) in candidates {
        let parsed = parse_claude_catalog_json(&raw);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    fallback_claude_models()
}

pub fn parse_claude_catalog_json(raw: &str) -> Vec<ProviderModelOption> {
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(models) = root
        .pointer("/catalog/config/models")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut main = Vec::new();
    let mut overflow = Vec::new();
    for item in models {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        let label = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let default_effort = item
            .pointer("/runtime/default_effort")
            .and_then(Value::as_str)
            .map(str::to_string);
        let supported_efforts: Vec<String> = item
            .pointer("/runtime/effort_levels")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let opt = ProviderModelOption {
            id: id.to_string(),
            label,
            description,
            default_effort,
            supported_efforts,
        };
        if item.get("section").and_then(Value::as_str) == Some("main") {
            main.push(opt);
        } else {
            overflow.push(opt);
        }
    }
    main.extend(overflow);
    main
}

fn fallback_claude_models() -> Vec<ProviderModelOption> {
    let efforts = default_efforts();
    vec![
        ProviderModelOption {
            id: "opus".into(),
            label: "Claude Opus".into(),
            description: "Most capable model for complex reasoning and everyday coding".into(),
            default_effort: Some("high".into()),
            supported_efforts: efforts.clone(),
        },
        ProviderModelOption {
            id: "sonnet".into(),
            label: "Claude Sonnet".into(),
            description: "Balanced speed and intelligence for daily engineering".into(),
            default_effort: Some("medium".into()),
            supported_efforts: efforts.clone(),
        },
        ProviderModelOption {
            id: "haiku".into(),
            label: "Claude Haiku".into(),
            description: "Fastest responses for lightweight edits and questions".into(),
            default_effort: Some("low".into()),
            supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
        },
    ]
}

/// A named login has its own model list. An empty or missing cache means
/// unknown, never the default login's list. Parse the large cache off-runtime.
pub(crate) async fn account_codex_models(
    home: PathBuf,
) -> (Vec<ProviderModelOption>, Option<std::time::SystemTime>) {
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        const MAX: u64 = 8 * 1024 * 1024;
        let path = home.join("models_cache.json");
        if !std::fs::symlink_metadata(&home).is_ok_and(|m| m.is_dir())
            || !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX)
        {
            return (Vec::new(), None);
        }
        let mut raw = String::new();
        let Ok(file) = std::fs::File::open(path) else {
            return (Vec::new(), None);
        };
        let modified = file.metadata().ok().and_then(|meta| meta.modified().ok());
        if file.take(MAX + 1).read_to_string(&mut raw).is_err() || raw.len() as u64 > MAX {
            return (Vec::new(), None);
        }
        (parse_codex_models_cache_json(&raw), modified)
    })
    .await
    .unwrap_or_default()
}

async fn discover_codex_models(codex_home: &Path) -> Vec<ProviderModelOption> {
    let cache = codex_home.join("models_cache.json");
    if let Ok(raw) = tokio::fs::read_to_string(&cache).await {
        let parsed = parse_codex_models_cache_json(&raw);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    fallback_codex_models()
}

pub fn parse_codex_models_cache_json(raw: &str) -> Vec<ProviderModelOption> {
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(models) = root.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in models {
        let vis = item
            .get("visibility")
            .and_then(Value::as_str)
            .unwrap_or("list");
        if vis != "list" {
            continue;
        }
        let Some(slug) = item.get("slug").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if slug.is_empty() {
            continue;
        }
        let label = item
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(slug)
            .to_string();
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let default_effort = item
            .get("default_reasoning_level")
            .and_then(Value::as_str)
            .map(str::to_string);
        let supported_efforts: Vec<String> = item
            .get("supported_reasoning_levels")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.get("effort").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.push(ProviderModelOption {
            id: slug.to_string(),
            label,
            description,
            default_effort,
            supported_efforts,
        });
    }
    out
}

fn fallback_codex_models() -> Vec<ProviderModelOption> {
    let efforts = vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()];
    vec![
        ProviderModelOption {
            id: "gpt-5.4".into(),
            label: "GPT-5.4".into(),
            description: "Flagship reasoning model for coding and agentic workflows".into(),
            default_effort: Some("medium".into()),
            supported_efforts: efforts.clone(),
        },
        ProviderModelOption {
            id: "gpt-5.3-codex".into(),
            label: "GPT-5.3 Codex".into(),
            description: "Specialized Codex model tuned for software engineering".into(),
            default_effort: Some("medium".into()),
            supported_efforts: efforts,
        },
    ]
}

async fn discover_agy_models_with_status(
    program: Option<&str>,
) -> (Vec<ProviderModelOption>, bool) {
    if let Some(prog) = program {
        if let Ok(Ok(out)) = timeout(
            Duration::from_secs(20),
            cli_models_command(prog, &["models"])
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        {
            if out.status.success() {
                let parsed = parse_agy_models_output(&String::from_utf8_lossy(&out.stdout));
                if !parsed.is_empty() {
                    return (parsed, false);
                }
            }
        }
        return (fallback_agy_models(), true);
    }
    (fallback_agy_models(), false)
}

fn strip_ansi_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn is_agy_model_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '_'))
}

fn effort_rank(effort: &str) -> usize {
    match effort {
        "low" => 0,
        "medium" => 1,
        "high" => 2,
        "xhigh" => 3,
        "max" => 4,
        "ultra" => 5,
        _ => 6,
    }
}

/// Split an `agy models` tier-suffixed entry (`gemini-4-carbon-medium` /
/// `"Gemini 4 Carbon (Medium)"`) into `(base_id, clean_label, effort)`.
/// Non-tier parentheticals like `"Orchestrator (Carbon)"` or
/// `"Claude Sonnet 4.6 (Thinking)"` return `None` and stay untouched.
fn split_agy_tier<'a>(id: &'a str, label: &'a str) -> Option<(&'a str, String, &'static str)> {
    const ID_SUFFIXES: [(&str, &str); 7] = [
        ("-minimal", "low"),
        ("-low", "low"),
        ("-medium", "medium"),
        ("-high", "high"),
        ("-xhigh", "xhigh"),
        ("-max", "max"),
        ("-ultra", "ultra"),
    ];
    let (base_id, effort) = ID_SUFFIXES.iter().find_map(|(suf, eff)| {
        let base = id.strip_suffix(suf)?;
        (!base.is_empty()).then_some((base, *eff))
    })?;
    if label == id {
        return Some((base_id, base_id.to_string(), effort));
    }
    let trimmed = label.strip_suffix(')')?;
    let (base_label, paren) = trimmed.rsplit_once('(')?;
    let is_tier_label = matches!(
        paren.trim().to_ascii_lowercase().as_str(),
        "minimal"
            | "low"
            | "medium"
            | "high"
            | "xhigh"
            | "x-high"
            | "extra high"
            | "extra"
            | "max"
            | "ultra"
    );
    if !is_tier_label {
        return None;
    }
    let clean = base_label.trim();
    (!clean.is_empty()).then(|| (base_id, clean.to_string(), effort))
}

pub fn parse_agy_models_output(raw: &str) -> Vec<ProviderModelOption> {
    enum Entry {
        Plain {
            id: String,
            label: String,
        },
        Family {
            base_id: String,
            first_full_id: String,
            label: String,
            first_effort: &'static str,
            efforts: Vec<&'static str>,
        },
    }

    let mut entries: Vec<Entry> = Vec::new();
    let mut seen_ids = std::collections::HashSet::<String>::new();
    for seg in raw.split(['\n', '\r']) {
        let cleaned = strip_ansi_line(seg);
        let line = cleaned.trim();
        if line.is_empty() {
            continue;
        }
        let (id, label) = match line.split_once('\t').or_else(|| line.split_once("  ")) {
            Some((i, l)) => (i.trim(), l.trim()),
            None => (line, line),
        };
        if !is_agy_model_id(id) || label.is_empty() || !seen_ids.insert(id.to_string()) {
            continue;
        }
        if let Some((base_id, clean_label, effort)) = split_agy_tier(id, label) {
            if let Some(Entry::Family { efforts, .. }) = entries
                .iter_mut()
                .find(|e| matches!(e, Entry::Family { base_id: b, .. } if b == base_id))
            {
                if !efforts.contains(&effort) {
                    efforts.push(effort);
                }
            } else {
                entries.push(Entry::Family {
                    base_id: base_id.to_string(),
                    first_full_id: id.to_string(),
                    label: clean_label,
                    first_effort: effort,
                    efforts: vec![effort],
                });
            }
        } else {
            entries.push(Entry::Plain {
                id: id.to_string(),
                label: label.to_string(),
            });
        }
    }

    entries
        .into_iter()
        .map(|entry| match entry {
            Entry::Plain { id, label } => ProviderModelOption {
                id,
                label,
                description: String::new(),
                default_effort: None,
                supported_efforts: Vec::new(),
            },
            Entry::Family {
                base_id,
                first_full_id,
                label,
                first_effort,
                mut efforts,
            } => {
                efforts.sort_by_key(|e| effort_rank(e));
                // Multi-tier families (`gemini-4-carbon`, `gemini-4-argon`,
                // `gemini-4-hydrogen`, `claude-opus-5-5`, …) register their
                // base slug in `agy` (`--model` and `session/set_model`); a
                // single-tier model (`gpt-oss-120b-medium`) only registers its
                // full ID while still displaying its clean family label.
                let id = if efforts.len() >= 2 {
                    base_id
                } else {
                    first_full_id
                };
                let default_effort = if first_effort != "low" {
                    first_effort
                } else if efforts.contains(&"medium") {
                    "medium"
                } else {
                    first_effort
                };
                ProviderModelOption {
                    id,
                    label,
                    description: String::new(),
                    default_effort: Some(default_effort.to_string()),
                    supported_efforts: efforts.into_iter().map(str::to_string).collect(),
                }
            }
        })
        .collect()
}

fn fallback_agy_models() -> Vec<ProviderModelOption> {
    let std_efforts = vec!["low".into(), "medium".into(), "high".into()];
    vec![
        ProviderModelOption {
            id: "gemini-4-carbon".into(),
            label: "Gemini 4 Carbon".into(),
            description: "Balanced flagship Gemini model".into(),
            default_effort: Some("medium".into()),
            supported_efforts: std_efforts.clone(),
        },
        ProviderModelOption {
            id: "gemini-4-argon".into(),
            label: "Gemini 4 Argon".into(),
            description: "High-capability Gemini reasoning model".into(),
            default_effort: Some("medium".into()),
            supported_efforts: std_efforts.clone(),
        },
        ProviderModelOption {
            id: "gemini-4-hydrogen".into(),
            label: "Gemini 4 Hydrogen".into(),
            description: "Deep-reasoning Gemini model".into(),
            default_effort: Some("high".into()),
            supported_efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
        },
        ProviderModelOption {
            id: "gemini-pro-orchestrator".into(),
            label: "Orchestrator (Carbon)".into(),
            description: "Multi-agent orchestrator on Gemini Carbon".into(),
            default_effort: None,
            supported_efforts: Vec::new(),
        },
        ProviderModelOption {
            id: "gemini-pro-orchestrator-argon".into(),
            label: "Orchestrator (Argon)".into(),
            description: "Multi-agent orchestrator on Gemini Argon".into(),
            default_effort: None,
            supported_efforts: Vec::new(),
        },
        ProviderModelOption {
            id: "gemini-3.8-flash".into(),
            label: "Gemini 3.8 Flash".into(),
            description: "Fast low-latency Gemini model".into(),
            default_effort: Some("medium".into()),
            supported_efforts: std_efforts.clone(),
        },
        ProviderModelOption {
            id: "claude-opus-5-5".into(),
            label: "Claude Opus 5.5".into(),
            description: "Anthropic Opus via Antigravity".into(),
            default_effort: Some("medium".into()),
            supported_efforts: std_efforts.clone(),
        },
        ProviderModelOption {
            id: "claude-sonnet-5-5".into(),
            label: "Claude Sonnet 5.5".into(),
            description: "Anthropic Sonnet via Antigravity".into(),
            default_effort: Some("medium".into()),
            supported_efforts: std_efforts,
        },
        ProviderModelOption {
            id: "gpt-oss-120b-medium".into(),
            label: "GPT-OSS 120B".into(),
            description: "Open-weights 120B model via Antigravity".into(),
            default_effort: Some("medium".into()),
            supported_efforts: vec!["medium".into()],
        },
    ]
}

fn fallback_gemini_models() -> Vec<ProviderModelOption> {
    let efforts = vec!["low".into(), "medium".into(), "high".into()];
    vec![
        ProviderModelOption {
            id: "gemini-2.5-pro".into(),
            label: "Gemini 2.5 Pro".into(),
            description: "Flagship Gemini reasoning and coding model".into(),
            default_effort: Some("medium".into()),
            supported_efforts: efforts.clone(),
        },
        ProviderModelOption {
            id: "gemini-2.5-flash".into(),
            label: "Gemini 2.5 Flash".into(),
            description: "Fast multimodal Gemini model".into(),
            default_effort: Some("medium".into()),
            supported_efforts: efforts,
        },
    ]
}

/// `<program> <args…>`'s stdout + stderr (`secs` cap), `""` when absent / failed.
async fn run_models(program: Option<&str>, args: &[&str], secs: u64) -> String {
    let Some(prog) = program else {
        return String::new();
    };
    let Ok(Ok(out)) = timeout(
        Duration::from_secs(secs),
        cli_models_command(prog, args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    else {
        return String::new();
    };
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    text
}

/// Muse has no `models` command: its MSP session host (`muse serve`, read
/// only, nothing logged) answers `model/list` — signed in or not (verified
/// against 1.4.20). The three requests go in on stdin; the host answers them
/// before it exits at end of input.
const MUSE_MODEL_LIST_ARGS: [&str; 4] = [
    "serve",
    "--disable-shell",
    "--disable-write",
    "--no-session-log",
];
const MUSE_MODEL_LIST_INPUT: &str = concat!(
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"otto","version":"1"},"capabilities":{"requestedCapabilities":[]}}}"#,
    "\n",
    r#"{"jsonrpc":"2.0","method":"initialized"}"#,
    "\n",
    r#"{"jsonrpc":"2.0","id":2,"method":"model/list","params":{}}"#,
    "\n",
);

/// The host's stdout for [`MUSE_MODEL_LIST_INPUT`].
pub(super) async fn run_muse_model_list(prog: &str, budget: Duration) -> Result<String, String> {
    use tokio::io::AsyncWriteExt;
    let mut child = cli_models_command(prog, &MUSE_MODEL_LIST_ARGS)
        .envs([otto_core::agent_runtime::MUSE_NO_AUTO_UPDATE])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("muse serve: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(MUSE_MODEL_LIST_INPUT.as_bytes())
            .await
            .map_err(|e| format!("muse serve: {e}"))?;
    }
    match timeout(budget, child.wait_with_output()).await {
        Err(_) => Err("muse serve: timed out".into()),
        Ok(Err(e)) => Err(format!("muse serve: {e}")),
        Ok(Ok(o)) => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
    }
}

/// The `model/list` answer in `muse serve`'s output: `modelId`,
/// `displayLabel` (`muse-spark-1.3` reads "Muse Spark 1.3", as T3 Code
/// shows it), `variants` (the effort tiers, or `"unknown"` when the host
/// has no catalog detail) and `defaultReasoningEffort`.
pub fn parse_muse_models_output(raw: &str) -> Vec<ProviderModelOption> {
    let Some(models) = raw
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .find(|v| v.get("id").and_then(Value::as_u64) == Some(2))
        .and_then(|v| v.pointer("/result/models").cloned())
    else {
        return Vec::new();
    };
    let mut out: Vec<ProviderModelOption> = Vec::new();
    let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for m in models.as_array().into_iter().flatten() {
        let Some(id) = m
            .get("modelId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen_ids.insert(id.to_string()) {
            continue;
        }
        let label = m
            .get("displayLabel")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|l| !l.is_empty() && *l != id)
            .map(str::to_string)
            .unwrap_or_else(|| muse_model_label(id));
        let supported_efforts: Vec<String> = m
            .get("variants")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.push(ProviderModelOption {
            id: id.to_string(),
            label,
            description: m
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            default_effort: m
                .get("defaultReasoningEffort")
                .and_then(Value::as_str)
                .filter(|e| supported_efforts.iter().any(|s| s == e))
                .map(str::to_string),
            supported_efforts,
        });
    }
    out
}

/// `muse-spark-1.3` → `Muse Spark 1.3`.
fn muse_model_label(id: &str) -> String {
    if !id.starts_with("muse-") {
        return id.to_string();
    }
    id.split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `opencode models`: one `provider/model` per line.
pub fn parse_opencode_models_output(raw: &str) -> Vec<ProviderModelOption> {
    raw.lines()
        .map(str::trim)
        .filter(|l| {
            l.contains('/')
                && !l.contains(' ')
                && l.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        })
        .map(|id| ProviderModelOption {
            id: id.to_string(),
            label: id.to_string(),
            description: String::new(),
            default_effort: None,
            supported_efforts: Vec::new(),
        })
        .collect()
}

/// `pi --list-models`: a `provider model context max-out thinking images`
/// table; ids are `provider/model`, thinking models take efforts.
pub fn parse_pi_models_output(raw: &str) -> Vec<ProviderModelOption> {
    let mut out = Vec::new();
    let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut in_table = false;
    for line in raw.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.first() == Some(&"provider") && cols.get(1) == Some(&"model") {
            in_table = true;
            continue;
        }
        if !in_table || cols.len() < 5 {
            continue;
        }
        let id = format!("{}/{}", cols[0], cols[1]);
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        let thinking = cols[4] == "yes";
        out.push(ProviderModelOption {
            label: cols[1].to_string(),
            description: format!("{} · {} context", cols[0], cols[2]),
            default_effort: thinking.then(|| "medium".to_string()),
            supported_efforts: if thinking {
                vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()]
            } else {
                Vec::new()
            },
            id,
        });
    }
    out
}

/// `grok models` — answers even signed out (it lists the public catalog).
async fn discover_grok_models(program: Option<&str>) -> Vec<ProviderModelOption> {
    let Some(prog) = program else {
        return Vec::new();
    };
    let Ok(Ok(out)) = timeout(
        Duration::from_secs(15),
        cli_models_command(prog, &["models"])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    else {
        return Vec::new();
    };
    // The list may land on either stream depending on the auth banner.
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    parse_grok_models_output(&text)
}

/// Parse `grok models`: the bullet lines under `Available models:`
/// (`  * grok-4.6 (default)`, `  - grok-4.5`). Deduped, in order.
pub fn parse_grok_models_output(raw: &str) -> Vec<ProviderModelOption> {
    let mut out: Vec<ProviderModelOption> = Vec::new();
    let mut in_list = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.eq_ignore_ascii_case("available models:") {
            in_list = true;
            continue;
        }
        if !in_list {
            continue;
        }
        let Some(rest) = t.strip_prefix("* ").or_else(|| t.strip_prefix("- ")) else {
            if t.is_empty() {
                continue;
            }
            in_list = false;
            continue;
        };
        let id = rest.split_whitespace().next().unwrap_or("");
        if id.is_empty() || out.iter().any(|m| m.id == id) {
            continue;
        }
        out.push(ProviderModelOption {
            id: id.to_string(),
            label: id.to_string(),
            description: if rest.contains("(default)") {
                "Default model".into()
            } else {
                String::new()
            },
            default_effort: None,
            supported_efforts: Vec::new(),
        });
    }
    out
}

#[path = "provider_models_pick.rs"]
mod pick;
pub use pick::{check_against, check_pick, PickCheck};

#[cfg(test)]
#[path = "provider_models_tests.rs"]
mod tests;
