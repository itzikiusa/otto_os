//! CWE-typed Rust sanitizers and escapers.
//!
//! Soundness invariants:
//! - All sanitizers require a qualified crate/type path (never bare names like `encode_text` or
//!   `ldap_escape` that could shadow a local helper).
//! - HTML escapers set ONLY `CWE_MASK_XSS`; `urlencoding::encode` & `percent_encoding` set ONLY
//!   `CWE_MASK_CRLF`.
//! - `ldap3::dn_escape` does not escape `*()`, so only `ldap3::ldap_escape` sets `CWE_MASK_LDAPI`.
//! - Basename/filename strippers (`Path::file_name`, `sanitize_filename::sanitize`) are NOT
//!   path sanitizers (`sanitize("..") == ""` can still target the base dir).
//! - `Url::parse`, `regex::escape`, and `fs::canonicalize` are NOT sanitizers.

use crate::verifier::eval::{
    CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_XSS,
};

use super::{normalize, resolve};

/// Returns the exact bitmask of CWE classes neutralized by a Rust sanitizer call, or `None`.
pub(crate) fn rust_sanitizer_mask(func_txt: &str, mname: &str) -> Option<u32> {
    let raw = func_txt;
    let f = normalize(func_txt);
    let mname = resolve(&f, mname);
    const XSS_FNS: &[&str] = &[
        "ammonia::clean",
        "ammonia::clean_text",
        "html_escape::encode_text",
        "html_escape::encode_safe",
        "html_escape::encode_quoted_attribute",
        "html_escape::encode_unquoted_attribute",
        "htmlescape::encode_minimal",
        "htmlescape::encode_attribute",
        "askama::filters::escape",
        "askama_escape::escape",
        "rinja::filters::escape",
        "rinja::escape",
        "sailfish::runtime::escape::escape_to_string",
        "tera::escape_html",
        "v_htmlescape::escape",
        "html_sanitizer::sanitize",
        "html_sanitizer::TagParser::new",
    ];
    if XSS_FNS.contains(&f.as_str()) || (mname == "clean" && f.contains("ammonia")) {
        return Some(CWE_MASK_XSS);
    }
    // URL / percent encoders: CRLF-only (leave or depend on scheme/set, never redirect/XSS).
    if matches!(
        f.as_str(),
        "urlencoding::encode"
            | "percent_encoding::utf8_percent_encode"
            | "percent_encoding::percent_encode"
    ) {
        return Some(CWE_MASK_CRLF);
    }
    // Shell argument quoting (`shell-escape`, `shlex`).
    if matches!(
        f.as_str(),
        "shell_escape::escape"
            | "shell_escape::unix::escape"
            | "shell_escape::windows::escape"
            | "shlex::quote"
            | "shlex::try_quote"
            | "shlex::try_join"
    ) {
        return Some(CWE_MASK_CMDI);
    }
    // LDAP filter escaper (`ldap3::dn_escape` intentionally excluded).
    if f == "ldap3::ldap_escape" {
        return Some(CWE_MASK_LDAPI);
    }
    // Typed numeric / bool / UUID parsing and lowercase/uppercase hex encoding yield values
    // restricted to ASCII digits/hex/hyphens — safe for every injection & path class.
    if matches!(
        f.as_str(),
        "Uuid::parse_str" | "uuid::Uuid::parse_str" | "hex::encode" | "hex::encode_upper"
    ) || is_numeric_parse(raw, mname)
    {
        return Some(CWE_MASK_ALL_INJECTION);
    }
    None
}

/// `x.parse::<i64>()` / `x.parse::<u32>()` / `x.parse::<bool>()` / `x.parse::<Uuid>()`.
fn is_numeric_parse(raw: &str, mname: &str) -> bool {
    if mname != "parse" {
        return false;
    }
    let Some((_, ty)) = raw.rsplit_once("parse::<") else {
        return false;
    };
    let Some(ty) = ty.trim().strip_suffix('>') else {
        return false;
    };
    matches!(
        ty.trim(),
        "i8" | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
            | "bool"
            | "Uuid"
            | "uuid::Uuid"
    )
}
