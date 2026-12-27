//! Deterministic cross-scanner finding clustering and consensus engine.
//!
//! Aggregates findings emitted by independent security scanners (`trivy`,
//! `opengrep`, `otto-verifier`, `gosec`, `gitleaks`, `otto-secrets`, `osv`,
//! `nuclei`, `owasp-zap`, SARIF imports) into deduplicated clusters keyed on
//! `(normalized_root, normalized_path, overlapping_line_span,
//! canonical_cwe_or_cve_or_category)`. Source-code findings must cover the same lines; other
//! checks tolerate [`LINE_TOLERANCE`].
//!
//! When 2+ independent engines corroborate the same underlying issue:
//! - The highest-severity, richest-evidence finding is selected as the primary.
//! - CWEs, CVEs/advisory aliases, references, reachability proofs, package
//!   metadata, and remediation hints are merged without losing evidence.
//! - Multi-engine corroboration is recorded idempotently on the finding's
//!   description without changing the serialized `Finding` JSON schema.
//! - Confidence / `FindingRelevance` is upgraded (`LowConfidence` -> `Applicable`,
//!   and `None` -> `Applicable`).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use crate::report::{
    extract_cve_ids, extract_cwe_ids, merge_advisory_ids, sanitize_references, sort_findings, text,
    MAX_REFERENCES,
};
use crate::{Check, Finding, FindingRelevance, ReachState, Reachability};

/// Maximum line distance between two non-SAST spans in the same file to cluster as the
/// same underlying location.
pub const LINE_TOLERANCE: u64 = 3;

const CORROBORATION_PREFIX: &str = "Corroborated by: ";
const MAX_FIX_LEN: usize = 600;
const MAX_DESCRIPTION_LEN: usize = 1_100;

/// Summary metrics returned by [`cluster_and_deduplicate`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsensusStats {
    pub input_findings: usize,
    pub output_findings: usize,
    pub clusters_merged: usize,
    pub findings_deduplicated: usize,
    pub corroborated_findings: usize,
    pub relevance_upgraded: usize,
    pub elapsed_us: u64,
}

/// Normalize a workspace root path for cross-engine comparison.
pub fn normalize_root(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    if replaced == "/" {
        replaced
    } else {
        replaced.trim_end_matches('/').to_owned()
    }
}

/// Normalize a relative finding path across scanner conventions (`./src/a.ts`,
/// `src\\a.ts`, `/src/a.ts` -> `src/a.ts`).
pub fn normalize_path(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    let mut parts = Vec::new();
    for segment in replaced.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        parts.push(segment);
    }
    parts.join("/")
}

/// Map child/sibling CWE identifiers onto their MITRE canonical parent so
/// different scanners citing related CWEs cluster cleanly.
pub fn canonical_cwe(raw: &str) -> String {
    let upper = raw.trim().to_ascii_uppercase();
    let canon = match upper.as_str() {
        // Path traversal family
        "CWE-23" | "CWE-36" | "CWE-73" => "CWE-22",
        // Cross-site scripting family
        "CWE-80" | "CWE-81" | "CWE-83" | "CWE-87" => "CWE-79",
        // SQL / NoSQL / HQL injection family
        "CWE-564" | "CWE-943" => "CWE-89",
        // OS command injection family
        "CWE-77" | "CWE-88" => "CWE-78",
        // Code / eval / SSTI injection family
        "CWE-94" | "CWE-95" | "CWE-96" | "CWE-1336" => "CWE-94",
        // XXE family
        "CWE-776" => "CWE-611",
        // Hardcoded credentials / secrets family
        "CWE-259" | "CWE-321" | "CWE-540" | "CWE-798" => "CWE-798",
        // Broken / risky cryptography family
        "CWE-326" | "CWE-327" => "CWE-327",
        // Weak hash family
        "CWE-328" | "CWE-916" => "CWE-328",
        // Weak randomness family
        "CWE-338" => "CWE-330",
        // TLS / SSH certificate & host-key validation family
        "CWE-295" | "CWE-296" | "CWE-297" | "CWE-299" | "CWE-322" => "CWE-295",
        // JWT / cryptographic signature verification family
        "CWE-345" | "CWE-347" => "CWE-347",
        // Prototype pollution / mass assignment family
        "CWE-1321" | "CWE-915" => "CWE-1321",
        // ReDoS / uncontrolled resource consumption / missing resource limits family
        "CWE-1333" | "CWE-400" | "CWE-770" => "CWE-1333",
        // Unsafe deserialization family
        "CWE-502" => "CWE-502",
        // CI/CD supply-chain / untrusted functionality inclusion family
        "CWE-829" | "CWE-494" | "CWE-1357" => "CWE-829",
        // Excessive privileges / improper access control / permissions family (IaC + GHA)
        "CWE-250" | "CWE-284" | "CWE-732" => "CWE-732",
        // Missing encryption / cleartext storage or transmission family (IaC)
        "CWE-311" | "CWE-312" | "CWE-319" => "CWE-311",
        // Memory corruption / buffer / unsafe transmute family
        "CWE-119" | "CWE-120" | "CWE-125" | "CWE-787" => "CWE-119",
        other => other,
    };
    canon.to_owned()
}

/// Extract corroborating engine names recorded on a finding by the consensus
/// engine (excluding the finding's own primary engine).
pub fn corroborated_engines(finding: &Finding) -> Vec<String> {
    for line in finding.description.lines().rev() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(CORROBORATION_PREFIX) {
            let list_part = rest
                .split(" (")
                .next()
                .unwrap_or(rest)
                .trim_end_matches('.');
            return list_part
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
        }
    }
    Vec::new()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SecretFamily {
    PrivateKey,
    Aws,
    GitHub,
    Stripe,
    OpenAi,
    Anthropic,
    Slack,
    Google,
    Twilio,
    SendGrid,
    Jwt,
    DbUri,
    Npm,
    PyPi,
    GitLab,
    DigitalOcean,
    HuggingFace,
    Vault,
    Shopify,
    Square,
    Generic,
}

impl SecretFamily {
    fn is_specific(self) -> bool {
        self != Self::Generic
    }
}

fn classify_secret_family(finding: &Finding) -> SecretFamily {
    let hay = format!(
        "{} {}",
        finding.rule.to_ascii_lowercase(),
        finding.title.to_ascii_lowercase()
    );
    if hay.contains("private-key")
        || hay.contains("private_key")
        || hay.contains("private key")
        || hay.contains("pem")
        || hay.contains("rsa")
        || hay.contains("openssh")
        || hay.contains("pgp")
    {
        SecretFamily::PrivateKey
    } else if hay.contains("aws") || hay.contains("akia") || hay.contains("asia") {
        SecretFamily::Aws
    } else if hay.contains("github") || hay.contains("ghp") || hay.contains("gho") {
        SecretFamily::GitHub
    } else if hay.contains("stripe") || hay.contains("whsec") {
        SecretFamily::Stripe
    } else if hay.contains("anthropic") {
        SecretFamily::Anthropic
    } else if hay.contains("openai") {
        SecretFamily::OpenAi
    } else if hay.contains("slack") {
        SecretFamily::Slack
    } else if hay.contains("google") || hay.contains("gcp") || hay.contains("aiza") {
        SecretFamily::Google
    } else if hay.contains("twilio") {
        SecretFamily::Twilio
    } else if hay.contains("sendgrid") {
        SecretFamily::SendGrid
    } else if hay.contains("jwt") || hay.contains("bearer") || hay.contains("json web token") {
        SecretFamily::Jwt
    } else if hay.contains("db-uri")
        || hay.contains("database")
        || hay.contains("postgres")
        || hay.contains("mongodb")
        || hay.contains("mysql")
        || hay.contains("redis")
        || hay.contains("amqp")
        || hay.contains("connection-string")
        || hay.contains("connection string")
    {
        SecretFamily::DbUri
    } else if hay.contains("npm") {
        SecretFamily::Npm
    } else if hay.contains("pypi") {
        SecretFamily::PyPi
    } else if hay.contains("gitlab") {
        SecretFamily::GitLab
    } else if hay.contains("digitalocean") {
        SecretFamily::DigitalOcean
    } else if hay.contains("huggingface") {
        SecretFamily::HuggingFace
    } else if hay.contains("vault") {
        SecretFamily::Vault
    } else if hay.contains("shopify") {
        SecretFamily::Shopify
    } else if hay.contains("square") {
        SecretFamily::Square
    } else {
        SecretFamily::Generic
    }
}

fn normalize_version(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .filter(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
        .unwrap_or(trimmed);
    Some(stripped.to_ascii_lowercase())
}

#[derive(Debug, Clone)]
struct Signature {
    engine: String,
    check: Check,
    span: Option<(u64, u64)>,
    cwes: BTreeSet<String>,
    advisories: BTreeSet<String>,
    package: Option<String>,
    installed_version: Option<String>,
    rule_norm: String,
    is_secret: bool,
    secret_family: SecretFamily,
}

impl Signature {
    fn from_finding(f: &Finding) -> Self {
        let engine = f.engine.trim().to_ascii_lowercase();
        let span = f.line.map(|start| {
            let end = f.end_line.unwrap_or(start).max(start);
            (start, end)
        });

        let mut cwes = BTreeSet::new();
        for cwe in &f.cwe_ids {
            for extracted in extract_cwe_ids(&[cwe.as_str()]) {
                cwes.insert(canonical_cwe(&extracted));
            }
        }
        if cwes.is_empty() {
            if let Some(inferred) = infer_cwe_from_rule(&f.rule, &f.title, f.check) {
                cwes.insert(inferred.to_owned());
            }
        }
        if f.check == Check::Secret {
            cwes.insert("CWE-798".to_owned());
        }

        let mut advisories = BTreeSet::new();
        for id in &f.cve_ids {
            let trimmed = id.trim();
            if !trimmed.is_empty() {
                advisories.insert(trimmed.to_ascii_uppercase());
            }
        }
        for cve in extract_cve_ids(&[f.rule.as_str()]) {
            advisories.insert(cve);
        }
        if f.check == Check::Vulnerability {
            let mut rule_adv = Vec::new();
            merge_advisory_ids(&mut rule_adv, std::iter::once(f.rule.as_str()));
            for id in rule_adv {
                advisories.insert(id.to_ascii_uppercase());
            }
        }

        let package = f
            .package_name
            .as_deref()
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty());
        let installed_version = normalize_version(f.installed_version.as_deref());

        let rule_norm = f.rule.trim().to_ascii_lowercase();
        let is_secret = f.check == Check::Secret || cwes.contains("CWE-798");
        let secret_family = if is_secret {
            classify_secret_family(f)
        } else {
            SecretFamily::Generic
        };

        Self {
            engine,
            check: f.check,
            span,
            cwes,
            advisories,
            package,
            installed_version,
            rule_norm,
            is_secret,
            secret_family,
        }
    }
}

fn infer_cwe_from_rule(rule: &str, title: &str, check: Check) -> Option<&'static str> {
    if check == Check::Secret {
        return Some("CWE-798");
    }
    let hay = format!(
        "{} {}",
        rule.to_ascii_lowercase(),
        title.to_ascii_lowercase()
    );
    if hay.contains("sql-injection") || hay.contains("sqli") || hay.contains("sql_injection") {
        Some("CWE-89")
    } else if hay.contains("xss") || hay.contains("cross-site-scripting") {
        Some("CWE-79")
    } else if hay.contains("path-traversal")
        || hay.contains("path_traversal")
        || hay.contains("directory-traversal")
    {
        Some("CWE-22")
    } else if hay.contains("command-injection")
        || hay.contains("cmd-injection")
        || hay.contains("os-command")
        || hay.contains("exec-injection")
    {
        Some("CWE-78")
    } else if hay.contains("ssrf") || hay.contains("server-side-request-forgery") {
        Some("CWE-918")
    } else if hay.contains("xxe") || hay.contains("xml-external-entity") {
        Some("CWE-611")
    } else if hay.contains("deserializ") {
        Some("CWE-502")
    } else if hay.contains("open-redirect") || hay.contains("open_redirect") {
        Some("CWE-601")
    } else if hay.contains("hardcoded")
        || hay.contains("private-key")
        || hay.contains("api-key")
        || hay.contains("secret-key")
    {
        Some("CWE-798")
    } else if hay.contains("md5") || hay.contains("sha1") || hay.contains("weak-hash") {
        Some("CWE-328")
    } else if hay.contains("weak-crypto")
        || hay.contains("des-is-deprecated")
        || hay.contains("rc4")
        || hay.contains("ecb")
    {
        Some("CWE-327")
    } else if hay.contains("insecure-skip-verify")
        || hay.contains("tls-verify")
        || hay.contains("insecure-tls")
        || hay.contains("unverified-context")
    {
        Some("CWE-295")
    } else if hay.contains("prototype-pollution") || hay.contains("mass-assignment") {
        Some("CWE-1321")
    } else if hay.contains("redos") || hay.contains("catastrophic-backtracking") {
        Some("CWE-1333")
    } else if hay.contains("jwt-alg") || hay.contains("jwt-unverified") || hay.contains("jwt-none")
    {
        Some("CWE-347")
    } else if hay.contains("ssti") || hay.contains("template-injection") {
        Some("CWE-94")
    } else if hay.contains("unpinned-action")
        || hay.contains("pwn-request")
        || hay.contains("unpinned-image")
        || hay.contains("ds001")
        || hay.contains("ds005")
        || hay.contains("ksv013")
        || hay.contains("latest tag")
    {
        Some("CWE-829")
    } else if hay.contains("ds002")
        || hay.contains("ksv001")
        || hay.contains("ksv003")
        || hay.contains("ksv009")
        || hay.contains("ksv010")
        || hay.contains("ksv012")
        || hay.contains("ksv014")
        || hay.contains("ksv017")
        || hay.contains("ksv022")
        || hay.contains("privileged")
        || hay.contains("root-user")
        || hay.contains("run-as-root")
        || hay.contains("public-s3")
        || hay.contains("publicly-accessible")
        || hay.contains("publicly_accessible")
        || hay.contains("wildcard-iam")
        || hay.contains("unrestricted-ingress")
        || hay.contains("expose-ssh")
    {
        Some("CWE-732")
    } else if hay.contains("unencrypted")
        || hay.contains("storage_encrypted")
        || hay.contains("encryption at rest")
    {
        Some("CWE-311")
    } else if hay.contains("resource-limit")
        || hay.contains("ksv011")
        || hay.contains("ksv018")
        || hay.contains("cpu limit")
        || hay.contains("memory limit")
    {
        Some("CWE-1333")
    } else if hay.contains("transmute") {
        Some("CWE-119")
    } else {
        None
    }
}

fn spans_within(a: (u64, u64), b: (u64, u64), tolerance: u64) -> bool {
    a.0 <= b.1.saturating_add(tolerance) && b.0 <= a.1.saturating_add(tolerance)
}

fn packages_compatible(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(pa), Some(pb)) => pa == pb,
        _ => true,
    }
}

fn versions_compatible(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(va), Some(vb)) => va == vb,
        _ => true,
    }
}

fn sets_intersect(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    if a.len() <= b.len() {
        a.iter().any(|x| b.contains(x))
    } else {
        b.iter().any(|x| a.contains(x))
    }
}

struct Cluster {
    anchor_span: Option<(u64, u64)>,
    cwes: BTreeSet<String>,
    advisories: BTreeSet<String>,
    package: Option<String>,
    installed_version: Option<String>,
    is_secret: bool,
    secret_family: SecretFamily,
    member_indices: Vec<usize>,
}

impl Cluster {
    fn new(idx: usize, sig: &Signature) -> Self {
        Self {
            anchor_span: sig.span,
            cwes: sig.cwes.clone(),
            advisories: sig.advisories.clone(),
            package: sig.package.clone(),
            installed_version: sig.installed_version.clone(),
            is_secret: sig.is_secret,
            secret_family: sig.secret_family,
            member_indices: vec![idx],
        }
    }

    fn matches_candidate(
        &self,
        cand_idx: usize,
        cand_sig: &Signature,
        findings: &[Finding],
        sigs: &[Signature],
    ) -> bool {
        let cand = &findings[cand_idx];
        // 0. Exact fingerprint match always merges.
        if self
            .member_indices
            .iter()
            .any(|&m| findings[m].fingerprint == cand.fingerprint)
        {
            return true;
        }

        // 1. Advisory / CVE overlap (Trivy + OSV + govulncheck + SARIF).
        //    Dependency advisories match across the same manifest/lockfile even if
        //    one engine omits line numbers.
        if !self.advisories.is_empty()
            && !cand_sig.advisories.is_empty()
            && sets_intersect(&self.advisories, &cand_sig.advisories)
            && packages_compatible(&self.package, &cand_sig.package)
            && versions_compatible(&self.installed_version, &cand_sig.installed_version)
        {
            let lines_ok = match (self.anchor_span, cand_sig.span) {
                (Some(a), Some(b)) => spans_within(a, b, LINE_TOLERANCE),
                // One or both scanners lack a line number for a manifest advisory.
                _ => true,
            };
            if lines_ok {
                return true;
            }
        }

        // 2. Secret findings (Trivy + Gitleaks + otto-secrets + SAST CWE-798).
        if self.is_secret && cand_sig.is_secret {
            // Two different known secret families (e.g. AWS key on line 1 vs Stripe
            // key on line 2 in a .env file) are distinct secrets — never collapse.
            if self.secret_family.is_specific()
                && cand_sig.secret_family.is_specific()
                && self.secret_family != cand_sig.secret_family
            {
                return false;
            }

            let same_engine_present = self
                .member_indices
                .iter()
                .any(|&m| sigs[m].engine == cand_sig.engine);

            let lines_ok = match (self.anchor_span, cand_sig.span) {
                (Some(a), Some(b)) => {
                    if same_engine_present {
                        // Same engine reporting on a different line in a .env/config file
                        // represents a distinct secret unless spans directly overlap.
                        spans_within(a, b, 0)
                    } else if self.secret_family == SecretFamily::PrivateKey
                        || cand_sig.secret_family == SecretFamily::PrivateKey
                        || (self.secret_family.is_specific()
                            && self.secret_family == cand_sig.secret_family)
                    {
                        spans_within(a, b, LINE_TOLERANCE)
                    } else {
                        // Generic secret vs specific secret from another engine:
                        // tolerate ±1 line for multi-line assignments without
                        // swallowing an unrelated secret 3 lines away in `.env`.
                        spans_within(a, b, 1)
                    }
                }
                (None, None) => {
                    !same_engine_present
                        && (self.secret_family == cand_sig.secret_family
                            || !self.secret_family.is_specific()
                            || !cand_sig.secret_family.is_specific())
                }
                _ => false,
            };
            if lines_ok {
                return true;
            }
            return false;
        }

        // 3. General SAST / Misconfiguration / DAST / Edge clustering.
        //    Source findings merge only when they cover the same code: two injectable statements
        //    on neighbouring lines are two bugs. One wide match (a multi-line statement or a whole
        //    handler) can stand for only one finding of each engine.
        let is_sast = cand_sig.check == Check::Sast
            && self
                .member_indices
                .iter()
                .all(|&m| sigs[m].check == Check::Sast);
        let tolerance = if is_sast { 0 } else { LINE_TOLERANCE };
        if is_sast
            && self.member_indices.iter().any(|&m| {
                sigs[m].engine == cand_sig.engine
                    && matches!((sigs[m].span, cand_sig.span), (Some(a), Some(b)) if !spans_within(a, b, 0))
            })
        {
            return false;
        }
        let lines_ok = match (self.anchor_span, cand_sig.span) {
            (Some(a), Some(b)) => spans_within(a, b, tolerance),
            (None, None) => true,
            _ => false,
        };
        if !lines_ok {
            return false;
        }

        // Must share a canonical CWE, OR exact normalized rule + same Check.
        if !self.cwes.is_empty()
            && !cand_sig.cwes.is_empty()
            && sets_intersect(&self.cwes, &cand_sig.cwes)
        {
            return true;
        }

        if !cand_sig.rule_norm.is_empty()
            && self.member_indices.iter().any(|&m| {
                sigs[m].check == cand_sig.check && sigs[m].rule_norm == cand_sig.rule_norm
            })
        {
            return true;
        }

        false
    }

    fn add(&mut self, idx: usize, sig: &Signature) {
        self.member_indices.push(idx);
        self.cwes.extend(sig.cwes.iter().cloned());
        self.advisories.extend(sig.advisories.iter().cloned());
        if self.package.is_none() {
            self.package = sig.package.clone();
        }
        if self.installed_version.is_none() {
            self.installed_version = sig.installed_version.clone();
        }
        if !self.secret_family.is_specific() && sig.secret_family.is_specific() {
            self.secret_family = sig.secret_family;
        }
        if self.anchor_span.is_none() {
            self.anchor_span = sig.span;
        }
    }
}

fn evidence_score(f: &Finding) -> u32 {
    let mut score = 0u32;
    if let Some(reach) = &f.reachability {
        match reach.state {
            ReachState::Called | ReachState::FlowReported => score += 4,
            ReachState::NoCallFound => score += 1,
            ReachState::DependencyOnly => {}
        }
        if !reach.steps.is_empty() {
            score += 2;
        }
    }
    if f.fixed_version.is_some() {
        score += 2;
    }
    if f.line.is_some() {
        score += 1;
    }
    if !f.cwe_ids.is_empty() {
        score += 1;
    }
    if !f.cve_ids.is_empty() {
        score += 1;
    }
    if !f.references.is_empty() {
        score += 1;
    }
    if !f.fix.trim().is_empty() {
        score += 1;
    }
    if f.description.len() > 80 {
        score += 1;
    }
    score
}

fn relevance_order(relevance: Option<FindingRelevance>) -> u8 {
    match relevance {
        Some(FindingRelevance::Applicable) | None => 0,
        Some(FindingRelevance::LowConfidence) => 1,
        Some(FindingRelevance::Unreachable) => 2,
        Some(FindingRelevance::RuntimeMitigated) => 3,
    }
}

fn reachability_rank(reach: Option<&Reachability>) -> u8 {
    match reach.map(|r| r.state) {
        Some(ReachState::Called) => 4,
        Some(ReachState::FlowReported) => 3,
        Some(ReachState::NoCallFound) => 2,
        Some(ReachState::DependencyOnly) => 1,
        None => 0,
    }
}

fn engine_priority(engine: &str) -> u8 {
    match engine.trim().to_ascii_lowercase().as_str() {
        "otto-verifier" => 0,
        "opengrep" => 1,
        "trivy" => 2,
        "gitleaks" => 3,
        "otto-secrets" => 4,
        "otto-gha" => 5,
        "otto-iac" => 6,
        "gosec" => 7,
        "osv" | "osv-scanner" => 8,
        "cargo-audit" => 9,
        "grype" => 10,
        "govulncheck" => 11,
        "nuclei" => 12,
        "owasp-zap" => 13,
        _ => 14,
    }
}

fn is_sca_manifest_path(norm_path: &str) -> bool {
    let fname = norm_path
        .rsplit('/')
        .next()
        .unwrap_or(norm_path)
        .to_ascii_lowercase();
    matches!(
        fname.as_str(),
        "cargo.lock"
            | "cargo.toml"
            | "package-lock.json"
            | "npm-shrinkwrap.json"
            | "package.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "bun.lock"
            | "go.mod"
            | "go.sum"
            | "poetry.lock"
            | "uv.lock"
            | "pipfile.lock"
            | "pyproject.toml"
            | "pom.xml"
            | "build.gradle"
            | "build.gradle.kts"
            | "gradle.lockfile"
            | "packages.lock.json"
            | "gemfile.lock"
            | "gemfile"
            | "composer.lock"
            | "composer.json"
    ) || (fname.starts_with("requirements") && fname.ends_with(".txt"))
        || fname.ends_with(".csproj")
}

fn is_ancestor_dir(ancestor: &str, descendant: &str) -> bool {
    if ancestor == descendant {
        return false;
    }
    if ancestor.is_empty() {
        return !descendant.is_empty();
    }
    descendant
        .strip_prefix(ancestor)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Drops unlocated (`line: None`) Maven reactor/inheritance `pom.xml` duplicates when a
/// concrete ancestor or descendant `pom.xml:<line>` finding in the same root already reports
/// the same advisory on the same `(package, installed_version)` — covering both parent
/// reactor rollups (`pom.xml:None` + `sub/pom.xml:73`) and inherited child POMs
/// (`pom.xml:60` + `sub/pom.xml:None`).
fn drop_ancestor_maven_reactor_rollups(output: &mut Vec<Finding>, stats: &mut ConsensusStats) {
    let sigs: Vec<Signature> = output.iter().map(Signature::from_finding).collect();
    let norm_roots: Vec<String> = output.iter().map(|f| normalize_root(&f.root)).collect();
    let norm_paths: Vec<String> = output.iter().map(|f| normalize_path(&f.path)).collect();
    let is_pom: Vec<bool> = norm_paths
        .iter()
        .map(|p| {
            p.rsplit('/')
                .next()
                .unwrap_or(p)
                .eq_ignore_ascii_case("pom.xml")
        })
        .collect();

    let mut drop_idx = vec![false; output.len()];
    for i in 0..output.len() {
        if output[i].check != Check::Vulnerability
            || output[i].line.is_some()
            || !is_pom[i]
            || sigs[i].advisories.is_empty()
        {
            continue;
        }
        let dir_i = manifest_dir_key(&norm_paths[i]);
        let shadowed = (0..output.len()).any(|j| {
            if j == i
                || output[j].check != Check::Vulnerability
                || output[j].line.is_none()
                || !is_pom[j]
                || norm_roots[j] != norm_roots[i]
            {
                return false;
            }
            let dir_j = manifest_dir_key(&norm_paths[j]);
            (is_ancestor_dir(&dir_i, &dir_j) || is_ancestor_dir(&dir_j, &dir_i))
                && sets_intersect(&sigs[i].advisories, &sigs[j].advisories)
                && packages_compatible(&sigs[i].package, &sigs[j].package)
                && versions_compatible(&sigs[i].installed_version, &sigs[j].installed_version)
        });
        if shadowed {
            drop_idx[i] = true;
        }
    }

    let dropped = drop_idx.iter().filter(|&&d| d).count();
    if dropped > 0 {
        let mut idx = 0usize;
        output.retain(|_| {
            let keep = !drop_idx[idx];
            idx += 1;
            keep
        });
        stats.findings_deduplicated += dropped;
    }
}

/// When a directory contains multiple competing JS/TS lockfiles (e.g. a stale `pnpm-lock.yaml`
/// alongside an active `package-lock.json`), drop SCA findings from the shadowed lockfile(s)
/// so the same project's dependencies are never reported twice across divergent lockfile snapshots.
fn drop_shadowed_colocated_js_lockfiles(output: &mut Vec<Finding>, stats: &mut ConsensusStats) {
    use crate::cve_packages::{pick_authoritative_js_lockfile, JS_LOCKFILE_NAMES};

    let mut lockfiles_by_dir: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for f in output.iter() {
        if f.check != Check::Vulnerability {
            continue;
        }
        let norm = normalize_path(&f.path);
        let fname = norm.rsplit('/').next().unwrap_or(&norm);
        if JS_LOCKFILE_NAMES
            .iter()
            .any(|k| k.eq_ignore_ascii_case(fname))
        {
            let dir = manifest_dir_key(&norm);
            lockfiles_by_dir
                .entry((f.root.clone(), dir))
                .or_default()
                .insert(fname.to_owned());
        }
    }

    let mut winner_by_dir: BTreeMap<(String, String), String> = BTreeMap::new();
    for ((root, dir), fnames) in lockfiles_by_dir {
        if fnames.len() < 2 {
            continue;
        }
        let root_path = std::path::Path::new(&root);
        let dir_on_disk = if dir.is_empty() {
            root_path.to_path_buf()
        } else {
            root_path.join(&dir)
        };
        let list: Vec<String> = fnames.into_iter().collect();
        let refs: Vec<&str> = list.iter().map(String::as_str).collect();
        let chosen = pick_authoritative_js_lockfile(&dir_on_disk, &refs).to_owned();
        winner_by_dir.insert((root, dir), chosen);
    }

    if winner_by_dir.is_empty() {
        return;
    }

    let before = output.len();
    output.retain(|f| {
        if f.check != Check::Vulnerability {
            return true;
        }
        let norm = normalize_path(&f.path);
        let fname = norm.rsplit('/').next().unwrap_or(&norm);
        if !JS_LOCKFILE_NAMES
            .iter()
            .any(|k| k.eq_ignore_ascii_case(fname))
        {
            return true;
        }
        let dir = manifest_dir_key(&norm);
        winner_by_dir
            .get(&(f.root.clone(), dir))
            .is_none_or(|chosen| chosen.eq_ignore_ascii_case(fname))
    });
    let dropped = before.saturating_sub(output.len());
    stats.findings_deduplicated += dropped;
}

fn manifest_dir_key(norm_path: &str) -> String {
    match norm_path.rsplit_once('/') {
        Some((dir, _)) => dir.to_owned(),
        None => String::new(),
    }
}

/// Deterministic Union-Find for transitive SCA advisory alias closure
/// (`CVE <-> GHSA <-> RUSTSEC <-> PYSEC <-> GO`), guarded by BOTH package and
/// installed-version compatibility so multi-package CVEs and multi-version
/// installs (`lodash@4.17.15` vs `lodash@4.17.20`) never collapse.
struct AdvisoryDsu {
    parent: Vec<usize>,
    pkg: Vec<Option<String>>,
    ver: Vec<Option<String>>,
}

impl AdvisoryDsu {
    fn new(pkgs: Vec<Option<String>>, vers: Vec<Option<String>>) -> Self {
        let n = pkgs.len();
        debug_assert_eq!(n, vers.len());
        Self {
            parent: (0..n).collect(),
            pkg: pkgs,
            ver: vers,
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn can_union(&mut self, a: usize, b: usize) -> bool {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return true;
        }
        packages_compatible(&self.pkg[ra], &self.pkg[rb])
            && versions_compatible(&self.ver[ra], &self.ver[rb])
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        // Always attach larger root under smaller root for deterministic component IDs.
        let (keep, drop) = if ra < rb { (ra, rb) } else { (rb, ra) };
        self.parent[drop] = keep;
        if self.pkg[keep].is_none() {
            self.pkg[keep] = self.pkg[drop].clone();
        }
        if self.ver[keep].is_none() {
            self.ver[keep] = self.ver[drop].clone();
        }
    }
}

fn is_enriched_sca_fix(fix: &str) -> bool {
    fix.starts_with("Upgrade direct dependency ")
        || fix.starts_with("Review direct dependency ")
        || fix.starts_with("Direct dependency:")
        || fix.starts_with("Indirect dependency:")
}

fn prioritize_cves_first(ids: &mut Vec<String>) {
    let mut cves = Vec::with_capacity(ids.len());
    let mut others = Vec::new();
    for id in ids.drain(..) {
        if id.to_ascii_uppercase().starts_with("CVE-") {
            cves.push(id);
        } else {
            others.push(id);
        }
    }
    ids.extend(cves);
    ids.extend(others);
}

fn strip_corroboration_footer(description: &str) -> String {
    let mut kept: Vec<&str> = description.lines().collect();
    while let Some(last) = kept.last() {
        let t = last.trim();
        if t.is_empty() || t.starts_with(CORROBORATION_PREFIX) {
            kept.pop();
        } else {
            break;
        }
    }
    kept.join("\n")
}

fn merge_fix(primary_fix: &mut String, secondary_fix: &str) {
    let sec = secondary_fix.trim();
    if sec.is_empty() {
        return;
    }
    let pri = primary_fix.trim();
    if pri.is_empty() {
        *primary_fix = text(sec, MAX_FIX_LEN);
        return;
    }
    // Prefer lockfile dependency-chain upgrade guidance over generic scanner hints.
    if is_enriched_sca_fix(sec) && !is_enriched_sca_fix(pri) {
        *primary_fix = text(sec, MAX_FIX_LEN);
        return;
    }
    if is_enriched_sca_fix(pri) && !is_enriched_sca_fix(sec) {
        return;
    }
    if pri.eq_ignore_ascii_case(sec) || pri.contains(sec) {
        return;
    }
    if sec.contains(pri) && sec.len() <= MAX_FIX_LEN {
        *primary_fix = sec.to_owned();
        return;
    }
    let combined = format!("{pri} {sec}");
    if combined.len() <= MAX_FIX_LEN {
        *primary_fix = combined;
    }
}

fn merge_cluster(members: Vec<Finding>, stats: &mut ConsensusStats) -> Finding {
    if members.len() == 1 {
        return members.into_iter().next().expect("non-empty cluster");
    }

    stats.clusters_merged += 1;
    stats.findings_deduplicated += members.len() - 1;

    // Select primary deterministically: highest severity, richest evidence,
    // best relevance, deterministic engine tie-break, then fingerprint.
    let best_pos = members
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            a.severity
                .cmp(&b.severity)
                .then_with(|| Reverse(evidence_score(a)).cmp(&Reverse(evidence_score(b))))
                .then_with(|| relevance_order(a.relevance).cmp(&relevance_order(b.relevance)))
                .then_with(|| engine_priority(&a.engine).cmp(&engine_priority(&b.engine)))
                .then_with(|| a.engine.cmp(&b.engine))
                .then_with(|| a.fingerprint.cmp(&b.fingerprint))
        })
        .map(|(idx, _)| idx)
        .unwrap_or(0);

    let mut members = members;
    let mut primary = members.swap_remove(best_pos);

    // Collect independent engine names across primary + secondaries (including any
    // previously recorded corroborating engines for idempotency).
    let mut engines_display: BTreeMap<String, String> = BTreeMap::new();
    let record_engine = |map: &mut BTreeMap<String, String>, name: &str| {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            map.entry(trimmed.to_ascii_lowercase())
                .or_insert_with(|| trimmed.to_owned());
        }
    };
    record_engine(&mut engines_display, &primary.engine);
    for prev in corroborated_engines(&primary) {
        record_engine(&mut engines_display, &prev);
    }

    // Sort secondaries deterministically before merging metadata.
    members.sort_unstable_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| engine_priority(&a.engine).cmp(&engine_priority(&b.engine)))
            .then_with(|| a.fingerprint.cmp(&b.fingerprint))
    });

    // Two rules that both fire on a shape do not confirm each other (see `audit_notes`).
    let is_note = |f: &Finding| {
        f.relevance == Some(FindingRelevance::LowConfidence) && f.mitigation_reason.is_some()
    };
    let only_notes = is_note(&primary) && members.iter().all(is_note);

    for sec in members {
        record_engine(&mut engines_display, &sec.engine);
        for prev in corroborated_engines(&sec) {
            record_engine(&mut engines_display, &prev);
        }

        // Line span backfill.
        if primary.line.is_none() {
            primary.line = sec.line;
            primary.end_line = sec.end_line;
        } else if primary.end_line.is_none() {
            if let (Some(p_line), Some(s_end)) = (primary.line, sec.end_line) {
                if s_end >= p_line {
                    primary.end_line = Some(s_end);
                }
            }
        }

        // A flow match can start where the value is read. Point at the call that uses it.
        if primary.check == Check::Sast && sec.engine == "otto-verifier" {
            if let (Some(from), Some(to), Some(at)) = (primary.line, primary.end_line, sec.line) {
                if from < at && at <= to && sec.end_line.unwrap_or(at) == at {
                    primary.line = Some(at);
                    primary.end_line = Some(at);
                }
            }
        }

        // CWE union (preserving existing order, uppercase deduplicated).
        for cwe in &sec.cwe_ids {
            let extracted = extract_cwe_ids(&[cwe.as_str()]);
            for id in extracted {
                if !primary.cwe_ids.iter().any(|e| e.eq_ignore_ascii_case(&id)) {
                    primary.cwe_ids.push(id);
                }
            }
        }

        // CVE / advisory ID alias union (keeps CVEs first, merges GHSA/GO/RUSTSEC/PYSEC).
        if primary.check == Check::Vulnerability {
            let primary_rule = primary.rule.clone();
            merge_advisory_ids(&mut primary.cve_ids, std::iter::once(primary_rule.as_str()));
        }
        merge_advisory_ids(&mut primary.cve_ids, sec.cve_ids.iter().map(String::as_str));
        if sec.check == Check::Vulnerability {
            merge_advisory_ids(&mut primary.cve_ids, std::iter::once(sec.rule.as_str()));
        }
        prioritize_cves_first(&mut primary.cve_ids);

        // Package metadata backfill.
        if primary.package_name.is_none() {
            primary.package_name = sec.package_name;
        }
        if primary.installed_version.is_none() {
            primary.installed_version = sec.installed_version;
        }
        if primary.fixed_version.is_none() {
            primary.fixed_version = sec.fixed_version;
        }

        // References union (skip for secrets so secret payloads can never leak via URLs).
        if primary.check != Check::Secret && !sec.references.is_empty() {
            let combined = primary.references.iter().cloned().chain(sec.references);
            primary.references = sanitize_references(combined, MAX_REFERENCES);
        }

        // Reachability upgrade.
        if reachability_rank(sec.reachability.as_ref())
            > reachability_rank(primary.reachability.as_ref())
            || (reachability_rank(sec.reachability.as_ref())
                == reachability_rank(primary.reachability.as_ref())
                && sec.reachability.as_ref().map_or(0, |r| r.steps.len())
                    > primary.reachability.as_ref().map_or(0, |r| r.steps.len()))
        {
            primary.reachability = sec.reachability;
        }

        // Remediation hint merge.
        merge_fix(&mut primary.fix, &sec.fix);

        // Preserve any structured suppressions across merged findings.
        for sup in sec.suppressions {
            if !primary.suppressions.contains(&sup) {
                primary.suppressions.push(sup);
            }
        }
    }

    // Multi-engine corroboration (2+ distinct independent engines).
    if engines_display.len() >= 2 {
        stats.corroborated_findings += 1;

        let primary_key = primary.engine.trim().to_ascii_lowercase();
        let others: Vec<String> = engines_display
            .iter()
            .filter(|(k, _)| **k != primary_key)
            .map(|(_, v)| v.clone())
            .collect();

        if !others.is_empty() {
            let base = strip_corroboration_footer(&primary.description);
            let footer = format!(
                "{}{} ({} independent engines).",
                CORROBORATION_PREFIX,
                others.join(", "),
                engines_display.len()
            );
            let combined = if base.is_empty() {
                footer
            } else {
                format!("{base}\n\n{footer}")
            };
            primary.description = text(&combined, MAX_DESCRIPTION_LEN);
        }

        // Confidence boost / FindingRelevance upgrade when 2+ independent engines agree.
        match primary.relevance {
            Some(FindingRelevance::LowConfidence) if only_notes => {}
            Some(FindingRelevance::LowConfidence) => {
                primary.relevance = Some(FindingRelevance::Applicable);
                primary.mitigation_reason = None;
                if let Some(orig) = primary.original_severity.take() {
                    if orig < primary.severity {
                        primary.severity = orig;
                    }
                }
                stats.relevance_upgraded += 1;
            }
            None => {
                primary.relevance = Some(FindingRelevance::Applicable);
                stats.relevance_upgraded += 1;
            }
            Some(FindingRelevance::Unreachable) => {
                if primary.reachability.as_ref().is_some_and(|r| {
                    matches!(r.state, ReachState::Called | ReachState::FlowReported)
                }) {
                    primary.relevance = Some(FindingRelevance::Applicable);
                    primary.mitigation_reason = None;
                    if let Some(orig) = primary.original_severity.take() {
                        if orig < primary.severity {
                            primary.severity = orig;
                        }
                    }
                    stats.relevance_upgraded += 1;
                }
            }
            Some(FindingRelevance::Applicable | FindingRelevance::RuntimeMitigated) => {}
        }
    }

    primary
}

/// Cluster and deduplicate findings across scanners deterministically.
///
/// Mutates `findings` in place, returning [`ConsensusStats`] describing merges,
/// multi-engine corroborations, confidence upgrades, and wall time.
pub fn cluster_and_deduplicate(findings: &mut Vec<Finding>) -> ConsensusStats {
    let started = Instant::now();
    let input_findings = findings.len();
    let mut stats = ConsensusStats {
        input_findings,
        ..Default::default()
    };
    if findings.len() <= 1 {
        stats.output_findings = findings.len();
        stats.elapsed_us = started.elapsed().as_micros() as u64;
        return stats;
    }

    // Drop shadowed co-located JS/TS lockfiles (e.g. a stale `pnpm-lock.yaml` beside an
    // active `package-lock.json` in the same directory) BEFORE clustering so shared CVEs
    // present in both lockfiles keep the authoritative lockfile's finding instead of losing
    // the whole cluster after a tie-break merge.
    drop_shadowed_colocated_js_lockfiles(findings, &mut stats);

    // Precompute signatures once for O(1) cluster comparisons.
    let sigs: Vec<Signature> = findings.iter().map(Signature::from_finding).collect();

    // Partition SCA advisory findings (for transitive alias union-find) from
    // line-anchored code/secret/misconfig findings.
    let mut sca_buckets: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut file_buckets: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for (idx, finding) in findings.iter().enumerate() {
        let root_norm = normalize_root(&finding.root);
        let path_norm = normalize_path(&finding.path);
        if finding.check == Check::Vulnerability && !sigs[idx].advisories.is_empty() {
            let scope = if is_sca_manifest_path(&path_norm) {
                manifest_dir_key(&path_norm)
            } else {
                path_norm
            };
            sca_buckets.entry((root_norm, scope)).or_default().push(idx);
        } else {
            file_buckets
                .entry((root_norm, path_norm))
                .or_default()
                .push(idx);
        }
    }

    let mut all_clusters: Vec<Vec<usize>> = Vec::with_capacity(findings.len());

    // 1. Transitive Advisory Alias Union-Find for SCA findings (`CVE <-> GHSA <->
    //    RUSTSEC <-> PYSEC <-> GO`) across Trivy, OSV-Scanner, cargo-audit, Grype,
    //    and Govulncheck.
    for (_, mut indices) in sca_buckets {
        indices.sort_unstable_by(|&a, &b| {
            sigs[a]
                .package
                .cmp(&sigs[b].package)
                .then_with(|| sigs[a].installed_version.cmp(&sigs[b].installed_version))
                .then_with(|| sigs[a].advisories.cmp(&sigs[b].advisories))
                .then_with(|| findings[a].severity.cmp(&findings[b].severity))
                .then_with(|| {
                    engine_priority(&findings[a].engine).cmp(&engine_priority(&findings[b].engine))
                })
                .then_with(|| findings[a].fingerprint.cmp(&findings[b].fingerprint))
        });

        let pkgs: Vec<Option<String>> = indices.iter().map(|&i| sigs[i].package.clone()).collect();
        let vers: Vec<Option<String>> = indices
            .iter()
            .map(|&i| sigs[i].installed_version.clone())
            .collect();
        let mut dsu = AdvisoryDsu::new(pkgs, vers);

        let mut fp_index: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        let mut adv_index: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (pos, &idx) in indices.iter().enumerate() {
            fp_index
                .entry(findings[idx].fingerprint.as_str())
                .or_default()
                .push(pos);
            for adv in &sigs[idx].advisories {
                adv_index.entry(adv.as_str()).or_default().push(pos);
            }
        }

        for positions in fp_index.values() {
            for w in positions.windows(2) {
                dsu.union(w[0], w[1]);
            }
        }
        // O(K) grouping by `(pkg_lower, installed_version)` per advisory bucket instead
        // of O(K^2) pairwise checks, while handling version-less or package-less entries
        // cleanly without ever bridging two distinct versions or distinct packages.
        for positions in adv_index.values() {
            if positions.len() < 2 {
                continue;
            }
            let mut exact_groups: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
            let mut exact_by_pkg: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
            let mut pkg_only: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
            let mut ver_only: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
            let mut wildcards: Vec<usize> = Vec::new();

            for &pos in positions {
                let sig = &sigs[indices[pos]];
                match (sig.package.as_deref(), sig.installed_version.as_deref()) {
                    (Some(p), Some(v)) => {
                        exact_groups.entry((p, v)).or_default().push(pos);
                    }
                    (Some(p), None) => {
                        pkg_only.entry(p).or_default().push(pos);
                    }
                    (None, Some(v)) => {
                        ver_only.entry(v).or_default().push(pos);
                    }
                    (None, None) => {
                        wildcards.push(pos);
                    }
                }
            }

            // 1. Linear union inside every exact `(pkg, version)` group.
            for ((pkg, _ver), group) in &exact_groups {
                for w in group.windows(2) {
                    if dsu.can_union(w[0], w[1]) {
                        dsu.union(w[0], w[1]);
                    }
                }
                exact_by_pkg.entry(*pkg).or_default().push(group[0]);
            }

            // 2. Linear union for `(Some(pkg), None)` entries; attach to the exact
            //    version group only when that package has a single unambiguous version.
            for (pkg, group) in &pkg_only {
                for w in group.windows(2) {
                    if dsu.can_union(w[0], w[1]) {
                        dsu.union(w[0], w[1]);
                    }
                }
                if let Some(exact_reps) = exact_by_pkg.get(pkg) {
                    if exact_reps.len() == 1 && dsu.can_union(exact_reps[0], group[0]) {
                        dsu.union(exact_reps[0], group[0]);
                    }
                }
            }

            // 3. Linear union for `(None, Some(ver))` entries; attach if there is a
            //    single compatible `(pkg, ver)` representative for that version.
            for (ver, group) in &ver_only {
                for w in group.windows(2) {
                    if dsu.can_union(w[0], w[1]) {
                        dsu.union(w[0], w[1]);
                    }
                }
                let mut matching_reps = exact_groups
                    .iter()
                    .filter(|((_, v), _)| v == ver)
                    .map(|(_, g)| g[0]);
                if let (Some(first), None) = (matching_reps.next(), matching_reps.next()) {
                    if dsu.can_union(first, group[0]) {
                        dsu.union(first, group[0]);
                    }
                }
            }

            // 4. Linear union for `(None, None)` wildcard entries; attach if there is a
            //    single unambiguous group in this advisory bucket.
            if !wildcards.is_empty() {
                for w in wildcards.windows(2) {
                    if dsu.can_union(w[0], w[1]) {
                        dsu.union(w[0], w[1]);
                    }
                }
                let total_named = exact_groups.len()
                    + pkg_only
                        .keys()
                        .filter(|p| !exact_by_pkg.contains_key(*p))
                        .count()
                    + ver_only.len();
                if total_named == 1 {
                    let rep = exact_groups
                        .values()
                        .next()
                        .or_else(|| pkg_only.values().next())
                        .or_else(|| ver_only.values().next())
                        .map(|g| g[0]);
                    if let Some(r) = rep {
                        if dsu.can_union(r, wildcards[0]) {
                            dsu.union(r, wildcards[0]);
                        }
                    }
                }
            }
        }

        let mut grouped: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (pos, &idx) in indices.iter().enumerate() {
            let root_id = dsu.find(pos);
            grouped.entry(root_id).or_default().push(idx);
        }
        for (_, members) in grouped {
            all_clusters.push(members);
        }
    }

    // 2. Build clusters deterministically inside each non-SCA file bucket.
    for (_, mut indices) in file_buckets {
        // Deterministic pre-sort so cluster formation does not depend on scanner order.
        indices.sort_unstable_by(|&a, &b| {
            let sa = sigs[a].span.unwrap_or((u64::MAX, u64::MAX));
            let sb = sigs[b].span.unwrap_or((u64::MAX, u64::MAX));
            sa.cmp(&sb)
                .then_with(|| findings[a].severity.cmp(&findings[b].severity))
                .then_with(|| {
                    engine_priority(&findings[a].engine).cmp(&engine_priority(&findings[b].engine))
                })
                .then_with(|| findings[a].fingerprint.cmp(&findings[b].fingerprint))
        });

        let mut clusters: Vec<Cluster> = Vec::new();
        for idx in indices {
            let cand_sig = &sigs[idx];
            if let Some(cluster) = clusters
                .iter_mut()
                .find(|c| c.matches_candidate(idx, cand_sig, findings, &sigs))
            {
                cluster.add(idx, cand_sig);
            } else {
                clusters.push(Cluster::new(idx, cand_sig));
            }
        }
        for cluster in clusters {
            all_clusters.push(cluster.member_indices);
        }
    }

    // Extract findings by index without cloning.
    let mut slots: Vec<Option<Finding>> = findings.drain(..).map(Some).collect();
    let mut output = Vec::with_capacity(all_clusters.len());
    for member_indices in all_clusters {
        let mut members = Vec::with_capacity(member_indices.len());
        for idx in member_indices {
            if let Some(f) = slots[idx].take() {
                members.push(f);
            }
        }
        if !members.is_empty() {
            output.push(merge_cluster(members, &mut stats));
        }
    }

    drop_ancestor_maven_reactor_rollups(&mut output, &mut stats);
    sort_findings(&mut output);
    stats.output_findings = output.len();
    stats.elapsed_us = started.elapsed().as_micros() as u64;
    *findings = output;
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ReachStep, Severity};

    #[allow(clippy::too_many_arguments)]
    fn make_finding(
        engine: &str,
        check: Check,
        severity: Severity,
        path: &str,
        line: Option<u64>,
        rule: &str,
        cwes: &[&str],
        cves: &[&str],
    ) -> Finding {
        Finding {
            sarif_source: None,
            fingerprint: format!("{engine}:{path}:{line:?}:{rule}"),
            engine: engine.into(),
            check,
            severity,
            root: "/repo".into(),
            path: path.into(),
            line,
            end_line: line,
            rule: rule.into(),
            title: format!("{engine} finding ({rule})"),
            description: format!("{engine} detected {rule}."),
            fix: format!("Fix {rule}."),
            cve_ids: cves.iter().map(|s| (*s).into()).collect(),
            cwe_ids: cwes.iter().map(|s| (*s).into()).collect(),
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
    }

    #[test]
    fn notes_do_not_confirm_each_other() {
        let make = |engine: &str, rule: &str, note: bool| {
            let mut f = make_finding(
                engine,
                Check::Sast,
                Severity::Medium,
                "a.go",
                Some(4),
                rule,
                &["CWE-22"],
                &[],
            );
            if note {
                f.relevance = Some(FindingRelevance::LowConfidence);
                f.mitigation_reason = Some("a note".into());
            }
            f
        };
        let mut notes = vec![make("gosec", "G304", true), make("opengrep", "path", true)];
        cluster_and_deduplicate(&mut notes);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].relevance, Some(FindingRelevance::LowConfidence));
        let mut confirmed = vec![
            make("gosec", "G304", true),
            make("otto-verifier", "path", false),
        ];
        cluster_and_deduplicate(&mut confirmed);
        assert_eq!(confirmed.len(), 1);
        assert_eq!(confirmed[0].relevance, Some(FindingRelevance::Applicable));
    }

    #[test]
    fn clusters_opengrep_and_gosec_on_overlapping_lines_and_boosts_low_confidence() {
        let mut og = make_finding(
            "opengrep",
            Check::Sast,
            Severity::Medium,
            "./pkg/db/query.go",
            Some(42),
            "go.lang.security.audit.sqli",
            &["CWE-89"],
            &[],
        );
        og.end_line = Some(44);
        og.relevance = Some(FindingRelevance::LowConfidence);
        og.references = vec!["https://cwe.mitre.org/data/definitions/89.html".into()];

        let mut gosec = make_finding(
            "gosec",
            Check::Sast,
            Severity::High,
            "pkg/db/query.go",
            Some(43), // inside the Opengrep match
            "G201",
            &["CWE-89"],
            &[],
        );
        gosec.references = vec!["https://securego.io/docs/rules/g201/".into()];
        gosec.fix = "Use parameterized queries with placeholders.".into();

        let mut findings = vec![og, gosec];
        let stats = cluster_and_deduplicate(&mut findings);

        assert_eq!(stats.input_findings, 2);
        assert_eq!(stats.output_findings, 1);
        assert_eq!(stats.clusters_merged, 1);
        assert_eq!(stats.corroborated_findings, 1);
        assert_eq!(stats.relevance_upgraded, 1);
        assert_eq!(findings.len(), 1);

        let primary = &findings[0];
        // Highest severity (gosec High) wins primary.
        assert_eq!(primary.engine, "gosec");
        assert_eq!(primary.severity, Severity::High);
        assert_eq!(primary.relevance, Some(FindingRelevance::Applicable));
        assert_eq!(primary.cwe_ids, vec!["CWE-89"]);
        assert_eq!(primary.references.len(), 2);
        assert_eq!(corroborated_engines(primary), vec!["opengrep"]);
        assert!(primary
            .description
            .contains("Corroborated by: opengrep (2 independent engines)."));

        // Running consensus a second time must be 100% idempotent.
        let before = primary.clone();
        cluster_and_deduplicate(&mut findings);
        assert_eq!(findings[0], before);
    }

    /// Two injectable statements next to each other are two bugs. Merging them hid the second one.
    #[test]
    fn neighbouring_sast_findings_on_different_lines_stay_separate() {
        let at = |engine: &str, line: u64, end: u64| {
            let mut f = make_finding(
                engine,
                Check::Sast,
                Severity::High,
                "db/users.go",
                Some(line),
                "sqli",
                &["CWE-89"],
                &[],
            );
            f.end_line = Some(end);
            f
        };
        // Same engine, adjacent lines.
        let mut same = vec![at("otto-verifier", 17, 17), at("otto-verifier", 18, 18)];
        cluster_and_deduplicate(&mut same);
        assert_eq!(same.len(), 2);

        // Different engines, adjacent lines.
        let mut cross = vec![at("opengrep", 17, 17), at("otto-verifier", 18, 18)];
        cluster_and_deduplicate(&mut cross);
        assert_eq!(cross.len(), 2);

        // A wide match covers both verifier lines, but can stand for only one of them.
        let mut wide = vec![
            at("opengrep", 10, 20),
            at("otto-verifier", 12, 12),
            at("otto-verifier", 18, 18),
        ];
        cluster_and_deduplicate(&mut wide);
        let mut lines: Vec<_> = wide.iter().filter_map(|f| f.line).collect();
        lines.sort_unstable();
        assert_eq!(wide.len(), 2, "{lines:?}");
        assert!(lines.contains(&18), "{lines:?}");
    }

    #[test]
    fn a_flow_match_takes_the_line_of_the_exact_sink() {
        let at = |engine: &str, line: u64, end: u64| {
            let mut f = make_finding(
                engine,
                Check::Sast,
                Severity::High,
                "app.py",
                Some(line),
                "open-redirect",
                &["CWE-601"],
                &[],
            );
            f.end_line = Some(end);
            f
        };
        let mut flow = at("opengrep", 121, 124);
        flow.references = vec!["https://cwe.mitre.org/data/definitions/601.html".into()];
        let mut merged = vec![flow.clone(), at("otto-verifier", 124, 124)];
        cluster_and_deduplicate(&mut merged);
        assert_eq!(merged.len(), 1);
        assert_eq!((merged[0].line, merged[0].end_line), (Some(124), Some(124)));
        // Another scanner's match inside the range says nothing about the sink.
        let mut other = vec![flow, at("gosec", 124, 124)];
        cluster_and_deduplicate(&mut other);
        assert_eq!((other[0].line, other[0].end_line), (Some(121), Some(124)));
    }

    #[test]
    fn merges_cwe_parent_child_aliases_across_opengrep_and_verifier() {
        let mut og = make_finding(
            "opengrep",
            Check::Sast,
            Severity::Medium,
            "src/files.ts",
            Some(18),
            "ts.fs.relative-path",
            &["CWE-23"],
            &[],
        );
        og.relevance = Some(FindingRelevance::LowConfidence);

        let mut verifier = make_finding(
            "otto-verifier",
            Check::Sast,
            Severity::High,
            "src/files.ts",
            Some(18),
            "verifier.path-traversal",
            &["CWE-22"],
            &[],
        );
        verifier.reachability = Some(Reachability {
            state: ReachState::FlowReported,
            steps: vec![ReachStep {
                root_index: None,
                symbol: Some("req.query.file".into()),
                path: Some("src/files.ts".into()),
                line: Some(12),
            }],
            truncated: false,
        });

        let mut findings = vec![og, verifier];
        let stats = cluster_and_deduplicate(&mut findings);
        assert_eq!(findings.len(), 1);
        assert_eq!(stats.corroborated_findings, 1);
        assert_eq!(findings[0].engine, "otto-verifier");
        assert!(findings[0].cwe_ids.contains(&"CWE-22".to_string()));
        assert!(findings[0].cwe_ids.contains(&"CWE-23".to_string()));
        assert_eq!(findings[0].relevance, Some(FindingRelevance::Applicable));
        assert_eq!(corroborated_engines(&findings[0]), vec!["opengrep"]);
    }

    #[test]
    fn merges_trivy_and_osv_cve_ghsa_aliases_even_without_line_numbers() {
        let mut trivy = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "package-lock.json",
            None,
            "CVE-2024-99999",
            &["CWE-1321"],
            &["CVE-2024-99999", "GHSA-aaaa-bbbb-cccc"],
        );
        trivy.package_name = Some("lodash".into());
        trivy.installed_version = Some("4.17.20".into());

        let mut osv = make_finding(
            "osv",
            Check::Vulnerability,
            Severity::Critical,
            "package-lock.json",
            Some(120),
            "GHSA-aaaa-bbbb-cccc",
            &[],
            &["GHSA-aaaa-bbbb-cccc", "PYSEC-2024-1"],
        );
        osv.package_name = Some("lodash".into());
        osv.fixed_version = Some("4.17.21".into());
        osv.references = vec!["https://osv.dev/vulnerability/GHSA-aaaa-bbbb-cccc".into()];

        let mut findings = vec![trivy, osv];
        let stats = cluster_and_deduplicate(&mut findings);
        assert_eq!(findings.len(), 1);
        assert_eq!(stats.corroborated_findings, 1);

        let f = &findings[0];
        assert_eq!(f.severity, Severity::Critical);
        assert_eq!(f.line, Some(120));
        assert_eq!(f.installed_version.as_deref(), Some("4.17.20"));
        assert_eq!(f.fixed_version.as_deref(), Some("4.17.21"));
        assert!(f.cve_ids.contains(&"CVE-2024-99999".to_string()));
        assert!(f.cve_ids.contains(&"GHSA-aaaa-bbbb-cccc".to_string()));
        assert!(f.cve_ids.contains(&"PYSEC-2024-1".to_string()));
        assert_eq!(f.cwe_ids, vec!["CWE-1321"]);
        assert_eq!(corroborated_engines(f), vec!["trivy"]);
    }

    #[test]
    fn clusters_trivy_gitleaks_and_native_secrets_without_collapsing_adjacent_env_secrets() {
        // Line 5: AWS key detected by Trivy, Gitleaks, AND otto-secrets -> 1 cluster (3 engines)
        let trivy_aws = make_finding(
            "trivy",
            Check::Secret,
            Severity::Critical,
            ".env",
            Some(5),
            "aws-access-key-id",
            &[],
            &[],
        );
        let gitleaks_aws = make_finding(
            "gitleaks",
            Check::Secret,
            Severity::High,
            ".env",
            Some(5),
            "aws-access-token",
            &["CWE-798"],
            &[],
        );
        let native_aws = make_finding(
            "otto-secrets",
            Check::Secret,
            Severity::Critical,
            ".env",
            Some(5),
            "otto-secret-aws-access-key",
            &["CWE-798"],
            &[],
        );
        // Line 6 (adjacent line!): Stripe key detected by otto-secrets -> MUST stay separate!
        let native_stripe = make_finding(
            "otto-secrets",
            Check::Secret,
            Severity::Critical,
            ".env",
            Some(6),
            "otto-secret-stripe-key",
            &["CWE-798"],
            &[],
        );

        let mut findings = vec![trivy_aws, gitleaks_aws, native_aws, native_stripe];
        let stats = cluster_and_deduplicate(&mut findings);
        assert_eq!(findings.len(), 2);
        assert_eq!(stats.corroborated_findings, 1);

        let aws = findings
            .iter()
            .find(|f| f.line == Some(5))
            .expect("aws finding");
        assert_eq!(aws.severity, Severity::Critical);
        assert_eq!(aws.cwe_ids, vec!["CWE-798"]);
        assert_eq!(corroborated_engines(aws).len(), 2);
        assert!(aws.description.contains("3 independent engines"));

        let stripe = findings
            .iter()
            .find(|f| f.line == Some(6))
            .expect("stripe finding");
        assert!(corroborated_engines(stripe).is_empty());
    }

    #[test]
    fn keeps_findings_separated_when_lines_roots_or_cwes_differ() {
        let a = make_finding(
            "opengrep",
            Check::Sast,
            Severity::High,
            "src/app.ts",
            Some(10),
            "r1",
            &["CWE-89"],
            &[],
        );
        // Another line
        let b = make_finding(
            "gosec",
            Check::Sast,
            Severity::High,
            "src/app.ts",
            Some(14),
            "r2",
            &["CWE-89"],
            &[],
        );
        // Same line, different CWE (XSS vs SQLi) -> separate
        let c = make_finding(
            "gosec",
            Check::Sast,
            Severity::High,
            "src/app.ts",
            Some(10),
            "r3",
            &["CWE-79"],
            &[],
        );
        // Same path & line & CWE, different root -> separate
        let mut d = make_finding(
            "gosec",
            Check::Sast,
            Severity::High,
            "src/app.ts",
            Some(10),
            "r1",
            &["CWE-89"],
            &[],
        );
        d.root = "/other-repo".into();

        let mut findings = vec![a, b, c, d];
        let stats = cluster_and_deduplicate(&mut findings);
        assert_eq!(findings.len(), 4);
        assert_eq!(stats.clusters_merged, 0);
        assert_eq!(stats.corroborated_findings, 0);
    }

    #[test]
    fn same_engine_overlapping_rules_dedup_without_corroboration_or_confidence_boost() {
        let mut r1 = make_finding(
            "opengrep",
            Check::Sast,
            Severity::Medium,
            "src/handler.ts",
            Some(20),
            "ts.sqli.rule-a",
            &["CWE-89"],
            &[],
        );
        r1.relevance = Some(FindingRelevance::LowConfidence);

        let mut r2 = make_finding(
            "opengrep",
            Check::Sast,
            Severity::Medium,
            "src/handler.ts",
            Some(20),
            "owasp.sqli.rule-b",
            &["CWE-89"],
            &[],
        );
        r2.relevance = Some(FindingRelevance::LowConfidence);

        let mut findings = vec![r1, r2];
        let stats = cluster_and_deduplicate(&mut findings);
        assert_eq!(findings.len(), 1);
        assert_eq!(stats.clusters_merged, 1);
        assert_eq!(stats.corroborated_findings, 0);
        assert_eq!(stats.relevance_upgraded, 0);
        assert_eq!(findings[0].relevance, Some(FindingRelevance::LowConfidence));
        assert!(corroborated_engines(&findings[0]).is_empty());
    }

    #[test]
    fn clustering_is_deterministic_regardless_of_input_order_and_fast_at_scale() {
        let mut batch = Vec::with_capacity(2000);
        for i in 0..1000u64 {
            let file = format!("src/mod_{}.go", i % 50);
            let line = (i / 50) * 10 + 1;
            batch.push(make_finding(
                "opengrep",
                Check::Sast,
                Severity::Medium,
                &file,
                Some(line),
                "og-sqli",
                &["CWE-89"],
                &[],
            ));
            batch.push(make_finding(
                "gosec",
                Check::Sast,
                Severity::High,
                &file,
                Some(line),
                "G201",
                &["CWE-89"],
                &[],
            ));
        }

        let mut rev = batch.clone();
        rev.reverse();

        let stats_fwd = cluster_and_deduplicate(&mut batch);
        let stats_rev = cluster_and_deduplicate(&mut rev);

        assert_eq!(stats_fwd.output_findings, 1000);
        assert_eq!(stats_rev.output_findings, 1000);
        assert_eq!(stats_fwd.corroborated_findings, 1000);
        assert_eq!(stats_rev.corroborated_findings, 1000);
        assert_eq!(batch, rev);
        eprintln!(
            "consensus throughput: {} input -> {} output ({} corroborated) in {} us",
            stats_fwd.input_findings,
            stats_fwd.output_findings,
            stats_fwd.corroborated_findings,
            stats_fwd.elapsed_us
        );
        // Should easily finish well under 250ms even in unoptimized debug tests.
        assert!(
            stats_fwd.elapsed_us < 250_000,
            "consensus took {} us for 2000 findings",
            stats_fwd.elapsed_us
        );
    }

    #[test]
    fn canonical_cwe_maps_iter2_alias_groups_and_corroborates_across_engines() {
        assert_eq!(canonical_cwe("CWE-1321"), "CWE-1321");
        assert_eq!(canonical_cwe("CWE-915"), "CWE-1321");
        assert_eq!(canonical_cwe("CWE-1333"), "CWE-1333");
        assert_eq!(canonical_cwe("CWE-400"), "CWE-1333");
        assert_eq!(canonical_cwe("CWE-347"), "CWE-347");
        assert_eq!(canonical_cwe("CWE-345"), "CWE-347");
        assert_eq!(canonical_cwe("CWE-1336"), "CWE-94");
        assert_eq!(canonical_cwe("CWE-502"), "CWE-502");
        assert_eq!(canonical_cwe("CWE-295"), "CWE-295");
        assert_eq!(canonical_cwe("CWE-322"), "CWE-295");
        assert_eq!(canonical_cwe("CWE-829"), "CWE-829");
        assert_eq!(canonical_cwe("CWE-494"), "CWE-829");
        assert_eq!(canonical_cwe("CWE-787"), "CWE-119");

        // Opengrep CWE-1336 SSTI + otto-verifier CWE-94 SSTI cluster & corroborate.
        let og_ssti = make_finding(
            "opengrep",
            Check::Sast,
            Severity::High,
            "app.py",
            Some(12),
            "python.flask.ssti",
            &["CWE-1336"],
            &[],
        );
        let v_ssti = make_finding(
            "otto-verifier",
            Check::Sast,
            Severity::High,
            "app.py",
            Some(12),
            "otto.verifier.python.template-injection",
            &["CWE-94"],
            &[],
        );
        // Opengrep CWE-400 ReDoS + otto-verifier CWE-1333 ReDoS cluster & corroborate.
        let og_redos = make_finding(
            "opengrep",
            Check::Sast,
            Severity::Medium,
            "src/re.ts",
            Some(8),
            "js.redos",
            &["CWE-400"],
            &[],
        );
        let v_redos = make_finding(
            "otto-verifier",
            Check::Sast,
            Severity::Medium,
            "src/re.ts",
            Some(8),
            "otto.verifier.js.redos",
            &["CWE-1333"],
            &[],
        );
        // Opengrep GHA CWE-829 + otto-gha CWE-829 cluster & corroborate.
        let og_gha = make_finding(
            "opengrep",
            Check::Sast,
            Severity::Medium,
            ".github/workflows/ci.yml",
            Some(15),
            "yaml.github-actions.unpinned",
            &["CWE-829"],
            &[],
        );
        let native_gha = make_finding(
            "otto-gha",
            Check::Misconfiguration,
            Severity::Medium,
            ".github/workflows/ci.yml",
            Some(15),
            "otto-gha-unpinned-action",
            &["CWE-829"],
            &[],
        );

        let mut findings = vec![og_ssti, v_ssti, og_redos, v_redos, og_gha, native_gha];
        let stats = cluster_and_deduplicate(&mut findings);
        assert_eq!(findings.len(), 3);
        assert_eq!(stats.corroborated_findings, 3);
    }

    #[test]
    fn transitive_advisory_union_find_merges_cve_ghsa_rustsec_across_four_scanners() {
        // Disjoint endpoints (`trivy` only knows CVE, `cargo-audit` only knows RUSTSEC)
        // linked transitively via `osv-scanner` (CVE + GHSA) and `grype` (GHSA + RUSTSEC).
        let mut trivy = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "Cargo.lock",
            None,
            "CVE-2025-1234",
            &[],
            &["CVE-2025-1234"],
        );
        trivy.package_name = Some("rustls".into());
        trivy.installed_version = Some("0.22.3".into());

        let mut cargo_audit = make_finding(
            "cargo-audit",
            Check::Vulnerability,
            Severity::High,
            "Cargo.lock",
            Some(420),
            "RUSTSEC-2025-0001",
            &[],
            &["RUSTSEC-2025-0001"],
        );
        cargo_audit.package_name = Some("rustls".into());
        cargo_audit.fixed_version = Some("0.23.5".into());
        cargo_audit.fix =
            "Upgrade direct dependency reqwest@0.12.5 (brings in rustls@0.22.3 via app@0.1.0 -> reqwest@0.12.5 -> rustls@0.22.3; fixed in 0.23.5)."
                .into();
        cargo_audit.reachability = Some(Reachability {
            state: ReachState::DependencyOnly,
            steps: vec![
                ReachStep {
                    root_index: None,
                    symbol: Some("app@0.1.0".into()),
                    path: Some("Cargo.lock".into()),
                    line: Some(10),
                },
                ReachStep {
                    root_index: None,
                    symbol: Some("reqwest@0.12.5".into()),
                    path: Some("Cargo.lock".into()),
                    line: Some(200),
                },
                ReachStep {
                    root_index: None,
                    symbol: Some("rustls@0.22.3".into()),
                    path: Some("Cargo.lock".into()),
                    line: Some(420),
                },
            ],
            truncated: false,
        });

        let mut osv = make_finding(
            "osv-scanner",
            Check::Vulnerability,
            Severity::High,
            "Cargo.lock",
            None,
            "GHSA-xxxx-yyyy-zzzz",
            &[],
            &["CVE-2025-1234", "GHSA-xxxx-yyyy-zzzz"],
        );
        osv.package_name = Some("rustls".into());

        let mut grype = make_finding(
            "grype",
            Check::Vulnerability,
            Severity::Critical,
            "Cargo.lock",
            None,
            "GHSA-xxxx-yyyy-zzzz",
            &[],
            &["GHSA-xxxx-yyyy-zzzz", "RUSTSEC-2025-0001"],
        );
        grype.package_name = Some("rustls".into());

        // Forward order (with disjoint endpoints first to prove true union-find, not greedy).
        let mut fwd = vec![
            trivy.clone(),
            cargo_audit.clone(),
            osv.clone(),
            grype.clone(),
        ];
        let stats_fwd = cluster_and_deduplicate(&mut fwd);
        assert_eq!(fwd.len(), 1, "all 4 scanners must union transitively");
        assert_eq!(stats_fwd.corroborated_findings, 1);

        let f = &fwd[0];
        assert_eq!(f.severity, Severity::Critical);
        assert_eq!(f.cve_ids[0], "CVE-2025-1234", "CVE must be listed first");
        assert!(f.cve_ids.contains(&"GHSA-xxxx-yyyy-zzzz".to_string()));
        assert!(f.cve_ids.contains(&"RUSTSEC-2025-0001".to_string()));
        assert_eq!(corroborated_engines(f).len(), 3);
        assert!(f.description.contains("4 independent engines"));
        assert_eq!(f.reachability.as_ref().unwrap().steps.len(), 3);
        assert!(f.fix.contains("Upgrade direct dependency reqwest@0.12.5"));

        // Reversed input order must yield the exact same deterministic finding.
        let mut rev = vec![grype, osv, cargo_audit, trivy];
        cluster_and_deduplicate(&mut rev);
        assert_eq!(fwd, rev);
    }

    #[test]
    fn union_find_merges_go_mod_and_go_sum_while_separating_distinct_packages() {
        let mut go_trivy = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "go.mod",
            Some(7),
            "CVE-2025-5678",
            &[],
            &["CVE-2025-5678", "GO-2025-0001"],
        );
        go_trivy.package_name = Some("golang.org/x/net".into());
        go_trivy.reachability = Some(Reachability {
            state: ReachState::Called,
            steps: vec![ReachStep {
                root_index: None,
                symbol: Some("app.main".into()),
                path: None,
                line: None,
            }],
            truncated: false,
        });

        let mut go_osv = make_finding(
            "osv-scanner",
            Check::Vulnerability,
            Severity::High,
            "go.sum",
            None,
            "GO-2025-0001",
            &[],
            &["GO-2025-0001", "GHSA-1111-2222-3333"],
        );
        go_osv.package_name = Some("golang.org/x/net".into());

        // Same CVE affecting two DIFFERENT packages in Cargo.lock must NOT collapse!
        let mut pkg_a = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "Cargo.lock",
            Some(10),
            "CVE-2025-9999",
            &[],
            &["CVE-2025-9999"],
        );
        pkg_a.package_name = Some("crate-a".into());

        let mut pkg_b = make_finding(
            "osv-scanner",
            Check::Vulnerability,
            Severity::High,
            "Cargo.lock",
            Some(50),
            "CVE-2025-9999",
            &[],
            &["CVE-2025-9999"],
        );
        pkg_b.package_name = Some("crate-b".into());

        let mut findings = vec![go_trivy, go_osv, pkg_a, pkg_b];
        let stats = cluster_and_deduplicate(&mut findings);
        assert_eq!(findings.len(), 3);
        assert_eq!(stats.corroborated_findings, 1);

        let x_net = findings
            .iter()
            .find(|f| f.package_name.as_deref() == Some("golang.org/x/net"))
            .expect("x/net merged finding");
        assert_eq!(
            x_net.reachability.as_ref().unwrap().state,
            ReachState::Called
        );
        assert!(x_net.cve_ids.contains(&"CVE-2025-5678".to_string()));
        assert!(x_net.cve_ids.contains(&"GO-2025-0001".to_string()));
        assert!(x_net.cve_ids.contains(&"GHSA-1111-2222-3333".to_string()));
    }

    #[test]
    fn advisory_dsu_keeps_multi_version_installs_distinct_while_corroborating_same_version() {
        // Two different installed versions of `lodash` sharing the same CVE in `package-lock.json`
        // must stay distinct, while Trivy + OSV-Scanner on the SAME `(lodash, 4.17.15)` merge!
        let mut trivy_15 = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "package-lock.json",
            Some(120),
            "CVE-2021-23337",
            &[],
            &["CVE-2021-23337"],
        );
        trivy_15.package_name = Some("lodash".into());
        trivy_15.installed_version = Some("4.17.15".into());

        let mut osv_15 = make_finding(
            "osv-scanner",
            Check::Vulnerability,
            Severity::High,
            "package-lock.json",
            None,
            "GHSA-35jh-r3h4-6jhm",
            &[],
            &["GHSA-35jh-r3h4-6jhm", "CVE-2021-23337"],
        );
        osv_15.package_name = Some("lodash".into());
        osv_15.installed_version = Some("4.17.15".into());

        let mut trivy_20 = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "package-lock.json",
            Some(480),
            "CVE-2021-23337",
            &[],
            &["CVE-2021-23337"],
        );
        trivy_20.package_name = Some("lodash".into());
        trivy_20.installed_version = Some("4.17.20".into());

        let mut grype_20 = make_finding(
            "grype",
            Check::Vulnerability,
            Severity::High,
            "package-lock.json",
            Some(480),
            "GHSA-35jh-r3h4-6jhm",
            &[],
            &["GHSA-35jh-r3h4-6jhm", "CVE-2021-23337"],
        );
        grype_20.package_name = Some("lodash".into());
        grype_20.installed_version = Some("4.17.20".into());

        let mut findings = vec![trivy_15, osv_15, trivy_20, grype_20];
        let stats = cluster_and_deduplicate(&mut findings);

        assert_eq!(
            findings.len(),
            2,
            "lodash@4.17.15 and lodash@4.17.20 must stay distinct"
        );
        assert_eq!(stats.corroborated_findings, 2);

        let v15 = findings
            .iter()
            .find(|f| f.installed_version.as_deref() == Some("4.17.15"))
            .expect("lodash@4.17.15 present");
        let v20 = findings
            .iter()
            .find(|f| f.installed_version.as_deref() == Some("4.17.20"))
            .expect("lodash@4.17.20 present");
        assert_eq!(corroborated_engines(v15), vec!["osv-scanner"]);
        assert_eq!(corroborated_engines(v20), vec!["grype"]);
    }

    #[test]
    fn iac_cwe_aliases_corroborate_otto_iac_with_trivy_misconfig() {
        assert_eq!(canonical_cwe("CWE-284"), "CWE-732");
        assert_eq!(canonical_cwe("CWE-250"), "CWE-732");
        assert_eq!(canonical_cwe("CWE-732"), "CWE-732");
        assert_eq!(canonical_cwe("CWE-311"), "CWE-311");
        assert_eq!(canonical_cwe("CWE-312"), "CWE-311");
        assert_eq!(canonical_cwe("CWE-770"), "CWE-1333");

        let otto_tf = make_finding(
            "otto-iac",
            Check::Misconfiguration,
            Severity::High,
            "infra/main.tf",
            Some(12),
            "otto-iac-tf-public-db",
            &["CWE-284"],
            &[],
        );
        let trivy_tf = make_finding(
            "trivy",
            Check::Misconfiguration,
            Severity::High,
            "infra/main.tf",
            Some(12),
            "AVD-AWS-0180",
            &["CWE-732"],
            &[],
        );
        let mut findings = vec![otto_tf, trivy_tf];
        let stats = cluster_and_deduplicate(&mut findings);
        assert_eq!(findings.len(), 1);
        assert_eq!(stats.corroborated_findings, 1);
        assert!(findings[0].description.contains("2 independent engines"));
    }

    #[test]
    fn polyglot_sibling_manifests_and_maven_reactor_rollups_deduplicate() {
        assert!(is_sca_manifest_path("Gemfile.lock"));
        assert!(is_sca_manifest_path("composer.lock"));
        assert!(is_sca_manifest_path("app/Web.csproj"));
        assert!(is_sca_manifest_path("pom.xml"));
        assert!(is_sca_manifest_path("bun.lock"));

        // Sibling Gemfile + Gemfile.lock in same directory collapse into 1 finding.
        let mut gem_lock = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "Gemfile.lock",
            Some(12),
            "CVE-2024-34342",
            &[],
            &["CVE-2024-34342"],
        );
        gem_lock.package_name = Some("nokogiri".into());
        gem_lock.installed_version = Some("1.16.0".into());

        let mut gem_manifest = make_finding(
            "osv-scanner",
            Check::Vulnerability,
            Severity::High,
            "Gemfile",
            None,
            "GHSA-abcd-1234-efgh",
            &[],
            &["CVE-2024-34342", "GHSA-abcd-1234-efgh"],
        );
        gem_manifest.package_name = Some("nokogiri".into());
        gem_manifest.installed_version = Some("1.16.0".into());

        let mut ruby_findings = vec![gem_lock, gem_manifest];
        cluster_and_deduplicate(&mut ruby_findings);
        assert_eq!(ruby_findings.len(), 1);

        // Unlocated parent Maven reactor pom.xml rollup is dropped when child pom.xml:73 exists.
        let mut parent_pom = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "pom.xml",
            None,
            "CVE-2026-102554",
            &[],
            &["CVE-2026-102554"],
        );
        parent_pom.package_name = Some("com.google.guava:guava".into());
        parent_pom.installed_version = Some("33.4.7-jre".into());

        let mut child_pom = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "balance-adjustment-integration/pom.xml",
            Some(73),
            "CVE-2026-102554",
            &[],
            &["CVE-2026-102554"],
        );
        child_pom.package_name = Some("com.google.guava:guava".into());
        child_pom.installed_version = Some("33.4.7-jre".into());

        let mut maven_findings = vec![parent_pom, child_pom];
        let stats = cluster_and_deduplicate(&mut maven_findings);
        assert_eq!(maven_findings.len(), 1);
        assert_eq!(
            maven_findings[0].path,
            "balance-adjustment-integration/pom.xml"
        );
        assert_eq!(maven_findings[0].line, Some(73));
        assert_eq!(stats.findings_deduplicated, 1);

        // Symmetric case: parent `pom.xml:60` declares dependency, child `sub/pom.xml:None` inherits it.
        let mut parent_decl = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "pom.xml",
            Some(60),
            "CVE-2026-102554",
            &[],
            &["CVE-2026-102554"],
        );
        parent_decl.package_name = Some("com.google.guava:guava".into());
        parent_decl.installed_version = Some("33.5.0-jre".into());

        let mut child_inherited = make_finding(
            "trivy",
            Check::Vulnerability,
            Severity::High,
            "config-server-client-java/pom.xml",
            None,
            "CVE-2026-102554",
            &[],
            &["CVE-2026-102554"],
        );
        child_inherited.package_name = Some("com.google.guava:guava".into());
        child_inherited.installed_version = Some("33.5.0-jre".into());

        let mut inherited_findings = vec![child_inherited, parent_decl];
        let stats2 = cluster_and_deduplicate(&mut inherited_findings);
        assert_eq!(inherited_findings.len(), 1);
        assert_eq!(inherited_findings[0].path, "pom.xml");
        assert_eq!(inherited_findings[0].line, Some(60));
        assert_eq!(stats2.findings_deduplicated, 1);
    }
}
