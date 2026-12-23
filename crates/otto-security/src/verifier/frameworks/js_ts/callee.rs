//! Callee parsing, argument extraction, and shared helpers for the JS/TS framework catalog.
//!
//! Pure, deterministic string inspection: no regex, no I/O.

use super::super::super::eval::AbstractValue;
use super::super::{contains_any, FrameworkSinkHit, SinkArgScope};

/// CWE classes with no dedicated sanitizer bit (SSRF CWE-918, NoSQL CWE-943, weak crypto
/// CWE-327/328): mask 0 means no CWE-typed sanitizer can ever refute the finding.
pub(super) const MASK_NONE: u32 = 0;

/// Common HTTP response object root identifiers across Express, Node http, AdonisJS, Sails,
/// Restify, Polka, Micro, and Gatsby Functions.
pub(super) const RES_ROOTS: &[&str] = &["res", "response", "resp", "rsp"];

/// A normalized callee / member path: `this.` stripped, optional chaining (`?.`) and TS non-null
/// (`!.`) folded to `.`, insignificant whitespace removed, and split on top-level dots only (dots
/// inside call arguments, brackets or string literals never split a segment).
pub(super) struct Callee {
    /// Raw top-level segments (`type('text/html')`, `query['id']`).
    pub(super) segs: Vec<String>,
    /// Segment base names (call arguments, subscripts and TS generics stripped).
    pub(super) bases: Vec<String>,
    /// Lower-cased normalized text, for content-type / option inspection.
    pub(super) lower: String,
    /// Lower-cased receiver base name (`recv()`), precomputed once per callee.
    pub(super) recv_lower: String,
    /// The original expression started with `this.` (e.g. Angular `this.http.get`).
    pub(super) had_this: bool,
}

impl Callee {
    pub(super) fn parse(txt: &str) -> Self {
        let mut s = if txt.bytes().any(|b| b.is_ascii_whitespace()) {
            squash_ws(txt)
        } else {
            txt.to_owned()
        };
        if s.contains("?.") {
            s = s.replace("?.", ".");
        }
        if s.contains("!.") {
            s = s.replace("!.", ".");
        }
        if s.starts_with("new ") {
            s.replace_range(..4, "");
        }
        let had_this = s.starts_with("this.");
        if had_this {
            s.replace_range(..5, "");
        }
        let segs = split_top_level(&s, '.');
        let bases: Vec<String> = segs.iter().map(|g| seg_base(g).to_owned()).collect();
        let recv_lower = match bases.len() {
            0 | 1 => String::new(),
            n => bases[n - 2].to_ascii_lowercase(),
        };
        let lower = s.to_ascii_lowercase();
        Self {
            segs,
            bases,
            lower,
            recv_lower,
            had_this,
        }
    }

    pub(super) fn n(&self) -> usize {
        self.bases.len()
    }

    pub(super) fn bare(&self) -> bool {
        self.bases.len() == 1
    }

    pub(super) fn root(&self) -> &str {
        self.bases.first().map_or("", String::as_str)
    }

    pub(super) fn method(&self) -> &str {
        self.bases.last().map_or("", String::as_str)
    }

    /// Base name of the segment immediately left of the method (`cookies` in `cookies().get`).
    pub(super) fn recv(&self) -> &str {
        match self.bases.len() {
            0 | 1 => "",
            n => self.bases[n - 2].as_str(),
        }
    }

    /// Lower-cased base name of `recv()`, precomputed during [`Self::parse`].
    pub(super) fn recv_lower(&self) -> &str {
        self.recv_lower.as_str()
    }

    /// Raw text of the receiver segment (`cookies()` in `cookies().get`).
    pub(super) fn recv_seg(&self) -> &str {
        match self.segs.len() {
            0 | 1 => "",
            n => self.segs[n - 2].as_str(),
        }
    }

    pub(super) fn root_in(&self, set: &[&str]) -> bool {
        set.contains(&self.root())
    }

    /// Dotted base path (`req.query.id` for `req.query['id']`).
    pub(super) fn path(&self) -> String {
        self.bases.join(".")
    }
}

/// Removes whitespace except a single space between two identifier characters (`new URL`).
pub(super) fn squash_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            pending_ws = true;
            continue;
        }
        if pending_ws && is_ident_char(ch) && out.chars().last().is_some_and(is_ident_char) {
            out.push(' ');
        }
        pending_ws = false;
        out.push(ch);
    }
    out
}

pub(super) fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Splits `s` on `sep` occurring at bracket depth 0 and outside string/template literals.
pub(super) fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in s.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => quote = Some(ch),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        if ch == sep && depth == 0 {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    out.push(cur);
    out
}

fn seg_base(seg: &str) -> &str {
    let end = seg.find(['(', '[', '<']).unwrap_or(seg.len());
    seg[..end].trim()
}

/// Inner text of the trailing top-level `( ... )` group of a call or argument-list text.
fn call_args_inner(raw: &str) -> Option<&str> {
    let t = raw.trim();
    if !t.ends_with(')') {
        return None;
    }
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut open_at = None;
    for (i, ch) in t.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => quote = Some(ch),
            '(' | '[' | '{' => {
                if depth == 0 && ch == '(' {
                    open_at = Some(i);
                }
                depth += 1;
            }
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    open_at.map(|o| &t[o + 1..t.len() - 1])
}

/// Raw text of positional argument `idx` (trimmed), if recoverable from `raw_call_txt`.
pub(super) fn arg_text(raw: &str, idx: usize) -> Option<String> {
    let inner = call_args_inner(raw)?;
    split_top_level(inner, ',')
        .into_iter()
        .nth(idx)
        .map(|a| a.trim().to_owned())
        .filter(|a| !a.is_empty())
}

/// `sql\`...\``, `Prisma.sql\`...\``, `sql.type(User)\`...\``, `html\`...\``: a tagged template
/// whose tag binds the interpolations as parameters / escapes them. A plain template literal
/// (`` `...${x}` ``) is NOT tagged.
pub(super) fn is_tagged_template(arg: &str) -> bool {
    match arg.find('`') {
        Some(0) | None => false,
        Some(i) => arg[..i]
            .chars()
            .last()
            .is_some_and(|c| is_ident_char(c) || c == '.' || (c == ')' && !arg.starts_with('('))),
    }
}

pub(super) fn is_object_or_array_literal(arg: &str) -> bool {
    arg.starts_with('{') || arg.starts_with('[')
}

pub(super) fn is_function_literal(arg: &str) -> bool {
    arg.contains("=>") || arg.starts_with("function") || arg.starts_with("async")
}

pub(super) fn const_str(v: Option<&AbstractValue>) -> Option<&str> {
    match v {
        Some(AbstractValue::ConstStr(s)) => Some(s.as_str()),
        _ => None,
    }
}

pub(super) fn method_or<'c>(c: &'c Callee, mname: &'c str) -> &'c str {
    let m = c.method();
    if m.is_empty() {
        mname.trim()
    } else {
        m
    }
}

pub(super) fn hit(
    cwe: &'static str,
    mask: u32,
    rule_id: &'static str,
    message: &'static str,
    scope: SinkArgScope,
) -> Option<FrameworkSinkHit> {
    Some(FrameworkSinkHit {
        cwe,
        mask,
        rule_id,
        message,
        scope,
    })
}

/// Receivers that are (very likely) SQL clients / ORMs: pg, mysql2, mssql, tedious, oracledb,
/// cassandra-driver, better-sqlite3, sqlite3, duckdb-node, pg-promise, postgres.js, clickhouse,
/// bun:sqlite, Cloudflare D1, Sequelize, TypeORM, Knex, Objection, Bookshelf, MikroORM, Drizzle,
/// Kysely, Slonik, Lucid (AdonisJS), LoopBack.
pub(super) fn is_db_receiver(c: &Callee) -> bool {
    let r = c.recv_lower();
    // Non-SQL clients whose names contain `client`/`db`/`conn` (Apollo/GraphQL/tRPC `query`,
    // Redis/Mongo/Elasticsearch/OpenSearch/Neo4j/Couchbase/S3/gRPC/HTTP/WebSocket/OAuth/LDAP).
    if contains_any(
        r,
        &[
            "http",
            "api",
            "apollo",
            "graphql",
            "gql",
            "redis",
            "mongo",
            "elastic",
            "opensearch",
            "neo4j",
            "couchbase",
            "s3",
            "grpc",
            "trpc",
            "ws",
            "oauth",
            "dynamo",
            "firestore",
            "feedback",
            "ldap",
            "bucket",
        ],
    ) {
        return false;
    }
    contains_any(
        r,
        &[
            "db",
            "pool",
            "client",
            "conn",
            "sequelize",
            "knex",
            "pg",
            "mysql",
            "sql",
            "manager",
            "datasource",
            "runner",
            "repository",
            "repo",
            "trx",
            "database",
            "sqlite",
            "duckdb",
            "cassandra",
            "clickhouse",
        ],
    ) || matches!(r, "em" | "tx" | "orm" | "d1")
}
