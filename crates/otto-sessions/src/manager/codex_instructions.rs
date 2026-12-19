//! Codex treats developer_instructions as one scalar. The last CLI
//! override wins. Keep a launcher's effective text in the workspace
//! override and restore that same text when the app-server leaves Plan.
use otto_pty::CommandSpec;
use std::ops::Range;
use std::path::Path;

/// Skip the wrappers Otto puts around the CLI. Never parse a Seatbelt
/// profile, a shell script or positional input after the CLI's own fence.
fn options(program: &str, args: &[String]) -> Range<usize> {
    let mut start = 0;
    let mut command = program;
    if Path::new(program).ends_with("sandbox-exec")
        && args.first().is_some_and(|a| a == "-p" || a == "-f")
    {
        let at = 2 + usize::from(args.get(2).is_some_and(|s| s == "--"));
        let Some(child) = args.get(at) else {
            return args.len()..args.len();
        };
        command = child;
        start = at + 1;
    }
    if let [flag, script, ..] = &args[start..] {
        let shell = Path::new(command).file_name().and_then(|s| s.to_str());
        if (flag == "-ilc" && script.ends_with(" \"$@\""))
            || (matches!(shell, Some("sh" | "zsh" | "bash")) && flag == "-c")
        {
            // The script and $0 belong to the shell. Its $@ are the flags.
            start = (start + 3).min(args.len());
        }
    }
    let end = args[start..]
        .iter()
        .position(|a| a == "--")
        .map_or(args.len(), |n| start + n);
    start..end
}

/// Codex's cli/config_override.rs splits at the first equals sign and
/// parses a TOML value, falling back to plain text for unquoted prose.
fn decode(raw: &str) -> Option<String> {
    let raw = raw.trim();
    match format!("v = {raw}").parse::<toml_edit::DocumentMut>() {
        Ok(doc) => doc.get("v")?.as_str().map(str::to_string),
        Err(_) => Some(raw.trim_matches(['"', '\'']).to_string()),
    }
}

fn last_override(args: &[String]) -> Option<(usize, &str)> {
    let mut last = None;
    let mut args = args.iter().enumerate();
    while let Some((i, arg)) = args.next() {
        let (index, setting) = if arg == "-c" || arg == "--config" {
            let Some((n, setting)) = args.next() else {
                break;
            };
            (n, setting.as_str())
        } else if let Some(value) = arg.strip_prefix("--config=") {
            (i, value)
        } else if let Some(value) = arg.strip_prefix("-c") {
            (i, value.strip_prefix('=').unwrap_or(value))
        } else {
            continue;
        };
        if let Some((key, raw)) = setting.split_once('=') {
            if key.trim() == "developer_instructions" {
                last = Some((index, raw));
            }
        }
    }
    last
}

/// The effective CLI text, if any. An absent override keeps Codex's own
/// default. Read only the final argv, never a user's provider home.
pub fn codex_developer_instructions(program: &str, args: &[String]) -> Option<String> {
    let (_, raw) = last_override(&args[options(program, args)])?;
    decode(raw)
}

/// Modify only the hook's own setting. Earlier custom flags, including
/// deliberately overridden instructions and unrelated settings, stay put.
pub(super) fn append_context(spec: &mut CommandSpec, mut injected: Vec<String>) {
    if injected.is_empty() {
        return;
    }
    let cli = options(&spec.program, &spec.args);
    if let Some((i, raw)) = last_override(&injected) {
        let custom = last_override(&spec.args[cli.clone()]).and_then(|(_, value)| decode(value));
        if let (Some(custom), Some(workspace)) = (custom, decode(raw)) {
            if !custom.trim().is_empty() && custom != workspace {
                let text = format!("{custom}\n\n{workspace}");
                let key_len = injected[i].len() - raw.len();
                injected[i].truncate(key_len);
                injected[i].push_str(&toml_edit::Value::from(text).to_string());
            }
        }
    }
    spec.args.splice(cli.end..cli.end, injected);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| (*v).to_owned()).collect()
    }

    #[test]
    fn codex_reads_the_last_instruction_override_in_argument_order() {
        for (flags, expected) in [
            (vec!["-c", "developer_instructions=raw=a"], "raw=a"),
            (vec!["-cdeveloper_instructions='one = two'"], "one = two"),
            (vec!["-c=developer_instructions=\"text\""], "text"),
            (
                vec!["--config", " developer_instructions = \"a\\nb\""],
                "a\nb",
            ),
            (
                vec!["--config=developer_instructions='''one\ntwo'''"],
                "one\ntwo",
            ),
        ] {
            let mut command = args(&[
                "-c",
                "developer_instructions=ignored",
                "--config",
                "model='t'",
            ]);
            command.extend(args(&flags));
            command.extend(args(&[
                "-c",
                "other.developer_instructions='not active'",
                "--",
                "-c",
                "developer_instructions=positional",
            ]));
            assert_eq!(
                codex_developer_instructions("codex", &command).as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn codex_context_preserves_custom_flags_and_fenced_text_under_wrappers() {
        let mut cmd = CommandSpec {
            program: "/usr/bin/sandbox-exec".into(),
            args: args(&[
                "-p",
                "--config=developer_instructions=profile",
                "--",
                "/bin/zsh",
                "-ilc",
                "my-codex \"$@\"",
                "my-codex",
                "-c",
                "developer_instructions=first",
                "--config=developer_instructions=\"copy \\\"quoted\\\"\\ntext=a\"",
                "-c",
                "model='m'",
                "--",
                "-c",
                "developer_instructions=positional",
            ]),
            cwd: None,
            env: Vec::new(),
        };
        let before = cmd.args.clone();
        let fence = options(&cmd.program, &cmd.args).end;
        append_context(
            &mut cmd,
            args(&[
                "--add-dir=/ctx",
                "-c",
                "developer_instructions=workspace\nsecond line",
            ]),
        );
        assert_eq!(cmd.args[..fence], before[..fence]);
        assert_eq!(cmd.args[fence + 3..], before[fence..]);
        assert_eq!(cmd.args[fence], "--add-dir=/ctx");
        assert_eq!(
            codex_developer_instructions(&cmd.program, &cmd.args).as_deref(),
            Some("copy \"quoted\"\ntext=a\n\nworkspace\nsecond line")
        );
    }

    #[test]
    fn no_codex_override_preserves_provider_defaults_and_skips_shell_text() {
        let mut cmd = CommandSpec {
            program: "codex".into(),
            args: args(&[
                "--config=model='test'",
                "--",
                "--config=developer_instructions=positional",
            ]),
            cwd: None,
            env: Vec::new(),
        };
        let original = cmd.args.clone();
        append_context(&mut cmd, vec![]);
        assert_eq!(cmd.args, original);
        assert!(codex_developer_instructions(&cmd.program, &cmd.args).is_none());
        assert!(codex_developer_instructions(
            "/bin/sh",
            &args(&["-c", "developer_instructions=script", "sh"])
        )
        .is_none());
        append_context(&mut cmd, args(&["-c", "developer_instructions=workspace"]));
        assert_eq!(
            codex_developer_instructions(&cmd.program, &cmd.args).as_deref(),
            Some("workspace")
        );
    }
}
