//! CWE-typed Go sanitizers and escapers.
//!
//! Soundness invariants:
//! - An HTML escaper sets ONLY `CWE_MASK_XSS` (never SQLi/CMDi/Path).
//! - `url.PathEscape` leaves `:` unescaped (`javascript:alert%281%29`), so it is CRLF-only.
//! - `filepath.Base` / `path.Base` / `sanitize.BaseName` / `sanitize.Path` are NOT path sanitizers.
//! - `ldap.EscapeDN` does not escape `*()`, so only `ldap.EscapeFilter` sets `CWE_MASK_LDAPI`.
//! - `template.JSEscapeString` does not HTML-entity-encode quotes for HTML attribute contexts.
//! - `url.Parse`, `filepath.Clean`, and `securejoin.SecureJoin` are NOT sanitizers.
//! - Every sanitizer requires a qualified package or library token (never bare local helpers).

use crate::verifier::eval::{
    CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_REDIRECT,
    CWE_MASK_SQLI, CWE_MASK_SSRF, CWE_MASK_XSS,
};

use super::mname_or_split;

/// Returns the exact bitmask of CWE classes neutralized by a Go sanitizer call, or `None`.
pub(crate) fn go_sanitizer_mask(func_txt: &str, mname: &str) -> Option<u32> {
    let f = func_txt.trim();
    let mname = mname_or_split(f, mname);
    match f {
        // HTML escapers & sanitizers (XSS ONLY).
        "html.EscapeString"
        | "template.HTMLEscapeString"
        | "template.HTMLEscaper"
        | "templ.EscapeString"
        | "raymond.Escape"
        | "quicktemplate.AppendHTMLEscape"
        | "quicktemplate.AppendHTMLEscapeString"
        | "sanitize.HTML"
        | "sanitize.HTMLAllowing" => Some(CWE_MASK_XSS),
        // URL query component escaper (escapes `:` and CRLF, safe for XSS & CRLF, never redirect).
        "url.QueryEscape" => Some(CWE_MASK_CRLF | CWE_MASK_XSS),
        // URL path escaper preserves `:` -> CRLF only.
        "url.PathEscape" => Some(CWE_MASK_CRLF),
        // `encoding/json` writes `<`, `>` and `&` as \u escapes.
        "json.Marshal" | "json.MarshalIndent" => Some(CWE_MASK_XSS),
        // SQL identifier / literal quoting (`lib/pq`).
        "pq.QuoteIdentifier" | "pq.QuoteLiteral" => Some(CWE_MASK_SQLI),
        // LDAP filter escaper (`go-ldap/ldap`; `ldap.EscapeDN` is intentionally excluded).
        "ldap.EscapeFilter" => Some(CWE_MASK_LDAPI),
        // Shell argument quoting (`alessio/shellescape`, `kballard/go-shellquote`).
        "shellescape.Quote" | "shellquote.Join" => Some(CWE_MASK_CMDI),
        // Typed numeric / boolean / UUID parsing yields a primitive safe for every injection class.
        "strconv.Atoi"
        | "strconv.ParseInt"
        | "strconv.ParseUint"
        | "strconv.ParseFloat"
        | "strconv.ParseBool"
        | "govalidator.ToInt"
        | "govalidator.ToFloat"
        | "govalidator.ToBoolean"
        | "cast.ToBool"
        | "cast.ToInt"
        | "cast.ToInt32"
        | "cast.ToInt64"
        | "cast.ToUint"
        | "cast.ToUint32"
        | "cast.ToUint64"
        | "cast.ToFloat64"
        | "uuid.Parse"
        | "uuid.MustParse"
        | "uuid.ParseBytes" => Some(CWE_MASK_ALL_INJECTION),
        _ => {
            // bluemonday `bluemonday.UGCPolicy().Sanitize(x)` / `StrictPolicy().SanitizeBytes(x)`.
            if matches!(mname, "Sanitize" | "SanitizeBytes") && f.contains("bluemonday") {
                return Some(CWE_MASK_XSS);
            }
            // pgx `pgx.Identifier{"t"}.Sanitize()` quotes SQL identifiers.
            if mname == "Sanitize" && f.contains("pgx.Identifier") {
                return Some(CWE_MASK_SQLI);
            }
            // `oauth2.Config`: the state is an escaped parameter of the configured login address.
            if mname == "AuthCodeURL" && f.contains('.') {
                return Some(CWE_MASK_REDIRECT | CWE_MASK_SSRF | CWE_MASK_CRLF);
            }
            None
        }
    }
}
