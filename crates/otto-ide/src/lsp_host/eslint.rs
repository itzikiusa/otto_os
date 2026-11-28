//! ESLint through `vscode-eslint-language-server`, the server `vscode-langservers-extracted`
//! ships beside the CSS / HTML / JSON ones. It is a companion of the file's own language
//! server (tsserver keeps completion and types; ESLint adds lint problems and fixes), so the
//! pool counts it against its own small cap ([`super::pool::MAX_ESLINT_SERVERS`]).
//!
//! An ESLint config is JavaScript the server runs, so `/ws/lsp?lang=eslint` starts only for
//! a trusted project (`ws_bridge.rs`). It loads the project's own `node_modules/eslint`:
//! with none installed there is no server, and Otto never fetches one.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// The pool language id of the ESLint server.
pub const ESLINT_LANG: &str = "eslint";

/// Why no ESLint server serves a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EslintRootError {
    /// No `package.json` between the file and the project root lists `eslint`.
    NotConfigured,
    /// The package lists `eslint` but `node_modules/eslint` is not installed.
    NotInstalled,
}

impl EslintRootError {
    pub fn message(self) -> &'static str {
        match self {
            Self::NotConfigured => "no package.json in this project lists eslint",
            Self::NotInstalled => {
                "this package lists eslint but node_modules/eslint is not installed; run npm install"
            }
        }
    }
}

fn lists_eslint(package_json: &Path) -> bool {
    #[allow(clippy::disallowed_methods)]
    let Ok(text) = std::fs::read_to_string(package_json) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    ["dependencies", "devDependencies"]
        .iter()
        .any(|k| v.get(k).and_then(|d| d.get("eslint")).is_some())
}

/// The package one ESLint server lints `file` under: the nearest directory at or above the
/// file, never above `project_root`, whose `package.json` lists `eslint`, provided
/// `node_modules/eslint` is installed there or in an ancestor inside the project (a
/// workspace hoists it to the root). Paths keep the caller's spelling.
pub fn eslint_package_root(file: &Path, project_root: &Path) -> Result<PathBuf, EslintRootError> {
    let root = project_root.components().collect::<PathBuf>();
    let mut cur = file.parent();
    let pkg = loop {
        let Some(dir) = cur.filter(|d| d.starts_with(&root)) else {
            return Err(EslintRootError::NotConfigured);
        };
        if lists_eslint(&dir.join("package.json")) {
            break dir.to_path_buf();
        }
        cur = dir.parent();
    };
    let installed = pkg
        .ancestors()
        .take_while(|d| d.starts_with(&root))
        .any(|d| d.join("node_modules/eslint/package.json").is_file());
    if installed {
        Ok(pkg)
    } else {
        Err(EslintRootError::NotInstalled)
    }
}

/// The `workspace/configuration` answer (`section: ""`): the settings the server reads, as
/// the VS Code extension's defaults. Problems are linted as you type; flat configs are found
/// per file under the package (`workingDirectory` mode `location`).
pub fn eslint_settings(root_uri: &str, root_name: &str) -> Value {
    json!({
        "validate": "on",
        "packageManager": "npm",
        "useESLintClass": false,
        "experimental": { "useFlatConfig": false },
        "codeAction": {
            "disableRuleComment": { "enable": true, "location": "separateLine", "commentStyle": "line" },
            "showDocumentation": { "enable": false }
        },
        "codeActionOnSave": { "mode": "all" },
        "format": false,
        "quiet": false,
        "onIgnoredFiles": "off",
        "options": {},
        "rulesCustomizations": [],
        "run": "onType",
        "problems": { "shortenToSingleLine": false },
        "nodePath": null,
        "workspaceFolder": { "uri": root_uri, "name": root_name }
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn each_package_that_lists_eslint_is_its_own_root_with_the_hoisted_install() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("mono");
        write(
            &repo.join("package.json"),
            r#"{"private":true,"workspaces":["packages/*"]}"#,
        );
        write(
            &repo.join("node_modules/eslint/package.json"),
            r#"{"name":"eslint"}"#,
        );
        for p in ["a", "b"] {
            write(
                &repo.join(format!("packages/{p}/package.json")),
                r#"{"devDependencies":{"eslint":"^9.0.0"}}"#,
            );
        }
        write(
            &repo.join("packages/c/package.json"),
            r#"{"dependencies":{"left-pad":"1"}}"#,
        );
        let file = |p: &str| repo.join(format!("packages/{p}/src/index.js"));
        assert_eq!(
            eslint_package_root(&file("a"), &repo),
            Ok(repo.join("packages/a"))
        );
        assert_eq!(
            eslint_package_root(&file("b"), &repo),
            Ok(repo.join("packages/b"))
        );
        // A package without eslint, in a root that does not list it either: no server.
        assert_eq!(
            eslint_package_root(&file("c"), &repo),
            Err(EslintRootError::NotConfigured)
        );
        // The root's own listing serves a package that leaves it out.
        write(
            &repo.join("package.json"),
            r#"{"devDependencies":{"eslint":"9"}}"#,
        );
        assert_eq!(eslint_package_root(&file("c"), &repo), Ok(repo.clone()));
    }

    #[test]
    fn eslint_must_be_installed_inside_the_project_and_never_above_it() {
        let tmp = tempfile::tempdir().unwrap();
        // An eslint installed above the opened project is not the project's own.
        write(&tmp.path().join("node_modules/eslint/package.json"), "{}");
        let repo = tmp.path().join("app");
        write(
            &repo.join("package.json"),
            r#"{"devDependencies":{"eslint":"9"}}"#,
        );
        let file = repo.join("index.js");
        assert_eq!(
            eslint_package_root(&file, &repo),
            Err(EslintRootError::NotInstalled)
        );
        write(&repo.join("node_modules/eslint/package.json"), "{}");
        assert_eq!(eslint_package_root(&file, &repo), Ok(repo.clone()));
        // A package.json above the opened project is never used.
        let sub = repo.join("sub");
        write(&sub.join("x.js"), "");
        assert_eq!(
            eslint_package_root(&sub.join("x.js"), &sub),
            Err(EslintRootError::NotConfigured)
        );
    }

    #[test]
    fn the_settings_name_the_package_as_the_workspace_folder() {
        let s = eslint_settings("file:///r/packages/a", "a");
        assert_eq!(s["validate"], "on");
        assert_eq!(s["workspaceFolder"]["uri"], "file:///r/packages/a");
        assert_eq!(s["experimental"]["useFlatConfig"], false);
        assert!(s["nodePath"].is_null());
    }
}
