//! The `PreSpawnHook` implementation: materializes a workspace's active
//! context for a provider into its out-of-tree bundle just before a session
//! spawns, and returns the launch injection the CLI needs to load it.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use otto_core::domain::Workspace;
use otto_core::hooks::{PreSpawnHook, SessionSpawnContext, SpawnInjection};
use otto_state::MemoriesRepo;

use crate::config;
use crate::library::Library;
use crate::materialize::{self, MaterializeOptions};
use crate::memory_brief::{self, MemoryBriefFilter};

/// Cap on cached bundle provisions kept in RAM across spawns/resumes.
const PROVISION_CACHE_CAP: usize = 128;

/// TTL for cached provisions when workspace memory briefs are enabled (so new
/// memories are picked up promptly while consecutive resumes stay instant).
const MEMORY_CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Hash, PartialEq, Eq, Clone)]
struct ProvisionCacheKey {
    workspace_id: String,
    ctx_root: PathBuf,
    cwd: String,
    provider: String,
    provider_home: Option<PathBuf>,
    settings_hash: u64,
    extra_context_hash: u64,
    context_revision: u64,
    library_stamp: u64,
}

struct CachedProvision {
    bundle_dir: PathBuf,
    injection: SpawnInjection,
    cached_at: Instant,
    includes_memory: bool,
}

fn hash_str(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn hash_json(v: &serde_json::Value) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // `serde_json::Value` uses BTreeMap by default (deterministic key order).
    v.to_string().hash(&mut h);
    h.finish()
}

/// Materializes Otto's library into a provider's out-of-tree context bundle at
/// spawn time. Bundles live under `ctx_root` (`~/.otto/context` by default) —
/// the user's working tree is never touched.
pub struct Provisioner {
    library: Library,
    ctx_root: PathBuf,
    memories: Option<MemoriesRepo>,
    cache: Mutex<HashMap<ProvisionCacheKey, CachedProvision>>,
}

impl Provisioner {
    /// Construct with the default bundle root (`~/.otto/context`).
    pub fn new(library: Library) -> Self {
        Self {
            library,
            ctx_root: materialize::default_context_root(),
            memories: None,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Construct with an explicit bundle root (used by tests).
    pub fn with_root(library: Library, ctx_root: PathBuf) -> Self {
        Self {
            library,
            ctx_root,
            memories: None,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Attach a workspace memory repository so spawn-time `CONTEXT.md` assembly
    /// includes relevant workspace memories when `cfg.include_memory` is enabled.
    pub fn with_memories(mut self, repo: MemoriesRepo) -> Self {
        self.memories = Some(repo);
        self
    }

    fn cache_key(
        &self,
        ws: &Workspace,
        ctx_root: &Path,
        cwd: &str,
        provider: &str,
        provider_home: Option<&Path>,
        extra_context_md: &str,
    ) -> ProvisionCacheKey {
        ProvisionCacheKey {
            workspace_id: ws.id.clone(),
            ctx_root: ctx_root.to_path_buf(),
            cwd: cwd.to_owned(),
            provider: provider.to_owned(),
            provider_home: provider_home.map(Path::to_path_buf),
            settings_hash: hash_json(
                ws.settings
                    .get("context")
                    .unwrap_or(&serde_json::Value::Null),
            ),
            extra_context_hash: hash_str(extra_context_md),
            context_revision: crate::context_revision(),
            library_stamp: self.library.dir_mtime_stamp(),
        }
    }

    fn lookup_cached(&self, key: &ProvisionCacheKey) -> Option<SpawnInjection> {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let entry = cache.get(key)?;
        if entry.includes_memory && entry.cached_at.elapsed() >= MEMORY_CACHE_TTL {
            return None;
        }
        if !entry.bundle_dir.is_dir() {
            return None;
        }
        Some(entry.injection.clone())
    }

    fn store_cached(
        &self,
        key: ProvisionCacheKey,
        bundle_dir: PathBuf,
        injection: SpawnInjection,
        includes_memory: bool,
    ) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= PROVISION_CACHE_CAP && !cache.contains_key(&key) {
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, v)| v.cached_at)
                .map(|(k, _)| k.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(
            key,
            CachedProvision {
                bundle_dir,
                injection,
                cached_at: Instant::now(),
                includes_memory,
            },
        );
    }

    fn load_memory_brief_sync(&self, ws: &Workspace, cwd: &str, include_memory: bool) -> String {
        if !include_memory {
            return String::new();
        }
        let Some(repo) = self.memories.clone() else {
            return String::new();
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return String::new();
        };
        if handle.runtime_flavor() != tokio::runtime::RuntimeFlavor::MultiThread {
            return String::new();
        }
        let filter = MemoryBriefFilter {
            query: memory_brief::intent_query_for_cwd(cwd, &ws.name),
            ..Default::default()
        };
        tokio::task::block_in_place(|| {
            handle.block_on(memory_brief::load_workspace_memory_brief(
                &repo, &ws.id, &filter,
            ))
        })
    }
}

impl PreSpawnHook for Provisioner {
    fn before_spawn_session(
        &self,
        ws: &Workspace,
        cwd: &str,
        provider: &str,
        context: &SessionSpawnContext,
    ) -> SpawnInjection {
        let Some(namespace) = otto_core::paths::safe_component(&context.namespace) else {
            return SpawnInjection::default();
        };
        let session_root = self.ctx_root.join("sessions").join(namespace);
        let key = self.cache_key(
            ws,
            &session_root,
            cwd,
            provider,
            context.provider_home.as_deref(),
            &context.extra_context_md,
        );
        if let Some(hit) = self.lookup_cached(&key) {
            return hit;
        }
        let mut cfg = config::from_settings(&ws.settings);
        if !context.extra_context_md.is_empty() {
            cfg.extra_context_md.push_str("\n\n");
            cfg.extra_context_md.push_str(&context.extra_context_md);
        }
        let includes_memory = cfg.include_memory && self.memories.is_some();
        let memory_brief = self.load_memory_brief_sync(ws, cwd, cfg.include_memory);
        let opts = MaterializeOptions {
            provider_home: context.provider_home.as_deref(),
            memory_brief_md: (!memory_brief.is_empty()).then_some(memory_brief.as_str()),
        };
        let (res, injection) = materialize::provision_with_options(
            &self.library,
            &cfg,
            cwd,
            provider,
            &session_root,
            &opts,
        );
        if !res.skipped {
            let bundle = materialize::bundle_dir(&session_root, provider, cwd);
            self.store_cached(key, bundle, injection.clone(), includes_memory);
        }
        injection
    }

    fn resume_session(
        &self,
        cwd: &str,
        provider: &str,
        context: &SessionSpawnContext,
    ) -> SpawnInjection {
        let Some(namespace) = otto_core::paths::safe_component(&context.namespace) else {
            return SpawnInjection::default();
        };
        materialize::resume_injection_with_home(
            &self.ctx_root.join("sessions").join(namespace),
            cwd,
            provider,
            context.provider_home.as_deref(),
        )
    }

    /// Best-effort: builds the workspace context config, materializes it for
    /// `provider` into its bundle, and returns the launch injection.
    /// `materialize::provision` logs its own errors and never panics, so a
    /// provisioning failure never blocks the spawn (it just yields empty
    /// injection).
    fn before_spawn(&self, ws: &Workspace, cwd: &str, provider: &str) -> SpawnInjection {
        let key = self.cache_key(ws, &self.ctx_root, cwd, provider, None, "");
        if let Some(hit) = self.lookup_cached(&key) {
            return hit;
        }
        let cfg = config::from_settings(&ws.settings);
        let includes_memory = cfg.include_memory && self.memories.is_some();
        let memory_brief = self.load_memory_brief_sync(ws, cwd, cfg.include_memory);
        let opts = MaterializeOptions {
            provider_home: None,
            memory_brief_md: (!memory_brief.is_empty()).then_some(memory_brief.as_str()),
        };
        let (res, injection) = materialize::provision_with_options(
            &self.library,
            &cfg,
            cwd,
            provider,
            &self.ctx_root,
            &opts,
        );
        if !res.skipped {
            let bundle = materialize::bundle_dir(&self.ctx_root, provider, cwd);
            self.store_cached(key, bundle, injection.clone(), includes_memory);
        }
        injection
    }

    /// Recompute the injection from the persisted bundle (no re-materialize).
    fn resume_injection(&self, cwd: &str, provider: &str) -> SpawnInjection {
        materialize::resume_injection(&self.ctx_root, cwd, provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_workspace(root: &Path, settings: serde_json::Value) -> Workspace {
        Workspace {
            id: "ws-prov-cache".into(),
            name: "demo".into(),
            root_path: root.to_string_lossy().into_owned(),
            created_at: chrono::Utc::now(),
            archived: false,
            settings,
        }
    }

    #[test]
    fn provisioner_caches_bundle_and_invalidates_on_library_or_settings_change() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        lib.create_skill("alpha", "general", "alpha skill", Some("# Alpha v1\n"))
            .unwrap();
        let cwd = tmp.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let prov = Provisioner::with_root(lib.clone(), tmp.path().join("ctx"));
        let ws = test_workspace(
            &cwd,
            serde_json::json!({ "context": { "skills": ["alpha"], "include_memory": false } }),
        );
        let first = prov.before_spawn(&ws, &cwd.to_string_lossy(), "claude");
        assert!(!first.args.is_empty());
        assert_eq!(prov.cache.lock().unwrap().len(), 1);
        // Second call hits cache with identical injection.
        let second = prov.before_spawn(&ws, &cwd.to_string_lossy(), "claude");
        assert_eq!((&first.args, &first.env), (&second.args, &second.env));

        // Editing the skill bumps context_revision and invalidates the cache.
        lib.write_skill_file("alpha", "SKILL.md", "# Alpha v2\n")
            .unwrap();
        let third = prov.before_spawn(&ws, &cwd.to_string_lossy(), "claude");
        assert_eq!((&first.args, &first.env), (&third.args, &third.env));
        let bundle =
            materialize::bundle_dir(&tmp.path().join("ctx"), "claude", &cwd.to_string_lossy());
        let skill_md =
            std::fs::read_to_string(bundle.join(".claude/skills/alpha/SKILL.md")).unwrap();
        assert_eq!(skill_md, "# Alpha v2\n");
    }
}
