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

use crate::consensus::{canonical_cwe, cluster_and_deduplicate};
use crate::gha_scanner;
use crate::secrets_scanner;
use crate::verifier::verify_sast_findings;
use crate::{Finding, ScanSettings};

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
