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
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use otto_core::Result;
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

    /// Build again, then [`Self::diff`]. Blocking: runs Maven, Gradle or javac, killed once
    /// `cancel` is set (Stop).
    pub(super) fn rebuild_and_diff(
        &self,
        cancel: Arc<AtomicBool>,
    ) -> Result<(Vec<ChangedClass>, HashMap<PathBuf, u64>)> {
        let r = &self.rebuild;
        crate::java_workspace::prepare_java_execution_cancellable(
            &r.target_path,
            r.explicit_main.as_deref(),
            r.include_tests,
            &r.project_roots,
            &r.env,
            &r.javac_bin,
            &r.out_base,
            cancel,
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
            let bytes = match std::fs::read(path) {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(crate::target::map_io_err("read class file", path, e)),
            };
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
/// `cancel` (the bridge guard's, set by Stop) kills the build.
pub(super) async fn apply_hot_swap<W: AsyncWrite + Unpin>(
    req_seq: i64,
    client: &JdwpClient,
    st: &mut JdwpBridgeState,
    dap_w: &mut DapWriter<W>,
    cancel: Arc<AtomicBool>,
) -> io::Result<()> {
    let result = hot_swap(client, st, dap_w, cancel).await;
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
    cancel: Arc<AtomicBool>,
) -> std::result::Result<String, String> {
    if let Some(snapshot) = st.hot_swap_snapshot.take() {
        st.hot_swap = snapshot.await.ok();
    }
    let Some(hs) = st.hot_swap.take() else {
        return Err("this debug session cannot apply code changes".into());
    };
    let (hs, built) = tokio::task::spawn_blocking(move || {
        let r = hs.rebuild_and_diff(cancel);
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

    /// A project with one `App.java` whose "javac" (a script) copies every `<Name>.bytes`
    /// beside it to `<out>/<Name>.class`, or just sleeps when `slow`.
    #[cfg(unix)]
    fn fake_javac_project(tmp: &Path, slow: bool) -> (JavaRebuild, String) {
        use std::os::unix::fs::PermissionsExt;
        let javac = tmp.join("bin/javac");
        let body = if slow {
            "exec sleep 20\n"
        } else {
            "while [ \"$1\" != -d ]; do shift; done\nfor f in \"$(dirname \"$0\")\"/*.bytes; do cp \"$f\" \"$2/$(basename \"$f\" .bytes).class\"; done\n"
        };
        write(&javac, format!("#!/bin/sh\n{body}").as_bytes());
        std::fs::set_permissions(&javac, std::fs::Permissions::from_mode(0o755)).unwrap();
        write(&tmp.join("src/App.java"), b"class App {}");
        let rebuild = JavaRebuild {
            target_path: tmp.join("src/App.java"),
            explicit_main: Some("App".into()),
            include_tests: false,
            project_roots: Vec::new(),
            env: BTreeMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]),
            javac_bin: javac.to_string_lossy().into_owned(),
            out_base: tmp.join("out"),
        };
        std::fs::create_dir_all(tmp.join("out/__standalone")).unwrap();
        let cp = tmp.join("out/__standalone").to_string_lossy().into_owned();
        (rebuild, cp)
    }

    /// A JVM stand-in: 8-byte ids, `LApp;` loaded as class 42 (nothing else), and each
    /// RedefineClasses answered with the next code of `codes`; records the bytes it got.
    async fn fake_jvm(mut codes: Vec<u16>) -> (u16, Arc<std::sync::Mutex<Vec<Vec<u8>>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let got = Arc::new(std::sync::Mutex::new(Vec::new()));
        let rec = Arc::clone(&got);
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut hs = [0u8; 14];
            sock.read_exact(&mut hs).await.unwrap();
            sock.write_all(b"JDWP-Handshake").await.unwrap();
            loop {
                let mut hdr = [0u8; 11];
                if sock.read_exact(&mut hdr).await.is_err() {
                    return;
                }
                let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                let mut body = vec![0u8; len - 11];
                sock.read_exact(&mut body).await.unwrap();
                let (code, data): (u16, Vec<u8>) = match (hdr[9], hdr[10]) {
                    (1, 7) => (0, [8i32; 5].iter().flat_map(|n| n.to_be_bytes()).collect()),
                    (1, 2) if &body[4..] == b"LApp;" => {
                        let mut d = 1i32.to_be_bytes().to_vec();
                        d.push(1);
                        d.extend(42u64.to_be_bytes());
                        d.extend(7i32.to_be_bytes());
                        (0, d)
                    }
                    (1, 2) => (0, 0i32.to_be_bytes().to_vec()),
                    (1, 18) => {
                        rec.lock().unwrap().push(body[16..].to_vec());
                        (codes.remove(0), Vec::new())
                    }
                    _ => (0, Vec::new()),
                };
                let mut reply = ((11 + data.len()) as u32).to_be_bytes().to_vec();
                reply.extend_from_slice(&hdr[4..8]);
                reply.push(0x80);
                reply.extend(code.to_be_bytes());
                reply.extend(data);
                sock.write_all(&reply).await.unwrap();
            }
        });
        (port, got)
    }

    fn bridge_state(hs: HotSwapState) -> JdwpBridgeState {
        let spec = crate::dap::java_bridge::JavaJdwpBridgeSpec {
            java_bin: String::new(),
            jvm_flags: Vec::new(),
            classpath: String::new(),
            main_class: "App".into(),
            args: Vec::new(),
            cwd: String::new(),
            env: BTreeMap::new(),
            attach_port: None,
            source_roots: Vec::new(),
            source_map: HashMap::new(),
            companion: None,
            hot_swap: None,
        };
        let mut st = JdwpBridgeState::new(crate::types::IdeTargetSpec::local("/"), &spec);
        // As at a Debug start: the snapshot is still being read when the first Apply comes.
        st.hot_swap_snapshot = Some(tokio::spawn(async move { hs }));
        st
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_change_is_offered_again_and_unloaded_classes_wait_for_first_use() {
        let tmp = tempfile::tempdir().unwrap();
        let (rebuild, cp) = fake_javac_project(tmp.path(), false);
        let bytes = |name: &str, b: &[u8]| write(&tmp.path().join(format!("bin/{name}.bytes")), b);
        // An edit: a new source length, so the javac stamp no longer matches.
        let edit_source = |text: &str| write(&tmp.path().join("src/App.java"), text.as_bytes());
        bytes("App", b"v1");
        let r = rebuild.clone();
        tokio::task::spawn_blocking(move || {
            crate::java_workspace::prepare_java_execution(
                &r.target_path,
                r.explicit_main.as_deref(),
                false,
                &[],
                &r.env,
                &r.javac_bin,
                &r.out_base,
            )
        })
        .await
        .unwrap()
        .unwrap();
        let mut st = bridge_state(HotSwapState::take(rebuild, &cp));
        let (port, redefined) = fake_jvm(vec![63, 0]).await;
        let (client, _events) = JdwpClient::connect(port).await.unwrap();
        let mut dap_w = DapWriter::new(tokio::io::sink());
        let cancel = Arc::new(AtomicBool::new(false));

        bytes("App", b"v2");
        edit_source("class App { }");
        let refused = hot_swap(&client, &mut st, &mut dap_w, Arc::clone(&cancel)).await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.contains("it adds a method")),
            "{refused:?}"
        );
        // The JVM kept v1, so the same change is still there to apply.
        let applied = hot_swap(&client, &mut st, &mut dap_w, Arc::clone(&cancel)).await;
        assert!(
            applied
                .as_ref()
                .is_ok_and(|m| m.starts_with("reloaded 1 class(es): App.")),
            "{applied:?}"
        );
        assert_eq!(
            *redefined.lock().unwrap(),
            vec![b"v2".to_vec(), b"v2".to_vec()]
        );
        let again = hot_swap(&client, &mut st, &mut dap_w, Arc::clone(&cancel)).await;
        assert!(
            again
                .as_ref()
                .is_ok_and(|m| m.starts_with("no code changes")),
            "{again:?}"
        );

        bytes("Later", b"new");
        edit_source("class App {  }");
        let later = hot_swap(&client, &mut st, &mut dap_w, cancel).await;
        assert!(
            later
                .as_ref()
                .is_ok_and(|m| m.starts_with("1 changed class(es) are not loaded yet")),
            "{later:?}"
        );
        assert_eq!(redefined.lock().unwrap().len(), 2);
    }

    /// Stop kills the bridge (its guard): a rebuild running for "Apply code changes" ends too.
    #[cfg(unix)]
    #[tokio::test]
    async fn stop_ends_the_rebuild_of_apply_code_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let (rebuild, cp) = fake_javac_project(tmp.path(), true);
        let mut st = bridge_state(HotSwapState::take(rebuild, &cp));
        let (port, _) = fake_jvm(Vec::new()).await;
        let (client, _events) = JdwpClient::connect(port).await.unwrap();
        let mut dap_w = DapWriter::new(tokio::io::sink());
        let guard = crate::dap::BridgeGuard::new();
        let stop = Arc::clone(&guard);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            stop.kill_all();
        });
        let started = std::time::Instant::now();
        let res = hot_swap(&client, &mut st, &mut dap_w, guard.killed_flag()).await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the build outlived Stop"
        );
        assert!(
            res.as_ref().is_err_and(|e| e.contains("cancelled")),
            "{res:?}"
        );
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
