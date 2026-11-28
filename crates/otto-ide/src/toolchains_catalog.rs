//! Architecture-aware (`macos`/`linux` × `aarch64`/`x86_64`) SDK, LSP, and DAP
//! version catalogs for Java, Go, Rust, Node.js (JS/TS), Python, Shell, and JSON.
//!
//! Combines live vendor HTTPS metadata fetchers (`api.adoptium.net`,
//! `go.dev/dl/?mode=json&include=all`, `static.rust-lang.org`,
//! `nodejs.org/dist/index.json`, and Astral `uv` releases) with an in-memory
//! TTL cache, SHA-256 archive checksums where published by upstream vendors,
//! and zero-HTTPS `<1ms` curated catalogs for instant IDE startup and offline
//! or isolated E2E runs.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

const CACHE_TTL: Duration = Duration::from_secs(900);
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_millis(1800);
const HTTP_READ_TIMEOUT: Duration = Duration::from_millis(2800);
const MAX_GO_CATALOG_VERSIONS: usize = 40;

pub const JDTLS_TARBALL_URL: &str =
    "https://download.eclipse.org/jdtls/milestones/1.40.0/jdt-language-server-1.40.0-202409261450.tar.gz";
pub const JAVA_DEBUG_JAR_URL: &str =
    "https://repo1.maven.org/maven2/com/microsoft/java/com.microsoft.java.debug.plugin/0.53.1/com.microsoft.java.debug.plugin-0.53.1.jar";
pub const JAVA_DEBUG_JAR_NAME: &str = "com.microsoft.java.debug.plugin-0.53.1.jar";
pub const GOPLS_PKG: &str = "golang.org/x/tools/gopls@latest";
pub const DLV_PKG: &str = "github.com/go-delve/delve/cmd/dlv@latest";
pub const JS_DEBUG_TARBALL_URL: &str =
    "https://github.com/microsoft/vscode-js-debug/releases/download/v1.140.1/js-debug-dap-v1.140.1.tar.gz";
/// SHA-256 of [`JS_DEBUG_TARBALL_URL`] (the release asset's published digest).
pub const JS_DEBUG_SHA256: &str =
    "c72fab31bcbfdce6ad1f42adfd28eff8d4681dd3b03b5e2e6f9e72e6f9927faf";
pub const TS_LSP_NPM_PACKAGES: &[&str] = &[
    "typescript",
    "typescript-language-server",
    "svelte-language-server",
    "@vue/language-server@2.2.10",
    "@angular/language-server",
];
pub const BASH_LSP_NPM_PACKAGES: &[&str] = &["bash-language-server"];
pub const JSON_LSP_NPM_PACKAGES: &[&str] = &["vscode-langservers-extracted"];
pub const PYRIGHT_PKG: &str = "pyright";
pub const DEBUGPY_PKG: &str = "debugpy";
pub const CSHARP_LS_TOOL: &str = "csharp-ls";
pub const FSAUTOCOMPLETE_TOOL: &str = "fsautocomplete";
pub const FSAUTOCOMPLETE_VERSION: &str = "0.85.4";
pub const NETCOREDBG_RELEASE_VERSION: &str = "3.2.0-1092";

/// Normalized target operating system (`macos` or `linux`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetOs {
    Macos,
    Linux,
}

impl TargetOs {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "darwin" | "macos" | "mac" | "osx" => Some(Self::Macos),
            "linux" | "gnu/linux" => Some(Self::Linux),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Macos => "macos",
            Self::Linux => "linux",
        }
    }

    pub const fn adoptium_os(self) -> &'static str {
        match self {
            Self::Macos => "mac",
            Self::Linux => "linux",
        }
    }

    pub const fn go_os(self) -> &'static str {
        match self {
            Self::Macos => "darwin",
            Self::Linux => "linux",
        }
    }

    pub const fn node_os(self) -> &'static str {
        match self {
            Self::Macos => "darwin",
            Self::Linux => "linux",
        }
    }
}

/// Normalized target CPU architecture (`aarch64` or `x86_64`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetArch {
    Aarch64,
    X86_64,
}

impl TargetArch {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "arm64" | "aarch64" | "arm64e" => Some(Self::Aarch64),
            "x86_64" | "amd64" | "x64" => Some(Self::X86_64),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aarch64 => "aarch64",
            Self::X86_64 => "x86_64",
        }
    }

    pub const fn adoptium_arch(self) -> &'static str {
        match self {
            Self::Aarch64 => "aarch64",
            Self::X86_64 => "x64",
        }
    }

    pub const fn go_arch(self) -> &'static str {
        match self {
            Self::Aarch64 => "arm64",
            Self::X86_64 => "amd64",
        }
    }

    pub const fn node_arch(self) -> &'static str {
        match self {
            Self::Aarch64 => "arm64",
            Self::X86_64 => "x64",
        }
    }
}

/// Concrete `(os, arch)` pair of either the local host or a remote SSH host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TargetPlatform {
    pub os: TargetOs,
    pub arch: TargetArch,
}

impl TargetPlatform {
    pub fn host() -> Self {
        let os = TargetOs::parse(std::env::consts::OS).unwrap_or(TargetOs::Linux);
        let arch = TargetArch::parse(std::env::consts::ARCH).unwrap_or(TargetArch::X86_64);
        Self { os, arch }
    }

    pub fn from_uname(sysname: &str, machine: &str) -> Option<Self> {
        Some(Self {
            os: TargetOs::parse(sysname)?,
            arch: TargetArch::parse(machine)?,
        })
    }

    pub fn from_combined_uname(line: &str) -> Option<Self> {
        let mut parts = line.split_whitespace();
        let sysname = parts.next()?;
        let machine = parts.next()?;
        Self::from_uname(sysname, machine)
    }

    pub const fn rust_triple(self) -> &'static str {
        match (self.os, self.arch) {
            (TargetOs::Macos, TargetArch::Aarch64) => "aarch64-apple-darwin",
            (TargetOs::Macos, TargetArch::X86_64) => "x86_64-apple-darwin",
            (TargetOs::Linux, TargetArch::Aarch64) => "aarch64-unknown-linux-gnu",
            (TargetOs::Linux, TargetArch::X86_64) => "x86_64-unknown-linux-gnu",
        }
    }

    pub const fn codelldb_slug(self) -> &'static str {
        match (self.os, self.arch) {
            (TargetOs::Macos, TargetArch::Aarch64) => "darwin-arm64",
            (TargetOs::Macos, TargetArch::X86_64) => "darwin-x64",
            (TargetOs::Linux, TargetArch::Aarch64) => "linux-arm64",
            (TargetOs::Linux, TargetArch::X86_64) => "linux-x64",
        }
    }

    pub const fn node_dist_file_token(self) -> &'static str {
        match (self.os, self.arch) {
            (TargetOs::Macos, TargetArch::Aarch64) => "osx-arm64-tar",
            (TargetOs::Macos, TargetArch::X86_64) => "osx-x64-tar",
            (TargetOs::Linux, TargetArch::Aarch64) => "linux-arm64",
            (TargetOs::Linux, TargetArch::X86_64) => "linux-x64",
        }
    }

    pub const fn zig_index_key(self) -> &'static str {
        match (self.os, self.arch) {
            (TargetOs::Macos, TargetArch::Aarch64) => "aarch64-macos",
            (TargetOs::Macos, TargetArch::X86_64) => "x86_64-macos",
            (TargetOs::Linux, TargetArch::Aarch64) => "aarch64-linux",
            (TargetOs::Linux, TargetArch::X86_64) => "x86_64-linux",
        }
    }

    pub const fn dotnet_rid(self) -> &'static str {
        match (self.os, self.arch) {
            (TargetOs::Macos, TargetArch::Aarch64) => "osx-arm64",
            (TargetOs::Macos, TargetArch::X86_64) => "osx-x64",
            (TargetOs::Linux, TargetArch::Aarch64) => "linux-arm64",
            (TargetOs::Linux, TargetArch::X86_64) => "linux-x64",
        }
    }

    pub const fn netcoredbg_slug(self) -> Option<&'static str> {
        match (self.os, self.arch) {
            (TargetOs::Macos, TargetArch::Aarch64) => Some("osx-arm64"),
            (TargetOs::Macos, TargetArch::X86_64) => None,
            (TargetOs::Linux, TargetArch::Aarch64) => Some("linux-arm64"),
            (TargetOs::Linux, TargetArch::X86_64) => Some("linux-amd64"),
        }
    }
}

/// First-class supported language toolchain ecosystems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EcosystemKind {
    Java,
    Kotlin,
    Go,
    Rust,
    Zig,
    Cpp,
    Dotnet,
    Node,
    Python,
    Shell,
    Json,
    Ios,
    Android,
    Flutter,
}

impl EcosystemKind {
    pub const ALL: [Self; 14] = [
        Self::Java,
        Self::Kotlin,
        Self::Go,
        Self::Rust,
        Self::Zig,
        Self::Cpp,
        Self::Dotnet,
        Self::Node,
        Self::Python,
        Self::Shell,
        Self::Json,
        Self::Ios,
        Self::Android,
        Self::Flutter,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "java" | "jdk" => Some(Self::Java),
            "kotlin" | "kt" | "kts" | "kotlinc" => Some(Self::Kotlin),
            "go" | "golang" => Some(Self::Go),
            "rust" | "cargo" => Some(Self::Rust),
            "zig" | "zls" => Some(Self::Zig),
            "cpp" | "c" | "c++" | "cxx" | "clang" | "clangd" | "gcc" | "llvm" => Some(Self::Cpp),
            "dotnet" | "csharp" | "fsharp" | "cs" | "fs" | "c#" | "f#" => Some(Self::Dotnet),
            "node" | "nodejs" | "javascript" | "typescript" | "js" | "ts" => Some(Self::Node),
            "python" | "py" | "uv" => Some(Self::Python),
            "shell" | "bash" | "sh" | "zsh" => Some(Self::Shell),
            "json" | "jsonc" | "jsonl" => Some(Self::Json),
            "ios" | "xcode" | "swift" => Some(Self::Ios),
            "android" | "android_sdk" => Some(Self::Android),
            "flutter" | "dart" => Some(Self::Flutter),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Java => "java",
            Self::Kotlin => "kotlin",
            Self::Go => "go",
            Self::Rust => "rust",
            Self::Zig => "zig",
            Self::Cpp => "cpp",
            Self::Dotnet => "dotnet",
            Self::Node => "node",
            Self::Python => "python",
            Self::Shell => "shell",
            Self::Json => "json",
            Self::Ios => "ios",
            Self::Android => "android",
            Self::Flutter => "flutter",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Java => "Java (Temurin JDK)",
            Self::Kotlin => "Kotlin (kotlinc / JVM)",
            Self::Go => "Go",
            Self::Rust => "Rust",
            Self::Zig => "Zig",
            Self::Cpp => "C / C++ (Clang / GCC)",
            Self::Dotnet => ".NET SDK (C# / F#)",
            Self::Node => "Node.js (JS / TS)",
            Self::Python => "Python (uv)",
            Self::Shell => "Shell (Bash / Zsh)",
            Self::Json => "JSON / JSONC / JSONL",
            Self::Ios => "iOS / Xcode",
            Self::Android => "Android SDK",
            Self::Flutter => "Flutter / Dart",
        }
    }

    pub const fn lsp_name(self) -> &'static str {
        match self {
            Self::Java => "jdtls",
            Self::Kotlin => "kotlin-lsp",
            Self::Go => "gopls",
            Self::Rust => "rust-analyzer",
            Self::Zig => "zls",
            Self::Cpp => "clangd",
            Self::Dotnet => "csharp-ls",
            Self::Node => "typescript-language-server",
            Self::Python => "pyright",
            Self::Shell => "bash-language-server",
            Self::Json => "vscode-json-language-server",
            Self::Ios => "sourcekit-lsp",
            Self::Android => "kotlin-language-server",
            Self::Flutter => "dart",
        }
    }

    pub const fn dap_name(self) -> &'static str {
        match self {
            Self::Java => "java-debug",
            Self::Kotlin => "java-debug",
            Self::Go => "dlv",
            Self::Rust => "codelldb",
            Self::Zig => "codelldb",
            Self::Cpp => "codelldb",
            Self::Dotnet => "netcoredbg",
            Self::Node => "js-debug",
            Self::Python => "debugpy",
            Self::Shell => "bashdb",
            Self::Json => "jq",
            Self::Ios => "lldb-dap",
            Self::Android => "adb",
            Self::Flutter => "flutter",
        }
    }

    pub const fn default_sdk_version(self) -> &'static str {
        match self {
            Self::Java => "21",
            Self::Kotlin => "2.1.20",
            Self::Go => "1.24.2",
            Self::Rust => "stable",
            Self::Zig => "0.16.0",
            Self::Cpp => "23.1.5",
            Self::Dotnet => "10.0.404",
            Self::Node => "22.14.0",
            Self::Python => "3.13",
            Self::Shell => "3.10.0",
            Self::Json => "1.7.1",
            Self::Ios => "xcode",
            Self::Android => "sdk",
            Self::Flutter => "stable",
        }
    }
}

/// Downloadable architecture-matched SDK descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogSdkEntry {
    pub version: String,
    pub label: String,
    pub lts: bool,
    pub os: String,
    pub arch: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

impl From<crate::types::IdeEcosystemKind> for EcosystemKind {
    fn from(k: crate::types::IdeEcosystemKind) -> Self {
        match k {
            crate::types::IdeEcosystemKind::Java => Self::Java,
            crate::types::IdeEcosystemKind::Kotlin => Self::Kotlin,
            crate::types::IdeEcosystemKind::Go => Self::Go,
            crate::types::IdeEcosystemKind::Rust => Self::Rust,
            crate::types::IdeEcosystemKind::Zig => Self::Zig,
            crate::types::IdeEcosystemKind::Cpp => Self::Cpp,
            crate::types::IdeEcosystemKind::Dotnet => Self::Dotnet,
            crate::types::IdeEcosystemKind::Node => Self::Node,
            crate::types::IdeEcosystemKind::Python => Self::Python,
            crate::types::IdeEcosystemKind::Shell => Self::Shell,
            crate::types::IdeEcosystemKind::Json => Self::Json,
            crate::types::IdeEcosystemKind::Ios => Self::Ios,
            crate::types::IdeEcosystemKind::Android => Self::Android,
            crate::types::IdeEcosystemKind::Flutter => Self::Flutter,
        }
    }
}

impl From<EcosystemKind> for crate::types::IdeEcosystemKind {
    fn from(k: EcosystemKind) -> Self {
        match k {
            EcosystemKind::Java => Self::Java,
            EcosystemKind::Kotlin => Self::Kotlin,
            EcosystemKind::Go => Self::Go,
            EcosystemKind::Rust => Self::Rust,
            EcosystemKind::Zig => Self::Zig,
            EcosystemKind::Cpp => Self::Cpp,
            EcosystemKind::Dotnet => Self::Dotnet,
            EcosystemKind::Node => Self::Node,
            EcosystemKind::Python => Self::Python,
            EcosystemKind::Shell => Self::Shell,
            EcosystemKind::Json => Self::Json,
            EcosystemKind::Ios => Self::Ios,
            EcosystemKind::Android => Self::Android,
            EcosystemKind::Flutter => Self::Flutter,
        }
    }
}

impl From<CatalogSdkEntry> for crate::types::IdeDownloadableVersion {
    fn from(e: CatalogSdkEntry) -> Self {
        Self {
            version: e.version,
            label: e.label,
            lts: e.lts,
            os: e.os,
            arch: e.arch,
            url: e.url,
            size_hint: e.size_hint,
            sha256: e.sha256,
        }
    }
}

/// Validate that a version identifier contains only safe version characters
/// (never path traversal, leading `-` CLI flags, or shell metacharacters).
pub fn is_safe_version_token(version: &str) -> bool {
    let v = version.trim();
    !v.is_empty()
        && v.len() <= 64
        && !v.starts_with('-')
        && !v.contains("..")
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

pub fn temurin_jdk_tarball_url(feature_version: u32, platform: TargetPlatform) -> String {
    format!(
        "https://api.adoptium.net/v3/binary/latest/{feature_version}/ga/{}/{}/jdk/hotspot/normal/eclipse?project=jdk",
        platform.os.adoptium_os(),
        platform.arch.adoptium_arch()
    )
}

pub fn go_tarball_url(version: &str, platform: TargetPlatform) -> String {
    let bare = version.trim().trim_start_matches("go");
    format!(
        "https://go.dev/dl/go{bare}.{}-{}.tar.gz",
        platform.os.go_os(),
        platform.arch.go_arch()
    )
}

pub fn rustup_init_url(platform: TargetPlatform) -> String {
    format!(
        "https://static.rust-lang.org/rustup/dist/{}/rustup-init",
        platform.rust_triple()
    )
}

pub fn rust_analyzer_gz_url(platform: TargetPlatform) -> String {
    format!(
        "https://github.com/rust-lang/rust-analyzer/releases/latest/download/rust-analyzer-{}.gz",
        platform.rust_triple()
    )
}

/// CodeLLDB Otto installs. Releases before 1.12.2 crash in their bundled
/// liblldb on binaries from Xcode 27 (see [`CODELLDB_MIN_WORKING`]).
pub const CODELLDB_VERSION: &str = "1.12.3";

/// The oldest CodeLLDB that debugs a program built by Xcode 27: 1.11.4 dies
/// with SIGBUS in `ObjectFileMachO::ParseSymtab`, 1.11.8 – 1.12.1 with SIGILL
/// at the first stop.
pub const CODELLDB_MIN_WORKING: (u32, u32, u32) = (1, 12, 2);

pub fn codelldb_vsix_url(platform: TargetPlatform) -> String {
    format!(
        "https://github.com/vadimcn/codelldb/releases/download/v{CODELLDB_VERSION}/codelldb-{}.vsix",
        platform.codelldb_slug()
    )
}

/// SHA-256 of [`codelldb_vsix_url`], from the release's own asset digests
/// (`gh api repos/vadimcn/codelldb/releases/tags/v1.12.3` → `assets[].digest`).
pub const fn codelldb_vsix_sha256(platform: TargetPlatform) -> &'static str {
    match (platform.os, platform.arch) {
        (TargetOs::Macos, TargetArch::Aarch64) => {
            "2f114a990e1b368dd1dbd33c80c0e719767af2d228391ec0df0571c957f9ac91"
        }
        (TargetOs::Macos, TargetArch::X86_64) => {
            "e25cc716b94c62c07fec268ff2785d2b797245b160502baef8b9c970a0c4d8e8"
        }
        (TargetOs::Linux, TargetArch::Aarch64) => {
            "0887f67d440554617894266f80706b700907c36b95e6e49d23b95a0e05318101"
        }
        (TargetOs::Linux, TargetArch::X86_64) => {
            "1cd7f386598022b51a5b93b9ffa23e812b23f519cfe1833384ec4bef4bfd1be1"
        }
    }
}

#[cfg(test)]
mod codelldb_pin_tests {
    use super::*;

    /// Every platform installs the 1.12.3 asset of its own os / arch, checked
    /// against that asset's own digest.
    #[test]
    fn codelldb_installs_1_12_3_with_each_assets_digest() {
        let mut digests = std::collections::BTreeSet::new();
        for (os, arch, name) in [
            (TargetOs::Macos, TargetArch::Aarch64, "darwin-arm64"),
            (TargetOs::Macos, TargetArch::X86_64, "darwin-x64"),
            (TargetOs::Linux, TargetArch::Aarch64, "linux-arm64"),
            (TargetOs::Linux, TargetArch::X86_64, "linux-x64"),
        ] {
            let platform = TargetPlatform { os, arch };
            assert_eq!(
                codelldb_vsix_url(platform),
                format!(
                    "https://github.com/vadimcn/codelldb/releases/download/v1.12.3/codelldb-{name}.vsix"
                )
            );
            let sha = codelldb_vsix_sha256(platform);
            assert!(sha.len() == 64 && sha.chars().all(|c| c.is_ascii_hexdigit()));
            digests.insert(sha);
        }
        assert_eq!(digests.len(), 4);
    }
}

/// ziglang.org names the archive `zig-<arch>-<os>-<ver>` from 0.14.1 on and
/// `zig-<os>-<arch>-<ver>` before it (download/index.json).
pub fn zig_tarball_url(version: &str, platform: TargetPlatform) -> String {
    let clean = version.trim().trim_start_matches('v');
    let mut nums = clean
        .split(['.', '-', '+'])
        .map(|p| p.parse::<u32>().unwrap_or(0));
    let semver = (
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
    );
    let pair = if semver >= (0, 14, 1) {
        platform.zig_index_key().to_string()
    } else {
        format!("{}-{}", platform.os.as_str(), platform.arch.as_str())
    };
    format!("https://ziglang.org/download/{clean}/zig-{pair}-{clean}.tar.xz")
}

pub fn zls_tarball_url(version: &str, platform: TargetPlatform) -> String {
    let clean = version.trim().trim_start_matches('v');
    format!(
        "https://github.com/zigtools/zls/releases/download/{clean}/zls-{}-{}.tar.xz",
        platform.arch.as_str(),
        platform.os.as_str()
    )
}

pub use crate::toolchains::llvm_manifest::CLANGD_VERSION as CLANGD_RELEASE_VERSION;

/// The pinned `clangd/clangd` release zip for `platform` as `(url, sha256)`.
/// Upstream publishes macOS universal and Linux x86_64 zips (no Linux ARM64).
pub fn clangd_download_url(platform: TargetPlatform) -> Result<(String, &'static str), String> {
    crate::toolchains::llvm_manifest::clangd_zip(platform).ok_or_else(|| {
        "Prebuilt clangd archives are not published for Linux arm64; install clangd via your system package manager (`apt install clangd` / `dnf install clang-tools-extra`).".into()
    })
}

pub fn kotlin_compiler_zip_url(version: &str) -> String {
    let clean = version.trim().trim_start_matches('v');
    format!("https://github.com/JetBrains/kotlin/releases/download/v{clean}/kotlin-compiler-{clean}.zip")
}

/// fwcd `kotlin-language-server` (deprecated upstream): what SSH hosts still get.
pub fn kotlin_language_server_zip_url() -> String {
    "https://github.com/fwcd/kotlin-language-server/releases/latest/download/server.zip".to_string()
}

/// JetBrains' official Kotlin LSP (github.com/Kotlin/kotlin-lsp, alpha). Its GitHub release
/// has no assets: the standalone archives and their `.sha256` files are on JetBrains' CDN.
pub const KOTLIN_LSP_VERSION: &str = "271.2085.0";

/// The pinned standalone Kotlin LSP archive for `platform` as `(url, sha256)`: a zip named
/// `.sit` on macOS, a `.tar.gz` on Linux, each holding `kotlin-server-<version>/`.
pub fn kotlin_lsp_download(platform: TargetPlatform) -> (String, &'static str) {
    let (suffix, sha) = match (platform.os, platform.arch) {
        (TargetOs::Macos, TargetArch::Aarch64) => (
            "-aarch64.sit",
            "2d22388f58be6f4dfa7a8f18c1e231871164dcacc16e407559029d7232816b4a",
        ),
        (TargetOs::Macos, TargetArch::X86_64) => (
            ".sit",
            "68457ab1825331e3eac85191b7c32737cbd8993867f5a9c50dfe012c5509e8f7",
        ),
        (TargetOs::Linux, TargetArch::Aarch64) => (
            "-aarch64.tar.gz",
            "877aee612a17dab48144466282a6414ec58ab428a10b97c7e13edd9b6b3dc96e",
        ),
        (TargetOs::Linux, TargetArch::X86_64) => (
            ".tar.gz",
            "e398e799027f41749ea33faa57470307d13d40f910961858c7e30adbd778ae08",
        ),
    };
    (
        format!("https://download.jetbrains.com/language-server/kotlin-server/{KOTLIN_LSP_VERSION}/kotlin-server-{KOTLIN_LSP_VERSION}{suffix}"),
        sha,
    )
}

pub fn dotnet_sdk_tarball_url(version: &str, platform: TargetPlatform) -> String {
    let clean = version.trim().trim_start_matches('v');
    format!(
        "https://builds.dotnet.microsoft.com/dotnet/Sdk/{clean}/dotnet-sdk-{clean}-{}.tar.gz",
        platform.dotnet_rid()
    )
}

/// Verified upstream `Samsung/netcoredbg` release archive descriptor (BUG-20).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetcoredbgReleaseAsset {
    pub url: String,
    pub is_zip: bool,
}

/// Resolve the official `Samsung/netcoredbg` release archive for `platform` (BUG-20).
/// Upstream `3.2.0-1092` publishes `netcoredbg-osx-arm64.zip`,
/// `netcoredbg-linux-amd64.tar.gz`, and `netcoredbg-linux-arm64.tar.gz` (no macOS x86_64).
pub fn netcoredbg_download_asset(
    platform: TargetPlatform,
) -> Result<NetcoredbgReleaseAsset, String> {
    let Some(slug) = platform.netcoredbg_slug() else {
        return Err(format!(
            "Prebuilt Samsung/netcoredbg {NETCOREDBG_RELEASE_VERSION} archives are not published for macOS x86_64; build netcoredbg from source or install via Homebrew."
        ));
    };
    let is_zip = platform.os == TargetOs::Macos;
    let ext = if is_zip { "zip" } else { "tar.gz" };
    Ok(NetcoredbgReleaseAsset {
        url: format!(
            "https://github.com/Samsung/netcoredbg/releases/download/{NETCOREDBG_RELEASE_VERSION}/netcoredbg-{slug}.{ext}"
        ),
        is_zip,
    })
}

/// Pick the latest `csharp-ls` NuGet version compatible with the active `.NET` SDK major
/// version so `dotnet tool install` never pulls a tool requiring a newer runtime (BUG-22).
///
/// Verified NuGet target frameworks:
/// - `0.16.0` -> `net8.0`
/// - `0.20.0` -> `net9.0`
/// - `0.26.0` -> `net10.0`
/// - `0.29.0` -> `net11.0`
pub fn csharp_ls_version_for_dotnet_sdk(sdk_version: Option<&str>) -> &'static str {
    let major = sdk_version
        .map(str::trim)
        .and_then(|s| s.trim_start_matches('v').split(['.', '-', '+']).next())
        .and_then(|m| m.parse::<u32>().ok());
    match major {
        Some(0..=8) => "0.16.0",
        Some(9) => "0.20.0",
        Some(10) => "0.26.0",
        Some(11..) => "0.29.0",
        None => "0.20.0",
    }
}

/// Version slot folder name under `toolchains/dotnet/tools/` matching the active
/// `.NET` SDK major version (`net8`, `net9`, `net10`, `net11`) so installing for a
/// newer SDK never overwrites an older project's compatible `csharp-ls` (BUG-22).
pub fn dotnet_sdk_major_slot(sdk_version: Option<&str>) -> &'static str {
    let major = sdk_version
        .map(str::trim)
        .and_then(|s| s.trim_start_matches('v').split(['.', '-', '+']).next())
        .and_then(|m| m.parse::<u32>().ok());
    match major {
        Some(0..=8) => "net8",
        Some(9) => "net9",
        Some(10) => "net10",
        Some(11..) => "net11",
        None => "net9",
    }
}

pub fn node_tarball_url(version: &str, platform: TargetPlatform) -> String {
    let bare = version.trim().trim_start_matches('v');
    format!(
        "https://nodejs.org/dist/v{bare}/node-v{bare}-{}-{}.tar.gz",
        platform.os.node_os(),
        platform.arch.node_arch()
    )
}

pub fn uv_tarball_url(platform: TargetPlatform) -> String {
    format!(
        "https://github.com/astral-sh/uv/releases/latest/download/uv-{}.tar.gz",
        platform.rust_triple()
    )
}

pub fn shfmt_binary_url(version: &str, platform: TargetPlatform) -> String {
    let clean = version.trim().trim_start_matches('v');
    format!(
        "https://github.com/mvdan/sh/releases/download/v{clean}/shfmt_v{clean}_{}_{}",
        platform.os.go_os(),
        platform.arch.go_arch()
    )
}

pub fn jq_binary_url(version: &str, platform: TargetPlatform) -> String {
    let clean = version.trim().trim_start_matches("jq-");
    let slug = match (platform.os, platform.arch) {
        (TargetOs::Macos, TargetArch::Aarch64) => "macos-arm64",
        (TargetOs::Macos, TargetArch::X86_64) => "macos-amd64",
        (TargetOs::Linux, TargetArch::Aarch64) => "linux-arm64",
        (TargetOs::Linux, TargetArch::X86_64) => "linux-amd64",
    };
    format!("https://github.com/jqlang/jq/releases/download/jq-{clean}/jq-{slug}")
}

fn format_mb(bytes: u64) -> String {
    let mb = (bytes as f64) / (1024.0 * 1024.0);
    format!("{mb:.0} MB")
}

fn normalize_sha256(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    (s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase())
}

/// Curated offline/airgapped catalog tailored to `(os, arch)`.
pub fn curated_catalog(ecosystem: EcosystemKind, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
    let os = platform.os.as_str().to_string();
    let arch = platform.arch.as_str().to_string();
    match ecosystem {
        EcosystemKind::Java => [
            (25, false, "208 MB"),
            (21, true, "198 MB"),
            (17, true, "192 MB"),
            (11, true, "186 MB"),
            (8, true, "112 MB"),
        ]
        .into_iter()
        .map(|(ver, lts, sz)| CatalogSdkEntry {
            version: ver.to_string(),
            label: if lts {
                format!("Eclipse Temurin JDK {ver} LTS")
            } else {
                format!("Eclipse Temurin JDK {ver}")
            },
            lts,
            os: os.clone(),
            arch: arch.clone(),
            url: temurin_jdk_tarball_url(ver, platform),
            size_hint: Some(sz.to_string()),
            sha256: None,
        })
        .collect(),
        EcosystemKind::Go => [
            ("1.24.2", true, "73 MB"),
            ("1.24.1", true, "72 MB"),
            ("1.23.8", true, "70 MB"),
            ("1.23.7", false, "70 MB"),
            ("1.22.12", false, "67 MB"),
            ("1.21.13", false, "65 MB"),
        ]
        .into_iter()
        .map(|(ver, lts, sz)| CatalogSdkEntry {
            version: ver.to_string(),
            label: format!("Go {ver}"),
            lts,
            os: os.clone(),
            arch: arch.clone(),
            url: go_tarball_url(ver, platform),
            size_hint: Some(sz.to_string()),
            sha256: None,
        })
        .collect(),
        EcosystemKind::Rust => [
            ("stable", "Rust stable (rustup)", true),
            ("beta", "Rust beta (rustup)", false),
            ("nightly", "Rust nightly (rustup)", false),
        ]
        .into_iter()
        .map(|(ver, label, lts)| CatalogSdkEntry {
            version: ver.to_string(),
            label: label.to_string(),
            lts,
            os: os.clone(),
            arch: arch.clone(),
            url: rustup_init_url(platform),
            size_hint: Some("180 MB".to_string()),
            sha256: None,
        })
        .collect(),
        EcosystemKind::Zig => [
            ("0.16.0", true, "50 MB"),
            ("0.14.0", false, "46 MB"),
            ("0.13.0", false, "44 MB"),
        ]
        .into_iter()
        .map(|(ver, lts, sz)| CatalogSdkEntry {
            version: ver.to_string(),
            label: format!("Zig {ver}"),
            lts,
            os: os.clone(),
            arch: arch.clone(),
            url: zig_tarball_url(ver, platform),
            size_hint: Some(sz.to_string()),
            sha256: None,
        })
        .collect(),
        // Upstream LLVM release archives exceed the 1 GiB download cap (1.1-1.6 GiB) and
        // vary per platform/version; install Clang/GCC via Xcode CLT, Homebrew, or apt/dnf
        // and use 1-click installs for `clangd` (LSP) and `CodeLLDB` (DAP).
        EcosystemKind::Cpp => crate::toolchains::llvm_manifest::llvm_for(platform)
            .map(|a| CatalogSdkEntry {
                version: a.version.to_string(),
                label: format!(
                    "LLVM {} — clang, clangd, clang-format, clang-tidy{}",
                    a.version,
                    if a.os == TargetOs::Linux {
                        " (+ lldb-dap)"
                    } else {
                        ""
                    }
                ),
                lts: true,
                os: os.clone(),
                arch: arch.clone(),
                url: a.url(),
                size_hint: Some(format!(
                    "{} download · {} on disk",
                    crate::toolchains::llvm_manifest::mb(a.bytes),
                    crate::toolchains::llvm_manifest::mb(a.installed_bytes)
                )),
                sha256: Some(a.sha256.to_string()),
            })
            .into_iter()
            .collect(),
        EcosystemKind::Kotlin => [("2.1.20", true, "76 MB"), ("2.0.21", false, "74 MB")]
            .into_iter()
            .map(|(ver, lts, sz)| CatalogSdkEntry {
                version: ver.to_string(),
                label: format!("Kotlin Compiler {ver}"),
                lts,
                os: os.clone(),
                arch: arch.clone(),
                url: kotlin_compiler_zip_url(ver),
                size_hint: Some(sz.to_string()),
                sha256: None,
            })
            .collect(),
        EcosystemKind::Dotnet => [
            // .NET 8 and 9 are end of life (releases-index.json, 2026-11).
            ("10.0.404", ".NET SDK 10.0.404 (LTS)", true, "234 MB"),
            ("11.0.100", ".NET SDK 11.0.100 (STS)", false, "201 MB"),
        ]
        .into_iter()
        .map(|(ver, label, lts, sz)| CatalogSdkEntry {
            version: ver.to_string(),
            label: label.to_string(),
            lts,
            os: os.clone(),
            arch: arch.clone(),
            url: dotnet_sdk_tarball_url(ver, platform),
            size_hint: Some(sz.to_string()),
            sha256: None,
        })
        .collect(),
        EcosystemKind::Node => [
            ("24.0.0", "Node.js 24.0.0 (Current)", false, "44 MB"),
            ("22.14.0", "Node.js 22.14.0 LTS (Jod)", true, "42 MB"),
            ("20.19.0", "Node.js 20.19.0 LTS (Iron)", true, "40 MB"),
            ("18.20.7", "Node.js 18.20.7 LTS (Hydrogen)", true, "39 MB"),
        ]
        .into_iter()
        .map(|(ver, label, lts, sz)| CatalogSdkEntry {
            version: ver.to_string(),
            label: label.to_string(),
            lts,
            os: os.clone(),
            arch: arch.clone(),
            url: node_tarball_url(ver, platform),
            size_hint: Some(sz.to_string()),
            sha256: None,
        })
        .collect(),
        EcosystemKind::Python => [
            ("3.13", "Python 3.13 (Astral uv managed)", true, "34 MB"),
            ("3.12", "Python 3.12 (Astral uv managed)", true, "32 MB"),
            ("3.11", "Python 3.11 (Astral uv managed)", false, "31 MB"),
            ("3.10", "Python 3.10 (Astral uv managed)", false, "30 MB"),
        ]
        .into_iter()
        .map(|(ver, label, lts, sz)| CatalogSdkEntry {
            version: ver.to_string(),
            label: label.to_string(),
            lts,
            os: os.clone(),
            arch: arch.clone(),
            url: uv_tarball_url(platform),
            size_hint: Some(sz.to_string()),
            sha256: None,
        })
        .collect(),
        EcosystemKind::Shell => vec![CatalogSdkEntry {
            version: "3.10.0".to_string(),
            label: "shfmt 3.10.0 (Shell formatter & parser)".to_string(),
            lts: true,
            os,
            arch,
            url: shfmt_binary_url("3.10.0", platform),
            size_hint: Some("4 MB".to_string()),
            sha256: None,
        }],
        EcosystemKind::Json => vec![CatalogSdkEntry {
            version: "1.7.1".to_string(),
            label: "jq 1.7.1 (JSON / JSONL processor)".to_string(),
            lts: true,
            os,
            arch,
            url: jq_binary_url("1.7.1", platform),
            size_hint: Some("3 MB".to_string()),
            sha256: None,
        }],
        EcosystemKind::Ios | EcosystemKind::Android | EcosystemKind::Flutter => Vec::new(),
    }
}

/// Resolve the exact download entry for `(ecosystem, requested_version, platform)`,
/// accepting either an exact catalog match or a safe explicit version string.
pub fn resolve_sdk_download(
    ecosystem: EcosystemKind,
    requested_version: Option<&str>,
    platform: TargetPlatform,
    catalog: &[CatalogSdkEntry],
) -> Result<CatalogSdkEntry, String> {
    let ver = requested_version
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ecosystem.default_sdk_version());
    if !is_safe_version_token(ver) {
        return Err(format!("invalid toolchain version '{ver}'"));
    }
    if let Some(hit) = catalog.iter().find(|e| {
        e.version == ver
            || e.version.trim_start_matches('v') == ver.trim_start_matches('v')
            || e.version.trim_start_matches("go") == ver.trim_start_matches("go")
    }) {
        return Ok(hit.clone());
    }
    // Also support prefix match for major/minor tracks like "22" -> "22.14.0" or "1.24" -> "1.24.2".
    if let Some(hit) = catalog
        .iter()
        .find(|e| e.version.starts_with(&format!("{ver}.")))
    {
        return Ok(hit.clone());
    }

    let os = platform.os.as_str().to_string();
    let arch = platform.arch.as_str().to_string();
    match ecosystem {
        EcosystemKind::Java => {
            let feature: u32 = ver
                .split('.')
                .next()
                .and_then(|s| s.parse().ok())
                .filter(|&n| (8..=30).contains(&n))
                .ok_or_else(|| format!("unsupported Java feature version '{ver}'"))?;
            Ok(CatalogSdkEntry {
                version: feature.to_string(),
                label: format!("Eclipse Temurin JDK {feature}"),
                lts: matches!(feature, 8 | 11 | 17 | 21 | 25),
                os,
                arch,
                url: temurin_jdk_tarball_url(feature, platform),
                size_hint: None,
                sha256: None,
            })
        }
        EcosystemKind::Go => {
            let clean = ver.trim_start_matches("go").to_string();
            Ok(CatalogSdkEntry {
                version: clean.clone(),
                label: format!("Go {clean}"),
                lts: true,
                os,
                arch,
                url: go_tarball_url(&clean, platform),
                size_hint: None,
                sha256: None,
            })
        }
        EcosystemKind::Rust => Ok(CatalogSdkEntry {
            version: ver.to_string(),
            label: format!("Rust {ver} (rustup)"),
            lts: ver == "stable",
            os,
            arch,
            url: rustup_init_url(platform),
            size_hint: None,
            sha256: None,
        }),
        EcosystemKind::Zig => {
            let clean = ver.trim_start_matches('v').to_string();
            Ok(CatalogSdkEntry {
                version: clean.clone(),
                label: format!("Zig {clean}"),
                lts: true,
                os,
                arch,
                url: zig_tarball_url(&clean, platform),
                size_hint: None,
                sha256: None,
            })
        }
        EcosystemKind::Cpp => Err(match crate::toolchains::llvm_manifest::llvm_for(platform) {
            Some(a) => format!(
                "Only LLVM {} is available as a managed download for {os}/{arch}. Install other versions with your package manager and add them with Add local toolchain.",
                a.version
            ),
            None => format!(
                "No managed LLVM build is published for {os}/{arch}. Install clang with your package manager and add it with Add local toolchain."
            ),
        }),
        EcosystemKind::Kotlin => {
            let clean = ver.trim_start_matches('v').to_string();
            Ok(CatalogSdkEntry {
                version: clean.clone(),
                label: format!("Kotlin Compiler {clean}"),
                lts: true,
                os,
                arch,
                url: kotlin_compiler_zip_url(&clean),
                size_hint: None,
                sha256: None,
            })
        }
        EcosystemKind::Dotnet => {
            let clean = ver.trim_start_matches('v').to_string();
            Ok(CatalogSdkEntry {
                version: clean.clone(),
                label: format!(".NET SDK {clean}"),
                lts: clean.starts_with("8.") || clean.starts_with("10."),
                os,
                arch,
                url: dotnet_sdk_tarball_url(&clean, platform),
                size_hint: Some("210 MB".to_string()),
                sha256: None,
            })
        }
        EcosystemKind::Node => {
            let clean = ver.trim_start_matches('v').to_string();
            Ok(CatalogSdkEntry {
                version: clean.clone(),
                label: format!("Node.js {clean}"),
                lts: clean.starts_with("18.")
                    || clean.starts_with("20.")
                    || clean.starts_with("22.")
                    || clean.starts_with("24."),
                os,
                arch,
                url: node_tarball_url(&clean, platform),
                size_hint: None,
                sha256: None,
            })
        }
        EcosystemKind::Python => Ok(CatalogSdkEntry {
            version: ver.to_string(),
            label: format!("Python {ver} (Astral uv managed)"),
            lts: true,
            os,
            arch,
            url: uv_tarball_url(platform),
            size_hint: None,
            sha256: None,
        }),
        EcosystemKind::Shell => {
            let clean = ver.trim_start_matches('v').to_string();
            Ok(CatalogSdkEntry {
                version: clean.clone(),
                label: format!("shfmt {clean}"),
                lts: true,
                os,
                arch,
                url: shfmt_binary_url(&clean, platform),
                size_hint: Some("4 MB".to_string()),
                sha256: None,
            })
        }
        EcosystemKind::Json => {
            let clean = ver.trim_start_matches("jq-").to_string();
            Ok(CatalogSdkEntry {
                version: clean.clone(),
                label: format!("jq {clean}"),
                lts: true,
                os,
                arch,
                url: jq_binary_url(&clean, platform),
                size_hint: Some("3 MB".to_string()),
                sha256: None,
            })
        }
        EcosystemKind::Ios => Err(
            "Xcode / iOS Simulator is installed from the Mac App Store (not downloadable as a tarball)".into(),
        ),
        EcosystemKind::Android => Err(
            "Android SDK is installed via Android Studio or Homebrew (`android-commandlinetools`)".into(),
        ),
        EcosystemKind::Flutter => Err(
            "Flutter SDK is installed via https://docs.flutter.dev or `brew install --cask flutter`".into(),
        ),
    }
}

// ── Live Vendor Metadata JSON Parsers ────────────────────────────────────────

pub fn parse_adoptium_release_json(
    feature_version: u32,
    raw: &str,
    platform: TargetPlatform,
) -> Option<CatalogSdkEntry> {
    let arr: serde_json::Value = serde_json::from_str(raw).ok()?;
    let first = arr.as_array()?.first()?;
    let semver = first
        .pointer("/version_data/semver")
        .and_then(|v| v.as_str())
        .or_else(|| first.get("release_name").and_then(|v| v.as_str()))?;
    let pkg = first.pointer("/binaries/0/package")?;
    let link = pkg
        .get("link")
        .and_then(|v| v.as_str())
        .filter(|u| u.starts_with("https://"))?;
    let size_hint = pkg.get("size").and_then(|v| v.as_u64()).map(format_mb);
    let sha256 = normalize_sha256(pkg.get("checksum").and_then(|v| v.as_str()));
    let lts = matches!(feature_version, 8 | 11 | 17 | 21);
    Some(CatalogSdkEntry {
        version: feature_version.to_string(),
        label: if lts {
            format!("Eclipse Temurin JDK {feature_version} LTS ({semver})")
        } else {
            format!("Eclipse Temurin JDK {feature_version} ({semver})")
        },
        lts,
        os: platform.os.as_str().to_string(),
        arch: platform.arch.as_str().to_string(),
        url: link.to_string(),
        size_hint,
        sha256,
    })
}

pub fn parse_go_dl_json(raw: &str, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
    let Ok(releases) = serde_json::from_str::<Vec<serde_json::Value>>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for rel in releases {
        if rel.get("stable").and_then(|v| v.as_bool()) == Some(false) {
            continue;
        }
        let Some(ver_raw) = rel.get("version").and_then(|v| v.as_str()) else {
            continue;
        };
        let clean_ver = ver_raw.trim_start_matches("go");
        if !is_safe_version_token(clean_ver) {
            continue;
        }
        let Some(files) = rel.get("files").and_then(|v| v.as_array()) else {
            continue;
        };
        for f in files {
            let matches_os = f.get("os").and_then(|v| v.as_str()) == Some(platform.os.go_os());
            let matches_arch =
                f.get("arch").and_then(|v| v.as_str()) == Some(platform.arch.go_arch());
            let is_archive = f.get("kind").and_then(|v| v.as_str()) == Some("archive");
            if matches_os && matches_arch && is_archive {
                if let Some(filename) = f.get("filename").and_then(|v| v.as_str()) {
                    let size_hint = f.get("size").and_then(|v| v.as_u64()).map(format_mb);
                    let sha256 = normalize_sha256(f.get("sha256").and_then(|v| v.as_str()));
                    out.push(CatalogSdkEntry {
                        version: clean_ver.to_string(),
                        label: format!("Go {clean_ver}"),
                        lts: out.len() < 2,
                        os: platform.os.as_str().to_string(),
                        arch: platform.arch.as_str().to_string(),
                        url: format!("https://go.dev/dl/{filename}"),
                        size_hint,
                        sha256,
                    });
                    break;
                }
            }
        }
        if out.len() >= MAX_GO_CATALOG_VERSIONS {
            break;
        }
    }
    out
}

pub fn parse_rust_channel_toml(raw: &str, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
    let mut stable_ver: Option<String> = None;
    let mut in_pkg_rust = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_pkg_rust = trimmed == "[pkg.rust]";
            continue;
        }
        if in_pkg_rust && trimmed.starts_with("version") {
            if let Some((_, rhs)) = trimmed.split_once('=') {
                let unquoted = rhs.trim().trim_matches('"');
                if let Some(num) = unquoted.split_whitespace().next() {
                    if is_safe_version_token(num) {
                        stable_ver = Some(num.to_string());
                        break;
                    }
                }
            }
        }
    }
    let mut entries = curated_catalog(EcosystemKind::Rust, platform);
    if let Some(v) = stable_ver {
        if let Some(first) = entries.first_mut() {
            first.label = format!("Rust stable ({v} via rustup)");
        }
    }
    entries
}

pub fn parse_node_dist_json(raw: &str, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
    let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(raw) else {
        return Vec::new();
    };
    let wanted_majors = ["24", "22", "20", "18"];
    let file_token = platform.node_dist_file_token();
    let mut out = Vec::new();
    for major in wanted_majors {
        let prefix = format!("v{major}.");
        for item in &items {
            let Some(ver_raw) = item.get("version").and_then(|v| v.as_str()) else {
                continue;
            };
            if !ver_raw.starts_with(&prefix) {
                continue;
            }
            let has_file = item
                .get("files")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(file_token)));
            if !has_file {
                continue;
            }
            let clean = ver_raw.trim_start_matches('v');
            if !is_safe_version_token(clean) {
                continue;
            }
            let lts_val = item.get("lts");
            let lts_name = lts_val.and_then(|v| v.as_str());
            let is_lts = lts_name.is_some() || lts_val.and_then(|v| v.as_bool()) == Some(true);
            let label = match lts_name {
                Some(codename) => format!("Node.js {clean} LTS ({codename})"),
                None if is_lts => format!("Node.js {clean} LTS"),
                None => format!("Node.js {clean} (Current)"),
            };
            out.push(CatalogSdkEntry {
                version: clean.to_string(),
                label,
                lts: is_lts,
                os: platform.os.as_str().to_string(),
                arch: platform.arch.as_str().to_string(),
                url: node_tarball_url(clean, platform),
                size_hint: Some("42 MB".to_string()),
                sha256: None,
            });
            break;
        }
    }
    out
}

pub fn parse_uv_release_json(raw: &str, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
    let mut entries = curated_catalog(EcosystemKind::Python, platform);
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return entries;
    };
    if let Some(tag) = val.get("tag_name").and_then(|v| v.as_str()) {
        let clean = tag.trim_start_matches('v');
        if is_safe_version_token(clean) {
            for e in &mut entries {
                e.label = format!("Python {} (Astral uv {clean})", e.version);
            }
        }
    }
    let expected_asset = format!("uv-{}.tar.gz", platform.rust_triple());
    if let Some(assets) = val.get("assets").and_then(|v| v.as_array()) {
        for asset in assets {
            if asset.get("name").and_then(|v| v.as_str()) != Some(expected_asset.as_str()) {
                continue;
            }
            let asset_url = asset
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .filter(|u| u.starts_with("https://github.com/astral-sh/uv/releases/download/"))
                .map(str::to_string);
            let asset_sha = asset
                .get("digest")
                .and_then(|v| v.as_str())
                .and_then(|d| d.strip_prefix("sha256:").or(Some(d)))
                .and_then(|hex_str| normalize_sha256(Some(hex_str)));
            for e in &mut entries {
                if let Some(ref url) = asset_url {
                    e.url = url.clone();
                }
                if asset_sha.is_some() {
                    e.sha256 = asset_sha.clone();
                }
            }
            break;
        }
    }
    entries
}

pub fn parse_zig_index_json(raw: &str, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
    let Ok(serde_json::Value::Object(root)) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let key = platform.zig_index_key();
    let mut entries: Vec<(bool, (u32, u32, u32), CatalogSdkEntry)> = Vec::new();
    for (ver_key, meta) in root {
        let is_master = ver_key == "master";
        let resolved_ver = if is_master {
            meta.get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("master")
                .to_string()
        } else {
            ver_key.clone()
        };
        if !is_safe_version_token(&resolved_ver) {
            continue;
        }
        let Some(target_obj) = meta.get(key) else {
            continue;
        };
        let Some(url) = target_obj
            .get("tarball")
            .and_then(|v| v.as_str())
            .filter(|u| u.starts_with("https://"))
        else {
            continue;
        };
        let sha256 = normalize_sha256(target_obj.get("shasum").and_then(|v| v.as_str()));
        let size_hint = target_obj
            .get("size")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .or_else(|| v.as_u64())
            })
            .map(format_mb);
        let mut nums = resolved_ver
            .split(['.', '-', '+'])
            .filter_map(|p| p.parse::<u32>().ok());
        let semver = (
            nums.next().unwrap_or(0),
            nums.next().unwrap_or(0),
            nums.next().unwrap_or(0),
        );
        let label = if is_master {
            format!("Zig master ({resolved_ver})")
        } else {
            format!("Zig {resolved_ver}")
        };
        entries.push((
            is_master,
            semver,
            CatalogSdkEntry {
                version: resolved_ver,
                label,
                lts: false,
                os: platform.os.as_str().to_string(),
                arch: platform.arch.as_str().to_string(),
                url: url.to_string(),
                size_hint,
                sha256,
            },
        ));
    }
    // Stable releases newest-first, master at the end.
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
    let mut out: Vec<CatalogSdkEntry> = entries.into_iter().take(12).map(|(_, _, e)| e).collect();
    if let Some(first_stable) = out.iter_mut().find(|e| !e.label.starts_with("Zig master")) {
        first_stable.lts = true;
    }
    out
}

pub fn parse_dotnet_releases_index_json(
    raw: &str,
    platform: TargetPlatform,
) -> Vec<CatalogSdkEntry> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Some(channels) = val.get("releases-index").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ch in channels {
        let phase = ch
            .get("support-phase")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !matches!(phase, "active" | "maintenance") {
            continue;
        }
        let Some(sdk_ver) = ch
            .get("latest-sdk")
            .and_then(|v| v.as_str())
            .filter(|s| is_safe_version_token(s))
        else {
            continue;
        };
        let release_type = ch
            .get("release-type")
            .and_then(|v| v.as_str())
            .unwrap_or("sts");
        let is_lts = release_type.eq_ignore_ascii_case("lts");
        let tag = if is_lts { "LTS" } else { "STS" };
        out.push(CatalogSdkEntry {
            version: sdk_ver.to_string(),
            label: format!(".NET SDK {sdk_ver} ({tag})"),
            lts: is_lts,
            os: platform.os.as_str().to_string(),
            arch: platform.arch.as_str().to_string(),
            url: dotnet_sdk_tarball_url(sdk_ver, platform),
            size_hint: Some("210 MB".to_string()),
            sha256: None,
        });
        if out.len() >= 6 {
            break;
        }
    }
    out
}

/// Official ZLS release artifact returned by `releases.zigtools.org/v1/zls/select-version`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZlsReleaseAsset {
    pub version: String,
    pub url: String,
    pub sha256: String,
}

/// Parse `https://releases.zigtools.org/v1/zls/select-version` JSON for `platform`,
/// requiring both an HTTPS tarball URL and a valid 64-hex SHA-256 digest (`shasum`).
pub fn parse_zls_select_version_json(
    raw: &str,
    platform: TargetPlatform,
) -> Option<ZlsReleaseAsset> {
    let root: serde_json::Value = serde_json::from_str(raw).ok()?;
    let version = root
        .get("version")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| is_safe_version_token(v))?
        .to_string();
    let target_obj = root.get(platform.zig_index_key())?;
    let url = target_obj
        .get("tarball")
        .and_then(|v| v.as_str())
        .filter(|u| u.starts_with("https://"))?
        .to_string();
    let sha256 = normalize_sha256(target_obj.get("shasum").and_then(|v| v.as_str()))?;
    Some(ZlsReleaseAsset {
        version,
        url,
        sha256,
    })
}

// ── Live + Cached Catalog Client ─────────────────────────────────────────────

struct CachedPlatformCatalog {
    fetched_at: Instant,
    by_ecosystem: HashMap<EcosystemKind, Vec<CatalogSdkEntry>>,
}

/// Fetches live architecture-matched catalogs over HTTPS with a 15-minute
/// per-platform cache and zero-HTTPS curated fallback for instant IDE loads.
pub struct CatalogClient {
    http: reqwest::Client,
    cache: Mutex<HashMap<TargetPlatform, CachedPlatformCatalog>>,
    /// Network requests started (tests assert a path makes none).
    requests: std::sync::atomic::AtomicUsize,
}

impl Default for CatalogClient {
    fn default() -> Self {
        Self::new()
    }
}

impl CatalogClient {
    pub fn new() -> Self {
        let http = otto_netguard::guarded_client_builder()
            .https_only(true)
            .user_agent("otto-ide/0.2")
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .timeout(HTTP_READ_TIMEOUT)
            .build()
            .expect("build netguard-protected catalog HTTP client");
        Self {
            http,
            cache: Mutex::new(HashMap::new()),
            requests: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// How many network requests this client has started.
    #[doc(hidden)]
    pub fn request_count(&self) -> usize {
        self.requests.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[doc(hidden)]
    pub fn seed_cached_entry(
        &self,
        platform: TargetPlatform,
        eco: EcosystemKind,
        entry: CatalogSdkEntry,
    ) {
        if let Ok(mut guard) = self.cache.lock() {
            let slot = guard
                .entry(platform)
                .or_insert_with(|| CachedPlatformCatalog {
                    fetched_at: Instant::now(),
                    by_ecosystem: EcosystemKind::ALL
                        .into_iter()
                        .map(|k| (k, curated_catalog(k, platform)))
                        .collect(),
                });
            slot.fetched_at = Instant::now();
            slot.by_ecosystem.entry(eco).or_default().insert(0, entry);
        }
    }

    fn offline_mode() -> bool {
        otto_core::e2e::isolated()
            || std::env::var("OTTO_IDE_OFFLINE_CATALOG")
                .is_ok_and(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))
    }

    /// Return warm cached live entries if already fetched within `CACHE_TTL`,
    /// otherwise return the zero-HTTPS curated catalog immediately (`<0.1ms`).
    pub fn cached_or_curated(
        &self,
        platform: TargetPlatform,
    ) -> HashMap<EcosystemKind, Vec<CatalogSdkEntry>> {
        if let Ok(guard) = self.cache.lock() {
            if let Some(hit) = guard.get(&platform) {
                if hit.fetched_at.elapsed() < CACHE_TTL {
                    return hit.by_ecosystem.clone();
                }
            }
        }
        EcosystemKind::ALL
            .into_iter()
            .map(|eco| (eco, curated_catalog(eco, platform)))
            .collect()
    }

    pub async fn fetch_all(
        &self,
        platform: TargetPlatform,
    ) -> HashMap<EcosystemKind, Vec<CatalogSdkEntry>> {
        if Self::offline_mode() {
            return self.cached_or_curated(platform);
        }
        if let Ok(guard) = self.cache.lock() {
            if let Some(hit) = guard.get(&platform) {
                if hit.fetched_at.elapsed() < CACHE_TTL {
                    return hit.by_ecosystem.clone();
                }
            }
        }

        let (java, go, rust, zig, dotnet, node, python) = tokio::join!(
            self.fetch_java(platform),
            self.fetch_go(platform),
            self.fetch_rust(platform),
            self.fetch_zig(platform),
            self.fetch_dotnet(platform),
            self.fetch_node(platform),
            self.fetch_python(platform),
        );
        let mut map = HashMap::with_capacity(14);
        map.insert(EcosystemKind::Java, java);
        map.insert(
            EcosystemKind::Kotlin,
            curated_catalog(EcosystemKind::Kotlin, platform),
        );
        map.insert(EcosystemKind::Go, go);
        map.insert(EcosystemKind::Rust, rust);
        map.insert(EcosystemKind::Zig, zig);
        map.insert(
            EcosystemKind::Cpp,
            curated_catalog(EcosystemKind::Cpp, platform),
        );
        map.insert(EcosystemKind::Dotnet, dotnet);
        map.insert(EcosystemKind::Node, node);
        map.insert(EcosystemKind::Python, python);
        map.insert(
            EcosystemKind::Shell,
            curated_catalog(EcosystemKind::Shell, platform),
        );
        map.insert(
            EcosystemKind::Json,
            curated_catalog(EcosystemKind::Json, platform),
        );
        map.insert(EcosystemKind::Ios, Vec::new());
        map.insert(EcosystemKind::Android, Vec::new());
        map.insert(EcosystemKind::Flutter, Vec::new());

        if let Ok(mut guard) = self.cache.lock() {
            guard.insert(
                platform,
                CachedPlatformCatalog {
                    fetched_at: Instant::now(),
                    by_ecosystem: map.clone(),
                },
            );
        }
        map
    }

    async fn get_text(&self, url: &str) -> Option<String> {
        self.requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        otto_netguard::check_url(url).await.ok()?;
        let resp = self.http.get(url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.text().await.ok()
    }

    async fn fetch_java(&self, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
        let os = platform.os.adoptium_os();
        let arch = platform.arch.adoptium_arch();
        let url_for = |ver: u32| {
            format!(
                "https://api.adoptium.net/v3/assets/feature_releases/{ver}/ga?architecture={arch}&image_type=jdk&jvm_impl=hotspot&os={os}&page_size=1&project=jdk&vendor=eclipse"
            )
        };
        let (u25, u21, u17, u11, u8) = (
            url_for(25),
            url_for(21),
            url_for(17),
            url_for(11),
            url_for(8),
        );
        let (r25, r21, r17, r11, r8) = tokio::join!(
            self.get_text(&u25),
            self.get_text(&u21),
            self.get_text(&u17),
            self.get_text(&u11),
            self.get_text(&u8),
        );
        let fallback = curated_catalog(EcosystemKind::Java, platform);
        let mut out = Vec::with_capacity(5);
        for (idx, (ver, raw_opt)) in [(25, r25), (21, r21), (17, r17), (11, r11), (8, r8)]
            .into_iter()
            .enumerate()
        {
            if let Some(entry) =
                raw_opt.and_then(|t| parse_adoptium_release_json(ver, &t, platform))
            {
                out.push(entry);
            } else if let Some(fb) = fallback.get(idx) {
                out.push(fb.clone());
            }
        }
        out
    }

    async fn fetch_go(&self, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
        if let Some(raw) = self
            .get_text("https://go.dev/dl/?mode=json&include=all")
            .await
        {
            let parsed = parse_go_dl_json(&raw, platform);
            if !parsed.is_empty() {
                return parsed;
            }
        }
        curated_catalog(EcosystemKind::Go, platform)
    }

    async fn fetch_rust(&self, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
        if let Some(raw) = self
            .get_text("https://static.rust-lang.org/dist/channel-rust-stable.toml")
            .await
        {
            return parse_rust_channel_toml(&raw, platform);
        }
        curated_catalog(EcosystemKind::Rust, platform)
    }

    async fn fetch_zig(&self, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
        if let Some(raw) = self
            .get_text("https://ziglang.org/download/index.json")
            .await
        {
            let parsed = parse_zig_index_json(&raw, platform);
            if !parsed.is_empty() {
                return parsed;
            }
        }
        curated_catalog(EcosystemKind::Zig, platform)
    }

    async fn fetch_dotnet(&self, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
        if let Some(raw) = self
            .get_text(
                "https://dotnetcli.blob.core.windows.net/dotnet/release-metadata/releases-index.json",
            )
            .await
        {
            let parsed = parse_dotnet_releases_index_json(&raw, platform);
            if !parsed.is_empty() {
                return parsed;
            }
        }
        curated_catalog(EcosystemKind::Dotnet, platform)
    }

    /// Resolve the official ZLS tarball URL + SHA-256 checksum matching `zig_version`
    /// from `releases.zigtools.org` (returns `None` offline or when upstream has no match).
    pub async fn fetch_zls_release(
        &self,
        zig_version: &str,
        platform: TargetPlatform,
    ) -> Option<ZlsReleaseAsset> {
        let ver = zig_version.trim();
        if Self::offline_mode() || !is_safe_version_token(ver) {
            return None;
        }
        let encoded = ver.replace('+', "%2B");
        let url = format!(
            "https://releases.zigtools.org/v1/zls/select-version?zig_version={encoded}&compatibility=only-runtime"
        );
        let raw = self.get_text(&url).await?;
        parse_zls_select_version_json(&raw, platform)
    }

    async fn fetch_node(&self, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
        if let Some(raw) = self.get_text("https://nodejs.org/dist/index.json").await {
            let parsed = parse_node_dist_json(&raw, platform);
            if !parsed.is_empty() {
                return parsed;
            }
        }
        curated_catalog(EcosystemKind::Node, platform)
    }

    async fn fetch_python(&self, platform: TargetPlatform) -> Vec<CatalogSdkEntry> {
        if let Some(raw) = self
            .get_text("https://api.github.com/repos/astral-sh/uv/releases/latest")
            .await
        {
            return parse_uv_release_json(&raw, platform);
        }
        curated_catalog(EcosystemKind::Python, platform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kotlin_lsp_download_is_pinned_per_platform() {
        let got: Vec<_> = ALL_PLATFORMS.map(kotlin_lsp_download).into();
        let names: Vec<_> = got
            .iter()
            .map(|(u, _)| u.rsplit('/').next().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "kotlin-server-271.2085.0-aarch64.sit",
                "kotlin-server-271.2085.0.sit",
                "kotlin-server-271.2085.0-aarch64.tar.gz",
                "kotlin-server-271.2085.0.tar.gz",
            ]
        );
        for (url, sha) in &got {
            assert!(url.starts_with(
                "https://download.jetbrains.com/language-server/kotlin-server/271.2085.0/"
            ));
            assert!(sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()));
        }
    }

    const ALL_PLATFORMS: [TargetPlatform; 4] = [
        TargetPlatform {
            os: TargetOs::Macos,
            arch: TargetArch::Aarch64,
        },
        TargetPlatform {
            os: TargetOs::Macos,
            arch: TargetArch::X86_64,
        },
        TargetPlatform {
            os: TargetOs::Linux,
            arch: TargetArch::Aarch64,
        },
        TargetPlatform {
            os: TargetOs::Linux,
            arch: TargetArch::X86_64,
        },
    ];

    #[test]
    fn uname_matrix_parses_all_supported_os_arch_combinations() {
        assert_eq!(
            TargetPlatform::from_combined_uname("Darwin arm64\n"),
            Some(ALL_PLATFORMS[0])
        );
        assert_eq!(
            TargetPlatform::from_combined_uname("Darwin x86_64"),
            Some(ALL_PLATFORMS[1])
        );
        assert_eq!(
            TargetPlatform::from_combined_uname("Linux aarch64"),
            Some(ALL_PLATFORMS[2])
        );
        assert_eq!(
            TargetPlatform::from_combined_uname("Linux x86_64"),
            Some(ALL_PLATFORMS[3])
        );
        assert_eq!(TargetPlatform::from_combined_uname("FreeBSD riscv64"), None);
    }

    #[test]
    fn curated_catalogs_cover_all_seven_ecosystems_and_four_platforms() {
        for platform in ALL_PLATFORMS {
            for eco in EcosystemKind::ALL {
                let items = curated_catalog(eco, platform);
                if matches!(
                    eco,
                    EcosystemKind::Ios | EcosystemKind::Android | EcosystemKind::Flutter
                ) {
                    assert!(
                        items.is_empty(),
                        "{eco:?} is installed via native/system packages and should not expose archive tarballs"
                    );
                    continue;
                }
                assert!(!items.is_empty(), "{eco:?} on {platform:?} empty");
                for item in &items {
                    assert_eq!(item.os, platform.os.as_str());
                    assert_eq!(item.arch, platform.arch.as_str());
                    assert!(
                        item.url.starts_with("https://"),
                        "insecure url: {}",
                        item.url
                    );
                }
            }
        }
    }

    #[test]
    fn live_metadata_parsers_extract_exact_os_arch_artifacts_and_sha256() {
        let mac_arm = ALL_PLATFORMS[0];
        let linux_x64 = ALL_PLATFORMS[3];

        let adoptium_json = r#"[{
            "release_name": "jdk-21.0.6+7",
            "version_data": { "semver": "21.0.6+7" },
            "binaries": [{
                "package": {
                    "link": "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.6/OpenJDK21U-jdk_aarch64_mac_hotspot_21.0.6_7.tar.gz",
                    "checksum": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "size": 207618048
                }
            }]
        }]"#;
        let jdk = parse_adoptium_release_json(21, adoptium_json, mac_arm).unwrap();
        assert_eq!(jdk.version, "21");
        assert!(jdk.lts);
        assert!(jdk.label.contains("21.0.6+7"));
        assert!(jdk.url.contains("aarch64_mac"));
        assert_eq!(
            jdk.sha256.as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );

        let go_json = r#"[{
            "version": "go1.24.2",
            "stable": true,
            "files": [
                {"filename": "go1.24.2.darwin-arm64.tar.gz", "os": "darwin", "arch": "arm64", "kind": "archive", "sha256": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210", "size": 73400320},
                {"filename": "go1.24.2.linux-amd64.tar.gz", "os": "linux", "arch": "amd64", "kind": "archive", "size": 75497472}
            ]
        }]"#;
        let go_mac = parse_go_dl_json(go_json, mac_arm);
        assert_eq!(go_mac.len(), 1);
        assert_eq!(go_mac[0].version, "1.24.2");
        assert_eq!(
            go_mac[0].sha256.as_deref(),
            Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210")
        );
        assert_eq!(
            go_mac[0].url,
            "https://go.dev/dl/go1.24.2.darwin-arm64.tar.gz"
        );
        let go_lin = parse_go_dl_json(go_json, linux_x64);
        assert_eq!(
            go_lin[0].url,
            "https://go.dev/dl/go1.24.2.linux-amd64.tar.gz"
        );

        let node_json = r#"[
            {"version": "v24.1.0", "lts": false, "files": ["osx-arm64-tar", "linux-x64"]},
            {"version": "v22.15.0", "lts": "Jod", "files": ["osx-arm64-tar", "linux-x64"]},
            {"version": "v20.19.1", "lts": "Iron", "files": ["osx-arm64-tar"]}
        ]"#;
        let node_mac = parse_node_dist_json(node_json, mac_arm);
        assert_eq!(node_mac.len(), 3);
        assert!(node_mac[1].lts);
        assert!(node_mac[1]
            .url
            .ends_with("node-v22.15.0-darwin-arm64.tar.gz"));
        let node_lin = parse_node_dist_json(node_json, linux_x64);
        assert_eq!(node_lin.len(), 2);
        assert!(node_lin[0].url.ends_with("node-v24.1.0-linux-x64.tar.gz"));

        let rust_toml = "[pkg.cargo]\nversion = \"0.86.0\"\n[pkg.rust]\nversion = \"1.85.1 (4eb161250 2025-03-15)\"\n";
        let rust_entries = parse_rust_channel_toml(rust_toml, mac_arm);
        assert!(rust_entries[0].label.contains("1.85.1"));

        let uv_json = r#"{
            "tag_name": "0.6.9",
            "assets": [{
                "name": "uv-aarch64-apple-darwin.tar.gz",
                "browser_download_url": "https://github.com/astral-sh/uv/releases/download/0.6.9/uv-aarch64-apple-darwin.tar.gz",
                "digest": "sha256:11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff"
            }]
        }"#;
        let py_entries = parse_uv_release_json(uv_json, mac_arm);
        assert!(py_entries[0].label.contains("0.6.9"));
        assert_eq!(
            py_entries[0].url,
            "https://github.com/astral-sh/uv/releases/download/0.6.9/uv-aarch64-apple-darwin.tar.gz"
        );
        assert_eq!(
            py_entries[0].sha256.as_deref(),
            Some("11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff")
        );
    }

    #[test]
    fn version_sanitizer_blocks_traversal_and_flags() {
        assert!(is_safe_version_token("21"));
        assert!(is_safe_version_token("1.24.1"));
        assert!(is_safe_version_token("stable"));
        assert!(!is_safe_version_token("-rf"));
        assert!(!is_safe_version_token("../etc"));
        assert!(!is_safe_version_token("21; rm -rf /"));
    }

    #[test]
    fn zls_select_version_parser_extracts_tarball_and_sha256() {
        let mac_arm = ALL_PLATFORMS[0];
        let linux_x64 = ALL_PLATFORMS[3];
        let raw = r#"{
            "version": "0.14.0",
            "aarch64-macos": {
                "tarball": "https://builds.zigtools.org/zls-macos-aarch64-0.14.0.tar.xz",
                "shasum": "DFB627E1F9603583678F552D8035A12DCE878215C0A507B32D6F1B9D074D6C4D",
                "size": "927968"
            },
            "x86_64-linux": {
                "tarball": "https://builds.zigtools.org/zls-linux-x86_64-0.14.0.tar.xz",
                "shasum": "not-a-valid-sha256"
            }
        }"#;
        let mac = parse_zls_select_version_json(raw, mac_arm).expect("mac arm release");
        assert_eq!(mac.version, "0.14.0");
        assert_eq!(
            mac.url,
            "https://builds.zigtools.org/zls-macos-aarch64-0.14.0.tar.xz"
        );
        assert_eq!(
            mac.sha256,
            "dfb627e1f9603583678f552d8035a12dce878215c0a507b32d6f1b9d074d6c4d"
        );

        // Missing or malformed shasum must be rejected so ZLS never installs unverified.
        assert!(parse_zls_select_version_json(raw, linux_x64).is_none());
        let missing_sha = r#"{"version":"0.14.0","aarch64-macos":{"tarball":"https://builds.zigtools.org/zls-macos-aarch64-0.14.0.tar.xz"}}"#;
        assert!(parse_zls_select_version_json(missing_sha, mac_arm).is_none());

        // Non-HTTPS URLs and upstream error payloads must be rejected.
        let insecure = r#"{"version":"0.14.0","aarch64-macos":{"tarball":"http://example.com/zls.tar.xz","shasum":"dfb627e1f9603583678f552d8035a12dce878215c0a507b32d6f1b9d074d6c4d"}}"#;
        assert!(parse_zls_select_version_json(insecure, mac_arm).is_none());
        assert!(
            parse_zls_select_version_json(r#"{"code":1,"message":"incompatible"}"#, mac_arm)
                .is_none()
        );
    }

    #[test]
    fn netcoredbg_download_asset_matches_verified_upstream_release_files() {
        let mac_arm = ALL_PLATFORMS[0];
        let mac_x64 = ALL_PLATFORMS[1];
        let lin_arm = ALL_PLATFORMS[2];
        let lin_x64 = ALL_PLATFORMS[3];

        let mac = netcoredbg_download_asset(mac_arm).expect("macOS arm64 asset");
        assert!(mac.is_zip);
        assert!(
            mac.url.ends_with("/3.2.0-1092/netcoredbg-osx-arm64.zip"),
            "BUG-20: unexpected macOS arm64 asset URL: {}",
            mac.url
        );

        let err_x64 = netcoredbg_download_asset(mac_x64).unwrap_err();
        assert!(
            err_x64.contains("macOS x86_64"),
            "BUG-20: macOS x86_64 must fail clearly: {err_x64}"
        );

        let la = netcoredbg_download_asset(lin_arm).expect("linux arm64 asset");
        assert!(!la.is_zip);
        assert!(la
            .url
            .ends_with("/3.2.0-1092/netcoredbg-linux-arm64.tar.gz"));

        let lx = netcoredbg_download_asset(lin_x64).expect("linux amd64 asset");
        assert!(!lx.is_zip);
        assert!(lx
            .url
            .ends_with("/3.2.0-1092/netcoredbg-linux-amd64.tar.gz"));
    }

    #[test]
    fn csharp_ls_version_matches_selected_dotnet_sdk_major() {
        assert_eq!(csharp_ls_version_for_dotnet_sdk(Some("8.0.408")), "0.16.0");
        assert_eq!(csharp_ls_version_for_dotnet_sdk(Some("9.0.203")), "0.20.0");
        assert_eq!(csharp_ls_version_for_dotnet_sdk(Some("10.0.100")), "0.26.0");
        assert_eq!(csharp_ls_version_for_dotnet_sdk(Some("11.0.100")), "0.29.0");
        assert_eq!(csharp_ls_version_for_dotnet_sdk(None), "0.20.0");
    }

    /// ziglang.org's download/index.json names the archive arch-os from 0.14.1 on
    /// (`zig-aarch64-macos-0.16.0.tar.xz`) and os-arch before it. Every curated Zig on
    /// every platform, and an explicit version outside the catalog, must be the index's URL.
    #[test]
    fn zig_urls_match_the_ziglang_index_for_every_version_and_platform() {
        // Archive stems per ALL_PLATFORMS, copied from download/index.json.
        let new = [
            "zig-aarch64-macos",
            "zig-x86_64-macos",
            "zig-aarch64-linux",
            "zig-x86_64-linux",
        ];
        let old = [
            "zig-macos-aarch64",
            "zig-macos-x86_64",
            "zig-linux-aarch64",
            "zig-linux-x86_64",
        ];
        let url = |ver: &str, stem: &str| {
            format!("https://ziglang.org/download/{ver}/{stem}-{ver}.tar.xz")
        };
        for (i, platform) in ALL_PLATFORMS.into_iter().enumerate() {
            let curated: Vec<(String, String)> = curated_catalog(EcosystemKind::Zig, platform)
                .into_iter()
                .map(|e| (e.version, e.url))
                .collect();
            assert_eq!(
                curated,
                [
                    ("0.16.0".to_string(), url("0.16.0", new[i])),
                    ("0.14.0".to_string(), url("0.14.0", old[i])),
                    ("0.13.0".to_string(), url("0.13.0", old[i])),
                ]
            );
            let explicit = |ver: &str| {
                resolve_sdk_download(EcosystemKind::Zig, Some(ver), platform, &[])
                    .unwrap()
                    .url
            };
            assert_eq!(explicit("0.15.2"), url("0.15.2", new[i]));
            assert_eq!(explicit("0.14.1"), url("0.14.1", new[i]));
            assert_eq!(explicit("0.12.1"), url("0.12.1", old[i]));
        }
    }
}
