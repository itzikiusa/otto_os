use std::collections::HashSet;

use crate::verifier::eval::{
    AbstractValue, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_CRLF,
    CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XPATHI, CWE_MASK_XSS,
    CWE_MASK_XXE,
};
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::split_callee;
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

// ---------------------------------------------------------------------------------------------
// Catalog integrity
// ---------------------------------------------------------------------------------------------

#[test]
fn catalog_counts_and_uniqueness() {
    assert!(
        CATALOG_C_LIBS.len() >= 106,
        "expected >= 106 C libs, got {}",
        CATALOG_C_LIBS.len()
    );
    assert!(
        CATALOG_CPP_LIBS.len() >= 106,
        "expected >= 106 C++ libs, got {}",
        CATALOG_CPP_LIBS.len()
    );
    assert!(
        CATALOG_FRAMEWORKS.len() >= 212,
        "expected >= 212 combined libs, got {}",
        CATALOG_FRAMEWORKS.len()
    );
    assert_eq!(CATALOG_C_FRAMEWORKS, CATALOG_C_LIBS);
    assert_eq!(CATALOG_CPP_FRAMEWORKS, CATALOG_CPP_LIBS);
    assert_eq!(
        CATALOG_FRAMEWORKS.len(),
        CATALOG_C_LIBS.len() + CATALOG_CPP_LIBS.len()
    );

    let c_set: HashSet<&str> = CATALOG_C_LIBS.iter().copied().collect();
    let cpp_set: HashSet<&str> = CATALOG_CPP_LIBS.iter().copied().collect();
    let all_set: HashSet<&str> = CATALOG_FRAMEWORKS.iter().copied().collect();
    assert_eq!(c_set.len(), CATALOG_C_LIBS.len(), "duplicate C lib entry");
    assert_eq!(
        cpp_set.len(),
        CATALOG_CPP_LIBS.len(),
        "duplicate C++ lib entry"
    );
    assert_eq!(
        all_set.len(),
        CATALOG_FRAMEWORKS.len(),
        "duplicate or overlapping C/C++ entry"
    );
    assert!(c_set.is_disjoint(&cpp_set));
    for lib in CATALOG_C_LIBS.iter().chain(CATALOG_CPP_LIBS.iter()) {
        assert!(all_set.contains(lib), "missing {lib} in CATALOG_FRAMEWORKS");
    }
}

// ---------------------------------------------------------------------------------------------
// Preserved baseline tests (1-21)
// ---------------------------------------------------------------------------------------------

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
    for f in ["fopen", "open", "unlink", "dlopen"] {
        assert_eq!(cwe(sink(f, &["path", "mode"])), "CWE-22", "{f}");
    }
    assert_eq!(
        scope(sink("dlmopen", &["LM_ID_BASE", "path", "RTLD_NOW"])),
        SinkArgScope::Index(1)
    );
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
    let h_bcon = sink("BCON_NEW", &["\"$where\"", "BCON_UTF8(js)"]).unwrap();
    assert_eq!((h_bcon.cwe, h_bcon.mask), ("CWE-943", 0));
    assert_eq!(
        cwe(sink("BCON_NEW", &["\"$function\"", "BCON_UTF8(js)"])),
        "CWE-943"
    );
    assert!(sink("BCON_NEW", &["\"name\"", "BCON_UTF8(n)"]).is_none());
    assert_eq!(cwe(sink("bsoncxx::from_json", &["j"])), "CWE-943");
    let h_kvp = sink("kvp", &["\"$where\"", "js"]).unwrap();
    assert_eq!((h_kvp.cwe, h_kvp.mask), ("CWE-943", 0));
    assert_eq!(cwe(sink("kvp", &["\"$function\"", "js"])), "CWE-943");
    assert!(sink("kvp", &["\"name\"", "n"]).is_none());
    // Fixed-host SSRF exemptions vs host-injectable & C pointer-offset forms
    assert!(sink(
        "curl_easy_setopt",
        &[
            "curl",
            "CURLOPT_URL",
            "\"https://api.example.com/v1/items\""
        ]
    )
    .is_none());
    assert!(sink(
        "curl_easy_setopt",
        &[
            "curl",
            "CURLOPT_URL",
            "(std::string(\"https://api.example.com/v1/\") + id).c_str()"
        ]
    )
    .is_none());
    // In pure C, `"https://..." + offset` is pointer arithmetic, NEVER a safe string concat!
    assert_eq!(
        cwe(sink(
            "curl_easy_setopt",
            &[
                "curl",
                "CURLOPT_URL",
                "\"https://api.example.com/v1/\" + offset"
            ]
        )),
        "CWE-918"
    );
    assert!(sink(
        "cpr::Get",
        &["cpr::Url{\"https://api.example.com/v1/\" + id}"]
    )
    .is_none());
    assert!(sink(
        "QNetworkRequest",
        &["QUrl(\"https://api.example.com/v1/\" + id)"]
    )
    .is_none());
    assert_eq!(
        cwe(sink(
            "cpr::Get",
            &["cpr::Url{\"https://\" + host + \"/v1\"}"]
        )),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink(
            "curl_easy_setopt",
            &[
                "curl",
                "CURLOPT_URL",
                "\"https://api.example.com\" + suffix"
            ]
        )),
        "CWE-918"
    );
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

// ---------------------------------------------------------------------------------------------
// Expanded C catalog tests (TP + FP refutation + prefilter parity)
// ---------------------------------------------------------------------------------------------

#[test]
fn c_runtime_fs_archives_and_scripting() {
    // libuv
    assert_eq!(cwe(sink("uv_spawn", &["loop", "&proc", "&opts"])), "CWE-78");
    assert_eq!(
        scope(sink("uv_fs_open", &["loop", "&req", "path", "0", "0", "0"])),
        SinkArgScope::Index(2)
    );
    assert_eq!(
        cwe(sink("uv_fs_unlink", &["loop", "&req", "path", "0"])),
        "CWE-22"
    );
    assert!(is_c_path_normalizer("uv_fs_realpath", "uv_fs_realpath"));
    assert!(might_contain_c_sink("uv_fs_open(loop, &req, p, 0, 0, 0);"));

    // GLib / GIO
    assert_eq!(
        cwe(sink("g_spawn_command_line_sync", &["cmd", "0", "0", "0"])),
        "CWE-78"
    );
    assert_eq!(
        cwe(sink("g_file_get_contents", &["path", "&out", "0", "0"])),
        "CWE-22"
    );
    assert_eq!(
        c_sanitizer_mask("g_markup_escape_text", "g_markup_escape_text"),
        Some(CWE_MASK_XSS)
    );
    // Wrong-CWE sanitizer trap: g_markup_escape_text does NOT sanitize SQLi or CMDi.
    let xss_m = c_sanitizer_mask("g_markup_escape_text", "g_markup_escape_text").unwrap();
    assert!(AbstractValue::Sanitized(xss_m).is_provably_safe_for(CWE_MASK_XSS));
    assert!(AbstractValue::Sanitized(xss_m).is_tainted_for(CWE_MASK_SQLI));
    assert!(AbstractValue::Sanitized(xss_m).is_tainted_for(CWE_MASK_CMDI));
    assert_eq!(
        cwe(sink(
            "g_compute_checksum_for_string",
            &["G_CHECKSUM_MD5", "s", "-1"]
        )),
        "CWE-328"
    );
    assert!(sink(
        "g_compute_checksum_for_string",
        &["G_CHECKSUM_SHA256", "s", "-1"]
    )
    .is_none());

    // APR
    assert_eq!(
        cwe(sink(
            "apr_proc_create",
            &["&p", "prog", "args", "0", "a", "pool"]
        )),
        "CWE-78"
    );
    assert_eq!(
        scope(sink("apr_file_open", &["&f", "path", "0", "0", "pool"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("apr_md5", &["digest", "in", "n"])), "CWE-328");
    assert!(is_c_path_normalizer(
        "apr_filepath_merge",
        "apr_filepath_merge"
    ));

    // Archives: libarchive, zlib, minizip, libzip, libtar
    assert_eq!(
        scope(sink("archive_read_open_filename", &["a", "path", "10240"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("archive_write_header", &["a", "entry"])), "CWE-22");
    assert_eq!(cwe(sink("gzopen", &["path", "\"rb\""])), "CWE-22");
    assert_eq!(cwe(sink("unzOpen", &["path"])), "CWE-22");
    assert_eq!(cwe(sink("zip_open", &["path", "0", "&err"])), "CWE-22");
    assert_eq!(
        scope(sink("tar_open", &["&t", "path", "0", "0", "0", "0"])),
        SinkArgScope::Index(1)
    );

    // Scripting engines & system C libs
    assert_eq!(
        scope(sink("luaL_dostring", &["L", "code"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("luaL_dofile", &["L", "path"])), "CWE-22");
    assert_eq!(
        cwe(sink("JS_Eval", &["ctx", "code", "len", "\"<in>\"", "0"])),
        "CWE-94"
    );
    assert_eq!(cwe(sink("duk_eval_string", &["ctx", "code"])), "CWE-94");
    assert_eq!(cwe(sink("PyRun_SimpleString", &["code"])), "CWE-94");
    assert_eq!(cwe(sink("mrb_load_string", &["mrb", "code"])), "CWE-94");
    assert_eq!(cwe(sink("scm_c_eval_string", &["code"])), "CWE-94");
    assert_eq!(
        cwe(sink("ffi_call", &["&cif", "fn_ptr", "&rc", "args"])),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink("pam_start", &["svc", "user", "&conv", "&pamh"])),
        "CWE-22"
    );
    assert_eq!(cwe(sink("cap_set_file", &["path", "caps"])), "CWE-22");
    assert_eq!(
        cwe(sink("sd_bus_open_system_remote", &["&bus", "host"])),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink("pcre2_compile", &["pat", "len", "0", "&e", "&o", "0"])),
        "CWE-1333"
    );

    // Safe JSON/YAML parser exemptions (FP refutation)
    assert!(sink("cJSON_Parse", &["input"]).is_none());
    assert!(sink("json_loads", &["input", "0", "&err"]).is_none());
    assert_eq!(
        cwe(sink("json_load_file", &["path", "0", "&err"])),
        "CWE-22"
    );
    assert!(sink("yaml_parser_parse", &["&parser", "&event"]).is_none());
}

#[test]
fn c_db_net_ssh_and_kv_libraries() {
    // DuckDB, libdbi, libzdb, Oracle OCI, FreeTDS, Cassandra, ClickHouse, MariaDB
    assert_eq!(
        scope(sink("duckdb_query", &["con", "sql", "&res"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("duckdb_bind_varchar", &["stmt", "1", "val"]).is_none());
    assert_eq!(cwe(sink("dbi_conn_query", &["conn", "sql"])), "CWE-89");
    assert_eq!(
        cwe(sink("Connection_executeQuery", &["con", "sql"])),
        "CWE-89"
    );
    assert_eq!(
        scope(sink(
            "OCIStmtPrepare",
            &["stmt", "err", "sql", "len", "0", "0"]
        )),
        SinkArgScope::Index(2)
    );
    assert_eq!(
        scope(sink(
            "OCIStmtPrepare2",
            &["svc", "&stmt", "err", "sql", "len", "0", "0", "0", "0"]
        )),
        SinkArgScope::Index(3)
    );
    assert_eq!(cwe(sink("dbcmd", &["dbproc", "sql"])), "CWE-89");
    assert_eq!(
        cwe(sink(
            "ct_command",
            &["cmd", "CS_LANG_CMD", "sql", "CS_NULLTERM", "0"]
        )),
        "CWE-89"
    );
    assert!(sink(
        "ct_command",
        &["cmd", "CS_RPC_CMD", "proc", "CS_NULLTERM", "0"]
    )
    .is_none());
    assert_eq!(
        scope(sink("cass_statement_new", &["cql", "0"])),
        SinkArgScope::Index(0)
    );
    assert_eq!(cwe(sink("clickhouse_query", &["ch", "sql"])), "CWE-89");
    assert_eq!(
        cwe(sink("mariadb_stmt_execute_direct", &["stmt", "sql", "-1"])),
        "CWE-89"
    );

    // Safe KV ops vs path-taking open()
    assert_eq!(
        scope(sink("rocksdb_open", &["opts", "path", "&err"])),
        SinkArgScope::Index(1)
    );
    assert!(sink(
        "rocksdb_get",
        &["db", "ropts", "key", "klen", "&vlen", "&err"]
    )
    .is_none());
    assert_eq!(
        scope(sink("leveldb_open", &["opts", "path", "&err"])),
        SinkArgScope::Index(1)
    );
    assert!(sink(
        "leveldb_put",
        &["db", "wopts", "k", "kl", "v", "vl", "&err"]
    )
    .is_none());
    assert_eq!(
        scope(sink("mdb_env_open", &["env", "path", "0", "0664"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("mdb_get", &["txn", "dbi", "&k", "&v"]).is_none());
    assert_eq!(
        cwe(sink("memcached_server_add", &["memc", "host", "11211"])),
        "CWE-918"
    );
    assert!(sink("memcached_get", &["memc", "k", "kl", "&vl", "&f", "&e"]).is_none());

    // HTTP / SSH / RPC / network C libs
    assert_eq!(
        scope(sink("soup_message_new", &["\"GET\"", "url"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("fetchGetURL", &["url", "\"\""])), "CWE-918");
    assert_eq!(
        cwe(sink("ne_request_create", &["sess", "\"GET\"", "uri"])),
        "CWE-918"
    );
    assert_eq!(
        scope(sink("ssh_channel_request_exec", &["ch", "cmd"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("libssh2_channel_exec", &["ch", "cmd"])), "CWE-78");
    assert_eq!(
        cwe(sink(
            "xmlrpc_client_call",
            &["&env", "url", "\"m\"", "\"\""]
        )),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink("libnet_name2addr4", &["l", "host", "0"])),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink("pcap_open_offline", &["path", "errbuf"])),
        "CWE-22"
    );
    assert!(might_contain_c_sink("libssh2_channel_exec(ch, cmd);"));
    assert!(might_contain_c_sink("duckdb_query(con, sql, &res);"));
}

#[test]
fn c_web_servers_xml_and_crypto_libraries() {
    // Mongoose, Kore, Ulfius, H2O, facil.io, libonion, libwebsockets, nghttp2
    assert!(is_c_source_call(
        "mg_http_get_var",
        "",
        &["&hm->query", "\"q\"", "b", "n"]
    ));
    assert_eq!(
        cwe(sink("mg_http_reply", &["c", "200", "\"\"", "\"%s\"", "x"])),
        "CWE-79"
    );
    assert_eq!(
        scope(sink("mg_http_serve_file", &["c", "hm", "path", "&opts"])),
        SinkArgScope::Index(2)
    );
    assert!(is_c_source_call(
        "http_argument_get_string",
        "",
        &["req", "\"id\"", "&v"]
    ));
    assert_eq!(
        cwe(sink("http_response", &["req", "200", "body", "len"])),
        "CWE-79"
    );
    assert_eq!(cwe(sink("kore_pgsql_query", &["&sql", "query"])), "CWE-89");
    assert!(is_c_source_call(
        "u_map_get",
        "",
        &["request->map_url", "\"q\""]
    ));
    assert!(!is_c_source_call(
        "u_map_get",
        "",
        &["config_map", "\"mode\""]
    ));
    assert_eq!(
        cwe(sink(
            "ulfius_set_string_body_response",
            &["resp", "200", "body"]
        )),
        "CWE-79"
    );
    assert_eq!(
        cwe(sink(
            "ulfius_add_header_to_response",
            &["resp", "\"Location\"", "url"]
        )),
        "CWE-601"
    );
    assert!(sink("ulfius_add_header_to_response", &["resp", "\"X-Id\"", "v"]).is_none());
    assert_eq!(
        cwe(sink("h2o_send_inline", &["req", "body", "len"])),
        "CWE-79"
    );
    assert_eq!(
        cwe(sink(
            "h2o_send_redirect",
            &["req", "302", "\"Found\"", "url", "len"]
        )),
        "CWE-601"
    );
    assert_eq!(
        cwe(sink("fio_http_send_body", &["h", "body", "len"])),
        "CWE-79"
    );
    assert_eq!(
        cwe(sink("http_sendfile", &["h", "path", "len", "0"])),
        "CWE-22"
    );
    assert!(is_c_source_call(
        "onion_request_get_query",
        "",
        &["req", "\"q\""]
    ));
    assert_eq!(
        cwe(sink("onion_response_write0", &["res", "body"])),
        "CWE-79"
    );
    assert_eq!(
        cwe(sink(
            "lws_serve_http_file",
            &["wsi", "path", "\"text/html\"", "0", "0"]
        )),
        "CWE-22"
    );
    assert_eq!(
        cwe(sink(
            "nghttp2_submit_request",
            &["s", "0", "nva", "n", "0", "0"]
        )),
        "CWE-918"
    );

    // libexpat, Mini-XML, libxslt
    assert_eq!(
        cwe(sink("XML_SetExternalEntityRefHandler", &["p", "cb"])),
        "CWE-611"
    );
    assert!(sink("XML_Parse", &["p", "buf", "len", "1"]).is_none());
    assert!(sink("mxmlLoadString", &["NULL", "xml", "MXML_OPAQUE_CALLBACK"]).is_none());
    assert_eq!(
        cwe(sink("mxmlLoadFilename", &["NULL", "opts", "path"])),
        "CWE-22"
    );
    assert_eq!(
        cwe(sink("xsltApplyStylesheet", &["cur", "doc", "params"])),
        "CWE-94"
    );

    // Crypto: libgcrypt, Nettle, wolfSSL, GnuTLS, NSS, LibTomCrypt, LibreSSL, BoringSSL, libsodium
    assert_eq!(
        cwe(sink("gcry_md_open", &["&hd", "GCRY_MD_MD5", "0"])),
        "CWE-328"
    );
    assert!(sink("gcry_md_open", &["&hd", "GCRY_MD_SHA256", "0"]).is_none());
    assert_eq!(
        cwe(sink(
            "gcry_cipher_open",
            &["&hd", "GCRY_CIPHER_ARCFOUR", "0", "0"]
        )),
        "CWE-327"
    );
    // Variable named `&desc` must NOT trigger DES false positive when AES256/GCM is chosen.
    assert!(sink(
        "gcry_cipher_open",
        &["&desc", "GCRY_CIPHER_AES256", "GCRY_CIPHER_MODE_GCM", "0"]
    )
    .is_none());
    assert_eq!(cwe(sink("md5_init", &["&ctx"])), "CWE-328");
    assert_eq!(cwe(sink("des_set_key", &["&ctx", "key"])), "CWE-327");
    assert_eq!(cwe(sink("wc_InitMd5", &["&md5"])), "CWE-328");
    assert_eq!(
        cwe(sink("wc_Arc4SetKey", &["&arc4", "k", "len"])),
        "CWE-327"
    );
    assert_eq!(
        cwe(sink(
            "gnutls_hash_fast",
            &["GNUTLS_DIG_SHA1", "d", "n", "out"]
        )),
        "CWE-328"
    );
    assert!(sink("gnutls_hash_fast", &["GNUTLS_DIG_SHA256", "d", "n", "out"]).is_none());
    assert_eq!(
        cwe(sink("PK11_HashBuf", &["SEC_OID_MD5", "out", "in", "n"])),
        "CWE-328"
    );
    assert_eq!(cwe(sink("des_setup", &["k", "8", "0", "&skey"])), "CWE-327");
    assert_eq!(
        cwe(sink("tls_config_insecure_noverifycert", &["cfg"])),
        "CWE-295"
    );
    assert_eq!(
        cwe(sink("SSL_CTX_set_verify", &["ctx", "SSL_VERIFY_NONE", "0"])),
        "CWE-295"
    );
    assert!(sink("SSL_CTX_set_verify", &["ctx", "SSL_VERIFY_PEER", "0"]).is_none());
    // BoringSSL custom verify callback returning ssl_verify_ok
    assert_eq!(
        cwe(sink(
            "SSL_CTX_set_custom_verify",
            &["ctx", "SSL_VERIFY_PEER", "ssl_verify_ok"]
        )),
        "CWE-295"
    );
    assert!(sink(
        "SSL_CTX_set_custom_verify",
        &["ctx", "SSL_VERIFY_PEER", "verify_cert_chain"]
    )
    .is_none());
    // libsodium safe crypto exemption
    assert!(sink("crypto_generichash", &["out", "32", "in", "n", "0", "0"]).is_none());
    assert!(sink(
        "crypto_aead_xchacha20poly1305_ietf_encrypt",
        &["c", "&cl", "m", "ml"]
    )
    .is_none());
}

// ---------------------------------------------------------------------------------------------
// Expanded C++ catalog tests (TP + FP refutation + prefilter parity)
// ---------------------------------------------------------------------------------------------

#[test]
fn cpp_web_rpc_and_templates() {
    // Wt
    assert_eq!(
        cwe(sink("Wt::WText", &["user", "Wt::TextFormat::UnsafeXHTML"])),
        "CWE-79"
    );
    assert!(sink("Wt::WText", &["user", "Wt::TextFormat::Plain"]).is_none());
    assert!(sink("Wt::WText", &["user"]).is_none());
    assert_eq!(cwe(sink("app->redirect", &["url"])), "CWE-601");
    assert_eq!(
        c_sanitizer_mask("Wt::Utils::htmlEncode", "htmlEncode"),
        Some(CWE_MASK_XSS)
    );

    // Seastar, Proxygen, gRPC, Thrift, Cap'n Proto
    assert!(is_c_source_call(
        "req->get_query_param",
        "get_query_param",
        &[]
    ));
    assert_eq!(
        cwe(sink("rep->write_body", &["\"html\"", "body"])),
        "CWE-79"
    );
    assert!(sink("rep->write_body", &["\"json\"", "body"]).is_none());
    assert!(is_c_source_call(
        "headers->getQueryParam",
        "getQueryParam",
        &[]
    ));
    assert_eq!(
        cwe(sink("headers->set", &["HTTP_HEADER_LOCATION", "url"])),
        "CWE-601"
    );
    assert!(is_c_source_call(
        "context->client_metadata",
        "client_metadata",
        &[]
    ));
    assert_eq!(
        cwe(sink("grpc::CreateChannel", &["addr", "creds"])),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink(
            "apache::thrift::transport::TSocket",
            &["host", "9090"]
        )),
        "CWE-918"
    );
    assert_eq!(cwe(sink("capnp::EzRpcClient", &["addr"])), "CWE-918");
    assert!(sink("capnp::FlatArrayMessageReader", &["words"]).is_none());

    // CppCMS, Cutelyst, RESTinio, Userver, cinatra, wfrest, ngrest, served, restbed, cpprestsdk
    assert!(is_c_source_call("request().get", "get", &[]));
    assert_eq!(
        cwe(sink("response().set_redirect_header", &["url"])),
        "CWE-601"
    );
    assert_eq!(
        c_sanitizer_mask("cppcms::util::escape", "escape"),
        Some(CWE_MASK_XSS)
    );
    assert!(is_c_source_call(
        "c->request()->queryParam",
        "queryParam",
        &[]
    ));
    assert_eq!(cwe(sink("c->response()->redirect", &["url"])), "CWE-601");
    assert!(is_c_source_call(
        "restinio::parse_query",
        "parse_query",
        &[]
    ));
    assert_eq!(
        cwe(sink("resp.append_header", &["\"Location\"", "url"])),
        "CWE-601"
    );
    assert!(is_c_source_call("request.GetArg", "GetArg", &[]));
    assert_eq!(
        cwe(sink("http_client.CreateRequest().url", &["target"])),
        "CWE-918"
    );
    assert!(is_c_source_call(
        "req.get_query_value",
        "get_query_value",
        &[]
    ));
    assert_eq!(
        cwe(sink(
            "res.set_status_and_content",
            &["status_type::ok", "body", "req_content_type::html"]
        )),
        "CWE-79"
    );
    assert!(sink(
        "res.set_status_and_content",
        &["status_type::ok", "body", "req_content_type::json"]
    )
    .is_none());
    assert_eq!(
        cwe(sink(
            "WFTaskFactory::create_http_task",
            &["url", "0", "0", "cb"]
        )),
        "CWE-918"
    );
    assert_eq!(cwe(sink("resp->Html", &["body"])), "CWE-79");
    assert_eq!(cwe(sink("resp->File", &["path"])), "CWE-22");
    assert_eq!(cwe(sink("ngrest::HttpClient::send", &["url"])), "CWE-918");
    assert_eq!(cwe(sink("restbed::Http::sync", &["req"])), "CWE-918");
    assert!(is_c_source_call("request.request_uri", "request_uri", &[]));
    assert_eq!(
        cwe(sink("web::http::client::http_client", &["uri"])),
        "CWE-918"
    );

    // Templates: inja, mstch, Kainjow/Mustache, Jinja2Cpp, ctemplate
    assert_eq!(
        scope(sink("env.render", &["tpl", "data"])),
        SinkArgScope::Index(0)
    );
    assert_eq!(
        scope(sink("mstch::render", &["tpl", "ctx"])),
        SinkArgScope::Index(0)
    );
    assert_eq!(cwe(sink("kainjow::mustache::mustache", &["tpl"])), "CWE-94");
    assert_eq!(
        c_sanitizer_mask("kainjow::mustache::html_escape", "html_escape"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(cwe(sink("tpl.Load", &["src"])), "CWE-94");
    assert_eq!(cwe(sink("tpl.LoadFromFile", &["path"])), "CWE-22");
    assert_eq!(
        cwe(sink(
            "ctemplate::ExpandTemplate",
            &["path", "ctemplate::DO_NOT_STRIP", "&d", "&o"]
        )),
        "CWE-22"
    );
    assert_eq!(
        cwe(sink(
            "ctemplate::StringToTemplateCache",
            &["\"k\"", "tpl", "0"]
        )),
        "CWE-94"
    );
}

#[test]
fn cpp_db_orm_nosql_and_cloud() {
    // SQLiteCpp, sqlite_orm, sqlpp11, nanodbc, OTL, ClickHouse-cpp, DuckDB C++, Userver, Drogon
    assert_eq!(cwe(sink("db.execAndGet", &["sql"])), "CWE-89");
    assert_eq!(
        scope(sink("SQLite::Statement", &["db", "sql"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("SQLite::Database", &["path"])), "CWE-22");
    // sqlite_orm safe typed ORM vs make_storage path
    assert!(sink("storage.select", &["columns(&User::id)"]).is_none());
    assert_eq!(cwe(sink("sqlite_orm::make_storage", &["path"])), "CWE-22");
    // sqlpp11 safe typed DSL vs verbatim escape hatch
    assert_eq!(cwe(sink("sqlpp::verbatim", &["raw_sql"])), "CWE-89");
    assert_eq!(
        scope(sink("nanodbc::execute", &["conn", "sql"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        scope(sink("nanodbc::just_execute", &["conn", "sql"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        scope(sink("otl_s.open", &["50", "sql", "db"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("ch_client.Execute", &["sql"])), "CWE-89");
    assert_eq!(cwe(sink("ch_client.Select", &["sql", "cb"])), "CWE-89");
    assert_eq!(
        scope(sink(
            "pg_cluster->Execute",
            &["ClusterHostType::kMaster", "sql", "id"]
        )),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("con.Query", &["sql"])), "CWE-89");
    assert_eq!(
        cwe(sink("dbClient->execSqlSync", &["sql", "param"])),
        "CWE-89"
    );

    // Cassandra/Scylla, Elasticsearch-cpp, aws-sdk-cpp
    assert_eq!(cwe(sink("scylla_session.execute", &["cql"])), "CWE-89");
    assert_eq!(
        scope(sink("es_client.search", &["\"idx\"", "dsl"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        cwe(sink(
            "Aws::Http::CreateHttpRequest",
            &["uri", "HttpMethod::HTTP_GET"]
        )),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink("dynamodb_req.SetStatement", &["partiql"])),
        "CWE-943"
    );
    assert_eq!(
        cwe(sink("aws_cfg.SetEndpointOverride", &["endpoint"])),
        "CWE-918"
    );
}

#[test]
fn cpp_sys_net_xml_crypto_scripting_and_utils() {
    // Folly, reproc++, tiny-process-library, subprocess.h, LLVM, OpenCV, spdlog
    assert_eq!(cwe(sink("folly::Subprocess", &["argv"])), "CWE-78");
    assert_eq!(cwe(sink("folly::readFile", &["path", "out"])), "CWE-22");
    assert_eq!(
        scope(sink("folly::writeFile", &["data", "path"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("reproc::run", &["args"])), "CWE-78");
    assert_eq!(cwe(sink("TinyProcessLib::Process", &["cmd"])), "CWE-78");
    assert_eq!(cwe(sink("subprocess::Popen", &["cmd"])), "CWE-78");
    assert_eq!(
        cwe(sink("llvm::sys::ExecuteAndWait", &["prog", "args"])),
        "CWE-78"
    );
    assert_eq!(
        cwe(sink("llvm::MemoryBuffer::getFile", &["path"])),
        "CWE-22"
    );
    assert_eq!(cwe(sink("cv::imread", &["path"])), "CWE-22");
    assert_eq!(
        scope(sink("spdlog::basic_logger_mt", &["\"app\"", "path"])),
        SinkArgScope::Index(1)
    );

    // CurlPP, IXWebSocket, Boost.URL, QtNetwork TLS
    assert_eq!(cwe(sink("curlpp::options::Url", &["url"])), "CWE-918");
    assert_eq!(
        cwe(sink("curlpp::options::SslVerifyPeer", &["false"])),
        "CWE-295"
    );
    assert!(sink("curlpp::options::SslVerifyPeer", &["true"]).is_none());
    assert_eq!(cwe(sink("ws.setUrl", &["url"])), "CWE-918");
    assert_eq!(
        c_sanitizer_mask("boost::urls::encode", "encode"),
        Some(CWE_MASK_XSS | CWE_MASK_CRLF)
    );
    assert_eq!(
        cwe(sink(
            "ssl_cfg.setPeerVerifyMode",
            &["QSslSocket::VerifyNone"]
        )),
        "CWE-295"
    );
    assert!(sink("ssl_cfg.setPeerVerifyMode", &["QSslSocket::VerifyPeer"]).is_none());

    // pugixml, TinyXML2, RapidXML, RapidJSON, nlohmann/json, yaml-cpp
    let xp = sink("doc.select_nodes", &["xpath"]).unwrap();
    assert_eq!((xp.cwe, xp.mask), ("CWE-643", CWE_MASK_XPATHI));
    assert_eq!(cwe(sink("xml_doc.LoadFile", &["path"])), "CWE-22");
    assert_eq!(cwe(sink("rapidxml::file", &["path"])), "CWE-22");
    assert!(sink("rapidjson::Document::Parse", &["json"]).is_none());
    assert!(sink("nlohmann::json::parse", &["json"]).is_none());
    assert_eq!(cwe(sink("YAML::LoadFile", &["path"])), "CWE-22");
    assert!(sink("YAML::Load", &["yaml_str"]).is_none());

    // Crypto++ & Botan
    assert_eq!(cwe(sink("CryptoPP::Weak::MD5", &[])), "CWE-328");
    assert_eq!(cwe(sink("CryptoPP::ECB_Mode<AES>", &[])), "CWE-327");
    assert!(sink("CryptoPP::SHA256", &[]).is_none());
    assert_eq!(
        cwe(sink("Botan::HashFunction::create", &["\"MD5\""])),
        "CWE-328"
    );
    assert!(sink("Botan::HashFunction::create", &["\"SHA-256\""]).is_none());
    assert_eq!(
        cwe(sink("Botan::BlockCipher::create", &["\"DES\""])),
        "CWE-327"
    );
    assert!(sink("Botan::BlockCipher::create", &["\"AES-256\""]).is_none());

    // sol2, pybind11, ChaiScript, V8 C++, AngelScript
    assert_eq!(cwe(sink("lua.script", &["code"])), "CWE-94");
    assert_eq!(cwe(sink("lua.script_file", &["path"])), "CWE-22");
    assert_eq!(cwe(sink("py::exec", &["code"])), "CWE-94");
    assert_eq!(cwe(sink("chai.eval", &["code"])), "CWE-94");
    assert_eq!(
        scope(sink("v8::Script::Compile", &["ctx", "src"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        scope(sink("builder.AddSectionFromMemory", &["\"m\"", "code"])),
        SinkArgScope::Index(1)
    );

    // absl sanitizer, fmt::runtime vs fmt::format, oneTBB safe exemption
    assert_eq!(
        c_sanitizer_mask("absl::SimpleAtoi", "SimpleAtoi"),
        Some(CWE_MASK_ALL_INJECTION)
    );
    let num_m = c_sanitizer_mask("absl::SimpleAtoi", "SimpleAtoi").unwrap();
    assert!(AbstractValue::Sanitized(num_m).is_provably_safe_for(CWE_MASK_PATH));
    assert_eq!(cwe(sink("fmt::runtime", &["user_fmt"])), "CWE-134");
    assert!(sink("fmt::format", &["\"hello {}\"", "user"]).is_none());
    assert!(sink("tbb::parallel_for", &["range", "body"]).is_none());
    assert!(might_contain_c_sink("fmt::runtime(user_fmt)"));
    assert!(might_contain_c_sink("Botan::HashFunction::create(\"MD5\")"));
}

#[test]
fn round4_cpr_soci_wrong_cwe_sanitizers_and_collisions() {
    use crate::verifier::eval::{CWE_MASK_CMDI, CWE_MASK_REDIRECT};

    // cpr::Get with nested wrappers / reordered args / cpr::Proxies check.
    assert!(sink(
        "cpr::Get",
        &["cpr::Url{std::string(\"https://api.example.com/v1/\") + id}"]
    )
    .is_none());
    assert!(sink(
        "cpr::Get",
        &[
            "cpr::Header{{\"Accept\", \"application/json\"}}",
            "cpr::Url{\"https://api.example.com/v1/\" + id}"
        ]
    )
    .is_none());
    assert_eq!(cwe(sink("cpr::Get", &["cpr::Url{target}"])), "CWE-918");
    assert_eq!(
        cwe(sink(
            "cpr::Get",
            &[
                "cpr::Url{\"https://api.example.com/v1/items\"}",
                "cpr::Proxies{{\"http\", proxy}}"
            ]
        )),
        "CWE-918"
    );
    assert!(sink(
        "QNetworkRequest",
        &["QUrl(QStringLiteral(\"https://api.example.com/v1/\") + id)"]
    )
    .is_none());
    // SOCI operator<< TP vs bound soci::use(...) exemption.
    assert_eq!(cwe(sink("sql.once.operator<<", &["query"])), "CWE-89");
    assert_eq!(cwe(sink("sql.prepare.operator<<", &["query"])), "CWE-89");
    assert!(sink("sql.once.operator<<", &["soci::use(id)"]).is_none());
    assert!(sink("sql.once.operator<<", &["soci::into(row)"]).is_none());
    assert!(sink("session.operator<<", &["Poco::Data::Keywords::use(id)"]).is_none());
    // Elasticsearch-cpp `"es"` substring collision fix: messages/files/res must NOT fire!
    for benign in [
        "messages.search",
        "files.search",
        "users.search",
        "res.search",
    ] {
        assert!(
            sink(benign, &["\"idx\"", "q"]).is_none(),
            "false positive on {benign}"
        );
    }
    assert!(sink("res.perform_request", &["\"GET\"", "\"/\"", "body"]).is_none());
    assert_eq!(cwe(sink("es.search", &["\"idx\"", "dsl"])), "CWE-943");
    assert_eq!(
        cwe(sink(
            "elastic.perform_request",
            &["\"POST\"", "\"/_search\"", "dsl"]
        )),
        "CWE-943"
    );
    // Wrong-CWE sanitizer cross-matrix + non-sanitizers.
    let xss_m = c_sanitizer_mask("g_markup_escape_text", "g_markup_escape_text").unwrap();
    let sqli_m = c_sanitizer_mask("PQescapeLiteral", "PQescapeLiteral").unwrap();
    let crlf_xss_m = c_sanitizer_mask("curl_easy_escape", "curl_easy_escape").unwrap();
    for other in [
        CWE_MASK_SQLI,
        CWE_MASK_CMDI,
        CWE_MASK_PATH,
        CWE_MASK_REDIRECT,
    ] {
        assert!(AbstractValue::Sanitized(xss_m).is_tainted_for(other));
    }
    for other in [
        CWE_MASK_XSS,
        CWE_MASK_CMDI,
        CWE_MASK_PATH,
        CWE_MASK_REDIRECT,
    ] {
        assert!(AbstractValue::Sanitized(sqli_m).is_tainted_for(other));
    }
    for other in [
        CWE_MASK_SQLI,
        CWE_MASK_CMDI,
        CWE_MASK_PATH,
        CWE_MASK_REDIRECT,
    ] {
        assert!(AbstractValue::Sanitized(crlf_xss_m).is_tainted_for(other));
    }
    for non_san in [
        "basename",
        "realpath",
        "std::filesystem::canonical",
        "boost::lexical_cast<std::string>",
        "htmlEscape",
    ] {
        assert_eq!(c_sanitizer_mask(non_san, ""), None, "{non_san}");
    }
    // Mask-0 sinks remain tainted even under CWE_MASK_ALL_INJECTION.
    for (call, args) in [
        ("cpr::Get", &["cpr::Url{target}"][..]),
        ("BCON_NEW", &["\"$where\"", "js"][..]),
        ("bsoncxx::builder::basic::kvp", &["\"$where\"", "js"][..]),
        ("MD5", &["buf", "len", "out"][..]),
    ] {
        let h = sink(call, args).unwrap();
        assert_eq!(h.mask, 0, "{call}");
        assert!(AbstractValue::Sanitized(CWE_MASK_ALL_INJECTION).is_tainted_for(h.mask));
    }
}

#[test]
fn round5_programmatic_catalog_integrity_and_prefilter_completeness() {
    use std::collections::HashSet;

    assert!(CATALOG_C_FRAMEWORKS.len() >= 116);
    assert!(CATALOG_CPP_FRAMEWORKS.len() >= 116);
    assert_eq!(CATALOG_C_FRAMEWORKS.len(), 122);
    assert_eq!(CATALOG_CPP_FRAMEWORKS.len(), 118);
    assert_eq!(
        CATALOG_FRAMEWORKS.len(),
        CATALOG_C_FRAMEWORKS.len() + CATALOG_CPP_FRAMEWORKS.len()
    );
    let mut c_set = HashSet::new();
    for &fw in CATALOG_C_FRAMEWORKS {
        assert!(!fw.trim().is_empty(), "empty C catalog entry");
        assert!(c_set.insert(fw), "duplicate C catalog entry: {fw}");
    }
    let mut cpp_set = HashSet::new();
    for &fw in CATALOG_CPP_FRAMEWORKS {
        assert!(!fw.trim().is_empty(), "empty C++ catalog entry");
        assert!(cpp_set.insert(fw), "duplicate C++ catalog entry: {fw}");
    }
    assert!(
        c_set.is_disjoint(&cpp_set),
        "C and C++ catalog lists must be strictly disjoint"
    );
    let mut union_set = HashSet::new();
    for &fw in CATALOG_FRAMEWORKS {
        assert!(union_set.insert(fw), "duplicate combined entry: {fw}");
    }
    assert_eq!(union_set.len(), c_set.len() + cpp_set.len());

    // Programmatic prefilter-completeness: every representative C & C++ sink call MUST both
    // match `match_c_sink` AND pass `might_contain_c_sink`.
    let cases: &[(&str, &[&str], &str)] = &[
        ("system", &["cmd"], "system(cmd);"),
        ("fopen", &["path", "\"r\""], "fopen(path, \"r\");"),
        ("strcpy", &["dst", "src"], "strcpy(dst, src);"),
        (
            "sqlite3_exec",
            &["db", "sql", "0", "0", "0"],
            "sqlite3_exec(db, sql, 0, 0, 0);",
        ),
        ("PQexec", &["conn", "sql"], "PQexec(conn, sql);"),
        (
            "curl_easy_setopt",
            &["curl", "CURLOPT_URL", "url"],
            "curl_easy_setopt(curl, CURLOPT_URL, url);",
        ),
        (
            "BCON_NEW",
            &["\"$where\"", "js"],
            "BCON_NEW(\"$where\", js);",
        ),
        (
            "ldap_search_s",
            &["ld", "base", "0", "f", "0", "0", "&r"],
            "ldap_search_s(ld, base, 0, f, 0, 0, &r);",
        ),
        ("MD5", &["buf", "len", "out"], "MD5(buf, len, out);"),
        (
            "SSL_CTX_set_verify",
            &["ctx", "SSL_VERIFY_NONE", "0"],
            "SSL_CTX_set_verify(ctx, SSL_VERIFY_NONE, 0);",
        ),
        (
            "SSL_CTX_set_custom_verify",
            &["ctx", "SSL_VERIFY_PEER", "ssl_verify_ok"],
            "SSL_CTX_set_custom_verify(ctx, SSL_VERIFY_PEER, ssl_verify_ok);",
        ),
        (
            "cpr::Get",
            &["cpr::Url{target}"],
            "cpr::Get(cpr::Url{target});",
        ),
        ("sql.once.operator<<", &["query"], "sql.once << query;"),
        ("QSqlQuery", &["sql"], "QSqlQuery(sql);"),
        (
            "bsoncxx::builder::basic::kvp",
            &["\"$where\"", "js"],
            "bsoncxx::builder::basic::kvp(\"$where\", js);",
        ),
        ("es.search", &["\"idx\"", "dsl"], "es.search(\"idx\", dsl);"),
        (
            "QProcess::startDetached",
            &["prog", "args"],
            "QProcess::startDetached(prog, args);",
        ),
        (
            "boost::process::system",
            &["cmd"],
            "boost::process::system(cmd);",
        ),
        (
            "std::filesystem::remove_all",
            &["p"],
            "std::filesystem::remove_all(p);",
        ),
        ("YAML::LoadFile", &["p"], "YAML::LoadFile(p);"),
        ("fmt::runtime", &["s"], "fmt::runtime(s);"),
        ("CryptoPP::Weak::MD5", &[], "CryptoPP::Weak::MD5 h;"),
        (
            "Botan::HashFunction::create",
            &["\"MD5\""],
            "Botan::HashFunction::create(\"MD5\");",
        ),
        ("lua.script", &["code"], "lua.script(code);"),
        ("py::exec", &["code"], "py::exec(code);"),
    ];
    for &(call, args, snippet) in cases {
        assert!(
            sink(call, args).is_some(),
            "expected C/C++ sink match for {call}"
        );
        assert!(
            might_contain_c_sink(snippet),
            "might_contain_c_sink missed active sink snippet: {snippet}"
        );
    }
}
