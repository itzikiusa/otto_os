//! C / C++ framework & library knowledge catalog (pure, deterministic, zero AI, zero I/O).
//!
//! Frameworks and libraries modeled (most used -> niche):
//! 1. POSIX / glibc / libc / Win32 (`system`/`popen`/`exec*` CWE-78, `gets`/`strcpy`/`strcat`/
//!    `sprintf`/`vsprintf`/unbounded `scanf("%s")` CWE-120, `fopen`/`open`/`unlink`/`remove`
//!    CWE-22, `realpath` normalizer, `atoi`/`strtol` numeric conversions)
//! 2. Boost (`boost::process::system`/`child`/`spawn` CWE-78, Boost.Beast `req.target()`/`body()`
//!    sources, `boost::filesystem::canonical` normalizer, `filesystem::remove` CWE-22)
//! 3. Qt (`QSqlQuery::exec`/`prepare` arg 0 CWE-89, `QProcess::start`/`startDetached`/`execute`
//!    CWE-78, `QFile` CWE-22, `QNetworkRequest` CWE-918, `QString::toHtmlEscaped` CWE-79,
//!    `QHttpServerRequest` sources)
//! 4. Crow / Drogon / Oat++ / cpp-httplib / Pistache / CivetWeb / libmicrohttpd (request sources,
//!    redirects CWE-601, HTML response bodies CWE-79)
//! 5. SQLite3 (`sqlite3_exec`/`sqlite3_prepare*` SQL arg 1 only; `sqlite3_bind_*` safe)
//! 6. libpq / libpqxx / MySQL C API / ODBC (`PQexec`/`PQexecParams` arg 1, `PQprepare` arg 2,
//!    `mysql_query`/`mysql_real_query` arg 1, `SQLExecDirect`/`SQLPrepare` arg 1, pqxx `exec`)
//! 7. libcurl / cpr / httplib::Client / Boost.Asio resolver (CWE-918; `CURLOPT_URL` only)
//! 8. libxml2 / Xerces-C (`XML_PARSE_NOENT`/`XML_PARSE_DTDLOAD`, `xmlSubstituteEntitiesDefault(1)`,
//!    `setLoadExternalDTD(true)` CWE-611; `xmlXPathEvalExpression` CWE-643)
//! 9. OpenSSL / BoringSSL / mbedTLS (`MD5`/`SHA1`/`EVP_md5`/`EVP_sha1` CWE-328; DES/RC4/RC2/
//!    Blowfish/ECB CWE-327)
//! 10. OpenLDAP (`ldap_search_s`/`ldap_search_ext_s` base + filter CWE-90)
//! 11. CGI / FastCGI (`FCGI_gets`, `getenv("QUERY_STRING")` & other CGI request variables only;
//!     a generic `getenv("HOME")` is never a source)
//! 12. uWebSockets (`req->getQuery`/`getParameter`/`getHeader`, `res->end`/`writeHeader`)
//! 13. Poco (`HTMLForm::get`, `request.getURI()`, `Poco::Process::launch`, `Poco::File`,
//!     `HTTPClientSession`, `Poco::Data` `session << sql`)
//! 14. libevent evhttp (`evhttp_request_get_uri`/`evhttp_find_header`, Location header)
//! 15. MySQL Connector/C++ & MariaDB Connector/C (`Statement::executeQuery`/`execute`,
//!     `prepareStatement`, X DevAPI `Session::sql`; C API shared with MySQL)
//! 16. SOCI (`sql << query`; `use(x)` bound values are safe)
//! 17. ODB (`db->query<T>(text)`, `db->execute(sql)`)
//! 18. mongoc / libbson / mongocxx (`bson_new_from_json`, `$where`, `bsoncxx::from_json`) CWE-943
//! 19. hiredis / redis-plus-plus (`redisCommand` format text only; `eval` Lua CWE-94)
//! 20. Boost.Asio resolver / cpr / httplib::Client (CWE-918)
//! 21. unixODBC (`SQLExecDirect`/`SQLPrepare` SQL text only)
//!
//! Calling convention: `func_txt` is the callee text (`system`, `std::system`, `req.url_params.get`,
//! `req->getParameter`, `bp::child`, `QProcess::startDetached`), `mname` its simple name, `args`
//! the evaluated positional arguments, `raw_args` their raw source text (flag/option detection
//! only). Constructors / declarations (`std::ifstream in(path)`, `QFile f(path)`) are passed with
//! the type as `func_txt`. CWE-120/918/327/328 hits carry `mask == 0` (never refutable).

use super::super::eval::{
    cwe_to_mask, AbstractValue, CWE_MASK_ALL_INJECTION, CWE_MASK_CRLF, CWE_MASK_SQLI, CWE_MASK_XSS,
};
use super::{contains_any, FrameworkSinkHit, SinkArgScope};

/// CGI request variables (RFC 3875) carrying attacker-controlled request data.
const CGI_REQUEST_VARS: &[&str] = &[
    "QUERY_STRING",
    "PATH_INFO",
    "PATH_TRANSLATED",
    "REQUEST_URI",
    "SCRIPT_URL",
    "CONTENT_TYPE",
];

/// Request accessor methods (Crow, cpp-httplib, Drogon, Oat++, Pistache, Beast, QtHttpServer).
const REQUEST_SOURCE_METHODS: &[&str] = &[
    "get_param_value",
    "get_param_values",
    "get_header_value",
    "get_file_value",
    "getParameter",
    "getParameters",
    "getOptionalParameter",
    "getHeader",
    "getHeaders",
    "getCookie",
    "getCookies",
    "getBody",
    "getQuery",
    "getPath",
    "getJsonObject",
    "getQueryParameter",
    "getQueryParameters",
    "getPathVariable",
    "getPathTail",
    "readBodyToString",
    "getURI",
    "getUrl",
    "getUri",
    "target",
    "body",
    "param",
    "query",
    "resource",
    "headers",
    "cookies",
    "url",
    "value",
    "queryItemValue",
    "at",
    "find",
];

/// Request sub-collections whose element accessors return attacker data (`req.url_params.get`).
const REQUEST_COLLECTIONS: &[&str] = &[
    "url_params",
    "query",
    "headers",
    "cookies",
    "params",
    "form",
    "url",
    "body",
    "files",
];

/// Non-data accessors on a request collection.
const NON_DATA_METHODS: &[&str] = &[
    "has",
    "has_param",
    "has_header",
    "count",
    "size",
    "empty",
    "contains",
    "hasQueryItem",
    "isEmpty",
    "keys",
];

const SQLITE_PREPARE: &[&str] = &[
    "sqlite3_exec",
    "sqlite3_prepare",
    "sqlite3_prepare_v2",
    "sqlite3_prepare_v3",
    "sqlite3_prepare16",
    "sqlite3_prepare16_v2",
    "sqlite3_prepare16_v3",
];

const SQL_ARG1_FUNCS: &[&str] = &[
    "PQexec",
    "PQexecParams",
    "PQsendQuery",
    "PQsendQueryParams",
    "mysql_query",
    "mysql_real_query",
    "mysql_send_query",
    "mysql_stmt_prepare",
    "SQLExecDirect",
    "SQLExecDirectA",
    "SQLExecDirectW",
    "SQLPrepare",
    "SQLPrepareA",
    "SQLPrepareW",
];

const LIBXML_READERS: &[&str] = &[
    "xmlReadMemory",
    "xmlReadFile",
    "xmlReadDoc",
    "xmlReadFd",
    "xmlReadIO",
    "xmlCtxtReadMemory",
    "xmlCtxtReadFile",
    "xmlCtxtReadDoc",
    "xmlCtxtReadFd",
    "xmlCtxtUseOptions",
    "xmlParseInNodeContext",
    "xmlCreatePushParserCtxt",
];

const WEAK_HASH_FUNCS: &[&str] = &[
    "MD5",
    "MD5_Init",
    "MD5_Update",
    "MD5_Final",
    "MD4",
    "MD4_Init",
    "SHA1",
    "SHA1_Init",
    "SHA1_Update",
    "SHA1_Final",
    "EVP_md5",
    "EVP_md4",
    "EVP_sha1",
    "EVP_md5_sha1",
];

/// Fast prefilter tokens: a file without any of these has no modeled C/C++ sink.
const SINK_TOKENS: &[&str] = &[
    "system",
    "popen",
    "exec",
    "spawn",
    "CreateProcess",
    "ShellExecute",
    "gets",
    "strcpy",
    "strcat",
    "wcscpy",
    "wcscat",
    "sprintf",
    "scanf",
    "fopen",
    "open(",
    "unlink",
    "remove",
    "rename",
    "rmdir",
    "mkdir",
    "chmod",
    "stream",
    "QFile",
    "QProcess",
    "QSqlQuery",
    "prepare",
    "QNetworkRequest",
    "setUrl",
    "redirect",
    "Redirect",
    "set_content",
    "setBody",
    "createResponse",
    "send(",
    "mg_printf",
    "mg_write",
    "MHD_",
    "Location",
    "sqlite3_",
    "PQ",
    "mysql_",
    "SQLExec",
    "SQLPrepare",
    "curl_easy_setopt",
    "cpr::",
    "Client",
    "resolve",
    "xmlRead",
    "xmlCtxt",
    "xmlSubstituteEntitiesDefault",
    "xmlXPath",
    "LoadExternalDTD",
    "DefaultEntityResolution",
    "MD5",
    "MD4",
    "SHA1",
    "EVP_",
    "DES_",
    "RC4",
    "BF_set_key",
    "mbedtls_",
    "ldap_search",
    "boost::process",
    "bp::",
    "redisCommand",
    "redisAppendCommand",
    "bson_",
    "BCON_NEW",
    "evhttp_",
    "writeHeader",
    "end(",
    "launch",
    "executeQuery",
    "executeUpdate",
    "prepareStatement",
    ".sql(",
    "<<",
    "query",
    "from_json",
    "kvp",
    "command(",
    "eval",
    "Poco::",
];

// ---------------------------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------------------------

/// Splits a callee into `(receiver, name)` at the last top-level `.`, `->` or `::`.
fn split_callee(func_txt: &str) -> (&str, &str) {
    let f = strip_template(func_txt.trim());
    let bytes = f.as_bytes();
    let mut depth = 0i32;
    let mut cut: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'<' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {
                if depth == 0 {
                    cut = Some((i - 1, i + 1));
                }
            }
            b'>' => depth -= 1,
            b'.' if depth == 0 => cut = Some((i, i + 1)),
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => {
                cut = Some((i, i + 2));
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    match cut {
        Some((s, e)) => (f[..s].trim(), f[e..].trim()),
        None => ("", f),
    }
}

/// Strips a trailing balanced template argument list (`add<Http::Header::Location>` -> `add`).
fn strip_template(s: &str) -> &str {
    let t = s.trim();
    if !t.ends_with('>') || t.ends_with("->") {
        return t;
    }
    let mut depth = 0i32;
    for (i, ch) in t.char_indices().rev() {
        match ch {
            '>' => depth += 1,
            '<' => {
                depth -= 1;
                if depth == 0 {
                    return t[..i].trim_end();
                }
            }
            _ => {}
        }
    }
    t
}

/// Name of a free (non-member) function call: `system`, `::system`, `std::system`.
fn free_name(func_txt: &str) -> Option<&str> {
    let f = func_txt.trim();
    let f = f.strip_prefix("::").unwrap_or(f);
    let f = f.strip_prefix("std::").unwrap_or(f);
    if f.contains('.') || f.contains("->") || f.contains("::") || f.is_empty() {
        None
    } else {
        Some(f)
    }
}

/// Last identifier segment of a receiver expression (`req.url_params` -> `url_params`).
fn last_seg(recv: &str) -> &str {
    let (_, name) = split_callee(recv);
    let name = name.split(['(', '[']).next().unwrap_or(name);
    name.trim_start_matches(['*', '&']).trim()
}

fn is_request_ident(seg: &str) -> bool {
    let l = seg.trim_start_matches(['*', '&', '_']).to_ascii_lowercase();
    let l = l.trim_end_matches('_');
    l == "req" || l == "request" || l.ends_with("request") || l.ends_with("_req")
}

fn is_response_ident(seg: &str) -> bool {
    let l = seg.trim_start_matches(['*', '&', '_']).to_ascii_lowercase();
    let l = l.trim_end_matches('_');
    matches!(l, "res" | "resp" | "rsp" | "response" | "reply") || l.ends_with("response")
}

fn lower_has(s: &str, needles: &[&str]) -> bool {
    let l = s.to_ascii_lowercase();
    needles.iter().any(|n| l.contains(n))
}

fn arg_count(args: &[AbstractValue], raw_args: &[&str]) -> usize {
    args.len().max(raw_args.len())
}

/// Folded constant or raw text of argument `idx` contains (case-insensitive) one of `needles`.
fn arg_has(args: &[AbstractValue], raw_args: &[&str], idx: usize, needles: &[&str]) -> bool {
    match args.get(idx) {
        Some(AbstractValue::ConstStr(s)) if lower_has(s, needles) => return true,
        Some(AbstractValue::ConstBool(b))
            if needles.contains(&if *b { "true" } else { "false" }) =>
        {
            return true;
        }
        _ => {}
    }
    raw_args.get(idx).is_some_and(|r| lower_has(r, needles))
}

fn any_arg_from_has(
    args: &[AbstractValue],
    raw_args: &[&str],
    from: usize,
    needles: &[&str],
) -> bool {
    (from..arg_count(args, raw_args)).any(|i| arg_has(args, raw_args, i, needles))
}

/// A `printf`-family format literal with no `%s` / `%ls` / `%[` conversion cannot overflow from
/// attacker text (numeric conversions are bounded); `None` when the format is not a literal.
fn format_has_string_conversion(raw_fmt: Option<&&str>) -> Option<bool> {
    let fmt = raw_fmt?.trim();
    if !(fmt.starts_with('"') || fmt.starts_with("L\"")) {
        return None;
    }
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let mut j = i + 1;
            while j < bytes.len()
                && (bytes[j].is_ascii_digit() || b"-+ #.*lhzjt".contains(&bytes[j]))
            {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], b's' | b'S' | b'[') {
                return Some(true);
            }
            i = j;
        }
        i += 1;
    }
    Some(false)
}

/// A `scanf`-family format containing a width-less `%s` / `%[` conversion (always overflowable).
fn has_unbounded_scan(raw_fmt: Option<&&str>) -> bool {
    let Some(fmt) = raw_fmt else { return false };
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'%' {
            let next = bytes[i + 1];
            if next == b'%' {
                i += 2;
                continue;
            }
            if matches!(next, b's' | b'[') {
                return true;
            }
            if next == b'l' && bytes.get(i + 2).is_some_and(|b| matches!(b, b's' | b'[')) {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn hit(
    cwe: &'static str,
    rule_id: &'static str,
    message: &'static str,
    scope: SinkArgScope,
) -> Option<FrameworkSinkHit> {
    Some(FrameworkSinkHit {
        cwe,
        mask: cwe_to_mask(cwe),
        rule_id,
        message,
        scope,
    })
}

// ---------------------------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------------------------

/// True when a call returns attacker-controlled HTTP/CGI request data. `getenv` is a source ONLY
/// for CGI request variables (`QUERY_STRING`, `HTTP_*`, ...), never for `HOME`/`PATH`/config.
pub(crate) fn is_c_source_call(func_txt: &str, mname: &str, raw_args: &[&str]) -> bool {
    if let Some(name) = free_name(func_txt) {
        return match name {
            "gets"
            | "_getws"
            | "FCGI_gets"
            | "FCGI_fgets"
            | "MHD_lookup_connection_value"
            | "mg_get_header"
            | "mg_get_request_info"
            | "evhttp_request_get_uri"
            | "evhttp_find_header" => true,
            "getenv" | "secure_getenv" | "_wgetenv" | "FCGX_GetParam" => {
                raw_args.first().is_some_and(|r| is_cgi_request_var(r))
            }
            _ => false,
        };
    }
    let (recv, name) = split_callee(func_txt);
    let m = if mname.is_empty() {
        name
    } else {
        strip_template(mname)
    };
    if NON_DATA_METHODS.contains(&m) {
        return false;
    }
    if is_request_ident(last_seg(recv)) && REQUEST_SOURCE_METHODS.contains(&m) {
        return true;
    }
    // Poco `HTMLForm form(request); form.get("x")`.
    let recv_l = last_seg(recv).to_ascii_lowercase();
    if matches!(m, "get" | "getValue")
        && (recv_l == "form" || recv_l.ends_with("_form") || recv_l.ends_with("htmlform"))
    {
        return true;
    }
    // `req.url_params.get("x")` (Crow), `request.query().get("x")` (Pistache),
    // `request.query().queryItemValue("x")` (QtHttpServer).
    let (outer, coll) = split_callee(recv);
    let coll = coll.split('(').next().unwrap_or(coll);
    REQUEST_COLLECTIONS.contains(&coll) && is_request_ident(last_seg(outer))
}

fn is_cgi_request_var(raw: &str) -> bool {
    let name = raw.trim().trim_start_matches('L').trim_matches('"');
    CGI_REQUEST_VARS.contains(&name) || name.starts_with("HTTP_")
}

// ---------------------------------------------------------------------------------------------
// Sanitizers
// ---------------------------------------------------------------------------------------------

/// Extracts the top-level template argument from `foo<T>` (returns `None` when absent).
fn extract_template_arg(s: &str) -> Option<&str> {
    let t = s.trim();
    if !t.ends_with('>') || t.ends_with("->") {
        return None;
    }
    let mut depth = 0i32;
    for (i, ch) in t.char_indices().rev() {
        match ch {
            '>' => depth += 1,
            '<' => {
                depth -= 1;
                if depth == 0 {
                    return Some(t[i + 1..t.len() - 1].trim());
                }
            }
            _ => {}
        }
    }
    None
}

/// True when `ty` is an explicitly numeric or boolean C/C++ scalar type (never `string`).
fn is_numeric_cpp_type(ty: &str) -> bool {
    let norm: String = ty
        .split_whitespace()
        .filter(|tok| !matches!(*tok, "const" | "volatile"))
        .collect::<Vec<_>>()
        .join(" ");
    let base = norm.strip_prefix("std::").unwrap_or(&norm);
    matches!(
        base,
        "int"
            | "long"
            | "long long"
            | "short"
            | "unsigned"
            | "unsigned int"
            | "unsigned long"
            | "unsigned long long"
            | "unsigned short"
            | "signed"
            | "signed int"
            | "signed long"
            | "signed long long"
            | "signed short"
            | "size_t"
            | "ssize_t"
            | "ptrdiff_t"
            | "int8_t"
            | "int16_t"
            | "int32_t"
            | "int64_t"
            | "uint8_t"
            | "uint16_t"
            | "uint32_t"
            | "uint64_t"
            | "float"
            | "double"
            | "long double"
            | "bool"
    )
}

/// True when `recv_seg` is a libpqxx transaction/work receiver (never `ctx` or `context`).
fn is_pqxx_tx_receiver(recv_seg: &str) -> bool {
    let l = recv_seg
        .trim_start_matches(['*', '&', '_'])
        .trim_end_matches('_')
        .to_ascii_lowercase();
    matches!(l.as_str(), "tx" | "txn" | "ntx" | "nontx" | "work")
        || l.ends_with("_tx")
        || l.ends_with("_txn")
        || l.contains("txn")
        || l.contains("transaction")
        || l.contains("pqxx")
        || l.contains("conn")
}

/// CWE-typed sanitizer mask, or `None` for unmodeled calls.
///
/// Path normalizers (`realpath`, `boost::filesystem::canonical`, `canonicalFilePath`) and
/// basename strippers (`basename`, `filename()`) are NOT standalone sanitizers and return `None`
/// here; use [`is_c_path_normalizer`] for normalizers.
/// For handle-first 2-arg sanitizers (`PQescapeLiteral`, `curl_easy_escape`,
/// `xmlEncodeSpecialChars`), callers MUST inspect argument [`c_sanitizer_input_index`].
pub(crate) fn c_sanitizer_mask(func_txt: &str, mname: &str) -> Option<u16> {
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
        "htmlEscape"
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
        "escape" if recv == "Qt" => Some(CWE_MASK_XSS),
        "xmlEncodeEntitiesReentrant" | "xmlEncodeSpecialChars" if free_name(f).is_some() => {
            Some(CWE_MASK_XSS)
        }
        "curl_easy_escape" | "curl_escape" if free_name(f).is_some() => {
            Some(CWE_MASK_XSS | CWE_MASK_CRLF)
        }
        "urlEncode"
            if recv.contains("drogon")
                || recv.contains("Poco")
                || recv.contains("crow")
                || recv.contains("curl")
                || recv == "QUrl" =>
        {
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
/// `std::filesystem::canonical`, `QFileInfo::canonicalFilePath`). Normalizers do NOT sanitize
/// traversal alone; a subsequent prefix check promotes the variable to `Sanitized(CWE_MASK_PATH)`.
pub(crate) fn is_c_path_normalizer(func_txt: &str, mname: &str) -> bool {
    let (recv, name) = split_callee(func_txt);
    let m = if mname.is_empty() {
        name
    } else {
        strip_template(mname)
    };
    let f = func_txt.trim();
    match m {
        "realpath" | "canonicalize_file_name" | "_fullpath" if free_name(f).is_some() => true,
        "canonical" | "weakly_canonical" if f.contains("filesystem") || recv == "fs" => true,
        "canonicalFilePath" if !recv.is_empty() => true,
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Sinks
// ---------------------------------------------------------------------------------------------

/// Matches a C / C++ library or framework security sink.
pub(crate) fn match_c_sink(
    func_txt: &str,
    mname: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    let (recv, name) = split_callee(func_txt);
    let m = if mname.is_empty() {
        name
    } else {
        strip_template(mname)
    };
    if let Some(free) = free_name(func_txt) {
        if let Some(h) = match_c_libc(free, args, raw_args)
            .or_else(|| match_c_db_net_free(free, raw_args))
            .or_else(|| match_c_xml_crypto(free, args, raw_args))
            .or_else(|| match_c_server_free(free, args, raw_args))
            .or_else(|| match_c_nosql_free(free, raw_args))
        {
            return Some(h);
        }
    }
    match_cpp_libs(func_txt, recv, m, args, raw_args)
        .or_else(|| match_cpp_web(func_txt, recv, m, args, raw_args))
        .or_else(|| match_cpp_nosql_misc(func_txt, recv, m, args, raw_args))
        .or_else(|| match_cpp_db_net(func_txt, recv, m, args, raw_args))
}

/// hiredis, mongoc / libbson and libevent free functions.
fn match_c_nosql_free(name: &str, raw_args: &[&str]) -> Option<FrameworkSinkHit> {
    const NOSQL: &str = "otto.verifier.c.nosql-injection";
    match name {
        // `%s` / `%b` arguments are sent binary-safe; only the command format text is checked.
        "redisCommand" | "redisAppendCommand" | "redisAsyncCommand" => hit(
            "CWE-943",
            NOSQL,
            "Tainted Redis command format reaches hiredis (format arguments are safe).",
            SinkArgScope::Index(if name == "redisAsyncCommand" { 3 } else { 1 }),
        ),
        "bson_new_from_json" => hit(
            "CWE-943",
            NOSQL,
            "Tainted JSON parsed into a MongoDB (libbson) query document.",
            SinkArgScope::Index(0),
        ),
        "bson_init_from_json" => hit(
            "CWE-943",
            NOSQL,
            "Tainted JSON parsed into a MongoDB (libbson) query document.",
            SinkArgScope::Index(1),
        ),
        "BCON_NEW" | "bcon_new" if raw_args.iter().any(|r| r.contains("$where")) => hit(
            "CWE-94",
            "otto.verifier.c.mongodb-where-injection",
            "Tainted JavaScript reaches a MongoDB $where filter.",
            SinkArgScope::All,
        ),
        "evhttp_add_header" if raw_args.get(1).is_some_and(|r| lower_has(r, &["location"])) => hit(
            "CWE-601",
            "otto.verifier.c.open-redirect",
            "Tainted Location header added to a libevent response.",
            SinkArgScope::Index(2),
        ),
        _ => None,
    }
}

/// uWebSockets, Poco, MySQL Connector/C++, SOCI, ODB, mongocxx, redis-plus-plus members.
fn match_cpp_nosql_misc(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SQL: &str = "otto.verifier.cpp.sql-injection";
    const NOSQL: &str = "otto.verifier.cpp.nosql-injection";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    if arg_count(args, raw_args) == 0 {
        return None;
    }
    let resp = is_response_ident(seg);
    match m {
        // uWebSockets `res->end(body)` / `res->write(body)` / `res->writeHeader("Location", u)`.
        "end" | "write" | "tryEnd" if resp && func_txt.contains("->") => {
            return hit(
                "CWE-79",
                "otto.verifier.cpp.xss",
                "Tainted body written to a uWebSockets HTTP response.",
                SinkArgScope::Index(0),
            );
        }
        "writeHeader" if resp && arg_has(args, raw_args, 0, &["location"]) => {
            return hit(
                "CWE-601",
                "otto.verifier.cpp.open-redirect",
                "Tainted Location header written to a uWebSockets response.",
                SinkArgScope::Index(1),
            );
        }
        // Poco::Process::launch(cmd, args).
        "launch" if recv.ends_with("Process") => {
            return hit(
                "CWE-78",
                "otto.verifier.cpp.command-injection",
                "Tainted command reaches Poco::Process::launch.",
                SinkArgScope::All,
            );
        }
        // MySQL Connector/C++ (JDBC-style) and X DevAPI.
        "executeQuery" | "executeUpdate" | "execute" if lower_has(seg, &["stmt", "statement"]) => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches MySQL Connector/C++ Statement.",
                SinkArgScope::Index(0),
            );
        }
        "prepareStatement" => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches Connector/C++ prepareStatement.",
                SinkArgScope::Index(0),
            );
        }
        "sql" if lower_has(seg, &["session", "sess"]) => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches MySQL X DevAPI Session::sql.",
                SinkArgScope::Index(0),
            );
        }
        // SOCI / Poco::Data `sql << query` (binary `<<` passed as `operator<<`, RHS as arg 0).
        "operator<<" if lower_has(recv, &["sql", "session", "once", "prepare"]) => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL streamed into a SOCI/Poco::Data session.",
                SinkArgScope::Index(0),
            );
        }
        // ODB `db->query<T>("age > " + x)` / `db->execute(sql)`.
        "query" | "query_one" | "query_value" | "execute"
            if lower_has(seg, &["db", "database"])
                && !lower_has(seg, &["redis", "mongo", "rocks", "level", "lmdb"]) =>
        {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL text reaches ODB database query/execute.",
                SinkArgScope::Index(0),
            );
        }
        "from_json" if recv.ends_with("bsoncxx") || recv.ends_with("json") => {
            return hit(
                "CWE-943",
                NOSQL,
                "Tainted JSON parsed into a mongocxx query document.",
                SinkArgScope::Index(0),
            );
        }
        "kvp" if arg_has(args, raw_args, 0, &["$where"]) => {
            return hit(
                "CWE-94",
                "otto.verifier.cpp.mongodb-where-injection",
                "Tainted JavaScript reaches a mongocxx $where filter.",
                SinkArgScope::Index(1),
            );
        }
        // redis-plus-plus generic command / Lua eval.
        "command" if lower_has(seg, &["redis"]) => {
            return hit(
                "CWE-943",
                NOSQL,
                "Tainted command reaches redis-plus-plus command().",
                SinkArgScope::Index(0),
            );
        }
        "eval" | "evalsha" if lower_has(seg, &["redis"]) => {
            return hit(
                "CWE-94",
                "otto.verifier.cpp.redis-lua-injection",
                "Tainted Lua script reaches redis-plus-plus eval (keys/args are safe).",
                SinkArgScope::Index(0),
            );
        }
        _ => {}
    }
    if matches!(
        f,
        "Poco::File" | "Poco::FileInputStream" | "Poco::FileOutputStream"
    ) {
        return hit(
            "CWE-22",
            "otto.verifier.cpp.path-traversal",
            "Tainted path reaches Poco::File.",
            SinkArgScope::Index(0),
        );
    }
    if matches!(
        f,
        "Poco::Net::HTTPClientSession" | "HTTPClientSession" | "Poco::Net::HTTPSClientSession"
    ) {
        return hit(
            "CWE-918",
            "otto.verifier.cpp.ssrf",
            "Tainted host reaches Poco HTTPClientSession.",
            SinkArgScope::All,
        );
    }
    None
}

/// POSIX / glibc / libc / Win32 command, buffer and filesystem sinks.
fn match_c_libc(name: &str, args: &[AbstractValue], raw_args: &[&str]) -> Option<FrameworkSinkHit> {
    const CMD: &str = "otto.verifier.c.command-injection";
    const BOF: &str = "otto.verifier.c.buffer-overflow";
    const PATH: &str = "otto.verifier.c.path-traversal";
    match name {
        "system" | "_wsystem" | "popen" | "_popen" | "_wpopen" => hit(
            "CWE-78",
            CMD,
            "Tainted command string reaches a shell (system/popen).",
            SinkArgScope::Index(0),
        ),
        "execl" | "execlp" | "execle" | "execv" | "execvp" | "execve" | "execvpe"
        | "posix_spawn" | "posix_spawnp" | "ShellExecuteA" | "ShellExecuteW" | "ShellExecute"
        | "WinExec" => hit(
            "CWE-78",
            CMD,
            "Tainted program/argument reaches exec*/posix_spawn/ShellExecute.",
            SinkArgScope::All,
        ),
        "CreateProcessA" | "CreateProcessW" | "CreateProcess" => hit(
            "CWE-78",
            CMD,
            "Tainted command line reaches CreateProcess.",
            SinkArgScope::FirstN(2),
        ),
        "gets" | "_getws" => hit(
            "CWE-120",
            BOF,
            "gets() performs an unbounded read into a fixed buffer.",
            SinkArgScope::Unconditional,
        ),
        "strcpy" | "wcscpy" | "stpcpy" | "_mbscpy" | "lstrcpyA" | "lstrcpyW" | "strcat"
        | "wcscat" | "_mbscat" | "lstrcatA" | "lstrcatW" => hit(
            "CWE-120",
            BOF,
            "Tainted source copied without bounds (strcpy/strcat).",
            SinkArgScope::Index(1),
        ),
        "sprintf" | "vsprintf" | "wsprintfA" | "wsprintfW" => {
            if format_has_string_conversion(raw_args.get(1)) == Some(false) {
                return None;
            }
            hit(
                "CWE-120",
                BOF,
                "Tainted value formatted without bounds (sprintf/vsprintf).",
                SinkArgScope::All,
            )
        }
        "scanf" | "wscanf" if has_unbounded_scan(raw_args.first()) => hit(
            "CWE-120",
            BOF,
            "scanf with width-less %s/%[ conversion overflows its buffer.",
            SinkArgScope::Unconditional,
        ),
        "sscanf" | "fscanf" | "swscanf" | "fwscanf" if has_unbounded_scan(raw_args.get(1)) => hit(
            "CWE-120",
            BOF,
            "sscanf/fscanf with width-less %s/%[ conversion overflows its buffer.",
            SinkArgScope::Unconditional,
        ),
        "fopen" | "_wfopen" | "fopen64" | "freopen" | "open" | "open64" | "creat" | "unlink"
        | "rmdir" | "mkdir" | "chmod" | "chown" | "lchown" | "truncate" | "opendir"
        | "DeleteFileA" | "DeleteFileW" | "CreateFileA" | "CreateFileW" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches a filesystem API.",
            SinkArgScope::Index(0),
        ),
        // C `remove(path)` takes exactly one argument (`std::remove(first, last, v)` takes three).
        "remove" if arg_count(args, raw_args) == 1 => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches remove().",
            SinkArgScope::Index(0),
        ),
        "openat" | "unlinkat" | "fchmodat" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches *at() filesystem API.",
            SinkArgScope::Index(1),
        ),
        "rename" | "link" | "symlink" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches rename/link.",
            SinkArgScope::FirstN(2),
        ),
        "ifstream" | "ofstream" | "fstream" | "wifstream" | "wofstream" => hit(
            "CWE-22",
            PATH,
            "Tainted path opens a std::fstream.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}

/// SQLite3, libpq, MySQL C, ODBC, libcurl, OpenLDAP free functions.
fn match_c_db_net_free(name: &str, raw_args: &[&str]) -> Option<FrameworkSinkHit> {
    const SQL: &str = "otto.verifier.c.sql-injection";
    if SQLITE_PREPARE.contains(&name) || SQL_ARG1_FUNCS.contains(&name) {
        return hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches a C database API (bound parameters are safe).",
            SinkArgScope::Index(1),
        );
    }
    match name {
        "PQprepare" | "PQsendPrepare" => hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches libpq PQprepare.",
            SinkArgScope::Index(2),
        ),
        "curl_easy_setopt"
            if raw_args
                .get(1)
                .is_some_and(|r| matches!(r.trim(), "CURLOPT_URL" | "CURLOPT_PROXY")) =>
        {
            hit(
                "CWE-918",
                "otto.verifier.c.ssrf",
                "Tainted URL reaches libcurl CURLOPT_URL.",
                SinkArgScope::Index(2),
            )
        }
        "ldap_search_s" | "ldap_search_ext_s" | "ldap_search" | "ldap_search_ext"
        | "ldap_search_st" => hit(
            "CWE-90",
            "otto.verifier.c.ldap-injection",
            "Tainted LDAP base/filter reaches OpenLDAP search.",
            SinkArgScope::FirstN(4),
        ),
        _ => None,
    }
}

/// libxml2 XXE / XPath and OpenSSL / BoringSSL / mbedTLS weak crypto.
fn match_c_xml_crypto(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const XXE: &str = "otto.verifier.c.xxe";
    const HASH: &str = "otto.verifier.c.weak-hash";
    const CIPHER: &str = "otto.verifier.c.weak-cipher";
    let entity_flags = ["xml_parse_noent", "xml_parse_dtdload"];
    if LIBXML_READERS.contains(&name) && any_arg_from_has(args, raw_args, 0, &entity_flags) {
        return hit(
            "CWE-611",
            XXE,
            "libxml2 parse with XML_PARSE_NOENT/XML_PARSE_DTDLOAD expands external entities.",
            SinkArgScope::Unconditional,
        );
    }
    if name == "xmlSubstituteEntitiesDefault" && raw_args.first().is_some_and(|r| r.trim() == "1") {
        return hit(
            "CWE-611",
            XXE,
            "xmlSubstituteEntitiesDefault(1) enables external entity substitution.",
            SinkArgScope::Unconditional,
        );
    }
    if matches!(
        name,
        "xmlXPathEvalExpression" | "xmlXPathEval" | "xmlXPathCompile"
    ) {
        return hit(
            "CWE-643",
            "otto.verifier.c.xpath-injection",
            "Tainted XPath expression reaches libxml2 XPath evaluation.",
            SinkArgScope::Index(0),
        );
    }
    let weak_hash = WEAK_HASH_FUNCS.contains(&name)
        || name.starts_with("mbedtls_md5")
        || name.starts_with("mbedtls_sha1")
        || (matches!(name, "mbedtls_md_info_from_type" | "EVP_get_digestbyname")
            && any_arg_from_has(args, raw_args, 0, &["md5", "sha1", "\"sha-1\""]));
    if weak_hash {
        return hit(
            "CWE-328",
            HASH,
            "Weak cryptographic hash (MD4/MD5/SHA-1) used.",
            SinkArgScope::Unconditional,
        );
    }
    let weak_cipher = name.starts_with("EVP_des_")
        || name.starts_with("EVP_rc4")
        || name.starts_with("EVP_rc2_")
        || name.starts_with("EVP_bf_")
        || (name.starts_with("EVP_") && name.ends_with("_ecb"))
        || name.starts_with("DES_")
        || matches!(name, "RC4" | "RC4_set_key" | "BF_set_key")
        || name.starts_with("mbedtls_des_")
        || name.starts_with("mbedtls_des3_")
        || name.starts_with("mbedtls_arc4_");
    if weak_cipher {
        return hit(
            "CWE-327",
            CIPHER,
            "Broken or risky cipher/mode (DES/3DES/RC4/RC2/Blowfish/ECB) used.",
            SinkArgScope::Unconditional,
        );
    }
    None
}

/// CivetWeb / libmicrohttpd / Drogon static helpers exposed as free functions.
fn match_c_server_free(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const XSS: &str = "otto.verifier.c.xss";
    const REDIRECT: &str = "otto.verifier.c.open-redirect";
    match name {
        "mg_printf" | "mg_send_chunk" => hit(
            "CWE-79",
            XSS,
            "Tainted value written to a CivetWeb response.",
            SinkArgScope::All,
        ),
        "mg_write"
        | "MHD_create_response_from_buffer"
        | "MHD_create_response_from_buffer_copy"
        | "MHD_create_response_from_buffer_static" => hit(
            "CWE-79",
            XSS,
            "Tainted buffer becomes an HTTP response body.",
            SinkArgScope::Index(1),
        ),
        "mg_send_http_redirect" => hit(
            "CWE-601",
            REDIRECT,
            "Tainted URL reaches CivetWeb redirect.",
            SinkArgScope::Index(1),
        ),
        "MHD_add_response_header" if arg_has(args, raw_args, 1, &["location"]) => hit(
            "CWE-601",
            REDIRECT,
            "Tainted Location header added to libmicrohttpd response.",
            SinkArgScope::Index(2),
        ),
        _ => None,
    }
}

/// Boost.Process, std/Boost filesystem, Qt (QProcess / QFile / QSqlQuery / QNetworkRequest),
/// Xerces-C and std::fstream members.
fn match_cpp_libs(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const CMD: &str = "otto.verifier.cpp.command-injection";
    const PATH: &str = "otto.verifier.cpp.path-traversal";
    let f = strip_template(func_txt.trim());
    let boost_proc = recv.ends_with("process") || recv == "bp" || recv.ends_with("process::v2");
    if boost_proc
        && matches!(
            m,
            "system" | "child" | "spawn" | "async_system" | "process" | "execute"
        )
    {
        return hit(
            "CWE-78",
            CMD,
            "Tainted command reaches Boost.Process.",
            SinkArgScope::All,
        );
    }
    let fs_ns = recv.ends_with("filesystem") || recv == "fs";
    if fs_ns {
        return match m {
            "remove" | "remove_all" | "create_directory" | "create_directories" | "resize_file"
            | "permissions" => hit(
                "CWE-22",
                PATH,
                "Tainted path reaches std/boost::filesystem.",
                SinkArgScope::Index(0),
            ),
            "copy" | "copy_file" | "rename" | "create_symlink" => hit(
                "CWE-22",
                PATH,
                "Tainted path reaches std/boost::filesystem copy/rename.",
                SinkArgScope::FirstN(2),
            ),
            _ => None,
        };
    }
    let seg = last_seg(recv);
    let proc_recv = recv == "QProcess" || lower_has(seg, &["proc"]);
    if proc_recv
        && matches!(
            m,
            "start" | "startDetached" | "execute" | "setProgram" | "setArguments" | "startCommand"
        )
    {
        return hit(
            "CWE-78",
            CMD,
            "Tainted program/arguments reach QProcess.",
            SinkArgScope::All,
        );
    }
    if f == "QFile" || (recv.is_empty() && m == "QFile") {
        return hit(
            "CWE-22",
            PATH,
            "Tainted path opens a QFile.",
            SinkArgScope::Index(0),
        );
    }
    if recv == "QFile" {
        return match m {
            "remove" | "moveToTrash" | "setPermissions" => hit(
                "CWE-22",
                PATH,
                "Tainted path reaches QFile static API.",
                SinkArgScope::Index(0),
            ),
            "copy" | "rename" | "link" => hit(
                "CWE-22",
                PATH,
                "Tainted path reaches QFile copy/rename.",
                SinkArgScope::FirstN(2),
            ),
            _ => None,
        };
    }
    if m == "setFileName" && lower_has(seg, &["file"]) {
        return hit(
            "CWE-22",
            PATH,
            "Tainted path assigned to QFile.",
            SinkArgScope::Index(0),
        );
    }
    if m == "open"
        && lower_has(seg, &["stream", "ifs", "ofs", "fs"])
        && !raw_args.first().is_some_and(|r| r.contains("QIODevice"))
    {
        return hit(
            "CWE-22",
            PATH,
            "Tainted path opens a std::fstream.",
            SinkArgScope::Index(0),
        );
    }
    let xerces_toggle = (m == "setLoadExternalDTD" && arg_has(args, raw_args, 0, &["true"]))
        || (m == "setDisableDefaultEntityResolution" && arg_has(args, raw_args, 0, &["false"]))
        || (m == "setFeature"
            && arg_has(
                args,
                raw_args,
                0,
                &["loadexternaldtd", "external-general-entities"],
            )
            && arg_has(args, raw_args, 1, &["true"]));
    if xerces_toggle {
        return hit(
            "CWE-611",
            "otto.verifier.cpp.xxe",
            "Xerces-C parser configured to load external DTDs/entities.",
            SinkArgScope::Unconditional,
        );
    }
    None
}

/// Crow / Drogon / Oat++ / cpp-httplib / Pistache response sinks.
fn match_cpp_web(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const XSS: &str = "otto.verifier.cpp.xss";
    const REDIRECT: &str = "otto.verifier.cpp.open-redirect";
    let html = ["text/html", "ct_text_html", "html)", "application/xhtml"];
    let resp = is_response_ident(last_seg(recv));
    match m {
        "set_redirect" | "redirect" | "redirect_perm" | "moved" | "moved_perm" if resp => hit(
            "CWE-601",
            REDIRECT,
            "Tainted URL reaches an HTTP redirect.",
            SinkArgScope::Index(0),
        ),
        "newRedirectionResponse" if recv.ends_with("HttpResponse") => hit(
            "CWE-601",
            REDIRECT,
            "Tainted URL reaches Drogon HttpResponse::newRedirectionResponse.",
            SinkArgScope::Index(0),
        ),
        "set_header"
        | "add_header"
        | "addHeader"
        | "putHeader"
        | "setHeader"
        | "putHeaderIfNotExists"
            if resp && arg_has(args, raw_args, 0, &["location"]) =>
        {
            hit(
                "CWE-601",
                REDIRECT,
                "Tainted Location header set on an HTTP response.",
                SinkArgScope::Index(1),
            )
        }
        "add" if func_txt.contains("Header::Location") => hit(
            "CWE-601",
            REDIRECT,
            "Tainted Location header added to Pistache response.",
            SinkArgScope::Index(0),
        ),
        "set_content" if resp && any_arg_from_has(args, raw_args, 1, &html) => hit(
            "CWE-79",
            XSS,
            "Tainted body served as text/html (cpp-httplib set_content).",
            SinkArgScope::Index(0),
        ),
        // Drogon responses default to CT_TEXT_HTML.
        "setBody" if resp => hit(
            "CWE-79",
            XSS,
            "Tainted body set on a Drogon HttpResponse (text/html by default).",
            SinkArgScope::Index(0),
        ),
        "send" if resp && any_arg_from_has(args, raw_args, 2, &html) => hit(
            "CWE-79",
            XSS,
            "Tainted body served as text/html (Pistache ResponseWriter::send).",
            SinkArgScope::Index(1),
        ),
        "createResponse"
            if recv.is_empty() || recv == "this" || recv.ends_with("ResponseFactory") =>
        {
            hit(
                "CWE-79",
                XSS,
                "Tainted body returned via Oat++ createResponse.",
                SinkArgScope::Index(1),
            )
        }
        _ => None,
    }
}

/// Qt SQL, libpqxx, Qt network, cpr, httplib::Client, Boost.Asio resolver.
fn match_cpp_db_net(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SQL: &str = "otto.verifier.cpp.sql-injection";
    const SSRF: &str = "otto.verifier.cpp.ssrf";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    let n = arg_count(args, raw_args);
    let sql_query_recv = lower_has(seg, &["query", "qry", "sql"]) || seg == "q";
    let sql_db_recv = lower_has(seg, &["db", "database"])
        && !lower_has(seg, &["redis", "mongo", "rocks", "level", "lmdb"]);
    let txn_recv =
        lower_has(seg, &["txn", "trans", "work"]) || matches!(seg, "tx" | "ntx" | "nontx");
    if f == "QSqlQuery" && n >= 1 {
        return hit(
            "CWE-89",
            SQL,
            "Tainted SQL reaches QSqlQuery.",
            SinkArgScope::Index(0),
        );
    }
    if n >= 1
        && matches!(m, "exec" | "prepare")
        && (sql_query_recv || (m == "exec" && (sql_db_recv || txn_recv)))
    {
        return hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches QSqlQuery/QSqlDatabase/pqxx exec/prepare (bound values safe).",
            SinkArgScope::Index(0),
        );
    }
    if n >= 1
        && txn_recv
        && matches!(
            m,
            "exec0" | "exec1" | "exec_n" | "exec_params" | "query" | "query_value" | "stream"
        )
    {
        return hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches libpqxx.",
            SinkArgScope::Index(0),
        );
    }
    if n >= 2 && m == "prepare" && lower_has(seg, &["conn", "cx"]) {
        return hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches pqxx prepare.",
            SinkArgScope::Index(1),
        );
    }
    if f == "QNetworkRequest" && n >= 1 {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches QNetworkRequest.",
            SinkArgScope::Index(0),
        );
    }
    if m == "setUrl" && (is_request_ident(seg) || lower_has(seg, &["request"])) {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL assigned to a network request.",
            SinkArgScope::Index(0),
        );
    }
    if recv == "cpr"
        && matches!(
            m,
            "Get"
                | "Post"
                | "Put"
                | "Delete"
                | "Head"
                | "Patch"
                | "Options"
                | "GetAsync"
                | "PostAsync"
        )
    {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches cpr HTTP request.",
            SinkArgScope::All,
        );
    }
    if matches!(f, "httplib::Client" | "httplib::SSLClient") {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted host reaches httplib::Client.",
            SinkArgScope::All,
        );
    }
    if matches!(m, "resolve" | "async_resolve") && lower_has(seg, &["resolver"]) {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted host reaches Boost.Asio resolver.",
            SinkArgScope::All,
        );
    }
    None
}

/// Cheap prefilter: false means the source provably contains no modeled C/C++ sink token.
pub(crate) fn might_contain_c_sink(src: &str) -> bool {
    contains_any(src, SINK_TOKENS)
}

#[cfg(test)]
mod tests {
    use super::super::super::eval::{
        CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_LDAPI, CWE_MASK_REDIRECT, CWE_MASK_XXE,
    };
    use super::*;

    fn t(n: usize) -> Vec<AbstractValue> {
        vec![AbstractValue::Tainted; n]
    }

    /// Matches with every argument tainted and the given raw argument texts.
    fn sink(func: &str, raw: &[&str]) -> Option<FrameworkSinkHit> {
        let (_, name) = split_callee(func);
        match_c_sink(func, name, &t(raw.len()), raw)
    }

    fn cwe(h: Option<FrameworkSinkHit>) -> &'static str {
        h.map(|h| h.cwe).unwrap_or("none")
    }

    fn scope(h: Option<FrameworkSinkHit>) -> SinkArgScope {
        h.expect("expected a sink").scope
    }

    // 1. POSIX / glibc / libc
    #[test]
    fn posix_libc() {
        let h = sink("system", &["cmd"]).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-78", CWE_MASK_CMDI, SinkArgScope::Index(0))
        );
        assert_eq!(cwe(sink("std::system", &["cmd"])), "CWE-78");
        assert_eq!(cwe(sink("::popen", &["cmd", "\"r\""])), "CWE-78");
        for f in ["execl", "execlp", "execv", "execvp"] {
            assert_eq!(scope(sink(f, &["p", "a"])), SinkArgScope::All, "{f}");
        }
        assert!(
            sink("obj.system", &["x"]).is_none(),
            "member named system is not libc"
        );
        assert_eq!(scope(sink("gets", &["buf"])), SinkArgScope::Unconditional);
        assert_eq!(cwe(sink("gets", &["buf"])), "CWE-120");
        assert_eq!(
            scope(sink("strcpy", &["dst", "src"])),
            SinkArgScope::Index(1)
        );
        assert_eq!(cwe(sink("strcat", &["dst", "src"])), "CWE-120");
        assert_eq!(
            cwe(sink("sprintf", &["buf", "\"hello %s\"", "name"])),
            "CWE-120"
        );
        assert!(
            sink("sprintf", &["buf", "\"%d items\"", "n"]).is_none(),
            "numeric-only format"
        );
        assert_eq!(cwe(sink("vsprintf", &["buf", "fmt", "ap"])), "CWE-120");
        assert_eq!(cwe(sink("scanf", &["\"%s\"", "buf"])), "CWE-120");
        assert!(
            sink("scanf", &["\"%63s\"", "buf"]).is_none(),
            "width-bounded scanf"
        );
        assert_eq!(cwe(sink("sscanf", &["in", "\"%[^,]\"", "buf"])), "CWE-120");
        for f in ["fopen", "open", "unlink"] {
            assert_eq!(cwe(sink(f, &["path", "mode"])), "CWE-22", "{f}");
        }
        assert_eq!(cwe(sink("remove", &["path"])), "CWE-22");
        assert!(
            sink("std::remove", &["b", "e", "v"]).is_none(),
            "std::remove algorithm"
        );
        assert!(
            sink("file.open", &["QIODevice::ReadOnly"]).is_none(),
            "QFile::open(mode)"
        );
        assert_eq!(scope(sink("rename", &["a", "b"])), SinkArgScope::FirstN(2));
        assert_eq!(cwe(sink("std::ifstream", &["path"])), "CWE-22");
        assert_eq!(cwe(sink("ifs.open", &["path"])), "CWE-22");
        // realpath is a path normalizer (NOT a standalone sanitizer), and basename/filename()
        // return ".." for ".." so they are NOT CWE-22 sanitizers either.
        assert_eq!(c_sanitizer_mask("realpath", "realpath"), None);
        assert!(is_c_path_normalizer("realpath", "realpath"));
        assert_eq!(c_sanitizer_mask("basename", "basename"), None);
        assert_eq!(c_sanitizer_mask("upload.filename", "filename"), None);
        assert_eq!(c_sanitizer_mask("fs_path.filename", "filename"), None);
        // Bare htmlEscape/urlEncode must NEVER count as sanitizers without a known library receiver.
        assert_eq!(c_sanitizer_mask("htmlEscape", "htmlEscape"), None);
        assert_eq!(c_sanitizer_mask("urlEncode", "urlEncode"), None);
        assert_eq!(c_sanitizer_mask("myHelper.htmlEscape", "htmlEscape"), None);
        assert_eq!(
            c_sanitizer_mask("drogon::HttpViewData::htmlTranslate", "htmlTranslate"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(
            c_sanitizer_mask("drogon::utils::urlEncode", "urlEncode"),
            Some(CWE_MASK_XSS | CWE_MASK_CRLF)
        );
        assert_eq!(
            c_sanitizer_mask("atoi", "atoi"),
            Some(CWE_MASK_ALL_INJECTION)
        );
        assert_eq!(
            c_sanitizer_mask("std::stoi", "stoi"),
            Some(CWE_MASK_ALL_INJECTION)
        );
        // boost::lexical_cast is numeric-only (never `<string>` or `<std::string>`).
        assert_eq!(
            c_sanitizer_mask("boost::lexical_cast<int>", "lexical_cast"),
            Some(CWE_MASK_ALL_INJECTION)
        );
        assert_eq!(
            c_sanitizer_mask("boost::lexical_cast<uint64_t>", "lexical_cast"),
            Some(CWE_MASK_ALL_INJECTION)
        );
        assert_eq!(
            c_sanitizer_mask("boost::lexical_cast<string>", "lexical_cast"),
            None
        );
        assert_eq!(
            c_sanitizer_mask("boost::lexical_cast<std::string>", "lexical_cast"),
            None
        );
        let m = c_sanitizer_mask("s.toHtmlEscaped", "toHtmlEscaped").unwrap();
        assert!(AbstractValue::Sanitized(m).is_tainted_for(CWE_MASK_CMDI));
        // Handle-first 2-arg sanitizers expose input index 1
        assert_eq!(
            c_sanitizer_input_index("curl_easy_escape", "curl_easy_escape"),
            1
        );
        assert_eq!(
            c_sanitizer_input_index("PQescapeLiteral", "PQescapeLiteral"),
            1
        );
        assert_eq!(
            c_sanitizer_input_index("xmlEncodeSpecialChars", "xmlEncodeSpecialChars"),
            1
        );
        assert_eq!(
            c_sanitizer_input_index("s.toHtmlEscaped", "toHtmlEscaped"),
            0
        );
    }

    // 2. Boost
    #[test]
    fn boost() {
        assert_eq!(cwe(sink("boost::process::system", &["cmd"])), "CWE-78");
        assert_eq!(cwe(sink("bp::child", &["cmd"])), "CWE-78");
        assert_eq!(cwe(sink("bp::spawn", &["cmd"])), "CWE-78");
        assert!(is_c_source_call("req.target", "target", &[]));
        assert!(is_c_source_call("req.body", "body", &[]));
        assert_eq!(
            c_sanitizer_mask("boost::filesystem::canonical", "canonical"),
            None
        );
        assert!(is_c_path_normalizer(
            "boost::filesystem::canonical",
            "canonical"
        ));
        assert_eq!(cwe(sink("std::filesystem::remove", &["p"])), "CWE-22");
        assert_eq!(cwe(sink("fs::remove_all", &["p"])), "CWE-22");
        assert_eq!(
            cwe(sink("resolver.resolve", &["host", "\"80\""])),
            "CWE-918"
        );
        assert!(sink("vec.resolve", &["x"]).is_none());
    }

    // 3. Qt
    #[test]
    fn qt() {
        let h = sink("query.exec", &["sql"]).unwrap();
        assert_eq!((h.cwe, h.scope), ("CWE-89", SinkArgScope::Index(0)));
        assert!(
            sink("query.exec", &[]).is_none(),
            "prepared exec() takes no SQL"
        );
        assert_eq!(cwe(sink("q.prepare", &["sql"])), "CWE-89");
        assert_eq!(cwe(sink("QSqlQuery", &["sql"])), "CWE-89");
        assert!(sink("dialog.exec", &[]).is_none());
        assert_eq!(cwe(sink("process.start", &["prog", "args"])), "CWE-78");
        assert_eq!(cwe(sink("QProcess::startDetached", &["cmd"])), "CWE-78");
        assert_eq!(cwe(sink("QProcess::execute", &["cmd"])), "CWE-78");
        assert!(sink("timer.start", &["1000"]).is_none());
        assert_eq!(cwe(sink("QFile", &["path"])), "CWE-22");
        assert_eq!(cwe(sink("QFile::remove", &["path"])), "CWE-22");
        assert_eq!(cwe(sink("file.setFileName", &["path"])), "CWE-22");
        assert_eq!(cwe(sink("QNetworkRequest", &["QUrl(u)"])), "CWE-918");
        assert_eq!(sink("QNetworkRequest", &["u"]).unwrap().mask, 0);
        assert_eq!(cwe(sink("request.setUrl", &["u"])), "CWE-918");
        assert_eq!(
            c_sanitizer_mask("s.toHtmlEscaped", "toHtmlEscaped"),
            Some(CWE_MASK_XSS)
        );
        // Qt toPercentEncoding takes an optional `exclude` list at arg 0; never treat as 1-arg sanitizer.
        assert_eq!(
            c_sanitizer_mask("dirty.toPercentEncoding", "toPercentEncoding"),
            None
        );
        assert_eq!(
            c_sanitizer_mask("s.toInt", "toInt"),
            Some(CWE_MASK_ALL_INJECTION)
        );
        assert!(is_c_source_call(
            "request.query().queryItemValue",
            "queryItemValue",
            &[]
        ));
    }

    // 4. Crow / Drogon / Oat++ / cpp-httplib / Pistache / CivetWeb / libmicrohttpd
    #[test]
    fn web_frameworks() {
        assert!(is_c_source_call("req.url_params.get", "get", &[]));
        assert!(is_c_source_call(
            "req.get_param_value",
            "get_param_value",
            &[]
        ));
        assert!(is_c_source_call("req->getParameter", "getParameter", &[]));
        assert!(is_c_source_call(
            "request->getQueryParameter",
            "getQueryParameter",
            &[]
        ));
        assert!(is_c_source_call(
            "request->getPathVariable",
            "getPathVariable",
            &[]
        ));
        assert!(is_c_source_call("request.query().get", "get", &[]));
        assert!(is_c_source_call("request.param", "param", &[]));
        assert!(!is_c_source_call("req.url_params.has", "has", &[]));
        assert!(!is_c_source_call("frequency.get", "get", &[]));
        assert!(!is_c_source_call("cache.getParameter", "getParameter", &[]));
        assert!(is_c_source_call(
            "mg_get_header",
            "mg_get_header",
            &["conn", "\"Host\""]
        ));
        assert!(is_c_source_call(
            "MHD_lookup_connection_value",
            "",
            &["c", "k", "\"q\""]
        ));
        let h = sink("res.set_redirect", &["url"]).unwrap();
        assert_eq!((h.cwe, h.mask), ("CWE-601", CWE_MASK_REDIRECT));
        assert_eq!(cwe(sink("res.redirect", &["url"])), "CWE-601");
        assert_eq!(
            cwe(sink("HttpResponse::newRedirectionResponse", &["url"])),
            "CWE-601"
        );
        assert_eq!(
            cwe(sink(
                "drogon::HttpResponse::newRedirectionResponse",
                &["url"]
            )),
            "CWE-601"
        );
        assert_eq!(
            scope(sink("response->putHeader", &["\"Location\"", "u"])),
            SinkArgScope::Index(1)
        );
        assert!(sink("response->putHeader", &["\"X-Trace\"", "u"]).is_none());
        assert_eq!(
            cwe(sink("res.set_content", &["body", "\"text/html\""])),
            "CWE-79"
        );
        assert!(sink("res.set_content", &["body", "\"application/json\""]).is_none());
        let folded = [
            AbstractValue::Tainted,
            AbstractValue::ConstStr("text/html; charset=utf-8".into()),
        ];
        assert_eq!(
            cwe(match_c_sink("res.set_content", "set_content", &folded, &[])),
            "CWE-79"
        );
        assert_eq!(cwe(sink("resp->setBody", &["body"])), "CWE-79");
        assert_eq!(
            cwe(sink(
                "response.send",
                &["Http::Code::Ok", "body", "MIME(Text, Html)"]
            )),
            "CWE-79"
        );
        assert!(sink(
            "response.send",
            &["Http::Code::Ok", "body", "MIME(Application, Json)"]
        )
        .is_none());
        assert_eq!(
            scope(sink("createResponse", &["Status::CODE_200", "body"])),
            SinkArgScope::Index(1)
        );
        assert_eq!(
            cwe(sink(
                "response.headers().add<Http::Header::Location>",
                &["u"]
            )),
            "CWE-601"
        );
        assert_eq!(
            scope(sink("mg_send_http_redirect", &["conn", "url", "302"])),
            SinkArgScope::Index(1)
        );
        assert_eq!(cwe(sink("mg_printf", &["conn", "\"%s\"", "x"])), "CWE-79");
        assert_eq!(
            scope(sink("MHD_create_response_from_buffer", &["n", "buf", "m"])),
            SinkArgScope::Index(1)
        );
        assert_eq!(
            scope(sink("MHD_add_response_header", &["r", "\"Location\"", "u"])),
            SinkArgScope::Index(2)
        );
        assert!(sink("MHD_add_response_header", &["r", "\"Content-Type\"", "ct"]).is_none());
    }

    // 5. SQLite3 and 6. libpq / MySQL C / ODBC / libpqxx
    #[test]
    fn sql_c_apis() {
        for f in ["sqlite3_exec", "sqlite3_prepare_v2", "sqlite3_prepare"] {
            let h = sink(f, &["db", "sql", "-1", "&st", "0"]).unwrap();
            assert_eq!(
                (h.cwe, h.mask, h.scope),
                ("CWE-89", CWE_MASK_SQLI, SinkArgScope::Index(1)),
                "{f}"
            );
            let args = [
                AbstractValue::Unknown,
                AbstractValue::ConstStr("SELECT * FROM u WHERE id = ?".into()),
                AbstractValue::Tainted,
            ];
            assert!(h
                .relevant_args(None, &args)
                .iter()
                .all(|v| v.is_provably_safe_for(CWE_MASK_SQLI)));
        }
        assert!(sink("sqlite3_bind_text", &["st", "1", "v", "-1", "0"]).is_none());
        assert_eq!(
            scope(sink("PQexec", &["conn", "sql"])),
            SinkArgScope::Index(1)
        );
        assert_eq!(
            scope(sink("PQexecParams", &["conn", "sql", "1", "0", "vals"])),
            SinkArgScope::Index(1)
        );
        assert_eq!(
            scope(sink("PQprepare", &["conn", "\"s\"", "sql", "1", "0"])),
            SinkArgScope::Index(2)
        );
        assert_eq!(cwe(sink("mysql_query", &["conn", "q"])), "CWE-89");
        assert_eq!(
            cwe(sink("mysql_real_query", &["conn", "q", "len"])),
            "CWE-89"
        );
        assert_eq!(
            scope(sink("SQLExecDirect", &["stmt", "sql", "SQL_NTS"])),
            SinkArgScope::Index(1)
        );
        assert_eq!(cwe(sink("txn.exec", &["sql"])), "CWE-89");
        assert_eq!(cwe(sink("txn.exec_params", &["sql", "id"])), "CWE-89");
        assert_eq!(
            scope(sink("conn.prepare", &["\"find\"", "sql"])),
            SinkArgScope::Index(1)
        );
        assert_eq!(
            c_sanitizer_mask("PQescapeLiteral", "PQescapeLiteral"),
            Some(CWE_MASK_SQLI)
        );
        assert_eq!(c_sanitizer_mask("txn.quote", "quote"), Some(CWE_MASK_SQLI));
        assert_eq!(c_sanitizer_mask("tx.quote", "quote"), Some(CWE_MASK_SQLI));
        // pqxx `esc()` does not add SQL quotes; `ctx`/`context` must never match `"tx"`.
        assert_eq!(c_sanitizer_mask("txn.esc", "esc"), None);
        assert_eq!(c_sanitizer_mask("ctx.quote", "quote"), None);
        assert_eq!(c_sanitizer_mask("context.quote", "quote"), None);
    }

    // 7. libcurl / cpr / httplib::Client
    #[test]
    fn http_clients() {
        let h = sink("curl_easy_setopt", &["curl", "CURLOPT_URL", "url"]).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-918", 0, SinkArgScope::Index(2))
        );
        assert!(sink("curl_easy_setopt", &["curl", "CURLOPT_TIMEOUT", "t"]).is_none());
        assert!(sink("curl_easy_setopt", &["curl", "CURLOPT_POSTFIELDS", "body"]).is_none());
        assert_eq!(
            scope(sink("cpr::Get", &["cpr::Header{}", "cpr::Url{u}"])),
            SinkArgScope::All
        );
        assert_eq!(
            scope(sink("httplib::Client", &["host", "port"])),
            SinkArgScope::All
        );
        assert_eq!(
            c_sanitizer_mask("curl_easy_escape", "curl_easy_escape"),
            Some(CWE_MASK_XSS | CWE_MASK_CRLF)
        );
    }

    // 8. libxml2 / Xerces-C
    #[test]
    fn xml() {
        let h = sink(
            "xmlReadMemory",
            &[
                "buf",
                "n",
                "NULL",
                "NULL",
                "XML_PARSE_NOENT | XML_PARSE_DTDLOAD",
            ],
        )
        .unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-611", CWE_MASK_XXE, SinkArgScope::Unconditional)
        );
        assert_eq!(
            cwe(sink("xmlReadFile", &["f", "NULL", "XML_PARSE_NOENT"])),
            "CWE-611"
        );
        assert!(sink(
            "xmlReadMemory",
            &["buf", "n", "NULL", "NULL", "XML_PARSE_NONET"]
        )
        .is_none());
        assert!(sink("xmlReadFile", &["f", "NULL", "0"]).is_none());
        assert_eq!(cwe(sink("xmlSubstituteEntitiesDefault", &["1"])), "CWE-611");
        assert!(sink("xmlSubstituteEntitiesDefault", &["0"]).is_none());
        assert_eq!(
            cwe(sink("parser->setLoadExternalDTD", &["true"])),
            "CWE-611"
        );
        assert!(sink("parser->setLoadExternalDTD", &["false"]).is_none());
        assert_eq!(
            cwe(sink(
                "parser->setDisableDefaultEntityResolution",
                &["false"]
            )),
            "CWE-611"
        );
        assert_eq!(
            cwe(sink("xmlXPathEvalExpression", &["expr", "ctx"])),
            "CWE-643"
        );
        assert_eq!(
            c_sanitizer_mask("xmlEncodeSpecialChars", "xmlEncodeSpecialChars"),
            Some(CWE_MASK_XSS)
        );
    }

    // 9. OpenSSL / BoringSSL / mbedTLS
    #[test]
    fn crypto() {
        for f in [
            "MD5",
            "MD5_Init",
            "SHA1",
            "SHA1_Init",
            "EVP_md5",
            "EVP_sha1",
            "mbedtls_md5_starts",
            "mbedtls_sha1",
        ] {
            let h = sink(f, &[]).unwrap();
            assert_eq!(
                (h.cwe, h.scope),
                ("CWE-328", SinkArgScope::Unconditional),
                "{f}"
            );
        }
        for f in [
            "EVP_des_ecb",
            "EVP_rc4",
            "EVP_aes_128_ecb",
            "DES_ecb_encrypt",
            "mbedtls_des_setkey_enc",
            "mbedtls_arc4_setup",
        ] {
            assert_eq!(cwe(sink(f, &[])), "CWE-327", "{f}");
        }
        assert_eq!(
            cwe(sink("mbedtls_md_info_from_type", &["MBEDTLS_MD_MD5"])),
            "CWE-328"
        );
        assert!(sink("mbedtls_md_info_from_type", &["MBEDTLS_MD_SHA256"]).is_none());
        assert_eq!(cwe(sink("EVP_get_digestbyname", &["\"sha1\""])), "CWE-328");
        assert!(sink("EVP_sha256", &[]).is_none());
        assert!(sink("EVP_aes_256_gcm", &[]).is_none());
    }

    // 10. OpenLDAP
    #[test]
    fn openldap() {
        let h = sink(
            "ldap_search_ext_s",
            &["ld", "base", "LDAP_SCOPE_SUBTREE", "filter"],
        )
        .unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-90", CWE_MASK_LDAPI, SinkArgScope::FirstN(4))
        );
        assert_eq!(cwe(sink("ldap_search_s", &["ld", "b", "s", "f"])), "CWE-90");
    }

    // 11. CGI / FastCGI
    #[test]
    fn cgi_fastcgi() {
        assert!(is_c_source_call("getenv", "getenv", &["\"QUERY_STRING\""]));
        assert!(is_c_source_call(
            "std::getenv",
            "getenv",
            &["\"HTTP_COOKIE\""]
        ));
        assert!(is_c_source_call(
            "FCGX_GetParam",
            "FCGX_GetParam",
            &["\"REQUEST_URI\"", "envp"]
        ));
        assert!(is_c_source_call("FCGI_gets", "FCGI_gets", &["buf"]));
        assert!(
            !is_c_source_call("getenv", "getenv", &["\"HOME\""]),
            "generic env is never a source"
        );
        assert!(!is_c_source_call("getenv", "getenv", &["\"PATH\""]));
        assert!(!is_c_source_call("getenv", "getenv", &["name"]));
    }

    // 12-21. uWebSockets, Poco, libevent, Connector/C++, SOCI, ODB, Mongo, Redis
    #[test]
    fn extended_libraries() {
        assert!(is_c_source_call("req->getQuery", "getQuery", &[]));
        assert!(is_c_source_call("req->getUrl", "getUrl", &[]));
        assert_eq!(cwe(sink("res->end", &["body"])), "CWE-79");
        assert!(sink("res->end", &[]).is_none());
        assert_eq!(
            cwe(sink("res->writeHeader", &["\"Location\"", "u"])),
            "CWE-601"
        );
        assert!(is_c_source_call("form.get", "get", &[]));
        assert!(is_c_source_call("request.getURI", "getURI", &[]));
        assert_eq!(
            cwe(sink("Poco::Process::launch", &["cmd", "args"])),
            "CWE-78"
        );
        assert_eq!(cwe(sink("Poco::File", &["path"])), "CWE-22");
        assert_eq!(
            cwe(sink("Poco::Net::HTTPClientSession", &["host"])),
            "CWE-918"
        );
        assert!(is_c_source_call("evhttp_request_get_uri", "", &["req"]));
        assert_eq!(
            cwe(sink("evhttp_add_header", &["h", "\"Location\"", "u"])),
            "CWE-601"
        );
        assert_eq!(cwe(sink("stmt->executeQuery", &["sql"])), "CWE-89");
        assert_eq!(cwe(sink("con->prepareStatement", &["sql"])), "CWE-89");
        assert_eq!(cwe(sink("session.sql", &["sql"])), "CWE-89");
        assert_eq!(
            cwe(match_c_sink("sql.operator<<", "operator<<", &t(1), &["q"])),
            "CWE-89"
        );
        assert_eq!(cwe(sink("db->query<person>", &["q"])), "CWE-89");
        assert_eq!(cwe(sink("db->execute", &["sql"])), "CWE-89");
        let h = sink("redisCommand", &["c", "fmt", "key"]).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-943", 0, SinkArgScope::Index(1))
        );
        let args = [
            AbstractValue::Unknown,
            AbstractValue::ConstStr("GET %s".into()),
            AbstractValue::Tainted,
        ];
        assert_eq!(
            h.relevant_args(None, &args),
            vec![AbstractValue::ConstStr("GET %s".into())]
        );
        assert_eq!(
            cwe(sink("bson_new_from_json", &["json", "-1", "&err"])),
            "CWE-943"
        );
        assert_eq!(
            cwe(sink("BCON_NEW", &["\"$where\"", "BCON_UTF8(js)"])),
            "CWE-94"
        );
        assert!(sink("BCON_NEW", &["\"name\"", "BCON_UTF8(n)"]).is_none());
        assert_eq!(cwe(sink("bsoncxx::from_json", &["j"])), "CWE-943");
        assert_eq!(cwe(sink("kvp", &["\"$where\"", "js"])), "CWE-94");
        assert!(sink("kvp", &["\"name\"", "n"]).is_none());
        // Non-request & non-SQL FP guards
        assert!(!is_c_source_call("freq.target", "target", &[]));
        assert!(!is_c_source_call("transform.get", "get", &[]));
        assert!(sink("res.write", &["buf", "len"]).is_none());
        assert!(sink("rocksdb->query", &["k"]).is_none());
        let h = sink("redis.eval", &["script", "keys", "args"]).unwrap();
        assert_eq!((h.cwe, h.mask), ("CWE-94", CWE_MASK_CODE));
        assert_eq!(cwe(sink("redis.command", &["cmd"])), "CWE-943");
    }

    #[test]
    fn prefilter() {
        assert!(might_contain_c_sink("int main(){ system(cmd); }"));
        assert!(might_contain_c_sink("sqlite3_exec(db, sql, 0, 0, 0);"));
        assert!(!might_contain_c_sink(
            "int add(int a, int b) { return a + b; }"
        ));
    }
}
