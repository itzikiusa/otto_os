//! Which developer tool runs a script of the API client ([`ToolSource`], wired
//! at daemon boot): one a person added in the IDE, else the one of the login
//! shell, else one the IDE installed.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use otto_core::auth::BoxFuture;
use otto_core::hooks::ToolSource;
use otto_state::DbPool;

use crate::toolchains::discovery::{find_executable_in, is_executable_file};
use crate::IdeEngine;

struct ScriptTools {
    ide: Arc<IdeEngine>,
    pool: DbPool,
}

pub fn source(ide: Arc<IdeEngine>, pool: DbPool) -> Arc<dyn ToolSource> {
    Arc::new(ScriptTools { ide, pool })
}

impl ToolSource for ScriptTools {
    fn find_tool<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Option<PathBuf>> {
        Box::pin(async move {
            let toolchains = &self.ide.toolchains;
            let added = toolchains.cached_local_sdks(&self.pool).await;
            if let Some(tool) = added
                .iter()
                .find_map(|sdk| in_sdk(Path::new(&sdk.path), name))
            {
                return Some(tool);
            }
            let path = toolchains.loaded_shell_path().await;
            let path = path.map(Into::into).or_else(|| std::env::var_os("PATH"));
            let shell: Vec<PathBuf> = std::env::split_paths(&path.unwrap_or_default()).collect();
            find_executable_in(&shell, &[name])
                .or_else(|| find_executable_in(&toolchains.extra_local_bin_dirs(), &[name]))
        })
    }
}

/// The program `name` of an added SDK: its folder, or the program itself.
fn in_sdk(sdk: &Path, name: &str) -> Option<PathBuf> {
    let itself = sdk.file_name().is_some_and(|file| file == name);
    [sdk.join("bin").join(name), sdk.join(name)]
        .into_iter()
        .chain(itself.then(|| sdk.to_path_buf()))
        .find(|at| is_executable_file(at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_tool_is_found_in_the_folder_or_as_the_file_that_was_added() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let go = bin.join("go");
        std::fs::write(&go, "").unwrap();
        assert_eq!(in_sdk(dir.path(), "go"), None, "not a program yet");
        std::fs::set_permissions(&go, std::fs::Permissions::from_mode(0o755)).unwrap();
        for added in [dir.path(), &bin, &go] {
            assert_eq!(in_sdk(added, "go"), Some(go.clone()));
        }
        assert_eq!(in_sdk(dir.path(), "rustc"), None);
    }
}
