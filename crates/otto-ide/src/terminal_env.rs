//! The project environment an IDE terminal starts with (the session manager's
//! [`TerminalEnvSource`], wired at daemon boot).

use std::sync::Arc;

use otto_core::auth::BoxFuture;
use otto_core::hooks::TerminalEnvSource;

use crate::types::IdeTargetSpec;
use crate::IdeCtx;

/// The same merged env a Run gets, for a root the session owner may open.
pub struct IdeTerminalEnv(pub Arc<dyn IdeCtx>);

/// The source the daemon hands its session manager.
pub fn source<S: IdeCtx>(ctx: S) -> Arc<dyn TerminalEnvSource> {
    Arc::new(IdeTerminalEnv(Arc::new(ctx)))
}

impl TerminalEnvSource for IdeTerminalEnv {
    fn ide_terminal_env<'a>(
        &'a self,
        user_id: &'a str,
        root: &'a str,
    ) -> BoxFuture<'a, Vec<(String, String)>> {
        Box::pin(async move {
            let ctx = &self.0;
            let Ok(user) = otto_state::UsersRepo::new(ctx.pool())
                .get(&user_id.to_string())
                .await
            else {
                return Vec::new();
            };
            let target = IdeTargetSpec::local(root.to_string());
            if ctx
                .authorize_local_target(&user, &target, false)
                .await
                .is_err()
            {
                return Vec::new();
            }
            // Non-blocking login-shell env (`await_shell = false`): return the
            // cached `ide-shell-env-cache.json` (or process baseline) in <1 ms
            // and refresh stale rc files asynchronously in the background so
            // agent/terminal spawns never stall 769-3,600 ms on `$SHELL -lic env`.
            ctx.ide()
                .environments
                .build_effective_env_with_loaded_opts(
                    &ctx.pool(),
                    ctx.secrets(),
                    &target,
                    None,
                    false,
                    user.is_root,
                )
                .await
                .map(|(_, env)| env.into_iter().collect())
                .unwrap_or_default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IdeEngine;
    use otto_core::auth::RoleChecker;
    use otto_core::domain::{User, WorkspaceRole};
    use otto_core::secrets::SecretStore;
    use otto_core::{Id, Result};
    use otto_state::{DbPool, UsersRepo};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    struct NoopSecrets;
    impl SecretStore for NoopSecrets {
        fn put(&self, _k: &str, _v: &str) -> Result<()> {
            Ok(())
        }
        fn get(&self, _k: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn delete(&self, _k: &str) -> Result<()> {
            Ok(())
        }
    }

    struct AllowRoles;
    impl RoleChecker for AllowRoles {
        fn check<'a>(
            &'a self,
            _user: &'a User,
            _ws: &'a Id,
            _min: WorkspaceRole,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct TestIdeCtx {
        pool: DbPool,
        ide: Arc<IdeEngine>,
        secrets: Arc<dyn SecretStore>,
        roles: Arc<dyn RoleChecker>,
        data_dir: PathBuf,
    }

    impl IdeCtx for TestIdeCtx {
        fn ide(&self) -> &Arc<IdeEngine> {
            &self.ide
        }
        fn pool(&self) -> DbPool {
            self.pool.clone()
        }
        fn secrets(&self) -> &Arc<dyn SecretStore> {
            &self.secrets
        }
        fn data_dir(&self) -> &Path {
            &self.data_dir
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn resolve_ssh_connection<'a>(
            &'a self,
            _user: &'a User,
            _connection_id: &'a Id,
        ) -> BoxFuture<'a, Result<crate::IdeSshSpec>> {
            Box::pin(async { Err(otto_core::Error::NotFound("no ssh".into())) })
        }
    }

    #[tokio::test]
    async fn ide_terminal_env_never_blocks_on_cold_login_shell_probe() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let pool = otto_state::db::open(&dir.path().join("ide.db"))
            .await
            .unwrap();
        let user = UsersRepo::new(pool.clone())
            .create("root", "hash", "Root", true)
            .await
            .unwrap();
        // Fresh data_dir has no `ide-shell-env-cache.json`, so ShellEnvResolver
        // starts cold; `await_shell = true` would block 500-3,600 ms on
        // `$SHELL -lic env`. `IdeTerminalEnv` must return in <100 ms.
        let ide = Arc::new(IdeEngine::new(data_dir.clone()));
        let src = source(TestIdeCtx {
            pool,
            ide,
            secrets: Arc::new(NoopSecrets),
            roles: Arc::new(AllowRoles),
            data_dir,
        });
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let t0 = Instant::now();
        let env = src.ide_terminal_env(&user.id, root.to_str().unwrap()).await;
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_millis(100),
            "ide_terminal_env blocked for {elapsed:?} instead of returning cached/base env immediately"
        );
        assert!(
            env.iter().any(|(k, _)| k == "PATH"),
            "resolved terminal env must still include baseline PATH"
        );
    }
}
