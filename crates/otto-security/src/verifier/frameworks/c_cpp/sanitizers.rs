//! CWE-typed sanitizers and path normalizers for C and C++ libraries.

use crate::verifier::eval::{CWE_MASK_ALL_INJECTION, CWE_MASK_CRLF, CWE_MASK_SQLI, CWE_MASK_XSS};

use super::helpers::{
    extract_template_arg, free_name, is_numeric_cpp_type, is_pqxx_tx_receiver, last_seg,
    split_callee, strip_template,
};

/// CWE-typed sanitizer mask, or `None` for unmodeled calls.
///
/// Path normalizers (`realpath`, `boost::filesystem::canonical`, `canonicalFilePath`) and
/// basename strippers (`basename`, `filename()`) are NOT standalone sanitizers and return `None`
/// here; use [`is_c_path_normalizer`] for normalizers.
/// For handle-first 2-arg sanitizers (`PQescapeLiteral`, `curl_easy_escape`,
/// `xmlEncodeSpecialChars`), callers MUST inspect argument [`c_sanitizer_input_index`].
pub(crate) fn c_sanitizer_mask(func_txt: &str, mname: &str) -> Option<u32> {
    let (recv, name) = split_callee(func_txt);
    let m = if mname.is_empty() {
        name
    } else {
        strip_template(mname)
    };
    let f = func_txt.trim();
    let recv_seg = last_seg(recv);
    match m {
        // Qt `QString::toHtmlEscaped()` method (never bare).
        "toHtmlEscaped" if !recv.is_empty() => Some(CWE_MASK_XSS),
        // Known library HTML escapers only — never bare `htmlEscape` or arbitrary local helpers.
        "htmlTranslate" if recv.contains("HttpViewData") || recv.contains("drogon") => {
            Some(CWE_MASK_XSS)
        }
        "htmlEscape" | "htmlEncode"
            if matches!(
                recv,
                "drogon::HttpViewData"
                    | "HttpViewData"
                    | "Qt"
                    | "QString"
                    | "crow"
                    | "Poco"
                    | "Poco::HTML"
                    | "Wt::Utils"
            ) || recv.ends_with("::HttpViewData")
                || recv.ends_with("::Utils") =>
        {
            Some(CWE_MASK_XSS)
        }
        "html_escape" if recv.contains("mustache") => Some(CWE_MASK_XSS),
        "escape" if recv == "Qt" || recv == "cppcms::util" => Some(CWE_MASK_XSS),
        "escape_text" if recv == "Glib::Markup" || recv.ends_with("::Markup") => Some(CWE_MASK_XSS),
        "g_markup_escape_text" if free_name(f).is_some() => Some(CWE_MASK_XSS),
        "xmlEncodeEntitiesReentrant" | "xmlEncodeSpecialChars" if free_name(f).is_some() => {
            Some(CWE_MASK_XSS)
        }
        "curl_easy_escape" | "curl_escape" | "g_uri_escape_string" if free_name(f).is_some() => {
            Some(CWE_MASK_XSS | CWE_MASK_CRLF)
        }
        "urlEncode"
            if recv.contains("drogon")
                || recv.contains("Poco")
                || recv.contains("crow")
                || recv.contains("curl")
                || recv.contains("Wt::Utils")
                || recv == "QUrl" =>
        {
            Some(CWE_MASK_XSS | CWE_MASK_CRLF)
        }
        "encode" if recv == "Poco::URI" || recv == "boost::urls" => {
            Some(CWE_MASK_XSS | CWE_MASK_CRLF)
        }
        "PQescapeLiteral" | "PQescapeIdentifier" if free_name(f).is_some() => Some(CWE_MASK_SQLI),
        // Only pqxx `quote`/`quote_name` add SQL quotes (`esc` does not, leaving numeric SQLi open).
        "quote" | "quote_name" if is_pqxx_tx_receiver(recv_seg) => Some(CWE_MASK_SQLI),
        "atoi" | "atol" | "atoll" | "strtol" | "strtoul" | "strtoll" | "strtoull" | "strtod"
        | "strtof" | "stoi" | "stol" | "stoll" | "stoul" | "stoull" | "stod" | "stof"
            if free_name(f).is_some() =>
        {
            Some(CWE_MASK_ALL_INJECTION)
        }
        "toInt" | "toLong" | "toUInt" | "toULong" | "toLongLong" | "toDouble"
            if !recv.is_empty() =>
        {
            Some(CWE_MASK_ALL_INJECTION)
        }
        // Abseil strict numeric parsers.
        "SimpleAtoi" | "SimpleAtol" | "SimpleAtof" | "SimpleAtod" | "SimpleAtob"
        | "SimpleHexAtoi"
            if recv == "absl" =>
        {
            Some(CWE_MASK_ALL_INJECTION)
        }
        // Only numeric/bool target types neutralize injections (`boost::lexical_cast<string>` does NOT).
        "lexical_cast"
            if f.contains("boost") && extract_template_arg(f).is_some_and(is_numeric_cpp_type) =>
        {
            Some(CWE_MASK_ALL_INJECTION)
        }
        _ => None,
    }
}

/// Argument index of the untrusted input for C/C++ sanitizers (`1` for handle-first APIs like
/// `curl_easy_escape(curl, str, len)` and `PQescapeLiteral(conn, str, len)`, `0` otherwise).
pub(crate) fn c_sanitizer_input_index(func_txt: &str, mname: &str) -> usize {
    let (_, name) = split_callee(func_txt);
    let m = if mname.is_empty() {
        name
    } else {
        strip_template(mname)
    };
    match m {
        "PQescapeLiteral"
        | "PQescapeIdentifier"
        | "curl_easy_escape"
        | "xmlEncodeEntitiesReentrant"
        | "xmlEncodeSpecialChars" => 1,
        _ => 0,
    }
}

/// True when a call normalizes/canonicalizes a path (`realpath`, `boost::filesystem::canonical`,
/// `std::filesystem::canonical`, `QFileInfo::canonicalFilePath`, `g_canonicalize_filename`,
/// `uv_fs_realpath`, `apr_filepath_merge`). Normalizers do NOT sanitize traversal alone; a
/// subsequent prefix check promotes the variable to `Sanitized(CWE_MASK_PATH)`.
pub(crate) fn is_c_path_normalizer(func_txt: &str, mname: &str) -> bool {
    let (recv, name) = split_callee(func_txt);
    let m = if mname.is_empty() {
        name
    } else {
        strip_template(mname)
    };
    let f = func_txt.trim();
    match m {
        "realpath"
        | "canonicalize_file_name"
        | "_fullpath"
        | "g_canonicalize_filename"
        | "uv_fs_realpath"
        | "apr_filepath_merge"
            if free_name(f).is_some() =>
        {
            true
        }
        "canonical" | "weakly_canonical"
            if f.contains("filesystem") || recv == "fs" || recv.ends_with("fs") =>
        {
            true
        }
        "canonicalFilePath" if !recv.is_empty() => true,
        _ => false,
    }
}
