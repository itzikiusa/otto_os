//! The probe catalog (version [`CATALOG_VERSION`]): per family a fixed pair of
//! benign, in-band, non-destructive inputs and the daemon's own decision rule
//! (docs/design/security-review-flow.md §c). Agents choose *where* to probe;
//! the payloads are only ever these. No time-based or out-of-band payloads.

use serde::{Deserialize, Serialize};

use super::send::SendOutcome;

pub const CATALOG_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Sql,
    Nosql,
    Ssti,
    Path,
    Redirect,
    Crlf,
    Xss,
}

/// Where a marker must show up.
#[derive(Clone, Copy)]
pub(crate) enum In {
    Body,
    Header(&'static str),
}

/// One member of a family's pair. `{v}` in a value is the baseline value.
pub(crate) enum Member {
    /// `hit` appears in the answer to `value` and not in the baseline's.
    Marker {
        value: &'static str,
        hit: &'static str,
        at: In,
    },
    /// One of `signatures` appears in the answer to `value` and not in the baseline's.
    Error {
        value: &'static str,
        signatures: &'static [&'static str],
    },
    /// The answers to `a` and `b` differ; with `a_is_baseline`, `a` must
    /// also answer like the baseline (a boolean pair). `key` is appended to
    /// the parameter name (`q[$ne]`).
    Differ {
        key: (&'static str, &'static str),
        a: &'static str,
        b: &'static str,
        a_is_baseline: bool,
    },
}

const SQL_ERRORS: &[&str] = &[
    "SQL syntax",
    "SQLSTATE",
    "ORA-0",
    "syntax error at or near",
    "unterminated quoted string",
    "SQLITE_ERROR",
    "sqlite3.OperationalError",
    "Unclosed quotation mark",
    "pq: ",
];
const NOSQL_ERRORS: &[&str] = &["MongoError", "MongoServerError", "BSONError", "CastError"];

/// The pair for `family`.
pub(crate) fn members(family: Family) -> [Member; 2] {
    use Member::*;
    match family {
        Family::Sql => [
            Differ {
                key: ("", ""),
                a: "{v}' AND '1'='1",
                b: "{v}' AND '1'='2",
                a_is_baseline: true,
            },
            Error {
                value: "{v}'\"",
                signatures: SQL_ERRORS,
            },
        ],
        Family::Nosql => [
            Differ {
                key: ("[$ne]", "[$eq]"),
                a: "otto-probe-none",
                b: "otto-probe-none",
                a_is_baseline: false,
            },
            Error {
                value: "{v}'\"\\{",
                signatures: NOSQL_ERRORS,
            },
        ],
        Family::Ssti => [
            Marker {
                value: "otto{{7*191}}x",
                hit: "otto1337x",
                at: In::Body,
            },
            Marker {
                value: "otto{{7*193}}x",
                hit: "otto1351x",
                at: In::Body,
            },
        ],
        Family::Path => [
            Marker {
                value: "../../../../../../../etc/passwd",
                hit: "root:x:0:0",
                at: In::Body,
            },
            Marker {
                value: "....//....//....//....//....//....//etc/passwd",
                hit: "root:x:0:0",
                at: In::Body,
            },
        ],
        Family::Redirect => [
            Marker {
                value: "https://otto-redirect-probe.invalid/r1",
                hit: "otto-redirect-probe.invalid/r1",
                at: In::Header("location"),
            },
            Marker {
                value: "//otto-redirect-probe.invalid/r2",
                hit: "otto-redirect-probe.invalid/r2",
                at: In::Header("location"),
            },
        ],
        Family::Crlf => [
            Marker {
                value: "otto\r\nX-Otto-Crlf: 1337",
                hit: "1337",
                at: In::Header("x-otto-crlf"),
            },
            Marker {
                value: "otto\nX-Otto-Crlf: 1351",
                hit: "1351",
                at: In::Header("x-otto-crlf"),
            },
        ],
        Family::Xss => [
            Marker {
                value: "<otto1337x>",
                hit: "<otto1337x>",
                at: In::Body,
            },
            Marker {
                value: "\"><otto1351x>",
                hit: "<otto1351x>",
                at: In::Body,
            },
        ],
    }
}

/// The text of `o` a marker is looked for in.
pub(crate) fn seen(o: &SendOutcome, at: In) -> &str {
    match at {
        In::Body => &o.body,
        In::Header(name) => o.headers.get(name).map_or("", String::as_str),
    }
}

/// Two answers are alike: same status and body.
pub(crate) fn alike(a: &SendOutcome, b: &SendOutcome) -> bool {
    a.status == b.status && a.body == b.body
}
