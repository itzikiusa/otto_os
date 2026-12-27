//! Rust system-level sinks: process/command execution, filesystem/archive/tempdir paths,
//! embedded scripting & WASM engines, weak cryptographic primitives, and insecure TLS settings.

use crate::verifier::frameworks::{contains_any, FrameworkSinkHit, SinkArgScope};

use super::{cmdi, code, hit, path, root_ident, split_callee, tail_segment, NO_SANITIZER_MASK};

/// Dispatches Rust system, crypto/TLS, process, filesystem/archive, and scripting/WASM sinks.
pub(super) fn match_rust_system_sink(
    f: &str,
    mname: &str,
    args_txt: &[&str],
) -> Option<FrameworkSinkHit> {
    match_rust_crypto_tls_sink(f, mname, args_txt)
        .or_else(|| match_rust_unsafe_memory_sink(f, mname))
        .or_else(|| match_rust_process_fs_sink(f, mname))
        .or_else(|| match_rust_eval_sink(f, mname))
}

/// `transmute::<&Page<'a>, &Page<'static>>`: both types are the same apart from lifetimes, so the
/// bytes are not read as another type.
pub(super) fn changes_only_lifetimes(func_txt: &str) -> bool {
    let Some(types) = func_txt
        .split_once("transmute::<")
        .and_then(|(_, rest)| rest.trim_end().strip_suffix('>'))
    else {
        return false;
    };
    let mut depth = 0i32;
    let comma = types.char_indices().find(|(_, c)| {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            _ => {}
        }
        *c == ',' && depth == 0
    });
    let Some((at, _)) = comma else {
        return false;
    };
    let plain = |ty: &str| {
        let mut out = String::new();
        let mut chars = ty.trim().trim_end_matches(',').chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\'' {
                while chars
                    .next_if(|c| c.is_alphanumeric() || *c == '_')
                    .is_some()
                {}
            } else if !c.is_whitespace() {
                out.push(c);
            }
        }
        out
    };
    plain(&types[..at]) == plain(&types[at + 1..])
}

/// Unsafe memory operations (CWE-119 / CWE-787): `std::mem::transmute` / `transmute_copy` and
/// raw pointer / slice construction (`slice::from_raw_parts`, `ptr::read`, `ptr::copy_nonoverlapping`).
fn match_rust_unsafe_memory_sink(f: &str, mname: &str) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    if matches!(mname, "transmute" | "transmute_copy")
        && (tail == "mem" || recv.is_empty() || recv.ends_with("::mem"))
    {
        return Some(hit(
            "CWE-119",
            NO_SANITIZER_MASK,
            "otto.verifier.rust.unsafe-transmute",
            "Unsafe std::mem::transmute on untrusted/unvalidated input without size guard.",
            Index(0),
        ));
    }
    if (tail == "slice" && matches!(mname, "from_raw_parts" | "from_raw_parts_mut"))
        || (tail == "ptr"
            && matches!(
                mname,
                "read" | "read_unaligned" | "copy_nonoverlapping" | "copy"
            ))
    {
        return Some(hit(
            "CWE-119",
            NO_SANITIZER_MASK,
            "otto.verifier.rust.unsafe-raw-ptr",
            "Unsafe raw pointer dereference or slice construction with tainted input.",
            All,
        ));
    }
    None
}

/// RustCrypto (`md-5`, `sha-1`, `md4`, `ripemd`, `des`, `rc4`, `blowfish`, `rc2`), `openssl`,
/// `ring`, `native-tls`, `reqwest`, and `curl` weak crypto & disabled TLS verification.
fn match_rust_crypto_tls_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Unconditional;
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    let weak_hash = matches!(
        (tail, mname),
        ("md5", "compute")
            | (
                "Md5" | "Md4" | "Ripemd160" | "Ripemd128",
                "new" | "digest" | "default" | "new_with_prefix"
            )
            | (
                "Sha1",
                "new" | "digest" | "default" | "from" | "new_with_prefix"
            )
            | ("MessageDigest", "md5" | "sha1" | "md4" | "ripemd160")
            | ("Context", "new")
    ) && (tail != "Context" || recv.contains("md5"));
    let ring_sha1 = mname == "digest"
        && args_txt
            .first()
            .is_some_and(|a| a.contains("SHA1_FOR_LEGACY_USE_ONLY"));
    if weak_hash || ring_sha1 {
        return Some(hit(
            "CWE-328",
            NO_SANITIZER_MASK,
            "otto.verifier.rust.weak-hash",
            "Weak cryptographic hash (MD5/MD4/SHA-1/RIPEMD) used in Rust.",
            Unconditional,
        ));
    }
    let weak_cipher = matches!(
        (tail, mname),
        (
            "Des" | "TdesEde3" | "TdesEde2" | "Rc4" | "Rc2" | "Blowfish",
            "new" | "new_from_slice"
        ) | (
            "Cipher",
            "des_ecb"
                | "des_cbc"
                | "des_ede3"
                | "des_ede3_cbc"
                | "rc4"
                | "rc2_cbc"
                | "rc2_ecb"
                | "bf_cbc"
                | "bf_ecb"
        )
    );
    if weak_cipher {
        return Some(hit(
            "CWE-327",
            NO_SANITIZER_MASK,
            "otto.verifier.rust.weak-cipher",
            "Broken cipher (DES/3DES/RC4/RC2/Blowfish) used in Rust.",
            Unconditional,
        ));
    }
    // Disabled TLS certificate/hostname verification (`native-tls`, `reqwest`, `curl`, `openssl`).
    let first = args_txt.first().copied().unwrap_or("").trim();
    let tls_bypass = (matches!(
        mname,
        "danger_accept_invalid_certs" | "danger_accept_invalid_hostnames"
    ) && first != "false")
        || (matches!(mname, "ssl_verify_peer" | "ssl_verify_host") && first == "false")
        || (mname == "set_verify" && first.contains("SslVerifyMode::NONE"));
    if tls_bypass {
        return Some(hit(
            "CWE-295",
            NO_SANITIZER_MASK,
            "otto.verifier.rust.insecure-tls",
            "TLS certificate or hostname verification disabled.",
            Unconditional,
        ));
    }
    // `jsonwebtoken` signature verification disabled / dangerous insecure decode (CWE-347).
    if matches!(
        mname,
        "dangerous_insecure_decode" | "insecure_decode" | "insecure_disable_signature_validation"
    ) {
        return Some(hit(
            "CWE-347",
            NO_SANITIZER_MASK,
            "otto.verifier.rust.jwt-unverified",
            "JWT decoded or validated with signature verification disabled.",
            Unconditional,
        ));
    }
    // Hardcoded JWT signing secret (`EncodingKey::from_secret(b"...")`, CWE-798).
    if tail == "EncodingKey" && mname == "from_secret" {
        let secret = first.trim_start_matches("b\"").trim_start_matches('"');
        let is_lit = (first.starts_with("b\"") || first.starts_with('"'))
            && first.ends_with('"')
            && secret.len() > 1;
        let inner = secret.trim_end_matches('"').to_ascii_lowercase();
        let placeholder = inner.is_empty()
            || matches!(
                inner.as_str(),
                "test" | "dummy" | "changeme" | "placeholder"
            )
            || inner.chars().all(|c| matches!(c, '*' | 'x' | '.'));
        if is_lit && !placeholder {
            return Some(hit(
                "CWE-798",
                NO_SANITIZER_MASK,
                "otto.verifier.rust.hardcoded-jwt-secret",
                "Hardcoded JWT signing secret passed to EncodingKey::from_secret.",
                Unconditional,
            ));
        }
    }
    // ReDoS / untrusted regex compilation (`Regex::new`, `RegexBuilder::new`, `RegexSet::new`,
    // `fancy_regex::Regex::new`).
    if matches!(tail, "Regex" | "RegexBuilder" | "RegexSet") && mname == "new" {
        if f.contains("fancy_regex") {
            if let Some(pat) = crate::verifier::frameworks::literal_text(first) {
                if crate::verifier::frameworks::js_ts::has_nested_quantifier_redos(&pat) {
                    return Some(hit(
                        "CWE-1333",
                        NO_SANITIZER_MASK,
                        "otto.verifier.rust.redos",
                        "fancy_regex pattern contains nested quantifiers vulnerable to ReDoS.",
                        Unconditional,
                    ));
                }
            }
        }
        return Some(hit(
            "CWE-1333",
            crate::verifier::eval::CWE_MASK_REGEX,
            "otto.verifier.rust.redos",
            "Untrusted input compiled as a regular expression (ReDoS / regex compilation DoS).",
            SinkArgScope::Index(0),
        ));
    }
    None
}

/// Process execution (`std::process`, `tokio::process`, `async-std`, `async-process`, `smol`,
/// `duct`, `xshell`) and filesystem/archive/tempdir paths (`std::fs`, `tokio::fs`, `async-std`,
/// `smol::fs`, `fs-err`, `camino`, `tempfile`, `zip`, `tar`, `tower-http`, `quick-xml`, `warp`,
/// `tide`, `actix-files`, `rocket::fs`).
fn match_rust_process_fs_sink(f: &str, mname: &str) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index, Receiver};
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    let root = root_ident(f);
    let cmd_msg = "Tainted program or argument reaches Rust process execution.";
    if (tail == "Command" && mname == "new") || f == "duct::cmd" {
        return Some(cmdi(All, cmd_msg));
    }
    let cmd_chain = f.contains("Command::new(") || matches!(root, "cmd" | "command");
    if matches!(mname, "arg" | "args") && cmd_chain && !f.contains("redis") {
        return Some(cmdi(All, cmd_msg));
    }
    // xshell `sh.cmd(program)` / `shell.cmd(program)`.
    if mname == "cmd" && matches!(root, "sh" | "shell" | "xshell") {
        return Some(cmdi(All, "Tainted command reaches xshell Shell::cmd."));
    }
    let fs_msg = "Tainted path reaches Rust filesystem API.";
    if matches!(
        f,
        "warp::fs::file"
            | "warp::fs::dir"
            | "quick_xml::Reader::from_file"
            | "tempfile::tempdir_in"
            | "tempfile::tempfile_in"
    ) || f.contains("Body::from_file")
    {
        return Some(path(Index(0), fs_msg));
    }
    let lower_recv = recv.to_ascii_lowercase();
    // camino `Utf8Path::read_dir_utf8()` / `utf8_path.metadata()`.
    if mname == "read_dir_utf8"
        || (matches!(mname, "metadata" | "symlink_metadata") && lower_recv.contains("utf8"))
    {
        return Some(path(
            Receiver,
            "Tainted Utf8Path reaches camino filesystem API.",
        ));
    }
    // zip & tar archive extraction (`archive.unpack`, `archive.unpack_in`, `archive.extract`).
    // `ZipArchive::by_name` only reads an in-memory archive member and never writes to disk.
    let is_archive_recv = lower_recv == "tar"
        || lower_recv.starts_with("tar_")
        || lower_recv.ends_with("_tar")
        || lower_recv.contains("tar::")
        || contains_any(&lower_recv, &["archive", "zip", "entry"]);
    if matches!(mname, "unpack" | "unpack_in" | "extract") && is_archive_recv {
        return Some(path(
            Index(0),
            "Tainted path reaches zip/tar archive extraction.",
        ));
    }
    let h = match (tail, mname) {
        (
            "fs" | "fs_err",
            "read" | "read_to_string" | "write" | "remove_file" | "remove_dir" | "remove_dir_all"
            | "create_dir" | "create_dir_all" | "read_dir" | "set_permissions" | "metadata"
            | "symlink_metadata" | "try_exists" | "read_link",
        )
        | ("File", "open" | "create" | "create_new")
        | ("NamedFile", "open" | "open_async")
        | ("ServeFile" | "ServeDir", "new")
        | ("NamedTempFile" | "TempDir", "new_in") => path(Index(0), fs_msg),
        (
            "fs" | "fs_err",
            "copy" | "rename" | "hard_link" | "symlink" | "symlink_file" | "symlink_dir"
            | "soft_link",
        ) => path(All, fs_msg),
        (_, "open") if f.contains("OpenOptions") => path(Index(0), fs_msg),
        (_, "tempfile_in") if f.contains("tempfile") => path(Index(0), fs_msg),
        _ => return None,
    };
    Some(h)
}

/// Embedded scripting & WASM evaluation sinks (CWE-94 / CWE-22): `rhai`, `mlua`, `boa_engine`,
/// `deno_core`, `v8`, `rquickjs`, `rune`, `cel-interpreter`, `wasmtime`, `wasmer`.
fn match_rust_eval_sink(f: &str, mname: &str) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    match f {
        "boa_engine::Source::from_bytes" | "boa_engine::Source::from_reader" => {
            return Some(code(
                Index(0),
                "Tainted JavaScript reaches boa_engine Source.",
            ));
        }
        "v8::Script::compile" => {
            return Some(code(
                Index(1),
                "Tainted JavaScript reaches v8::Script::compile.",
            ));
        }
        "rune::Source::new" => {
            return Some(code(Index(1), "Tainted script reaches rune::Source::new."));
        }
        "rune::Source::memory" => {
            return Some(code(
                Index(0),
                "Tainted script reaches rune::Source::memory.",
            ));
        }
        "cel_interpreter::Program::compile" => {
            return Some(code(
                Index(0),
                "Tainted CEL expression reaches cel_interpreter::Program::compile.",
            ));
        }
        "wasmtime::Module::new" | "wasmer::Module::new" => {
            return Some(code(
                Index(1),
                "Tainted WebAssembly module compiled by wasmtime/wasmer.",
            ));
        }
        "wasmtime::Module::from_file" | "wasmer::Module::from_file" => {
            return Some(path(
                Index(1),
                "Tainted module path reaches wasmtime/wasmer Module::from_file.",
            ));
        }
        _ => {}
    }
    let (recv, _) = split_callee(f);
    let root = root_ident(f).to_ascii_lowercase();
    let lower_recv = recv.to_ascii_lowercase();
    // deno_core `js_runtime.execute_script(name, code)`.
    if matches!(mname, "execute_script" | "execute_script_static") {
        return Some(code(
            Index(1),
            "Tainted JavaScript reaches deno_core execute_script.",
        ));
    }
    // rhai `engine.eval` / `eval_expression` / `run` / `eval_with_scope` / `compile`.
    if matches!(
        mname,
        "eval" | "eval_expression" | "run" | "eval_with_scope" | "compile"
    ) && (root.contains("engine") || root.contains("rhai"))
    {
        return Some(code(
            Index(usize::from(mname == "eval_with_scope")),
            "Tainted script evaluated by rhai Engine.",
        ));
    }
    // mlua `lua.load(chunk)` / `lua.exec(chunk)` / `lua.eval(chunk)`.
    if matches!(mname, "load" | "exec" | "eval") && root.contains("lua") {
        return Some(code(Index(0), "Tainted Lua chunk loaded by mlua."));
    }
    // boa_engine & rquickjs `boa_ctx.eval(src)` / `qjs_ctx.eval(src)`.
    let is_js_ctx = lower_recv == "boa"
        || lower_recv.starts_with("boa_")
        || lower_recv.ends_with("_boa")
        || contains_any(
            &lower_recv,
            &["boa_engine", "qjs", "quickjs", "js_ctx", "js_context"],
        );
    if matches!(mname, "eval" | "eval_with_options") && is_js_ctx {
        return Some(code(
            Index(0),
            "Tainted JavaScript evaluated by boa_engine/rquickjs.",
        ));
    }
    None
}
