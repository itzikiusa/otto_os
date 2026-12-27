//! What proves that request input reaches a call, and what leaves that open.

use std::collections::{HashMap, HashSet};

use super::super::Sources;
use super::markup::{closing, split_top};
use super::redirects::{callees, is_object, own_path, place_of, KNOWN_CALLS};
use super::{
    arguments, assigned, code_only, import_lines, names, names_any, project, statement, uses,
    written, Function,
};

const USED_IN_CHECK: &str =
    "The value, or something made from it, is used in a condition before this call. Otto can't tell whether that check is enough.";
const HANDED_ON: &str =
    "The value also goes to a function Otto could not read or judge. It may be checked or replaced there.";
const LOOKED_UP: &str =
    "The value is looked up by key, so a request only picks one of the stored values.";
const FROM_ANSWER: &str =
    "The value comes from the answer of another server, not from a request to this program.";
const FROM_CALLER: &str =
    "The value is part of an object the caller hands over. Otto did not see what was checked before.";

const CLEANED_PATH: &str =
    "The value is a part of the path, and Gorilla's router cleans a path before it matches it.";
const HOST_IS_SET: &str =
    "The program sets the host of this address itself. The input only stands in the rest of it.";
const BEHIND_HOST: &str =
    "The input only stands behind the host of this address. It does not choose the server.";
const ERROR_TEXT: &str =
    "This sends the text of an error that another function made. Otto did not see that it holds the input as it came.";

/// Calls with one argument that decides where they lead, and its place.
const TARGETS: &[(&str, usize)] = &[
    ("http.Redirect(", 2),
    ("http.NewRequestWithContext(", 2),
    ("http.NewRequest(", 1),
    ("os.WriteFile(", 0),
];
/// The same for the methods of an HTTP client.
const CLIENT_TARGETS: &[&str] = &[".Get(", ".Head(", ".PostForm(", ".Post("];
/// Types that stand for the request a handler answers.
const REQUEST_TYPES: &[&str] = &["Request", "Context", "Ctx", "RequestCtx"];
/// Conversions and functions of the language.
const BUILTINS: &[&str] = &[
    "string", "byte", "rune", "int", "int64", "append", "make", "len", "copy", "new", "panic",
];
/// Methods that build, copy, fill or print a value and never refuse one.
const PLAIN_METHODS: &[&str] = &[
    "Add",
    "Append",
    "Debug",
    "DebugContext",
    "DebugF",
    "Debugf",
    "Debugw",
    "Error",
    "ErrorContext",
    "ErrorF",
    "Errorf",
    "Errorw",
    "Err",
    "Info",
    "InfoContext",
    "InfoF",
    "Infof",
    "Infow",
    "JoinPath",
    "Msg",
    "MsgF",
    "Msgf",
    "Parse",
    "Print",
    "PrintF",
    "Printf",
    "Println",
    "Replace",
    "ReplaceAllString",
    "ResolveReference",
    "Set",
    "Str",
    "Trace",
    "TraceF",
    "Tracef",
    "Warn",
    "WarnContext",
    "WarnF",
    "Warnf",
    "Warnw",
    "With",
    "WithField",
    "WithFields",
    "Write",
    "WriteString",
];
/// Words of functions that fill a value from text.
const FILLS: &[&str] = &["decode", "unmarshal", "bind", "scan"];
/// Words of functions that end the function or the request.
const STOPS: &[&str] = &["fatal", "panic", "exit", "abort"];
/// Reads of the parts of a path a router matched.
const ROUTE_READS: &[&str] = &["mux.Vars", "chi.URLParam", "httprouter.ParamsFromContext"];
/// How many functions deep a value is followed.
const MAX_DEPTH: u8 = 2;

/// Where a value comes from.
#[derive(Clone, Copy)]
enum Trace {
    /// A request is read, and nothing on the way could check or replace the value.
    Proof,
    Open(&'static str),
    Unknown,
}

pub(super) enum Package {
    Standard,
    /// A folder of this project.
    Own(String),
    Foreign,
}

/// Why it stays open whether input reaches the call at this line as the request sent it.
pub(super) fn note(
    src: &mut Sources<'_>,
    path: &str,
    line: u64,
    rule: &str,
) -> Option<&'static str> {
    match follow(src, path, line, rule) {
        Trace::Open(reason) => Some(reason),
        Trace::Proof | Trace::Unknown => None,
    }
}

/// A request is read in this function and goes straight into the call at this line.
pub(super) fn shows_input(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    matches!(follow(src, path, line, ""), Trace::Proof)
}

fn follow(src: &mut Sources<'_>, path: &str, line: u64, rule: &str) -> Trace {
    let Some(mut scope) = Scope::at(src, path, line, 0) else {
        return Trace::Unknown;
    };
    scope.is_path = rule == "path-traversal";
    scope.is_url_target = matches!(rule, "open-redirect" | "ssrf");
    let end = scope.function.at;
    let call = scope.function.statement(end);
    let mut target = TARGETS
        .iter()
        .find_map(|(name, at)| arguments(&call, name)?.get(*at).copied());
    if target.is_none() && rule == "ssrf" {
        target = CLIENT_TARGETS
            .iter()
            .find_map(|name| arguments(&call, name)?.first().copied());
    }
    let (sent, is_call) = target.map_or_else(|| (sent_value(&call), true), |sent| (sent, false));
    let found = scope.trace(sent, is_call, end, &mut HashSet::new());
    match (rule, found) {
        ("ssrf", Trace::Proof) if !is_call => scope.host_of(sent, end).unwrap_or(found),
        ("xss", Trace::Unknown) => scope.error_text(&call, end),
        _ => found,
    }
}

/// The right side of `req, err := http.NewRequest(…)`, or the whole statement.
fn sent_value(call: &str) -> &str {
    let head = &call[..call.find('(').unwrap_or(call.len())];
    let start = [":= ", " = "]
        .iter()
        .filter_map(|sign| head.find(sign).map(|at| at + sign.len()))
        .min();
    &call[start.unwrap_or(0)..]
}

/// A function and what is known about its file.
struct Scope<'s, 'a> {
    src: &'s mut Sources<'a>,
    path: String,
    function: Function,
    /// The lines of the function with their texts.
    raw: Vec<String>,
    packages: HashMap<String, Package>,
    depth: u8,
    /// The value names a file.
    is_path: bool,
    /// The value decides the target URL host (open redirect or SSRF).
    is_url_target: bool,
}

impl<'s, 'a> Scope<'s, 'a> {
    fn at(src: &'s mut Sources<'a>, path: &str, line: u64, depth: u8) -> Option<Self> {
        let mut function = Function::around(src, path, line)?;
        let mut raw = function.raw(src, path, line);
        if depth == 0 {
            for at in function.other_handlers() {
                function.code[at].clear();
                raw[at].clear();
            }
        }
        let packages = packages(src, path);
        Some(Self {
            src,
            path: path.to_owned(),
            function,
            raw,
            packages,
            depth,
            is_path: false,
            is_url_target: false,
        })
    }

    /// What is known about the host of an address made of parts: `base + "/x/" + id`. `None`: it is
    /// not made like that.
    fn host_of(&mut self, sent: &str, end: usize) -> Option<Trace> {
        let mut values = assigned(&self.function.code[..end], sent);
        if values.is_empty() {
            values.push(sent.to_owned());
        }
        let mut hosts = Vec::new();
        for value in &values {
            let parts = split_top(value.trim(), '+');
            let place = (1..parts.len()).find(|at| {
                let ends_host = ["\"/", "\"?", "\"#", "`/"];
                ends_host.iter().any(|start| parts[*at].starts_with(start))
                    || own_path(&self.function, parts[*at]).is_some()
            })?;
            hosts.push(parts[..place].join(" + "));
        }
        let found = self.trace(&hosts.join("\n"), false, end, &mut HashSet::new());
        Some(match found {
            Trace::Unknown => Trace::Open(BEHIND_HOST),
            _ => found,
        })
    }

    /// `fmt.Fprint(w, err)`, where a function nobody read made the error. The errors of Go's own
    /// functions often repeat what they got.
    fn error_text(&self, call: &str, end: usize) -> Trace {
        let code = &self.function.code[..end];
        let made = names(call)
            .into_iter()
            .filter(|(_, name)| is_error(name))
            .find_map(|(_, name)| assigned(code, name).pop());
        let Some(made) = made else {
            return Trace::Unknown;
        };
        let callee = made.trim_start().split('(').next().unwrap_or("");
        let root = callee.split('.').next().unwrap_or(callee);
        if KNOWN_CALLS.contains(&root) || self.is_standard(root) {
            return Trace::Unknown;
        }
        Trace::Open(ERROR_TEXT)
    }

    /// `root` is a package of Go itself or a value of one.
    fn is_standard(&self, root: &str) -> bool {
        matches!(self.packages.get(root), Some(Package::Standard)) || self.is_standard_value(root)
    }

    /// The first line after the head of the function.
    fn body_start(&self) -> usize {
        let mut head = self.function.code.iter().take(30);
        head.position(|l| l.trim_end().ends_with(['{', '}']))
            .map_or(1, |at| at + 1)
    }

    /// The type of a parameter, also of a function inside this one.
    fn type_of(&self, name: &str) -> Option<String> {
        if let Some(ty) = self.function.parameter_type(name) {
            return Some(ty);
        }
        self.function.code.iter().find_map(|l| {
            let list = &l[l.find("func(")? + "func".len()..];
            let list = &list[1..closing(list)?];
            split_top(list, ',').into_iter().find_map(|part| {
                let (parameter, ty) = part.split_once(' ')?;
                (parameter == name).then(|| ty.trim().to_owned())
            })
        })
    }

    /// `name` is the request this function answers. Next to a response, it is one it sent.
    fn is_request(&self, name: &str) -> bool {
        let Some(ty) = self.type_of(name) else {
            return false;
        };
        let kind = ty.rsplit(['.', '*']).next().unwrap_or("");
        let head = self.function.signature();
        let has_answer = ["http.Response)", "http.Response,"]
            .iter()
            .any(|ty| head.contains(ty));
        ty != "context.Context"
            && REQUEST_TYPES.contains(&kind)
            && !(kind == "Request" && has_answer)
    }

    /// `name` is what another server answered.
    fn is_response(&self, name: &str, end: usize) -> bool {
        if let Some(ty) = self.type_of(name) {
            return ty.ends_with("http.Response");
        }
        let calls = [".Do(", "http.Get(", "http.Post(", "http.PostForm("];
        let values = assigned(&self.function.code[..end], name);
        !values.is_empty()
            && values
                .iter()
                .all(|value| calls.iter().any(|call| value.contains(call)))
    }

    /// Follows every value in `expr` back. One that is proven is enough.
    fn trace(
        &mut self,
        expr: &str,
        is_call: bool,
        end: usize,
        seen: &mut HashSet<String>,
    ) -> Trace {
        let mut found = Trace::Unknown;
        for (at, name) in names(expr) {
            match self.trace_name(expr, (at, name), is_call, end, seen) {
                Trace::Proof => return Trace::Proof,
                Trace::Open(reason) if matches!(found, Trace::Unknown) => {
                    found = Trace::Open(reason);
                }
                Trace::Open(_) | Trace::Unknown => {}
            }
        }
        found
    }

    fn trace_name(
        &mut self,
        expr: &str,
        (at, name): (usize, &str),
        is_call: bool,
        end: usize,
        seen: &mut HashSet<String>,
    ) -> Trace {
        let ty = self.type_of(name).unwrap_or_default();
        let is_other = name.starts_with(|c: char| c.is_ascii_digit())
            || name == "nil"
            || is_error(name)
            || self.packages.contains_key(name)
            || self.function.receiver() == Some(name)
            || ty == "context.Context"
            || ty.ends_with("ResponseWriter");
        let rest = &expr[at..];
        let (path, calls_method) = path_of(rest);
        if is_other || rest[path.len()..].starts_with(".Context(") {
            return Trace::Unknown;
        }
        let mut around = enclosing(&expr[..at]);
        let is_request = self.is_request(name);
        // `c` in `c.Attachment(path)`, the call of the finding.
        if is_request && is_call && calls_method && around.is_empty() {
            return Trace::Unknown;
        }
        if is_call {
            // The call of the finding itself is the outermost one.
            let own = around.iter().rposition(|(bracket, _)| *bracket == '(');
            around.truncate(own.unwrap_or(around.len()));
        }
        let is_whole = path == name && !calls_method;
        if is_request && is_whole && around.iter().all(|(_, callee)| callee.is_empty()) {
            return Trace::Unknown;
        }
        for (bracket, callee) in around.iter().filter(|(_, callee)| !callee.is_empty()) {
            let reason = match bracket {
                '[' => Some(LOOKED_UP),
                '(' => self.judge(callee),
                _ => None,
            };
            if let Some(reason) = reason {
                return Trace::Open(reason);
            }
        }
        if self.is_response(name, end) {
            return Trace::Open(FROM_ANSWER);
        }
        if is_request {
            let doubt = if is_whole || calls_method {
                None
            } else {
                self.doubt(&path, end, Some(&*seen))
            };
            return doubt.map_or(Trace::Proof, Trace::Open);
        }
        if !seen.insert(name.to_owned()) {
            return Trace::Unknown;
        }
        if let Some(reason) = self.doubt(&path, end, Some(&*seen)) {
            return Trace::Open(reason);
        }
        let code = &self.function.code[..end];
        // `u.Host = host` decides where `u.String()` leads.
        let hosts = assigned(code, &format!("{name}.Host"));
        if path == name && !hosts.is_empty() {
            return match self.trace(&hosts.join("\n"), false, end, seen) {
                Trace::Unknown => Trace::Open(HOST_IS_SET),
                found => found,
            };
        }
        let mut values = assigned(code, name);
        values.extend(written(code, name));
        if values.is_empty() {
            let is_given = ty.starts_with('*') && !ty.contains("http.");
            return if is_given && self.function.signature().contains("http.Request") {
                Trace::Open(FROM_CALLER)
            } else {
                Trace::Unknown
            };
        }
        self.trace(&values.join("\n"), false, end, seen)
    }

    /// Why the value at `path` may be checked before line `end`: it, or something made from it, is
    /// used in a condition or goes to a function that can't be judged. `seen` holds the names on the
    /// way to the call. With it, a block that is over and changed none of them is no check.
    fn doubt(
        &mut self,
        path: &str,
        end: usize,
        seen: Option<&HashSet<String>>,
    ) -> Option<&'static str> {
        let start = self.body_start().min(end);
        let mut about = vec![path.to_owned()];
        for _ in 0..2 {
            let mut more = Vec::new();
            for line in &self.function.code[start..end] {
                let Some((left, right)) = split_assignment(line) else {
                    continue;
                };
                let Some(is_inside) = mentions(right, &about) else {
                    continue;
                };
                // `id, ok := vars["id"]`: `ok` only says that there is a value.
                let count = if is_inside { usize::MAX } else { 1 };
                for target in left.split(',').map(str::trim).take(count) {
                    let is_name = target.chars().all(|c| c.is_alphanumeric() || c == '_');
                    if is_name && target != "_" && !is_error(target) {
                        more.push(target.to_owned());
                    }
                }
            }
            about.append(&mut more);
        }
        let is_checked = (start..end).any(|at| {
            let asks = conditions(&self.raw, at).iter().any(|clause| {
                !asks_if_empty(clause)
                    && !(self.is_url_target && asks_only_scheme(clause))
                    && mentions(&code_only(clause), &about).is_some()
            });
            asks && !seen.is_some_and(|seen| self.is_over(at, end, path, seen))
        });
        if is_checked {
            return Some(USED_IN_CHECK);
        }
        let code = &self.function.code[..end];
        let mut given = Vec::new();
        for at in start..end {
            let call = statement(code, at);
            for (from, callee) in callees(&code[at]) {
                let end = closing(&call[from..]).unwrap_or(callee.len());
                let args = &call[from + callee.len()..from + end];
                // The body of a function inside the call is read line by line.
                let args = args.split("func(").next().unwrap_or("");
                if callee != "func" && mentions(args, &about).is_some() {
                    given.push(callee.to_owned());
                }
            }
        }
        given.iter().find_map(|callee| self.judge(callee))
    }

    /// The block of the `if` at line `at` ends before line `end`, and what comes after it is the
    /// same whether it ran or not: it does not leave, and it sets nothing that is used later.
    fn is_over(&self, at: usize, end: usize, path: &str, seen: &HashSet<String>) -> bool {
        const LEAVES: &[&str] = &["return", "continue", "break", "goto"];
        let code = &self.function.code;
        if !code[at].trim_start().starts_with("if ") {
            return false;
        }
        let (mut depth, mut is_open) = (0, false);
        let last = (at..end).find(|i| {
            depth += braces(&code[*i]);
            is_open |= code[*i].contains('{');
            is_open && depth <= 0
        });
        let Some(last) = last.filter(|last| *last > at) else {
            return false;
        };
        let root = |path: &str| {
            path.split(['.', '['])
                .next()
                .unwrap_or("")
                .trim()
                .to_owned()
        };
        let own = root(path);
        let is_used = |name: &String| {
            let mut later = (last..end).flat_map(|i| conditions(&self.raw, i));
            *name == own || seen.contains(name) || later.any(|c| uses(&code_only(&c), name))
        };
        code[at + 1..=last].iter().all(|line| {
            let line = line.trim();
            let word = line.split([' ', ';']).next().unwrap_or("");
            if LEAVES.contains(&word) || line.ends_with("++") || line.ends_with("--") {
                return false;
            }
            let works = callees(line).iter().all(|(_, callee)| {
                let name = callee.rsplit('.').next().unwrap_or(callee);
                let root = callee.split('.').next().unwrap_or(callee);
                !names_any(name, &[STOPS])
                    && (BUILTINS.contains(callee)
                        || PLAIN_METHODS.contains(&name)
                        || self.is_standard(root))
            });
            let sets = split_assignment(line).is_some_and(|(left, _)| {
                !line.contains(" := ") && left.split(',').any(|target| is_used(&root(target)))
            });
            works && !sets
        })
    }

    /// Why `callee` may check or replace what it gets.
    fn judge(&mut self, callee: &str) -> Option<&'static str> {
        let (owner, name) = callee.rsplit_once('.').unwrap_or(("", callee));
        let root = callee.split('.').next().unwrap_or(callee);
        if BUILTINS.contains(&callee)
            || PLAIN_METHODS.contains(&name)
            || names_any(name, &[FILLS])
            || self.is_request(root)
        {
            return None;
        }
        if ROUTE_READS.contains(&callee) {
            return match (self.is_path, root) {
                (false, _) => None,
                (true, "mux") => {
                    project::cleans_routes(self.src, &self.path).then_some(CLEANED_PATH)
                }
                // `chi.URLParam` and `httprouter.ParamsFromContext` do not clean URL-decoded
                // path traversal segments (`..%2f` or wildcard `*`), so they remain direct input.
                (true, _) => None,
            };
        }
        let is_own = !callee.contains('.') || self.function.receiver() == Some(owner);
        let folder = if is_own {
            folder_of(&self.path).to_owned()
        } else {
            match self.packages.get(root) {
                Some(Package::Standard) => return None,
                Some(Package::Own(folder)) if owner == root => folder.clone(),
                Some(_) => return Some(HANDED_ON),
                None if KNOWN_CALLS.contains(&root) || self.is_standard_value(root) => return None,
                None => return Some(HANDED_ON),
            }
        };
        if self.depth >= MAX_DEPTH {
            return Some(HANDED_ON);
        }
        let is_path = self.is_path;
        let is_url_target = self.is_url_target;
        let declared = format!("type {name} ");
        for file in project::files_in(self.src.root, &folder) {
            if let Some(line) = place_of(self.src, &file, name) {
                let inner = Scope::at(&mut *self.src, &file, line, self.depth + 1);
                return inner.map_or(Some(HANDED_ON), |mut inner| {
                    inner.is_path = is_path;
                    inner.is_url_target = is_url_target;
                    inner.judge_whole()
                });
            }
            // `pathName(text)` only changes the type.
            if self
                .src
                .lines(&file)
                .iter()
                .any(|l| l.starts_with(&declared))
            {
                return None;
            }
        }
        Some(HANDED_ON)
    }

    /// Why this function may check or replace a text or request it gets.
    fn judge_whole(&mut self) -> Option<&'static str> {
        let end = self.function.code.len();
        let head = self.function.signature();
        let mut inputs: Vec<String> = Vec::new();
        for (_, name) in names(&head) {
            let Some(ty) = self.function.parameter_type(name) else {
                continue;
            };
            if self.is_request(name) {
                let request = [name.to_owned()];
                let reads = self
                    .function
                    .code
                    .iter()
                    .filter_map(|l| split_assignment(l));
                let reads = reads.filter(|(_, right)| mentions(right, &request).is_some());
                inputs.extend(
                    reads
                        .filter_map(|(left, _)| left.split(',').next())
                        .map(|name| name.trim().to_owned()),
                );
            } else if ty != "context.Context" && !is_object(&ty) {
                inputs.push(name.to_owned());
            }
        }
        let looks_up = |l: &String| {
            l.trim_start().starts_with("return ")
                && names(l).iter().any(|(at, name)| {
                    let around = enclosing(&l[..*at]);
                    let is_key = around
                        .first()
                        .is_some_and(|(b, c)| *b == '[' && !c.is_empty());
                    is_key && inputs.iter().any(|input| input == name)
                })
        };
        if self.function.code.iter().any(looks_up) {
            return Some(LOOKED_UP);
        }
        inputs.iter().find_map(|input| self.doubt(input, end, None))
    }

    /// `client` in `client := &http.Client{}`: its methods are those of Go's own library.
    fn is_standard_value(&self, name: &str) -> bool {
        let is_standard = |text: &str| {
            let text = text.trim_start().trim_start_matches(['&', '*']);
            let package = text.split(['.', '(', '{']).next().unwrap_or("");
            matches!(self.packages.get(package), Some(Package::Standard))
        };
        if let Some(ty) = self.type_of(name) {
            return is_standard(&ty);
        }
        let values = assigned(&self.function.code, name);
        !values.is_empty() && values.iter().all(|value| is_standard(value))
    }
}

/// The packages this file imports, by the name it uses for them.
pub(super) fn packages(src: &mut Sources<'_>, path: &str) -> HashMap<String, Package> {
    let module = src
        .lines("go.mod")
        .iter()
        .find_map(|l| l.strip_prefix("module ")?.split_whitespace().next())
        .map(str::to_owned);
    let is_name = |text: &str| text.chars().all(|c| c.is_alphanumeric() || c == '_');
    let is_version = |part: &str| {
        part.strip_prefix('v')
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    };
    let mut found = HashMap::new();
    for line in import_lines(src.lines(path)) {
        let mut parts = line.splitn(3, '"');
        let (Some(before), Some(import), Some(after)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let alias = before.trim().trim_start_matches("import").trim();
        let after = after.trim();
        if !is_name(alias) || !(after.is_empty() || after.starts_with("//")) {
            continue;
        }
        let last = import.rsplit('/').find(|part| !is_version(part));
        let last = last.and_then(|part| part.split('.').next()).unwrap_or("");
        let name = if alias.is_empty() { last } else { alias };
        let own = module
            .as_deref()
            .and_then(|module| import.strip_prefix(module))
            .filter(|rest| rest.is_empty() || rest.starts_with('/'));
        let host = import.split('/').next().unwrap_or("");
        let package = match own {
            Some(rest) => Package::Own(rest.trim_start_matches('/').to_owned()),
            // Go's own team makes the packages in `golang.org/x/net`.
            None if host.contains('.') && !import.starts_with("golang.org/x/net/") => {
                Package::Foreign
            }
            None => Package::Standard,
        };
        found.insert(name.to_owned(), package);
    }
    found
}

pub(super) fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

impl Function {
    /// The lines of the request handlers in this function that the finding is not in. They run for
    /// other requests, so nothing there checks the value here.
    fn other_handlers(&self) -> Vec<usize> {
        let mut found = Vec::new();
        let mut at = 1;
        while at < self.code.len() {
            match handler_end(&self.code, at) {
                Some(end) if !(at..=end).contains(&self.at) => {
                    found.extend(at..=end);
                    at = end + 1;
                }
                _ => at += 1,
            }
        }
        found
    }

    pub(super) fn without_other_handlers(mut self) -> Self {
        for at in self.other_handlers() {
            self.code[at].clear();
        }
        self
    }
}

/// The last line of the `func(w http.ResponseWriter, r *http.Request) {` that starts at line `at`.
fn handler_end(code: &[String], at: usize) -> Option<usize> {
    let line = &code[at];
    let handler = &line[line.find("func(")?..];
    let list = &handler["func(".len()..closing(handler)?];
    let takes_request = split_top(list, ',').iter().any(|parameter| {
        let ty = parameter.rsplit(' ').next().unwrap_or("");
        let kind = ty.rsplit(['.', '*']).next().unwrap_or("");
        ty != "context.Context" && REQUEST_TYPES.contains(&kind)
    });
    if !takes_request || !handler.contains('{') {
        return None;
    }
    let mut depth = 0;
    (at..code.len()).find(|i| {
        depth += braces(if *i == at { handler } else { &code[*i] });
        depth <= 0
    })
}

/// How many braces the line opens and does not close.
fn braces(line: &str) -> i32 {
    line.chars()
        .map(|c| i32::from(c == '{') - i32::from(c == '}'))
        .sum()
}

fn is_error(name: &str) -> bool {
    name == "err" || name.ends_with("Err") || name.ends_with("Error")
}

/// `form.Next`, `parts[0]` or, for a method, what it is called on. `GetNext()` counts as a field.
fn path_of(text: &str) -> (String, bool) {
    let is_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
    let mut end = 0;
    loop {
        let rest = &text[end..];
        end += rest.find(|c: char| !is_part(c)).unwrap_or(rest.len());
        let index = text[end..]
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'));
        match index {
            Some((n, _)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => {
                end += n.len() + 2;
            }
            _ => break,
        }
    }
    let path = text[..end].trim_end_matches('.');
    if !text[end..].starts_with('(') {
        return (path.to_owned(), false);
    }
    match path.rsplit_once('.') {
        Some((_, method)) if method.len() > 3 && method.starts_with("Get") => {
            (path.to_owned(), true)
        }
        Some((owner, _)) => (owner.to_owned(), true),
        None => (path.to_owned(), true),
    }
}

/// The brackets still open at the end of `before`, innermost first, with the name before them.
fn enclosing(before: &str) -> Vec<(char, String)> {
    let mut depth = 0;
    let mut found = Vec::new();
    for (at, c) in before.char_indices().rev() {
        match c {
            ')' | '}' | ']' => depth += 1,
            '(' | '{' | '[' if depth > 0 => depth -= 1,
            '(' | '{' | '[' => {
                let head = &before[..at];
                let name =
                    head.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.'));
                found.push((c, head[name.len()..].to_owned()));
            }
            _ => {}
        }
    }
    found
}

/// One path is the other or a part of it.
fn overlap(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    long.strip_prefix(short)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

/// `code` uses one of the paths. `Some(true)`: inside a call or as a key.
fn mentions(code: &str, about: &[String]) -> Option<bool> {
    let mut found = None;
    for (at, _) in names(code) {
        let (path, _) = path_of(&code[at..]);
        // `&form` is filled, not read.
        if code[..at].ends_with('&') || !about.iter().any(|a| overlap(a, &path)) {
            continue;
        }
        let around = enclosing(&code[..at]);
        if around.iter().any(|(b, name)| *b != '{' && !name.is_empty()) {
            return Some(true);
        }
        found = Some(false);
    }
    found
}

/// The two sides of the assignment that a line starts with, also after `if` and `for`.
fn split_assignment(line: &str) -> Option<(&str, &str)> {
    let mut line = line.trim_start();
    for word in ["} else ", "if ", "for ", "switch ", "var "] {
        line = line.strip_prefix(word).unwrap_or(line);
    }
    let signs = [" := ", " = ", " += "];
    let (at, sign) = signs
        .iter()
        .filter_map(|sign| Some((line.find(sign)?, sign)))
        .min()?;
    let (left, right) = (&line[..at], &line[at + sign.len()..]);
    let is_plain = !left.contains(['(', '"', '{', ';']);
    is_plain.then(|| (left, right.split("; ").next().unwrap_or(right)))
}

/// The parts of the condition that starts at line `at`: of an `if`, a `switch` or one of its cases.
fn conditions(raw: &[String], at: usize) -> Vec<String> {
    let code = |l: &str| l.split(" // ").next().unwrap_or("").trim().to_owned();
    let Some(line) = raw.get(at).map(|l| code(l)) else {
        return Vec::new();
    };
    let line = line.strip_prefix("} else ").unwrap_or(&line);
    if let Some(case) = line.strip_prefix("case ") {
        return vec![case.trim_end_matches(':').to_owned()];
    }
    let head = line
        .strip_prefix("if ")
        .or_else(|| line.strip_prefix("switch "));
    let Some(head) = head else {
        return Vec::new();
    };
    let mut text = head.to_owned();
    for next in raw[at + 1..].iter().take(8) {
        if text.ends_with(['{', '}']) {
            break;
        }
        text.push(' ');
        text.push_str(&code(next));
    }
    let test = text.trim_end_matches('{');
    let test = test.rsplit("; ").next().unwrap_or(test);
    test.split("&&")
        .flat_map(|part| part.split("||"))
        .map(str::to_owned)
        .collect()
}

/// `next == ""` or `len(parts) != 2`: nothing is learned about what the value says.
fn asks_if_empty(clause: &str) -> bool {
    let clause = clause.trim_matches(['(', ')', '!', ' ']);
    let ends = ["== \"\"", "!= \"\"", "== nil", "!= nil"];
    ends.iter().any(|end| clause.ends_with(end)) || clause.starts_with("len(")
}

/// `!strings.HasPrefix(u, "https://")` or `u.Scheme != "https"`: requiring an `http`/`https`
/// scheme never restricts the target host, so it cannot stop open redirect or SSRF.
fn asks_only_scheme(clause: &str) -> bool {
    let mut clause = clause.trim();
    while let Some(inner) = clause.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        clause = inner.trim();
    }
    if let Some(mut rest) = clause.strip_prefix('!') {
        rest = rest.trim();
        while let Some(inner) = rest.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            rest = inner.trim();
        }
        if let Some(inner) = rest
            .strip_prefix("strings.HasPrefix(")
            .and_then(|s| s.strip_suffix(')'))
        {
            if let Some((_, prefix)) = inner.rsplit_once(',') {
                let prefix = prefix.trim().to_ascii_lowercase();
                return matches!(
                    prefix.as_str(),
                    "\"http://\"" | "\"https://\"" | "\"ws://\"" | "\"wss://\""
                );
            }
        }
    }
    if let Some((lhs, rhs)) = clause.split_once("!=") {
        let lhs = lhs.trim();
        let rhs = rhs.trim().to_ascii_lowercase();
        if lhs.ends_with(".Scheme")
            && matches!(
                rhs.as_str(),
                "\"http\"" | "\"https\"" | "\"ws\"" | "\"wss\""
            )
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "package a\nimport (\n\t\"net/http\"\n\t\"net/url\"\n\t\"strings\"\n\t\"fmt\"\n\t\"log\"\n\t\"example.com/app/util\"\n\t\"github.com/other/lib\"\n\t\"github.com/gorilla/mux\"\n)\n";

    /// The note for the last line of `body`, in a project with a second package.
    fn reason(head: &str, body: &str, more: &str) -> Option<&'static str> {
        reason_of("ssrf", head, body, more)
    }

    fn reason_of(rule: &str, head: &str, body: &str, more: &str) -> Option<&'static str> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("go.mod"), "module example.com/app\n").unwrap();
        std::fs::create_dir(dir.path().join("util")).unwrap();
        let util = "package util\nimport \"strings\"\nfunc Join(base, next string) string {\n\treturn base + strings.TrimSpace(next)\n}\nfunc Fix(next string) string {\n\tif strings.Contains(next, \":\") {\n\t\treturn \"/\"\n\t}\n\treturn next\n}\nfunc Find(id string) string {\n\treturn links[id]\n}\n";
        std::fs::write(dir.path().join("util/util.go"), util).unwrap();
        std::fs::write(
            dir.path().join("a.go"),
            format!("{HEAD}{head} {{\n{body}\n}}\n{more}"),
        )
        .unwrap();
        let line = (HEAD.lines().count() + body.lines().count() + 1) as u64;
        note(&mut Sources::new(dir.path()), "a.go", line, rule)
    }

    fn handler(body: &str) -> Option<&'static str> {
        let head = "func (h *H) f(w http.ResponseWriter, r *http.Request)";
        let more = "func (h *H) tidy(to string) string {\n\treturn strings.TrimSpace(to)\n}\nfunc isOwn(to string) bool {\n\treturn strings.HasPrefix(to, own)\n}\n";
        reason(head, body, more)
    }

    #[test]
    fn input_that_goes_straight_into_a_call_is_proven() {
        for body in [
            "\thttp.Redirect(w, r, r.FormValue(\"to\"), 302)",
            "\tto := r.URL.Query().Get(\"to\")\n\tnext := \"https://\" + to\n\thttp.Redirect(w, r, next, 302)",
            "\tto := r.FormValue(\"to\")\n\tif to == \"\" {\n\t\treturn\n\t}\n\tlog.Printf(\"to %s\", to)\n\thttp.Redirect(w, r, to, 302)",
            "\tu, err := url.Parse(r.FormValue(\"to\"))\n\tif err != nil {\n\t\treturn\n\t}\n\thttp.Redirect(w, r, u.String(), 302)",
            "\tresp, err := http.Get(h.tidy(r.FormValue(\"to\")))",
            "\tto := util.Join(h.base, r.FormValue(\"to\"))\n\tresp, err := http.Get(to)",
            "\tvar form Form\n\tjson.NewDecoder(r.Body).Decode(&form)\n\tif form.Kind == \"a\" {\n\t\treturn\n\t}\n\tresp, err := http.Get(form.To)",
            "\tparts := strings.Split(r.FormValue(\"to\"), \"|\")\n\tif len(parts) != 2 {\n\t\treturn\n\t}\n\tname := parts[1]\n\tif strings.Contains(name, \"@\") {\n\t\tname = \"\"\n\t}\n\thttp.Redirect(w, r, parts[0], 302)",
        ] {
            assert_eq!(handler(body), None, "{body}");
        }
        let made = "\treturn func(w http.ResponseWriter, r *http.Request) {\n\t\tto := r.FormValue(\"to\")\n\t\thttp.Redirect(w, r, to, 302)";
        assert_eq!(reason("func f() http.HandlerFunc", made, ""), None);
    }

    #[test]
    fn input_that_may_be_checked_or_replaced_is_open() {
        let to = "\tto := r.FormValue(\"to\")\n";
        let go = "\n\thttp.Redirect(w, r, to, 302)";
        for (body, why) in [
            (
                "\tif !strings.HasPrefix(to, h.base) {\n\t\treturn\n\t}",
                USED_IN_CHECK,
            ),
            ("\tif to != h.own {\n\t\treturn\n\t}", USED_IN_CHECK),
            (
                "\tu, err := url.Parse(to)\n\tif u.Host != h.own {\n\t\treturn\n\t}",
                USED_IN_CHECK,
            ),
            (
                "\tknown := h.hosts[to]\n\tif !known {\n\t\treturn\n\t}",
                USED_IN_CHECK,
            ),
            (
                "\tswitch to {\n\tcase \"a\":\n\t\treturn\n\t}",
                USED_IN_CHECK,
            ),
            ("\tif !isOwn(to) {\n\t\treturn\n\t}", USED_IN_CHECK),
            ("\treq, err := h.store.Start(to)", HANDED_ON),
            (
                "\tif err := lib.Check(to); err != nil {\n\t\treturn\n\t}",
                HANDED_ON,
            ),
            (
                "\tif err := util.Fix(to); err != nil {\n\t\treturn\n\t}",
                USED_IN_CHECK,
            ),
            ("\tto = util.Find(to)", LOOKED_UP),
        ] {
            assert_eq!(handler(&format!("{to}{body}{go}")), Some(why), "{body}");
        }
        let looked_up = "\tto := h.links[r.FormValue(\"id\")]\n\thttp.Redirect(w, r, to, 302)";
        assert_eq!(handler(looked_up), Some(LOOKED_UP));
    }

    #[test]
    fn a_block_that_is_over_checks_nothing() {
        let run = |block: &str| {
            let to = "\tto := r.FormValue(\"to\")\n\tnext, ok := to, false\n";
            handler(&format!(
                "{to}\tif strings.Contains(to, \"..\") {{\n{block}\n\t}}\n\tif !ok {{\n\t\treturn\n\t}}\n\thttp.Redirect(w, r, next, 302)"
            ))
        };
        assert_eq!(run("\t\tlog.Printf(\"%s\", to)\n\t\tcount = 1"), None);
        for block in [
            "\t\treturn",
            "\t\tto = \"/\"",
            "\t\tnext = \"/\"",
            "\t\tok = true",
            "\t\tlog.Fatal(to)",
            "\t\th.refuse(w)",
        ] {
            assert_eq!(run(block), Some(USED_IN_CHECK), "{block}");
        }
        let inside = "\tto := r.FormValue(\"to\")\n\tif strings.HasPrefix(to, h.base) {\n\t\thttp.Redirect(w, r, to, 302)";
        assert_eq!(handler(inside), Some(USED_IN_CHECK));
    }

    #[test]
    fn another_handler_checks_nothing_here() {
        let one = |line: &str| {
            format!("\thttp.HandleFunc(\"/a\", func(w http.ResponseWriter, r *http.Request) {{\n\t\tto := r.Referer()\n{line}\t\thttp.Get(to)")
        };
        let check = "\t\tif to != own {\n\t\t\treturn\n\t\t}\n";
        let both = |first: &str, second: &str| {
            let body = format!("{}\n\t}})\n{}", one(first), one(second));
            reason("func routes(own string)", &body, "")
        };
        assert_eq!(both(check, ""), None);
        assert_eq!(both("", check), Some(USED_IN_CHECK));
    }

    #[test]
    fn input_behind_the_host_does_not_choose_the_server() {
        let get = |address: &str| {
            handler(&format!(
                "\tid := r.FormValue(\"id\")\n\tto := {address}\n\treq, err := http.NewRequest(\"GET\", to, nil)"
            ))
        };
        assert_eq!(get("h.base + \"/users/\" + id"), Some(BEHIND_HOST));
        assert_eq!(get("h.base + r.URL.RequestURI()"), Some(BEHIND_HOST));
        assert_eq!(get("h.base + id"), None);
        assert_eq!(get("\"https://\" + id + \"/users/\""), None);
        let set = "\tu, err := url.Parse(r.FormValue(\"to\"))\n\tu.Host = h.host\n\treq, err := http.NewRequest(\"GET\", u.String(), nil)";
        assert_eq!(handler(set), Some(HOST_IS_SET));
        let given = set.replace("h.host", "r.FormValue(\"host\")");
        assert_eq!(handler(&given), None);
    }

    #[test]
    fn the_error_of_a_function_nobody_read_is_no_input() {
        let send = |made: &str| {
            let head = "func (h *H) f(w http.ResponseWriter, r *http.Request)";
            let body = format!(
                "\tname := r.FormValue(\"name\")\n\terr := {made}\n\tfmt.Fprintln(w, err.Error())"
            );
            reason_of("xss", head, &body, "")
        };
        assert_eq!(send("h.store.Order(name)"), Some(ERROR_TEXT));
        assert_eq!(send("fmt.Errorf(\"no %s\", name)"), None);
    }

    #[test]
    fn a_file_sent_by_the_request_object_needs_input_in_its_name() {
        let send = |file: &str| {
            let body =
                format!("\tid := c.Param(\"id\")\n\tfile, err := {file}\n\treturn c.File(file)");
            let head = "func f(c echo.Context, jobs *Jobs) error";
            reason_of("path-traversal", head, &body, "")
        };
        assert_eq!(send("jobs.OutputOf(id)"), Some(HANDED_ON));
        assert_eq!(send("filepath.Join(\"/data\", id), nil"), None);
    }

    #[test]
    fn a_router_that_cleans_the_path_leaves_no_dots() {
        let read = |setting: &str| {
            let head = "func f(w http.ResponseWriter, r *http.Request)";
            let body = "\tid := mux.Vars(r)[\"id\"]\n\tos.ReadFile(\"/data/\" + id)";
            let more = format!("func routes() {{\n\tr := mux.NewRouter()\n\t{setting}\n}}\n");
            reason_of("path-traversal", head, body, &more)
        };
        assert_eq!(read("r.SkipClean(false)"), Some(CLEANED_PATH));
        assert_eq!(read("r.SkipClean(true)"), None);
    }

    #[test]
    fn answers_and_objects_of_the_caller_are_no_input() {
        let follow =
            "\tto := res.Header.Get(\"Location\")\n\treq, err := http.NewRequest(\"GET\", to, nil)";
        let head = "func f(res *http.Response, req *http.Request)";
        assert_eq!(reason(head, follow, ""), Some(FROM_ANSWER));
        assert_eq!(handler(&follow.replace("res.", "r.")), None);
        let sent =
            "\tres, err := http.Get(h.base)\n\tres, err = http.Get(res.Header.Get(\"Location\"))";
        assert_eq!(handler(sent), Some(FROM_ANSWER));
        let stored = "\thttp.Redirect(w, r, form.GetNext(), 302)";
        let head = "func f(w http.ResponseWriter, r *http.Request, form *Stored)";
        assert_eq!(reason(head, stored, ""), Some(FROM_CALLER));
        let own = "func f(form *Stored)";
        assert_eq!(reason(own, "\thttp.Get(form.Next)", ""), None);
    }

    #[test]
    fn only_the_target_of_a_call_counts() {
        let body = "\tto := r.FormValue(\"to\")\n\tif to != h.own {\n\t\treturn\n\t}\n\treq, err := http.NewRequest(\"POST\", to, r.Body)";
        assert_eq!(handler(body), Some(USED_IN_CHECK));
        assert_eq!(handler(&body.replace("to != h.own", "h.own == \"\"")), None);
    }

    #[test]
    fn logging_with_capital_f_and_scheme_prepend_do_not_hide_open_redirect() {
        let head = "func VerifyEmail(ctx *fiber.Ctx) error";
        let body = "\tdomain := ctx.Query(\"domain\")\n\tlib.InfoF(ctx, \"domain=%s\", domain)\n\tredirectURL := domain\n\tif !strings.HasPrefix(domain, \"https://\") && !strings.HasPrefix(domain, \"http://\") {\n\t\tredirectURL = \"https://\" + domain\n\t}\n\tlib.DebugF(ctx, \"url=%s\", redirectURL)\n\treturn ctx.Redirect(redirectURL, 303)";
        assert_eq!(reason_of("open-redirect", head, body, ""), None);
        // Rejecting `https://` (positive HasPrefix) or checking a host-bearing prefix MUST stay open.
        let rejects_abs = "\tdomain := ctx.Query(\"domain\")\n\tif strings.HasPrefix(domain, \"https://\") {\n\t\treturn nil\n\t}\n\treturn ctx.Redirect(domain, 303)";
        assert_eq!(
            reason_of("open-redirect", head, rejects_abs, ""),
            Some(USED_IN_CHECK)
        );
        let checks_host = "\tdomain := ctx.Query(\"domain\")\n\tif !strings.HasPrefix(domain, \"https://trusted.example\") {\n\t\treturn nil\n\t}\n\treturn ctx.Redirect(domain, 303)";
        assert_eq!(
            reason_of("open-redirect", head, checks_host, ""),
            Some(USED_IN_CHECK)
        );
    }
}
