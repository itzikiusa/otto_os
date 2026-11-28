//! HotSwap ("Apply code changes") for [`super::spawn_java_jdwp_bridge`]: rebuild the
//! project the way its Debug start built it, then JDWP `RedefineClasses` every loaded
//! class whose class file changed. Method bodies only: the JVM refuses any other change
//! (a new or removed method or field, a changed signature or hierarchy) and the session
//! keeps the code it runs.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::io;
use std::path::PathBuf;

use otto_core::{Error, Result};
use serde_json::json;
use tokio::io::AsyncWrite;

use super::jdwp::JdwpClient;
use super::JdwpBridgeState;
use crate::dap::wire::DapWriter;

/// The inputs of the Debug start's build (`prepare_java_execution`), to run it again.
#[derive(Clone)]
pub struct JavaRebuild {
    pub target_path: PathBuf,
    pub explicit_main: Option<String>,
    pub include_tests: bool,
    pub project_roots: Vec<PathBuf>,
    pub env: BTreeMap<String, String>,
    pub javac_bin: String,
    pub out_base: PathBuf,
}

/// The class files the running JVM was started from: path → content hash.
pub(super) struct HotSwapState {
    rebuild: JavaRebuild,
    dirs: Vec<PathBuf>,
    hashes: HashMap<PathBuf, u64>,
}

/// A class file that differs from what the JVM loaded: `com/acme/Foo$1` and its bytes.
pub(super) struct ChangedClass {
    pub internal_name: String,
    pub bytes: Vec<u8>,
}

impl HotSwapState {
    /// Snapshot the class files under the classpath's directories (JARs never change).
    pub(super) fn take(rebuild: JavaRebuild, classpath: &str) -> Self {
        let dirs: Vec<PathBuf> = std::env::split_paths(classpath)
            .filter(|p| p.is_dir())
            .collect();
        let hashes = scan(&dirs).into_iter().map(|(p, (h, _))| (p, h)).collect();
        Self {
            rebuild,
            dirs,
            hashes,
        }
    }

    /// Build again, then [`Self::diff`]. Blocking: runs Maven, Gradle or javac.
    pub(super) fn rebuild_and_diff(&self) -> Result<(Vec<ChangedClass>, HashMap<PathBuf, u64>)> {
        let r = &self.rebuild;
        crate::java_workspace::prepare_java_execution(
            &r.target_path,
            r.explicit_main.as_deref(),
            r.include_tests,
            &r.project_roots,
            &r.env,
            &r.javac_bin,
            &r.out_base,
        )?;
        self.diff()
    }

    /// The classes whose files changed since the snapshot, and the hashes to keep once the
    /// JVM took them.
    fn diff(&self) -> Result<(Vec<ChangedClass>, HashMap<PathBuf, u64>)> {
        let now = scan(&self.dirs);
        let mut changed = Vec::new();
        for (path, (hash, dir)) in &now {
            if self.hashes.get(path) == Some(hash) {
                continue;
            }
            let Some(internal_name) = path
                .strip_prefix(dir)
                .ok()
                .and_then(|rel| rel.to_str())
                .and_then(|rel| rel.strip_suffix(".class"))
            else {
                continue;
            };
            let bytes = std::fs::read(path)
                .map_err(|e| Error::Internal(format!("read {}: {e}", path.display())))?;
            changed.push(ChangedClass {
                internal_name: internal_name.to_string(),
                bytes,
            });
        }
        changed.sort_by(|a, b| a.internal_name.cmp(&b.internal_name));
        let hashes = now.into_iter().map(|(p, (h, _))| (p, h)).collect();
        Ok((changed, hashes))
    }
}

/// Every `.class` under `dirs`: path → (content hash, the classpath directory it is in).
/// The first directory wins for a class in two, as on the classpath.
#[allow(clippy::disallowed_methods)] // runs on the blocking pool
fn scan(dirs: &[PathBuf]) -> HashMap<PathBuf, (u64, PathBuf)> {
    let mut out = HashMap::new();
    let mut seen_names = std::collections::HashSet::new();
    for dir in dirs {
        let mut stack = vec![dir.clone()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "class") {
                    let rel = p.strip_prefix(dir).unwrap_or(&p).to_path_buf();
                    if !seen_names.insert(rel) {
                        continue;
                    }
                    if let Ok(bytes) = std::fs::read(&p) {
                        let mut h = DefaultHasher::new();
                        bytes.hash(&mut h);
                        out.insert(p, (h.finish(), dir.clone()));
                    }
                }
            }
        }
    }
    out
}

/// Why the JVM refused `RedefineClasses` (JDWP error codes 60–72, 99).
pub(super) fn redefine_refusal(code: u16) -> String {
    match code {
        63 => "it adds a method".into(),
        64 => "it adds, removes or changes a field".into(),
        66 => "it changes a superclass or an implemented interface".into(),
        67 => "it removes a method".into(),
        70 => "it changes a class modifier".into(),
        71 => "it changes a method modifier".into(),
        72 => "it changes a class attribute (for example a nested or record class)".into(),
        62 => "the new class file fails verification".into(),
        60 | 68 | 69 => "the JVM cannot read the new class file".into(),
        99 => "this JVM cannot redefine classes".into(),
        other => format!("the JVM refused it (JDWP error {other})"),
    }
}

/// The `ottoHotSwap` request: rebuild, redefine, re-set the breakpoints of the redefined
/// classes, and answer with what happened (an error leaves the JVM on its old code).
pub(super) async fn apply_hot_swap<W: AsyncWrite + Unpin>(
    req_seq: i64,
    client: &JdwpClient,
    st: &mut JdwpBridgeState,
    dap_w: &mut DapWriter<W>,
) -> io::Result<()> {
    let result = hot_swap(client, st, dap_w).await;
    let (Ok(msg) | Err(msg)) = &result;
    dap_w
        .send_event(
            "output",
            Some(json!({ "category": "console", "output": format!("HotSwap: {msg}\n") })),
        )
        .await?;
    let resp = result.map(|message| Some(json!({ "message": message })));
    dap_w.send_response(req_seq, "ottoHotSwap", resp).await?;
    Ok(())
}

async fn hot_swap<W: AsyncWrite + Unpin>(
    client: &JdwpClient,
    st: &mut JdwpBridgeState,
    dap_w: &mut DapWriter<W>,
) -> std::result::Result<String, String> {
    let Some(hs) = st.hot_swap.take() else {
        return Err("this debug session cannot apply code changes".into());
    };
    let (hs, built) = tokio::task::spawn_blocking(move || {
        let r = hs.rebuild_and_diff();
        (hs, r)
    })
    .await
    .map_err(|e| format!("the build task failed: {e}"))?;
    let restore = |st: &mut JdwpBridgeState, hs| st.hot_swap = Some(hs);
    let (changed, hashes) = match built {
        Ok(b) => b,
        Err(e) => {
            restore(st, hs);
            return Err(format!("the build failed, nothing was reloaded.\n{e}"));
        }
    };
    let mut loaded = Vec::new();
    let mut names = Vec::new();
    for c in &changed {
        let sig = format!("L{};", c.internal_name);
        for (_, id) in client.classes_by_signature(&sig).await.unwrap_or_default() {
            loaded.push((id, c.bytes.clone()));
            names.push(c.internal_name.replace('/', "."));
        }
    }
    if loaded.is_empty() {
        let n = changed.len();
        restore(st, HotSwapState { hashes, ..hs });
        return Ok(if n == 0 {
            "no code changes to apply: the program runs the current code".into()
        } else {
            format!("{n} changed class(es) are not loaded yet and run the new code when first used")
        });
    }
    match client.redefine_classes(&loaded).await {
        Ok(0) => {}
        Ok(code) => {
            restore(st, hs);
            return Err(format!(
                "cannot apply these changes while the program runs: {}. HotSwap changes method bodies only; restart the debug session to run the new code.",
                redefine_refusal(code)
            ));
        }
        Err(e) => {
            restore(st, hs);
            return Err(format!("the JVM did not answer: {e}"));
        }
    }
    restore(st, HotSwapState { hashes, ..hs });
    let outer: std::collections::HashSet<String> = names
        .iter()
        .map(|n| n.split('$').next().unwrap_or(n).to_string())
        .collect();
    let files: Vec<String> = st
        .bps_by_file
        .iter()
        .filter(|(_, bps)| bps.iter().any(|b| outer.contains(&b.fqcn)))
        .map(|(f, _)| f.clone())
        .collect();
    for f in files {
        super::inspect::rebind_file_breakpoints(client, st, &f, dap_w)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(format!(
        "reloaded {} class(es): {}. Frames already running keep the old code until they return.",
        names.len(),
        names.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn write(p: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    #[test]
    fn diff_names_only_changed_class_files_by_binary_name() {
        let tmp = tempfile::tempdir().unwrap();
        let classes = tmp.path().join("target/classes");
        write(&classes.join("com/acme/Greeter.class"), b"v1");
        write(&classes.join("com/acme/Greeter$1.class"), b"inner");
        write(&classes.join("com/acme/App.class"), b"app");
        let cp = format!(
            "{}:{}",
            classes.display(),
            tmp.path().join("dep.jar").display()
        );
        let rebuild = JavaRebuild {
            target_path: tmp.path().to_path_buf(),
            explicit_main: Some("x.Y".into()),
            include_tests: false,
            project_roots: Vec::new(),
            env: BTreeMap::new(),
            javac_bin: "javac".into(),
            out_base: tmp.path().join("out"),
        };
        let hs = HotSwapState::take(rebuild, &cp);
        assert_eq!(hs.dirs, vec![classes.clone()]);
        write(&classes.join("com/acme/Greeter.class"), b"v2");
        // Rewritten with the same bytes (a full recompile): not a change.
        write(&classes.join("com/acme/App.class"), b"app");
        let (changed, hashes) = match hs.diff() {
            Ok(r) => r,
            Err(e) => panic!("diff failed: {e}"),
        };
        let names: Vec<&str> = changed.iter().map(|c| c.internal_name.as_str()).collect();
        assert_eq!(names, vec!["com/acme/Greeter"]);
        assert_eq!(changed[0].bytes, b"v2");
        assert_eq!(hashes.len(), 3);
    }

    #[test]
    fn refusals_name_the_change_the_jvm_cannot_swap() {
        assert_eq!(redefine_refusal(63), "it adds a method");
        assert_eq!(redefine_refusal(67), "it removes a method");
        assert!(redefine_refusal(64).contains("field"));
        assert!(redefine_refusal(66).contains("superclass"));
        assert!(redefine_refusal(1234).contains("1234"));
    }
}
