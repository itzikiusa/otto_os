//! Go weaknesses whose proof is in another file of the project: a session cookie whose Secure flag
//! comes from an option that is off by default, a template whose text holds something a helper read
//! from the request, and a cookie store that keeps its defaults.
//!
//! The evaluator reads one file at a time and leaves a [Question] where it cannot decide. Only
//! when there is one, the Go files of the project are read, once. Doubt means no finding.

use super::eval::SinkObservation;
use super::go_safety::{is_secure_option, names_secure_flag, words_of};
use super::polyglot_detectors::is_plain_ident;
use super::{FileMethodAnalyses, VerifyOptions};
use globset::GlobSet;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// What one function leaves open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Question {
    /// Is this option, such as `conf.Session.CookieSecure`, off by default?
    Option(String),
    /// Which option do callers pass as this parameter?
    Parameter {
        function: String,
        index: usize,
        count: usize,
    },
    /// Does this function of the same package return a part of the request?
    TemplateText(String),
    /// Does the project turn on HttpOnly for its cookie store?
    CookieStore,
}

impl Question {
    fn finding(&self, line: u64) -> SinkObservation {
        let (cwe, rule_id, message) = match self {
            Self::Option(_) | Self::Parameter { .. } => (
                "CWE-614",
                "otto.verifier.go.cookie-secure-off-by-default",
                "The Secure flag of the session cookie comes from an option that is off by default, so the cookie can travel over plain HTTP.",
            ),
            Self::TemplateText(_) => (
                "CWE-94",
                "otto.verifier.go.template-injection",
                "Text from the request becomes part of the template source, so a client can run template code.",
            ),
            Self::CookieStore => (
                "CWE-1004",
                "otto.verifier.go.cookie-without-httponly",
                "The session cookie store leaves HttpOnly off, so any script on a page can read the login cookie.",
            ),
        };
        SinkObservation {
            line,
            cwe,
            rule_id,
            message,
        }
    }
}

/// Longest call that is read to its end.
const MAX_CALL: usize = 4_000;
/// Lines read for the parameters of a function.
const MAX_HEAD: usize = 40;
/// Folders with code that is not part of the program.
const TOOLING: &[&str] = &[
    "test", "tests", "testing", "testutil", "testdata", "e2e", "mock", "mocks", "example",
    "examples", "docs",
];
/// Words that do not tell one group of options from another.
const GENERAL: &[&str] = &[
    "config", "conf", "cfg", "setting", "settings", "option", "options", "opts", "server", "app",
    "type", "struct", "var", "return",
];
/// Cookies themselves, whose `Secure` field is no option.
const COOKIES: &[&str] = &[
    "http.Cookie{",
    "sessions.Options{",
    "session.CookieOptions{",
];
/// Reads text that the client chose.
const REQUEST_TEXT: &[&str] = &[
    ".Header.Get(",
    ".GetHeader(",
    ".URL.Query().Get(",
    ".URL.RawQuery",
    ".Query(\"",
    ".FormValue(",
    ".PostFormValue(",
    ".PathValue(",
];

/// The findings by file. `files` are the files of this scan; a scan of a few files still reads
/// the others, because the answer may be there.
pub(super) fn answers(
    root: &Path,
    files: &[(String, PathBuf)],
    analyses: &HashMap<String, FileMethodAnalyses>,
    opts: &VerifyOptions<'_>,
    excludes: Option<&GlobSet>,
) -> HashMap<String, Vec<SinkObservation>> {
    let mut asked: Vec<(&str, u64, &Question)> = Vec::new();
    for (rel, _) in files.iter().filter(|(rel, _)| is_program_code(rel)) {
        for (_, analysis) in analyses.get(rel).into_iter().flatten() {
            for (line, question) in &analysis.go_questions {
                let entry = (rel.as_str(), *line, question);
                if !asked.contains(&entry) {
                    asked.push(entry);
                }
            }
        }
    }
    let mut found: HashMap<String, Vec<SinkObservation>> = HashMap::new();
    if asked.is_empty() {
        return found;
    }
    let everything = opts
        .selected_files
        .map(|_| super::collect_target_files(root, None, None, excludes, opts.cancel));
    let names: Vec<&str> = asked
        .iter()
        .filter_map(|(_, _, question)| match question {
            Question::Parameter { function, .. } => Some(function.as_str()),
            Question::TemplateText(helper) => Some(helper.as_str()),
            _ => None,
        })
        .collect();
    let mut project = Project::default();
    for (rel, path) in everything.as_deref().unwrap_or(files) {
        if super::is_cancelled(opts.cancel) {
            return found;
        }
        if is_program_code(rel) {
            project.add(rel, path, &names);
        }
    }
    let is_flag =
        |question: &Question| matches!(question, Question::Option(_) | Question::Parameter { .. });
    if asked.iter().any(|(_, _, question)| is_flag(question)) {
        project.add_callers();
    }
    let mut options: HashMap<String, bool> = HashMap::new();
    for (rel, line, question) in asked {
        let is_weak = match question {
            Question::Option(option) => project.is_off(option, &mut options),
            Question::Parameter {
                function,
                index,
                count,
            } => project.callers_leave_off(function, *index, *count, &mut options),
            Question::TemplateText(helper) => project.returns_request_text(rel, helper),
            Question::CookieStore => !project.sets_http_only,
        };
        if is_weak {
            let findings = found.entry(rel.to_owned()).or_default();
            findings.push(question.finding(line));
        }
    }
    found
}

fn is_program_code(rel: &str) -> bool {
    let folder = folder_of(rel);
    rel.ends_with(".go")
        && !rel.ends_with("_test.go")
        && !folder.split('/').any(|part| TOOLING.contains(&part))
}

fn folder_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn read(path: &Path) -> Option<String> {
    let info = std::fs::symlink_metadata(path).ok()?;
    if !info.is_file() || info.len() > super::MAX_SOURCE_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// The files that can answer a question.
#[derive(Debug, Default)]
struct Project {
    sources: Vec<(String, String)>,
    /// Files with default settings that are built into the program.
    settings: Vec<String>,
    sets_http_only: bool,
    /// Functions with a parameter for a Secure flag.
    takes_flag: Vec<String>,
    /// Files that say nothing about the flag themselves.
    skipped: Vec<(String, PathBuf)>,
}

impl Project {
    fn add(&mut self, rel: &str, path: &Path, names: &[&str]) {
        let Some(source) = read(path) else {
            return;
        };
        let built_in = source
            .lines()
            .filter_map(|line| line.strip_prefix("//go:embed "))
            .flat_map(str::split_whitespace)
            .map(|name| name.trim_matches('"'));
        for name in built_in {
            let is_inside = Path::new(name)
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
            let is_config = [".ini", ".toml", ".yml", ".yaml", ".json"]
                .iter()
                .any(|end| name.ends_with(end));
            if is_inside && is_config {
                self.settings.extend(read(&path.with_file_name(name)));
            }
        }
        let has = |text: &str| source.contains(text);
        self.sets_http_only |= has("HttpOnly") && has("Options");
        if has("ecure") {
            let lines: Vec<&str> = source.lines().collect();
            for (at, _) in lines
                .iter()
                .enumerate()
                .filter(|(_, l)| l.starts_with("func "))
            {
                let head = function_head(&lines[at..]);
                let head = head.filter(|(_, names)| names.iter().any(|n| names_secure_flag(n)));
                self.takes_flag.extend(head.map(|(name, _)| name));
            }
        }
        if has("ecure") || has("ECURE") || names.iter().any(|name| source.contains(*name)) {
            self.sources.push((rel.to_owned(), source));
        } else {
            self.skipped.push((rel.to_owned(), path.to_owned()));
        }
    }

    /// `NewMiddleware(true)` turns the flag on without a word about it.
    fn add_callers(&mut self) {
        let calls: Vec<String> = self.takes_flag.iter().map(|f| format!("{f}(")).collect();
        for (rel, path) in std::mem::take(&mut self.skipped) {
            if calls.is_empty() {
                return;
            }
            let source = read(&path).filter(|text| calls.iter().any(|call| text.contains(call)));
            self.sources.extend(source.map(|source| (rel, source)));
        }
    }

    /// The project declares the option as a plain bool and nothing turns it on or computes it.
    fn is_off(&self, option: &str, known: &mut HashMap<String, bool>) -> bool {
        if let Some(off) = known.get(option) {
            return *off;
        }
        // While the question is open, a value that is handed on to itself changes nothing.
        known.insert(option.to_owned(), true);
        let setting = Setting::new(option);
        let mut declared = false;
        let mut changed = self
            .settings
            .iter()
            .any(|text| text.lines().any(|line| setting.is_on_in_config(line)));
        for (_, source) in &self.sources {
            if changed {
                break;
            }
            let lines: Vec<&str> = source.lines().collect();
            for (at, line) in lines.iter().enumerate() {
                if !line.contains("ecure") && !line.contains("ECURE") {
                    continue;
                }
                match setting.fact(&lines, at) {
                    Fact::Nothing => {}
                    Fact::Declared => declared = true,
                    Fact::Passed {
                        function,
                        index,
                        count,
                    } if self.callers_leave_off(&function, index, count, known) => {}
                    Fact::Passed { .. } | Fact::Changed => {
                        changed = true;
                        break;
                    }
                }
            }
        }
        let off = declared && !changed;
        if !off {
            // They may have counted on this one.
            known.retain(|_, off| !*off);
        }
        known.insert(option.to_owned(), off);
        off
    }

    /// Every caller passes an option that is off by default.
    fn callers_leave_off(
        &self,
        function: &str,
        index: usize,
        count: usize,
        known: &mut HashMap<String, bool>,
    ) -> bool {
        let passed = self.passed_options(function, index, count);
        !passed.is_empty() && passed.iter().all(|option| self.is_off(option, known))
    }

    /// The options that callers of `function` pass at `index`. Empty when a call passes anything else.
    fn passed_options(&self, function: &str, index: usize, count: usize) -> Vec<String> {
        let call = format!("{function}(");
        let mut passed = Vec::new();
        for (_, source) in &self.sources {
            for (at, _) in source.match_indices(&call) {
                let before = &source[..at];
                let line = before.rsplit('\n').next().unwrap_or("");
                let longer_name = before.ends_with(|c: char| c.is_alphanumeric() || c == '_');
                if longer_name || line.starts_with("func ") || line.trim_start().starts_with("//") {
                    continue;
                }
                // Another function of that name takes other arguments.
                let args = call_arguments(&source[at + call.len()..]).unwrap_or_default();
                if args.len() != count {
                    continue;
                }
                match args.get(index) {
                    Some(option) if is_secure_option(option) => passed.push((*option).to_owned()),
                    _ => return Vec::new(),
                }
            }
        }
        passed
    }

    fn returns_request_text(&self, rel: &str, helper: &str) -> bool {
        let head = format!("\nfunc {helper}(");
        self.sources
            .iter()
            .filter(|(other, _)| folder_of(other) == folder_of(rel))
            .filter_map(|(_, source)| source.split_once(&head)?.1.split("\n}").next())
            .any(hands_on_request)
    }
}

/// `return strings.TrimRight(r.Header.Get("X-Prefix"), "/")`, directly or through a variable. False
/// when the function looks at the text in a way that may limit it.
fn hands_on_request(function: &str) -> bool {
    let limits = [
        "Escape", "scape(", "Sanit", "sanit", "regexp", "Match", "Valid", "valid", "Atoi", "Parse",
        "switch ",
    ];
    if limits.iter().any(|limit| function.contains(limit)) {
        return false;
    }
    let reads = |text: &str| REQUEST_TEXT.iter().any(|read| text.contains(read));
    let holders: Vec<&str> = function
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(_, value)| reads(value))
        .map(|(name, _)| name.trim().trim_end_matches(':').trim())
        .collect();
    function
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("return "))
        .any(|value| {
            let mut words = value.split(|c: char| !(c.is_alphanumeric() || c == '_'));
            reads(value) || words.any(|word| !word.is_empty() && holders.contains(&word))
        })
}

/// The arguments of a call, from the text after its `(`.
fn call_arguments(text: &str) -> Option<Vec<&str>> {
    let mut args = Vec::new();
    let (mut depth, mut start, mut quote) = (0usize, 0usize, None);
    for (at, c) in text.char_indices().take(MAX_CALL) {
        match c {
            _ if quote.is_some() => {
                if quote == Some(c) {
                    quote = None;
                }
            }
            '"' | '`' | '\'' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => {
                args.push(text[start..at].trim());
                args.retain(|arg| !arg.is_empty());
                return Some(args);
            }
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                args.push(text[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    None
}

/// The name of a function and those of its parameters, from its first lines. None when it takes any
/// number of arguments.
fn function_head(lines: &[&str]) -> Option<(String, Vec<String>)> {
    let head = lines[..lines.len().min(MAX_HEAD)].join("\n");
    let rest = head.strip_prefix("func ")?;
    let rest = match rest.strip_prefix('(') {
        Some(owner) => owner.split_once(") ")?.1,
        None => rest,
    };
    let (name, list) = rest.split_once('(')?;
    let names: Vec<String> = call_arguments(list)?
        .iter()
        .filter_map(|parameter| parameter.split_whitespace().next())
        .map(str::to_owned)
        .collect();
    let is_open = list.split(')').next().is_some_and(|l| l.contains("..."));
    (is_plain_ident(name) && !is_open).then(|| (name.to_owned(), names))
}

/// `value` on line `at` is a parameter of the function around it, as the caller passed it.
fn passed_value(lines: &[&str], at: usize, value: &str) -> Option<Fact> {
    let start = lines[..=at]
        .iter()
        .rposition(|line| line.starts_with("func "))?;
    let assigned = format!("{value} = ");
    let is_other = |line: &&str| line.starts_with('}') || line.contains(&assigned);
    if lines[start..at].iter().any(is_other) {
        return None;
    }
    let (function, names) = function_head(&lines[start..])?;
    Some(Fact::Passed {
        index: names.iter().position(|name| name == value)?,
        count: names.len(),
        function,
    })
}

/// The line up to its comment.
fn without_comment(line: &str) -> &str {
    let (mut quote, mut escaped) = (None, false);
    for (at, c) in line.char_indices() {
        match quote {
            Some(_) if escaped => escaped = false,
            Some('"') if c == '\\' => escaped = true,
            Some(open) => {
                if open == c {
                    quote = None;
                }
            }
            None if matches!(c, '"' | '`') => quote = Some(c),
            None if line[at..].starts_with("//") => return &line[..at],
            None => {}
        }
    }
    line
}

/// The names in a line of code or a key in a text, such as `c.Session.Secure` or `cookie-secure`, with
/// the place where each starts.
fn paths(line: &str) -> Vec<(usize, &str)> {
    let is_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '-');
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(start) = line[at..].find(is_part) {
        let start = at + start;
        let len = line[start..]
            .find(|c: char| !is_part(c))
            .unwrap_or(line.len() - start);
        at = start + len;
        found.push((start, &line[start..at]));
    }
    found
}

/// The line that opens the block around line `at`: gofmt indents by depth.
fn opening<'t>(lines: &[&'t str], at: usize) -> &'t str {
    let depth = |line: &str| line.len() - line.trim_start().len();
    let own = depth(lines[at]);
    lines[..at]
        .iter()
        .rev()
        .find(|line| !line.trim().is_empty() && depth(line) < own)
        .copied()
        .unwrap_or("")
}

fn telling(words: &[String]) -> Vec<&str> {
    words
        .iter()
        .map(String::as_str)
        .filter(|word| word.len() > 2 && !GENERAL.contains(word))
        .collect()
}

/// Code without its texts has the word `true`.
fn has_true(code: &str) -> bool {
    code.split(['"', '`'])
        .step_by(2)
        .flat_map(|part| part.split(|c: char| !(c.is_alphanumeric() || c == '_')))
        .any(|word| word == "true")
}

/// A value that leaves the option off unless someone sets it.
fn stays_off(value: &str) -> bool {
    let value = value.trim().trim_end_matches([',', '}', ' ']);
    value.is_empty()
        || value.starts_with(['"', '`'])
        || value.contains("false")
        || value.ends_with("== \"true\"")
        || value.ends_with("MustBool()")
        || (value.contains("GetBool(\"") && !value.contains(','))
        || is_secure_option(value)
}

#[derive(Debug, PartialEq, Eq)]
enum Fact {
    Nothing,
    Declared,
    /// Set to this parameter of a function.
    Passed {
        function: String,
        index: usize,
        count: usize,
    },
    /// Turned on, or set to something that is not known.
    Changed,
}

/// An option as other code may write it: `CookieSecure`, `COOKIE_SECURE`, `cookie-secure`.
#[derive(Debug)]
struct Setting {
    name: String,
    /// The name is only `Secure`, so what it belongs to matters.
    is_general: bool,
    owner: Vec<String>,
}

impl Setting {
    fn new(path: &str) -> Self {
        let (owner, last) = path.rsplit_once('.').unwrap_or(("", path));
        let words = words_of(last);
        Self {
            name: words.concat(),
            is_general: words.len() == 1,
            owner: words_of(owner),
        }
    }

    /// The words before the name when `path` ends in it.
    fn words_before(&self, path: &str) -> Option<Vec<String>> {
        let (owner, last) = path.rsplit_once('.').unwrap_or(("", path));
        let words = words_of(last);
        let at = (0..words.len()).find(|&at| words[at..].concat() == self.name)?;
        let mut before = words_of(owner);
        before.extend_from_slice(&words[..at]);
        Some(before)
    }

    /// `session.csrf.secure` is another option than `session.secure`.
    fn is_same(&self, before: &[String]) -> bool {
        let is_form_token = |word: &String| word.contains("csrf") || word.contains("xsrf");
        if before.iter().any(is_form_token) {
            return false;
        }
        let (own, other) = (telling(&self.owner), telling(before));
        !self.is_general
            || own.is_empty()
            || other.is_empty()
            || own
                .iter()
                .any(|a| other.iter().any(|b| a.contains(b) || b.contains(a)))
    }

    /// `COOKIE_SECURE = true`
    fn is_on_in_config(&self, line: &str) -> bool {
        let line = line.trim_start();
        !line.starts_with(['#', ';'])
            && has_true(line)
            && paths(line)
                .iter()
                .any(|(_, path)| self.words_before(path).is_some())
    }

    /// What line `at` says about the option.
    fn fact(&self, lines: &[&str], at: usize) -> Fact {
        let code = without_comment(lines[at]);
        let mut fact = Fact::Nothing;
        for (start, path) in paths(code) {
            let Some(mut before) = self.words_before(path) else {
                continue;
            };
            let starts_line = code[..start]
                .trim_start_matches(['"', ' ', '\t'])
                .is_empty();
            let around = opening(lines, at);
            if before.is_empty() && starts_line {
                before = words_of(around);
            }
            if !self.is_same(&before) {
                continue;
            }
            let after = code[start + path.len()..]
                .trim_start_matches(['"', '`'])
                .trim_start();
            let is_type = after.strip_prefix("bool").is_some_and(|rest| {
                !rest.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '('))
            });
            if is_type && starts_line {
                let is_on = ["efault:\"true", "efault=true"]
                    .iter()
                    .any(|tag| after.contains(tag));
                if is_on {
                    return Fact::Changed;
                }
                fact = Fact::Declared;
                continue;
            }
            let keyed = after.strip_prefix(':').filter(|v| !v.starts_with('='));
            let is_cookie = |text: &str| COOKIES.iter().any(|cookie| text.contains(cookie));
            if keyed.is_some() && (is_cookie(&code[..start]) || starts_line && is_cookie(around)) {
                continue;
            }
            // `c.SetCookie(…, conf.CookieSecure, true)` reads the option; `true` is HttpOnly.
            if code[..start].contains("SetCookie(") {
                continue;
            }
            let assigned = after.strip_prefix('=').filter(|v| !v.starts_with('='));
            let is_changed = match keyed.or(assigned) {
                // `{Secure: c.Secure, Path: "/"}` goes on with the next field.
                Some(value) => {
                    let end = value.find(',').unwrap_or(value.len());
                    let end = if value[..end].contains('(') {
                        value.len()
                    } else {
                        end
                    };
                    let value = &value[..end];
                    // `&middleware{secure: secure}`
                    let name = value.trim().trim_end_matches([',', '}', ')', ' ']);
                    if is_plain_ident(name) && names_secure_flag(name) {
                        if let Some(passed) = passed_value(lines, at, name) {
                            return passed;
                        }
                    }
                    has_true(value) || !stays_off(value)
                }
                None => {
                    // `SetDefault("cookie.secure", true)`, `BoolVar(&c.Secure, "secure", true, "…")`,
                    // `Key("COOKIE_SECURE").MustBool(true)`
                    let packed: String = after.chars().filter(|c| !c.is_whitespace()).collect();
                    packed.contains(",true") || packed.contains("(true") || {
                        // `&cli.BoolFlag{` with the name on one line and the value on another
                        let is_name = code.trim_start().starts_with("Name:");
                        let fields = lines[at + 1..].iter().take(8);
                        is_name
                            && fields
                                .take_while(|line| !line.trim_start().starts_with('}'))
                                .any(|line| {
                                    line.trim_start().starts_with("Value:") && has_true(line)
                                })
                    }
                }
            };
            if is_changed {
                return Fact::Changed;
            }
        }
        fact
    }
}

#[cfg(test)]
mod tests {
    use super::super::{verify_sast_findings_with_options, VerifyOptions};
    use crate::Finding;

    /// The findings of this file's rules as "rule path:line".
    fn found_in(files: &[(&str, &str)], selected: Option<&[String]>) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        for (name, source) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, source).unwrap();
        }
        let mut findings = Vec::new();
        let opts = VerifyOptions {
            augment: true,
            selected_files: selected,
            ..VerifyOptions::default()
        };
        verify_sast_findings_with_options(dir.path(), &mut findings, &opts);
        let rules = [
            "cookie-secure-off-by-default",
            "template-injection",
            "cookie-without-httponly",
        ];
        let mut found: Vec<String> = findings
            .iter()
            .filter_map(|f| {
                let rule = f.rule.strip_prefix("otto.verifier.go.")?;
                rules
                    .contains(&rule)
                    .then(|| format!("{rule} {}:{}", f.path, f.line.unwrap()))
            })
            .collect();
        found.sort();
        found
    }

    fn found(files: &[(&str, &str)]) -> Vec<String> {
        found_in(files, None)
    }

    const LOGIN: &str = r#"package web

import "net/http"

func (h Handler) login(w http.ResponseWriter, token string) {
	http.SetCookie(w, &http.Cookie{
		Name:   "session",
		Value:  token,
		Secure: h.config.Secure,
	})
}
"#;
    const CONFIG: &str = r#"package config

type SessionConfig struct {
	Domain string `json:"domain"`
	Secure bool   `json:"secure,omitempty"`
}

type CSRFConfig struct {
	Secure bool
}

func setDefaults(v *viper.Viper) {
	v.SetDefault("session.csrf.secure", true)
}
"#;
    const COOKIE: &str = "cookie-secure-off-by-default web/login.go:6";

    #[test]
    fn cookie_option_that_is_off_by_default() {
        let project =
            |config: &str| found(&[("web/login.go", LOGIN), ("config/config.go", config)]);
        assert_eq!(project(CONFIG), [COOKIE]);
        // Read from settings that hold nothing at first.
        for off in [
            "\tc.Secure = false",
            "\tc.Secure = os.Getenv(\"SECURE\") == \"true\"",
            "\tc.Secure = other.Session.CookieSecure",
            "\t// Secure: true is the better choice.",
            "\thttp.SetCookie(w, &http.Cookie{Name: \"theme\", Secure: true, HttpOnly: true})",
            "\tflag.BoolVar(&c.Secure, \"secure\", false, \"set to true behind TLS\")",
        ] {
            let config = format!("{CONFIG}\nfunc load(c *SessionConfig) {{\n{off}\n}}\n");
            assert_eq!(project(&config), [COOKIE], "{off}");
        }
        for on in [
            "\tc.Secure = true",
            "\tc.Secure = strings.HasPrefix(c.URL, \"https://\")",
            "\treturn SessionConfig{Secure: true}",
            "\treturn SessionConfig{\n\t\tSecure: true,\n\t}",
            "\tv.SetDefault(\"session.secure\", true)",
            "\tflag.BoolVar(&c.Secure, \"secure\", true, \"send it over HTTPS only\")",
            "\tc.Secure = section.Key(\"SECURE\").MustBool(true)",
            "\treturn &cli.BoolFlag{\n\t\tName:  \"session-secure\",\n\t\tValue: true,\n\t}",
        ] {
            let config = format!("{CONFIG}\nfunc load(c *SessionConfig) {{\n{on}\n}}\n");
            assert!(project(&config).is_empty(), "{on}");
        }
        let tagged = CONFIG.replace("secure,omitempty\"", "secure\" default:\"true\"");
        assert!(project(&tagged).is_empty());
        // Nobody knows what an option of a library starts with.
        assert!(found(&[("web/login.go", LOGIN)]).is_empty());
    }

    #[test]
    fn only_session_cookies_and_options_named_secure_count() {
        let project = |login: &str| found(&[("web/login.go", login), ("config/config.go", CONFIG)]);
        for safe in [
            LOGIN.replace("\"session\"", "\"theme\""),
            LOGIN.replace("token,", "\"\","),
            LOGIN.replace("h.config.Secure", "r.TLS != nil"),
            LOGIN.replace("h.config.Secure", "h.config.EnableHTTPS"),
            LOGIN.replace("h.config.Secure", "!h.config.Insecure"),
            LOGIN.replace("h.config.Secure", "isSecure(r)"),
        ] {
            assert!(project(&safe).is_empty(), "{safe}");
        }
        assert!(found(&[("test/login.go", LOGIN), ("config/config.go", CONFIG)]).is_empty());
    }

    #[test]
    fn session_store_and_gin_cookies_with_an_option() {
        let store = "package web\n\nfunc setUp(store sessions.Store) {\n\tstore.Options(sessions.Options{\n\t\tMaxAge: 3600,\n\t\tSecure: conf.Session.CookieSecure,\n\t})\n}\n";
        let gin = "package web\n\nfunc login(c *gin.Context, token string) {\n\tc.SetCookie(\"session\", token, 3600, \"/\", \"\", conf.Session.CookieSecure, true)\n}\n";
        let conf = "package conf\n\nvar Session struct {\n\tCookieSecure bool\n}\n";
        let embed =
            "package conf\n\nimport _ \"embed\"\n\n//go:embed app.ini\nvar defaults []byte\n";
        for (source, line) in [(store, 4), (gin, 4)] {
            let project = |ini: &str| {
                found(&[
                    ("web/a.go", source),
                    ("conf/conf.go", conf),
                    ("conf/embed.go", embed),
                    ("conf/app.ini", ini),
                ])
            };
            let expected = format!("cookie-secure-off-by-default web/a.go:{line}");
            assert_eq!(project("[session]\nCOOKIE_SECURE = false\n"), [expected]);
            assert!(project("[session]\nCOOKIE_SECURE = true\n").is_empty());
        }
        let removed = store.replace("3600", "-1");
        assert!(found(&[("web/a.go", removed.as_str()), ("conf/conf.go", conf)]).is_empty());
    }

    #[test]
    fn cookie_flag_that_callers_pass() {
        let cookie = "package auth\n\nimport \"net/http\"\n\nfunc SetCookie(w http.ResponseWriter, token string, secure bool) {\n\thttp.SetCookie(w, &http.Cookie{Name: \"session\", Value: token, Secure: secure})\n}\n";
        let conf = "package conf\n\ntype Server struct {\n\tSecureCookie bool\n}\n";
        let project = |call: &str| {
            let api = format!(
                "package api\n\nfunc (a *API) login(w http.ResponseWriter) {{\n\t{call}\n}}\n"
            );
            found(&[
                ("auth/cookie.go", cookie),
                ("conf/conf.go", conf),
                ("api/api.go", api.as_str()),
            ])
        };
        assert_eq!(
            project("auth.SetCookie(w, token, a.SecureCookie)"),
            ["cookie-secure-off-by-default auth/cookie.go:6"]
        );
        for safe in [
            "auth.SetCookie(w, token, true)",
            "auth.SetCookie(w, token, r.TLS != nil)",
            "auth.SetCookie(w, token, a.SecureCookie)\n\tauth.SetCookie(w, token, isHTTPS(r))",
            "",
        ] {
            assert!(project(safe).is_empty(), "{safe}");
        }
    }

    #[test]
    fn cookie_option_that_goes_through_a_constructor() {
        let cookie = "package token\n\nimport \"net/http\"\n\ntype middleware struct {\n\tsecureCookies bool\n}\n\nfunc NewMiddleware(secureCookies bool) Middleware {\n\treturn &middleware{secureCookies: secureCookies}\n}\n\nfunc (m *middleware) Set(w http.ResponseWriter, token string) {\n\thttp.SetCookie(w, &http.Cookie{Name: \"session\", Value: token, Secure: m.secureCookies})\n}\n";
        let flags = "package flags\n\ntype AuthFlags struct {\n\tSecureCookies bool `long:\"cookie-secure\"`\n}\n";
        let project = |cookie: &str, call: &str| {
            let command = format!("package cmd\n\nfunc run(c Command) {{\n\t{call}\n}}\n");
            found(&[
                ("token/middleware.go", cookie),
                ("flags/flags.go", flags),
                ("cmd/command.go", command.as_str()),
            ])
        };
        let call = "m := token.NewMiddleware(c.Auth.SecureCookies)";
        let expected = ["cookie-secure-off-by-default token/middleware.go:14"];
        assert_eq!(project(cookie, call), expected);
        for safe in [
            // Nothing else in this file is about the option.
            "m := token.NewMiddleware(true)",
            "m := token.NewMiddleware(isHTTPS(c.URL))",
            "m := token.NewMiddleware(c.Auth.SecureCookies)\n\tn := token.NewMiddleware(true)",
            "",
        ] {
            assert!(project(cookie, safe).is_empty(), "{safe}");
        }
        let changed = cookie.replace(
            "\treturn &middleware",
            "\tif onTLS() {\n\t\tsecureCookies = true\n\t}\n\treturn &middleware",
        );
        assert!(project(&changed, call).is_empty());
    }

    /// The other engine only sees that the flag is not `true`, and its finding becomes a note.
    #[test]
    fn a_finding_of_another_engine_does_not_hide_the_answer() {
        let dir = tempfile::tempdir().unwrap();
        let scan = |config: &str, findings: &mut Vec<Finding>| {
            for (name, source) in [("login.go", LOGIN), ("config.go", config)] {
                std::fs::write(dir.path().join(name), source).unwrap();
            }
            let opts = VerifyOptions {
                augment: true,
                ..VerifyOptions::default()
            };
            verify_sast_findings_with_options(dir.path(), findings, &opts);
            findings.retain(|f| f.cwe_ids.iter().any(|cwe| cwe == "CWE-614"));
        };
        let mut own = Vec::new();
        scan(CONFIG, &mut own);
        assert_eq!(own.len(), 1);
        let mut other = own[0].clone();
        other.engine = "opengrep".into();
        other.rule = "go.cookie-missing-secure".into();
        let mut both = vec![other.clone()];
        scan(CONFIG, &mut both);
        assert_eq!(both.len(), 2);
        let mut only_other = vec![other];
        scan(&CONFIG.replace("csrf.secure", "secure"), &mut only_other);
        assert_eq!(only_other.len(), 1);
    }

    #[test]
    fn template_text_from_a_helper_of_another_file() {
        let page = r#"package api

func serveLogin(w http.ResponseWriter, r *http.Request) {
	page := string(loginPage())
	prefix := proxyPrefix(r)
	page = strings.ReplaceAll(page, "%BASE%", prefix)
	templ, err := template.New("login").Parse(page)
	templ.Execute(w, nil)
}
"#;
        let helper = |body: &str| {
            format!("package api\n\nfunc proxyPrefix(r *http.Request) string {{\n{body}\n}}\n")
        };
        let project = |page: &str, body: &str| {
            found(&[
                ("api/page.go", page),
                ("api/server.go", helper(body).as_str()),
            ])
        };
        let header = "\treturn strings.TrimRight(r.Header.Get(\"X-Forwarded-Prefix\"), \"/\")";
        let expected = ["template-injection api/page.go:7"];
        assert_eq!(project(page, header), expected);
        let variable = "\tprefix := r.Header.Get(\"X-Prefix\")\n\treturn prefix + \"/\"";
        assert_eq!(project(page, variable), expected);
        for safe in [
            "\treturn config.Prefix",
            "\tlog.Print(r.Header.Get(\"X-Prefix\"))\n\treturn \"/app\"",
            "\tprefix := r.Header.Get(\"X-Prefix\")\n\tif !validPrefix(prefix) {\n\t\treturn \"\"\n\t}\n\treturn prefix",
        ] {
            assert!(project(page, safe).is_empty(), "{safe}");
        }
        // As data of the template the text is harmless.
        let data = page
            .replace("page = strings.ReplaceAll(page, \"%BASE%\", prefix)", "")
            .replace("Execute(w, nil)", "Execute(w, prefix)");
        assert!(project(&data, header).is_empty());
        // A function of that name in another package is another function.
        let other = helper(header);
        assert!(found(&[("api/page.go", page), ("web/server.go", other.as_str())]).is_empty());
    }

    #[test]
    fn cookie_store_without_http_only() {
        let store = "package session\n\nimport \"github.com/gorilla/sessions\"\n\nfunc NewStore(key []byte) *sessions.CookieStore {\n\tstore := sessions.NewCookieStore(key)\n\tstore.Options.SameSite = http.SameSiteLaxMode\n\treturn store\n}\n";
        let expected = ["cookie-without-httponly session/store.go:6"];
        assert_eq!(found(&[("session/store.go", store)]), expected);
        let own = store.replace("SameSite = http.SameSiteLaxMode", "HttpOnly = true");
        assert!(found(&[("session/store.go", own.as_str())]).is_empty());
        let elsewhere = "package web\n\nfunc setUp() {\n\tstore.Options = &sessions.Options{HttpOnly: true}\n}\n";
        assert!(found(&[("session/store.go", store), ("web/web.go", elsewhere)]).is_empty());
    }

    #[test]
    fn a_scan_of_one_file_still_reads_the_others() {
        let selected = ["web/login.go".to_owned()];
        let files = [("web/login.go", LOGIN), ("config/config.go", CONFIG)];
        assert_eq!(found_in(&files, Some(&selected)), [COOKIE]);
        let on = CONFIG.replace("csrf.secure", "secure");
        let files = [("web/login.go", LOGIN), ("config/config.go", on.as_str())];
        assert!(found_in(&files, Some(&selected)).is_empty());
    }
}
