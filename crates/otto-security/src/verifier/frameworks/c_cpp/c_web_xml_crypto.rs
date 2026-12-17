//! C web servers, HTTP/2, WebSockets, XML/XSLT parsers, and cryptographic C libraries.
//!
//! Covers: CivetWeb, Mongoose, libmicrohttpd, libevent (evhttp), Kore, Ulfius, H2O, facil.io,
//! libonion, libwebsockets, nghttp2, libxml2, libexpat, Mini-XML (mxml), libxslt, OpenSSL,
//! BoringSSL, LibreSSL, mbedTLS, libgcrypt, Nettle, wolfSSL, GnuTLS, Mozilla NSS, LibTomCrypt,
//! and libsodium (safe crypto exemption).

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{any_arg_from_has, arg_has, hit, lower_has};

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
    "apr_md5",
    "apr_md5_init",
    "apr_md5_encode",
    "apr_sha1_init",
    "apr_sha1_base64",
    "md5_init",
    "md4_init",
    "sha1_init",
    "wc_InitMd5",
    "wc_Md5Hash",
    "wc_InitSha",
    "wc_ShaHash",
    "wc_InitMd4",
];

/// Dispatcher for C web server, XML/XSLT, and cryptography free functions.
pub(super) fn match_c_web_xml_crypto(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_c_web_servers(name, args, raw_args)
        .or_else(|| match_c_xml_xslt(name, args, raw_args))
        .or_else(|| match_c_crypto(name, args, raw_args))
}

/// C HTTP/WebSocket/HTTP2 servers: CivetWeb, Mongoose, libmicrohttpd, libevent, Kore,
/// Ulfius, H2O, facil.io, libonion, libwebsockets, nghttp2.
fn match_c_web_servers(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const XSS: &str = "otto.verifier.c.xss";
    const REDIRECT: &str = "otto.verifier.c.open-redirect";
    const PATH: &str = "otto.verifier.c.path-traversal";
    const SSRF: &str = "otto.verifier.c.ssrf";
    match name {
        // CivetWeb & Mongoose
        "mg_printf" | "mg_send_chunk" | "mg_http_reply" => hit(
            "CWE-79",
            XSS,
            "Tainted value written to a CivetWeb/Mongoose HTTP response.",
            SinkArgScope::All,
        ),
        "mg_write"
        | "MHD_create_response_from_buffer"
        | "MHD_create_response_from_buffer_copy"
        | "MHD_create_response_from_buffer_static"
        | "h2o_send_inline"
        | "fio_http_send_body"
        | "http_send_body"
        | "onion_response_write0"
        | "onion_response_write"
        | "onion_response_printf" => hit(
            "CWE-79",
            XSS,
            "Tainted buffer becomes an HTTP response body.",
            SinkArgScope::Index(1),
        ),
        "http_response" | "ulfius_set_string_body_response" => hit(
            "CWE-79",
            XSS,
            "Tainted body written to a Kore/Ulfius HTTP response.",
            SinkArgScope::Index(2),
        ),
        "mg_send_http_redirect" => hit(
            "CWE-601",
            REDIRECT,
            "Tainted URL reaches CivetWeb redirect.",
            SinkArgScope::Index(1),
        ),
        "onion_shortcut_redirect" => hit(
            "CWE-601",
            REDIRECT,
            "Tainted URL reaches libonion redirect.",
            SinkArgScope::Index(0),
        ),
        "lws_http_redirect" => hit(
            "CWE-601",
            REDIRECT,
            "Tainted URL reaches libwebsockets redirect.",
            SinkArgScope::Index(2),
        ),
        "h2o_send_redirect" => hit(
            "CWE-601",
            REDIRECT,
            "Tainted URL reaches H2O redirect.",
            SinkArgScope::Index(3),
        ),
        "MHD_add_response_header"
        | "evhttp_add_header"
        | "http_response_header"
        | "ulfius_add_header_to_response"
        | "onion_response_set_header"
            if arg_has(args, raw_args, 1, &["location"]) =>
        {
            hit(
                "CWE-601",
                REDIRECT,
                "Tainted Location header added to a C HTTP response.",
                SinkArgScope::Index(2),
            )
        }
        // Static file serving sinks
        "onion_shortcut_response_file" => hit(
            "CWE-22",
            PATH,
            "Tainted file path served via libonion.",
            SinkArgScope::Index(0),
        ),
        "mg_send_file" | "http_sendfile" | "http_sendfile2" | "lws_serve_http_file" => hit(
            "CWE-22",
            PATH,
            "Tainted file path served via C HTTP server.",
            SinkArgScope::Index(1),
        ),
        "mg_http_serve_file" => hit(
            "CWE-22",
            PATH,
            "Tainted file path served via Mongoose mg_http_serve_file.",
            SinkArgScope::Index(2),
        ),
        "h2o_file_send" => hit(
            "CWE-22",
            PATH,
            "Tainted file path served via H2O h2o_file_send.",
            SinkArgScope::Index(3),
        ),
        // Outbound client calls in C web/WS/HTTP2 libs
        "ulfius_send_http_request" | "lws_client_connect_via_info" => hit(
            "CWE-918",
            SSRF,
            "Tainted endpoint reaches Ulfius/libwebsockets outbound client.",
            SinkArgScope::Index(0),
        ),
        "mg_http_connect" => hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches Mongoose mg_http_connect.",
            SinkArgScope::Index(1),
        ),
        "evhttp_connection_base_new" | "nghttp2_submit_request" | "nghttp2_submit_request2" => hit(
            "CWE-918",
            SSRF,
            "Tainted target reaches libevent/nghttp2 outbound HTTP request.",
            SinkArgScope::Index(2),
        ),
        _ => None,
    }
}

/// XML / XPath / XSLT sinks: libxml2, libexpat, Mini-XML (mxml), libxslt.
fn match_c_xml_xslt(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const XXE: &str = "otto.verifier.c.xxe";
    let entity_flags = ["xml_parse_noent", "xml_parse_dtdload"];
    if LIBXML_READERS.contains(&name) && any_arg_from_has(args, raw_args, 0, &entity_flags) {
        return hit(
            "CWE-611",
            XXE,
            "libxml2 parse with XML_PARSE_NOENT/XML_PARSE_DTDLOAD expands external entities.",
            SinkArgScope::Unconditional,
        );
    }
    match name {
        "xmlSubstituteEntitiesDefault" if raw_args.first().is_some_and(|r| r.trim() == "1") => hit(
            "CWE-611",
            XXE,
            "xmlSubstituteEntitiesDefault(1) enables external entity substitution.",
            SinkArgScope::Unconditional,
        ),
        "XML_SetExternalEntityRefHandler" | "XML_SetExternalEntityRefHandlerArg" => hit(
            "CWE-611",
            XXE,
            "libexpat external entity handler enabled.",
            SinkArgScope::Unconditional,
        ),
        "XML_SetParamEntityParsing"
            if raw_args
                .get(1)
                .is_some_and(|r| lower_has(r, &["always", "unless_standalone"])) =>
        {
            hit(
                "CWE-611",
                XXE,
                "libexpat parameter entity parsing enabled.",
                SinkArgScope::Unconditional,
            )
        }
        "xmlXPathEvalExpression" | "xmlXPathEval" | "xmlXPathCompile" => hit(
            "CWE-643",
            "otto.verifier.c.xpath-injection",
            "Tainted XPath expression reaches libxml2 XPath evaluation.",
            SinkArgScope::Index(0),
        ),
        "xsltApplyStylesheet" | "xsltApplyStylesheetUser" => hit(
            "CWE-94",
            "otto.verifier.c.xslt-injection",
            "Tainted stylesheet reaches libxslt xsltApplyStylesheet.",
            SinkArgScope::Index(0),
        ),
        "xsltParseStylesheetFile" => hit(
            "CWE-22",
            "otto.verifier.c.path-traversal",
            "Tainted path reaches libxslt xsltParseStylesheetFile.",
            SinkArgScope::Index(0),
        ),
        // Mini-XML v4 file APIs (mxmlLoadString/mxmlLoadFile never expand XXE -> safe).
        "mxmlLoadFilename" | "mxmlSaveFilename" => hit(
            "CWE-22",
            "otto.verifier.c.path-traversal",
            "Tainted path reaches Mini-XML file load/save.",
            SinkArgScope::Index(2),
        ),
        _ => None,
    }
}

/// Cryptographic C libraries: OpenSSL, BoringSSL, LibreSSL, mbedTLS, libgcrypt, Nettle,
/// wolfSSL, GnuTLS, Mozilla NSS, LibTomCrypt, GLib checksums, APR hashes.
///
/// Safe exemption: `libsodium` (`crypto_generichash`, `crypto_aead_*`, `crypto_secretbox_*`,
/// `crypto_pwhash`) always uses modern authenticated primitives and returns `None`.
fn match_c_crypto(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const HASH: &str = "otto.verifier.c.weak-hash";
    const CIPHER: &str = "otto.verifier.c.weak-cipher";
    const TLS: &str = "otto.verifier.c.tls-verify-disabled";
    let weak_hash = WEAK_HASH_FUNCS.contains(&name)
        || name.starts_with("mbedtls_md5")
        || name.starts_with("mbedtls_sha1")
        || (matches!(
            name,
            "mbedtls_md_info_from_type"
                | "EVP_get_digestbyname"
                | "g_compute_checksum_for_string"
                | "g_compute_checksum_for_data"
                | "g_checksum_new"
                | "gcry_md_open"
                | "gcry_md_hash_buffer"
                | "gcry_md_enable"
                | "gnutls_hash_fast"
                | "gnutls_hash_init"
                | "gnutls_hmac_fast"
                | "PK11_HashBuf"
                | "HASH_Create"
                | "HASH_HashBuf"
        ) && any_arg_from_has(args, raw_args, 0, &["md5", "md4", "sha1", "\"sha-1\""]));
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
        || matches!(
            name,
            "RC4"
                | "RC4_set_key"
                | "BF_set_key"
                | "des_set_key"
                | "des3_set_key"
                | "arcfour_set_key"
                | "blowfish_set_key"
                | "wc_Des_SetKey"
                | "wc_Des3_SetKey"
                | "wc_Arc4SetKey"
                | "des_setup"
                | "des3_setup"
                | "rc4_stream_setup"
                | "ecb_start"
        )
        || name.starts_with("mbedtls_des_")
        || name.starts_with("mbedtls_des3_")
        || name.starts_with("mbedtls_arc4_")
        || (matches!(
            name,
            "gcry_cipher_open" | "gnutls_cipher_init" | "PK11_CreateContextBySymKey"
        ) && any_arg_from_has(
            args,
            raw_args,
            0,
            &["_des", "3des", "arcfour", "rc4", "blowfish", "_ecb"],
        ));
    if weak_cipher {
        return hit(
            "CWE-327",
            CIPHER,
            "Broken or risky cipher/mode (DES/3DES/RC4/RC2/Blowfish/ECB) used.",
            SinkArgScope::Unconditional,
        );
    }
    let tls_disabled = matches!(
        name,
        "tls_config_insecure_noverifycert"
            | "tls_config_insecure_noverifyname"
            | "tls_config_insecure_noverifytime"
    ) || (matches!(
        name,
        "SSL_CTX_set_verify" | "SSL_set_verify" | "wolfSSL_CTX_set_verify"
    ) && arg_has(args, raw_args, 1, &["ssl_verify_none"]))
        || (name == "SSL_CTX_set_custom_verify" && arg_has(args, raw_args, 2, &["ssl_verify_ok"]))
        || (name == "mbedtls_ssl_conf_authmode"
            && arg_has(args, raw_args, 1, &["mbedtls_ssl_verify_none"]));
    if tls_disabled {
        return hit(
            "CWE-295",
            TLS,
            "TLS certificate verification explicitly disabled.",
            SinkArgScope::Unconditional,
        );
    }
    None
}
