//! LSP server registry for code languages (Go, Python, TS, JS, Java, Rust,
//! Shell, CSS, HTML) + runtime IDE plugin servers, with `<data_dir>/toolchains/**/bin`,
//! `~/.otto/toolchains/**/bin`, and standard developer `bin` resolution.
//!
//! Lightweight data and document formats (`markdown`, `csv`, `sql`, `json`,
//! `yaml`, `toml`, `xml`) use Otto's built-in fast static intelligence and
//! never spawn external LSP subprocesses.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

pub(crate) use super::servers_root::climb_to_build_root;
pub use super::servers_root::{
    is_lightweight_non_lsp_lang, is_multi_repo_umbrella_dir, resolve_lsp_module_root,
    resolve_lsp_module_root_with_markers,
};
use crate::plugins::IdePluginRegistry;
use crate::toolchains::discovery::is_executable_file;
use crate::types::PluginLspServerSpec;

/// One entry in the built-in registry: a language and how to launch its server.
pub struct ServerDef {
    pub lang: &'static str,
    pub cmd: &'static str,
    pub args: &'static [&'static str],
    pub fallback_cmd: Option<&'static str>,
    pub fallback_args: &'static [&'static str],
    pub extensions: &'static [&'static str],
    pub install_command: Option<&'static str>,
}

/// The Jenkinsfile language server's registry `lang`.
pub const JENKINSFILE_LANG: &str = "jenkinsfile";

/// The daemon's own binary when this process is `ottod` (the desktop sidecar keeps the name);
/// `None` in any other host (a test binary must never be spawned as a server).
fn own_ottod() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let name = exe.file_name()?.to_str()?;
    (name == "ottod" || name.starts_with("ottod-")).then(|| exe.to_string_lossy().into_owned())
}

/// Normalize language aliases (`sh`/`bash`/`zsh` -> `shell`, `tsx` -> `typescript`, etc.).
pub fn normalize_lsp_lang(lang: &str) -> &str {
    match lang.trim() {
        "sh" | "bash" | "zsh" | "shellscript" => "shell",
        "jsonc" | "jsonl" | "ndjson" => "json",
        "md" | "mdx" => "markdown",
        "yml" => "yaml",
        "tsx" | "typescriptreact" => "typescript",
        "jsx" | "javascriptreact" => "javascript",
        "svelte" => "svelte",
        "vue" => "vue",
        "angular" | "ng-template" => "angular",
        "proto" => "protobuf",
        "gql" => "graphql",
        "containerfile" => "dockerfile",
        "kt" | "kts" => "kotlin",
        "zon" => "zig",
        "c" | "h" | "cc" | "cxx" | "c++" | "hpp" | "hxx" | "hh" | "h++" | "inl" | "ipp" | "tpp"
        | "ixx" | "cppm" | "c_cpp" | "cu" | "cuh" => "cpp",
        "cs" | "csx" | "c#" | "razor" | "cshtml" => "csharp",
        "fs" | "fsx" | "fsi" | "f#" => "fsharp",
        other => other,
    }
}

/// Built-in external LSP registry for full programming languages.
pub static REGISTRY: &[ServerDef] = &[
    ServerDef {
        lang: "go",
        cmd: "gopls",
        args: &[],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[".go"],
        install_command: Some("go install golang.org/x/tools/gopls@latest"),
    },
    ServerDef {
        lang: "python",
        cmd: "pyright-langserver",
        args: &["--stdio"],
        fallback_cmd: Some("pylsp"),
        fallback_args: &[],
        extensions: &[".py", ".pyi"],
        install_command: Some("npm install -g pyright"),
    },
    ServerDef {
        lang: "typescript",
        cmd: "typescript-language-server",
        args: &["--stdio"],
        fallback_cmd: Some("vtsls"),
        fallback_args: &["--stdio"],
        extensions: &[".ts", ".tsx", ".mts", ".cts"],
        install_command: Some("npm install -g typescript-language-server typescript"),
    },
    ServerDef {
        lang: "javascript",
        cmd: "typescript-language-server",
        args: &["--stdio"],
        fallback_cmd: Some("vtsls"),
        fallback_args: &["--stdio"],
        extensions: &[".js", ".jsx", ".mjs", ".cjs"],
        install_command: Some("npm install -g typescript-language-server typescript"),
    },
    ServerDef {
        lang: "svelte",
        cmd: "svelteserver",
        args: &["--stdio"],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[".svelte"],
        install_command: Some("npm install -g svelte-language-server"),
    },
    ServerDef {
        lang: "vue",
        cmd: "vue-language-server",
        args: &["--stdio"],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[".vue"],
        install_command: Some("npm install -g @vue/language-server@2.2.10 typescript"),
    },
    ServerDef {
        lang: "angular",
        cmd: "ngserver",
        args: &["--stdio"],
        fallback_cmd: Some("vscode-html-language-server"),
        fallback_args: &["--stdio"],
        extensions: &[".component.html"],
        install_command: Some("npm install -g @angular/language-server"),
    },
    ServerDef {
        lang: "java",
        cmd: "jdtls",
        args: &[],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[".java"],
        install_command: Some("brew install jdtls"),
    },
    ServerDef {
        lang: "kotlin",
        // JetBrains' official server; fwcd's deprecated one when only that is installed.
        cmd: "kotlin-lsp",
        args: &["--stdio"],
        fallback_cmd: Some("kotlin-language-server"),
        fallback_args: &[],
        extensions: &[".kt", ".kts"],
        install_command: Some("brew install JetBrains/utils/kotlin-lsp"),
    },
    ServerDef {
        lang: "rust",
        cmd: "rust-analyzer",
        args: &[],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[".rs"],
        install_command: Some("rustup component add rust-analyzer"),
    },
    ServerDef {
        lang: "shell",
        cmd: "bash-language-server",
        args: &["start"],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[".sh", ".bash", ".zsh", ".bats"],
        install_command: Some("npm install -g bash-language-server"),
    },
    ServerDef {
        lang: "css",
        cmd: "vscode-css-language-server",
        args: &["--stdio"],
        fallback_cmd: Some("css-languageserver"),
        fallback_args: &["--stdio"],
        extensions: &[".css", ".scss", ".less"],
        install_command: Some("npm install -g vscode-langservers-extracted"),
    },
    ServerDef {
        lang: "html",
        cmd: "vscode-html-language-server",
        args: &["--stdio"],
        fallback_cmd: Some("html-languageserver"),
        fallback_args: &["--stdio"],
        extensions: &[".html", ".htm"],
        install_command: Some("npm install -g vscode-langservers-extracted"),
    },
    // ESLint is a companion of the JS / TS server, never a file's own language: no extensions
    // (`lsp_host/eslint.rs`).
    ServerDef {
        lang: "eslint",
        cmd: "vscode-eslint-language-server",
        args: &["--stdio"],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[],
        install_command: Some("npm install -g vscode-langservers-extracted"),
    },
    ServerDef {
        lang: "swift",
        cmd: "sourcekit-lsp",
        args: &[],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[".swift"],
        install_command: Some("xcode-select --install"),
    },
    ServerDef {
        lang: "dart",
        cmd: "dart",
        args: &["language-server", "--protocol=lsp"],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[".dart"],
        install_command: Some("brew install --cask flutter"),
    },
    ServerDef {
        lang: "zig",
        cmd: "zls",
        args: &[],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[".zig", ".zon"],
        // Homebrew ships the latest ZLS (e.g. 0.17.x) which breaks Zig 0.14.x projects;
        // install ZLS via IDE → Toolchains & SDKs so it matches the selected Zig SDK.
        install_command: None,
    },
    ServerDef {
        lang: "cpp",
        cmd: "clangd",
        args: &[
            "--background-index",
            "--clang-tidy",
            "--header-insertion=iwyu",
            "--completion-style=detailed",
        ],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[
            ".c", ".h", ".cc", ".cpp", ".cxx", ".c++", ".hpp", ".hxx", ".hh", ".h++", ".inl",
            ".ipp", ".tpp", ".ixx", ".cppm",
        ],
        install_command: Some("xcode-select --install"),
    },
    ServerDef {
        lang: "csharp",
        cmd: "csharp-ls",
        args: &[],
        fallback_cmd: Some("OmniSharp"),
        fallback_args: &["-lsp"],
        extensions: &[".cs", ".csx", ".razor"],
        install_command: Some("dotnet tool install --global csharp-ls"),
    },
    // Otto's own Jenkinsfile / Groovy server, `ottod lsp jenkinsfile` (otto_jenkins::lsp):
    // the command is the running daemon's binary (`resolve_def`). It runs no project code
    // and makes no network calls, so it needs no trust; local projects only.
    ServerDef {
        lang: JENKINSFILE_LANG,
        cmd: "ottod",
        args: &["lsp", "jenkinsfile"],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &["Jenkinsfile", ".jenkinsfile", ".groovy"],
        install_command: None,
    },
    ServerDef {
        lang: "fsharp",
        cmd: "fsautocomplete",
        args: &["--adaptive-lsp-server-enabled"],
        fallback_cmd: None,
        fallback_args: &[],
        extensions: &[".fs", ".fsx", ".fsi"],
        install_command: Some("dotnet tool install --global fsautocomplete"),
    },
];

/// Result of resolving one language server against toolchain dirs + PATH.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub lang: String,
    pub available: bool,
    pub command: String,
    pub args: Vec<String>,
    pub install_command: Option<String>,
}

/// Remote SSH launch specification for a language server.
#[derive(Debug, Clone)]
pub struct RemoteLspSpec {
    pub lang: String,
    pub primary_cmd: String,
    pub primary_args: Vec<String>,
    pub fallback_cmd: Option<String>,
    pub fallback_args: Vec<String>,
}

/// Collect deterministic `bin` / `.bin` / `shims` / tool directories installed under
/// `<data_dir>/toolchains` and `~/.otto/toolchains` without recursive tree walks.
/// Cached by `(data_dir, toolchains_mtime)` for 60 s and invalidated by [`invalidate_detect_cache`].
#[allow(clippy::disallowed_methods)]
pub fn collect_toolchain_bin_dirs(data_dir: &Path) -> Vec<PathBuf> {
    let now = Instant::now();
    let tc_mtime = std::fs::metadata(data_dir.join("toolchains"))
        .and_then(|m| m.modified())
        .ok();
    let cache_key = (data_dir.to_path_buf(), tc_mtime);
    if let Ok(guard) = detect_caches().lock() {
        if let Some((born, cached)) = guard.toolchain_bins.get(&cache_key) {
            if now.duration_since(*born) < DETECT_CACHE_TTL {
                return cached.clone();
            }
        }
    }

    let mut out =
        crate::toolchains::ToolchainManager::new(data_dir.to_path_buf()).extra_local_bin_dirs();
    let root = data_dir.join("toolchains");
    if root.is_dir() {
        collect_known_toolchain_bin_dirs(&root, &mut out);
    }
    if !otto_core::e2e::isolated() {
        if let Some(dot_otto) = dirs::home_dir().map(|h| h.join(".otto/toolchains")) {
            if dot_otto != root && dot_otto.is_dir() {
                collect_known_toolchain_bin_dirs(&dot_otto, &mut out);
            }
        }
    }
    out.sort();
    out.dedup();

    if let Ok(mut guard) = detect_caches().lock() {
        if guard.toolchain_bins.len() >= MAX_IDE_DETECT_CACHE_ENTRIES {
            guard
                .toolchain_bins
                .retain(|_, (born, _)| now.duration_since(*born) < DETECT_CACHE_TTL);
            if guard.toolchain_bins.len() >= MAX_IDE_DETECT_CACHE_ENTRIES {
                guard.toolchain_bins.clear();
            }
        }
        guard.toolchain_bins.insert(cache_key, (now, out.clone()));
    }
    out
}

#[allow(clippy::disallowed_methods)]
fn collect_known_toolchain_bin_dirs(root: &Path, out: &mut Vec<PathBuf>) {
    let mut push_if_dir = |p: PathBuf| {
        if p.is_dir() {
            out.push(p);
        }
    };
    for top in ["bin", ".bin", "shims"] {
        push_if_dir(root.join(top));
    }
    let Ok(ecos) = std::fs::read_dir(root) else {
        return;
    };
    for eco_entry in ecos.flatten() {
        let eco_dir = eco_entry.path();
        if !eco_dir.is_dir() {
            continue;
        }
        let Some(eco_name) = eco_dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if matches!(eco_name, "bin" | ".bin" | "shims" | ".git") {
            continue;
        }
        // Standard managed layouts inside each `<root>/<eco>/`.
        for rel in [
            "bin",
            ".bin",
            "shims",
            "current/bin",
            "lsp/bin",
            "lsp/node_modules/.bin",
            "lsp/server/bin",
            "cargo/bin",
            "tools",
            "dap/bin",
        ] {
            push_if_dir(eco_dir.join(rel));
        }
        // Per-version / per-slot subdirectories (`go/1.23.0/bin`, `zig/zls/0.14`,
        // `dotnet/tools/net9`, `rust/rustup/toolchains/*/bin`, etc.).
        if eco_name == "zig" {
            if let Ok(zls_dirs) = std::fs::read_dir(eco_dir.join("zls")) {
                for slot in zls_dirs.flatten() {
                    push_if_dir(slot.path());
                }
            }
        } else if eco_name == "dotnet" {
            if let Ok(tool_slots) = std::fs::read_dir(eco_dir.join("tools")) {
                for slot in tool_slots.flatten() {
                    push_if_dir(slot.path());
                }
            }
        } else if eco_name == "rust" {
            if let Ok(tcs) = std::fs::read_dir(eco_dir.join("rustup/toolchains")) {
                for tc in tcs.flatten() {
                    push_if_dir(tc.path().join("bin"));
                }
            }
        }
        if let Ok(subs) = std::fs::read_dir(&eco_dir) {
            for sub in subs.flatten() {
                let sub_path = sub.path();
                if !sub_path.is_dir() {
                    continue;
                }
                let Some(sub_name) = sub_path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if matches!(
                    sub_name,
                    "bin"
                        | ".bin"
                        | "shims"
                        | "current"
                        | "lsp"
                        | "sdks"
                        | "jdks"
                        | "interpreters"
                        | "rustup"
                        | "cargo"
                        | "dap"
                        | "zls"
                        | "tools"
                        | "node_modules"
                        | "lib"
                        | "src"
                        | "pkg"
                        | "share"
                        | ".git"
                ) {
                    continue;
                }
                for rel in [
                    "bin",
                    ".bin",
                    "shims",
                    "node_modules/.bin",
                    "lib/node_modules/.bin",
                    "Contents/Home/bin",
                ] {
                    push_if_dir(sub_path.join(rel));
                }
            }
        }
    }
}

fn collect_developer_bin_dirs(
    shell_env: Option<&BTreeMap<String, String>>,
    include_user_home: bool,
) -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(24);
    if include_user_home {
        if let Some(shell_path) = shell_env.and_then(|m| m.get("PATH")) {
            for p in shell_path.split(':').filter(|s| !s.is_empty()) {
                dirs.push(PathBuf::from(p));
            }
        }
        if !otto_core::e2e::isolated() {
            if let Some(home) = dirs::home_dir() {
                for rel in [
                    "go/bin",
                    ".cargo/bin",
                    ".local/bin",
                    ".npm-global/bin",
                    ".volta/bin",
                    ".zvm/bin",
                    ".dotnet",
                    ".dotnet/tools",
                ] {
                    dirs.push(home.join(rel));
                }
            }
        }
    }
    for sys in [
        "/opt/homebrew/opt/llvm/bin",
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/opt/llvm/bin",
        "/usr/local/go/bin",
        "/usr/local/share/dotnet",
        "/opt/homebrew/opt/dotnet/libexec",
        "/usr/local/bin",
        "/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin",
        "/Library/Developer/CommandLineTools/usr/bin",
        "/usr/bin",
        "/bin",
    ] {
        dirs.push(PathBuf::from(sys));
    }
    dirs
}

/// Build an augmented `PATH` string scoped to `caller_is_root` and an optional
/// injected login-shell snapshot (cached for 60 s and invalidated by [`invalidate_detect_cache`]).
#[allow(clippy::disallowed_methods)]
pub fn augmented_local_path_for_user(
    data_dir: &Path,
    shell_env: Option<&BTreeMap<String, String>>,
    caller_is_root: bool,
) -> String {
    let now = Instant::now();
    let tc_mtime = std::fs::metadata(data_dir.join("toolchains"))
        .and_then(|m| m.modified())
        .ok();
    let shell_path = shell_env.and_then(|m| m.get("PATH")).cloned();
    let sys_path = if caller_is_root {
        std::env::var("PATH").unwrap_or_default()
    } else {
        String::new()
    };
    let cache_key: AugPathKey = (
        data_dir.to_path_buf(),
        tc_mtime,
        shell_path,
        sys_path.clone(),
        caller_is_root,
    );
    if let Ok(guard) = detect_caches().lock() {
        if let Some((born, cached)) = guard.aug_paths.get(&cache_key) {
            if now.duration_since(*born) < DETECT_CACHE_TTL {
                return cached.clone();
            }
        }
    }

    let mut parts: Vec<String> = Vec::with_capacity(32);
    let mut push_unique = |s: String| {
        if !s.is_empty() && !parts.contains(&s) {
            parts.push(s);
        }
    };
    for p in collect_toolchain_bin_dirs(data_dir) {
        push_unique(p.to_string_lossy().into_owned());
    }
    for p in collect_developer_bin_dirs(shell_env, caller_is_root) {
        if p.is_dir() {
            push_unique(p.to_string_lossy().into_owned());
        }
    }
    if caller_is_root {
        for seg in sys_path.split(':') {
            push_unique(seg.to_string());
        }
    }
    let joined = parts.join(":");

    if let Ok(mut guard) = detect_caches().lock() {
        if guard.aug_paths.len() >= MAX_IDE_DETECT_CACHE_ENTRIES {
            guard
                .aug_paths
                .retain(|_, (born, _)| now.duration_since(*born) < DETECT_CACHE_TTL);
            if guard.aug_paths.len() >= MAX_IDE_DETECT_CACHE_ENTRIES {
                guard.aug_paths.clear();
            }
        }
        guard.aug_paths.insert(cache_key, (now, joined.clone()));
    }
    joined
}

/// Build an augmented `PATH` string prepending `<data_dir>/toolchains` bin dirs
/// and standard developer `bin` directories.
pub fn augmented_local_path(data_dir: &Path) -> String {
    augmented_local_path_for_user(data_dir, None, true)
}

/// Discover a `JAVA_HOME` candidate inside `<data_dir>/toolchains` or system JDKs.
pub fn detect_toolchain_java_home(data_dir: &Path) -> Option<PathBuf> {
    for bin in collect_toolchain_bin_dirs(data_dir) {
        if bin.join("java").is_file() {
            if let Some(home) = bin.parent() {
                return Some(home.to_path_buf());
            }
        }
    }
    for fixed in [
        "/opt/homebrew/opt/openjdk/libexec/openjdk.jdk/Contents/Home",
        "/usr/local/opt/openjdk/libexec/openjdk.jdk/Contents/Home",
    ] {
        let p = PathBuf::from(fixed);
        if p.join("bin/java").is_file() {
            return Some(p);
        }
    }
    None
}

/// Discover a validated `DOTNET_ROOT` candidate inside `<data_dir>/toolchains`
/// or well-known system .NET SDK locations (BUG-23).
pub fn detect_toolchain_dotnet_root(data_dir: &Path) -> Option<PathBuf> {
    let tc_dotnet = data_dir.join("toolchains/dotnet");
    let current = tc_dotnet.join("current");
    if let Some(dr) = crate::toolchains::discovery::resolve_dotnet_root_dir(&current) {
        return Some(dr);
    }
    for bin in collect_toolchain_bin_dirs(data_dir) {
        if bin.join("dotnet").is_file() {
            if let Some(dr) =
                crate::toolchains::discovery::dotnet_root_from_bin(&bin.join("dotnet"))
            {
                return Some(dr);
            }
        }
    }
    for fixed in [
        "/usr/local/share/dotnet",
        "/opt/homebrew/opt/dotnet/libexec",
        "/usr/local/opt/dotnet/libexec",
        "/usr/share/dotnet",
    ] {
        let p = PathBuf::from(fixed);
        if let Some(dr) = crate::toolchains::discovery::resolve_dotnet_root_dir(&p) {
            return Some(dr);
        }
    }
    None
}

/// Resolve trusted probe directories (`node_modules`) for Angular's `ngserver`
/// `--tsProbeLocations` and `--ngProbeLocations` flags (SEC2-1, BUG-32).
///
/// Security boundary (SEC2-1): NEVER include `<workspace>/node_modules` automatically,
/// because `ngserver` loads and executes JavaScript plugins from probe locations on file
/// open without an explicit project execution trust decision.
///
/// Trusted probe order:
/// 1. Managed `<data_dir>/toolchains/node/lsp/node_modules`.
/// 2. Canonicalized installation `node_modules` directories derived from `ngserver`'s
///    real binary target (handles global `npm install -g` symlinks such as
///    `/usr/local/bin/ngserver -> ../lib/node_modules/@angular/language-server/bin/ngserver`).
#[allow(clippy::disallowed_methods)]
pub fn resolve_angular_probe_locations(data_dir: &Path, ngserver_cmd: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push_dir = |p: PathBuf| {
        if p.is_dir() {
            let canon = std::fs::canonicalize(&p).unwrap_or(p);
            let s = canon.to_string_lossy().into_owned();
            if !out.contains(&s) {
                out.push(s);
            }
        }
    };
    push_dir(data_dir.join("toolchains/node/lsp/node_modules"));
    let cmd_path = Path::new(ngserver_cmd);
    let resolved_cmd = if cmd_path.is_absolute() {
        std::fs::canonicalize(cmd_path).ok()
    } else {
        None
    };
    if let Some(real) = resolved_cmd {
        // Walk canonical ancestors to capture both package-private `node_modules`
        // (e.g. `.../@angular/language-server/node_modules`) and the parent global
        // `node_modules` containing `typescript` (e.g. `/usr/local/lib/node_modules`).
        for anc in real.ancestors().skip(1) {
            if anc.file_name().and_then(|n| n.to_str()) == Some("node_modules") {
                push_dir(anc.to_path_buf());
                break;
            } else {
                let nested = anc.join("node_modules");
                if nested.is_dir()
                    && (nested.join("typescript").is_dir()
                        || nested.join("@angular/language-service").is_dir())
                {
                    push_dir(nested);
                }
            }
        }
    }
    out
}

/// Locate a trusted local TypeScript `tsdk` (`typescript/lib`) directory for standalone
/// `@vue/language-server@2.2.10` (`RED-2`) without ever touching workspace `node_modules`.
#[allow(clippy::disallowed_methods)]
pub fn detect_local_typescript_tsdk(data_dir: &Path, server_cmd: Option<&str>) -> Option<String> {
    let is_tsdk =
        |p: &Path| p.join("tsserverlibrary.js").is_file() || p.join("typescript.js").is_file();
    let mut candidates: Vec<PathBuf> = Vec::new();
    candidates.push(data_dir.join("toolchains/node/lsp/node_modules/typescript/lib"));
    for data in otto_core::secret_paths::otto_data_dirs() {
        let p = data.join("toolchains/node/lsp/node_modules/typescript/lib");
        if !candidates.contains(&p) {
            candidates.push(p);
        }
    }
    if let Some(cmd) = server_cmd {
        let cmd_path = Path::new(cmd);
        if cmd_path.is_absolute() {
            if let Ok(real) = std::fs::canonicalize(cmd_path) {
                for anc in real.ancestors().skip(1) {
                    if anc.file_name().and_then(|n| n.to_str()) == Some("node_modules") {
                        candidates.push(anc.join("typescript/lib"));
                        break;
                    }
                    candidates.push(anc.join("node_modules/typescript/lib"));
                }
            }
        }
    }
    for sys in [
        "/opt/homebrew/lib/node_modules/typescript/lib",
        "/usr/local/lib/node_modules/typescript/lib",
        "/usr/lib/node_modules/typescript/lib",
    ] {
        candidates.push(PathBuf::from(sys));
    }
    candidates
        .into_iter()
        .find(|p| is_tsdk(p))
        .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
        .map(|p| p.to_string_lossy().into_owned())
}

/// Build the ordered, deduplicated search `PATH` list ONCE before probing servers.
fn build_search_path(extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::with_capacity(extra_dirs.len() + 32);
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    for dir in extra_dirs {
        push_unique(dir.clone());
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for seg in path_var.split(':').filter(|d| !d.is_empty()) {
            push_unique(PathBuf::from(seg));
        }
    }
    for dir in collect_developer_bin_dirs(None, true) {
        push_unique(dir);
    }
    dirs
}

/// The first EXECUTABLE file named `executable` (a mode-644 file on the way is skipped).
fn which_in_search_dirs(executable: &str, search_dirs: &[PathBuf]) -> Option<String> {
    let exec_path = Path::new(executable);
    if exec_path.is_absolute() {
        return is_executable_file(exec_path).then(|| executable.to_string());
    }
    for dir in search_dirs {
        let candidate = dir.join(executable);
        if is_executable_file(&candidate) {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

/// `~/.cargo/bin/rust-analyzer` is a rustup proxy that exists even when the
/// component is not installed; only a successful `--version` means it runs.
/// Callers reach this through the 60 s detect cache (or a blocking task).
fn runs_version(cmd: &str) -> bool {
    let rustup_home = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".rustup")));
    runs_version_in(cmd, rustup_home.as_deref())
}

/// A rustup proxy (the same file as the `rustup` beside it) runs only when a
/// toolchain holds the component: without one, answer `false` without spawning
/// rustup (~200 ms on every detect-cache miss, whatever language connects).
#[allow(clippy::disallowed_methods)]
fn runs_version_in(cmd: &str, rustup_home: Option<&Path>) -> bool {
    use std::os::unix::fs::MetadataExt;
    let path = Path::new(cmd);
    let same_as_rustup = match (
        std::fs::metadata(path),
        std::fs::metadata(path.with_file_name("rustup")),
    ) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    };
    if same_as_rustup {
        let name = path.file_name().unwrap_or_default();
        let installed = rustup_home
            .and_then(|h| std::fs::read_dir(h.join("toolchains")).ok())
            .is_some_and(|rd| {
                rd.flatten()
                    .any(|tc| tc.path().join("bin").join(name).is_file())
            });
        if !installed {
            return false;
        }
    }
    std::process::Command::new(cmd)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
fn resolve_def(def: &ServerDef, extra_dirs: &[PathBuf]) -> Resolved {
    let search_dirs = build_search_path(extra_dirs);
    resolve_def_in_search(def, &search_dirs)
}

fn resolve_def_in_search(def: &ServerDef, search_dirs: &[PathBuf]) -> Resolved {
    if def.lang == JENKINSFILE_LANG {
        let exe = own_ottod();
        return Resolved {
            lang: def.lang.to_string(),
            available: exe.is_some(),
            command: exe.unwrap_or_else(|| def.cmd.to_string()),
            args: def.args.iter().map(|s| s.to_string()).collect(),
            install_command: None,
        };
    }
    let primary = which_in_search_dirs(def.cmd, search_dirs)
        .filter(|cmd| def.lang != "rust" || runs_version(cmd));
    if let Some(resolved) = primary {
        return Resolved {
            lang: def.lang.to_string(),
            available: true,
            command: resolved,
            args: def.args.iter().map(|s| s.to_string()).collect(),
            install_command: def.install_command.map(str::to_string),
        };
    }
    if def.lang == "python" {
        if let Some(resolved) = which_in_search_dirs("basedpyright-langserver", search_dirs) {
            return Resolved {
                lang: def.lang.to_string(),
                available: true,
                command: resolved,
                args: vec!["--stdio".into()],
                install_command: def.install_command.map(str::to_string),
            };
        }
    }
    if def.lang == "csharp" {
        if let Some(resolved) = which_in_search_dirs("omnisharp", search_dirs) {
            return Resolved {
                lang: def.lang.to_string(),
                available: true,
                command: resolved,
                args: vec!["-lsp".into()],
                install_command: def.install_command.map(str::to_string),
            };
        }
        if let Some(resolved) =
            which_in_search_dirs("Microsoft.CodeAnalysis.LanguageServer", search_dirs)
        {
            return Resolved {
                lang: def.lang.to_string(),
                available: true,
                command: resolved,
                args: vec!["--stdio".into()],
                install_command: def.install_command.map(str::to_string),
            };
        }
    }
    if let Some(fb_cmd) = def.fallback_cmd {
        if let Some(resolved) = which_in_search_dirs(fb_cmd, search_dirs) {
            return Resolved {
                lang: def.lang.to_string(),
                available: true,
                command: resolved,
                args: def.fallback_args.iter().map(|s| s.to_string()).collect(),
                install_command: def.install_command.map(str::to_string),
            };
        }
    }
    Resolved {
        lang: def.lang.to_string(),
        available: false,
        command: def.cmd.to_string(),
        args: def.args.iter().map(|s| s.to_string()).collect(),
        install_command: def.install_command.map(str::to_string),
    }
}

fn resolve_plugin_spec_in_search(spec: &PluginLspServerSpec, search_dirs: &[PathBuf]) -> Resolved {
    if let Some(resolved) = which_in_search_dirs(&spec.command, search_dirs) {
        Resolved {
            lang: spec.language.clone(),
            available: true,
            command: resolved,
            args: spec.args.clone(),
            install_command: spec.install_hint.clone(),
        }
    } else {
        Resolved {
            lang: spec.language.clone(),
            available: false,
            command: spec.command.clone(),
            args: spec.args.clone(),
            install_command: spec.install_hint.clone(),
        }
    }
}

const DETECT_CACHE_TTL: Duration = Duration::from_secs(60);
const MAX_IDE_DETECT_CACHE_ENTRIES: usize = 16;
const MAX_SINGLE_DETECT_CACHE_ENTRIES: usize = 64;

type IdeDetectKey = (PathBuf, Option<SystemTime>, Vec<(String, String)>);
type SingleDetectKey = (IdeDetectKey, String, String);
type AugPathKey = (PathBuf, Option<SystemTime>, Option<String>, String, bool);

struct DetectCaches {
    plain: Option<(Instant, Vec<Resolved>)>,
    with_ide: HashMap<IdeDetectKey, (Instant, Vec<Resolved>)>,
    single_with_ide: HashMap<SingleDetectKey, (Instant, Option<Resolved>)>,
    toolchain_bins: HashMap<(PathBuf, Option<SystemTime>), (Instant, Vec<PathBuf>)>,
    aug_paths: HashMap<AugPathKey, (Instant, String)>,
}

fn detect_caches() -> &'static Mutex<DetectCaches> {
    static CACHES: OnceLock<Mutex<DetectCaches>> = OnceLock::new();
    CACHES.get_or_init(|| {
        Mutex::new(DetectCaches {
            plain: None,
            with_ide: HashMap::new(),
            single_with_ide: HashMap::new(),
            toolchain_bins: HashMap::new(),
            aug_paths: HashMap::new(),
        })
    })
}

/// Clear cached LSP binary detection snapshots (called after toolchain or plugin mutations).
pub fn invalidate_detect_cache() {
    if let Ok(mut guard) = detect_caches().lock() {
        guard.plain = None;
        guard.with_ide.clear();
        guard.single_with_ide.clear();
        guard.toolchain_bins.clear();
        guard.aug_paths.clear();
    }
}

/// Resolve all built-in entries against system + user developer `PATH` (cached for 60 s).
pub fn detect_all() -> Vec<Resolved> {
    let now = Instant::now();
    if let Ok(guard) = detect_caches().lock() {
        if let Some((born, cached)) = &guard.plain {
            if now.duration_since(*born) < DETECT_CACHE_TTL {
                return cached.clone();
            }
        }
    }
    let search_dirs = build_search_path(&[]);
    let fresh: Vec<Resolved> = REGISTRY
        .iter()
        .map(|def| resolve_def_in_search(def, &search_dirs))
        .collect();
    if let Ok(mut guard) = detect_caches().lock() {
        guard.plain = Some((now, fresh.clone()));
    }
    fresh
}

/// Resolve all built-in entries + active IDE plugin LSP servers against
/// `<data_dir>/toolchains` and system/developer `PATH` (cached for 60 s).
#[allow(clippy::disallowed_methods)]
pub fn detect_all_with_ide(data_dir: &Path, plugins: &IdePluginRegistry) -> Vec<Resolved> {
    let now = Instant::now();
    let tc_mtime = std::fs::metadata(data_dir.join("toolchains"))
        .and_then(|m| m.modified())
        .ok();
    let active_specs = plugins.active_lsp_servers();
    let spec_fp: Vec<(String, String)> = active_specs
        .iter()
        .map(|s| (s.language.clone(), s.command.clone()))
        .collect();
    let cache_key: IdeDetectKey = (data_dir.to_path_buf(), tc_mtime, spec_fp);

    if let Ok(guard) = detect_caches().lock() {
        if let Some((born, cached)) = guard.with_ide.get(&cache_key) {
            if now.duration_since(*born) < DETECT_CACHE_TTL {
                return cached.clone();
            }
        }
    }

    let extra = collect_toolchain_bin_dirs(data_dir);
    let search_dirs = build_search_path(&extra);
    let mut out: Vec<Resolved> = REGISTRY
        .iter()
        .map(|def| resolve_def_in_search(def, &search_dirs))
        .collect();

    for mut spec in active_specs {
        let lower_spec_lang = spec.language.trim().to_ascii_lowercase();
        let norm_spec_lang = normalize_lsp_lang(&lower_spec_lang).to_string();
        spec.language = norm_spec_lang.clone();
        let plugin_resolved = resolve_plugin_spec_in_search(&spec, &search_dirs);
        if let Some(existing) = out.iter_mut().find(|r| r.lang == norm_spec_lang) {
            if !existing.available || plugin_resolved.available {
                *existing = plugin_resolved;
            }
        } else {
            out.push(plugin_resolved);
        }
    }

    if let Ok(mut guard) = detect_caches().lock() {
        if guard.with_ide.len() >= MAX_IDE_DETECT_CACHE_ENTRIES {
            guard
                .with_ide
                .retain(|_, (born, _)| now.duration_since(*born) < DETECT_CACHE_TTL);
            if guard.with_ide.len() >= MAX_IDE_DETECT_CACHE_ENTRIES {
                guard.with_ide.clear();
            }
        }
        guard.with_ide.insert(cache_key, (now, out.clone()));
    }
    out
}

/// Resolve one language against system/developer `PATH` without probing any other language.
pub fn resolve_lang(lang: &str) -> Option<Resolved> {
    if is_lightweight_non_lsp_lang(lang) {
        return None;
    }
    let lower = lang.trim().to_ascii_lowercase();
    let norm = normalize_lsp_lang(&lower);
    let now = Instant::now();
    if let Ok(guard) = detect_caches().lock() {
        if let Some((born, cached)) = &guard.plain {
            if now.duration_since(*born) < DETECT_CACHE_TTL {
                return cached.iter().find(|r| r.lang == norm).cloned();
            }
        }
    }
    let def = REGISTRY.iter().find(|d| d.lang == norm)?;
    let search_dirs = build_search_path(&[]);
    Some(resolve_def_in_search(def, &search_dirs))
}

/// Resolve ONE language against `<data_dir>/toolchains`, `PATH`, and active runtime IDE
/// plugins without probing any other language (never spawns `rust-analyzer --version`
/// when opening non-Rust files).
#[allow(clippy::disallowed_methods)]
pub fn resolve_lang_with_ide(
    lang: &str,
    data_dir: &Path,
    plugins: &IdePluginRegistry,
) -> Option<Resolved> {
    let lower = lang.trim().to_ascii_lowercase();
    let norm = normalize_lsp_lang(&lower);
    let active_specs = plugins.active_lsp_servers();
    let matching_plugins: Vec<PluginLspServerSpec> = active_specs
        .iter()
        .filter(|s| {
            let sl = s.language.trim().to_ascii_lowercase();
            normalize_lsp_lang(&sl) == norm
        })
        .cloned()
        .collect();
    if is_lightweight_non_lsp_lang(norm) && matching_plugins.is_empty() {
        return None;
    }

    // Fast path: serve from warm full-detection cache when fresh.
    let now = Instant::now();
    let tc_mtime = std::fs::metadata(data_dir.join("toolchains"))
        .and_then(|m| m.modified())
        .ok();
    let spec_fp: Vec<(String, String)> = active_specs
        .iter()
        .map(|s| (s.language.clone(), s.command.clone()))
        .collect();
    let cache_key: IdeDetectKey = (data_dir.to_path_buf(), tc_mtime, spec_fp);
    let env_path_snap = std::env::var("PATH").unwrap_or_default();
    let single_key: SingleDetectKey = (cache_key.clone(), norm.to_string(), env_path_snap);
    if let Ok(guard) = detect_caches().lock() {
        if let Some((born, cached)) = guard.with_ide.get(&cache_key) {
            if now.duration_since(*born) < DETECT_CACHE_TTL {
                return cached.iter().find(|r| r.lang == norm).cloned();
            }
        }
        if let Some((born, cached)) = guard.single_with_ide.get(&single_key) {
            if now.duration_since(*born) < DETECT_CACHE_TTL {
                return cached.clone();
            }
        }
    }

    // Cold single-language probe: touch ONLY `norm`, never the rest of REGISTRY.
    let builtin_def = REGISTRY.iter().find(|d| d.lang == norm);
    if builtin_def.is_none() && matching_plugins.is_empty() {
        return None;
    }
    let extra = collect_toolchain_bin_dirs(data_dir);
    let search_dirs = build_search_path(&extra);
    let mut resolved = builtin_def.map(|def| resolve_def_in_search(def, &search_dirs));
    for mut spec in matching_plugins {
        spec.language = norm.to_string();
        let plugin_resolved = resolve_plugin_spec_in_search(&spec, &search_dirs);
        match &mut resolved {
            Some(existing) => {
                if !existing.available || plugin_resolved.available {
                    *existing = plugin_resolved;
                }
            }
            None => resolved = Some(plugin_resolved),
        }
    }
    if let Ok(mut guard) = detect_caches().lock() {
        if guard.single_with_ide.len() >= MAX_SINGLE_DETECT_CACHE_ENTRIES {
            guard
                .single_with_ide
                .retain(|_, (born, _)| now.duration_since(*born) < DETECT_CACHE_TTL);
            if guard.single_with_ide.len() >= MAX_SINGLE_DETECT_CACHE_ENTRIES {
                guard.single_with_ide.clear();
            }
        }
        guard
            .single_with_ide
            .insert(single_key, (now, resolved.clone()));
    }
    resolved
}

/// Resolve remote command metadata for a language when launching over SSH.
pub fn resolve_remote_lang(lang: &str, plugins: &IdePluginRegistry) -> Option<RemoteLspSpec> {
    let lower = lang.trim().to_ascii_lowercase();
    let norm = normalize_lsp_lang(&lower);
    for spec in plugins.active_lsp_servers() {
        let spec_lower = spec.language.trim().to_ascii_lowercase();
        let spec_norm = normalize_lsp_lang(&spec_lower);
        if spec_norm == norm {
            return Some(RemoteLspSpec {
                lang: spec_norm.to_string(),
                primary_cmd: spec.command,
                primary_args: spec.args,
                fallback_cmd: None,
                fallback_args: Vec::new(),
            });
        }
    }
    // ESLint and the Jenkinsfile server run for local projects only.
    if is_lightweight_non_lsp_lang(norm)
        || norm == super::eslint::ESLINT_LANG
        || norm == JENKINSFILE_LANG
    {
        return None;
    }
    REGISTRY
        .iter()
        .find(|def| def.lang == norm)
        .map(|def| RemoteLspSpec {
            lang: def.lang.to_string(),
            primary_cmd: def.cmd.to_string(),
            primary_args: def.args.iter().map(|s| s.to_string()).collect(),
            fallback_cmd: def.fallback_cmd.map(str::to_string),
            fallback_args: def.fallback_args.iter().map(|s| s.to_string()).collect(),
        })
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    /// The Jenkinsfile server is the daemon's own binary: in any other host (this test
    /// binary) it is unavailable rather than a PATH lookup, and never offered over SSH.
    #[test]
    fn jenkinsfile_server_is_the_running_ottod_only() {
        let def = REGISTRY
            .iter()
            .find(|d| d.lang == JENKINSFILE_LANG)
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("ottod");
        std::fs::write(&fake, "#!/bin/sh\n").unwrap();
        let r = resolve_def(def, &[tmp.path().to_path_buf()]);
        assert!(!r.available, "{r:?}");
        assert_eq!(r.args, ["lsp", "jenkinsfile"]);
        assert!(resolve_remote_lang("jenkinsfile", &IdePluginRegistry::default()).is_none());
    }

    /// `kotlin-lsp` wins over `kotlin-language-server`; the old server alone still serves Kotlin.
    #[test]
    fn kotlin_prefers_the_official_server_and_falls_back_to_fwcd() {
        let def = REGISTRY.iter().find(|d| d.lang == "kotlin").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let dirs = [tmp.path().to_path_buf()];
        let (fwcd, official) = (
            tmp.path().join("kotlin-language-server"),
            tmp.path().join("kotlin-lsp"),
        );
        let exec = |p: &Path| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(p, "").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        exec(&fwcd);
        let old = resolve_def(def, &dirs);
        assert_eq!(old.command, fwcd.to_string_lossy());
        assert!(old.args.is_empty());
        exec(&official);
        let new = resolve_def(def, &dirs);
        assert_eq!(new.command, official.to_string_lossy());
        assert_eq!(new.args, ["--stdio"]);
    }

    /// A file on the way that is not executable (`/usr/local/bin/zls` at mode 644 on one
    /// Mac) is not the server: the lookup goes on to the working one after it.
    #[cfg(unix)]
    #[test]
    fn a_non_executable_file_is_not_the_server() {
        use std::os::unix::fs::PermissionsExt;
        let def = REGISTRY.iter().find(|d| d.lang == "zig").unwrap();
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(first.path().join("zls"), "").unwrap();
        let zls = second.path().join("zls");
        std::fs::write(&zls, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&zls, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dirs = [first.path().to_path_buf(), second.path().to_path_buf()];
        assert_eq!(resolve_def(def, &dirs).command, zls.to_string_lossy());
    }

    #[test]
    fn rustup_proxy_without_the_component_is_unavailable() {
        use std::os::unix::fs::PermissionsExt;
        let def = REGISTRY.iter().find(|d| d.lang == "rust").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("rust-analyzer");
        let probe = |body: &str| {
            std::fs::write(&bin, body).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            resolve_def(def, &[tmp.path().to_path_buf()])
        };
        let proxy =
            probe("#!/bin/sh\necho \"error: Unknown binary 'rust-analyzer'\" >&2\nexit 1\n");
        assert!(!proxy.available);
        assert_eq!(
            proxy.install_command.as_deref(),
            Some("rustup component add rust-analyzer")
        );
        let real = probe("#!/bin/sh\necho rust-analyzer 1.0\n");
        assert!(real.available);
        assert_eq!(real.command, bin.to_string_lossy());
    }

    /// A rustup proxy is refused without spawning rustup while no toolchain holds
    /// the component, and probed once one does.
    #[test]
    fn rustup_proxy_is_not_spawned_until_a_toolchain_holds_the_component() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (bin, home) = (tmp.path().join("bin"), tmp.path().join("rustup"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(home.join("toolchains/stable/bin")).unwrap();
        let marker = tmp.path().join("spawned");
        let rustup = bin.join("rustup");
        std::fs::write(
            &rustup,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&rustup, std::fs::Permissions::from_mode(0o755)).unwrap();
        let proxy = bin.join("rust-analyzer");
        std::os::unix::fs::symlink(&rustup, &proxy).unwrap();
        let cmd = proxy.to_string_lossy();

        assert!(!runs_version_in(&cmd, Some(&home)));
        assert!(
            !marker.exists(),
            "rustup was spawned for a missing component"
        );

        std::fs::write(home.join("toolchains/stable/bin/rust-analyzer"), "").unwrap();
        assert!(runs_version_in(&cmd, Some(&home)));
        assert!(marker.exists());
    }
}
