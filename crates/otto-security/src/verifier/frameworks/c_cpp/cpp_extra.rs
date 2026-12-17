//! Extended C++ framework & library sinks: web/RPC/GUI/WebView, ORMs/storage/serialization,
//! XML/XQuery/crypto, scripting/expression engines, archives, dynamic loaders, and scientific I/O.
//!
//! Covers: libhttpserver, TreeFrog, nghttp2-asio, cpp-netlib, Apache bRPC, tRPC-C++, WebSocket++,
//! Simple-Web-Server, QtWebEngine, CEF, wxWidgets, JUCE, GLibmm/Giomm, ACE, POCO::XML, QxOrm,
//! hiberlite, Apache Arrow C++, RocksDB C++, LevelDB C++, Boost.Serialization, cereal, toml++,
//! libxml++, QtXmlPatterns (QXmlQuery), QtCrypto (QCryptographicHash), QtScript/QJSEngine,
//! ExprTk, muParser, QuickJSpp, Boost.PropertyTree, miniz-cpp, libzippp, Boost.DLL, dlib,
//! and HDF5 C++.

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{
    any_arg_from_has, arg_count, arg_has, hit, last_seg, lower_has, strip_template,
};

/// Dispatcher for extended C++ library sinks.
pub(super) fn match_cpp_extra(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_cpp_web_gui_ctors(func_txt, recv, m, args, raw_args)
        .or_else(|| match_cpp_web_gui_methods(recv, m, args, raw_args))
        .or_else(|| match_cpp_db_ser_xml_crypto(func_txt, recv, m, args, raw_args))
        .or_else(|| match_cpp_script_fs_arch(func_txt, recv, m, args, raw_args))
}

/// C++ web, RPC, GUI, and OS wrapper constructors & static helpers: libhttpserver, TreeFrog,
/// nghttp2-asio, cpp-netlib, Simple-Web-Server, wxWidgets, JUCE, GLibmm/Giomm, ACE.
fn match_cpp_web_gui_ctors(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const XSS: &str = "otto.verifier.cpp.xss";
    const SSRF: &str = "otto.verifier.cpp.ssrf";
    const CMD: &str = "otto.verifier.cpp.command-injection";
    const PATH: &str = "otto.verifier.cpp.path-traversal";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    let n = arg_count(args, raw_args);

    // Constructors and free/qualified entry points
    match f {
        "httpserver::string_response"
            if any_arg_from_has(args, raw_args, 2, &["text/html", "application/xhtml"]) =>
        {
            return hit(
                "CWE-79",
                XSS,
                "Tainted HTML body returned via libhttpserver string_response.",
                SinkArgScope::Index(0),
            );
        }
        "httpserver::file_response" if n >= 1 => {
            return hit(
                "CWE-22",
                PATH,
                "Tainted file path served via libhttpserver file_response.",
                SinkArgScope::Index(0),
            );
        }
        "TSqlQuery" if n >= 1 => {
            return hit(
                "CWE-89",
                "otto.verifier.cpp.sql-injection",
                "Tainted SQL reaches TreeFrog TSqlQuery.",
                SinkArgScope::Index(0),
            );
        }
        "nghttp2::asio_http2::client::session" if n >= 2 => {
            return hit(
                "CWE-918",
                SSRF,
                "Tainted host reaches nghttp2-asio HTTP/2 client session.",
                SinkArgScope::Index(1),
            );
        }
        "boost::network::http::client::request"
        | "http::client::request"
        | "SimpleWeb::Client"
        | "juce::URL"
            if n >= 1 =>
        {
            return hit(
                "CWE-918",
                SSRF,
                "Tainted URL reaches cpp-netlib/Simple-Web-Server/JUCE client.",
                SinkArgScope::Index(0),
            );
        }
        "wxExecute" | "wxShell" if n >= 1 => {
            return hit(
                "CWE-78",
                CMD,
                "Tainted command reaches wxWidgets wxExecute/wxShell.",
                SinkArgScope::Index(0),
            );
        }
        "wxFile" | "wxFFile" | "wxTextFile" | "juce::File" if n >= 1 => {
            return hit(
                "CWE-22",
                PATH,
                "Tainted path reaches wxWidgets/JUCE file API.",
                SinkArgScope::Index(0),
            );
        }
        _ => {}
    }

    // GLibmm / Giomm & ACE static helpers
    if (recv == "Glib"
        && matches!(
            m,
            "spawn_command_line_sync"
                | "spawn_command_line_async"
                | "spawn_sync"
                | "spawn_async"
                | "spawn_async_with_pipes"
        ))
        || (recv == "Gio::Subprocess" && m == "create")
        || (m == "spawn" && (recv == "ACE_Process" || lower_has(seg, &["ace_proc"])))
        || (m == "start" && recv == "juce::ChildProcess")
    {
        return hit(
            "CWE-78",
            CMD,
            "Tainted command reaches GLibmm/Giomm/ACE/JUCE process launcher.",
            SinkArgScope::All,
        );
    }
    if recv == "ACE_OS" && m == "system" && n >= 1 {
        return hit(
            "CWE-78",
            CMD,
            "Tainted command reaches ACE_OS::system.",
            SinkArgScope::Index(0),
        );
    }
    if ((recv == "Gio::File" && matches!(m, "create_for_path" | "create_for_commandline_arg"))
        || (recv == "Glib" && matches!(m, "file_get_contents" | "file_set_contents")))
        && n >= 1
    {
        return hit(
            "CWE-22",
            PATH,
            "Tainted path reaches GLibmm/Giomm file API.",
            SinkArgScope::Index(0),
        );
    }
    None
}

/// C++ instance-method sinks for RPC, WebView, CEF, TreeFrog, wxWebView, JUCE, ACE, POCO::XML.
fn match_cpp_web_gui_methods(
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const XSS: &str = "otto.verifier.cpp.xss";
    const REDIRECT: &str = "otto.verifier.cpp.open-redirect";
    const SSRF: &str = "otto.verifier.cpp.ssrf";
    const CMD: &str = "otto.verifier.cpp.command-injection";
    const PATH: &str = "otto.verifier.cpp.path-traversal";
    const CODE: &str = "otto.verifier.cpp.code-injection";
    let seg = last_seg(recv);
    let n = arg_count(args, raw_args);
    let webview_recv = lower_has(seg, &["web", "view", "page", "engine"]);
    match m {
        "redirect" if recv.ends_with("TActionController") && n >= 1 => hit(
            "CWE-601",
            REDIRECT,
            "Tainted URL reaches TreeFrog TActionController::redirect.",
            SinkArgScope::Index(0),
        ),
        "submit" if lower_has(seg, &["h2_sess", "asio_http2"]) && n >= 3 => hit(
            "CWE-918",
            SSRF,
            "Tainted URI reaches nghttp2-asio submit.",
            SinkArgScope::Index(2),
        ),
        "Init" if (recv == "brpc::Channel" || lower_has(seg, &["brpc", "channel"])) && n >= 2 => {
            hit(
                "CWE-918",
                SSRF,
                "Tainted server address reaches Apache bRPC Channel::Init.",
                SinkArgScope::Index(0),
            )
        }
        "Get" | "Post" | "Put" | "Delete" | "GetString" | "PostString"
            if (recv.contains("HttpServiceProxy")
                || lower_has(seg, &["http_proxy", "service_proxy", "trpc"]))
                && n >= 1 =>
        {
            hit(
                "CWE-918",
                SSRF,
                "Tainted URL reaches tRPC-C++ HttpServiceProxy.",
                SinkArgScope::Index(0),
            )
        }
        "get_connection" if lower_has(seg, &["ws", "websocket", "wspp", "endpoint"]) && n >= 1 => {
            hit(
                "CWE-918",
                SSRF,
                "Tainted WebSocket URI reaches WebSocket++ get_connection.",
                SinkArgScope::Index(0),
            )
        }
        "createInputStream" if lower_has(seg, &["url", "juce"]) => hit(
            "CWE-918",
            SSRF,
            "Tainted JUCE URL opened via createInputStream.",
            SinkArgScope::Receiver,
        ),
        "setHtml" if webview_recv && n >= 1 => hit(
            "CWE-79",
            XSS,
            "Tainted HTML rendered in QtWebEngine setHtml.",
            SinkArgScope::Index(0),
        ),
        "runJavaScript" if webview_recv && n >= 1 => hit(
            "CWE-94",
            CODE,
            "Tainted script executed in QtWebEngine runJavaScript.",
            SinkArgScope::Index(0),
        ),
        "setUrl" | "load" if webview_recv && n >= 1 => hit(
            "CWE-918",
            SSRF,
            "Tainted URL loaded in QtWebEngine.",
            SinkArgScope::Index(0),
        ),
        "LoadURL" if lower_has(seg, &["frame", "browser", "cef"]) && n >= 1 => hit(
            "CWE-918",
            SSRF,
            "Tainted URL loaded in CEF CefFrame::LoadURL.",
            SinkArgScope::Index(0),
        ),
        "ExecuteJavaScript" if lower_has(seg, &["frame", "browser", "cef"]) && n >= 1 => hit(
            "CWE-94",
            CODE,
            "Tainted JavaScript executed in CEF ExecuteJavaScript.",
            SinkArgScope::Index(0),
        ),
        "RunScript" if lower_has(seg, &["web", "view", "wx"]) && n >= 1 => hit(
            "CWE-94",
            CODE,
            "Tainted JavaScript executed in wxWebView::RunScript.",
            SinkArgScope::Index(0),
        ),
        "command_line" if lower_has(seg, &["ace", "proc_opts", "process_options"]) && n >= 1 => {
            hit(
                "CWE-78",
                CMD,
                "Tainted command line reaches ACE_Process_Options.",
                SinkArgScope::All,
            )
        }
        // POCO::XML XXE, XPath-like node path, and file parse
        "setFeature"
            if arg_has(
                args,
                raw_args,
                0,
                &["external_general_entities", "external_parameter_entities"],
            ) && arg_has(args, raw_args, 1, &["true"]) =>
        {
            hit(
                "CWE-611",
                "otto.verifier.cpp.xxe",
                "POCO::XML external entity feature enabled.",
                SinkArgScope::Unconditional,
            )
        }
        "getNodeByPath" | "getNodeByPathNS" if n >= 1 => hit(
            "CWE-643",
            "otto.verifier.cpp.xpath-injection",
            "Tainted node path reaches POCO::XML getNodeByPath.",
            SinkArgScope::Index(0),
        ),
        "parse" if lower_has(seg, &["dom_parser", "sax_parser", "poco_parser"]) && n >= 1 => hit(
            "CWE-22",
            PATH,
            "Tainted file URI reaches POCO::XML parser.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}

/// C++ ORM, embedded storage, unsafe deserialization, XML/XQuery, and QtCrypto sinks:
/// QxOrm, hiberlite, Apache Arrow C++, RocksDB C++, LevelDB C++, Boost.Serialization,
/// cereal, toml++, libxml++, QtXmlPatterns (QXmlQuery), QtCrypto (QCryptographicHash).
fn match_cpp_db_ser_xml_crypto(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SQL: &str = "otto.verifier.cpp.sql-injection";
    const PATH: &str = "otto.verifier.cpp.path-traversal";
    const DESER: &str = "otto.verifier.cpp.deserialization";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    let n = arg_count(args, raw_args);
    if n == 0 {
        return None;
    }

    match f {
        "qx::QxSqlQuery" => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches QxOrm QxSqlQuery.",
                SinkArgScope::Index(0),
            );
        }
        "hiberlite::Database" => {
            return hit(
                "CWE-22",
                PATH,
                "Tainted database path reaches hiberlite::Database.",
                SinkArgScope::Index(0),
            );
        }
        "boost::archive::text_iarchive"
        | "boost::archive::binary_iarchive"
        | "boost::archive::xml_iarchive"
        | "boost::archive::polymorphic_iarchive"
        | "cereal::BinaryInputArchive"
        | "cereal::PortableBinaryInputArchive"
        | "cereal::XMLInputArchive"
        | "cereal::JSONInputArchive" => {
            return hit(
                "CWE-502",
                DESER,
                "Untrusted stream deserialized via Boost.Serialization or cereal input archive.",
                SinkArgScope::Index(0),
            );
        }
        "QCryptographicHash" if arg_has(args, raw_args, 0, &["::md4", "::md5", "::sha1"]) => {
            return hit(
                "CWE-328",
                "otto.verifier.cpp.weak-hash",
                "Weak cryptographic hash (MD4/MD5/SHA-1) used in QCryptographicHash.",
                SinkArgScope::Unconditional,
            );
        }
        _ => {}
    }

    // Qualified namespace/static APIs
    if recv == "qx::dao" && matches!(m, "call_query" | "execute_query") {
        return hit(
            "CWE-89",
            SQL,
            "Tainted SQL reaches QxOrm qx::dao query execution.",
            SinkArgScope::Index(0),
        );
    }
    if matches!(
        recv,
        "arrow::io::ReadableFile" | "arrow::io::FileOutputStream" | "arrow::io::MemoryMappedFile"
    ) && m == "Open"
    {
        return hit(
            "CWE-22",
            PATH,
            "Tainted file path reaches Apache Arrow C++ I/O.",
            SinkArgScope::Index(0),
        );
    }
    if (recv == "rocksdb::DB" && matches!(m, "Open" | "OpenForReadOnly"))
        || (recv == "leveldb::DB" && m == "Open")
    {
        return hit(
            "CWE-22",
            PATH,
            "Tainted directory path reaches RocksDB/LevelDB C++ DB::Open.",
            SinkArgScope::Index(1),
        );
    }
    if (recv == "rocksdb" || recv == "leveldb") && matches!(m, "DestroyDB" | "RepairDB") {
        return hit(
            "CWE-22",
            PATH,
            "Tainted directory path reaches RocksDB/LevelDB C++ DestroyDB/RepairDB.",
            SinkArgScope::Index(0),
        );
    }
    if recv == "toml" && m == "parse_file" {
        return hit(
            "CWE-22",
            PATH,
            "Tainted file path reaches toml++ parse_file.",
            SinkArgScope::Index(0),
        );
    }
    if recv == "QCryptographicHash"
        && m == "hash"
        && arg_has(args, raw_args, 1, &["::md4", "::md5", "::sha1"])
    {
        return hit(
            "CWE-328",
            "otto.verifier.cpp.weak-hash",
            "Weak cryptographic hash (MD4/MD5/SHA-1) used in QCryptographicHash::hash.",
            SinkArgScope::Unconditional,
        );
    }

    match m {
        "dbExecQuery" => hit(
            "CWE-89",
            SQL,
            "Tainted SQL reaches hiberlite dbExecQuery.",
            SinkArgScope::Index(0),
        ),
        "open" if lower_has(seg, &["hiberlite"]) => hit(
            "CWE-22",
            PATH,
            "Tainted database path reaches hiberlite::Database::open.",
            SinkArgScope::Index(0),
        ),
        // libxml++ XXE, file parse, and XPath
        "set_substitute_entities" if arg_has(args, raw_args, 0, &["true", "1"]) => hit(
            "CWE-611",
            "otto.verifier.cpp.xxe",
            "libxml++ parser configured to substitute external entities.",
            SinkArgScope::Unconditional,
        ),
        "parse_file" if lower_has(seg, &["xmlpp", "dom_parser", "sax_parser", "xml_parser"]) => {
            hit(
                "CWE-22",
                PATH,
                "Tainted file path reaches libxml++ parse_file.",
                SinkArgScope::Index(0),
            )
        }
        "find" if lower_has(seg, &["xmlpp", "xml_node", "root_node"]) => hit(
            "CWE-643",
            "otto.verifier.cpp.xpath-injection",
            "Tainted XPath expression reaches libxml++ Node::find.",
            SinkArgScope::Index(0),
        ),
        // QtXmlPatterns QXmlQuery::setQuery
        "setQuery" if lower_has(seg, &["xml", "xquery", "qxml", "query"]) => hit(
            "CWE-643",
            "otto.verifier.cpp.xpath-injection",
            "Tainted XQuery/XPath expression reaches QXmlQuery::setQuery.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}

/// C++ scripting/expression evaluators, archives, dynamic loaders, and scientific I/O:
/// QtScript/QJSEngine, ExprTk, muParser, QuickJSpp, Boost.PropertyTree, miniz-cpp,
/// libzippp, Boost.DLL, dlib, HDF5 C++.
fn match_cpp_script_fs_arch(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const CODE: &str = "otto.verifier.cpp.code-injection";
    const PATH: &str = "otto.verifier.cpp.path-traversal";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    if arg_count(args, raw_args) == 0 {
        return None;
    }

    if matches!(
        f,
        "miniz_cpp::zip_file"
            | "libzippp::ZipArchive"
            | "boost::dll::shared_library"
            | "H5::H5File"
    ) {
        return hit(
            "CWE-22",
            PATH,
            "Tainted path reaches miniz-cpp/libzippp/Boost.DLL/HDF5 C++.",
            SinkArgScope::Index(0),
        );
    }

    // Boost.PropertyTree file readers/writers
    if (recv.contains("property_tree") || matches!(recv, "pt" | "ptree"))
        && matches!(
            m,
            "read_xml"
                | "read_json"
                | "read_ini"
                | "read_info"
                | "write_xml"
                | "write_json"
                | "write_ini"
                | "write_info"
        )
    {
        return hit(
            "CWE-22",
            PATH,
            "Tainted path reaches Boost.PropertyTree file I/O.",
            SinkArgScope::Index(0),
        );
    }

    // Boost.DLL & dlib qualified functions
    if recv.contains("dll") && matches!(m, "import_symbol" | "import_alias") {
        return hit(
            "CWE-22",
            PATH,
            "Tainted library path reaches Boost.DLL import.",
            SinkArgScope::Index(0),
        );
    }
    if recv == "dlib" && m == "deserialize" {
        return hit(
            "CWE-502",
            "otto.verifier.cpp.deserialization",
            "Untrusted data deserialized via dlib::deserialize.",
            SinkArgScope::Index(0),
        );
    }
    if recv == "dlib" && matches!(m, "load_image" | "save_png" | "save_jpeg" | "load_bmp") {
        return hit(
            "CWE-22",
            PATH,
            "Tainted image path reaches dlib file I/O.",
            SinkArgScope::Index(1),
        );
    }

    match m {
        "evaluate" if lower_has(seg, &["js", "script", "engine", "qjse"]) => hit(
            "CWE-94",
            CODE,
            "Tainted script reaches QJSEngine/QScriptEngine evaluate.",
            SinkArgScope::Index(0),
        ),
        "compile" if recv.contains("exprtk") || lower_has(seg, &["exprtk", "expr_parser"]) => hit(
            "CWE-94",
            CODE,
            "Tainted expression reaches ExprTk parser::compile.",
            SinkArgScope::Index(0),
        ),
        "SetExpr" if lower_has(seg, &["mu", "muparser", "parser", "expr"]) => hit(
            "CWE-94",
            CODE,
            "Tainted expression reaches muParser SetExpr.",
            SinkArgScope::Index(0),
        ),
        "eval" if recv.starts_with("qjs::") || lower_has(seg, &["qjs", "js_ctx", "js_context"]) => {
            hit(
                "CWE-94",
                CODE,
                "Tainted JavaScript reaches QuickJSpp eval.",
                SinkArgScope::Index(0),
            )
        }
        "evalFile"
            if recv.starts_with("qjs::") || lower_has(seg, &["qjs", "js_ctx", "js_context"]) =>
        {
            hit(
                "CWE-22",
                PATH,
                "Tainted script path reaches QuickJSpp evalFile.",
                SinkArgScope::Index(0),
            )
        }
        "extractall" | "extract" if lower_has(seg, &["zip", "archive", "miniz"]) => hit(
            "CWE-22",
            PATH,
            "Tainted destination path reaches miniz-cpp archive extraction.",
            SinkArgScope::Index(0),
        ),
        "addFile" if lower_has(seg, &["zip", "zf", "archive"]) => hit(
            "CWE-22",
            PATH,
            "Tainted entry or source path reaches libzippp ZipArchive::addFile.",
            SinkArgScope::FirstN(2),
        ),
        "load" if recv.contains("dll") || lower_has(seg, &["shared_lib", "dll", "shlib"]) => hit(
            "CWE-22",
            PATH,
            "Tainted library path reaches Boost.DLL shared_library::load.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}
