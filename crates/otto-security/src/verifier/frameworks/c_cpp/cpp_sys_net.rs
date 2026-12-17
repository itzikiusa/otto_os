//! C++ system, process, filesystem, network, XML/JSON/YAML, crypto, scripting, and utility sinks.
//!
//! Covers: C++ stdlib, Boost.Process, Boost.Filesystem, Boost.Asio, QtCore (QProcess/QFile),
//! QtNetwork, Poco::Process, Poco::File, Meta Folly, cpr, CurlPP, IXWebSocket, Xerces-C,
//! pugixml, TinyXML2, RapidXML, RapidJSON (safe), nlohmann/json (safe), yaml-cpp, Crypto++,
//! Botan, sol2, pybind11, ChaiScript, V8 C++, AngelScript, reproc++, tiny-process-library,
//! subprocess.h, fmt, spdlog, OpenCV, LLVM/Clang, and oneTBB (safe).

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{
    any_arg_from_has, arg_count, arg_has, hit, is_cpr_fixed_host_call, is_fixed_host_c_url,
    is_request_ident, last_seg, lower_has, strip_template,
};

/// Dispatcher for C++ process, filesystem, network, XML/YAML, crypto, scripting, and tool sinks.
pub(super) fn match_cpp_sys_net(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_cpp_proc_fs(func_txt, recv, m, args, raw_args)
        .or_else(|| match_cpp_net_xml_crypto(func_txt, recv, m, args, raw_args))
        .or_else(|| match_cpp_script_utils(recv, m, args, raw_args))
}

/// Process execution and filesystem C++ sinks:
/// Boost.Process, std/Boost filesystem, QtCore (QProcess/QFile), Poco::Process/File,
/// Meta Folly, reproc++, tiny-process-library, subprocess.h, OpenCV, spdlog, LLVM/Clang.
fn match_cpp_proc_fs(
    func_txt: &str,
    recv: &str,
    m: &str,
    _args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const CMD: &str = "otto.verifier.cpp.command-injection";
    const PATH: &str = "otto.verifier.cpp.path-traversal";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);

    // Process execution sinks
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
    if (recv == "reproc" && m == "run")
        || (recv == "subprocess" && matches!(m, "Popen" | "call" | "check_output" | "run"))
        || (recv.ends_with("llvm::sys") && matches!(m, "ExecuteAndWait" | "ExecuteNoWait"))
        || matches!(f, "folly::Subprocess")
        || (m == "launch" && recv.ends_with("Process"))
    {
        return hit(
            "CWE-78",
            CMD,
            "Tainted command reaches a C++ process launcher.",
            SinkArgScope::All,
        );
    }
    if matches!(f, "TinyProcessLib::Process") {
        return hit(
            "CWE-78",
            CMD,
            "Tainted command reaches tiny-process-library Process.",
            SinkArgScope::Index(0),
        );
    }
    let proc_recv = recv == "QProcess" || recv == "reproc::process" || lower_has(seg, &["proc"]);
    if proc_recv
        && matches!(
            m,
            "start" | "startDetached" | "execute" | "setProgram" | "setArguments" | "startCommand"
        )
    {
        return hit(
            "CWE-78",
            CMD,
            "Tainted program/arguments reach QProcess/reproc.",
            SinkArgScope::All,
        );
    }

    // Filesystem sinks
    let fs_ns = recv.ends_with("filesystem") || recv == "fs" || recv == "llvm::sys::fs";
    if fs_ns {
        return match m {
            "remove" | "remove_all" | "create_directory" | "create_directories" | "resize_file"
            | "permissions" | "openFileForRead" => hit(
                "CWE-22",
                PATH,
                "Tainted path reaches std/boost/llvm filesystem.",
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
    if matches!(
        f,
        "QFile"
            | "Poco::File"
            | "Poco::FileInputStream"
            | "Poco::FileOutputStream"
            | "rapidxml::file"
            | "cv::FileStorage"
    ) {
        return hit(
            "CWE-22",
            PATH,
            "Tainted path reaches QFile/Poco::File/RapidXML/OpenCV FileStorage.",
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
    if (m == "setFileName" && lower_has(seg, &["file"]))
        || (recv == "folly" && matches!(m, "readFile" | "writeFileAtomic"))
        || (recv == "cv" && matches!(m, "imread" | "imwrite"))
        || (recv.ends_with("MemoryBuffer") && m == "getFile")
    {
        return hit(
            "CWE-22",
            PATH,
            "Tainted path reaches C++ file API.",
            SinkArgScope::Index(0),
        );
    }
    if (recv == "folly" && m == "writeFile")
        || (recv == "spdlog"
            && matches!(
                m,
                "basic_logger_mt" | "rotating_logger_mt" | "daily_logger_mt"
            ))
    {
        return hit(
            "CWE-22",
            PATH,
            "Tainted path reaches folly::writeFile / spdlog file logger.",
            SinkArgScope::Index(1),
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
    None
}

/// Network (QtNetwork, cpr, CurlPP, Boost.Asio, IXWebSocket), XML/YAML (Xerces-C, pugixml,
/// TinyXML2, yaml-cpp), and C++ crypto (Crypto++, Botan) sinks.
fn match_cpp_net_xml_crypto(
    func_txt: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SSRF: &str = "otto.verifier.cpp.ssrf";
    const TLS: &str = "otto.verifier.cpp.tls-verify-disabled";
    let f = strip_template(func_txt.trim());
    let seg = last_seg(recv);
    let n = arg_count(args, raw_args);

    // Network SSRF & TLS verification
    if f == "QNetworkRequest" && n >= 1 && !is_fixed_host_c_url(raw_args.first()) {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches QNetworkRequest.",
            SinkArgScope::Index(0),
        );
    }
    if m == "setUrl"
        && (is_request_ident(seg) || lower_has(seg, &["request", "ws", "websocket"]))
        && n >= 1
        && !is_fixed_host_c_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL assigned to QtNetwork/IXWebSocket request.",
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
        && !is_cpr_fixed_host_call(raw_args)
    {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches cpr HTTP request.",
            SinkArgScope::All,
        );
    }
    if matches!(f, "curlpp::options::Url" | "curlpp::options::Proxy")
        && n >= 1
        && !is_fixed_host_c_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches CurlPP option.",
            SinkArgScope::Index(0),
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
    if (f == "cpr::VerifySsl" || f == "curlpp::options::SslVerifyPeer")
        && arg_has(args, raw_args, 0, &["false", "0"])
    {
        return hit(
            "CWE-295",
            TLS,
            "TLS certificate verification disabled in cpr/CurlPP.",
            SinkArgScope::Unconditional,
        );
    }
    if m == "setPeerVerifyMode" && arg_has(args, raw_args, 0, &["verifynone"]) {
        return hit(
            "CWE-295",
            TLS,
            "TLS certificate verification disabled in QtNetwork QSslConfiguration.",
            SinkArgScope::Unconditional,
        );
    }

    // XML / XPath / YAML sinks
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
    if f == "pugi::xpath_query"
        || matches!(m, "select_nodes" | "select_node" | "select_single_node")
    {
        return hit(
            "CWE-643",
            "otto.verifier.cpp.xpath-injection",
            "Tainted XPath expression reaches pugixml.",
            SinkArgScope::Index(0),
        );
    }
    if (recv == "YAML" && m == "LoadFile")
        || (matches!(m, "load_file" | "save_file" | "LoadFile" | "SaveFile")
            && lower_has(seg, &["xml", "doc", "pugi", "tiny"]))
    {
        return hit(
            "CWE-22",
            "otto.verifier.cpp.path-traversal",
            "Tainted path reaches pugixml/TinyXML2/yaml-cpp file loader.",
            SinkArgScope::Index(0),
        );
    }

    // Crypto++ & Botan weak hash / cipher sinks
    match_cpp_crypto(f, recv, m, args, raw_args)
}

fn match_cpp_crypto(
    f: &str,
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const HASH: &str = "otto.verifier.cpp.weak-hash";
    const CIPHER: &str = "otto.verifier.cpp.weak-cipher";
    let weak_hash = matches!(
        f,
        "CryptoPP::Weak::MD5"
            | "CryptoPP::Weak1::MD5"
            | "Weak::MD5"
            | "CryptoPP::Weak::MD4"
            | "Weak::MD4"
            | "CryptoPP::SHA1"
    ) || ((recv.ends_with("HashFunction") || recv.contains("Botan::HashFunction"))
        && matches!(m, "create" | "create_or_throw")
        && any_arg_from_has(args, raw_args, 0, &["md5", "md4", "sha-1", "sha1"]));
    if weak_hash {
        return hit(
            "CWE-328",
            HASH,
            "Weak cryptographic hash (MD4/MD5/SHA-1) used in Crypto++/Botan.",
            SinkArgScope::Unconditional,
        );
    }
    let weak_cipher = matches!(
        f,
        "CryptoPP::DES"
            | "CryptoPP::DES_EDE2"
            | "CryptoPP::DES_EDE3"
            | "CryptoPP::Weak::ARC4"
            | "Weak::ARC4"
            | "CryptoPP::ECB_Mode"
    ) || ((recv.ends_with("BlockCipher")
        || recv.ends_with("Cipher_Mode")
        || recv.ends_with("StreamCipher"))
        && matches!(m, "create" | "create_or_throw")
        && arg_has(
            args,
            raw_args,
            0,
            &["des", "3des", "rc4", "arc4", "blowfish", "/ecb"],
        ));
    if weak_cipher {
        return hit(
            "CWE-327",
            CIPHER,
            "Broken or risky cipher/mode (DES/3DES/RC4/Blowfish/ECB) used in Crypto++/Botan.",
            SinkArgScope::Unconditional,
        );
    }
    None
}

/// Embedded C++ scripting & formatting sinks: sol2, pybind11, ChaiScript, V8 C++,
/// AngelScript, fmt::runtime.
///
/// Safe exemptions: `RapidJSON` (`Document::Parse`), `nlohmann::json::parse`,
/// `fmt::format` (compile-time checked), and `oneTBB` (`tbb::parallel_for`) return `None`.
fn match_cpp_script_utils(
    recv: &str,
    m: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const CODE: &str = "otto.verifier.cpp.code-injection";
    const PATH: &str = "otto.verifier.cpp.path-traversal";
    let seg = last_seg(recv);
    if arg_count(args, raw_args) == 0 {
        return None;
    }
    match m {
        // sol2
        "script" | "safe_script" | "do_string" | "load" if lower_has(seg, &["lua", "sol"]) => hit(
            "CWE-94",
            CODE,
            "Tainted Lua code reaches sol2 execution.",
            SinkArgScope::Index(0),
        ),
        "script_file" | "do_file" | "load_file" if lower_has(seg, &["lua", "sol"]) => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches sol2 file loader.",
            SinkArgScope::Index(0),
        ),
        // pybind11
        "exec" | "eval" if matches!(recv, "py" | "pybind11") => hit(
            "CWE-94",
            CODE,
            "Tainted Python code reaches pybind11 exec/eval.",
            SinkArgScope::Index(0),
        ),
        "eval_file" if matches!(recv, "py" | "pybind11") => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches pybind11 eval_file.",
            SinkArgScope::Index(0),
        ),
        // ChaiScript
        "eval" | "eval_string" if lower_has(seg, &["chai"]) => hit(
            "CWE-94",
            CODE,
            "Tainted script reaches ChaiScript eval.",
            SinkArgScope::Index(0),
        ),
        "eval_file" | "use" if lower_has(seg, &["chai"]) => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches ChaiScript file loader.",
            SinkArgScope::Index(0),
        ),
        // V8 C++
        "Compile" | "CompileUnboundScript"
            if recv.ends_with("Script") || recv.ends_with("ScriptCompiler") =>
        {
            hit(
                "CWE-94",
                CODE,
                "Tainted JavaScript reaches V8 C++ Script::Compile.",
                SinkArgScope::Index(1),
            )
        }
        // AngelScript
        "AddSectionFromMemory" | "AddScriptSection" => hit(
            "CWE-94",
            CODE,
            "Tainted script reaches AngelScript builder/module.",
            SinkArgScope::Index(1),
        ),
        "AddSectionFromFile" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches AngelScript AddSectionFromFile.",
            SinkArgScope::Index(0),
        ),
        // fmt::runtime (dynamic format string; regular fmt::format is compile-time safe)
        "runtime" if recv == "fmt" => hit(
            "CWE-134",
            "otto.verifier.cpp.format-string",
            "Tainted dynamic format string passed to fmt::runtime.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}
