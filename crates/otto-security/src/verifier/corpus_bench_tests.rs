//! End-to-end polyglot security corpus benchmark verification test.
//!
//! Runs Otto's native zero-external-binary pipeline (`verifier::verify_sast_findings`,
//! `secrets_scanner::scan_roots_blocking`, `gha_scanner::scan_roots_blocking`, and
//! `consensus::cluster_and_deduplicate`) across realistic True-Positive (TP) and
//! True-Negative (TN) fixtures covering TS/Express, Python/Flask, Go, Rust, GitHub
//! Actions, and Secrets — measuring exact TP, FP, FN, Precision, Recall, F1, and
//! wall-clock latency in ms.

use std::time::Instant;

use tokio_util::sync::CancellationToken;

use crate::audit_notes;
use crate::consensus::{canonical_cwe, cluster_and_deduplicate};
use crate::gha_scanner;
use crate::secrets_scanner;
use crate::verifier::{verify_sast_findings, verify_sast_findings_with_options, VerifyOptions};
use crate::{Finding, FindingRelevance, ScanSettings};

struct ExpectedTp {
    label: &'static str,
    path: &'static str,
    expected_canonical_cwe: &'static str,
}

fn finding_matches_cwe(f: &Finding, expected_canonical: &str) -> bool {
    let want = canonical_cwe(expected_canonical);
    f.cwe_ids.iter().any(|c| canonical_cwe(c) == want)
}

#[test]
fn end_to_end_polyglot_corpus_achieves_snyk_parity_and_beyond_with_zero_fps() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // -------------------------------------------------------------------------
    // 1. TypeScript / Express: TPs + Safe TNs
    // -------------------------------------------------------------------------
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("src/ts_vulns.ts"),
        r#"import express from "express";
import { exec } from "child_process";
import fs from "fs";
import axios from "axios";
import jwt from "jsonwebtoken";

export function sqliHandler(req: any, db: any) {
    const id = req.query.id;
    return db.query("SELECT * FROM users WHERE id = " + id);
}

export function cmdiHandler(req: any) {
    const host = req.query.host;
    return exec("ping -c 1 " + host);
}

export function xssHandler(req: any, res: any) {
    const q = req.query.q;
    res.send("<h1>" + q + "</h1>");
}

export function pathHandler(req: any) {
    const f = req.query.file;
    return fs.readFileSync(f, "utf8");
}

export function deepMerge(target: any, src: any) {
    for (const key in src) {
        if (typeof src[key] === "object" && src[key] !== null) {
            target[key] = target[key] || {};
            deepMerge(target[key], src[key]);
        } else {
            target[key] = src[key];
        }
    }
    return target;
}

export function protoDirect(obj: any, req: any) {
    obj.__proto__.isAdmin = req.body.flag;
}

export function redosDynamic(req: any) {
    const pat = req.query.pattern;
    return new RegExp(pat).test("input");
}

export function redosStatic(input: string) {
    const evilRe = /^([a-zA-Z0-9]+)+$/;
    return evilRe.test(input);
}

export function jwtUnverified(req: any) {
    const token = req.headers.authorization;
    return jwt.decode(token);
}

export function jwtAlgNone(req: any) {
    const token = req.headers.authorization;
    return jwt.verify(token, process.env.JWT_SECRET!, { algorithms: ["none"] });
}

export function jwtHardcoded(payload: any) {
    return jwt.sign(payload, "prod-hardcoded-jwt-secret-9921");
}

export function openRedirect(req: any, res: any) {
    const next = req.query.next;
    res.redirect(next);
}

export async function ssrfAxios(req: any) {
    const target = req.query.url;
    return await axios.get(target);
}

export async function ssrfFetch(req: any) {
    const webhook = req.body.webhook;
    return await fetch(webhook);
}
"#,
    )
    .unwrap();

    std::fs::write(
        root.join("src/ts_safe.ts"),
        r#"import fs from "fs";
import path from "path";
import axios from "axios";
import jwt from "jsonwebtoken";
import DOMPurify from "dompurify";
import escapeRegExp from "lodash/escapeRegExp";

const ALLOWED_REDIRECTS = ["/home", "/dashboard", "/settings"];
const ALLOWED_HOSTS = ["api.example.com", "cdn.example.com"];

export function safeSql(req: any, db: any) {
    const id = req.query.id;
    return db.query("SELECT * FROM users WHERE id = $1", [id]);
}

export function safeXss(req: any, res: any) {
    const clean = DOMPurify.sanitize(req.query.q);
    res.send(clean);
}

export function safePath(req: any) {
    const resolved = path.resolve("/var/uploads", req.query.file);
    if (!resolved.startsWith("/var/uploads/")) {
        return null;
    }
    return fs.readFileSync(resolved, "utf8");
}

export function safeMerge(target: any, src: any) {
    for (const key in src) {
        if (key === "__proto__" || key === "constructor" || key === "prototype") {
            continue;
        }
        if (typeof src[key] === "object" && src[key] !== null) {
            target[key] = target[key] || {};
            safeMerge(target[key], src[key]);
        } else {
            target[key] = src[key];
        }
    }
    return target;
}

export function safeRegex(req: any, email: string) {
    const emailRe = /^[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}$/;
    const escaped = escapeRegExp(req.query.q);
    const dynRe = new RegExp("^" + escaped + "$");
    return emailRe.test(email) && dynRe.test(email);
}

export function safeJwt(req: any) {
    const token = req.headers.authorization;
    return jwt.verify(token, process.env.JWT_SECRET!, { algorithms: ["HS256"] });
}

export function safeRedirectAllowlist(req: any, res: any) {
    const next = req.query.next;
    if (ALLOWED_REDIRECTS.includes(next)) {
        res.redirect(next);
    }
}

export function safeRedirectRelative(req: any, res: any) {
    const next = req.query.next;
    if (next.startsWith("/") && !next.startsWith("//")) {
        res.redirect(next);
    }
}

export async function safeSsrfAllowlist(req: any) {
    const raw = req.query.url;
    const parsed = new URL(raw);
    if (!ALLOWED_HOSTS.includes(parsed.hostname)) {
        return null;
    }
    return await fetch(parsed.toString());
}

export async function safeSsrfFixedHost(req: any) {
    const id = req.params.id;
    return await axios.get("https://api.example.com/v1/users/" + id);
}
"#,
    )
    .unwrap();

    // -------------------------------------------------------------------------
    // 2. Python / Flask: TPs + Safe TNs
    // -------------------------------------------------------------------------
    std::fs::write(
        root.join("src/py_vulns.py"),
        r#"import os
import ssl
import pickle
import yaml
import hashlib
import requests
import urllib3
import jinja2
from flask import Flask, request, render_template_string

app = Flask(__name__)

@app.route("/sqli")
def py_sqli(cursor):
    name = request.args.get("name")
    cursor.execute("SELECT * FROM users WHERE name = '" + name + "'")

@app.route("/cmdi")
def py_cmdi():
    folder = request.args.get("dir")
    os.system("ls " + folder)

@app.route("/ssti")
def py_ssti():
    tpl = request.args.get("tpl")
    return render_template_string(tpl)

@app.route("/ssti-jinja")
def py_ssti_jinja():
    t = request.args.get("t")
    return jinja2.Template(t).render()

@app.route("/deser-pickle", methods=["POST"])
def py_pickle():
    return pickle.loads(request.data)

@app.route("/deser-yaml", methods=["POST"])
def py_yaml():
    return yaml.load(request.data, Loader=yaml.Loader)

def py_tls_requests():
    url = "https://internal.api/v1/data"
    return requests.get(url, verify=False)


def py_tls_ssl():
    # Unverified SSL context
    ctx = ssl._create_unverified_context()
    return ctx


def py_tls_urllib3():
    # Disabled cert verification in urllib3
    return urllib3.PoolManager(cert_reqs="CERT_NONE")


def py_weak_hash(password):
    return hashlib.md5(password.encode()).hexdigest()
"#,
    )
    .unwrap();

    std::fs::write(
        root.join("src/py_safe.py"),
        r#"import yaml
import hashlib
import requests
import urllib3
from flask import Flask, jsonify, request, render_template, render_template_string

app = Flask(__name__)

@app.route("/safe-sql")
def py_safe_sql(cursor):
    name = request.args.get("name")
    cursor.execute("SELECT * FROM users WHERE name = %s", (name,))

@app.route("/safe-tpl")
def py_safe_tpl():
    name = request.args.get("name")
    return render_template("profile.html", name=name)

@app.route("/safe-tpl-static")
def py_safe_tpl_static():
    name = request.args.get("name")
    return render_template_string("<h1>Hello {{ name }}</h1>", name=name)

@app.route("/safe-yaml", methods=["POST"])
def py_safe_yaml():
    a = yaml.safe_load(request.data)
    b = yaml.load(request.data, Loader=yaml.SafeLoader)
    return jsonify({"a": a, "b": b})

def py_safe_tls():
    r = requests.get("https://api.example.com/health", verify=True)
    pool = urllib3.PoolManager(cert_reqs="CERT_REQUIRED")
    return r, pool

def py_safe_hash(data):
    checksum = hashlib.md5(data, usedforsecurity=False).hexdigest()
    digest = hashlib.sha256(data).hexdigest()
    return checksum, digest
"#,
    )
    .unwrap();

    // -------------------------------------------------------------------------
    // 3. Go: TPs + Safe TNs
    // -------------------------------------------------------------------------
    std::fs::write(
        root.join("src/go_vulns.go"),
        r#"package app

import (
    "crypto/md5"
    "database/sql"
    "net/http"
    "os"
    "os/exec"
)

func VulnHandlers(db *sql.DB, r *http.Request) {
    id := r.URL.Query().Get("id")
    _, _ = db.Query("SELECT * FROM users WHERE id = " + id)

    cmd := r.URL.Query().Get("cmd")
    _ = exec.Command("sh", "-c", cmd).Run()

    file := r.URL.Query().Get("file")
    _, _ = os.ReadFile(file)

    _ = md5.New()
}
"#,
    )
    .unwrap();

    std::fs::write(
        root.join("src/go_safe.go"),
        r#"package app

import (
    "crypto/sha256"
    "database/sql"
    "net/http"
    "os"
    "path/filepath"
    "strings"
)

func SafeHandlers(db *sql.DB, r *http.Request) {
    id := r.URL.Query().Get("id")
    _, _ = db.Query("SELECT * FROM users WHERE id = $1", id)

    file := r.URL.Query().Get("file")
    clean := filepath.Clean(filepath.Join("/srv/uploads", file))
    if !strings.HasPrefix(clean, "/srv/uploads/") {
        return
    }
    _, _ = os.ReadFile(clean)

    _ = sha256.New()
}
"#,
    )
    .unwrap();

    // -------------------------------------------------------------------------
    // 4. Rust (Snyk Code 0% recall blind spot!): TPs + Safe TNs
    // -------------------------------------------------------------------------
    std::fs::write(
        root.join("src/rust_vulns.rs"),
        r#"use std::process::Command;

pub fn rust_cmdi(host: &str) {
    let _ = Command::new("sh")
        .arg("-c")
        .arg(format!("ping -c 1 {}", host))
        .output();
}

pub fn rust_sqli(name: &str) -> String {
    format!("SELECT * FROM users WHERE name = '{}'", name)
}

pub fn rust_tls_bypass() {
    let _ = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build();
}

pub fn rust_unsafe_transmute(raw: &[u8]) -> u64 {
    unsafe { std::mem::transmute::<&[u8], &u64>(raw) }.to_owned()
}
"#,
    )
    .unwrap();

    std::fs::write(
        root.join("src/rust_safe.rs"),
        r#"use std::process::Command;

pub fn rust_safe_cmd(host: &str) {
    let _ = Command::new("ping").arg("-c").arg("1").arg(host).output();
    let _ = Command::new("sh").arg("-c").arg("echo healthy").output();
}

pub fn rust_safe_sql(name: &str) {
    let _ = sqlx::query("SELECT * FROM users WHERE name = $1").bind(name);
    let _ = format!("SELECT * FROM users WHERE id = {}", 42);
    let _ = format!("Select an option for {}", name);
}

pub fn rust_safe_tls() {
    let insecure = false;
    let _ = reqwest::Client::builder()
        .danger_accept_invalid_certs(insecure)
        .build();
}

pub fn rust_safe_parse(raw: &[u8]) -> Option<u32> {
    if raw.len() != std::mem::size_of::<u32>() {
        return None;
    }
    let arr: [u8; 4] = raw.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

pub fn rust_safe_guarded_transmute(raw: [u8; 4]) -> f32 {
    if std::mem::size_of::<[u8; 4]>() != std::mem::size_of::<f32>() {
        return 0.0;
    }
    unsafe { std::mem::transmute::<[u8; 4], f32>(raw) }
}
"#,
    )
    .unwrap();

    // -------------------------------------------------------------------------
    // 5. GitHub Actions (Snyk Code 0% recall blind spot!): TPs + Safe TNs
    // -------------------------------------------------------------------------
    std::fs::create_dir_all(root.join(".github/workflows")).unwrap();
    std::fs::write(
        root.join(".github/workflows/vuln.yml"),
        r#"name: Vulnerable CI
on:
  pull_request_target:
permissions:
  contents: write
env:
  DEPLOY_TOKEN: "gh_prod_deploy_token_7a8b9c0d1e2f3a"
jobs:
  ci:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@b4ffde65f46336ab88eb53be808477a3936bae11
        with:
          ref: ${{ github.event.pull_request.head.sha }}
      - uses: third-party/deploy-action@v3
      - name: Script injection
        run: |
          echo "Building PR: ${{ github.event.pull_request.title }}"
      - name: Env injection
        run: |
          echo "BRANCH=${{ github.head_ref }}" >> "$GITHUB_ENV"
"#,
    )
    .unwrap();

    std::fs::write(
        root.join(".github/workflows/safe.yml"),
        r#"name: Hardened CI
on:
  pull_request:
permissions:
  contents: read
env:
  DEPLOY_TOKEN: ${{ secrets.DEPLOY_TOKEN }}
jobs:
  ci:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@b4ffde65f46336ab88eb53be808477a3936bae11
      - uses: ./local-lint-action
      - name: Safe title log
        env:
          PR_TITLE: ${{ github.event.pull_request.title }}
        run: |
          echo "Building PR: $PR_TITLE"
          echo "NODE_ENV=production" >> "$GITHUB_ENV"
"#,
    )
    .unwrap();

    // -------------------------------------------------------------------------
    // 6. Secrets: TPs + Safe TNs
    // -------------------------------------------------------------------------
    let secrets_vuln = format!(
        "AWS_ACCESS_KEY_ID={}7X9K2M4P8Q3R5T1W\nSTRIPE_KEY={}live_9aB3cD5eF7gH9iJ1kL3mN5oP\nDATABASE_URL=postgres://admin:S3cur3Pr0dPass99!@prod-db.internal:5432/app\n-----BEGIN {}-----\nMIIEpAIBAAKCAQEA7VZn6v2k9q3xLmNpQrStUvWxYz\n-----END {}-----\n",
        "AKIA", "sk_", "RSA PRIVATE KEY", "RSA PRIVATE KEY"
    );
    std::fs::write(root.join("secrets_vuln.env"), secrets_vuln).unwrap();

    let secrets_safe = format!(
        "AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE\nDATABASE_URL=postgres://user:${{DB_PASSWORD}}@localhost:5432/app\nAPI_KEY=your_api_key_placeholder\n-----BEGIN {}-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA\n-----END {}-----\n",
        "PUBLIC KEY", "PUBLIC KEY"
    );
    std::fs::write(root.join("secrets_safe.env"), secrets_safe).unwrap();

    // -------------------------------------------------------------------------
    // Execute full Otto native security pipeline and measure latency
    // -------------------------------------------------------------------------
    let started = Instant::now();
    let settings = ScanSettings::default();
    let cancel = CancellationToken::new();
    let roots = vec![root.to_path_buf()];

    let mut findings: Vec<Finding> = Vec::new();
    let sast_stats = verify_sast_findings(root, &mut findings, true);
    let (_sec_run, mut sec_findings) =
        secrets_scanner::scan_roots_blocking(&roots, &settings, &cancel).unwrap();
    findings.append(&mut sec_findings);
    let (gha_run, mut gha_findings) = gha_scanner::scan_roots_blocking(&roots, &settings, &cancel)
        .unwrap()
        .expect("gha_scanner must emit EngineRun when .github/workflows exist");
    findings.append(&mut gha_findings);
    let consensus_stats = cluster_and_deduplicate(&mut findings);
    let total_ms = started.elapsed().as_millis();

    // -------------------------------------------------------------------------
    // Score against Ground-Truth TP + TN Corpus
    // -------------------------------------------------------------------------
    let expected_tps: &[ExpectedTp] = &[
        // TS / Express (13 distinct classes)
        ExpectedTp {
            label: "TS SQLi",
            path: "src/ts_vulns.ts",
            expected_canonical_cwe: "CWE-89",
        },
        ExpectedTp {
            label: "TS CMDi",
            path: "src/ts_vulns.ts",
            expected_canonical_cwe: "CWE-78",
        },
        ExpectedTp {
            label: "TS XSS",
            path: "src/ts_vulns.ts",
            expected_canonical_cwe: "CWE-79",
        },
        ExpectedTp {
            label: "TS Path",
            path: "src/ts_vulns.ts",
            expected_canonical_cwe: "CWE-22",
        },
        ExpectedTp {
            label: "TS ProtoPollution",
            path: "src/ts_vulns.ts",
            expected_canonical_cwe: "CWE-1321",
        },
        ExpectedTp {
            label: "TS ReDoS",
            path: "src/ts_vulns.ts",
            expected_canonical_cwe: "CWE-1333",
        },
        ExpectedTp {
            label: "TS JWT",
            path: "src/ts_vulns.ts",
            expected_canonical_cwe: "CWE-347",
        },
        ExpectedTp {
            label: "TS OpenRedirect",
            path: "src/ts_vulns.ts",
            expected_canonical_cwe: "CWE-601",
        },
        ExpectedTp {
            label: "TS SSRF",
            path: "src/ts_vulns.ts",
            expected_canonical_cwe: "CWE-918",
        },
        // Python / Flask
        ExpectedTp {
            label: "Py SQLi",
            path: "src/py_vulns.py",
            expected_canonical_cwe: "CWE-89",
        },
        ExpectedTp {
            label: "Py CMDi",
            path: "src/py_vulns.py",
            expected_canonical_cwe: "CWE-78",
        },
        ExpectedTp {
            label: "Py SSTI",
            path: "src/py_vulns.py",
            expected_canonical_cwe: "CWE-1336",
        },
        ExpectedTp {
            label: "Py Deser",
            path: "src/py_vulns.py",
            expected_canonical_cwe: "CWE-502",
        },
        ExpectedTp {
            label: "Py TLS Bypass",
            path: "src/py_vulns.py",
            expected_canonical_cwe: "CWE-295",
        },
        ExpectedTp {
            label: "Py WeakHash",
            path: "src/py_vulns.py",
            expected_canonical_cwe: "CWE-328",
        },
        // Go
        ExpectedTp {
            label: "Go SQLi",
            path: "src/go_vulns.go",
            expected_canonical_cwe: "CWE-89",
        },
        ExpectedTp {
            label: "Go CMDi",
            path: "src/go_vulns.go",
            expected_canonical_cwe: "CWE-78",
        },
        ExpectedTp {
            label: "Go Path",
            path: "src/go_vulns.go",
            expected_canonical_cwe: "CWE-22",
        },
        ExpectedTp {
            label: "Go WeakHash",
            path: "src/go_vulns.go",
            expected_canonical_cwe: "CWE-328",
        },
        // Rust (Snyk 0% recall blind spot!)
        ExpectedTp {
            label: "Rust CMDi",
            path: "src/rust_vulns.rs",
            expected_canonical_cwe: "CWE-78",
        },
        ExpectedTp {
            label: "Rust SQLi",
            path: "src/rust_vulns.rs",
            expected_canonical_cwe: "CWE-89",
        },
        ExpectedTp {
            label: "Rust TLS Bypass",
            path: "src/rust_vulns.rs",
            expected_canonical_cwe: "CWE-295",
        },
        ExpectedTp {
            label: "Rust UnsafeTransmute",
            path: "src/rust_vulns.rs",
            expected_canonical_cwe: "CWE-119",
        },
        // GitHub Actions (Snyk 0% recall blind spot!)
        ExpectedTp {
            label: "GHA ScriptInjection",
            path: ".github/workflows/vuln.yml",
            expected_canonical_cwe: "CWE-78",
        },
        ExpectedTp {
            label: "GHA PwnRequest",
            path: ".github/workflows/vuln.yml",
            expected_canonical_cwe: "CWE-829",
        },
        ExpectedTp {
            label: "GHA ExcessivePerms",
            path: ".github/workflows/vuln.yml",
            expected_canonical_cwe: "CWE-732",
        },
        ExpectedTp {
            label: "GHA EnvInjection",
            path: ".github/workflows/vuln.yml",
            expected_canonical_cwe: "CWE-94",
        },
        ExpectedTp {
            label: "GHA HardcodedSecret",
            path: ".github/workflows/vuln.yml",
            expected_canonical_cwe: "CWE-798",
        },
        // Secrets
        ExpectedTp {
            label: "Secrets Hardcoded",
            path: "secrets_vuln.env",
            expected_canonical_cwe: "CWE-798",
        },
    ];

    let tn_files: &[&str] = &[
        "src/ts_safe.ts",
        "src/py_safe.py",
        "src/go_safe.go",
        "src/rust_safe.rs",
        ".github/workflows/safe.yml",
        "secrets_safe.env",
    ];

    let mut tp = 0usize;
    let mut missing: Vec<&str> = Vec::new();
    for exp in expected_tps {
        let hit = findings
            .iter()
            .any(|f| f.path == exp.path && finding_matches_cwe(f, exp.expected_canonical_cwe));
        if hit {
            tp += 1;
        } else {
            missing.push(exp.label);
        }
    }
    let fn_count = missing.len();

    let fp_findings: Vec<&Finding> = findings
        .iter()
        .filter(|f| tn_files.contains(&f.path.as_str()))
        .collect();
    let fp = fp_findings.len();

    // Verify specific multi-instance detectors inside TP files too!
    let ts_proto_hits = findings
        .iter()
        .filter(|f| f.path == "src/ts_vulns.ts" && finding_matches_cwe(f, "CWE-1321"))
        .count();
    let ts_redos_hits = findings
        .iter()
        .filter(|f| f.path == "src/ts_vulns.ts" && finding_matches_cwe(f, "CWE-1333"))
        .count();
    let ts_jwt_hits = findings
        .iter()
        .filter(|f| f.path == "src/ts_vulns.ts" && finding_matches_cwe(f, "CWE-347"))
        .count();
    let py_tls_hits = findings
        .iter()
        .filter(|f| f.path == "src/py_vulns.py" && finding_matches_cwe(f, "CWE-295"))
        .count();
    let py_deser_hits = findings
        .iter()
        .filter(|f| f.path == "src/py_vulns.py" && finding_matches_cwe(f, "CWE-502"))
        .count();
    let secret_hits = findings
        .iter()
        .filter(|f| f.path == "secrets_vuln.env")
        .count();

    let precision = if tp + fp == 0 {
        1.0
    } else {
        tp as f64 / (tp + fp) as f64
    };
    let recall = if tp + fn_count == 0 {
        1.0
    } else {
        tp as f64 / (tp + fn_count) as f64
    };
    let f1 = if precision + recall == 0.0 {
        0.0
    } else {
        2.0 * precision * recall / (precision + recall)
    };

    eprintln!(
        "OTTO POLYGLOT CORPUS BENCHMARK: TP={tp}/{} FP={fp} FN={fn_count} Precision={:.1}% Recall={:.1}% F1={:.1}% TotalLatency={}ms (SAST={}ms, GHA={}ms, Consensus={}us, Findings={}->{}, Corroborated={})",
        expected_tps.len(),
        precision * 100.0,
        recall * 100.0,
        f1 * 100.0,
        total_ms,
        sast_stats.wall_ms,
        gha_run.metrics.wall_ms,
        consensus_stats.elapsed_us,
        consensus_stats.input_findings,
        consensus_stats.output_findings,
        consensus_stats.corroborated_findings,
    );

    assert!(
        missing.is_empty(),
        "missed expected TPs: {missing:?}\nall findings: {findings:#?}"
    );
    assert!(
        fp_findings.is_empty(),
        "false positives on safe TN files: {fp_findings:#?}"
    );
    assert!(
        ts_proto_hits >= 2,
        "expected >=2 TS prototype pollution hits (deepMerge + __proto__), got {ts_proto_hits}"
    );
    assert!(
        ts_redos_hits >= 2,
        "expected >=2 TS ReDoS hits (dynamic RegExp + static nested quantifier), got {ts_redos_hits}"
    );
    assert!(
        ts_jwt_hits >= 3,
        "expected >=3 TS JWT hits (decode + alg:none + hardcoded secret), got {ts_jwt_hits}"
    );
    assert!(
        py_tls_hits >= 3,
        "expected >=3 Python TLS bypass hits (requests + ssl + urllib3), got {py_tls_hits}"
    );
    assert!(
        py_deser_hits >= 2,
        "expected >=2 Python unsafe deser hits (pickle + yaml.Loader), got {py_deser_hits}"
    );
    assert!(
        secret_hits >= 4,
        "expected >=4 secret hits (AWS + Stripe + DB URI + PEM), got {secret_hits}"
    );
    // Also verify raw secret redaction across ALL findings!
    for f in &findings {
        assert!(!f.description.contains("S3cur3Pr0dPass99!"));
        assert!(!f
            .description
            .contains("gh_prod_deploy_token_7a8b9c0d1e2f3a"));
        assert!(!f.fingerprint.contains("S3cur3Pr0dPass99!"));
    }
}

fn is_default_visible(f: &Finding) -> bool {
    !matches!(
        f.relevance,
        Some(
            FindingRelevance::LowConfidence
                | FindingRelevance::Unreachable
                | FindingRelevance::RuntimeMitigated
        )
    )
}

fn run_native_visible_sast(root: &std::path::Path) -> Vec<Finding> {
    let mut findings: Vec<Finding> = Vec::new();
    let stats = verify_sast_findings_with_options(
        root,
        &mut findings,
        &VerifyOptions {
            excludes: &[],
            selected_files: None,
            augment: true,
            cancel: None,
        },
    );
    let empty_cfg = serde_json::json!({ "rules": [] });
    audit_notes::mark_sast(
        root,
        &mut findings,
        &empty_cfg,
        &stats.quiet_lines,
        &stats.guessed_lines,
    );
    audit_notes::record::mark(&mut findings);
    let _ = cluster_and_deduplicate(&mut findings);
    findings.into_iter().filter(is_default_visible).collect()
}

fn write_fixture(root: &std::path::Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

#[test]
fn ten_language_snyk_parity_corpus_with_cross_file_flows_and_zero_fps() {
    struct SuiteCase<'a> {
        lang: &'a str,
        files: &'a [(&'a str, &'a str)],
        expected_tps: &'a [(&'a str, &'a str, &'a str)], // (label, rel_path, canonical_cwe)
        tn_files: &'a [&'a str],
    }

    let suites: &[SuiteCase<'_>] = &[
        // 1. JS / TS / Angular + cross-file SQLi & SSRF
        SuiteCase {
            lang: "js_ts",
            files: &[
                (
                    "src/routes/accountController.ts",
                    r#"import express from "express";
import { lookupAccount } from "../services/accountService";
const router = express.Router();
router.get("/accounts", async (req: any, res: any) => {
    res.json(await lookupAccount(req.query.email));
});
"#,
                ),
                (
                    "src/services/accountService.ts",
                    r#"import { queryAccount } from "../dao/accountDao";
export async function lookupAccount(email: string) {
    return queryAccount(email.trim());
}
"#,
                ),
                (
                    "src/dao/accountDao.ts",
                    r#"import { Pool } from "pg";
const pool = new Pool();
export async function queryAccount(email: string) {
    return pool.query("SELECT id FROM accounts WHERE email = '" + email + "'");
}
"#,
                ),
                (
                    "src/routes/webhookController.ts",
                    r#"import express from "express";
import { postHook } from "../services/httpClient";
const router = express.Router();
router.post("/hook", async (req: any, res: any) => {
    res.json(await postHook(req.body.url));
});
"#,
                ),
                (
                    "src/services/httpClient.ts",
                    r#"import axios from "axios";
export async function postHook(target: string) {
    return axios.post(target, { ok: true });
}
"#,
                ),
                (
                    "src/angular_comp.ts",
                    r#"import { Component, Input } from "@angular/core";
import { DomSanitizer, SafeHtml } from "@angular/platform-browser";
@Component({ selector: "app-banner", template: "" })
export class BannerComponent {
    @Input() rawBanner = "";
    trusted: SafeHtml = "";
    constructor(private sanitizer: DomSanitizer) {}
    ngOnInit() {
        this.trusted = this.sanitizer.bypassSecurityTrustHtml(this.rawBanner);
    }
}
"#,
                ),
                (
                    "src/safe_endpoints.ts",
                    r#"import express from "express";
import fs from "fs";
import path from "path";
import { Pool } from "pg";
const router = express.Router();
const pool = new Pool();
const BASE = "/var/uploads";
router.get("/safe", async (req: any, res: any) => {
    const id = String(req.query.id || "");
    const rows = await pool.query("SELECT id FROM users WHERE id = $1", [id]);
    const resolved = path.resolve(BASE, String(req.query.f || ""));
    if (!resolved.startsWith(BASE + path.sep)) return res.status(403).end();
    res.json({ rows: rows.rows, body: fs.readFileSync(resolved, "utf8") });
});
"#,
                ),
            ],
            expected_tps: &[
                ("js xfile SQLi", "src/dao/accountDao.ts", "CWE-89"),
                ("js xfile SSRF", "src/services/httpClient.ts", "CWE-918"),
                ("angular @Input XSS", "src/angular_comp.ts", "CWE-79"),
            ],
            tn_files: &["src/safe_endpoints.ts"],
        },
        // 2. Svelte / SvelteKit + cross-file SQLi + reactive DOMPurify & cross-file sanitizer TN
        SuiteCase {
            lang: "svelte",
            files: &[
                (
                    "src/routes/search/+page.svelte",
                    r#"<script lang="ts">export let data: { query: string };</script>
<div>{@html data.query}</div>
"#,
                ),
                (
                    "src/routes/orders/+page.server.ts",
                    r#"import { findOrder } from "../../lib/server/orderRepo";
export const load = async ({ url }: any) => {
    return { order: await findOrder(url.searchParams.get("code") || "") };
};
"#,
                ),
                (
                    "src/lib/server/orderRepo.ts",
                    r#"import { Pool } from "pg";
const pool = new Pool();
export async function findOrder(code: string) {
    return pool.query("SELECT * FROM orders WHERE code = '" + code + "'");
}
"#,
                ),
                (
                    "src/lib/md.ts",
                    r#"import DOMPurify from "dompurify";
export function renderSafeMd(input: string): string {
    return DOMPurify.sanitize(input);
}
"#,
                ),
                (
                    "src/routes/safe/+page.svelte",
                    r#"<script lang="ts">
import DOMPurify from "dompurify";
import { renderSafeMd } from "../../lib/md";
export let data: { bio: string; notes: string };
$: cleanBio = DOMPurify.sanitize(data.bio);
</script>
<div>{@html cleanBio}</div>
<div>{@html renderSafeMd(data.notes)}</div>
"#,
                ),
            ],
            expected_tps: &[
                (
                    "svelte @html XSS",
                    "src/routes/search/+page.svelte",
                    "CWE-79",
                ),
                ("svelte xfile SQLi", "src/lib/server/orderRepo.ts", "CWE-89"),
            ],
            tn_files: &["src/routes/safe/+page.svelte"],
        },
        // 3. Python + cross-file FastAPI -> service -> repo SQLi + safe subprocess TN
        SuiteCase {
            lang: "python",
            files: &[
                (
                    "app/api/users_view.py",
                    r#"from fastapi import FastAPI, Query
from app.services.user_service import find_user
api = FastAPI()
@api.get("/users")
def endpoint(username: str = Query(...)):
    return find_user(username)
"#,
                ),
                (
                    "app/services/user_service.py",
                    r#"from app.repos.user_repo import query_user
def find_user(username: str):
    return query_user(username.strip())
"#,
                ),
                (
                    "app/repos/user_repo.py",
                    r#"import sqlite3
def query_user(username: str):
    cur = sqlite3.connect("app.db").cursor()
    cur.execute("SELECT id FROM users WHERE name = '" + username + "'")
    return cur.fetchall()
"#,
                ),
                (
                    "app/safe_views.py",
                    r#"import sqlite3, subprocess
from flask import Flask, request
app = Flask(__name__)
@app.route("/safe")
def safe_view():
    name = request.args.get("name", "")
    cur = sqlite3.connect("app.db").cursor()
    cur.execute("SELECT id FROM users WHERE name = ?", (name,))
    subprocess.run(["/bin/ls", "-la", name], shell=False)
    return {"ok": True}
"#,
                ),
            ],
            expected_tps: &[("python xfile SQLi", "app/repos/user_repo.py", "CWE-89")],
            tn_files: &["app/safe_views.py"],
        },
        // 4. Go + cross-file Gin -> service -> store SQLi + Echo -> client SSRF + math/rand secret
        SuiteCase {
            lang: "go",
            files: &[
                ("go.mod", "module bench.local/goapp\n\ngo 1.22\n"),
                (
                    "handlers/order_handler.go",
                    r#"package handlers
import (
    "database/sql"
    "fmt"
    "math/rand"
    "net/http"
    "bench.local/goapp/client"
    "bench.local/goapp/service"
    "github.com/gin-gonic/gin"
    "github.com/labstack/echo/v4"
)
func GetOrder(db *sql.DB) gin.HandlerFunc {
    svc := service.NewOrderService(db)
    return func(c *gin.Context) {
        _, _ = svc.Fetch(c.Query("id"))
    }
}
func Proxy(c echo.Context) error {
    _, err := client.FetchURL(c.QueryParam("url"))
    return err
}
func WeakCookie(w http.ResponseWriter) {
    http.SetCookie(w, &http.Cookie{Name: "session_id", Value: fmt.Sprintf("%d", rand.Int63())})
}
"#,
                ),
                (
                    "service/order_service.go",
                    r#"package service
import (
    "database/sql"
    "bench.local/goapp/store"
)
type OrderService struct { repo *store.OrderStore }
func NewOrderService(db *sql.DB) *OrderService { return &OrderService{repo: store.NewOrderStore(db)} }
func (s *OrderService) Fetch(id string) (string, error) { return s.repo.FindByID(id) }
"#,
                ),
                (
                    "store/order_store.go",
                    r#"package store
import "database/sql"
type OrderStore struct { db *sql.DB }
func NewOrderStore(db *sql.DB) *OrderStore { return &OrderStore{db: db} }
func (s *OrderStore) FindByID(id string) (string, error) {
    var st string
    err := s.db.QueryRow("SELECT status FROM orders WHERE id = '" + id + "'").Scan(&st)
    return st, err
}
"#,
                ),
                (
                    "client/fetcher.go",
                    r#"package client
import "net/http"
func FetchURL(target string) (string, error) {
    resp, err := http.Get(target)
    if err != nil { return "", err }
    resp.Body.Close()
    return "ok", nil
}
"#,
                ),
                (
                    "handlers/safe_handlers.go",
                    r#"package handlers
import (
    "database/sql"
    "net/http"
    "os/exec"
)
func SafeEndpoint(db *sql.DB, w http.ResponseWriter, r *http.Request) {
    id := r.URL.Query().Get("id")
    _, _ = db.Query("SELECT id FROM orders WHERE id = $1", id)
    _, _ = exec.Command("/bin/ls", "-la", id).Output()
}
"#,
                ),
            ],
            expected_tps: &[
                ("go xfile SQLi", "store/order_store.go", "CWE-89"),
                ("go xfile SSRF", "client/fetcher.go", "CWE-918"),
                (
                    "go weak math/rand secret",
                    "handlers/order_handler.go",
                    "CWE-330",
                ),
            ],
            tn_files: &["handlers/safe_handlers.go"],
        },
        // 5. Java + cross-file Spring Controller -> Service -> Repository SQLi + safe @RestController TN
        SuiteCase {
            lang: "java",
            files: &[
                (
                    "src/CustomerController.java",
                    r#"package com.bench;
import org.springframework.web.bind.annotation.*;
@RestController
public class CustomerController {
    private final CustomerService service;
    public CustomerController(CustomerService s) { this.service = s; }
    @GetMapping("/customers")
    public String lookup(@RequestParam String email) throws Exception {
        return service.findByEmail(email);
    }
}
"#,
                ),
                (
                    "src/CustomerService.java",
                    r#"package com.bench;
public class CustomerService {
    private final CustomerRepository repo;
    public CustomerService(CustomerRepository r) { this.repo = r; }
    public String findByEmail(String email) throws Exception {
        return repo.queryRaw(email.trim());
    }
}
"#,
                ),
                (
                    "src/CustomerRepository.java",
                    r#"package com.bench;
import java.sql.*;
public class CustomerRepository {
    private Connection conn;
    public String queryRaw(String email) throws Exception {
        Statement st = conn.createStatement();
        ResultSet rs = st.executeQuery("SELECT id FROM customers WHERE email = '" + email + "'");
        return rs.next() ? rs.getString(1) : "";
    }
}
"#,
                ),
                (
                    "src/SafeController.java",
                    r#"package com.bench;
import java.sql.*;
import org.springframework.web.bind.annotation.*;
@RestController
public class SafeController {
    private Connection conn;
    @GetMapping("/safe")
    public String safeSql(@RequestParam String name) throws Exception {
        PreparedStatement ps = conn.prepareStatement("SELECT id FROM users WHERE name = ?");
        ps.setString(1, name);
        ResultSet rs = ps.executeQuery();
        return rs.next() ? rs.getString(1) : "";
    }
}
"#,
                ),
            ],
            expected_tps: &[("java xfile SQLi", "src/CustomerRepository.java", "CWE-89")],
            tn_files: &["src/SafeController.java"],
        },
        // 6. C# / .NET Minimal API + cross-file Controller -> Service -> Repo SQLi + Weak PRNG + safe TN
        SuiteCase {
            lang: "csharp",
            files: &[
                (
                    "Controllers/InvoiceController.cs",
                    r#"using BenchApp.Services;
using Microsoft.AspNetCore.Mvc;
namespace BenchApp.Controllers;
[ApiController]
public class InvoiceController : ControllerBase {
    private readonly InvoiceService _service;
    public InvoiceController(InvoiceService service) => _service = service;
    [HttpGet]
    public object Lookup([FromQuery] string no) => _service.GetInvoice(no);
}
"#,
                ),
                (
                    "Services/InvoiceService.cs",
                    r#"using BenchApp.Repositories;
namespace BenchApp.Services;
public class InvoiceService {
    private readonly InvoiceRepository _repo;
    public InvoiceService(InvoiceRepository repo) => _repo = repo;
    public object GetInvoice(string no) => _repo.QueryInvoice(no.Trim());
}
"#,
                ),
                (
                    "Repositories/InvoiceRepository.cs",
                    r#"using System;
using System.Data.SqlClient;
using System.Security.Cryptography;
using System.Text;
namespace BenchApp.Repositories;
public class InvoiceRepository {
    private readonly SqlConnection _conn;
    public InvoiceRepository(SqlConnection conn) => _conn = conn;
    public object QueryInvoice(string no) {
        var cmd = new SqlCommand("SELECT * FROM Invoices WHERE Number = '" + no + "'", _conn);
        return cmd.ExecuteScalar();
    }
    public byte[] WeakToken(string s) {
        using var md5 = MD5.Create();
        var rng = new Random().Next();
        return md5.ComputeHash(Encoding.UTF8.GetBytes(s + rng));
    }
}
"#,
                ),
                (
                    "MinimalApi.cs",
                    r#"using System.Data.SqlClient;
using Microsoft.AspNetCore.Builder;
public static class MinimalRoutes {
    public static void Map(WebApplication app, SqlConnection conn) {
        app.MapGet("/minimal", (string code) => {
            var cmd = new SqlCommand("SELECT * FROM Orders WHERE Code = '" + code + "'", conn);
            return cmd.ExecuteScalar();
        });
    }
}
"#,
                ),
                (
                    "Controllers/SafeController.cs",
                    r#"using System.Data.SqlClient;
using Microsoft.AspNetCore.Mvc;
namespace BenchApp.Controllers;
[ApiController]
public class SafeController : ControllerBase {
    private readonly SqlConnection _conn;
    public SafeController(SqlConnection conn) => _conn = conn;
    [HttpGet("safe")]
    public object SafeSql([FromQuery] string name) {
        var cmd = new SqlCommand("SELECT * FROM Users WHERE Name = @name", _conn);
        cmd.Parameters.AddWithValue("@name", name);
        return cmd.ExecuteScalar();
    }
}
"#,
                ),
            ],
            expected_tps: &[
                (
                    "csharp xfile SQLi",
                    "Repositories/InvoiceRepository.cs",
                    "CWE-89",
                ),
                (
                    "csharp weak PRNG",
                    "Repositories/InvoiceRepository.cs",
                    "CWE-330",
                ),
                ("csharp minimal API SQLi", "MinimalApi.cs", "CWE-89"),
            ],
            tn_files: &["Controllers/SafeController.cs"],
        },
        // 7. Rust Axum ReDoS + cross-file async SQLi + safe canonicalize/redirect TNs
        SuiteCase {
            lang: "rust",
            files: &[
                (
                    "src/handlers/user_handler.rs",
                    r#"use axum::extract::Query;
use regex::Regex;
use serde::Deserialize;
use crate::services::user_service::load_account;
#[derive(Deserialize)]
pub struct Lookup { pub email: String, pub pattern: String }
pub async fn get_account(Query(q): Query<Lookup>, pool: &sqlx::PgPool) -> bool {
    load_account(&q.email, pool).await;
    Regex::new(&q.pattern).unwrap().is_match("abc")
}
"#,
                ),
                (
                    "src/services/user_service.rs",
                    r#"use crate::repo::user_repo::query_raw;
pub async fn load_account(email: &str, pool: &sqlx::PgPool) {
    query_raw(email.trim(), pool).await;
}
"#,
                ),
                (
                    "src/repo/user_repo.rs",
                    r#"pub async fn query_raw(email: &str, pool: &sqlx::PgPool) {
    let sql = format!("SELECT id FROM accounts WHERE email = '{}'", email);
    let _ = sqlx::query(&sql).fetch_all(pool).await;
}
"#,
                ),
                (
                    "src/safe_handlers.rs",
                    r#"use axum::extract::Query;
use axum::response::Redirect;
use serde::Deserialize;
use std::fs;
use std::path::PathBuf;
#[derive(Deserialize)]
pub struct SafeParams { pub file: String, pub next: String }
pub fn safe_path(Query(p): Query<SafeParams>) -> Option<String> {
    let base = PathBuf::from("/var/data").canonicalize().ok()?;
    let target = base.join(&p.file).canonicalize().ok()?;
    if !target.starts_with(&base) { return None; }
    fs::read_to_string(target).ok()
}
pub fn safe_redirect(Query(p): Query<SafeParams>) -> Redirect {
    if p.next.starts_with('/') && !p.next.starts_with("//") {
        Redirect::to(&p.next)
    } else {
        Redirect::to("/home")
    }
}
"#,
                ),
            ],
            expected_tps: &[
                ("rust xfile SQLi", "src/repo/user_repo.rs", "CWE-89"),
                ("rust ReDoS", "src/handlers/user_handler.rs", "CWE-1333"),
            ],
            tn_files: &["src/safe_handlers.rs"],
        },
        // 8. C (strcpy, format string, cmdi, path, sqli, libcurl TLS) + safe TN
        SuiteCase {
            lang: "c",
            files: &[
                (
                    "src/server.c",
                    r#"#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sqlite3.h>
#include <curl/curl.h>
void vuln_all(sqlite3 *db, CURL *curl, const char *user_input) {
    char buf[64];
    strcpy(buf, user_input);
    printf(user_input);
    char cmd[256];
    snprintf(cmd, sizeof(cmd), "ping -c 1 %s", user_input);
    system(cmd);
    char path[256];
    snprintf(path, sizeof(path), "/var/docs/%s", user_input);
    FILE *fp = fopen(path, "r");
    if (fp) fclose(fp);
    char sql[512];
    snprintf(sql, sizeof(sql), "SELECT * FROM users WHERE name = '%s'", user_input);
    sqlite3_exec(db, sql, NULL, NULL, NULL);
    curl_easy_setopt(curl, CURLOPT_SSL_VERIFYPEER, 0L);
}
"#,
                ),
                (
                    "src/safe_utils.c",
                    r#"#include <stdio.h>
#include <string.h>
#include <sqlite3.h>
#include <curl/curl.h>
void safe_all(sqlite3 *db, CURL *curl, const char *user_input) {
    char buf[64];
    snprintf(buf, sizeof(buf), "%s", user_input);
    printf("%s\n", buf);
    sqlite3_stmt *stmt = NULL;
    if (sqlite3_prepare_v2(db, "SELECT * FROM users WHERE name = ?", -1, &stmt, NULL) == SQLITE_OK) {
        sqlite3_bind_text(stmt, 1, user_input, -1, SQLITE_TRANSIENT);
        sqlite3_step(stmt);
        sqlite3_finalize(stmt);
    }
    curl_easy_setopt(curl, CURLOPT_SSL_VERIFYPEER, 1L);
}
"#,
                ),
            ],
            expected_tps: &[
                ("c strcpy", "src/server.c", "CWE-119"),
                ("c format string", "src/server.c", "CWE-134"),
                ("c cmdi", "src/server.c", "CWE-78"),
                ("c path", "src/server.c", "CWE-22"),
                ("c sqli", "src/server.c", "CWE-89"),
                ("c curl TLS", "src/server.c", "CWE-295"),
            ],
            tn_files: &["src/safe_utils.c"],
        },
        // 9. C++ (Crow SQLi/XSS/CMDi/Path + TLS) + safe TN
        SuiteCase {
            lang: "cpp",
            files: &[
                (
                    "src/web.cpp",
                    r#"#include <cstdlib>
#include <fstream>
#include <string>
#include <crow.h>
#include <sqlite3.h>
#include <curl/curl.h>
void register_routes(crow::SimpleApp& app, sqlite3* db, CURL* curl) {
    CROW_ROUTE(app, "/users")
    ([db, curl](const crow::request& req) {
        std::string name = req.url_params.get("name");
        std::string sql = "SELECT * FROM users WHERE name = '" + name + "'";
        sqlite3_exec(db, sql.c_str(), nullptr, nullptr, nullptr);
        std::system(("ping -c 1 " + name).c_str());
        std::ifstream ifs("/var/data/" + name);
        curl_easy_setopt(curl, CURLOPT_SSL_VERIFYPEER, 0L);
        return crow::response(200, "<h1>" + name + "</h1>");
    });
}
"#,
                ),
                (
                    "src/safe.cpp",
                    r#"#include <filesystem>
#include <fstream>
#include <string>
#include <pqxx/pqxx>
std::string safe_read(const std::string& name, pqxx::connection& pg) {
    namespace fs = std::filesystem;
    fs::path base = fs::weakly_canonical("/var/data");
    fs::path target = fs::weakly_canonical(base / name);
    if (target.string().rfind(base.string(), 0) != 0) return "";
    pqxx::work txn(pg);
    txn.exec_params("SELECT * FROM users WHERE name = $1", name);
    std::ifstream ifs(target);
    return std::string((std::istreambuf_iterator<char>(ifs)), std::istreambuf_iterator<char>());
}
"#,
                ),
            ],
            expected_tps: &[
                ("cpp sqli", "src/web.cpp", "CWE-89"),
                ("cpp cmdi", "src/web.cpp", "CWE-78"),
                ("cpp path", "src/web.cpp", "CWE-22"),
                ("cpp xss", "src/web.cpp", "CWE-79"),
                ("cpp tls", "src/web.cpp", "CWE-295"),
            ],
            tn_files: &["src/safe.cpp"],
        },
        // 10. Zig (runtimeSafety, system/shell CMDi, path, sqli, xss, ssrf, md5, prng) + safe TN
        SuiteCase {
            lang: "zig",
            files: &[
                (
                    "src/handlers.zig",
                    r#"const std = @import("std");
const c = @cImport({ @cInclude("sqlite3.h"); });
pub fn unsafeIdx(buf: []u8, i: usize) u8 {
    @setRuntimeSafety(false);
    return buf[i];
}
pub fn runShell(allocator: std.mem.Allocator, cmd: []const u8) !void {
    var child = std.process.Child.init(&.{ "/bin/sh", "-c", cmd }, allocator);
    _ = try child.spawnAndWait();
}
pub fn readDoc(user_path: []const u8) !std.fs.File {
    return try std.fs.cwd().openFile(user_path, .{});
}
pub fn querySql(allocator: std.mem.Allocator, db: ?*c.sqlite3, name: []const u8) !void {
    const sql = try std.fmt.allocPrintZ(allocator, "SELECT * FROM users WHERE name = '{s}'", .{name});
    defer allocator.free(sql);
    _ = c.sqlite3_exec(db, sql.ptr, null, null, null);
}
pub fn htmlXss(allocator: std.mem.Allocator, q: []const u8) ![]u8 {
    return try std.fmt.allocPrint(allocator, "<h1>{s}</h1>", .{q});
}
pub fn fetchSsrf(allocator: std.mem.Allocator, u: []const u8) !void {
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    const uri = try std.Uri.parse(u);
    var req = try client.open(.GET, uri, .{});
    defer req.deinit();
    try req.send();
}
pub fn weakHashAndPrng(password: []const u8) [16]u8 {
    var out: [16]u8 = undefined;
    std.crypto.hash.Md5.hash(password, &out, .{});
    var prng = std.Random.DefaultPrng.init(12345);
    const token = prng.random().int(u64);
    out[0] ^= @truncate(token);
    return out;
}
"#,
                ),
                (
                    "src/safe.zig",
                    r#"const std = @import("std");
const c = @cImport({ @cInclude("sqlite3.h"); });
pub fn safeAll(allocator: std.mem.Allocator, db: ?*c.sqlite3, dir: []const u8) !void {
    var out: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(dir, &out, .{});
    var child = std.process.Child.init(&.{ "/bin/ls", "-la", dir }, allocator);
    _ = try child.spawnAndWait();
    var stmt: ?*c.sqlite3_stmt = null;
    if (c.sqlite3_prepare_v2(db, "SELECT * FROM users WHERE name = ?", -1, &stmt, null) == c.SQLITE_OK) {
        _ = c.sqlite3_bind_text(stmt, 1, "safe", -1, null);
        _ = c.sqlite3_step(stmt);
        _ = c.sqlite3_finalize(stmt);
    }
}
"#,
                ),
            ],
            expected_tps: &[
                ("zig runtime safety", "src/handlers.zig", "CWE-119"),
                ("zig shell CMDi", "src/handlers.zig", "CWE-78"),
                ("zig path", "src/handlers.zig", "CWE-22"),
                ("zig SQLi", "src/handlers.zig", "CWE-89"),
                ("zig XSS", "src/handlers.zig", "CWE-79"),
                ("zig SSRF", "src/handlers.zig", "CWE-918"),
                ("zig weak MD5", "src/handlers.zig", "CWE-328"),
                ("zig weak PRNG", "src/handlers.zig", "CWE-330"),
            ],
            tn_files: &["src/safe.zig"],
        },
    ];

    let started = Instant::now();
    let mut total_tp = 0usize;
    let mut missing = Vec::new();
    let mut fps = Vec::new();

    for suite in suites {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (rel, content) in suite.files {
            write_fixture(root, rel, content);
        }
        let visible = run_native_visible_sast(root);
        for (label, path, cwe) in suite.expected_tps {
            let hit = visible
                .iter()
                .any(|f| f.path == *path && finding_matches_cwe(f, cwe));
            if hit {
                total_tp += 1;
            } else {
                missing.push(format!("{}: {label} ({path}, {cwe})", suite.lang));
            }
        }
        for f in &visible {
            if suite.tn_files.contains(&f.path.as_str()) {
                fps.push(format!(
                    "{}: {}:{} {} ({:?})",
                    suite.lang,
                    f.path,
                    f.line.unwrap_or(0),
                    f.rule,
                    f.cwe_ids
                ));
            }
        }
    }

    let elapsed_ms = started.elapsed().as_millis();
    eprintln!(
        "10-LANGUAGE SNYK-PARITY REGRESSION SUITE: TP={total_tp} FP={} FN={} Elapsed={}ms",
        fps.len(),
        missing.len(),
        elapsed_ms
    );
    assert!(missing.is_empty(), "missed 10-language TPs: {missing:#?}");
    assert!(fps.is_empty(), "false positives on safe TN files: {fps:#?}");
}
