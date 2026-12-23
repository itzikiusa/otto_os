//! CWE-typed sanitizer and path-normalizer matchers for C# / .NET.
//!
//! Strict soundness: every sanitizer returns the exact CWE bitmask it mitigates.
//! An HTML encoder never sanitizes SQLi/CMDi/Path; `Path.GetFileName` is never a CWE-22
//! sanitizer (`".." -> ".."`), and `Path.GetFullPath` is only a path normalizer.

use crate::verifier::eval::{CWE_MASK_ALL_INJECTION, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_XSS};

use super::helpers::{base_method, last_segment, lower_contains_any, receiver};

/// CWE-typed sanitizer mask for a call, or `None` when the call is not a modeled sanitizer.
pub(crate) fn cs_sanitizer_mask(func_txt: &str, mname: &str) -> Option<u32> {
    let m = base_method(mname);
    let recv = receiver(func_txt);
    let seg = last_segment(recv);
    let encoder_owner = matches!(
        seg,
        "HttpUtility"
            | "WebUtility"
            | "AntiXssEncoder"
            | "Encoder"
            | "Server"
            | "HttpServerUtility"
            | "Sanitizer"
    );
    match m {
        "HtmlEncode"
        | "HtmlAttributeEncode"
        | "XmlEncode"
        | "XmlAttributeEncode"
        | "HtmlFormUrlEncode"
            if encoder_owner =>
        {
            Some(CWE_MASK_XSS)
        }
        "UrlEncode" if encoder_owner => Some(CWE_MASK_XSS | CWE_MASK_CRLF),
        // UrlPathEncode encodes only spaces and non-ASCII bytes — `<script>` passes through!
        "UrlPathEncode" if encoder_owner => Some(CWE_MASK_CRLF),
        // System.Text.Encodings.Web encoders (`HtmlEncoder`, `UrlEncoder`, `JavaScriptEncoder`).
        // Unlike `HttpUtility.JavaScriptStringEncode`, `JavaScriptEncoder` escapes `<`, `>`, `&`.
        "Encode" if recv.contains("HtmlEncoder") || recv.contains("JavaScriptEncoder") => {
            Some(CWE_MASK_XSS)
        }
        "Encode" if recv.contains("UrlEncoder") => Some(CWE_MASK_XSS | CWE_MASK_CRLF),
        "EscapeDataString" if seg == "Uri" => Some(CWE_MASK_XSS | CWE_MASK_CRLF),
        "Escape" if seg == "SecurityElement" => Some(CWE_MASK_XSS),
        // Ganss.Xss `HtmlSanitizer` and AntiXSS `Sanitizer.GetSafeHtmlFragment`.
        "Sanitize" | "SanitizeDocument"
            if lower_contains_any(recv, &["htmlsanitizer"]) || seg == "Sanitizer" =>
        {
            Some(CWE_MASK_XSS)
        }
        "GetSafeHtml" | "GetSafeHtmlFragment" if seg == "Sanitizer" => Some(CWE_MASK_XSS),
        // Only LDAP filter encoding escapes `*()` (DN encoders do not).
        "LdapFilterEncode" => Some(CWE_MASK_LDAPI),
        "Parse"
            if matches!(
                seg,
                "int"
                    | "long"
                    | "short"
                    | "byte"
                    | "uint"
                    | "ulong"
                    | "Int16"
                    | "Int32"
                    | "Int64"
                    | "UInt32"
                    | "UInt64"
                    | "Guid"
                    | "decimal"
                    | "Decimal"
                    | "double"
                    | "Double"
                    | "float"
                    | "Single"
                    | "bool"
                    | "Boolean"
            ) =>
        {
            Some(CWE_MASK_ALL_INJECTION)
        }
        "ToInt16" | "ToInt32" | "ToInt64" | "ToUInt32" | "ToUInt64" | "ToDouble" | "ToDecimal"
        | "ToBoolean"
            if seg == "Convert" =>
        {
            Some(CWE_MASK_ALL_INJECTION)
        }
        _ => None,
    }
}

/// True when a call is a path normalizer (`Path.GetFullPath`), NOT a standalone path sanitizer
/// (a subsequent prefix check promotes normalized paths to `Sanitized(CWE_MASK_PATH)`).
pub(crate) fn is_cs_path_normalizer(func_txt: &str, mname: &str) -> bool {
    base_method(mname) == "GetFullPath" && last_segment(receiver(func_txt)) == "Path"
}
