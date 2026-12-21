//! Additional CLI homes for the usage scan. A location identifies a transcript
//! format, never an Otto owner. Only exact family/session matches establish that.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use otto_core::provider::infer_model_family;
use otto_transcript::claude_config::{
    expand_home_path, parse_env_assignment, provider_command_tokens, resolve_claude_config_dir,
    resolve_codex_home,
};
use otto_transcript::roots::{Root, RootKind, RootsEnv, TranscriptRoots};
use serde::Deserialize;

#[derive(Deserialize)]
struct Provider {
    cmd: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    model_family: Option<String>,
}

/// Match the launcher's command normalization before asking its family matcher.
/// The model family may also be supplied for a completely opaque CLI alias.
impl Provider {
    fn family(&self, name: &str, home: &Path) -> Option<String> {
        let tokens = provider_command_tokens(&self.cmd, home);
        let program = tokens
            .iter()
            .find(|t| *t != "env" && parse_env_assignment(t).is_none())
            .map(String::as_str)
            .unwrap_or_default();
        infer_model_family(self.model_family.as_deref(), program, name)
    }
}

pub(super) type Families = HashMap<String, String>;

/// The same physical sessions tree may be exposed as a subscription account,
/// an alias and a symlink in each per-workspace shadow. Keep the first path
/// (including its persisted cursor keys and adoption policy) for the watcher
/// as well as the full scan, before descending any of those trees.
fn unique_roots(roots: &mut Vec<Root>) {
    let mut seen = HashSet::new();
    roots.retain(|root| {
        seen.insert(std::fs::canonicalize(&root.dir).unwrap_or_else(|_| root.dir.clone()))
    });
}

fn extra(roots: &mut Vec<Root>, dir: PathBuf, label: &str) {
    if dir.is_absolute() && dir.is_dir() {
        roots.push(Root {
            dir,
            label: label.into(),
            kind: RootKind::Extra,
        });
    }
}

fn process_dir(home: &Path, key: &str) -> Option<PathBuf> {
    // Never follow process overrides outside an injected test home.
    if std::env::var_os("HOME").as_deref().map(Path::new) != Some(home) {
        return None;
    }
    expand_home_path(&std::env::var(key).ok()?, home).filter(|p| p.is_absolute())
}

pub(super) fn discover(
    env: &RootsEnv,
    home: &Path,
    data: &Path,
    providers: serde_json::Value,
) -> (TranscriptRoots, Families) {
    let mut roots = env.discover(home, data);
    let mut families = Families::new();
    let overridden = env.is_overridden(Some(data));
    let specs = serde_json::from_value::<BTreeMap<String, Provider>>(providers).unwrap_or_default();
    for (name, spec) in specs {
        let mut family = spec.family(&name, home);
        let vars = || spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str()));
        let inferred = spec
            .model_family
            .as_deref()
            .is_none_or(|f| f.trim().is_empty());
        if !overridden && (family.as_deref() == Some("claude") || (inferred && family.is_none())) {
            if let Some(dir) = resolve_claude_config_dir(&name, &spec.cmd, &spec.args, vars(), home)
            {
                family = Some("claude".into());
                extra(&mut roots.claude, dir.join("projects"), &name);
            }
        }
        if !overridden && (family.as_deref() == Some("codex") || (inferred && family.is_none())) {
            if let Some(dir) = resolve_codex_home(&spec.cmd, &spec.args, vars(), home) {
                family = Some("codex".into());
                extra(&mut roots.codex, dir.join("sessions"), &name);
            }
        }
        // An explicit unrecognized family must not silently become Claude or
        // Codex just because the provider name contains a matching word.
        families.insert(name, family.unwrap_or_default());
    }
    if !overridden {
        if let Some(dir) = process_dir(home, "CLAUDE_CONFIG_DIR") {
            extra(&mut roots.claude, dir.join("projects"), "claude");
        }
        // sync_codex_shadow_home creates a real sessions dir when the source
        // did not yet have one. Only inspect the documented bundle depth.
        let context =
            process_dir(home, "OTTO_CONTEXT_ROOT").unwrap_or_else(|| home.join(".otto/context"));
        // Keep legacy bundles discoverable after an upgrade. Viewer-scoped
        // bundles add users/<id>/workspaces/<id> or shared/workspaces/<id>.
        // A directory name never establishes a transcript's owner.
        let mut scopes = vec![context.clone()];
        let mut viewers = super::read_subdirs(&context.join("users"));
        viewers.push(context.join("shared"));
        for viewer in viewers {
            scopes.extend(super::read_subdirs(&viewer.join("workspaces")));
        }
        let mut bundles = Vec::new();
        for scope in scopes {
            bundles.extend(super::read_subdirs(&scope.join("codex")));
            for session in super::read_subdirs(&scope.join("sessions")) {
                bundles.extend(super::read_subdirs(&session.join("codex")));
            }
        }
        bundles.sort();
        for bundle in bundles {
            extra(
                &mut roots.codex,
                bundle.join("codex-home/sessions"),
                "codex",
            );
        }
    }
    unique_roots(&mut roots.claude);
    unique_roots(&mut roots.codex);
    (roots, families)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tailer::driver::UsageTailer;
    use crate::{UsageConfig, UsageEngine, EXTERNAL_WORKSPACE};
    use serde_json::json;
    use std::fs;

    fn rollout(home: &Path, id: &str, parent: Option<&str>) -> PathBuf {
        let day = home.join("sessions/2026/11/13");
        fs::create_dir_all(&day).unwrap();
        let file = day.join(format!("rollout-{id}.jsonl"));
        let meta = json!({"type":"session_meta","payload":{"id":id,"cwd":"/repo","source":{"subagent":{"thread_spawn":{"parent_thread_id":parent}}}}});
        let token = json!({"type":"event_msg", "timestamp":"2026-11-13T10:00:05Z", "payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":80,"output_tokens":10}}}});
        fs::write(&file, format!("{meta}\n{token}\n")).unwrap();
        file
    }

    #[test]
    fn viewer_scoped_shadows_preserve_legacy_discovery_and_fixture_isolation() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let data = home.join("data");
        let mut expected = Vec::new();
        for prefix in [
            "sessions/legacy",
            "users/alice/workspaces/w",
            "users/bob/workspaces/w/sessions/s",
            "shared/workspaces/w/sessions/r",
        ] {
            let shadow = home
                .join(".otto/context")
                .join(prefix)
                .join("codex/-repo/codex-home");
            rollout(&shadow, "example", None);
            expected.push(shadow.join("sessions"));
        }
        let (roots, _) = discover(&RootsEnv::default(), home, &data, json!({}));
        let isolated = RootsEnv {
            isolated: true,
            ..Default::default()
        };
        let (fixtures, _) = discover(&isolated, home, &data, json!({}));
        for dir in expected {
            assert!(roots.codex_dirs().any(|root| root == dir));
            assert!(!fixtures.codex_dirs().any(|root| root == dir));
        }
    }

    #[test]
    fn aliases_respect_wrapper_precedence_and_fixture_isolation() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let data = home.join("data");
        let wrapper = home.join("bin/alias-script");
        fs::create_dir_all(wrapper.parent().unwrap()).unwrap();
        fs::write(
            &wrapper,
            "export CODEX_HOME=\"${CODEX_HOME:-$HOME/work}\"\nexec codex \"$@\"",
        )
        .unwrap();
        fs::write(
            home.join(".zshrc"),
            "alias cbeta='CODEX_HOME=~/beta codex'\n",
        )
        .unwrap();
        for name in ["work", "beta", "gamma", "chosen", "wrong"] {
            rollout(&home.join(name), name, None);
        }
        fs::create_dir_all(home.join("My Tools")).unwrap();
        fs::write(home.join("My Tools/claudeoffice"), "exec claude").unwrap();
        fs::create_dir_all(home.join(".claudeoffice/projects")).unwrap();
        let providers = json!({
            "office": {"cmd": "~/My Tools/claudeoffice"},
            "red": {"cmd": "~/bin/alias-script", "model_family":"codex"},
            "blue": {"cmd":"cbeta"},
            "green": {"cmd":"env CODEX_HOME=~/gamma codex"},
            "orange": {"cmd":"CODEX_HOME=~/wrong codex","env":{"CODEX_HOME":"$HOME/chosen"}},
            "codex-other": {"cmd":"codex", "model_family":"grok","env":{"CODEX_HOME":"~/wrong"}}
        });
        let (roots, families) = discover(&RootsEnv::default(), home, &data, providers.clone());
        assert_eq!(families["office"], "claude");
        assert!(roots
            .claude
            .iter()
            .any(|r| r.dir == home.join(".claudeoffice/projects")));
        for name in ["work", "beta", "gamma", "chosen"] {
            assert!(
                roots
                    .codex_dirs()
                    .any(|p| p == home.join(name).join("sessions")),
                "{roots:?}"
            );
        }
        assert!(!roots.codex_dirs().any(|p| p == home.join("wrong/sessions")));
        assert_eq!(families["blue"], "codex");
        assert_eq!(families["codex-other"], "grok");
        let env = RootsEnv {
            isolated: true,
            ..Default::default()
        };
        let (isolated, _) = discover(&env, home, &data, providers);
        assert_eq!(isolated, env.discover(home, &data));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn custom_homes_backfill_once_and_keep_exact_owners() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        let custom = home.join("profiles/work");
        let project = home.join("profiles/private/projects/repo");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            home.join(".zshrc"),
            "alias helper='CLAUDE_CONFIG_DIR=$HOME/profiles/private claude'\n",
        )
        .unwrap();
        for id in ["owned", "external"] {
            let body = json!({"type":"assistant","timestamp":"2026-11-13T10:00:05Z","message":{"id":id,"model":"claude-sonnet-4","stop_reason":"end_turn","usage":{"input_tokens":20,"output_tokens":10}}});
            fs::write(project.join(format!("{id}.jsonl")), format!("{body}\n")).unwrap();
        }
        let custom_file = rollout(&custom, "owned", None);
        let link = home.join(".otto/context/codex/-repo/codex-home");
        fs::create_dir_all(&link).unwrap();
        std::os::unix::fs::symlink(custom.join("sessions"), link.join("sessions")).unwrap();
        let separate = home.join(".otto/context/codex/-repo2/codex-home");
        rollout(&separate, "worker", Some("owned"));
        let scoped = home.join(".otto/context/sessions/one/codex/-repo/codex-home");
        rollout(&scoped, "other", None);
        let account = data.join("provider-accounts/work");
        let legacy = rollout(&account, "legacy", None);

        let pool = otto_state::open(&tmp.path().join("state.db"))
            .await
            .unwrap();
        let settings = otto_state::SettingsRepo::new(pool.clone());
        let mut providers = json!({
            "assistant": {"cmd":"helper"},
            "company": {"cmd":"mycli", "model_family":"codex", "env":{"CODEX_HOME":"~/profiles/work"}},
            "codex-backup":{"cmd":"codex", "env":{"CODEX_HOME":"~/profiles/work"}},
            "codex-account":{"cmd":"codex","env":{"CODEX_HOME":account}}
        });
        settings.put("providers", &providers).await.unwrap();
        let now = "2026-11-13T00:00:00Z";
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,created_at) VALUES('u','u','x','U',0,?)").bind(now).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO workspaces(id,name,root_path,created_at) VALUES('w','w','/repo',?)",
        )
        .bind(now)
        .execute(&pool)
        .await
        .unwrap();
        for (id, provider, sid) in [
            ("c", "assistant", "owned"),
            ("x", "company", "owned"),
            ("wrong", "muse", "external"),
            ("other", "claude-work", "other"),
            ("prefix", "custom:codex-work", "prefixed"),
            ("false-prefix", "codexify", "fake"),
        ] {
            sqlx::query("INSERT INTO sessions(id,workspace_id,kind,provider,title,status,cwd,provider_session_id,created_by,created_at,last_active_at,meta_json) VALUES(?,'w','agent',?,'t','running','/repo',?,'u',?,?,'{}')")
                .bind(id).bind(provider).bind(sid).bind(now).bind(now).execute(&pool).await.unwrap();
        }
        let usage = UsageEngine::start(
            UsageConfig {
                enabled: false,
                ..Default::default()
            },
            tmp.path().join("usage"),
        )
        .await;
        let make_tailer =
            || UsageTailer::new(usage.clone(), pool.clone(), data.clone(), home.clone());
        let mut t = make_tailer();
        t.owner_grace = std::time::Duration::ZERO;
        t.seed_existing_files().await;
        let (claude, codex) = t.list_files().await;
        assert_eq!(claude.len(), 2);
        assert_eq!(codex.len(), 4);
        assert_eq!(t.roots.codex.len(), 5, "one watch per physical tree");
        assert!(
            !t.refresh_roots().await,
            "unchanged aliases require no rescan"
        );
        assert_eq!(t.cursors.get(&custom_file), Some(0));
        assert_eq!(
            t.cursors.get(&legacy),
            Some(legacy.metadata().unwrap().len())
        );
        t.tail_listed(&claude, &codex).await;
        assert_eq!(t.pending_events.len(), 5);
        let owned: Vec<_> = t
            .pending_events
            .iter()
            .filter(|e| e.workspace_id == "w")
            .collect();
        assert_eq!(owned.len(), 3);
        assert_eq!(
            owned
                .iter()
                .filter(|e| e.provider == "company" && e.session_id == "x")
                .count(),
            2
        );
        assert_eq!(
            owned
                .iter()
                .filter(|e| e.provider == "assistant" && e.session_id == "c")
                .count(),
            1
        );
        assert_eq!(
            t.pending_events
                .iter()
                .filter(|e| e.workspace_id == EXTERNAL_WORKSPACE)
                .count(),
            2
        );
        assert_eq!(
            t.lookup_codex("prefixed").await.unwrap().otto_session_id,
            "prefix"
        );
        assert!(t.lookup_codex("fake").await.is_none());
        t.persist().await.unwrap();

        // New session while Otto was down, same account, tracked paths do not replay.
        rollout(&account, "prefixed", None);
        let mut restarted = make_tailer();
        restarted
            .restore_checkpoint(usage.ingestion_checkpoint().await.unwrap().unwrap())
            .unwrap();
        restarted.seed_existing_files().await;
        let (claude, codex) = restarted.list_files().await;
        restarted.tail_listed(&claude, &codex).await;
        assert_eq!(restarted.pending_events.len(), 1);
        assert_eq!(restarted.pending_events[0].session_id, "prefix");
        assert!(restarted.lookup_codex("owned").await.is_some());
        providers["company"]["model_family"] = json!("muse");
        settings.put("providers", &providers).await.unwrap();
        assert!(
            !restarted.refresh_roots().await,
            "shared home stays watched"
        );
        assert!(restarted.lookup_codex("owned").await.is_none());
        rollout(&data.join("provider-accounts/new"), "new", None);
        assert!(
            restarted.refresh_roots().await,
            "new account requires a scan"
        );
        pool.close().await;
    }
}
