//! The program behind each language: which one this computer has, its version
//! and the folders it is made of. Asked once and remembered while the program
//! stays the same.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use otto_core::api::ScriptLang;
use otto_core::hooks::ToolSource;
use tokio::process::Command;

const ASK_TIMEOUT: Duration = Duration::from_secs(20);
const KEEP: Duration = Duration::from_secs(600);
const KEEP_MISSING: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default)]
pub(super) struct Tool {
    pub program: PathBuf,
    pub version: String,
    /// What the program needs to run: read, and run from.
    pub roots: Vec<PathBuf>,
    /// Rust: the linker and the macOS SDK.
    pub linker: Option<(PathBuf, PathBuf)>,
}

impl Tool {
    /// Size and time of the program's file as it is now.
    pub fn stamp(&self) -> String {
        let Ok(meta) = std::fs::metadata(&self.program) else {
            return String::new();
        };
        let at = meta.modified().ok();
        let at = at.and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok());
        format!("{}/{}", meta.len(), at.unwrap_or_default().as_nanos())
    }
}

type Found = Result<Tool, String>;

/// When the program last changed, when it was asked, and the answer.
type Known = (SystemTime, Instant, Found);

#[derive(Default)]
pub(super) struct Tools(Mutex<HashMap<(ScriptLang, PathBuf), Known>>);

/// As people call it, for texts.
pub(super) fn name(lang: ScriptLang) -> &'static str {
    match lang {
        ScriptLang::Js => "JavaScript",
        ScriptLang::Python => "Python",
        ScriptLang::Shell => "Shell",
        ScriptLang::Go => "Go",
        ScriptLang::Java => "Java",
        ScriptLang::Rust => "Rust",
    }
}

const WHERE: &str = "Install it, or choose one in the IDE under “SDKs, toolchains & debuggers”.";

fn program(lang: ScriptLang) -> &'static str {
    match lang {
        ScriptLang::Python => "python3",
        ScriptLang::Go => "go",
        ScriptLang::Java => "javac",
        ScriptLang::Rust => "rustc",
        ScriptLang::Shell | ScriptLang::Js => "bash",
    }
}

fn missing(lang: ScriptLang) -> String {
    let what = match lang {
        ScriptLang::Java => "a Java development kit (javac)".to_string(),
        other => format!("{} ({})", name(other), program(other)),
    };
    format!(
        "This computer has no {}. {WHERE}",
        what.trim_start_matches("a ")
    )
}

fn too_old(lang: ScriptLang, tool: &Tool, least: &str) -> String {
    format!(
        "Scripts in {} need version {least} or newer; the one found is {} ({}). {WHERE}",
        name(lang),
        tool.version,
        tool.program.display()
    )
}

impl Tools {
    /// The program for `lang`, or one sentence with what is missing. Only the
    /// one `source` names: if it can't be used, no other is tried.
    pub async fn get(&self, lang: ScriptLang, source: &dyn ToolSource) -> Found {
        if lang == ScriptLang::Shell {
            return Ok(Tool {
                program: "/bin/bash".into(),
                version: ask(Path::new("/bin/bash"), &["--version"])
                    .await
                    .and_then(|text| version_in(&text))
                    .unwrap_or_default(),
                ..Tool::default()
            });
        }
        let Some(path) = source.find_tool(program(lang)).await else {
            return Err(missing(lang));
        };
        let changed = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let key = (lang, path.clone());
        if let Ok(known) = self.0.lock() {
            if let Some((at, asked, found)) = known.get(&key) {
                let keep = if found.is_ok() { KEEP } else { KEEP_MISSING };
                if *at == changed && asked.elapsed() < keep {
                    return found.clone();
                }
            }
        }
        let found = match lang {
            ScriptLang::Python => python(&path).await,
            ScriptLang::Go => go(&path).await,
            ScriptLang::Java => java(&path).await,
            _ => rust(&path).await,
        }
        .and_then(checked);
        if let Ok(mut known) = self.0.lock() {
            known.insert(key, (changed, Instant::now(), found.clone()));
        }
        found
    }
}

async fn python(path: &Path) -> Found {
    let lang = ScriptLang::Python;
    // The one of macOS asks to install the developer tools if they are missing.
    if path == Path::new("/usr/bin/python3") && developer_dir().await.is_none() {
        return Err(missing(lang));
    }
    const ASK: &str = "import sys\nprint('%d.%d.%d' % sys.version_info[:3])\n\
        print(getattr(sys, '_base_executable', None) or sys.executable)\nprint(sys.base_prefix)";
    let text = ask(path, &["-I", "-S", "-c", ASK]).await;
    let text = text.ok_or_else(|| missing(lang))?;
    let mut lines = text.lines().map(str::trim);
    let (Some(version), Some(program), Some(prefix)) = (lines.next(), lines.next(), lines.next())
    else {
        return Err(missing(lang));
    };
    let program = real(Path::new(program));
    let mut roots = vec![real(Path::new(prefix))];
    if !program.starts_with(&roots[0]) {
        // Only this program, not the folder it lies in.
        roots.push(program.clone());
    }
    let tool = Tool {
        program,
        version: version.to_string(),
        roots,
        linker: None,
    };
    if older(&tool.version, &[3, 8]) {
        return Err(too_old(lang, &tool, "3.8"));
    }
    Ok(tool)
}

async fn go(path: &Path) -> Found {
    let lang = ScriptLang::Go;
    let text = ask(path, &["env", "GOROOT", "GOVERSION"]).await;
    let text = text.ok_or_else(|| missing(lang))?;
    let mut lines = text.lines().map(str::trim);
    let root = lines.next().filter(|root| !root.is_empty());
    let root = real(Path::new(root.ok_or_else(|| missing(lang))?));
    let version = version_in(lines.next().unwrap_or("")).unwrap_or_default();
    let tool = Tool {
        program: root.join("bin/go"),
        version,
        roots: vec![root],
        linker: None,
    };
    if older(&tool.version, &[1, 21]) {
        return Err(too_old(lang, &tool, "1.21"));
    }
    Ok(tool)
}

async fn java(path: &Path) -> Found {
    let lang = ScriptLang::Java;
    if path.starts_with("/usr/bin")
        && ask(Path::new("/usr/libexec/java_home"), &[])
            .await
            .is_none()
    {
        return Err(missing(lang));
    }
    let text = ask_both(path, &["-J-XshowSettings:properties", "-version"]).await;
    let (_, text) = text.ok_or_else(|| missing(lang))?;
    let property = |name: &str| {
        text.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == name).then(|| value.trim().to_string())
        })
    };
    let home = property("java.home").ok_or_else(|| missing(lang))?;
    let home = real(Path::new(&home));
    let tool = Tool {
        program: home.join("bin/java"),
        version: property("java.version").unwrap_or_default(),
        roots: vec![home],
        linker: None,
    };
    if older(&tool.version, &[11]) {
        return Err(too_old(lang, &tool, "11"));
    }
    Ok(tool)
}

async fn rust(path: &Path) -> Found {
    let lang = ScriptLang::Rust;
    let root = ask(path, &["--print", "sysroot"]).await;
    let root = root.ok_or_else(|| missing(lang))?;
    let root = real(Path::new(root.trim()));
    let program = root.join("bin/rustc");
    let version = ask(&program, &["--version"]).await;
    let version = version.and_then(|text| version_in(&text));
    let mut tool = Tool {
        program,
        version: version.ok_or_else(|| missing(lang))?,
        roots: vec![root],
        linker: None,
    };
    if older(&tool.version, &[1, 65]) {
        return Err(too_old(lang, &tool, "1.65"));
    }
    let developer = developer_dir().await;
    let xcrun = Path::new("/usr/bin/xcrun");
    let (clang, sdk) = tokio::join!(
        ask(xcrun, &["--find", "clang"]),
        ask(xcrun, &["--sdk", "macosx", "--show-sdk-path"])
    );
    let (Some(developer), Some(clang), Some(sdk)) = (developer, clang, sdk) else {
        return Err("Scripts in Rust also need the linker of Apple's command line tools. Install them with “xcode-select --install”.".into());
    };
    tool.roots.push(developer);
    tool.linker = Some((real(Path::new(clang.trim())), real(Path::new(sdk.trim()))));
    Ok(tool)
}

/// The chosen developer tools of Apple, if any are installed.
async fn developer_dir() -> Option<PathBuf> {
    let text = ask(Path::new("/usr/bin/xcode-select"), &["-p"]).await?;
    let dir = real(Path::new(text.trim()));
    dir.is_dir().then_some(dir)
}

/// A tool whose folders say nothing about the person: never the home folder or
/// one above it. Homebrew's programs share their libraries.
fn checked(mut tool: Tool) -> Found {
    let home = std::env::var_os("HOME").map(|home| real(Path::new(&home)));
    for root in &tool.roots {
        let above = home.as_ref().is_some_and(|home| home.starts_with(root));
        if above || root.components().count() < 3 {
            return Err(format!(
                "{} can't be used for scripts: it is installed right in {}.",
                tool.program.display(),
                root.display()
            ));
        }
    }
    for brew in ["/opt/homebrew", "/usr/local"] {
        if tool.roots.iter().any(|root| root.starts_with(brew)) {
            let shared = ["Cellar", "opt", "lib", "Frameworks"];
            let shared = shared.map(|name| Path::new(brew).join(name));
            tool.roots
                .extend(shared.into_iter().filter(|dir| dir.is_dir()));
        }
    }
    if !tool.program.is_file() {
        return Err(format!("{} is not there.", tool.program.display()));
    }
    Ok(tool)
}

fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// What `program` prints. It is asked for its version and its folders, before
/// any script is involved.
async fn ask(program: &Path, args: &[&str]) -> Option<String> {
    let (out, _) = ask_both(program, args).await?;
    (!out.trim().is_empty()).then_some(out)
}

/// The same, with what it prints as errors.
async fn ask_both(program: &Path, args: &[&str]) -> Option<(String, String)> {
    let beside = program.parent().unwrap_or(Path::new("/usr/bin"));
    let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", beside.display());
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .env("PATH", path)
        .envs(std::env::var_os("HOME").map(|home| ("HOME", home)))
        // Never fetch another version.
        .env("GOTOOLCHAIN", "local")
        .env("GOTELEMETRY", "off")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .current_dir("/")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(ASK_TIMEOUT, command.output()).await;
    let output = output.ok()?.ok()?;
    if !output.status.success() {
        return None;
    }
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Some((text(&output.stdout), text(&output.stderr)))
}

/// The first `1.2.3` in a text.
fn version_in(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .map(|part| part.trim_matches('.'))
        .find(|part| part.contains('.') && part.starts_with(|c: char| c.is_ascii_digit()))
        .map(str::to_string)
}

/// The numbers a version starts with.
pub(super) fn numbers(version: &str) -> Vec<u32> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .map_while(|part| part.parse().ok())
        .collect()
}

fn older(version: &str, least: &[u32]) -> bool {
    numbers(version).as_slice() < least
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_and_compared() {
        assert_eq!(version_in("go1.27.3").as_deref(), Some("1.27.3"));
        let bash = "GNU bash, version 3.2.57(1)-release (arm64)";
        assert_eq!(version_in(bash).as_deref(), Some("3.2.57"));
        assert!(older("3.7.9", &[3, 8]) && !older("3.13.1", &[3, 8]));
        assert!(older("1.8.0_402", &[11]) && !older("21.0.4", &[11]) && !older("25", &[11]));
    }

    #[test]
    fn a_tool_right_in_the_home_folder_is_refused() {
        let home = std::env::var("HOME").unwrap();
        let tool = |root: &str| Tool {
            program: "/bin/sh".into(),
            roots: vec![root.into()],
            ..Tool::default()
        };
        assert!(checked(tool(&home)).is_err());
        assert!(checked(tool("/Users")).is_err());
        assert!(checked(tool("/usr/share/zoneinfo")).is_ok());
    }
}
