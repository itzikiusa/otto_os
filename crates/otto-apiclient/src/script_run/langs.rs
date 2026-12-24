//! How a script of each language is laid out, compiled and started, and what
//! its compiler and its crashes say about the person's own lines.

use std::path::Path;
use std::sync::LazyLock;

use otto_core::api::ScriptLang;
use regex::Regex;

use super::tools::{name, numbers, Tool};

pub(super) const PYTHON_LIB: &str = include_str!("lib/otto.py");
pub(super) const PYTHON_RUNNER: &str = include_str!("lib/runner.py");
pub(super) const SHELL_LIB: &str = include_str!("lib/pm.sh");
const GO_LIB: &str = include_str!("lib/pm.go");
const JAVA_LIB: &str = include_str!("lib/Pm.java");
const RUST_LIB: &str = include_str!("lib/pm.rs");

/// What is wrong with a script, and on which of its lines.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Wrong {
    pub line: Option<u32>,
    pub text: String,
}

impl Wrong {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            line: None,
            text: text.into(),
        }
    }

    fn library(lang: ScriptLang, what: &str) -> String {
        format!(
            "{} scripts can use the standard library only; “{what}” is not part of it.",
            name(lang)
        )
    }
}

/// How to compile a script; everything is written below one folder first.
pub(super) struct Build {
    pub files: Vec<(String, String)>,
    pub program: std::path::PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(&'static str, String)>,
}

pub(super) fn is_compiled(lang: ScriptLang) -> bool {
    matches!(lang, ScriptLang::Go | ScriptLang::Java | ScriptLang::Rust)
}

/// The library a compiled script is built with: part of what it is kept under.
pub(super) fn library(lang: ScriptLang) -> &'static str {
    match lang {
        ScriptLang::Go => GO_LIB,
        ScriptLang::Java => JAVA_LIB,
        ScriptLang::Rust => RUST_LIB,
        _ => "",
    }
}

/// Which shell the first line asks for.
pub(super) fn shell(code: &str) -> Result<&'static str, Wrong> {
    let Some(first) = code.lines().next().and_then(|l| l.strip_prefix("#!")) else {
        return Ok("/bin/bash");
    };
    let asked = first
        .split_whitespace()
        .map(|word| word.rsplit('/').next().unwrap_or(word))
        .find(|word| *word != "env" && !word.starts_with('-'))
        .unwrap_or("");
    match asked {
        "bash" | "sh" => Ok("/bin/bash"),
        "zsh" => Ok("/bin/zsh"),
        other => Err(Wrong {
            line: Some(1),
            text: format!("Shell scripts run in bash or zsh, not in “{other}”."),
        }),
    }
}

/// The class of a script in Java, whose name its file must have.
pub(super) fn java_class(code: &str) -> Result<String, Wrong> {
    static CLASS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^\s*(public\s+)?(?:(?:final|abstract)\s+)*class\s+(\w+)")
            .expect("a pattern")
    });
    static PACKAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+[\w.]+\s*;").expect("a pattern"));
    if let Some(found) = PACKAGE.find(code) {
        let at = found.end();
        return Err(Wrong {
            line: Some(code[..at].lines().count() as u32),
            text: "A script in Java has no package line.".into(),
        });
    }
    let classes: Vec<_> = CLASS.captures_iter(code).collect();
    let class = classes
        .iter()
        .find(|c| c.get(1).is_some())
        .or(classes.first())
        .map(|c| c[2].to_string());
    match class.as_deref() {
        None => Err(Wrong::new(
            "A script in Java is a class with a main method: public class Script { public static void main(String[] args) { … } }",
        )),
        Some("Pm") => Err(Wrong::new("The class can't be called Pm: that is Otto's.")),
        Some(class) => Ok(class.to_string()),
    }
}

/// The compiler run for `code`: it runs in
/// the folder of its files and writes into `out`.
pub(super) fn build(
    lang: ScriptLang,
    tool: &Tool,
    code: &str,
    out: &Path,
    go_cache: &Path,
    work: &Path,
) -> Result<Build, Wrong> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let file = |name: &str, body: &str| (name.to_string(), body.to_string());
    Ok(match lang {
        ScriptLang::Java => {
            let class = java_class(code)?;
            let args = [
                "-J-Xmx512m",
                "-proc:none",
                "-encoding",
                "UTF-8",
                "-nowarn",
                "-d",
            ];
            let mut args = args.map(String::from).to_vec();
            args.extend([text(out), "Pm.java".into(), format!("{class}.java")]);
            Build {
                files: vec![
                    file("Pm.java", JAVA_LIB),
                    file(&format!("{class}.java"), code),
                ],
                program: tool.program.with_file_name("javac"),
                args,
                env: vec![],
            }
        }
        ScriptLang::Rust => {
            let (clang, sdk) = tool.linker.clone().unwrap_or_default();
            let args = [
                "--edition=2021",
                "--error-format=short",
                "--color=never",
                "-Awarnings",
                "-Cdebuginfo=0",
                "-Cstrip=symbols",
                "--crate-name=script",
                "main.rs",
            ];
            let mut args = args.map(String::from).to_vec();
            args.extend([
                format!("-Clinker={}", clang.display()),
                "-o".into(),
                text(&out.join("script")),
            ]);
            Build {
                files: vec![file("pm.rs", RUST_LIB), file("main.rs", code)],
                program: tool.program.clone(),
                args,
                env: vec![("SDKROOT", text(&sdk))],
            }
        }
        _ => {
            let version = numbers(&tool.version);
            let (major, minor) = (version.first().unwrap_or(&1), version.get(1).unwrap_or(&21));
            let args = [
                "build",
                "-trimpath",
                "-buildvcs=false",
                "-ldflags=-s -w",
                "-p=4",
                "-o",
            ];
            let mut args = args.map(String::from).to_vec();
            args.extend([text(&out.join("script")), ".".into()]);
            let env = [
                ("GOROOT", text(&tool.roots[0])),
                ("GOCACHE", text(go_cache)),
                ("GOPATH", text(&work.join("go"))),
                ("GOENV", "off".into()),
                ("GOFLAGS", "-mod=mod".into()),
                ("GOPROXY", "off".into()),
                ("GOSUMDB", "off".into()),
                ("GOTOOLCHAIN", "local".into()),
                ("GOWORK", "off".into()),
                ("CGO_ENABLED", "0".into()),
                ("GOMAXPROCS", "4".into()),
            ];
            Build {
                files: vec![
                    file("go.mod", &format!("module otto\n\ngo {major}.{minor}\n")),
                    file("pm/pm.go", GO_LIB),
                    file("main.go", code),
                ],
                program: tool.program.clone(),
                args,
                env: env.to_vec(),
            }
        }
    })
}

/// The first thing a compiler has against the script.
pub(super) fn compile_error(lang: ScriptLang, said: &str) -> Wrong {
    static AT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?m)^(?:\./)?(\w+\.(?:go|java|rs)):(\d+)(?::\d+)?: (?:error(?:\[\w+\])?: )?(.+)$",
        )
        .expect("a pattern")
    });
    static FOREIGN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"package (\S+) is not in std|no required module provides package ([^\s;:]+)",
            r"|cannot find module providing package ([^\s;:]+)",
            r"|error: package (\S+) does not exist",
            r"|(?:unresolved import|unlinked crate|undeclared crate or module|can't find crate for) `(\w+)",
        ))
        .expect("a pattern")
    });
    let own = AT
        .captures_iter(said)
        .find(|at| !["pm.go", "Pm.java", "pm.rs"].contains(&&at[1]));
    let line = own.as_ref().and_then(|at| at[2].parse().ok());
    let foreign = FOREIGN
        .captures(said)
        .and_then(|found| found.iter().skip(1).flatten().next().map(|m| m.as_str()));
    let text = match (foreign, own) {
        (Some(what), _) => Wrong::library(lang, what),
        (None, Some(at)) => at[3].trim().to_string(),
        (None, None) => {
            let first = said
                .lines()
                .find(|l| !l.trim().is_empty() && !l.starts_with('#'));
            first
                .unwrap_or("it could not be compiled")
                .trim()
                .to_string()
        }
    };
    Wrong { line, text }
}

/// What a script that ended with a failure said about it, and the log without
/// that part.
pub(super) fn crash(lang: ScriptLang, log: &str) -> Option<(Wrong, String)> {
    static SHELL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^\S*script\.sh:(?: line )?(\d+): (.+)$").expect("a pattern")
    });
    static GO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ms)^(?:panic|fatal error): (.+?)\n\n?(?:\[signal.*?\n\n?)?goroutine .*\z")
            .expect("a pattern")
    });
    static GO_LINE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"main\.go:(\d+)").expect("a pattern"));
    static JAVA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?ms)^Exception in thread "[^"]*" (.+?)\n\s+at .*\z"#).expect("a pattern")
    });
    static JAVA_LINE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\((\w+)\.java:(\d+)\)").expect("a pattern"));
    static RUST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ms)^\n?thread '[^']*'(?: \(\d+\))? panicked at (\S+?):(\d+):\d+:\n(.+?)\nnote: .*\z")
            .expect("a pattern")
    });
    let (at, line, text) = match lang {
        ScriptLang::Shell => {
            let all: Vec<_> = SHELL.captures_iter(log).collect();
            // The shell shows the broken line itself after the message.
            let broken = all.iter().find(|said| said[2].starts_with("syntax error"));
            let last = broken.or(all.last())?;
            // The line stays in the log: more than one command can have failed.
            let wrong = Wrong {
                line: last[1].parse().ok(),
                text: last[2].to_string(),
            };
            return Some((wrong, log.to_string()));
        }
        ScriptLang::Go => {
            let all = GO.captures(log)?;
            let line = GO_LINE.captures(&all[0]).and_then(|l| l[1].parse().ok());
            (all.get(0)?.start(), line, all[1].to_string())
        }
        ScriptLang::Java => {
            let all = JAVA.captures(log)?;
            let line = JAVA_LINE
                .captures_iter(&all[0])
                .find(|l| &l[1] != "Pm")
                .and_then(|l| l[2].parse().ok());
            let text = all[1].trim_start_matches("Pm$Error: ").to_string();
            (all.get(0)?.start(), line, text)
        }
        ScriptLang::Rust => {
            let all = RUST.captures(log)?;
            let line = (&all[1] == "main.rs")
                .then(|| all[2].parse().ok())
                .flatten();
            (all.get(0)?.start(), line, all[3].to_string())
        }
        ScriptLang::Python | ScriptLang::Js => return None,
    };
    Some((Wrong { line, text }, log[..at].to_string()))
}
