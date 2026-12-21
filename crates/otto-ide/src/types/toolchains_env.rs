//! Wire contracts for OS/Arch Toolchains, Detected SDKs, Project Environments,
//! Shell Env, Multi-Folder Roots, and Run Configurations.

use std::collections::BTreeMap;

use otto_core::{Error, Id, Result};
use serde::{Deserialize, Serialize};

use super::{default_true, IdeRunnerKind, IdeTargetKind, IdeTargetSpec};

// ---------------------------------------------------------------------------
// B. OS/Arch Toolchains, Detected SDKs & SDK Downloader
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeEcosystemKind {
    Java,
    #[serde(alias = "kt", alias = "kts")]
    Kotlin,
    Go,
    Rust,
    Zig,
    #[serde(
        alias = "c",
        alias = "c++",
        alias = "cxx",
        alias = "clang",
        alias = "gcc",
        alias = "llvm"
    )]
    Cpp,
    #[serde(alias = "csharp", alias = "fsharp", alias = "cs", alias = "fs")]
    Dotnet,
    #[serde(alias = "javascript", alias = "typescript", alias = "js", alias = "ts")]
    Node,
    Python,
    #[serde(alias = "bash", alias = "sh", alias = "zsh")]
    Shell,
    Json,
    #[serde(alias = "xcode", alias = "swift")]
    Ios,
    #[serde(alias = "android_sdk")]
    Android,
    #[serde(alias = "dart")]
    Flutter,
}

impl IdeEcosystemKind {
    pub fn as_str(&self) -> &'static str {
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

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Java => "Java (Temurin JDK)",
            Self::Kotlin => "Kotlin (kotlinc / JVM)",
            Self::Go => "Go SDK",
            Self::Rust => "Rust (rustup)",
            Self::Zig => "Zig",
            Self::Cpp => "C / C++ (Clang / GCC)",
            Self::Dotnet => ".NET SDK (C# / F#)",
            Self::Node => "Node.js / TypeScript",
            Self::Python => "Python (uv)",
            Self::Shell => "Shell (Bash / Zsh)",
            Self::Json => "JSON / Schema",
            Self::Ios => "iOS / Xcode",
            Self::Android => "Android SDK",
            Self::Flutter => "Flutter / Dart",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IdeInstallComponent {
    Sdk,
    Lsp,
    Dap,
    /// .NET only, this Mac only: the Unity debugger (DotRush `monodbg`, plus the
    /// .NET 10 SDK when no .NET 10+ runtime is present).
    UnityDap,
    #[default]
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeInstalledSdk {
    pub id: String,
    pub version: String,
    pub path: String,
    /// `"system"` | `"otto"` | `"local"`.
    pub source: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDetectedSdk {
    pub ecosystem: IdeEcosystemKind,
    pub name: String,
    pub subtitle: String,
    pub version: String,
    pub arch: String,
    pub home_path: String,
    pub bin_path: String,
    pub path: String,
    pub source: String,
    pub valid: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeToolBinaryStatus {
    pub name: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// What the binary reports about itself (for Go tools: the Go it was built with, `go1.22.3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Why it no longer fits the project's toolchain ("built with go1.22, project uses go1.25");
    /// reinstalling the component (`POST /ide/toolchains/install`) updates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outdated: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeDownloadableVersion {
    pub version: String,
    pub label: String,
    pub lts: bool,
    pub os: String,
    pub arch: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeToolchainEcosystem {
    pub ecosystem: IdeEcosystemKind,
    pub display_name: String,
    pub installed: Vec<IdeInstalledSdk>,
    pub lsp_status: IdeToolBinaryStatus,
    pub dap_status: IdeToolBinaryStatus,
    /// .NET on this Mac: the Unity debugger (`monodbg`), installed with
    /// `component: "unity_dap"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unity_dap_status: Option<IdeToolBinaryStatus>,
    pub downloadable: Vec<IdeDownloadableVersion>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeInstallJobStatus {
    Running,
    Done,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeInstallJob {
    pub id: String,
    pub ecosystem: IdeEcosystemKind,
    pub component: IdeInstallComponent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub target_os: String,
    pub target_arch: String,
    pub status: IdeInstallJobStatus,
    pub progress_pct: u8,
    pub log_lines: std::collections::VecDeque<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeToolchainsResp {
    pub target_os: String,
    pub target_arch: String,
    pub ecosystems: Vec<IdeToolchainEcosystem>,
    pub jobs: Vec<IdeInstallJob>,
    #[serde(default)]
    pub detected: Vec<IdeDetectedSdk>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeInstallToolchainReq {
    pub target: IdeTargetSpec,
    pub ecosystem: IdeEcosystemKind,
    #[serde(default)]
    pub component: IdeInstallComponent,
    #[serde(default)]
    pub version: Option<String>,
    /// Go LSP / DAP only: build gopls / Delve with this GOROOT (the project's
    /// Go), so the tool matches it; otherwise the newest Go found is used.
    #[serde(default)]
    pub go_root: Option<String>,
    /// Zig LSP only: install `zls` matching this Zig installation (or active Zig).
    #[serde(default)]
    pub zig_home: Option<String>,
    /// .NET LSP only: install `csharp-ls` using this .NET SDK root (or active dotnet).
    #[serde(default)]
    pub dotnet_root: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeInstallJobResp {
    pub job: IdeInstallJob,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeRegisterLocalSdkReq {
    pub target: IdeTargetSpec,
    pub ecosystem: IdeEcosystemKind,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeRegisterLocalSdkResp {
    pub sdk: IdeInstalledSdk,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IdeDeleteLocalSdkQuery {
    #[serde(default)]
    pub kind: Option<IdeTargetKind>,
    #[serde(default)]
    pub workspace_id: Option<Id>,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub connection_id: Option<Id>,
    #[serde(default)]
    pub ecosystem: Option<IdeEcosystemKind>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
}

// ---------------------------------------------------------------------------
// C. Project Environments, Shell Env, Multi-Folder Roots & Run Configurations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeShellEnvResp {
    /// `"ready"` | `"loading"` | `"fallback"` | `"error"`.
    pub status: String,
    pub shell: String,
    pub vars: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub var_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeEnvVarEntry {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub has_secret: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeHostMapping {
    pub from_host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_port: Option<u16>,
    pub to_host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeNetworkBridgeConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k8s_cluster_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k8s_namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_tunnel_connection_id: Option<Id>,
    #[serde(default = "default_true")]
    pub inject_k8s_service_env: bool,
    #[serde(default)]
    pub containerized: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_mappings: Vec<IdeHostMapping>,
}

impl Default for IdeNetworkBridgeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            k8s_cluster_id: None,
            k8s_namespace: None,
            ssh_tunnel_connection_id: None,
            inject_k8s_service_env: true,
            containerized: false,
            host_mappings: Vec::new(),
        }
    }
}

impl IdeNetworkBridgeConfig {
    pub fn has_any_content(&self) -> bool {
        self.enabled
            || self
                .k8s_cluster_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            || self
                .k8s_namespace
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            || self
                .ssh_tunnel_connection_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            || !self.host_mappings.is_empty()
            || self.containerized
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeBridgedServiceSummary {
    pub name: String,
    pub namespace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_ip: Option<String>,
    pub ports: Vec<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeNetBridgeTestReq {
    pub target: IdeTargetSpec,
    pub bridge: IdeNetworkBridgeConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeNetBridgeStatusResp {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(default)]
    pub ssh_tunnel_ready: bool,
    #[serde(default)]
    pub interposer_ready: bool,
    #[serde(default)]
    pub services: Vec<IdeBridgedServiceSummary>,
    #[serde(default)]
    pub ingress_hosts: Vec<String>,
    pub latency_ms: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeProjectEnvironment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub java_home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub go_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust_toolchain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zig_home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpp_toolchain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kotlin_home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dotnet_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python_interpreter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flutter_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xcode_developer_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dotenv_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_path: Option<String>,
    #[serde(default = "default_true")]
    pub inherit_shell_env: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_roots: Vec<String>,
    #[serde(default, alias = "moduleSdks")]
    pub module_sdks: BTreeMap<String, String>,
    #[serde(default, alias = "goBuildTags")]
    pub go_build_tags: Vec<String>,
    #[serde(default, alias = "moduleGoBuildTags")]
    pub module_go_build_tags: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_bridge: Option<IdeNetworkBridgeConfig>,
    #[serde(default, alias = "vars")]
    pub env_vars: Vec<IdeEnvVarEntry>,
}

impl Default for IdeProjectEnvironment {
    fn default() -> Self {
        Self {
            java_home: None,
            go_root: None,
            rust_toolchain: None,
            zig_home: None,
            cpp_toolchain: None,
            kotlin_home: None,
            dotnet_root: None,
            node_home: None,
            python_interpreter: None,
            android_home: None,
            flutter_root: None,
            xcode_developer_dir: None,
            dotenv_path: None,
            extra_path: None,
            inherit_shell_env: true,
            additional_roots: Vec::new(),
            module_sdks: BTreeMap::new(),
            go_build_tags: Vec::new(),
            module_go_build_tags: BTreeMap::new(),
            network_bridge: None,
            env_vars: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeUpdateEnvironmentReq {
    pub target: IdeTargetSpec,
    #[serde(default)]
    pub java_home: Option<String>,
    #[serde(default)]
    pub go_root: Option<String>,
    #[serde(default)]
    pub rust_toolchain: Option<String>,
    #[serde(default)]
    pub zig_home: Option<String>,
    #[serde(default)]
    pub cpp_toolchain: Option<String>,
    #[serde(default)]
    pub kotlin_home: Option<String>,
    #[serde(default)]
    pub dotnet_root: Option<String>,
    #[serde(default)]
    pub node_home: Option<String>,
    #[serde(default)]
    pub python_interpreter: Option<String>,
    #[serde(default)]
    pub android_home: Option<String>,
    #[serde(default)]
    pub flutter_root: Option<String>,
    #[serde(default)]
    pub xcode_developer_dir: Option<String>,
    #[serde(default, alias = "env_file")]
    pub dotenv_path: Option<String>,
    #[serde(default)]
    pub extra_path: Option<String>,
    #[serde(default)]
    pub inherit_shell_env: Option<bool>,
    #[serde(default)]
    pub additional_roots: Option<Vec<String>>,
    #[serde(default, alias = "moduleSdks")]
    pub module_sdks: Option<BTreeMap<String, String>>,
    #[serde(default, alias = "goBuildTags")]
    pub go_build_tags: Option<Vec<String>>,
    #[serde(default, alias = "moduleGoBuildTags")]
    pub module_go_build_tags: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    pub network_bridge: Option<IdeNetworkBridgeConfig>,
    #[serde(default, alias = "vars", alias = "env")]
    pub env_vars: Vec<IdeEnvVarEntry>,
    #[serde(default, alias = "confirmProdTargets")]
    pub confirm_prod_targets: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeProjectFolderReq {
    pub target: IdeTargetSpec,
    #[serde(alias = "path")]
    pub folder_path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IdeDeleteProjectFolderQuery {
    #[serde(default)]
    pub kind: Option<IdeTargetKind>,
    #[serde(default)]
    pub workspace_id: Option<Id>,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub connection_id: Option<Id>,
    #[serde(alias = "path")]
    pub folder_path: String,
}

impl IdeDeleteProjectFolderQuery {
    pub fn target_spec(&self) -> Result<IdeTargetSpec> {
        let root = self
            .root
            .clone()
            .filter(|r| !r.trim().is_empty())
            .ok_or_else(|| Error::Invalid("missing 'root' query parameter".into()))?;
        let spec = IdeTargetSpec {
            kind: self.kind.unwrap_or(IdeTargetKind::Local),
            workspace_id: self.workspace_id.clone(),
            root,
            connection_id: self.connection_id.clone().filter(|c| !c.trim().is_empty()),
            additional_roots: Vec::new(),
            project_folders: Vec::new(),
        };
        spec.validate()?;
        Ok(spec)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdePythonVenvInfo {
    pub path: String,
    pub version: String,
    /// `"venv"` | `"conda"` | `"poetry"` | `"uv"`.
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCreatePythonVenvReq {
    #[serde(default)]
    pub target: IdeTargetSpec,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default, alias = "path")]
    pub venv_dir: Option<String>,
    #[serde(default, alias = "base_python")]
    pub python_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCreatePythonVenvResp {
    pub path: String,
    pub interpreter_path: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeRunConfig {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub runner: IdeRunnerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub build_flags: Vec<String>,
    #[serde(
        default,
        alias = "working_dir",
        skip_serializing_if = "Option::is_none"
    )]
    pub cwd: Option<String>,
    #[serde(default, alias = "env")]
    pub env_overrides: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_file: Option<String>,
    #[serde(default = "default_true")]
    pub inherit_shell_env: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk_path: Option<String>,
    #[serde(default, alias = "toolchainId")]
    pub toolchain_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_launch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_filter: Option<String>,
    /// Kotest: the names from the spec (`test_filter`) down to the container or test to run.
    /// Carried by gutter runs; a saved configuration does not keep it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub test_path: Vec<String>,
    #[serde(default, alias = "compound_ids", alias = "compoundConfigs")]
    pub compound_configs: Vec<String>,
    #[serde(default)]
    pub auto_detected: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maven_profiles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spring_profiles: Vec<String>,
    #[serde(default)]
    pub skip_tests: bool,
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub coverage: bool,
}

impl Default for IdeRunConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            runner: IdeRunnerKind::Custom,
            command: None,
            args: Vec::new(),
            build_flags: Vec::new(),
            cwd: None,
            env_overrides: BTreeMap::new(),
            env_file: None,
            inherit_shell_env: true,
            sdk_path: None,
            toolchain_id: None,
            before_launch: None,
            target_path: None,
            test_filter: None,
            test_path: Vec::new(),
            compound_configs: Vec::new(),
            auto_detected: false,
            maven_profiles: Vec::new(),
            spring_profiles: Vec::new(),
            skip_tests: false,
            offline: false,
            coverage: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeUpsertRunConfigReq {
    pub target: IdeTargetSpec,
    #[serde(flatten)]
    pub config: IdeRunConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeRunConfigResp {
    pub config: IdeRunConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeRunConfigsResp {
    pub configs: Vec<IdeRunConfig>,
    #[serde(default)]
    pub detected_configs: Vec<IdeRunConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeMlAcceleratorInfo {
    /// `"mps"` | `"cuda"` | `"rocm"` | `"cpu"`.
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
    #[serde(default)]
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeEnvironmentsResp {
    pub env: IdeProjectEnvironment,
    pub python_venvs: Vec<IdePythonVenvInfo>,
    pub dotenv_files: Vec<String>,
    pub configs: Vec<IdeRunConfig>,
    #[serde(default)]
    pub detected_configs: Vec<IdeRunConfig>,
    #[serde(default)]
    pub effective_env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accelerators: Vec<IdeMlAcceleratorInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeEnvironmentResp {
    pub env: IdeProjectEnvironment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeRunStatus {
    Running,
    Passed,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeTestCaseStatus {
    Passed,
    Failed,
    Skipped,
    Running,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeTestCaseResult {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite: Option<String>,
    pub status: IdeTestCaseStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdeRunState {
    pub id: String,
    pub title: String,
    pub runner: IdeRunnerKind,
    pub status: IdeRunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub output_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_from_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_delta: bool,
    pub output: Vec<String>,
    #[serde(default)]
    pub tests_seq: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tests_delta: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tests_omitted: bool,
    pub tests: Vec<IdeTestCaseResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_summary: Option<String>,
    /// The percentage comes from a report `GET /ide/runs/{id}/coverage` serves (else from
    /// the console: no per-file report).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub coverage_report: bool,
    /// The id of the configuration it ran: a saved one, an `auto:` detected one (sent as
    /// `adhoc`), or an ad-hoc run's own id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_id: Option<String>,
    /// Stop asked the program to exit (SIGTERM) and it has not yet: a second Stop kills it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopping: bool,
}

/// `GET /ide/runs` and each `GET /ide/runs/events` frame: the caller's runs of one
/// project, newest first, without output or tests (the Services list).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdeRunsResp {
    pub runs: Vec<IdeRunState>,
}

/// `POST /ide/runs/{id}/stop?force=true`: kill the process group now instead of
/// SIGTERM and a grace period.
#[derive(Debug, Default, Deserialize)]
pub struct IdeStopRunQuery {
    #[serde(default)]
    pub force: bool,
}

/// The line coverage a "Run with Coverage" run's report files hold (Go coverprofile, lcov,
/// JaCoCo XML, Cobertura XML), merged. `pct` counts partly covered lines as covered.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IdeCoverageReport {
    pub pct: f64,
    pub covered_lines: u64,
    pub total_lines: u64,
    pub files: Vec<IdeCoverageFile>,
}

/// One source file: `path` is relative to the target root (absolute when outside it); the
/// 1-based line numbers are covered, partly covered (a branch or block not run) or missed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeCoverageFile {
    pub path: String,
    pub covered: Vec<u32>,
    pub partial: Vec<u32>,
    pub missed: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdeCoverageResp {
    pub run_id: String,
    pub report: IdeCoverageReport,
}

/// One finished test session of a run configuration, kept in the daemon's test history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeTestSession {
    pub run_id: String,
    pub title: String,
    pub runner: IdeRunnerKind,
    pub status: IdeRunStatus,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub tests: Vec<IdeTestCaseResult>,
    #[serde(default)]
    pub total_tests: usize,
    #[serde(default)]
    pub passed_count: usize,
    #[serde(default)]
    pub failed_count: usize,
    #[serde(default)]
    pub skipped_count: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub details_omitted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeTestHistoryResp {
    pub sessions: Vec<IdeTestSession>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeStartRunReq {
    pub target: IdeTargetSpec,
    #[serde(default)]
    pub config_id: Option<String>,
    #[serde(default, alias = "ad_hoc")]
    pub adhoc: Option<IdeRunConfig>,
    #[serde(
        default,
        alias = "projectFolders",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub project_folders: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maven_profiles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spring_profiles: Vec<String>,
    #[serde(default)]
    pub skip_tests: bool,
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub coverage: bool,
    #[serde(default, alias = "confirmProdTargets")]
    pub confirm_prod_targets: bool,
    /// Optional simulator/emulator target ID (iOS UDID or Android serial/AVD) injected
    /// into mobile runs as `OTTO_SIMULATOR_UDID` / `ANDROID_SERIAL`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// Optional simulator/emulator platform (`"ios"` | `"android"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_platform: Option<String>,
    /// Rerun only the tests this earlier run (same user) failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun_failed_of: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeToolchainPythonVenvReq {
    #[serde(default)]
    pub target: Option<IdeTargetSpec>,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default, alias = "venv_dir")]
    pub path: Option<String>,
    #[serde(default)]
    pub base_python: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeToolchainPythonVenvResp {
    pub ok: bool,
    pub venv: IdePythonVenvInfo,
    pub interpreter_path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdeRunResp {
    pub run: IdeRunState,
}
