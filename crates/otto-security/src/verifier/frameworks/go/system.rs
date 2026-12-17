//! Go system-level sinks: process/shell execution, filesystem/archive/SFTP paths, embedded
//! scripting engines, weak cryptographic primitives, and insecure TLS/SSH configuration.

use crate::verifier::frameworks::{contains_any, FrameworkSinkHit, SinkArgScope};

use super::{cmdi, code, hit, path, root_ident, split_callee, ssrf, NO_SANITIZER_MASK};

/// Dispatches Go system, filesystem, crypto/TLS, command-wrapper, and script-eval sinks.
pub(super) fn match_go_system_sink(
    f: &str,
    mname: &str,
    args_txt: &[&str],
) -> Option<FrameworkSinkHit> {
    match_go_crypto_tls_sink(f, mname, args_txt)
        .or_else(|| match_go_process_fs_sink(f, mname, args_txt))
        .or_else(|| match_go_eval_sink(f, mname, args_txt))
}

/// Weak cryptographic hashes (CWE-328), broken ciphers (CWE-327), and disabled TLS/SSH
/// verification (CWE-295). All fire unconditionally with `mask == 0`.
fn match_go_crypto_tls_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Unconditional;
    let h = match f {
        "md5.New" | "md5.Sum" | "sha1.New" | "sha1.Sum" | "md4.New" | "ripemd160.New" => hit(
            "CWE-328",
            NO_SANITIZER_MASK,
            "otto.verifier.go.weak-hash",
            "Weak cryptographic hash (MD5/MD4/SHA-1/RIPEMD-160) used in Go.",
            Unconditional,
        ),
        "des.NewCipher"
        | "des.NewTripleDESCipher"
        | "rc4.NewCipher"
        | "blowfish.NewCipher"
        | "blowfish.NewSaltedCipher" => hit(
            "CWE-327",
            NO_SANITIZER_MASK,
            "otto.verifier.go.weak-cipher",
            "Broken cipher (DES/3DES/RC4/Blowfish) used in Go.",
            Unconditional,
        ),
        "ssh.InsecureIgnoreHostKey" => hit(
            "CWE-295",
            NO_SANITIZER_MASK,
            "otto.verifier.go.insecure-ssh-host-key",
            "golang.org/x/crypto/ssh InsecureIgnoreHostKey disables SSH host key verification.",
            Unconditional,
        ),
        _ => {
            let tls_call = matches!(
                f,
                "tls.Dial" | "tls.DialWithDialer" | "tls.Client" | "tls.Server"
            ) || matches!(mname, "SetTLSClientConfig" | "WithTLSConfig");
            let skips_verify = args_txt
                .iter()
                .any(|a| a.contains("InsecureSkipVerify") && a.contains("true"));
            if tls_call && skips_verify {
                return Some(hit(
                    "CWE-295",
                    NO_SANITIZER_MASK,
                    "otto.verifier.go.insecure-tls",
                    "crypto/tls InsecureSkipVerify: true disables certificate verification.",
                    Unconditional,
                ));
            }
            return None;
        }
    };
    Some(h)
}

/// Process execution (`os/exec`, `syscall`, `os.StartProcess`, `bitfield/script`, `mvdan.cc/sh`,
/// `go-cmd/cmd`, `codeskyblue/go-sh`) and filesystem/archive/SFTP paths (`os`, `io/ioutil`,
/// `spf13/afero`, `pkg/sftp`, `archive/zip`, `badger`, `bbolt`).
fn match_go_process_fs_sink(f: &str, mname: &str, _args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    let h = match f {
        "exec.Command" | "exec.CommandContext" | "syscall.Exec" | "syscall.ForkExec" => {
            cmdi(All, "Tainted argument reaches os/exec process execution.")
        }
        "os.StartProcess" => cmdi(All, "Tainted argument reaches os.StartProcess."),
        "script.Exec" => cmdi(Index(0), "Tainted command reaches bitfield/script Exec."),
        "script.File" => path(Index(0), "Tainted path reaches bitfield/script File."),
        "script.Get" | "script.Post" => ssrf(Index(0)),
        "cmd.NewCmd" | "cmd.NewCmdOptions" => {
            cmdi(All, "Tainted command reaches go-cmd/cmd execution.")
        }
        "sh.Command" => cmdi(All, "Tainted command reaches codeskyblue/go-sh Command."),
        "shell.Expand" | "shell.Fields" => cmdi(
            Index(0),
            "Tainted shell string reaches mvdan.cc/sh shell expansion.",
        ),
        "os.Open" | "os.OpenFile" | "os.ReadFile" | "os.WriteFile" | "os.Create" | "os.Remove"
        | "os.RemoveAll" | "os.Mkdir" | "os.MkdirAll" | "os.ReadDir" | "os.Truncate"
        | "ioutil.ReadFile" | "ioutil.WriteFile" | "ioutil.ReadDir" => {
            path(Index(0), "Tainted path reaches Go filesystem API.")
        }
        "os.Rename" | "os.Symlink" | "os.Link" => {
            path(All, "Tainted path reaches Go filesystem API.")
        }
        "zip.OpenReader" => path(Index(0), "Tainted path reaches archive/zip.OpenReader."),
        "badger.DefaultOptions" => {
            path(Index(0), "Tainted directory reaches badger.DefaultOptions.")
        }
        "bolt.Open" | "bbolt.Open" => path(Index(0), "Tainted database path reaches bbolt.Open."),
        // spf13/afero helpers take `(fs afero.Fs, filename string, ...)`: path is arg 1.
        "afero.ReadFile" | "afero.WriteFile" | "afero.ReadDir" | "afero.Walk"
        | "afero.TempFile" => path(Index(1), "Tainted path reaches spf13/afero helper."),
        _ => {
            let (recv, _) = split_callee(f);
            let lower_recv = recv.to_ascii_lowercase();
            // codeskyblue/go-sh `sh.NewSession().Command(...)`
            if mname == "Command" && f.contains("sh.NewSession") {
                return Some(cmdi(
                    All,
                    "Tainted command reaches codeskyblue/go-sh session Command.",
                ));
            }
            // golang.org/x/crypto/ssh `*ssh.Session` remote command execution.
            if lower_recv.contains("ssh")
                && matches!(mname, "Run" | "Start" | "Output" | "CombinedOutput")
            {
                return Some(cmdi(
                    Index(0),
                    "Tainted command reaches golang.org/x/crypto/ssh Session execution.",
                ));
            }
            // pkg/sftp remote filesystem operations (`sftpClient.Open`, `sftp.Create`, ...).
            if lower_recv.contains("sftp") {
                return match mname {
                    "Open" | "OpenFile" | "Create" | "Remove" | "RemoveDirectory" | "Mkdir"
                    | "MkdirAll" | "ReadDir" => {
                        Some(path(Index(0), "Tainted path reaches pkg/sftp client API."))
                    }
                    "Rename" | "Symlink" | "Link" => {
                        Some(path(All, "Tainted path reaches pkg/sftp client API."))
                    }
                    _ => None,
                };
            }
            // spf13/afero `afero.Fs` instance calls (`aferoFs.Open`, `appFs.Create`, ...).
            if lower_recv.contains("afero") {
                return match mname {
                    "Open" | "OpenFile" | "Create" | "Remove" | "RemoveAll" | "Mkdir"
                    | "MkdirAll" => {
                        Some(path(Index(0), "Tainted path reaches spf13/afero Fs API."))
                    }
                    "Rename" => Some(path(All, "Tainted path reaches spf13/afero Fs.Rename.")),
                    _ => None,
                };
            }
            return None;
        }
    };
    Some(h)
}

/// Embedded scripting & expression evaluation sinks (CWE-94): `otto`, `goja`, `expr-lang/expr`,
/// `google/cel-go`, `starlark-go`, `gopher-lua`, `chromedp.Evaluate`, `go-rod/rod`.
fn match_go_eval_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    match f {
        "goja.Compile" | "goja.MustCompile" => {
            return Some(code(Index(1), "Tainted JavaScript reaches goja.Compile."));
        }
        "expr.Compile" | "expr.Eval" => {
            return Some(code(
                Index(0),
                "Tainted expression reaches expr-lang/expr evaluation.",
            ));
        }
        "starlark.Eval" => {
            return Some(code(
                Index(2),
                "Tainted Starlark source reaches starlark.Eval.",
            ));
        }
        "starlark.EvalOptions" => {
            return Some(code(
                Index(3),
                "Tainted Starlark source reaches starlark.EvalOptions.",
            ));
        }
        "starlark.ExecFile" => {
            if args_txt.get(2).is_some_and(|a| a.trim() == "nil") {
                return Some(path(
                    Index(1),
                    "Tainted filename reaches starlark.ExecFile.",
                ));
            }
            return Some(code(
                Index(2),
                "Tainted Starlark source reaches starlark.ExecFile.",
            ));
        }
        "starlark.ExecFileOptions" => {
            if args_txt.get(3).is_some_and(|a| a.trim() == "nil") {
                return Some(path(
                    Index(2),
                    "Tainted filename reaches starlark.ExecFileOptions.",
                ));
            }
            return Some(code(
                Index(3),
                "Tainted Starlark source reaches starlark.ExecFileOptions.",
            ));
        }
        "chromedp.Evaluate" | "chromedp.EvaluateAsDevTools" => {
            return Some(code(
                Index(0),
                "Tainted JavaScript reaches chromedp.Evaluate.",
            ));
        }
        _ => {}
    }
    let (recv, _) = split_callee(f);
    let lower_recv = recv.to_ascii_lowercase();
    let root = root_ident(recv);
    // dop251/goja `vm.RunString(src)` / `vm.RunScript(name, src)`.
    if mname == "RunString" {
        return Some(code(Index(0), "Tainted JavaScript reaches goja.RunString."));
    }
    if mname == "RunScript" {
        return Some(code(Index(1), "Tainted JavaScript reaches goja.RunScript."));
    }
    // robertkrimen/otto `vm.Run(src)` / `otto.New().Run(src)` / `vm.Eval(src)`.
    let is_otto_vm =
        root == "vm" || lower_recv.ends_with(".vm") || contains_any(&lower_recv, &["otto", "jsvm"]);
    if matches!(mname, "Run" | "Eval" | "Compile") && !args_txt.is_empty() && is_otto_vm {
        return Some(code(Index(0), "Tainted JavaScript reaches otto VM."));
    }
    // google/cel-go `celEnv.Compile(src)` / `celEnv.Parse(src)`.
    let is_cel_recv = lower_recv == "cel"
        || lower_recv == "celenv"
        || lower_recv.starts_with("cel_")
        || lower_recv.ends_with("_cel")
        || lower_recv.ends_with("celenv")
        || lower_recv.contains("cel.");
    if matches!(mname, "Compile" | "Parse") && is_cel_recv {
        return Some(code(Index(0), "Tainted CEL expression reaches cel-go."));
    }
    // yuin/gopher-lua `L.DoString(src)` / `L.LoadString(src)` / `L.DoFile(p)` / `L.LoadFile(p)`.
    if root == "L" || lower_recv.contains("lua") {
        return match mname {
            "DoString" | "LoadString" => {
                Some(code(Index(0), "Tainted Lua script reaches gopher-lua."))
            }
            "DoFile" | "LoadFile" => Some(path(
                Index(0),
                "Tainted Lua script path reaches gopher-lua.",
            )),
            _ => None,
        };
    }
    // go-rod/rod `page.Eval(js)` / `page.MustEval(js)`.
    let is_rod_page =
        lower_recv == "rod" || lower_recv.starts_with("rod.") || lower_recv.contains("page");
    if matches!(mname, "Eval" | "MustEval") && is_rod_page {
        return Some(code(Index(0), "Tainted JavaScript reaches go-rod Eval."));
    }
    None
}
