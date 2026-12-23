//! Notes for C# findings.

use super::{names_any, Sources};
use crate::Finding;

const EXPIRED_ON_PURPOSE: &str =
    "The expiry is skipped where an old token is exchanged for a new one. The refresh token has to limit that by itself.";
const FIXED_LENGTH: &str =
    "Otto's code check: nothing in the pattern repeats without a limit, so matching cannot take long.";
const NO_REPEATED_GROUP: &str =
    "The pattern is fixed and repeats no group, so the time it takes cannot explode.";
const TEST_CODE: &str = "This is test code. Nobody outside can send it a text.";
const TEST_TEXT: &str = "The characters are part of a text in test code and hide no code.";
const TEST_ONLY: &str = "This is test code. It does not run where others can reach it.";
const FORMAT_TEXT: &str =
    "A .NET format text can only place the values it is given. At worst a wrong one makes the call fail.";
const HASH_BY_NAME: &str =
    "The hash is chosen by a name the caller gives, and stronger ones are on offer. The use decides whether it matters.";
const HASH_BESIDE: &str = "The same data is also checked with SHA-256, which is not weak.";
const FIXED_FILE: &str =
    "The path ends in a fixed file name. The rule only sees that the folder is a parameter.";
const VERSION_MARK: &str =
    "The hash only marks the version of an answer (ETag), so a browser knows when to load it again.";
const KEY_NAME: &str = "The hash only gives a public key a short name. Everyone may know the key.";
const OWN_COPY: &str =
    "The formatter only reads back what the same method has just written, to copy an object.";
const DEVELOPMENT_ONLY: &str =
    "The page is only shown where a setting asks for it, as in development.";

/// Why this finding, of any engine, is a note and not a weakness.
pub(super) fn note(src: &mut Sources<'_>, f: &Finding, line: u64) -> Option<&'static str> {
    let rule = f.rule.rsplit('.').next().unwrap_or("");
    if f.rule.starts_with("otto.verifier.csharp.") {
        return match rule {
            "format-string" => Some(FORMAT_TEXT),
            "weak-hash" => hash_note(src, &f.path, line),
            // A password or key in test code may work elsewhere too.
            _ if names_any(rule, &[&["password", "key", "credential"]]) => None,
            _ => is_test_code(src, &f.path).then_some(TEST_ONLY),
        };
    }
    if f.engine != "opengrep" {
        return None;
    }
    match rule {
        "unsafe-path-combine" => {
            if is_test_code(src, &f.path) {
                return Some(TEST_ONLY);
            }
            opens_fixed_file(src, &f.path, line).then_some(FIXED_FILE)
        }
        "insecure-binaryformatter-deserialization" => {
            only_copies(&src.around(&f.path, line, 12)).then_some(OWN_COPY)
        }
        "stacktrace-disclosure" => {
            only_in_development(src, &f.path, line).then_some(DEVELOPMENT_ONLY)
        }
        "jwt-tokenvalidationparameters-no-expiry-validation" => {
            let near = src.around(&f.path, line, 25).to_ascii_lowercase();
            ["refresh", "expired"]
                .iter()
                .any(|w| near.contains(w))
                .then_some(EXPIRED_ON_PURPOSE)
        }
        "regular-expression-dos" | "regular-expression-dos-infinite-timeout" => {
            let end = f.end_line.unwrap_or(line).clamp(line, line + 80);
            if let Some(note) = pattern_note(src, &f.path, line, end) {
                return Some(note);
            }
            is_test_code(src, &f.path).then_some(TEST_CODE)
        }
        "contains-bidirectional-characters" => {
            let text = src.line(&f.path, line);
            (only_in_quotes(&text) && is_test_code(src, &f.path)).then_some(TEST_TEXT)
        }
        _ => None,
    }
}

fn is_test_code(src: &mut Sources<'_>, path: &str) -> bool {
    let folder = path.split(['/', '\\', '.']).any(|part| {
        matches!(part, "test" | "tests") || part.ends_with("Test") || part.ends_with("Tests")
    });
    folder
        || src.lines(path).iter().any(|l| {
            [
                "using Xunit",
                "using NUnit",
                "using Microsoft.VisualStudio.TestTools",
            ]
            .iter()
            .any(|w| l.trim_start().starts_with(w))
        })
}

/// A weak hash that is on offer next to strong ones, or taken together with one.
fn hash_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    if is_test_code(src, path) {
        return Some(TEST_ONLY);
    }
    let password: &[&str] = &["passw", "pwd"];
    if names_any(path, &[password]) || names_any(&src.around(path, line, 6), &[password]) {
        return None;
    }
    // `"MD5" => MD5.Create()`, or `case "MD5":` above the call.
    let text = src.line(path, line);
    let arm = text
        .split_once("=>")
        .is_some_and(|(name, _)| name.contains('"'));
    let case = [line.saturating_sub(1), line]
        .iter()
        .any(|l| src.line(path, *l).contains("case \""));
    let stronger = names_any(&src.around(path, line, 6), &[&["sha256", "sha512"]]);
    if (arm || case) && stronger {
        return Some(HASH_BY_NAME);
    }
    if src.around(path, line, 2).contains("SHA256.Create()") {
        return Some(HASH_BESIDE);
    }
    let near = src.around(path, line, 3);
    if [
        "ExportSubjectPublicKeyInfo(",
        "GetPublicKey(",
        "SubjectKeyIdentifier",
    ]
    .iter()
    .any(|w| near.contains(w))
    {
        return Some(KEY_NAME);
    }
    marks_a_version(src, path, line).then_some(VERSION_MARK)
}

/// The hash becomes an `ETag`, here or at every call of the method around it.
fn marks_a_version(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let tag: &[&str] = &["etag"];
    if names_any(&src.around(path, line, 3), &[tag]) {
        return true;
    }
    let method = (line.saturating_sub(12)..line).rev().find_map(|at| {
        let text = src.line(path, at);
        let head = text.trim_start();
        let declared = ["public ", "private ", "protected ", "internal ", "static "]
            .iter()
            .any(|w| head.starts_with(w));
        let name = head.split('(').next()?.split_whitespace().next_back()?;
        (declared && head.contains('(')).then(|| (at, format!("{name}(")))
    });
    let Some((declared, call)) = method else {
        return false;
    };
    let calls: Vec<u64> = (1..)
        .zip(src.lines(path))
        .filter(|(at, text)| {
            let own = |before: &str| {
                before.ends_with("this.")
                    || !before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.'))
            };
            *at != declared && text.match_indices(&call).any(|(i, _)| own(&text[..i]))
        })
        .map(|(at, _)| at)
        .collect();
    !calls.is_empty()
        && calls
            .iter()
            .all(|at| names_any(&src.around(path, *at, 2), &[tag]))
}

/// Every stream read back in `text` was filled there by the formatter itself.
fn only_copies(text: &str) -> bool {
    let mut read = text
        .split(".Deserialize(")
        .skip(1)
        .map(|rest| rest.split([')', ',']).next().unwrap_or("").trim())
        .peekable();
    read.peek().is_some()
        && read.all(|stream| crate::verifier::polyglot::holds_own_copy(text, stream))
}

/// The path, also when it was put together a few lines above, ends in a fixed file name.
fn opens_fixed_file(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let call = src.call(path, line);
    if ends_in_fixed_file(&call) {
        return true;
    }
    let first = call.split_once('(').and_then(|(_, given)| {
        let given = arguments(given);
        given.first().map(|first| (*first).to_owned())
    });
    let Some(mut name) = first else {
        return false;
    };
    let mut before = line;
    for _ in 0..3 {
        let variable = name.strip_suffix(".FullName").unwrap_or(&name).to_owned();
        if variable.is_empty() || !variable.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return false;
        }
        let set = format!(" {variable} = ");
        let first_line = before.saturating_sub(40).max(1);
        let mut set_at: Vec<u64> = (first_line..before)
            .filter(|at| src.line(path, *at).contains(&set))
            .collect();
        let (Some(at), None) = (set_at.pop(), set_at.pop()) else {
            return false;
        };
        let value = src.call(path, at);
        let Some((_, value)) = value.split_once(&set) else {
            return false;
        };
        let Some((made_by, given)) = value.split_once('(') else {
            return false;
        };
        let given = arguments(given);
        match made_by.trim() {
            "Path.Combine" => {
                let last = given.last().copied().unwrap_or("");
                return is_one_literal(last) || constant(src.lines(path), last).is_some();
            }
            "new FileInfo" => name = given.first().copied().unwrap_or("").to_owned(),
            _ => return false,
        }
        before = at;
    }
    false
}

/// `File.ReadAllText(Path.Combine(folder, "package.json"))`
fn ends_in_fixed_file(call: &str) -> bool {
    let Some((_, given)) = call.split_once("(Path.Combine(") else {
        return false;
    };
    arguments(given)
        .last()
        .is_some_and(|last| is_one_literal(last))
}

/// The line stands in an `if (env.IsDevelopment())`, or in one that asks a variable set from it.
fn only_in_development(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let around = src.around(path, line, 40);
    let mut inner = indent(&src.line(path, line));
    for at in (1..line).rev().take(40) {
        let text = src.line(path, at);
        let code = text.trim();
        if code.is_empty() || code == "{" || indent(&text) >= inner {
            continue;
        }
        inner = indent(&text);
        let Some(test) = code
            .strip_prefix("if (")
            .or_else(|| code.strip_prefix("if("))
        else {
            continue;
        };
        let test = test.trim_end_matches(['{', ' ']);
        let test = test.strip_suffix(')').unwrap_or(test);
        let asks =
            |text: &str| !text.contains('!') && names_any(text, &[&["isdevelopment", "debug"]]);
        let set = format!(" {test} = ");
        let from_setting = around
            .lines()
            .filter_map(|l| l.split_once(&set))
            .any(|(_, value)| asks(value));
        if asks(test) || from_setting {
            return true;
        }
    }
    false
}

/// Every character that turns the reading direction stands between the quotes of this line.
fn only_in_quotes(line: &str) -> bool {
    let turns = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}');
    let (Some(open), Some(close)) = (line.find('"'), line.rfind('"')) else {
        return false;
    };
    let outside = line[..open].contains(turns) || line[close..].contains(turns);
    open < close && !outside && !line.contains("//") && !line.contains("/*")
}

/// What the patterns used from line `first` to `last` allow, when all of them are known.
fn pattern_note(src: &mut Sources<'_>, path: &str, first: u64, last: u64) -> Option<&'static str> {
    let text: String = (first..=last).map(|l| src.line(path, l) + "\n").collect();
    let mut limited = true;
    let mut found = false;
    for (call, index) in [
        ("new Regex(", 0),
        ("Regex.IsMatch(", 1),
        ("Regex.Match(", 1),
        ("Regex.Matches(", 1),
        ("Regex.Replace(", 1),
        ("Regex.Split(", 1),
    ] {
        for (at, _) in text.match_indices(call) {
            let given = *arguments(&text[at + call.len()..]).get(index)?;
            let pattern = if given.contains('"') {
                given.to_owned()
            } else {
                constant(src.lines(path), given)?
            };
            // Text put together at run time can hold anything.
            if !is_one_literal(&pattern) {
                return None;
            }
            let pattern = if pattern.starts_with('@') {
                pattern
            } else {
                pattern.replace(r"\\", r"\")
            };
            if repeats_a_group(&pattern) {
                return None;
            }
            limited &= !repeats_without_limit(&pattern);
            found = true;
        }
    }
    found.then_some(if limited {
        FIXED_LENGTH
    } else {
        NO_REPEATED_GROUP
    })
}

/// The literal of `const string Name = "..";` in this file.
fn constant(lines: &[String], name: &str) -> Option<String> {
    let name = name.rsplit('.').next().unwrap_or(name).trim();
    let start = format!("const string {name} =");
    let mut values = lines.iter().filter_map(|l| l.split_once(&start));
    let (_, value) = values.next()?;
    let value = value.trim().strip_suffix(';')?;
    values.next().is_none().then(|| value.to_owned())
}

/// Where the string that starts at the quote `open` ends, as the index behind its last quote.
fn string_end(text: &str, open: usize) -> Option<usize> {
    let verbatim = text[..open].ends_with('@') || text[..open].ends_with("@$");
    let mut rest = text[open + 1..].char_indices().peekable();
    while let Some((at, c)) = rest.next() {
        match c {
            '\\' if !verbatim => {
                rest.next();
            }
            '"' if verbatim && rest.peek().is_some_and(|(_, next)| *next == '"') => {
                rest.next();
            }
            '"' => return Some(open + 1 + at + 1),
            _ => {}
        }
    }
    None
}

/// The arguments in `text`, which starts behind the opening parenthesis of a call.
fn arguments(text: &str) -> Vec<&str> {
    let mut all = Vec::new();
    let (mut start, mut at, mut depth) = (0, 0, 0usize);
    while let Some(c) = text[at..].chars().next() {
        match c {
            '"' => {
                let Some(end) = string_end(text, at) else {
                    break;
                };
                at = end;
                continue;
            }
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => {
                all.push(text[start..at].trim());
                break;
            }
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                all.push(text[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
        at += c.len_utf8();
    }
    all
}

/// `".."` or `@".."` and nothing else. Not `$".."`.
fn is_one_literal(text: &str) -> bool {
    let text = text.trim();
    let open = usize::from(text.starts_with('@'));
    text[open..].starts_with('"') && string_end(text, open) == Some(text.len())
}

/// The characters of a pattern that are not escaped and not in a `[..]` set.
fn operators(pattern: &str) -> String {
    let mut kept = String::new();
    let mut in_set = false;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
                kept.push('_');
            }
            '[' if !in_set => in_set = true,
            ']' if in_set => {
                in_set = false;
                kept.push('_');
            }
            _ if in_set => {}
            _ => kept.push(c),
        }
    }
    kept
}

fn repeats_a_group(pattern: &str) -> bool {
    let kept = operators(pattern);
    [")*", ")+", "){"].iter().any(|w| kept.contains(w))
}

fn repeats_without_limit(pattern: &str) -> bool {
    let kept = operators(pattern);
    kept.contains(['*', '+']) || kept.contains(",}")
}

#[cfg(test)]
mod tests {
    use super::super::mark_sast;
    use crate::{Check, Finding, FindingRelevance, Severity};
    use std::collections::HashSet;

    /// Whether the finding of Opengrep's rule `rule` on `line` to `end` is still shown.
    fn shown(rule: &str, path: &str, source: &str, line: u64, end: u64) -> bool {
        let rule = format!("csharp.lang.security.{rule}");
        shown_of("opengrep", &rule, path, source, (line, end))
    }

    /// The same for one of Otto's own rules on one line.
    fn own_shown(rule: &str, path: &str, source: &str, line: u64) -> bool {
        let rule = format!("otto.verifier.csharp.{rule}");
        shown_of("otto-verifier", &rule, path, source, (line, line))
    }

    fn shown_of(engine: &str, rule: &str, path: &str, source: &str, lines: (u64, u64)) -> bool {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, source).unwrap();
        let mut all = vec![Finding {
            fingerprint: rule.into(),
            engine: engine.into(),
            check: Check::Sast,
            severity: Severity::Medium,
            root: String::new(),
            path: path.into(),
            line: Some(lines.0),
            end_line: Some(lines.1),
            sarif_source: None,
            rule: rule.into(),
            title: String::new(),
            description: String::new(),
            fix: String::new(),
            cve_ids: Vec::new(),
            cwe_ids: Vec::new(),
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }];
        let rules = serde_json::json!({ "rules": [] });
        mark_sast(
            dir.path(),
            &mut all,
            &rules,
            &HashSet::new(),
            &HashSet::new(),
        );
        all[0].relevance != Some(FindingRelevance::LowConfidence)
    }

    #[test]
    fn tokens_without_expiry_check() {
        let rule = "jwt-tokenvalidationparameters-no-expiry-validation";
        let source = |name: &str| {
            format!("class A\n{{\n  void {name}(string token)\n  {{\n    p.ValidateLifetime = false;\n  }}\n}}\n")
        };
        assert!(!shown(rule, "a.cs", &source("ReadExpiredToken"), 5, 5));
        assert!(!shown(rule, "a.cs", &source("Refresh"), 5, 5));
        assert!(shown(rule, "a.cs", &source("Login"), 5, 5));
    }

    #[test]
    fn patterns_that_cannot_run_long() {
        let rule = "regular-expression-dos";
        let method = |body: &str| {
            format!("class A {{\n  const string Color = \"^#[0-9a-f]{{6}}$\";\n  bool Is(string s) {{\n    return {body};\n  }}\n}}\n")
        };
        for body in [
            "Regex.IsMatch(s, Color)",
            "Regex.Match(s, \"^[a-z]{2,8}$\").Success",
            "Regex.IsMatch(s, @\"^\\d+-\\d+$\")",
            "new Regex(\"^[(+*]?a$\").IsMatch(s)",
        ] {
            assert!(!shown(rule, "a.cs", &method(body), 3, 5), "{body}");
        }
        for body in [
            "Regex.IsMatch(s, \"^(a+)+$\")",
            "Regex.IsMatch(s, @\"^(\\w+\\s?)*$\")",
            "Regex.IsMatch(s, \"^\\\\[(a+)+$\")",
            "Regex.IsMatch(s, _settings.Pattern)",
            "Regex.IsMatch(s, \"^\" + prefix)",
            "Regex.IsMatch(s, $\"^{prefix}$\")",
            "Regex.IsMatch(s, Color) && Regex.IsMatch(s, other)",
        ] {
            assert!(shown(rule, "a.cs", &method(body), 3, 5), "{body}");
        }
    }

    #[test]
    fn findings_in_test_code() {
        let rule = "regular-expression-dos";
        let class = "class A {\n  bool Is(string s) { return Regex.IsMatch(s, \"^(a+)+$\"); }\n}\n";
        assert!(shown(rule, "src/A.cs", class, 2, 2));
        assert!(!shown(rule, "Shop.Tests/A.cs", class, 2, 2));
        let xunit = format!("using Xunit;\n{class}");
        assert!(!shown(rule, "src/A.cs", &xunit, 3, 3));

        let bidi = "contains-bidirectional-characters";
        let text = "class A {\n  string S = \"\u{202e}gnp.exe\";\n  int i; \u{202e} string T = \"a\";\n}\n";
        assert!(!shown(bidi, "Shop.Tests/A.cs", text, 2, 2));
        assert!(shown(bidi, "Shop.Tests/A.cs", text, 3, 3));
        assert!(shown(bidi, "src/A.cs", text, 2, 2));
    }

    #[test]
    fn format_texts_are_harmless() {
        let class = "class A {\n  string F(string s) { return string.Format(s, 1); }\n}\n";
        assert!(!own_shown("format-string", "a.cs", class, 2));
        assert!(own_shown("open-redirect", "a.cs", class, 2));
    }

    #[test]
    fn hashes_on_offer_next_to_strong_ones() {
        let pick = |class: &str| {
            format!("class {class} {{\n  HashAlgorithm Pick(string token, string name) => name switch {{\n    \"MD5\" => MD5.Create(),\n    \"SHA256\" => SHA256.Create(),\n  }};\n}}\n")
        };
        assert!(!own_shown("weak-hash", "a.cs", &pick("Hashes"), 3));
        assert!(own_shown("weak-hash", "a.cs", &pick("PasswordHashes"), 3));
        let both = "class A {\n  void Check(string signature) {\n    var a = SHA256.Create();\n    var b = MD5.Create();\n  }\n}\n";
        assert!(!own_shown("weak-hash", "a.cs", both, 4));
        let alone = both.replace("SHA256", "Aes");
        assert!(own_shown("weak-hash", "a.cs", &alone, 4));
        assert!(!own_shown("weak-hash", "UnitTest/a.cs", &alone, 4));
        let key = "class A {\n  byte[] Key(string password) {\n    var a = SHA256.Create();\n    return MD5.HashData(Bytes(password));\n  }\n}\n";
        assert!(own_shown("weak-hash", "a.cs", key, 4));
    }

    #[test]
    fn hashes_that_protect_nothing() {
        let class = |line: &str| {
            format!("class A {{\n  void Send(Stream s) {{\n    var {line} = Hash(s);\n    Write(s);\n  }}\n\n\n  private string Hash(Stream s)\n  {{\n    using var md5 = MD5.Create();\n    return Text(md5.ComputeHash(s));\n  }}\n}}\n")
        };
        assert!(!own_shown("weak-hash", "a.cs", &class("eTag"), 10));
        assert!(own_shown("weak-hash", "a.cs", &class("token"), 10));
        let twice = class("eTag").replace("Write(s);", "Write(s);\n\n\n\n    Login(Hash(s));");
        assert!(own_shown("weak-hash", "a.cs", &twice, 14));
        let key = |bytes: &str| {
            format!("class A {{\n  string Id(RSA key) {{\n    return Hex(SHA1.HashData({bytes}));\n  }}\n}}\n")
        };
        let public = key("key.ExportSubjectPublicKeyInfo()");
        assert!(!own_shown("weak-hash", "a.cs", &public, 3));
        let private = key("key.ExportPkcs8PrivateKey()");
        assert!(own_shown("weak-hash", "a.cs", &private, 3));
    }

    #[test]
    fn queries_in_test_code() {
        let class = "class A {\n  void F(string s) { new SqlCommand(s, c); }\n}\n";
        assert!(!own_shown(
            "sql-injection",
            "test/Shop.Tests/a.cs",
            class,
            2
        ));
        assert!(own_shown("sql-injection", "src/Shop/a.cs", class, 2));
        let password = "hardcoded-password";
        assert!(own_shown(password, "test/Shop.Tests/a.cs", class, 2));
    }

    #[test]
    fn objects_copied_through_memory() {
        let rule = "insecure-binaryformatter-deserialization";
        let copy = |stream: &str, more: &str| {
            format!("class A {{\n  object Copy(object o, byte[] sent) {{\n    using var m = {stream};\n    var f = new BinaryFormatter();\n    f.Serialize(m, o);\n    {more}\n    return f.Deserialize(m);\n  }}\n}}\n")
        };
        assert!(!shown(
            rule,
            "a.cs",
            &copy("new MemoryStream()", "m.Position = 0;"),
            4,
            4
        ));
        for (stream, more) in [
            ("new MemoryStream(sent)", ""),
            ("new MemoryStream()", "m.Write(sent, 0, sent.Length);"),
            ("new MemoryStream()", "f.Deserialize(other);"),
        ] {
            assert!(shown(rule, "a.cs", &copy(stream, more), 4, 4), "{more}");
        }
    }

    #[test]
    fn paths_put_together_above_the_call() {
        let rule = "filesystem.unsafe-path-combine.unsafe-path-combine";
        let read = |last: &str, more: &str| {
            format!("class A {{\n  const string Name = \"a.json\";\n  string Read(string dir, string given) {{\n    var file = Path.Combine(dir, {last});\n    {more}\n    return File.ReadAllText(file);\n  }}\n}}\n")
        };
        assert!(!shown(rule, "a.cs", &read("\"package.json\"", ""), 6, 6));
        assert!(!shown(rule, "a.cs", &read("Name", ""), 6, 6));
        assert!(shown(rule, "a.cs", &read("given", ""), 6, 6));
        let other = "file = Path.Combine(dir, given);";
        assert!(shown(rule, "a.cs", &read("Name", other), 6, 6));
        let info = read("Name", "var info = new FileInfo(file);");
        let info = info.replace("ReadAllText(file)", "ReadAllText(info.FullName)");
        assert!(!shown(rule, "a.cs", &info, 6, 6));
    }

    #[test]
    fn paths_with_a_fixed_file_name() {
        let rule = "filesystem.unsafe-path-combine.unsafe-path-combine";
        let read = |last: &str| {
            format!("class A {{\n  string Read(string dir, string name) {{\n    return File.ReadAllText(Path.Combine(dir, {last}));\n  }}\n}}\n")
        };
        assert!(!shown(rule, "a.cs", &read("\"package.json\""), 3, 3));
        for last in ["name", "$\"{name}.json\"", "\"a\" + name"] {
            assert!(shown(rule, "a.cs", &read(last), 3, 3), "{last}");
        }
        assert!(!shown(rule, "Shop.UnitTests/a.cs", &read("name"), 3, 3));
        assert!(shown(rule, "Shop.Latest/a.cs", &read("name"), 3, 3));
    }

    #[test]
    fn error_pages_for_development() {
        let rule = "stacktrace-disclosure.stacktrace-disclosure";
        let setup = |before: &str, test: &str| {
            format!("class A {{\n  void Configure(IApp app) {{\n    {before}\n    if ({test})\n    {{\n      app.UseDeveloperExceptionPage();\n    }}\n  }}\n}}\n")
        };
        let flag = "var details = options.Details || env.IsDevelopment();";
        assert!(!shown(
            rule,
            "a.cs",
            &setup("", "env.IsDevelopment()"),
            6,
            6
        ));
        assert!(!shown(rule, "a.cs", &setup(flag, "details"), 6, 6));
        assert!(shown(
            rule,
            "a.cs",
            &setup("", "!env.IsDevelopment()"),
            6,
            6
        ));
        assert!(shown(rule, "a.cs", &setup(flag, "started"), 6, 6));
        let always = "class A {\n  void Configure(IApp app) {\n    if (env.IsDevelopment()) { Log(); }\n    app.UseDeveloperExceptionPage();\n  }\n}\n";
        assert!(shown(rule, "a.cs", always, 4, 4));
    }
}
