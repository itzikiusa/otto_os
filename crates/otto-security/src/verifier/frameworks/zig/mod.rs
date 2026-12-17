//! Zig framework & stdlib static verifier (pure, deterministic, zero AI, zero I/O, zero regex).
//!
//! `tree-sitter-zig` is not a dependency, so this module ships a brace/paren-aware statement
//! scanner plus a sound abstract interpreter over Zig statements covering 82 distinct Zig stdlib
//! modules and ecosystem packages/wrappers.

mod analyzer;
mod data_sinks;
mod scanner;
mod sources;
mod system_sinks;
mod web_sinks;

#[cfg(test)]
mod tests;

use super::super::eval::MethodAnalysis;
use super::contains_any;
use analyzer::Analyzer;
use scanner::{split_statements, StmtKind};

/// Every genuine Zig stdlib module and ecosystem package/wrapper modeled in this catalog.
/// Every entry corresponds to active source, sink, safe-exemption, or CWE-typed sanitizer logic.
#[allow(dead_code)]
pub(crate) const CATALOG_FRAMEWORKS: &[&str] = &[
    // Zig stdlib modules (24)
    "std.http.Server",
    "std.http.Client",
    "std.process.Child",
    "std.ChildProcess",
    "std.fs.Dir",
    "std.fs",
    "std.fs.path",
    "std.posix",
    "std.os",
    "std.os.linux",
    "std.os.windows",
    "std.c",
    "std.crypto.hash.Md5",
    "std.crypto.hash.Sha1",
    "std.crypto.tls.Client",
    "std.fmt",
    "std.Uri",
    "std.tar",
    "std.zip",
    "std.net",
    "std.DynLib",
    "std.json",
    "std.builtin",
    "std.mem",
    // Web frameworks, HTTP servers, routers, WebSocket & RPC (22)
    "zap",
    "http.zig",
    "jetzig",
    "zzz",
    "tokamak",
    "apple_pie",
    "zinc",
    "ox",
    "zhttp",
    "routerz",
    "hzzp",
    "zig-network",
    "websocket.zig",
    "zhp",
    "libxev",
    "zig-cgi",
    "zig-grpc",
    "zig-graphql",
    "zwsgi",
    "zig-fetch",
    "zig-curl",
    "zfetch",
    // Databases, ORMs, drivers, cache & NoSQL (16)
    "pg.zig",
    "zqlite",
    "zig-sqlite",
    "myzql",
    "jetquery",
    "fridge",
    "zduckdb",
    "zig-libpq",
    "zig-mysql",
    "zig-odbc",
    "zig-clickhouse",
    "okredis",
    "zig-hiredis",
    "zig-mongo",
    "zig-ldap",
    "lmdb-zig",
    // Templates, HTML, XML, scripting, crypto, archives & sanitizers (20)
    "mustache-zig",
    "zmpl",
    "zine",
    "zig-html",
    "zig-xml",
    "zig-libxml2",
    "ziglua",
    "zig-quickjs",
    "zig-duktape",
    "zig-wasmtime",
    "zig-openssl",
    "zig-mbedtls",
    "zig-libarchive",
    "zig-zlib",
    "zig-libssh2",
    "zig-shlex",
    "zig-uuid",
    "zig-yaml",
    "zig-toml",
];

/// Fast prefilter tokens: any file without one of these provably has no modeled Zig sink.
const SINK_TOKENS: &[&str] = &[
    "@setRuntimeSafety",
    "skip_verification",
    "hash.Md5",
    "hash.Sha1",
    "EVP_md5",
    "EVP_sha1",
    "DES_ecb_encrypt",
    "mbedtls_md5",
    "mbedtls_sha1",
    "mbedtls_des_",
    "mbedtls_arc4_",
    "MD5(",
    "SHA1(",
    "RC4(",
    "system(",
    "popen(",
    "exec",
    "CreateProcessW",
    "ShellExecuteW",
    "libssh2_channel_exec",
    "strcpy(",
    "strcat(",
    "gets(",
    "sprintf(",
    "Child",
    "openFile",
    "readFile",
    "createFile",
    "deleteFile",
    "deleteTree",
    "deleteDir",
    "openDir",
    "makeDir",
    "makePath",
    "readLink",
    "statFile",
    "openIterableDir",
    "writeFile",
    "Absolute(",
    "openZ(",
    "unlinkZ(",
    "renameZ(",
    "symlinkZ(",
    "mkdirZ(",
    "DeleteFileW",
    "CreateFileW",
    "pipeToFileSystem",
    "zip.extract",
    "DynLib.open",
    "archive_read_open_filename",
    "gzopen(",
    "loadFile(",
    "parseFromFile(",
    "parseFile(",
    "loadModuleFromFile(",
    "sendBody",
    "sendFile",
    "serveFile",
    ".file(",
    "redirect",
    "setBody",
    "writeBody",
    "writeHtml",
    "sendHtml",
    "rawHtml",
    "respond(",
    ".body",
    ".html(",
    "writer()",
    ".header(",
    "writeHeaderValue",
    "fetch(",
    ".open(",
    ".request(",
    "setUrl(",
    "curl.get",
    "curl.post",
    "fetch.get",
    "fetch.post",
    "zfetch.",
    "tcpConnectToHost",
    "getAddressList",
    "connectToHost",
    ".connect(",
    ".query(",
    ".row(",
    ".rows(",
    "prepare",
    ".one(",
    "oneAlloc(",
    ".send(",
    "sendAlloc(",
    "executeSql",
    "execRaw",
    "rawSql",
    "rawQuery",
    ".raw(",
    ".execute(",
    "PQexec",
    "PQprepare",
    "mysql_query",
    "mysql_real_query",
    "SQLExecDirect",
    "SQLPrepare",
    "duckdb_query",
    "redisCommand",
    "redisAppendCommand",
    "bson_new_from_json",
    "mongoc_collection_find",
    "ldap_search",
    "xmlRead",
    "xmlXPath",
    "evalXPath",
    ".xpath(",
    "renderText",
    "RenderText",
    "parseText(",
    "doString(",
    "loadString(",
    "doFile(",
    ".eval(",
    "evalScript(",
    "evalString(",
    "duk_eval_string",
];

/// Analyzes a Zig source file: one span per `fn`/`test` body plus one file-level span
/// `(1, total_lines)` for top-level declarations (the smallest enclosing span wins).
pub(crate) fn analyze_zig_framework_source(source: &str) -> Vec<((u64, u64), MethodAnalysis)> {
    let total_lines = source.lines().count().max(1) as u64;
    let (stmts, balanced) = split_statements(source);
    let mut an = Analyzer::new();
    for stmt in &stmts {
        match stmt.kind {
            StmtKind::Open => an.open_block(stmt),
            StmtKind::Close => an.close_block(stmt),
            StmtKind::Simple => an.simple(stmt),
        }
    }
    while an.ctxs.len() > 1 {
        let ctx = an.ctxs.pop().expect("checked length");
        let mut analysis = ctx.analysis;
        analysis.incomplete = true;
        an.results.push(((ctx.start, total_lines), analysis));
    }
    let root = an.ctxs.pop().expect("root ctx");
    let mut results = an.results;
    let mut file_analysis = root.analysis;
    if !balanced {
        file_analysis.incomplete = true;
        for (_, a) in results.iter_mut() {
            a.incomplete = true;
        }
    }
    results.push(((1, total_lines), file_analysis));
    results
}

/// Cheap prefilter: false means the Zig source provably contains no modeled sink token.
pub(crate) fn might_contain_zig_sink(src: &str) -> bool {
    contains_any(src, SINK_TOKENS)
}
