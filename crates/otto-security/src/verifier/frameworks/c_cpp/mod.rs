//! C / C++ framework & library knowledge catalog (pure, deterministic, zero AI, zero I/O).
//!
//! Models 240 distinct real-world C (122) and C++ (118) libraries and frameworks with:
//! - Catalog registries (`catalog.rs`) and fast prefilter tokens (`tokens.rs`)
//! - Untrusted HTTP / CGI / RPC / WebSocket sources (`sources.rs`)
//! - CWE-typed sanitizers and path normalizers (`sanitizers.rs`)
//! - C core/OS/process/memory/filesystem/archive/scripting sinks (`c_libc_io.rs`)
//! - C SQL/KV/NoSQL/LDAP/HTTP-client/SSH/RPC/network sinks (`c_db_net.rs`)
//! - C web servers, XML/XPath/XSLT, and cryptographic library sinks (`c_web_xml_crypto.rs`)
//! - Extended C messaging/DNS/net-FS/embedded-DB/TLS/JWT/media/scripting sinks (`c_extra.rs`)
//! - C++ web frameworks, RPC clients, and template engines (`cpp_web.rs`)
//! - C++ SQL, ORMs, NoSQL, search, and cloud SDKs (`cpp_db_nosql.rs`)
//! - C++ process, filesystem, network, XML/YAML, crypto, scripting, and tool libs (`cpp_sys_net.rs`)
//! - Extended C++ web/GUI/WebView/ORM/deser/XML/crypto/scripting/archive sinks (`cpp_extra.rs`)
//!
//! Calling convention: `func_txt` is the callee text (`system`, `std::system`, `req.url_params.get`,
//! `req->getParameter`, `bp::child`, `QProcess::startDetached`), `mname` its simple name, `args`
//! the evaluated positional arguments, `raw_args` their raw source text (flag/option detection
//! only). Constructors / declarations (`std::ifstream in(path)`, `QFile f(path)`) are passed with
//! the type as `func_txt`. CWE-120/295/327/328/347/918/943/1333/134 hits carry `mask == 0`
//! (never refutable by dataflow sanitizer masks).

mod c_db_net;
mod c_extra;
mod c_libc_io;
mod c_web_xml_crypto;
mod catalog;
mod cpp_db_nosql;
mod cpp_extra;
mod cpp_sys_net;
mod cpp_web;
mod helpers;
mod sanitizers;
mod sources;
mod tokens;

#[cfg(test)]
mod r2_tests;
#[cfg(test)]
mod tests;

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::FrameworkSinkHit;

#[allow(unused_imports)]
pub(crate) use self::catalog::{
    CATALOG_CPP_FRAMEWORKS, CATALOG_CPP_LIBS, CATALOG_C_FRAMEWORKS, CATALOG_C_LIBS,
    CATALOG_FRAMEWORKS,
};
pub(crate) use self::helpers::{free_name, is_numeric_cpp_type, split_callee};
pub(crate) use self::sanitizers::{
    c_sanitizer_input_index, c_sanitizer_mask, is_c_path_normalizer,
};
pub(crate) use self::sources::is_c_source_call;
pub(crate) use self::tokens::{c_sink_lines, might_contain_c_sink};

/// Matches a C / C++ library or framework security sink.
pub(crate) fn match_c_sink(
    func_txt: &str,
    mname: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    let (recv, name) = helpers::split_callee(func_txt);
    let m = if mname.is_empty() {
        name
    } else {
        helpers::strip_template(mname)
    };
    if let Some(free) = helpers::free_name(func_txt) {
        if let Some(h) = c_libc_io::match_c_libc_io(free, args, raw_args)
            .or_else(|| c_db_net::match_c_db_net(free, args, raw_args))
            .or_else(|| c_web_xml_crypto::match_c_web_xml_crypto(free, args, raw_args))
            .or_else(|| c_extra::match_c_extra(free, args, raw_args))
        {
            return Some(h);
        }
    }
    c_extra::match_c_member(recv, m, args, raw_args)
        .or_else(|| cpp_db_nosql::match_cpp_db_nosql(func_txt, recv, m, args, raw_args))
        .or_else(|| cpp_web::match_cpp_web(func_txt, recv, m, args, raw_args))
        .or_else(|| cpp_sys_net::match_cpp_sys_net(func_txt, recv, m, args, raw_args))
        .or_else(|| cpp_extra::match_cpp_extra(func_txt, recv, m, args, raw_args))
}
