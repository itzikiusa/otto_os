//! What the numbers of `math/rand` become.

use super::super::Sources;
use super::{
    code_only, import_lines, names, names_any, project, uses, Function, UNGUESSABLE, WAITS,
};

/// Names that often hold a value nobody may guess.
const MAYBE_UNGUESSABLE: &[&str] = &["nonce", "invite", "cookie", "state", "key", "code"];
/// Words that only look like one of them.
const OTHER_WORDS: &[&str] = &[
    "qrcode",
    "barcode",
    "statuscode",
    "errorcode",
    "unicode",
    "encode",
    "decode",
    "keyword",
    "keyboard",
];
/// Methods that give out random values.
const DRAWS: &[&str] = &[
    ".Int",
    ".Uint",
    ".N(",
    ".Read(",
    ".Perm(",
    ".Shuffle(",
    ".Float",
    ".NormFloat",
    ".ExpFloat",
];

/// True when a `math/rand` call at `line` visibly contributes to a security-sensitive value
/// (session cookie, token, secret, password, key, OTP, salt, CSRF, nonce).
pub(super) fn call_makes_secret(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let raw_line = src.line(path, line);
    if WAITS.iter().any(|w| raw_line.contains(w)) || names_request(&raw_line) {
        return false;
    }
    if names_secret(&raw_line) || sets_login_header(&raw_line) {
        return true;
    }
    let around = src.around(path, line, 6);
    if names_any(&around, &[UNGUESSABLE, MAYBE_UNGUESSABLE])
        && !WAITS.iter().any(|w| around.contains(w))
    {
        return true;
    }
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let name = function.name();
    is_secret_name(name) || becomes_secret(&function, &raw_line)
}

/// A number or text made with `math/rand` visibly becomes a token, password, key or code: by the
/// name it gets, by the name of the function that makes it, or where that function is called.
/// `line` holds the import.
pub(super) fn makes_secret(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let import = src.line(path, line);
    let Some((before, _)) = import.split_once("\"math/rand") else {
        return true;
    };
    let package = match before.trim().trim_start_matches("import").trim() {
        "" => "rand",
        "." | "_" => return false,
        alias => alias,
    };
    let file = code_only(&src.lines(path).join("\n"));
    let lines: Vec<&str> = file.split('\n').collect();
    let has_strong = import_lines(src.lines(path)).any(|l| l.contains("\"crypto/rand\""));
    let (generators, aliases) = tools(&lines, package);
    let mut makers: Vec<String> = Vec::new();
    for (text, at) in lines.iter().zip(1u64..) {
        let is_draw = names(text).iter().any(|(from, name)| {
            let rest = &text[from + name.len()..];
            // `rand.New(source).Int63()` draws as well.
            let draws = |d: &&str| {
                rest.starts_with(*d)
                    || (rest.starts_with(".New") && rest.contains(&format!("){d}")))
            };
            (generators.iter().any(|g| g == name) && DRAWS.iter().any(draws))
                || (aliases.iter().any(|a| a == name) && rest.starts_with('('))
        });
        let chooses = text.trim_start().starts_with("if ") && !text.contains(":=");
        // A row of the same character, a choice, a delay or a number for a log.
        let is_plain = text.contains(&format!("strings.Repeat(\"\", {package}."))
            || chooses
            || names_request(&src.line(path, at))
            || WAITS.iter().any(|wait| text.contains(wait));
        if !is_draw || is_plain {
            continue;
        }
        if names_secret(text) || sets_login_header(&src.line(path, at)) {
            return true;
        }
        let Some(function) = Function::around(src, path, at) else {
            continue;
        };
        let name = function.name();
        // The author knows the difference: this file has both kinds.
        if has_strong && names_any(name, &[&["pseudo"]]) {
            continue;
        }
        if is_secret_name(name) || becomes_secret(&function, text) {
            return true;
        }
        if !makers.iter().any(|maker| maker == name) {
            makers.push(name.to_owned());
        }
    }
    let is_used = |code: &str| makers.iter().any(|maker| gives_secret(code, maker));
    project::any_in_folder(src.root, path, is_used)
        || (makers.iter().any(|m| m.starts_with(char::is_uppercase))
            && project::any_go_file(src.root, is_used) == Some(true))
}

/// `src` in `src := rand.New(…)` and `draw` in `var draw = rand.Int64N`, next to the package.
fn tools<'t>(lines: &[&'t str], package: &'t str) -> (Vec<&'t str>, Vec<&'t str>) {
    let (mut generators, mut aliases) = (vec![package], Vec::new());
    let start = format!("{package}.");
    for line in lines {
        let Some((left, right)) = line.split_once("= ") else {
            continue;
        };
        let Some(call) = right.trim().strip_prefix(start.as_str()) else {
            continue;
        };
        let left = left.trim_end_matches([':', ' ']);
        let name = left.rsplit([' ', '\t', ',']).next().unwrap_or("");
        if call.starts_with("New") {
            generators.push(name);
        } else if !call.contains('(') {
            aliases.push(name);
        }
    }
    (generators, aliases)
}

fn is_secret_name(name: &str) -> bool {
    let mut name = name.to_ascii_lowercase();
    for word in OTHER_WORDS {
        name = name.replace(word, "");
    }
    names_any(&name, &[UNGUESSABLE, MAYBE_UNGUESSABLE])
}

/// `token := …`, `Password: …` or `save(token, …)`.
fn names_secret(line: &str) -> bool {
    let target = line.split(['=', '(']).next().unwrap_or("");
    let target = target.split_once(": ").map_or(target, |(field, _)| field);
    let sets = line.contains("= ") || line.contains(": ");
    names_any(line, &[UNGUESSABLE]) || (sets && is_secret_name(target))
}

/// The value set on this line goes into something that is named like a secret.
fn becomes_secret(function: &Function, line: &str) -> bool {
    let Some((left, _)) = line.split_once('=') else {
        return false;
    };
    let target = left.trim_end_matches([':', ' ', '+']);
    let target = target.rsplit([' ', '\t', ',']).next().unwrap_or("");
    let target = target.split('[').next().unwrap_or("");
    !target.is_empty()
        && function.code.iter().any(|l| {
            l.split_once('=')
                .is_some_and(|(left, right)| uses(right, target) && names_any(left, &[UNGUESSABLE]))
        })
}

/// A line of `source` calls `maker` for a value, or in a function, that is named like a secret.
fn gives_secret(source: &str, maker: &str) -> bool {
    let call = format!("{maker}(");
    if !source.contains(&call) {
        return false;
    }
    let code = code_only(source);
    let mut inside = "";
    for line in code.lines() {
        if let Some(head) = line.strip_prefix("func ") {
            let head = match head.strip_prefix('(') {
                Some(rest) => rest.split_once(") ").map_or("", |(_, name)| name),
                None => head,
            };
            inside = head.split(['(', '[']).next().unwrap_or("");
            continue;
        }
        let called = line.match_indices(&call).any(|(at, _)| {
            let before = &line[..at];
            !before.ends_with(|c: char| c.is_alphanumeric() || c == '_')
        });
        if called && (is_secret_name(inside) || names_secret(&line.replace(&call, "("))) {
            return true;
        }
    }
    false
}

/// `req.Header.Set("X-Request-Id", fmt.Sprint(rand.Uint64()))`: the number only finds a request in
/// a log.
fn names_request(line: &str) -> bool {
    let line = line.to_ascii_lowercase().replace(['-', '_'], "");
    let labels = ["requestid", "reqid", "traceid", "spanid", "correlationid"];
    line.contains("header.set(")
        && labels.iter().any(|label| line.contains(label))
        && !names_any(&line, &[UNGUESSABLE])
}

/// `req.Header.Set("X-Auth", fmt.Sprint(rand.Uint64()))`
fn sets_login_header(line: &str) -> bool {
    line.contains("Header.Set(") && names_any(line, &[UNGUESSABLE, &["auth"]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_random_text_counts_when_a_caller_makes_a_secret_of_it() {
        let run = |folder: &str, name: &str, caller: &str| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join("web")).unwrap();
            let made = format!("package a\nimport \"math/rand\"\nfunc {name}(n int) string {{\n\tb := make([]rune, n)\n\tfor i := range b {{\n\t\tb[i] = letters[rand.Intn(len(letters))]\n\t}}\n\treturn string(b)\n}}\n");
            std::fs::write(dir.path().join("a.go"), made).unwrap();
            let used = format!("package a\nfunc use() {{\n\t{caller}\n}}\n");
            std::fs::write(dir.path().join(folder).join("b.go"), used).unwrap();
            makes_secret(&mut Sources::new(dir.path()), "a.go", 2)
        };
        assert!(run("", "randText", "verifier := randText(50)"));
        assert!(run("", "randText", "state := randText(20)"));
        assert!(run(
            "web",
            "RandText",
            "user := User{Password: a.RandText(8)}"
        ));
        assert!(!run("", "randText", "txnId := randText(24)"));
        assert!(!run("", "randText", "user := randText(8) // no token"));
        assert!(!run("web", "RandText", "name := a.RandText(8)"));
        // Another package can't call it.
        assert!(!run("web", "randText", "token := randText(8)"));
    }

    #[test]
    fn a_generator_counts_by_what_it_makes() {
        let run = |body: &str| {
            let dir = tempfile::tempdir().unwrap();
            let src = format!(
                "package a\nimport \"math/rand\"\nvar src = rand.New(rand.NewSource(1))\n{body}\n"
            );
            std::fs::write(dir.path().join("a.go"), src).unwrap();
            makes_secret(&mut Sources::new(dir.path()), "a.go", 2)
        };
        assert!(run("func newToken() int64 {\n\treturn src.Int63()\n}"));
        assert!(!run("func roll() int64 {\n\treturn src.Int63()\n}"));
        assert!(!run("func encode() int64 {\n\treturn src.Int63()\n}"));
    }
}
