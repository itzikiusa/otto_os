//! C core OS, process, memory, filesystem, archive, scripting, and system sinks.
//!
//! Covers: POSIX/glibc/libc, Win32 API, libuv, GLib/GIO, APR, libarchive, zlib, minizip,
//! libzip, libtar, Lua C API, QuickJS C API, Duktape, Python C API, mruby, GNU Guile,
//! libffi, libpam, libcap, systemd sd-bus, PCRE/PCRE2, Jansson (file I/O vs safe JSON),
//! cJSON (safe JSON exemption), and libyaml (safe event parser exemption).

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{arg_count, format_has_string_conversion, has_unbounded_scan, hit};

/// Dispatcher for C core/libc/OS/archive/scripting free-function sinks.
pub(super) fn match_c_libc_io(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_c_proc_mem(name, raw_args)
        .or_else(|| match_c_fs_archives(name, args, raw_args))
        .or_else(|| match_c_scripting_sys(name))
}

/// POSIX / glibc / Win32 / libuv / GLib / APR process execution and unbounded memory sinks.
fn match_c_proc_mem(name: &str, raw_args: &[&str]) -> Option<FrameworkSinkHit> {
    const CMD: &str = "otto.verifier.c.command-injection";
    const BOF: &str = "otto.verifier.c.buffer-overflow";
    match name {
        "system" | "_wsystem" | "popen" | "_popen" | "_wpopen" => hit(
            "CWE-78",
            CMD,
            "Tainted command string reaches a shell (system/popen).",
            SinkArgScope::Index(0),
        ),
        "execl" | "execlp" | "execle" | "execv" | "execvp" | "execve" | "execvpe" | "_execl"
        | "_execlp" | "_execle" | "_execv" | "_execvp" | "_execve" | "_wexecl" | "_wexeclp"
        | "_wexecle" | "_wexecv" | "_wexecvp" | "_wexecve" | "_spawnl" | "_spawnlp" | "_spawnv"
        | "_spawnvp" | "_wspawnl" | "_wspawnlp" | "_wspawnv" | "_wspawnvp" | "posix_spawn"
        | "posix_spawnp" | "ShellExecuteA" | "ShellExecuteW" | "ShellExecute"
        | "ShellExecuteExA" | "ShellExecuteExW" | "WinExec" => hit(
            "CWE-78",
            CMD,
            "Tainted program/argument reaches exec*/posix_spawn/ShellExecute.",
            SinkArgScope::All,
        ),
        "CreateProcessA" | "CreateProcessW" | "CreateProcess" => hit(
            "CWE-78",
            CMD,
            "Tainted command line reaches CreateProcess.",
            SinkArgScope::FirstN(2),
        ),
        "uv_spawn" => hit(
            "CWE-78",
            CMD,
            "Tainted process options reach libuv uv_spawn.",
            SinkArgScope::All,
        ),
        "g_spawn_command_line_sync" | "g_spawn_command_line_async" => hit(
            "CWE-78",
            CMD,
            "Tainted command line reaches GLib g_spawn_command_line_*.",
            SinkArgScope::Index(0),
        ),
        "g_spawn_sync" | "g_spawn_async" | "g_spawn_async_with_pipes" => hit(
            "CWE-78",
            CMD,
            "Tainted argv reaches GLib g_spawn_*.",
            SinkArgScope::All,
        ),
        "apr_proc_create" => hit(
            "CWE-78",
            CMD,
            "Tainted program/arguments reach APR apr_proc_create.",
            SinkArgScope::All,
        ),
        "gets" | "_getws" => hit(
            "CWE-120",
            BOF,
            "gets() performs an unbounded read into a fixed buffer.",
            SinkArgScope::Unconditional,
        ),
        "strcpy" | "wcscpy" | "stpcpy" | "_mbscpy" | "lstrcpyA" | "lstrcpyW" | "strcat"
        | "wcscat" | "_mbscat" | "lstrcatA" | "lstrcatW" => hit(
            "CWE-120",
            BOF,
            "Tainted source copied without bounds (strcpy/strcat).",
            SinkArgScope::Index(1),
        ),
        "sprintf" | "vsprintf" | "wsprintfA" | "wsprintfW" => {
            if format_has_string_conversion(raw_args.get(1)) == Some(false) {
                return None;
            }
            hit(
                "CWE-120",
                BOF,
                "Tainted value formatted without bounds (sprintf/vsprintf).",
                SinkArgScope::All,
            )
        }
        "scanf" | "wscanf" if has_unbounded_scan(raw_args.first()) => hit(
            "CWE-120",
            BOF,
            "scanf with width-less %s/%[ conversion overflows its buffer.",
            SinkArgScope::Unconditional,
        ),
        "sscanf" | "fscanf" | "swscanf" | "fwscanf" if has_unbounded_scan(raw_args.get(1)) => hit(
            "CWE-120",
            BOF,
            "sscanf/fscanf with width-less %s/%[ conversion overflows its buffer.",
            SinkArgScope::Unconditional,
        ),
        _ => None,
    }
}

/// Filesystem and archive C sinks (POSIX, Win32, libuv, GLib/GIO, APR, libarchive, zlib,
/// minizip, libzip, libtar, Jansson file I/O).
fn match_c_fs_archives(
    name: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const PATH: &str = "otto.verifier.c.path-traversal";
    match name {
        "fopen"
        | "_wfopen"
        | "fopen64"
        | "freopen"
        | "open"
        | "_open"
        | "_wopen"
        | "_creat"
        | "_wcreat"
        | "open64"
        | "creat"
        | "unlink"
        | "rmdir"
        | "mkdir"
        | "chmod"
        | "chown"
        | "lchown"
        | "truncate"
        | "opendir"
        | "DeleteFileA"
        | "DeleteFileW"
        | "CreateFileA"
        | "CreateFileW"
        | "g_file_get_contents"
        | "g_file_set_contents"
        | "g_file_new_for_path"
        | "g_file_new_for_commandline_arg"
        | "g_open"
        | "g_fopen"
        | "g_unlink"
        | "g_remove"
        | "g_rmdir"
        | "g_mkdir_with_parents"
        | "apr_file_remove"
        | "apr_dir_make"
        | "apr_dir_remove"
        | "apr_dir_open"
        | "gzopen"
        | "gzopen64"
        | "gzopen_w"
        | "unzOpen"
        | "unzOpen64"
        | "unzOpen2"
        | "zipOpen"
        | "zipOpen64"
        | "zip_open"
        | "json_load_file"
        | "dlopen" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches a C filesystem or archive API.",
            SinkArgScope::Index(0),
        ),
        // C `remove(path)` takes exactly one argument (`std::remove(first, last, v)` takes three).
        "remove" if arg_count(args, raw_args) == 1 => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches remove().",
            SinkArgScope::Index(0),
        ),
        "openat"
        | "unlinkat"
        | "fchmodat"
        | "apr_file_open"
        | "archive_read_open_filename"
        | "archive_read_open_filename_w"
        | "archive_write_open_filename"
        | "archive_write_header"
        | "archive_entry_set_pathname"
        | "mz_zip_reader_open_file"
        | "mz_zip_writer_open_file"
        | "zip_file_add"
        | "tar_open"
        | "tar_extract_all"
        | "tar_extract_regfile"
        | "tar_extract_file"
        | "json_dump_file"
        | "dlmopen" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches a C filesystem or archive API.",
            SinkArgScope::Index(1),
        ),
        "uv_fs_open" | "uv_fs_unlink" | "uv_fs_rmdir" | "uv_fs_mkdir" | "uv_fs_chmod"
        | "uv_fs_chown" | "uv_fs_scandir" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches libuv filesystem API.",
            SinkArgScope::Index(2),
        ),
        "uv_fs_rename" | "uv_fs_copyfile" | "uv_fs_link" | "uv_fs_symlink" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches libuv rename/copy/link API.",
            SinkArgScope::FirstN(4),
        ),
        "rename" | "link" | "symlink" | "MoveFileA" | "MoveFileW" | "CopyFileA" | "CopyFileW"
        | "g_rename" | "apr_file_rename" | "apr_file_copy" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches rename/copy/link.",
            SinkArgScope::FirstN(2),
        ),
        "ifstream" | "ofstream" | "fstream" | "wifstream" | "wofstream" => hit(
            "CWE-22",
            PATH,
            "Tainted path opens a std::fstream.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}

/// Embedded scripting engines, FFI, PAM, capabilities, sd-bus, and PCRE/PCRE2 sinks.
///
/// Safe exemptions: `cJSON_Parse`/`cJSON_Print`, `json_loads`/`json_dumps` (Jansson), and
/// `yaml_parser_parse`/`yaml_document_load` (libyaml) are pure data parsers with no code
/// execution and intentionally return `None`.
fn match_c_scripting_sys(name: &str) -> Option<FrameworkSinkHit> {
    const CODE: &str = "otto.verifier.c.code-injection";
    const PATH: &str = "otto.verifier.c.path-traversal";
    match name {
        // Lua C API
        "luaL_dostring" | "luaL_loadstring" | "luaL_loadbuffer" | "luaL_loadbufferx" => hit(
            "CWE-94",
            CODE,
            "Tainted Lua code reaches Lua C API execution.",
            SinkArgScope::Index(1),
        ),
        "luaL_dofile" | "luaL_loadfile" | "luaL_loadfilex" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches Lua C API file loader.",
            SinkArgScope::Index(1),
        ),
        // QuickJS C API
        "JS_Eval" => hit(
            "CWE-94",
            CODE,
            "Tainted JavaScript reaches QuickJS JS_Eval.",
            SinkArgScope::Index(1),
        ),
        "JS_EvalThis" => hit(
            "CWE-94",
            CODE,
            "Tainted JavaScript reaches QuickJS JS_EvalThis.",
            SinkArgScope::Index(2),
        ),
        // Duktape
        "duk_eval_string"
        | "duk_eval_string_noresult"
        | "duk_peval_string"
        | "duk_peval_string_noresult"
        | "duk_compile_string"
        | "duk_pcompile_string"
        | "duk_eval_lstring"
        | "duk_peval_lstring" => hit(
            "CWE-94",
            CODE,
            "Tainted JavaScript reaches Duktape eval/compile.",
            SinkArgScope::Index(1),
        ),
        // Python C API
        "PyRun_SimpleString"
        | "PyRun_SimpleStringFlags"
        | "PyRun_String"
        | "PyRun_StringFlags"
        | "Py_CompileString"
        | "Py_CompileStringExFlags" => hit(
            "CWE-94",
            CODE,
            "Tainted Python code reaches Python C API execution.",
            SinkArgScope::Index(0),
        ),
        // mruby
        "mrb_load_string" | "mrb_load_string_cxt" | "mrb_load_nstring" | "mrb_load_nstring_cxt" => {
            hit(
                "CWE-94",
                CODE,
                "Tainted Ruby code reaches mruby execution.",
                SinkArgScope::Index(1),
            )
        }
        "mrb_load_file" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches mruby mrb_load_file.",
            SinkArgScope::Index(1),
        ),
        // GNU Guile
        "scm_c_eval_string" | "scm_eval_string" | "scm_c_eval_string_in_module" => hit(
            "CWE-94",
            CODE,
            "Tainted Scheme expression reaches GNU Guile eval.",
            SinkArgScope::Index(0),
        ),
        "scm_c_primitive_load" => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches GNU Guile scm_c_primitive_load.",
            SinkArgScope::Index(0),
        ),
        // libffi
        "ffi_call" => hit(
            "CWE-94",
            CODE,
            "Tainted function pointer reaches libffi ffi_call.",
            SinkArgScope::Index(1),
        ),
        // libpam & libcap
        "pam_start" => hit(
            "CWE-22",
            PATH,
            "Tainted PAM service name loads /etc/pam.d/<service>.",
            SinkArgScope::Index(0),
        ),
        "cap_set_file" | "cap_get_file" => hit(
            "CWE-22",
            PATH,
            "Tainted file path reaches libcap file capability API.",
            SinkArgScope::Index(0),
        ),
        // systemd sd-bus
        "sd_bus_open_system_remote" => hit(
            "CWE-918",
            "otto.verifier.c.ssrf",
            "Tainted remote host reaches systemd sd_bus_open_system_remote.",
            SinkArgScope::Index(1),
        ),
        "sd_bus_call_method" | "sd_bus_call_method_async" => hit(
            "CWE-94",
            CODE,
            "Tainted D-Bus method member reaches sd_bus_call_method.",
            SinkArgScope::Index(4),
        ),
        // PCRE / PCRE2 ReDoS
        "pcre_compile" | "pcre_compile2" | "pcre2_compile" | "pcre2_compile_8"
        | "pcre2_compile_16" | "pcre2_compile_32" => hit(
            "CWE-1333",
            "otto.verifier.c.redos",
            "Tainted regular expression pattern reaches PCRE/PCRE2 compile (ReDoS).",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}
