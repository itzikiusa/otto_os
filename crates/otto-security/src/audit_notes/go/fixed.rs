//! Values the program decides itself: lists and texts in its code, names it quotes, and files and
//! programs it makes.

use super::super::{Sources, SECRET_WORDS};
use super::facts::COMMANDS;
use super::markup::{is_text, split_top, whole_call};
use super::project::files_in;
use super::proof::{folder_of, packages, Package};
use super::{arguments, assigned, names_any, origin, uses, Function};

const QUOTED_NAMES: &str =
    "Otto's code check: what goes into this SQL text is fixed, a number or a name that is quoted first.";
const LISTED_NAMES: &str =
    "The changing parts of this SQL text come from a list that is written in this package.";
/// Calls that send SQL.
const QUERIES: &[&str] = &[
    ".ExecContext(",
    ".QueryContext(",
    ".QueryRowContext(",
    ".PrepareContext(",
    ".Exec(",
    ".Query(",
    ".QueryRow(",
    ".Prepare(",
];

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// `source.BaseURL`, where `source` is a parameter whose type is only used for the entries of
/// lists in the code: `var sources = []source{`.
pub(super) fn is_listed(
    src: &mut Sources<'_>,
    path: &str,
    function: &Function,
    expr: &str,
) -> bool {
    // `strings.TrimRight(source.BaseURL, "/")`
    let inner = match whole_call(expr) {
        Some((callee, args)) if callee.starts_with("strings.Trim") => args.first().copied(),
        _ => Some(expr),
    };
    let Some((owner, field)) = inner.and_then(|inner| inner.split_once('.')) else {
        return false;
    };
    let ty = function.parameter_type(owner).unwrap_or_default();
    let ty = ty.trim_start_matches('*');
    is_name(field) && is_name(ty) && is_listed_type(src, path, ty)
}

/// Every value of the type `ty` in this package stands in a list at the top level, and the type is
/// not made to be read from outside.
fn is_listed_type(src: &mut Sources<'_>, path: &str, ty: &str) -> bool {
    let list = format!(" = []{ty}{{");
    let literal = format!("{ty}{{");
    let declared = format!("type {ty} struct");
    let (mut found, mut in_type) = (false, false);
    for file in files_in(src.root, folder_of(path)) {
        for line in src.lines(&file) {
            let code = line.split("//").next().unwrap_or("");
            if code.starts_with("var ") && code.contains(&list) {
                found = true;
                continue;
            }
            in_type = (in_type || code.starts_with(&declared)) && !code.starts_with('}');
            // A `json:"…"` tag.
            if in_type && code.contains('`') {
                return false;
            }
            let makes_one = code
                .match_indices(&literal)
                .any(|(at, _)| !code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_'));
            if makes_one {
                return false;
            }
        }
    }
    found
}

/// Why nothing from outside is in the text of the SQL at this line.
pub(super) fn sql_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let function = Function::around(src, path, line)?;
    let at = function.start_of(function.at);
    let call = function.statement(at);
    let args = QUERIES.iter().find_map(|name| arguments(&call, name))?;
    let is_context = |arg: &str| names_any(arg, &[&["ctx", "context"]]);
    let query = args.into_iter().find(|arg| !is_context(arg))?;
    let mut values = assigned(&function.code[..at], query);
    if values.is_empty() {
        values.push(query.to_owned());
    }
    let mut reason = None;
    for value in &values {
        for part in split_top(value.trim(), '+') {
            if is_text(part) {
                continue;
            }
            if is_quoted(part) {
                reason = reason.or(Some(QUOTED_NAMES));
                continue;
            }
            // `rebind(spec.scope, dialect)`
            let inner = match whole_call(part) {
                Some((callee, args)) if is_name(callee) => args.first().copied().unwrap_or(part),
                _ => part,
            };
            if !is_listed(src, path, &function, inner) {
                return None;
            }
            reason = Some(LISTED_NAMES);
        }
    }
    reason
}

/// `pgx.Identifier{name}.Sanitize()`, `pq.QuoteIdentifier(name)` or a number.
fn is_quoted(part: &str) -> bool {
    const QUOTES: &[&str] = &["pq.QuoteIdentifier", "pq.QuoteLiteral", "strconv.Itoa"];
    let is_identifier = part.starts_with("pgx.Identifier{") && part.ends_with("}.Sanitize()");
    is_identifier || whole_call(part).is_some_and(|(callee, _)| QUOTES.contains(&callee))
}

/// `os.WriteFile(path, []byte(example), 0o644)`, where `example` is a text in this package.
pub(super) fn writes_own_text(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let call = src.call(path, line);
    let content = arguments(&call, "os.WriteFile(").and_then(|args| args.get(1).copied());
    let name = content.and_then(|c| c.strip_prefix("[]byte(")?.strip_suffix(')'));
    let Some(name) = name.filter(|name| is_name(name) && !names_any(name, &[SECRET_WORDS])) else {
        return false;
    };
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let starts = [format!("{name} = \""), format!("{name} = `")];
    let is_text_here = |l: &String| {
        let l = l.trim_start();
        let l = l
            .strip_prefix("const ")
            .or_else(|| l.strip_prefix("var "))
            .unwrap_or(l);
        starts.iter().any(|start| l.starts_with(start.as_str()))
    };
    function.is_package_name(name)
        && files_in(src.root, folder_of(path))
            .iter()
            .any(|file| src.lines(file).iter().any(is_text_here))
}

/// The file gets `yaml.Marshal(cfg.Display)`, and `Display` is a type of this project that holds
/// only switches, numbers and texts with harmless names.
pub(super) fn writes_plain_settings(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let call = function.statement(function.at);
    let content = arguments(&call, "os.WriteFile(").and_then(|args| args.get(1).copied());
    let values = content.map(|name| assigned(&function.code[..function.at], name));
    let values = values.unwrap_or_default();
    let types: Option<Vec<&str>> = values.iter().map(|value| marshalled(value)).collect();
    let types = types.unwrap_or_default();
    if types.is_empty() {
        return false;
    }
    let folders: Vec<String> = packages(src, path)
        .into_values()
        .filter_map(|package| match package {
            Package::Own(folder) => Some(folder),
            _ => None,
        })
        .collect();
    types.iter().all(|ty| {
        folders
            .iter()
            .any(|folder| has_plain_fields(src, folder, ty))
    })
}

/// `Display` in `yaml.Marshal(cfg.Display)`.
fn marshalled(value: &str) -> Option<&str> {
    const CALLS: &[&str] = &["yaml.Marshal(", "json.Marshal(", "json.MarshalIndent("];
    let value = value.trim_start();
    let call = CALLS.iter().find(|call| value.starts_with(**call))?;
    let given = arguments(value, call)?.first().copied()?;
    let (_, field) = given.rsplit_once('.')?;
    is_name(field).then_some(field)
}

fn has_plain_fields(src: &mut Sources<'_>, folder: &str, ty: &str) -> bool {
    const PLAIN: &[&str] = &[
        "bool", "int", "int64", "float64", "string", "[]string", "[]int",
    ];
    let head = format!("type {ty} struct {{");
    files_in(src.root, folder).iter().any(|file| {
        let lines = src.lines(file);
        let Some(at) = lines.iter().position(|l| l.starts_with(&head)) else {
            return false;
        };
        let mut fields = lines[at + 1..]
            .iter()
            .take_while(|l| !l.starts_with('}'))
            .map(|l| l.split("//").next().unwrap_or("").trim())
            .filter(|l| !l.is_empty())
            .peekable();
        fields.peek().is_some()
            && fields.all(|field| {
                let mut words = field.split_whitespace();
                let name = words.next().unwrap_or("");
                let ty = words.next().unwrap_or("").trim_start_matches('*');
                PLAIN.contains(&ty) && !names_any(name, &[SECRET_WORDS, &["key"]])
            })
    })
}

/// The temporary file at the finding is only opened with `O_EXCL`. That refuses a file or a link
/// somebody else put there first.
pub(super) fn opens_exclusively(function: &Function) -> bool {
    let (code, at) = (&function.code, function.at);
    let is_exclusive = |call: &str| {
        let args = arguments(call, "os.OpenFile(").unwrap_or_default();
        args.get(1).is_some_and(|flags| flags.contains("os.O_EXCL"))
    };
    let here = function.statement(at);
    if here.contains("os.OpenFile(") {
        return is_exclusive(&here);
    }
    let name = here.split_once(":=").map_or("", |(left, _)| left.trim());
    if !is_name(name) {
        return false;
    }
    let makes = ["os.OpenFile(", "os.Create(", "os.WriteFile("];
    let mut calls = (at + 1..code.len())
        .filter(|i| uses(&code[*i], name) && makes.iter().any(|call| code[*i].contains(call)))
        .map(|i| function.statement(i))
        .peekable();
    calls.peek().is_some() && calls.all(|call| is_exclusive(&call))
}

/// `exec.Command(tool, "serve")`, where `tool` lies in a new temporary folder and another command
/// of this function got the same path before, as `go build -o tool` does.
pub(super) fn starts_own_build(function: &Function) -> bool {
    let (code, at) = (&function.code, function.at);
    let program = |call: &str| {
        let start = COMMANDS.iter().find(|start| call.contains(**start))?;
        let args = arguments(call, start)?;
        let place = usize::from(*start == "exec.CommandContext(");
        args.get(place).map(|program| (*program).to_owned())
    };
    let Some(tool) = program(&function.statement(at)).filter(|tool| is_name(tool)) else {
        return false;
    };
    origin(&code[..at], &tool).contains("os.MkdirTemp(")
        && (0..at).any(|i| {
            let call = function.statement(i);
            code[i].contains("exec.Command")
                && uses(&call, &tool)
                && program(&call).is_some_and(|other| is_text(&other))
        })
}

/// Every mark that turns the direction of text stands alone between quotes: `r >= '\u{202a}'`. Code
/// that looks for these marks has them like this, and one alone hides nothing.
pub(super) fn quotes_direction_marks(line: &str) -> bool {
    let chars: Vec<char> = line.chars().collect();
    let is_mark = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let mut marks = (0..chars.len()).filter(|at| is_mark(chars[*at])).peekable();
    marks.peek().is_some()
        && marks.all(|at| at > 0 && chars[at - 1] == '\'' && chars.get(at + 1) == Some(&'\''))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `check` on the line of `a.go` that contains `mark`, in a project with a package `conf`.
    fn run<T>(src: &str, mark: &str, check: impl Fn(&mut Sources<'_>, u64) -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("go.mod"), "module example.com/app\n").unwrap();
        std::fs::create_dir(dir.path().join("conf")).unwrap();
        let conf = "package conf\ntype Display struct {\n\tDark  *bool    `yaml:\"dark\"`\n\tNames []string `yaml:\"names\"`\n}\ntype Login struct {\n\tName     string\n\tPassword string\n}\n";
        std::fs::write(dir.path().join("conf/conf.go"), conf).unwrap();
        std::fs::write(dir.path().join("a.go"), src).unwrap();
        let line = src.lines().position(|l| l.contains(mark)).unwrap() as u64 + 1;
        check(&mut Sources::new(dir.path()), line)
    }

    const LISTS: &str = "package a\ntype table struct {\n\tname string\n}\nvar tables = []table{\n\t{name: \"users\"},\n}\n";

    #[test]
    fn sql_made_of_quoted_or_listed_names_is_a_note() {
        let sql = |params: &str, query: &str, more: &str| {
            let src = format!(
                "{LISTS}func f({params}) {{\n\tq := {query}\n\tdb.QueryContext(ctx, q, id)\n}}\n{more}"
            );
            run(&src, "QueryContext", |src, line| {
                sql_note(src, "a.go", line)
            })
        };
        let quoted = "\"LISTEN \" + pgx.Identifier{name}.Sanitize()";
        assert_eq!(sql("name string", quoted, ""), Some(QUOTED_NAMES));
        assert_eq!(sql("name string", "\"LISTEN \" + name", ""), None);
        let mixed = format!("{quoted} + name");
        assert_eq!(sql("name string", &mixed, ""), None);
        let listed = "\"SELECT * FROM \" + spec.name";
        assert_eq!(sql("spec table", listed, ""), Some(LISTED_NAMES));
        assert_eq!(sql("spec Request", listed, ""), None);
        // Somebody can make another entry from outside.
        let made = "func g(n string) {\n\tf(table{name: n})\n}\n";
        assert_eq!(sql("spec table", listed, made), None);
    }

    #[test]
    fn sql_may_stand_in_the_call() {
        let sql = |name: &str| {
            let src = format!(
                "package a\nfunc f(name string) {{\n\tconn.Exec(b.ctx, \"LISTEN \"+{name})\n}}\n"
            );
            run(&src, "Exec", |src, line| sql_note(src, "a.go", line))
        };
        assert_eq!(sql("pgx.Identifier{name}.Sanitize()"), Some(QUOTED_NAMES));
        assert_eq!(sql("name"), None);
    }

    #[test]
    fn a_text_of_the_package_holds_no_secret() {
        let own = |content: &str| {
            let src = format!("package a\nconst example = `#!/bin/sh`\nvar loaded = read()\nfunc f(given string) {{\n\tos.WriteFile(path, []byte({content}), 0o744)\n}}\n");
            run(&src, "WriteFile", |src, line| {
                writes_own_text(src, "a.go", line)
            })
        };
        assert!(own("example"));
        assert!(!own("loaded"));
        assert!(!own("given"));
    }

    #[test]
    fn settings_without_a_secret_field_are_plain() {
        let plain = |value: &str| {
            let src = format!("package a\nimport \"example.com/app/conf\"\nfunc f(cfg *conf.Config) {{\n\tdata, err := yaml.Marshal({value})\n\tos.WriteFile(path, data, 0o644)\n}}\n");
            run(&src, "WriteFile", |src, line| {
                writes_plain_settings(src, "a.go", line)
            })
        };
        assert!(plain("cfg.Display"));
        assert!(!plain("cfg.Login"));
        assert!(!plain("cfg.Unknown"));
        assert!(!plain("cfg"));
    }

    #[test]
    fn a_temporary_file_opened_alone_is_safe() {
        let alone = |open: &str| {
            let src = format!("package a\nfunc f() {{\n\tname := filepath.Join(os.TempDir(), \"a.png\")\n\tf, err := {open}\n}}\n");
            run(&src, "TempDir", |src, line| {
                opens_exclusively(&Function::around(src, "a.go", line).unwrap())
            })
        };
        assert!(alone(
            "os.OpenFile(name, os.O_RDWR|os.O_CREATE|os.O_EXCL, 0600)"
        ));
        assert!(!alone("os.OpenFile(name, os.O_RDWR|os.O_CREATE, 0600)"));
        assert!(!alone("os.Create(name)"));
        assert!(!alone("open(name)"));
    }

    #[test]
    fn a_program_built_here_is_no_outside_command() {
        let own = |folder: &str, build: &str| {
            let src = format!("package a\nfunc f(given string) {{\n\tdir, err := {folder}\n\ttool := filepath.Join(dir, \"tool\")\n\t{build}\n\trun := exec.CommandContext(ctx, tool, \"serve\")\n}}\n");
            run(&src, "serve", |src, line| {
                starts_own_build(&Function::around(src, "a.go", line).unwrap())
            })
        };
        let build = "exec.Command(\"go\", \"build\", \"-o\", tool)";
        let folder = "os.MkdirTemp(\"\", \"a\")";
        assert!(own(folder, build));
        assert!(!own("given, check()", build));
        assert!(!own(folder, "download(given, tool)"));
    }

    #[test]
    fn a_quoted_direction_mark_hides_nothing() {
        assert!(quotes_direction_marks(
            "if r >= '\u{202a}' && r <= '\u{202e}' {"
        ));
        assert!(!quotes_direction_marks("if admin { // \u{202e} } fi"));
        assert!(!quotes_direction_marks("if a {"));
    }
}
