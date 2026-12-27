//! Process, C interop, filesystem, archive, dynamic library, script engine, and crypto sinks for Zig.

use super::analyzer::{is_c_recv, Mk, Sel, ZigSink};
use super::scanner::{field_value, split_args, CallSite};

/// True when a Zig argv slice literal (`&.{ "echo", user }` or `&[_][]const u8{ "/usr/bin/wc", "-l", user }`)
/// starts with a fixed program that does NOT execute its arguments (no shell invocation).
fn is_safe_fixed_zig_argv(raw: Option<&str>) -> bool {
    let Some(raw) = raw else {
        return false;
    };
    let trimmed = raw.trim();
    let Some(open) = trimmed.find('{') else {
        return false;
    };
    let Some(close) = trimmed.rfind('}') else {
        return false;
    };
    if close <= open {
        return false;
    }
    let items = split_args(&trimmed[open + 1..close]);
    let Some(first) = items.first() else {
        return false;
    };
    let Some(prog) = crate::verifier::frameworks::literal_text(first) else {
        return false;
    };
    !crate::verifier::frameworks::runs_its_arguments(&prog)
}

const CMD: &str = "otto.verifier.zig.command-injection";
const BOF: &str = "otto.verifier.zig.buffer-overflow";
const PATH: &str = "otto.verifier.zig.path-traversal";
const CODE: &str = "otto.verifier.zig.code-injection";
const HASH: &str = "otto.verifier.zig.weak-hash";
const CIPHER: &str = "otto.verifier.zig.weak-cipher";
const TLS: &str = "otto.verifier.zig.tls-skip-verify";

/// Matches std.process.Child, std.Build, std.posix/os/linux/windows/wasi, std.c, std.fs,
/// std.tar/zip, std.DynLib, xev.File, archives/media/FFI/SSH, scripting engines, and C crypto.
pub(super) fn match_system_sink(
    site: &CallSite,
    callee: &str,
    recv: &str,
    method: &str,
    mk: &Mk<'_>,
) -> Option<ZigSink> {
    let child = recv.ends_with("Child") || recv.ends_with("ChildProcess");
    let lower = recv.to_ascii_lowercase();
    match method {
        "init" if child => {
            let safe_prog = is_safe_fixed_zig_argv(site.args.first().map(String::as_str));
            mk(
                "CWE-78",
                CMD,
                "Tainted argv reaches std.process.Child.init.",
                Sel::Index(0),
                !safe_prog,
            )
        }
        "run" | "exec" | "execWait" if child => {
            let joined = site.args.join(", ");
            let safe_prog = is_safe_fixed_zig_argv(field_value(&joined, "argv"));
            mk(
                "CWE-78",
                CMD,
                "Tainted argv reaches std.process.Child.run.",
                Sel::Field("argv"),
                !safe_prog,
            )
        }
        "addSystemCommand" | "runAllowFail" | "run"
            if matches!(lower.as_str(), "b" | "builder") =>
        {
            mk(
                "CWE-78",
                CMD,
                "Tainted argv reaches std.Build command execution.",
                Sel::Index(0),
                true,
            )
        }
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
        "libssh2_channel_exec" | "ssh_channel_request_exec" => mk(
            "CWE-78",
            CMD,
            "Tainted command reaches zig-libssh/zig-libssh2 channel exec.",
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
        _ => match_system_script_crypto(site, &lower, recv, method, mk)
            .or_else(|| match_system_fs_archive(site, callee, &lower, recv, method, mk)),
    }
}

/// Embedded scripting engines (ziglua, zig-quickjs, zig-duktape, zig-tcl, zig-python, zig-mruby)
/// and C crypto/TLS/JWT bindings (zig-openssl, zig-mbedtls, zig-wolfssl, zig-gnutls, zig-libgcrypt, zig-jwt).
fn match_system_script_crypto(
    site: &CallSite,
    lower: &str,
    recv: &str,
    method: &str,
    mk: &Mk<'_>,
) -> Option<ZigSink> {
    let args_lower = site.args.join(",").to_ascii_lowercase();
    match method {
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
        "Tcl_Eval" | "Tcl_EvalEx" => mk(
            "CWE-94",
            CODE,
            "Tainted script reaches zig-tcl Tcl_Eval.",
            Sel::Index(1),
            true,
        ),
        "PyRun_SimpleString" | "PyRun_String" => mk(
            "CWE-94",
            CODE,
            "Tainted Python code reaches zig-python PyRun_SimpleString/PyRun_String.",
            Sel::Index(0),
            true,
        ),
        "mrb_load_string" => mk(
            "CWE-94",
            CODE,
            "Tainted Ruby code reaches zig-mruby mrb_load_string.",
            Sel::Index(1),
            true,
        ),
        "EVP_md5" | "EVP_sha1" | "MD5" | "SHA1" | "mbedtls_md5" | "mbedtls_sha1" | "wc_InitMd5"
        | "wc_InitSha" => mk(
            "CWE-328",
            HASH,
            "Weak cryptographic hash (MD5/SHA-1) via C crypto binding.",
            Sel::Unconditional,
            true,
        ),
        "gnutls_hash_fast" | "gcry_md_open"
            if args_lower.contains("md5") || args_lower.contains("sha1") =>
        {
            mk(
                "CWE-328",
                HASH,
                "Weak cryptographic hash (MD5/SHA-1) via zig-gnutls/zig-libgcrypt.",
                Sel::Unconditional,
                true,
            )
        }
        "DES_ecb_encrypt"
        | "RC4"
        | "mbedtls_des_setkey_enc"
        | "mbedtls_arc4_setup"
        | "wc_Des_SetKey" => mk(
            "CWE-327",
            CIPHER,
            "Weak cipher (DES/RC4) via C crypto binding.",
            Sel::Unconditional,
            true,
        ),
        "wolfSSL_CTX_set_verify"
            if site
                .args
                .get(1)
                .is_some_and(|a| a.contains("SSL_VERIFY_NONE")) =>
        {
            mk(
                "CWE-295",
                TLS,
                "zig-wolfssl SSL_VERIFY_NONE disables TLS certificate verification.",
                Sel::Unconditional,
                true,
            )
        }
        "jwt_set_alg" if site.args.get(1).is_some_and(|a| a.contains("JWT_ALG_NONE")) => mk(
            "CWE-327",
            CIPHER,
            "zig-jwt JWT_ALG_NONE disables JWT signature verification.",
            Sel::Unconditional,
            true,
        ),
        _ => None,
    }
}

/// Filesystem, WASI, archive, media, dynamic library, and file-loading parsers.
fn match_system_fs_archive(
    site: &CallSite,
    callee: &str,
    lower: &str,
    recv: &str,
    method: &str,
    mk: &Mk<'_>,
) -> Option<ZigSink> {
    match method {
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
        "path_open"
        | "path_unlink_file"
        | "path_create_directory"
        | "path_rename"
        | "path_symlink"
            if recv.ends_with("wasi") =>
        {
            mk(
                "CWE-22",
                PATH,
                "Tainted path reaches std.os.wasi path syscall.",
                Sel::All,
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
        | "dlopen"
        | "gzopen"
        | "zip_open"
        | "BZ2_bzopen"
        | "xsltParseStylesheetFile" => mk(
            "CWE-22",
            PATH,
            "Tainted path reaches a Zig filesystem/archive/library API.",
            Sel::Index(0),
            true,
        ),
        "archive_read_open_filename"
        | "avformat_open_input"
        | "magic_file"
        | "rocksdb_open"
        | "leveldb_open" => mk(
            "CWE-22",
            PATH,
            "Tainted path reaches C archive/media/storage open.",
            Sel::Index(1),
            true,
        ),
        "downloadFile" | "getObjectToFile" if lower.contains("s3") || lower.contains("aws") => mk(
            "CWE-22",
            PATH,
            "Tainted destination path reaches zig-aws S3 file download.",
            Sel::All,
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
            if recv.ends_with("DynLib")
                || recv.ends_with("xev.File")
                || lower.contains("lmdb")
                || lower.contains("rocksdb")
                || lower.contains("leveldb") =>
        {
            mk(
                "CWE-22",
                PATH,
                "Tainted path reaches DynLib/xev/KV-store open.",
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
