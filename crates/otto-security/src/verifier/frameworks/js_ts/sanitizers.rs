//! CWE-typed sanitizers and path normalizers for the JS / TS / Angular catalog.
//!
//! Soundness rules:
//! - Every sanitizer returns ONLY the exact CWE mask(s) it neutralizes (an HTML escaper never
//!   refutes SQLi, CMDi, Path Traversal, or Open Redirect).
//! - Bare sanitizer names MUST be backed by a matching import/require in `imports` so a local
//!   helper named `escapeHtml` or `sanitize` never silently refutes findings.
//! - `path.basename` is NOT a path sanitizer (`basename("..") == ".."`).
//! - `mysql.escape` / `conn.escape` is NOT a SQLi sanitizer (object-bypass).
//! - `ldapEscape.dn` is NOT an LDAP-filter sanitizer (does not escape `*()`).
//! - Angular `DomSanitizer.sanitize(SecurityContext, v)` is NOT an unconditional HTML sanitizer
//!   (`SecurityContext.NONE` does nothing; `URL` does not HTML-escape).
//! - `path.resolve` / `path.normalize` / `fs.realpath` are normalizers (see
//!   [`is_jsts_path_normalizer`]), NOT standalone sanitizers.

use std::collections::HashSet;

use super::super::super::eval::{
    CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_SQLI, CWE_MASK_XSS,
};
use super::callee::{is_db_receiver, method_or, Callee};

/// True when any specifier in `imports` matches one of `pkgs` (exact or subpath `<pkg>/...`).
fn has_import(imports: &HashSet<String>, pkgs: &[&str]) -> bool {
    imports.iter().any(|imp| {
        pkgs.iter().any(|pkg| {
            imp == pkg
                || imp
                    .strip_prefix(pkg)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    })
}

fn is_xss_sanitizer(c: &Callee, m: &str, recv_l: &str, imports: &HashSet<String>) -> bool {
    match m {
        // 1-arg DOMPurify / isomorphic-dompurify sanitizers. Angular `DomSanitizer.sanitize` is
        // deliberately absent (arg 0 is a `SecurityContext`).
        "sanitize" => {
            (!c.bare() && recv_l.contains("purify"))
                || (c.bare() && has_import(imports, &["dompurify", "isomorphic-dompurify"]))
        }
        "sanitizeHtml" => c.bare() && has_import(imports, &["sanitize-html"]),
        "insane" => c.bare() && has_import(imports, &["insane"]),
        // `serialize-javascript` escapes `<`, `>`, `/`, `\u2028`, `\u2029` by default for safe
        // script-tag embedding (unsafe mode `{ unsafe: true }` is flagged as a sink separately).
        "serialize" => c.bare() && has_import(imports, &["serialize-javascript"]),
        "escapeHtml" | "escapeHTML" | "htmlEscape" | "escape_html" => {
            (c.bare()
                && has_import(
                    imports,
                    &[
                        "escape-html",
                        "escape-goat",
                        "html-escaper",
                        "lodash",
                        "underscore",
                        "he",
                        "entities",
                        "html-entities",
                        "validator",
                    ],
                ))
                || (!c.bare()
                    && matches!(
                        c.recv(),
                        "he" | "entities"
                            | "htmlEntities"
                            | "validator"
                            | "escapeGoat"
                            | "_"
                            | "lodash"
                            | "underscore"
                    ))
        }
        "encodeHTML" | "encodeHtml" | "escapeXml" | "escapeXML" => {
            (c.bare()
                && has_import(
                    imports,
                    &[
                        "entities",
                        "html-entities",
                        "he",
                        "xml-escape",
                        "escape-html",
                    ],
                ))
                || (!c.bare() && matches!(c.recv(), "he" | "entities" | "htmlEntities"))
        }
        "filterXSS" | "xss" => {
            (c.bare() && has_import(imports, &["xss"]))
                || (!c.bare() && matches!(c.recv(), "xss" | "xssModule"))
        }
        "escapeExpression" => {
            (!c.bare() && matches!(c.recv(), "Handlebars" | "handlebars" | "hbs"))
                || (c.bare() && has_import(imports, &["handlebars"]))
        }
        "encode" | "escape" | "encodeHTML5" => {
            !c.bare()
                && matches!(
                    c.recv(),
                    "he" | "entities"
                        | "htmlEntities"
                        | "validator"
                        | "_"
                        | "lodash"
                        | "underscore"
                )
        }
        "inHTMLData" | "inHTMLComment" | "inSingleQuotedAttr" | "inDoubleQuotedAttr"
        | "inUnQuotedAttr" => !c.bare() && recv_l.contains("xssfilters"),
        _ => false,
    }
}

fn is_sqli_sanitizer(c: &Callee, m: &str, recv_l: &str, imports: &HashSet<String>) -> bool {
    match m {
        // NEVER mysqljs `conn.escape` (object-bypass).
        "escapeId" => {
            (c.bare() && has_import(imports, &["sqlstring", "mysql", "mysql2"]))
                || (!c.bare()
                    && matches!(
                        recv_l,
                        "mysql" | "mysql2" | "sqlstring" | "connection" | "conn" | "pool"
                    ))
        }
        "escapeIdentifier" | "escapeLiteral" => {
            (c.bare() && has_import(imports, &["pg", "pg-format"]))
                || (!c.bare() && is_db_receiver(c))
        }
        "literal" | "ident" => {
            !c.bare()
                && (c.recv() == "pgFormat"
                    || (c.recv() == "format" && has_import(imports, &["pg-format"])))
        }
        _ => false,
    }
}

/// CWE-typed sanitizer mask for a call, or `None` when the callee is not a modeled sanitizer.
pub(crate) fn jsts_sanitizer_mask(
    func_txt: &str,
    mname: &str,
    imports: &HashSet<String>,
) -> Option<u16> {
    let c = Callee::parse(func_txt);
    let m = method_or(&c, mname);
    let recv_l = c.recv().to_ascii_lowercase();
    if is_xss_sanitizer(&c, m, &recv_l, imports) {
        return Some(CWE_MASK_XSS);
    }
    if is_sqli_sanitizer(&c, m, &recv_l, imports) {
        return Some(CWE_MASK_SQLI);
    }
    // --- Shell argument quoting ----------------------------------------------------------
    if (matches!(
        m,
        "shellEscape" | "shellescape" | "shellQuote" | "escapeShellArg" | "shellEscapeArg"
    ) && c.bare()
        && has_import(
            imports,
            &[
                "shell-escape",
                "any-shell-escape",
                "shell-quote",
                "shescape",
            ],
        ))
        || (!c.bare()
            && m == "quote"
            && (recv_l.contains("shell") || recv_l == "shq" || recv_l == "shescape"))
    {
        return Some(CWE_MASK_CMDI);
    }
    // --- File-name sanitization (NEVER `path.basename`, since `basename("..") == ".."`) ---
    if matches!(m, "sanitizeFilename" | "sanitizeFileName" | "sanitize")
        && c.bare()
        && has_import(imports, &["sanitize-filename"])
    {
        return Some(CWE_MASK_PATH);
    }
    // --- LDAP filter escaping ONLY (NEVER `ldapEscape.dn`, which does not escape `*()`) ---
    if m == "filter" && !c.bare() && (recv_l.contains("ldapescape") || recv_l == "ldap_escape") {
        return Some(CWE_MASK_LDAPI);
    }
    // --- `encodeURIComponent` encodes CR/LF (header splitting) but NOT `'` (not XSS-safe) --
    if m == "encodeURIComponent" && c.bare() {
        return Some(CWE_MASK_CRLF);
    }
    None
}

/// Path normalizers: their output has `..` collapsed, so a subsequent `startsWith(base)` check is
/// a valid containment guard, but they are NOT path-traversal sanitizers on their own. Mirrors
/// the evaluator's `is_path_normalizer_node` (no `path.join`).
pub(crate) fn is_jsts_path_normalizer(func_txt: &str) -> bool {
    let c = Callee::parse(func_txt);
    let m = c.method();
    (matches!(m, "resolve" | "normalize") && (c.root() == "path" || c.root() == "upath"))
        || (matches!(m, "realpath" | "realpathSync")
            && (c.bare() || matches!(c.root(), "fs" | "fsp" | "fsPromises")))
}
