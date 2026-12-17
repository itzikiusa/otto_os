//! Process, C interop, filesystem, archive, dynamic library, script engine, and crypto sinks for Zig.

use super::analyzer::{is_c_recv, Mk, Sel, ZigSink};
use super::scanner::CallSite;

/// Matches std.process.Child, std.posix/os/linux/windows, std.c, std.fs, std.tar/zip, std.DynLib,
/// xev.File, zig-libarchive, zig-zlib, zig-libssh2, ziglua, zig-quickjs, zig-duktape,
/// zig-wasmtime, zig-yaml, zig-toml, zig-openssl, and zig-mbedtls sinks.
pub(super) fn match_system_sink(
    site: &CallSite,
    callee: &str,
    recv: &str,
    method: &str,
    mk: &Mk<'_>,
) -> Option<ZigSink> {
    const CMD: &str = "otto.verifier.zig.command-injection";
    const BOF: &str = "otto.verifier.zig.buffer-overflow";
    const PATH: &str = "otto.verifier.zig.path-traversal";
    const CODE: &str = "otto.verifier.zig.code-injection";
    const HASH: &str = "otto.verifier.zig.weak-hash";
    const CIPHER: &str = "otto.verifier.zig.weak-cipher";
    let child = recv.ends_with("Child") || recv.ends_with("ChildProcess");
    let lower = recv.to_ascii_lowercase();
    match method {
        "init" if child => mk(
            "CWE-78",
            CMD,
            "Tainted argv reaches std.process.Child.init.",
            Sel::Index(0),
            true,
        ),
        "run" | "exec" | "execWait" if child => mk(
            "CWE-78",
            CMD,
            "Tainted argv reaches std.process.Child.run.",
            Sel::Field("argv"),
            true,
        ),
        "system" | "popen" if is_c_recv(recv) => mk(
            "CWE-78",
            CMD,
            "Dynamic argument reaches C system()/popen() shell execution.",
            Sel::Index(0),
            true,
        ),
        "execve" | "execvpe" | "execvp" | "execvpeZ" | "execveZ" | "execl" | "execlp"
            if is_c_recv(recv)
                || recv.ends_with("posix")
                || recv.ends_with("os")
                || recv.ends_with("linux") =>
        {
            mk(
                "CWE-78",
                CMD,
                "Tainted program/argv reaches exec*.",
                Sel::All,
                true,
            )
        }
        "CreateProcessW" | "ShellExecuteW" if is_c_recv(recv) || recv.ends_with("windows") => mk(
            "CWE-78",
            CMD,
            "Tainted command reaches std.os.windows process execution.",
            Sel::All,
            true,
        ),
        "libssh2_channel_exec" => mk(
            "CWE-78",
            CMD,
            "Tainted command reaches zig-libssh2 libssh2_channel_exec.",
            Sel::Index(1),
            true,
        ),
        "strcpy" | "strcat" if is_c_recv(recv) => mk(
            "CWE-120",
            BOF,
            "Tainted source copied without bounds via C strcpy/strcat.",
            Sel::Index(1),
            true,
        ),
        "gets" if is_c_recv(recv) => mk(
            "CWE-120",
            BOF,
            "C gets() performs an unbounded read.",
            Sel::Unconditional,
            true,
        ),
        "sprintf" if is_c_recv(recv) => mk(
            "CWE-120",
            BOF,
            "Tainted value formatted without bounds via C sprintf.",
            Sel::All,
            true,
        ),
        // Embedded scripting engines (ziglua, zig-quickjs, zig-duktape).
        "doString" | "loadString" if lower.contains("lua") => mk(
            "CWE-94",
            CODE,
            "Tainted Lua code reaches ziglua doString/loadString.",
            Sel::Index(0),
            true,
        ),
        "doFile" if lower.contains("lua") => mk(
            "CWE-22",
            PATH,
            "Tainted path reaches ziglua doFile.",
            Sel::Index(0),
            true,
        ),
        "eval" | "evalScript" if lower.contains("qjs") || lower.contains("quickjs") => mk(
            "CWE-94",
            CODE,
            "Tainted JavaScript reaches zig-quickjs eval.",
            Sel::Index(0),
            true,
        ),
        "evalString" | "duk_eval_string" if lower.contains("duk") || is_c_recv(recv) => {
            let idx = usize::from(method == "duk_eval_string");
            mk(
                "CWE-94",
                CODE,
                "Tainted JavaScript reaches zig-duktape evalString.",
                Sel::Index(idx),
                true,
            )
        }
        // Weak crypto via C bindings (zig-openssl, zig-mbedtls). libsodium is safe (never matched).
        "EVP_md5" | "EVP_sha1" | "MD5" | "SHA1" | "mbedtls_md5" | "mbedtls_sha1" => mk(
            "CWE-328",
            HASH,
            "Weak cryptographic hash (MD5/SHA-1) via C crypto binding.",
            Sel::Unconditional,
            true,
        ),
        "DES_ecb_encrypt" | "RC4" | "mbedtls_des_setkey_enc" | "mbedtls_arc4_setup" => mk(
            "CWE-327",
            CIPHER,
            "Weak cipher (DES/RC4) via C crypto binding.",
            Sel::Unconditional,
            true,
        ),
        // Filesystem, archives, dynamic libraries, and file-loading parsers.
        "readFileAlloc" | "readFileAllocOptions" => mk(
            "CWE-22",
            PATH,
            "Tainted path reaches std.fs.Dir.readFileAlloc.",
            Sel::Index(1),
            true,
        ),
        "writeFile" | "writeFile2" => {
            let sel = if site
                .args
                .first()
                .is_some_and(|a| a.trim_start().starts_with(".{"))
            {
                Sel::Field("sub_path")
            } else {
                Sel::Index(0)
            };
            mk(
                "CWE-22",
                PATH,
                "Tainted path reaches std.fs.Dir.writeFile.",
                sel,
                true,
            )
        }
        "rename" | "symLink" | "renameZ" | "symlinkZ"
            if callee.contains("fs")
                || lower.contains("dir")
                || recv.ends_with("posix")
                || recv.ends_with("os")
                || recv.ends_with("linux") =>
        {
            mk(
                "CWE-22",
                PATH,
                "Tainted path reaches std.fs/posix rename/symLink.",
                Sel::FirstN(2),
                true,
            )
        }
        "openFile"
        | "readFile"
        | "createFile"
        | "deleteFile"
        | "deleteTree"
        | "deleteDir"
        | "openDir"
        | "makeDir"
        | "makePath"
        | "readLink"
        | "statFile"
        | "openIterableDir"
        | "openFileAbsolute"
        | "createFileAbsolute"
        | "deleteFileAbsolute"
        | "openDirAbsolute"
        | "deleteTreeAbsolute"
        | "accessAbsolute"
        | "copyFileAbsolute"
        | "openZ"
        | "unlinkZ"
        | "mkdirZ"
        | "DeleteFileW"
        | "CreateFileW"
        | "archive_read_open_filename"
        | "gzopen" => mk(
            "CWE-22",
            PATH,
            "Tainted path reaches a Zig filesystem/archive API.",
            Sel::Index(usize::from(method == "archive_read_open_filename")),
            true,
        ),
        "loadFile" | "parseFromFile" | "parseFile" | "loadModuleFromFile" => mk(
            "CWE-22",
            PATH,
            "Tainted path reaches a Zig file-loader API.",
            Sel::SqlArg,
            true,
        ),
        "open"
            if recv.ends_with("DynLib") || recv.ends_with("xev.File") || lower.contains("lmdb") =>
        {
            mk(
                "CWE-22",
                PATH,
                "Tainted path reaches DynLib/xev/lmdb open.",
                Sel::Index(0),
                true,
            )
        }
        "pipeToFileSystem" if recv.ends_with("tar") => mk(
            "CWE-22",
            PATH,
            "Untrusted tar archive extracted via std.tar.pipeToFileSystem.",
            Sel::Index(1),
            true,
        ),
        "extract" if recv.ends_with("zip") => mk(
            "CWE-22",
            PATH,
            "Untrusted zip archive extracted via std.zip.extract.",
            Sel::Index(1),
            true,
        ),
        _ => None,
    }
}
