//! Extended C library sinks: messaging/RPC/DNS, network FS, embedded DBs, TLS/JWT/crypto,
//! media/document/config parsers, dynamic loaders, and embedded scripting engines.
//!
//! Covers: Lwan, libcoap, libmosquitto, paho.mqtt.c, librdkafka, rabbitmq-c, libzmq, NNG/nanomsg,
//! c-ares, libwget, libsmbclient, libnfs, ftplib, libunbound, ldns, Firebird (libfbclient),
//! Berkeley DB (libdb), GDBM, UnQLite, Kyoto Cabinet C, s2n-tls, BearSSL, libmd, libjwt, GPGME,
//! ImageMagick (MagickWand), FFmpeg (libavformat), libtiff, libbz2, PhysFS, GNU libltdl,
//! libconfig, inih, libtidy, libharu, libmagic, libaugeas, libjq, Tcl C API, Perl C API,
//! Wren C API, Janet C API, and TinyCC (libtcc).

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{arg_count, arg_has, hit, last_seg, lower_has};

/// Dispatcher for extended C free-function sinks.
pub(super) fn match_c_extra(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_c_net_messaging(name, args, raw_args)
        .or_else(|| match_c_db_crypto(name, args, raw_args))
        .or_else(|| match_c_media_script(name))
}

/// Struct function-pointer C APIs (e.g. Berkeley DB `dbp->open(dbp, txnid, file, ...)`).
pub(super) fn match_c_member(
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    let seg = last_seg(recv);
    if m == "open" && lower_has(seg, &["dbp", "bdb"]) && arg_count(args, raw_args) >= 4 {
        return hit(
            "CWE-22",
            "otto.verifier.c.path-traversal",
            "Tainted file path reaches Berkeley DB dbp->open.",
            SinkArgScope::Index(2),
        );
    }
    None
}

/// C web/messaging/RPC/DNS/network-FS sinks.
fn match_c_net_messaging(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const XSS: &str = "otto.verifier.c.xss";
    const REDIRECT: &str = "otto.verifier.c.open-redirect";
    const SSRF: &str = "otto.verifier.c.ssrf";
    const TLS: &str = "otto.verifier.c.tls-verify-disabled";
    const PATH: &str = "otto.verifier.c.path-traversal";
    match name {
        // Lwan HTTP response buffer & Location redirect
        "lwan_strbuf_set" | "lwan_strbuf_set_static" | "lwan_strbuf_append_str"
            if raw_args
                .first()
                .is_some_and(|r| lower_has(r, &["response", "resp"])) =>
        {
            hit(
                "CWE-79",
                XSS,
                "Tainted body written to Lwan HTTP response buffer.",
                SinkArgScope::Index(1),
            )
        }
        "lwan_strbuf_printf"
            if raw_args
                .first()
                .is_some_and(|r| lower_has(r, &["response", "resp"])) =>
        {
            hit(
                "CWE-79",
                XSS,
                "Tainted value formatted into Lwan HTTP response buffer.",
                SinkArgScope::All,
            )
        }
        "lwan_response_set_header" if arg_has(args, raw_args, 1, &["location"]) => hit(
            "CWE-601",
            REDIRECT,
            "Tainted Location header set on Lwan HTTP response.",
            SinkArgScope::Index(2),
        ),
        // libcoap, libwget, ftplib (arg 0 SSRF)
        "coap_new_uri" | "coap_split_uri" | "wget_iri_parse" | "FtpConnect" => hit(
            "CWE-918",
            SSRF,
            "Tainted URL or host reaches libcoap/libwget/ftplib.",
            SinkArgScope::Index(0),
        ),
        // Messaging, RPC, DNS, HTTP client (arg 1 SSRF)
        "coap_resolve_address_info"
        | "mosquitto_connect"
        | "mosquitto_connect_bind"
        | "mosquitto_connect_async"
        | "mosquitto_connect_bind_async"
        | "MQTTClient_create"
        | "MQTTClient_createWithOptions"
        | "MQTTAsync_create"
        | "MQTTAsync_createWithOptions"
        | "rd_kafka_brokers_add"
        | "amqp_socket_open"
        | "amqp_socket_open_noblock"
        | "amqp_tcp_socket_open"
        | "zmq_connect"
        | "nng_dial"
        | "nn_connect"
        | "nng_url_parse"
        | "nng_http_client_alloc"
        | "ares_gethostbyname"
        | "ares_getaddrinfo"
        | "ares_query"
        | "ares_search"
        | "wget_http_open"
        | "nfs_mount"
        | "ub_resolve"
        | "ub_resolve_async"
        | "ldns_resolver_query"
        | "ldns_resolver_search" => hit(
            "CWE-918",
            SSRF,
            "Tainted host/broker/URI reaches a C messaging, RPC, DNS, or HTTP client.",
            SinkArgScope::Index(1),
        ),
        "wget_http_get" => hit(
            "CWE-918",
            SSRF,
            "Tainted URL option reaches libwget wget_http_get.",
            SinkArgScope::All,
        ),
        "rd_kafka_conf_set"
            if arg_has(
                args,
                raw_args,
                1,
                &["bootstrap.servers", "metadata.broker.list"],
            ) =>
        {
            hit(
                "CWE-918",
                SSRF,
                "Tainted broker list reaches librdkafka rd_kafka_conf_set.",
                SinkArgScope::Index(2),
            )
        }
        // TLS verification disabled in messaging / HTTP C clients
        "mosquitto_tls_insecure_set" if arg_has(args, raw_args, 1, &["true", "1"]) => hit(
            "CWE-295",
            TLS,
            "TLS certificate hostname verification disabled in libmosquitto.",
            SinkArgScope::Unconditional,
        ),
        "rd_kafka_conf_set"
            if (arg_has(args, raw_args, 1, &["enable.ssl.certificate.verification"])
                && arg_has(args, raw_args, 2, &["false", "0"]))
                || (arg_has(
                    args,
                    raw_args,
                    1,
                    &["ssl.endpoint.identification.algorithm"],
                ) && arg_has(args, raw_args, 2, &["none"])) =>
        {
            hit(
                "CWE-295",
                TLS,
                "TLS verification disabled in librdkafka configuration.",
                SinkArgScope::Unconditional,
            )
        }
        "amqp_ssl_socket_set_verify_peer" | "amqp_ssl_socket_set_verify_hostname"
            if arg_has(args, raw_args, 1, &["0", "false"]) =>
        {
            hit(
                "CWE-295",
                TLS,
                "TLS verification disabled in rabbitmq-c.",
                SinkArgScope::Unconditional,
            )
        }
        "nng_tls_config_auth_mode" if arg_has(args, raw_args, 1, &["nng_tls_auth_mode_none"]) => {
            hit(
                "CWE-295",
                TLS,
                "TLS peer authentication disabled in NNG.",
                SinkArgScope::Unconditional,
            )
        }
        "wget_ssl_set_config_int"
            if arg_has(args, raw_args, 0, &["wget_ssl_check_certificate"])
                && arg_has(args, raw_args, 1, &["0", "false"]) =>
        {
            hit(
                "CWE-295",
                TLS,
                "TLS certificate check disabled in libwget.",
                SinkArgScope::Unconditional,
            )
        }
        // Network filesystems: libsmbclient, libnfs, ftplib
        "smbc_open" | "smbc_creat" | "smbc_unlink" | "smbc_rmdir" | "smbc_mkdir"
        | "smbc_opendir" | "FtpDelete" | "FtpMkdir" | "FtpRmdir" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches libsmbclient/ftplib file operation.",
            SinkArgScope::Index(0),
        ),
        "smbc_rename" | "FtpGet" | "FtpPut" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches libsmbclient/ftplib transfer or rename.",
            SinkArgScope::FirstN(2),
        ),
        "nfs_open" | "nfs_open2" | "nfs_creat" | "nfs_unlink" | "nfs_rmdir" | "nfs_mkdir"
        | "nfs_opendir" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches libnfs file operation.",
            SinkArgScope::Index(1),
        ),
        "nfs_rename" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches libnfs nfs_rename.",
            SinkArgScope::FirstN(3),
        ),
        _ => None,
    }
}

/// Firebird, Berkeley DB, GDBM, UnQLite, Kyoto Cabinet, s2n-tls, BearSSL, libmd, libjwt, GPGME.
fn match_c_db_crypto(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SQL: &str = "otto.verifier.c.sql-injection";
    const PATH: &str = "otto.verifier.c.path-traversal";
    const CODE: &str = "otto.verifier.c.code-injection";
    const HASH: &str = "otto.verifier.c.weak-hash";
    const CIPHER: &str = "otto.verifier.c.weak-cipher";
    const TLS: &str = "otto.verifier.c.tls-verify-disabled";
    const JWT: &str = "otto.verifier.c.jwt-signature-bypass";
    match name {
        // Firebird (libfbclient)
        "isc_dsql_execute_immediate" | "isc_dsql_prepare" => hit(
            "CWE-89",
            SQL,
            "Tainted SQL text reaches Firebird libfbclient.",
            SinkArgScope::Index(4),
        ),
        // Berkeley DB, GDBM, UnQLite, Kyoto Cabinet, GPGME
        "db_open" | "gdbm_open" => hit(
            "CWE-22",
            PATH,
            "Tainted database path reaches Berkeley DB/GDBM.",
            SinkArgScope::Index(0),
        ),
        "unqlite_open"
        | "unqlite_compile_file"
        | "kcdbopen"
        | "gpgme_data_new_from_file"
        | "gpgme_data_new_from_filepart" => hit(
            "CWE-22",
            PATH,
            "Tainted file path reaches UnQLite/Kyoto Cabinet/GPGME.",
            SinkArgScope::Index(1),
        ),
        "unqlite_compile" => hit(
            "CWE-94",
            CODE,
            "Tainted Jx9 script reaches UnQLite unqlite_compile.",
            SinkArgScope::Index(1),
        ),
        // s2n-tls
        "s2n_config_disable_x509_verification" => hit(
            "CWE-295",
            TLS,
            "X.509 certificate verification disabled in s2n-tls.",
            SinkArgScope::Unconditional,
        ),
        // BearSSL & libmd weak hashes and ciphers
        "br_md5_init" | "br_sha1_init" | "br_md5sha1_init" | "MD2Init" | "MD2Data" | "MD4Init"
        | "MD4Data" | "MD5Init" | "MD5Data" | "SHA1Init" | "SHA1Data" => hit(
            "CWE-328",
            HASH,
            "Weak cryptographic hash (MD2/MD4/MD5/SHA-1) used in BearSSL/libmd.",
            SinkArgScope::Unconditional,
        ),
        "br_des_ct_cbcenc_init"
        | "br_des_ct_cbcdec_init"
        | "br_des_tab_cbcenc_init"
        | "br_des_tab_cbcdec_init" => hit(
            "CWE-327",
            CIPHER,
            "Broken DES/3DES cipher used in BearSSL.",
            SinkArgScope::Unconditional,
        ),
        // libjwt signature verification bypass
        "jwt_set_alg" if arg_has(args, raw_args, 1, &["jwt_alg_none"]) => hit(
            "CWE-347",
            JWT,
            "libjwt algorithm set to JWT_ALG_NONE (unsigned tokens).",
            SinkArgScope::Unconditional,
        ),
        "jwt_decode"
            if raw_args
                .get(2)
                .is_some_and(|r| matches!(r.trim(), "NULL" | "nullptr" | "0")) =>
        {
            hit(
                "CWE-347",
                JWT,
                "libjwt jwt_decode called with NULL key (signature not verified).",
                SinkArgScope::Unconditional,
            )
        }
        _ => None,
    }
}

/// Media, document, archive, config, dynamic-loading, query, and scripting C sinks.
fn match_c_media_script(name: &str) -> Option<FrameworkSinkHit> {
    const PATH: &str = "otto.verifier.c.path-traversal";
    const CODE: &str = "otto.verifier.c.code-injection";
    const XPATH: &str = "otto.verifier.c.xpath-injection";
    match name {
        // Arg 0 file path sinks: libtiff, libbz2, PhysFS, GNU libltdl, inih
        "TIFFOpen" | "TIFFOpenW" | "TIFFOpenExt" | "BZ2_bzopen" | "PHYSFS_openRead"
        | "PHYSFS_openWrite" | "PHYSFS_openAppend" | "PHYSFS_delete" | "PHYSFS_mkdir"
        | "PHYSFS_mount" | "lt_dlopen" | "lt_dlopenext" | "lt_dlopenadvise" | "ini_parse" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches libtiff/libbz2/PhysFS/libltdl/inih.",
            SinkArgScope::Index(0),
        ),
        // Arg 1 file path sinks: ImageMagick, FFmpeg, libconfig, libtidy, libharu, libmagic, Tcl, TinyCC
        "MagickReadImage"
        | "MagickWriteImage"
        | "MagickWriteImages"
        | "MagickPingImage"
        | "avformat_open_input"
        | "avio_open"
        | "avio_open2"
        | "config_read_file"
        | "config_write_file"
        | "tidyParseFile"
        | "tidySaveFile"
        | "HPDF_SaveToFile"
        | "HPDF_LoadPngImageFromFile"
        | "HPDF_LoadJpegImageFromFile"
        | "magic_file"
        | "magic_load"
        | "Tcl_EvalFile"
        | "tcc_add_file" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches C media/document/config/loader API.",
            SinkArgScope::Index(1),
        ),
        // libaugeas tree path expression injection
        "aug_get" | "aug_match" | "aug_set" | "aug_rm" => hit(
            "CWE-643",
            XPATH,
            "Tainted path expression reaches libaugeas.",
            SinkArgScope::Index(1),
        ),
        // Embedded scripting & dynamic code execution: libjq, Tcl, Perl, Wren, Janet, TinyCC
        "eval_pv" | "eval_sv" => hit(
            "CWE-94",
            CODE,
            "Tainted Perl expression reaches Perl C API eval.",
            SinkArgScope::Index(0),
        ),
        "jq_compile" | "jq_compile_args" | "Tcl_Eval" | "Tcl_EvalEx" | "Tcl_GlobalEval"
        | "Tcl_EvalObjEx" | "Perl_eval_pv" | "Perl_eval_sv" | "janet_dostring"
        | "janet_dobytes" | "tcc_compile_string" => hit(
            "CWE-94",
            CODE,
            "Tainted code reaches libjq/Tcl/Perl/Janet/TinyCC execution.",
            SinkArgScope::Index(1),
        ),
        "wrenInterpret" => hit(
            "CWE-94",
            CODE,
            "Tainted Wren source reaches wrenInterpret.",
            SinkArgScope::Index(2),
        ),
        _ => None,
    }
}
