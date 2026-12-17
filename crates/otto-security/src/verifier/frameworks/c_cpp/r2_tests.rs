//! Round 2 C & C++ catalog tests: TP detection, FP refutation (safe APIs, constant/bound args,
//! CWE-typed sanitizer vs wrong-CWE sanitizer traps), and prefilter parity (`might_contain_c_sink`).

use crate::verifier::eval::{
    AbstractValue, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_DESER, CWE_MASK_PATH, CWE_MASK_SQLI,
    CWE_MASK_XPATHI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::split_callee;
use super::*;

fn t(n: usize) -> Vec<AbstractValue> {
    vec![AbstractValue::Tainted; n]
}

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

#[test]
fn c_r2_web_parsers_messaging_rpc_dns_and_netfs() {
    // 1. Lwan (sources + XSS + Location redirect + FP non-response strbuf / non-Location header)
    assert!(is_c_source_call(
        "lwan_request_get_query_param",
        "",
        &["req", "\"q\""]
    ));
    assert!(is_c_source_call(
        "lwan_request_get_post_param",
        "",
        &["req", "\"name\""]
    ));
    assert!(is_c_source_call(
        "lwan_request_get_header",
        "",
        &["req", "\"X-User\""]
    ));
    let lwan_xss = sink("lwan_strbuf_set", &["response->buffer", "body", "len"]).unwrap();
    assert_eq!(
        (lwan_xss.cwe, lwan_xss.mask, lwan_xss.scope),
        ("CWE-79", CWE_MASK_XSS, SinkArgScope::Index(1))
    );
    assert!(sink("lwan_strbuf_set", &["tmp_buf", "body", "len"]).is_none());
    assert_eq!(
        cwe(sink(
            "lwan_strbuf_printf",
            &["resp->buffer", "\"<p>%s</p>\"", "x"]
        )),
        "CWE-79"
    );
    assert_eq!(
        scope(sink(
            "lwan_response_set_header",
            &["resp", "\"Location\"", "url"]
        )),
        SinkArgScope::Index(2)
    );
    assert!(sink("lwan_response_set_header", &["resp", "\"X-Id\"", "v"]).is_none());

    // 2. picohttpparser & 3. llhttp (HTTP parser request sources + FP init)
    assert!(is_c_source_call(
        "phr_parse_request",
        "",
        &["buf", "len", "&m", "&ml", "&p", "&pl", "&v", "h", "&nh", "0"]
    ));
    assert!(is_c_source_call(
        "phr_parse_headers",
        "",
        &["buf", "len", "h", "&nh", "0"]
    ));
    assert!(!is_c_source_call("phr_parse_response", "", &["buf", "len"]));
    assert!(is_c_source_call(
        "llhttp_execute",
        "",
        &["&parser", "buf", "len"]
    ));
    assert!(!is_c_source_call(
        "llhttp_init",
        "",
        &["&parser", "HTTP_REQUEST", "&settings"]
    ));

    // 4. libcoap
    assert_eq!(
        scope(sink("coap_new_uri", &["uri_str", "len"])),
        SinkArgScope::Index(0)
    );
    assert_eq!(
        scope(sink(
            "coap_resolve_address_info",
            &["&host", "5683", "5684", "0", "0", "0", "0", "0"]
        )),
        SinkArgScope::Index(1)
    );
    assert!(sink("coap_new_pdu", &["COAP_MESSAGE_CON", "0", "sess"]).is_none());

    // 5. libmosquitto (SSRF + TLS verify disabled + FP safe TLS)
    assert_eq!(
        scope(sink("mosquitto_connect", &["mosq", "host", "1883", "60"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        cwe(sink(
            "mosquitto_connect_async",
            &["mosq", "host", "1883", "60"]
        )),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink("mosquitto_tls_insecure_set", &["mosq", "true"])),
        "CWE-295"
    );
    assert!(sink("mosquitto_tls_insecure_set", &["mosq", "false"]).is_none());
    assert!(sink(
        "mosquitto_publish",
        &["mosq", "0", "t", "len", "p", "0", "0"]
    )
    .is_none());

    // 6. Eclipse Paho MQTT C (paho.mqtt.c)
    let paho = sink("MQTTClient_create", &["&client", "uri", "cid", "0", "0"]).unwrap();
    assert_eq!(
        (paho.cwe, paho.mask, paho.scope),
        ("CWE-918", 0, SinkArgScope::Index(1))
    );
    let safe_paho = [
        AbstractValue::Unknown,
        AbstractValue::ConstStr("ssl://broker.internal:8883".into()),
        AbstractValue::Tainted,
    ];
    assert!(paho
        .relevant_args(None, &safe_paho)
        .iter()
        .all(|v| v.is_provably_safe_for(0)));
    assert_eq!(
        cwe(sink(
            "MQTTAsync_create",
            &["&client", "uri", "cid", "0", "0"]
        )),
        "CWE-918"
    );
    assert!(sink("MQTTClient_publishMessage", &["c", "t", "&m", "&tok"]).is_none());

    // 7. librdkafka
    assert_eq!(
        scope(sink("rd_kafka_brokers_add", &["rk", "brokers"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        scope(sink(
            "rd_kafka_conf_set",
            &["conf", "\"bootstrap.servers\"", "brokers", "err", "512"]
        )),
        SinkArgScope::Index(2)
    );
    assert_eq!(
        cwe(sink(
            "rd_kafka_conf_set",
            &[
                "conf",
                "\"ssl.endpoint.identification.algorithm\"",
                "\"none\"",
                "err",
                "512"
            ]
        )),
        "CWE-295"
    );
    assert_eq!(
        cwe(sink(
            "rd_kafka_conf_set",
            &[
                "conf",
                "\"enable.ssl.certificate.verification\"",
                "\"false\"",
                "err",
                "512"
            ]
        )),
        "CWE-295"
    );
    assert!(sink(
        "rd_kafka_conf_set",
        &[
            "conf",
            "\"enable.ssl.certificate.verification\"",
            "\"true\"",
            "err",
            "512"
        ]
    )
    .is_none());
    assert!(sink(
        "rd_kafka_conf_set",
        &["conf", "\"client.id\"", "cid", "err", "512"]
    )
    .is_none());

    // 8. rabbitmq-c (librabbitmq)
    assert_eq!(
        scope(sink("amqp_socket_open", &["sock", "host", "5672"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        cwe(sink("amqp_tcp_socket_open", &["sock", "host", "5672"])),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink("amqp_ssl_socket_set_verify_peer", &["sock", "0"])),
        "CWE-295"
    );
    assert!(sink("amqp_ssl_socket_set_verify_peer", &["sock", "1"]).is_none());

    // 9. libzmq (ZeroMQ)
    assert_eq!(
        scope(sink("zmq_connect", &["sock", "endpoint"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("zmq_send", &["sock", "buf", "len", "0"]).is_none());

    // 10. NNG / nanomsg
    assert_eq!(
        scope(sink("nng_dial", &["sock", "url", "0", "0"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("nn_connect", &["s", "addr"])), "CWE-918");
    assert_eq!(
        cwe(sink("nng_http_client_alloc", &["&client", "url"])),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink(
            "nng_tls_config_auth_mode",
            &["cfg", "NNG_TLS_AUTH_MODE_NONE"]
        )),
        "CWE-295"
    );
    assert!(sink(
        "nng_tls_config_auth_mode",
        &["cfg", "NNG_TLS_AUTH_MODE_REQUIRED"]
    )
    .is_none());

    // 11. c-ares
    assert_eq!(
        scope(sink(
            "ares_gethostbyname",
            &["chan", "host", "AF_INET", "cb", "0"]
        )),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        cwe(sink(
            "ares_getaddrinfo",
            &["chan", "host", "0", "&h", "cb", "0"]
        )),
        "CWE-918"
    );
    assert!(sink("ares_init", &["&chan"]).is_none());

    // 12. libwget
    assert_eq!(
        cwe(sink("wget_iri_parse", &["url", "\"utf-8\""])),
        "CWE-918"
    );
    assert_eq!(
        scope(sink("wget_http_open", &["&conn", "uri"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        cwe(sink(
            "wget_ssl_set_config_int",
            &["WGET_SSL_CHECK_CERTIFICATE", "0"]
        )),
        "CWE-295"
    );
    assert!(sink(
        "wget_ssl_set_config_int",
        &["WGET_SSL_CHECK_CERTIFICATE", "1"]
    )
    .is_none());

    // 13. libsmbclient, 14. libnfs, 15. ftplib
    assert_eq!(
        scope(sink("smbc_open", &["url", "O_RDONLY", "0"])),
        SinkArgScope::Index(0)
    );
    assert_eq!(
        scope(sink("smbc_rename", &["old_p", "new_p"])),
        SinkArgScope::FirstN(2)
    );
    assert!(sink("smbc_read", &["fd", "buf", "len"]).is_none());
    assert_eq!(
        scope(sink("nfs_open", &["nfs", "path", "O_RDONLY", "&fh"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        scope(sink("nfs_mount", &["nfs", "server", "export"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        cwe(sink("nfs_mount", &["nfs", "server", "export"])),
        "CWE-918"
    );
    assert!(sink("nfs_read", &["nfs", "fh", "100", "buf"]).is_none());
    assert_eq!(cwe(sink("FtpConnect", &["host", "&conn"])), "CWE-918");
    assert_eq!(
        scope(sink(
            "FtpGet",
            &["local", "remote", "FTPLIB_BINARY", "conn"]
        )),
        SinkArgScope::FirstN(2)
    );
    assert!(sink("FtpClose", &["conn"]).is_none());

    // 16. libunbound & 17. ldns
    assert_eq!(
        scope(sink("ub_resolve", &["ctx", "name", "1", "1", "&res"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("ub_ctx_create", &[]).is_none());
    assert_eq!(
        scope(sink(
            "ldns_resolver_query",
            &["res", "name", "LDNS_RR_TYPE_A", "1", "0"]
        )),
        SinkArgScope::Index(1)
    );
    assert!(sink("ldns_resolver_new", &[]).is_none());
}

#[test]
fn c_r2_db_crypto_media_config_and_scripting() {
    // 18. Firebird (libfbclient)
    let fb = sink(
        "isc_dsql_execute_immediate",
        &["status", "&db", "&tr", "0", "sql", "3", "0"],
    )
    .unwrap();
    assert_eq!(
        (fb.cwe, fb.mask, fb.scope),
        ("CWE-89", CWE_MASK_SQLI, SinkArgScope::Index(4))
    );
    assert_eq!(
        cwe(sink(
            "isc_dsql_prepare",
            &["status", "&tr", "&stmt", "0", "sql", "3", "0"]
        )),
        "CWE-89"
    );
    assert!(sink(
        "isc_dsql_execute",
        &["status", "&tr", "&stmt", "3", "sqlda"]
    )
    .is_none());

    // 19. Berkeley DB (libdb), 20. GDBM, 21. UnQLite, 22. Kyoto Cabinet C
    assert_eq!(
        cwe(sink("db_open", &["path", "DB_BTREE", "0", "0644"])),
        "CWE-22"
    );
    assert_eq!(
        scope(sink(
            "dbp->open",
            &["dbp", "NULL", "path", "NULL", "DB_BTREE", "0", "0644"]
        )),
        SinkArgScope::Index(2)
    );
    assert_eq!(
        cwe(sink("gdbm_open", &["path", "512", "0", "0644", "0"])),
        "CWE-22"
    );
    assert!(sink("gdbm_fetch", &["dbf", "key"]).is_none());
    assert_eq!(
        scope(sink(
            "unqlite_open",
            &["&pDb", "path", "UNQLITE_OPEN_CREATE"]
        )),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        cwe(sink("unqlite_compile", &["pDb", "script", "-1", "&pVm"])),
        "CWE-94"
    );
    assert!(sink("unqlite_kv_fetch", &["pDb", "k", "kl", "buf", "&bl"]).is_none());
    assert_eq!(
        scope(sink("kcdbopen", &["db", "path", "KCOWRITER"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("kcdbget", &["db", "k", "kl", "&vl"]).is_none());

    // 23. s2n-tls, 24. BearSSL, 25. libmd, 26. libjwt, 27. GPGME
    assert_eq!(
        cwe(sink("s2n_config_disable_x509_verification", &["cfg"])),
        "CWE-295"
    );
    assert!(sink("s2n_config_new", &[]).is_none());
    assert_eq!(cwe(sink("br_md5_init", &["&ctx"])), "CWE-328");
    assert_eq!(cwe(sink("br_sha1_init", &["&ctx"])), "CWE-328");
    assert_eq!(
        cwe(sink("br_des_ct_cbcenc_init", &["&ctx", "k", "8"])),
        "CWE-327"
    );
    assert!(sink("br_sha256_init", &["&ctx"]).is_none());
    assert!(sink("br_aes_ct_cbcenc_init", &["&ctx", "k", "16"]).is_none());
    assert_eq!(cwe(sink("MD5Init", &["&ctx"])), "CWE-328");
    assert_eq!(cwe(sink("SHA1Init", &["&ctx"])), "CWE-328");
    assert_eq!(cwe(sink("MD2Data", &["buf", "len", "out"])), "CWE-328");
    assert!(sink("SHA256Init", &["&ctx"]).is_none());
    assert_eq!(
        cwe(sink("jwt_set_alg", &["jwt", "JWT_ALG_NONE", "NULL", "0"])),
        "CWE-347"
    );
    assert!(sink("jwt_set_alg", &["jwt", "JWT_ALG_HS256", "key", "32"]).is_none());
    assert_eq!(
        cwe(sink("jwt_decode", &["&jwt", "tok", "NULL", "0"])),
        "CWE-347"
    );
    assert!(sink("jwt_decode", &["&jwt", "tok", "secret", "32"]).is_none());
    assert_eq!(
        scope(sink("gpgme_data_new_from_file", &["&dh", "path", "1"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("gpgme_data_new_from_mem", &["&dh", "buf", "len", "1"]).is_none());

    // 28-38. ImageMagick, FFmpeg, libtiff, libbz2, PhysFS, libltdl, libconfig, inih, libtidy, libharu, libmagic
    assert_eq!(
        scope(sink("MagickReadImage", &["wand", "path"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("MagickReadImageBlob", &["wand", "buf", "len"]).is_none());
    assert_eq!(
        scope(sink("avformat_open_input", &["&fmt", "path", "0", "0"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("avformat_close_input", &["&fmt"]).is_none());
    assert_eq!(cwe(sink("TIFFOpen", &["path", "\"r\""])), "CWE-22");
    assert!(sink("TIFFClose", &["tif"]).is_none());
    assert_eq!(cwe(sink("BZ2_bzopen", &["path", "\"rb\""])), "CWE-22");
    assert!(sink("BZ2_bzRead", &["&err", "bz", "buf", "len"]).is_none());
    assert_eq!(cwe(sink("PHYSFS_openRead", &["path"])), "CWE-22");
    assert!(sink("PHYSFS_close", &["fh"]).is_none());
    assert_eq!(cwe(sink("lt_dlopenext", &["path"])), "CWE-22");
    assert_eq!(
        scope(sink("config_read_file", &["&cfg", "path"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("config_read_string", &["&cfg", "str"]).is_none());
    assert_eq!(cwe(sink("ini_parse", &["path", "cb", "0"])), "CWE-22");
    assert!(sink("ini_parse_string", &["str", "cb", "0"]).is_none());
    assert_eq!(
        scope(sink("tidyParseFile", &["tdoc", "path"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("tidyParseString", &["tdoc", "html"]).is_none());
    assert_eq!(
        scope(sink("HPDF_SaveToFile", &["pdf", "path"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("HPDF_SaveToStream", &["pdf"]).is_none());
    assert_eq!(
        scope(sink("magic_file", &["cookie", "path"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("magic_buffer", &["cookie", "buf", "len"]).is_none());

    // 39-45. libaugeas, libjq, Tcl, Perl, Wren, Janet, TinyCC
    let aug = sink("aug_get", &["aug", "expr", "&val"]).unwrap();
    assert_eq!(
        (aug.cwe, aug.mask, aug.scope),
        ("CWE-643", CWE_MASK_XPATHI, SinkArgScope::Index(1))
    );
    assert!(sink("aug_save", &["aug"]).is_none());
    assert_eq!(
        scope(sink("jq_compile", &["jq", "filter"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("jq_init", &[]).is_none());
    assert_eq!(
        scope(sink("Tcl_Eval", &["interp", "script"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("Tcl_EvalFile", &["interp", "path"])), "CWE-22");
    assert!(sink("Tcl_CreateInterp", &[]).is_none());
    assert_eq!(
        scope(sink("eval_pv", &["code", "TRUE"])),
        SinkArgScope::Index(0)
    );
    assert_eq!(
        scope(sink("Perl_eval_pv", &["my_perl", "code", "TRUE"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        scope(sink("wrenInterpret", &["vm", "\"main\"", "src"])),
        SinkArgScope::Index(2)
    );
    assert_eq!(
        scope(sink("janet_dostring", &["env", "src", "\"in\"", "&out"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        scope(sink("tcc_compile_string", &["s", "code"])),
        SinkArgScope::Index(1)
    );
    assert_eq!(cwe(sink("tcc_add_file", &["s", "path"])), "CWE-22");
    assert!(sink("tcc_new", &[]).is_none());
}

#[test]
fn cpp_r2_web_rpc_gui_webview_and_os_wrappers() {
    // 1. libhttpserver
    assert!(is_c_source_call("req.get_arg", "get_arg", &["\"id\""]));
    assert!(!is_c_source_call("cache.get_arg", "get_arg", &["\"id\""]));
    assert_eq!(
        cwe(sink(
            "httpserver::string_response",
            &["body", "200", "\"text/html\""]
        )),
        "CWE-79"
    );
    assert!(sink(
        "httpserver::string_response",
        &["body", "200", "\"application/json\""]
    )
    .is_none());
    assert_eq!(cwe(sink("httpserver::file_response", &["path"])), "CWE-22");

    // 2. TreeFrog
    assert!(is_c_source_call(
        "httpRequest().formItemValue",
        "formItemValue",
        &["\"u\""]
    ));
    assert_eq!(cwe(sink("TSqlQuery", &["sql"])), "CWE-89");
    assert!(sink("TSqlQuery", &[]).is_none());
    assert_eq!(
        cwe(sink("TActionController::redirect", &["url"])),
        "CWE-601"
    );

    // 3. nghttp2-asio, 4. cpp-netlib, 5. Apache bRPC, 6. tRPC-C++, 7. WebSocket++, 8. Simple-Web-Server
    assert_eq!(
        scope(sink(
            "nghttp2::asio_http2::client::session",
            &["io", "host", "\"443\""]
        )),
        SinkArgScope::Index(1)
    );
    assert_eq!(
        cwe(sink("boost::network::http::client::request", &["url"])),
        "CWE-918"
    );
    assert!(sink("boost::network::http::client::response", &[]).is_none());
    assert!(is_c_source_call("cntl->http_request().uri", "uri", &[]));
    assert_eq!(
        scope(sink("brpc_channel.Init", &["server_addr", "&opts"])),
        SinkArgScope::Index(0)
    );
    assert!(sink("vec.Init", &["1", "2"]).is_none());
    assert!(is_c_source_call(
        "req->GetQueryParameter",
        "GetQueryParameter",
        &["\"q\""]
    ));
    assert_eq!(cwe(sink("http_proxy->Get", &["url", "&rsp"])), "CWE-918");
    assert!(sink("cache_proxy->Get", &["key", "&val"]).is_none());
    assert_eq!(
        cwe(sink("ws_client.get_connection", &["uri", "ec"])),
        "CWE-918"
    );
    assert!(sink("pool.get_connection", &[]).is_none());
    assert!(is_c_source_call(
        "request->parse_query_string",
        "parse_query_string",
        &[]
    ));
    assert_eq!(
        cwe(sink("SimpleWeb::Client<SimpleWeb::HTTP>", &["host"])),
        "CWE-918"
    );

    // 9. QtWebEngine & 10. CEF
    assert_eq!(cwe(sink("webview->setHtml", &["html"])), "CWE-79");
    assert_eq!(cwe(sink("webview->runJavaScript", &["js"])), "CWE-94");
    assert_eq!(cwe(sink("webview->load", &["QUrl(u)"])), "CWE-918");
    assert!(sink("model.load", &["data"]).is_none());
    assert_eq!(cwe(sink("frame->LoadURL", &["url"])), "CWE-918");
    assert_eq!(
        cwe(sink("frame->ExecuteJavaScript", &["js", "url", "0"])),
        "CWE-94"
    );
    assert!(sink("frame->GetURL", &[]).is_none());

    // 11. wxWidgets, 12. JUCE, 13. GLibmm/Giomm, 14. ACE, 15. POCO::XML
    assert_eq!(cwe(sink("wxExecute", &["cmd"])), "CWE-78");
    assert_eq!(cwe(sink("wxFile", &["path"])), "CWE-22");
    assert!(sink("wxFile", &[]).is_none());
    assert_eq!(cwe(sink("wx_view->RunScript", &["js"])), "CWE-94");
    assert_eq!(cwe(sink("juce::URL", &["url"])), "CWE-918");
    assert_eq!(cwe(sink("juce::File", &["path"])), "CWE-22");
    assert_eq!(
        scope(sink("target_url.createInputStream", &["opts"])),
        SinkArgScope::Receiver
    );
    assert_eq!(
        cwe(sink("Glib::spawn_command_line_sync", &["cmd"])),
        "CWE-78"
    );
    assert_eq!(cwe(sink("Gio::File::create_for_path", &["path"])), "CWE-22");
    let glibmm_m = c_sanitizer_mask("Glib::Markup::escape_text", "escape_text").unwrap();
    assert_eq!(glibmm_m, CWE_MASK_XSS);
    // Wrong-CWE sanitizer trap: Glib::Markup::escape_text does NOT sanitize CMDi or PATH.
    assert!(AbstractValue::Sanitized(glibmm_m).is_provably_safe_for(CWE_MASK_XSS));
    assert!(AbstractValue::Sanitized(glibmm_m).is_tainted_for(CWE_MASK_CMDI));
    assert!(AbstractValue::Sanitized(glibmm_m).is_tainted_for(CWE_MASK_PATH));
    assert_eq!(cwe(sink("ACE_Process::spawn", &["opts"])), "CWE-78");
    assert_eq!(cwe(sink("ACE_OS::system", &["cmd"])), "CWE-78");
    assert!(sink("ACE_OS::sleep", &["1"]).is_none());
    assert_eq!(
        cwe(sink(
            "dom_parser.setFeature",
            &["XMLReader::FEATURE_EXTERNAL_GENERAL_ENTITIES", "true"]
        )),
        "CWE-611"
    );
    assert!(sink(
        "dom_parser.setFeature",
        &["XMLReader::FEATURE_EXTERNAL_GENERAL_ENTITIES", "false"]
    )
    .is_none());
    assert_eq!(cwe(sink("doc->getNodeByPath", &["expr"])), "CWE-643");
    assert_eq!(cwe(sink("dom_parser.parse", &["path"])), "CWE-22");
    assert!(sink("dom_parser.parseString", &["xml"]).is_none());
}

#[test]
fn cpp_r2_db_deser_xml_crypto_scripting_and_archives() {
    // 16. QxOrm, 17. hiberlite, 18. Apache Arrow C++, 19. RocksDB C++, 20. LevelDB C++
    assert_eq!(cwe(sink("qx::dao::call_query", &["sql", "list"])), "CWE-89");
    assert_eq!(cwe(sink("qx::QxSqlQuery", &["sql"])), "CWE-89");
    assert!(sink("qx::dao::fetch_by_id", &["user"]).is_none());
    assert_eq!(cwe(sink("hiberlite::Database", &["path"])), "CWE-22");
    assert_eq!(cwe(sink("db.dbExecQuery", &["sql"])), "CWE-89");
    assert_eq!(
        cwe(sink("arrow::io::ReadableFile::Open", &["path"])),
        "CWE-22"
    );
    assert_eq!(
        scope(sink("rocksdb::DB::Open", &["opts", "path", "&db"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("rocksdb_db->Get", &["ropts", "key", "&val"]).is_none());
    assert_eq!(
        scope(sink("leveldb::DB::Open", &["opts", "path", "&db"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("leveldb_db->Put", &["wopts", "key", "val"]).is_none());

    // 21. Boost.Serialization & 22. cereal (CWE-502 deserialization vs safe output archives)
    let boost_deser = sink("boost::archive::binary_iarchive", &["stream"]).unwrap();
    assert_eq!(
        (boost_deser.cwe, boost_deser.mask, boost_deser.scope),
        ("CWE-502", CWE_MASK_DESER, SinkArgScope::Index(0))
    );
    assert!(sink("boost::archive::binary_oarchive", &["stream"]).is_none());
    assert_eq!(
        cwe(sink("cereal::BinaryInputArchive", &["stream"])),
        "CWE-502"
    );
    assert!(sink("cereal::BinaryOutputArchive", &["stream"]).is_none());

    // 23. toml++, 24. libxml++, 25. QtXmlPatterns, 26. QtCrypto
    assert_eq!(cwe(sink("toml::parse_file", &["path"])), "CWE-22");
    assert!(sink("toml::parse", &["raw_toml"]).is_none());
    let xmlpp = sink("parser.set_substitute_entities", &["true"]).unwrap();
    assert_eq!(
        (xmlpp.cwe, xmlpp.mask, xmlpp.scope),
        ("CWE-611", CWE_MASK_XXE, SinkArgScope::Unconditional)
    );
    assert!(sink("parser.set_substitute_entities", &["false"]).is_none());
    assert_eq!(cwe(sink("xmlpp_parser.parse_file", &["path"])), "CWE-22");
    assert_eq!(cwe(sink("root_node->find", &["xpath"])), "CWE-643");
    assert!(sink("vec.find", &["x"]).is_none());
    assert_eq!(cwe(sink("xml_query.setQuery", &["xquery"])), "CWE-643");
    assert!(sink("xml_query.bindVariable", &["\"v\"", "val"]).is_none());
    assert_eq!(
        cwe(sink(
            "QCryptographicHash::hash",
            &["data", "QCryptographicHash::Md5"]
        )),
        "CWE-328"
    );
    assert_eq!(
        cwe(sink("QCryptographicHash", &["QCryptographicHash::Sha1"])),
        "CWE-328"
    );
    assert!(sink(
        "QCryptographicHash::hash",
        &["data", "QCryptographicHash::Sha256"]
    )
    .is_none());

    // 27-36. QtScript/QJSEngine, ExprTk, muParser, QuickJSpp, Boost.PropertyTree,
    //        miniz-cpp, libzippp, Boost.DLL, dlib, HDF5 C++
    let js_hit = sink("js_engine.evaluate", &["code"]).unwrap();
    assert_eq!(
        (js_hit.cwe, js_hit.mask, js_hit.scope),
        ("CWE-94", CWE_MASK_CODE, SinkArgScope::Index(0))
    );
    assert!(sink("model.evaluate", &["x"]).is_none());
    assert_eq!(cwe(sink("expr_parser.compile", &["expr", "e"])), "CWE-94");
    assert_eq!(cwe(sink("mu_parser.SetExpr", &["expr"])), "CWE-94");
    assert!(sink("mu_parser.DefineVar", &["\"x\"", "&x"]).is_none());
    assert_eq!(cwe(sink("qjs_ctx.eval", &["code"])), "CWE-94");
    assert_eq!(cwe(sink("qjs_ctx.evalFile", &["path"])), "CWE-22");
    assert_eq!(
        cwe(sink("boost::property_tree::read_xml", &["path", "pt"])),
        "CWE-22"
    );
    assert!(sink("pt.get", &["\"key\""]).is_none());
    assert_eq!(cwe(sink("miniz_cpp::zip_file", &["path"])), "CWE-22");
    assert_eq!(cwe(sink("zip.extractall", &["dest"])), "CWE-22");
    assert!(sink("zip.namelist", &[]).is_none());
    assert_eq!(cwe(sink("libzippp::ZipArchive", &["path"])), "CWE-22");
    assert_eq!(
        scope(sink("zf.addFile", &["entry", "src_path"])),
        SinkArgScope::FirstN(2)
    );
    assert_eq!(cwe(sink("boost::dll::shared_library", &["path"])), "CWE-22");
    assert_eq!(
        cwe(sink(
            "boost::dll::import_symbol<void()>",
            &["path", "\"f\""]
        )),
        "CWE-22"
    );
    assert_eq!(cwe(sink("dlib::deserialize", &["path"])), "CWE-502");
    assert_eq!(
        scope(sink("dlib::load_image", &["img", "path"])),
        SinkArgScope::Index(1)
    );
    assert!(sink("dlib::serialize", &["path"]).is_none());
    assert_eq!(
        cwe(sink("H5::H5File", &["path", "H5F_ACC_RDONLY"])),
        "CWE-22"
    );
    assert!(sink("H5::DataSpace", &[]).is_none());
}

#[test]
fn r2_prefilter_parity_for_all_new_sinks() {
    let snippets = [
        // C Round 2 sinks
        "dlopen(path, RTLD_NOW);",
        "lwan_strbuf_set(response->buffer, body, len);",
        "coap_new_uri(u, n);",
        "mosquitto_connect(m, host, 1883, 60);",
        "MQTTClient_create(&c, uri, id, 0, 0);",
        "rd_kafka_brokers_add(rk, brokers);",
        "amqp_socket_open(sock, host, 5672);",
        "zmq_connect(sock, ep);",
        "nng_dial(sock, url, 0, 0);",
        "ares_gethostbyname(ch, host, AF_INET, cb, 0);",
        "wget_iri_parse(url, \"utf-8\");",
        "smbc_open(url, O_RDONLY, 0);",
        "nfs_open(nfs, path, O_RDONLY, &fh);",
        "FtpConnect(host, &conn);",
        "ub_resolve(ctx, name, 1, 1, &res);",
        "ldns_resolver_query(res, name, 1, 1, 0);",
        "isc_dsql_execute_immediate(st, &db, &tr, 0, sql, 3, 0);",
        "db_open(path, DB_BTREE, 0, 0644);",
        "gdbm_open(path, 512, 0, 0644, 0);",
        "unqlite_compile(db, script, -1, &vm);",
        "kcdbopen(db, path, KCOWRITER);",
        "s2n_config_disable_x509_verification(cfg);",
        "br_md5_init(&ctx);",
        "MD2Data(buf, len, out);",
        "jwt_set_alg(jwt, JWT_ALG_NONE, NULL, 0);",
        "gpgme_data_new_from_file(&dh, path, 1);",
        "MagickReadImage(wand, path);",
        "avformat_open_input(&fmt, path, 0, 0);",
        "TIFFOpen(path, \"r\");",
        "BZ2_bzopen(path, \"rb\");",
        "PHYSFS_openRead(path);",
        "lt_dlopenext(path);",
        "config_read_file(&cfg, path);",
        "ini_parse(path, cb, 0);",
        "tidyParseFile(tdoc, path);",
        "HPDF_SaveToFile(pdf, path);",
        "magic_file(cookie, path);",
        "aug_get(aug, expr, &val);",
        "jq_compile(jq, filter);",
        "Tcl_Eval(interp, script);",
        "eval_pv(code, TRUE);",
        "wrenInterpret(vm, \"main\", src);",
        "janet_dostring(env, src, \"in\", &out);",
        "tcc_compile_string(s, code);",
        // C++ Round 2 sinks
        "httpserver::string_response(body, 200, \"text/html\");",
        "TSqlQuery q(sql);",
        "nghttp2::asio_http2::client::session s(io, host, \"443\");",
        "boost::network::http::client::request r(url);",
        "brpc_channel.Init(server_addr, &opts);",
        "http_proxy->Get(url, &rsp);",
        "ws_client.get_connection(uri, ec);",
        "SimpleWeb::Client<SimpleWeb::HTTP> c(host);",
        "webview->setHtml(html);",
        "frame->LoadURL(url);",
        "wxExecute(cmd);",
        "juce::URL u(url);",
        "Glib::spawn_command_line_sync(cmd);",
        "ACE_Process::spawn(opts);",
        "doc->getNodeByPath(expr);",
        "qx::dao::call_query(sql, list);",
        "hiberlite::Database db(path);",
        "arrow::io::ReadableFile::Open(path);",
        "rocksdb::DB::Open(opts, path, &db);",
        "leveldb::DB::Open(opts, path, &db);",
        "boost::archive::binary_iarchive ia(stream);",
        "cereal::BinaryInputArchive ar(stream);",
        "toml::parse_file(path);",
        "parser.set_substitute_entities(true);",
        "xml_query.setQuery(xquery);",
        "QCryptographicHash::hash(data, QCryptographicHash::Md5);",
        "js_engine.evaluate(code);",
        "expr_parser.compile(expr, e);",
        "mu_parser.SetExpr(expr);",
        "qjs_ctx.eval(code);",
        "boost::property_tree::read_xml(path, pt);",
        "miniz_cpp::zip_file z(path);",
        "libzippp::ZipArchive zf(path);",
        "boost::dll::shared_library lib(path);",
        "dlib::deserialize(path);",
        "H5::H5File f(path, H5F_ACC_RDONLY);",
    ];
    for snippet in snippets {
        assert!(
            might_contain_c_sink(snippet),
            "SINK_TOKENS missed snippet: {snippet}"
        );
    }
}
