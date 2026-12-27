//! C# / .NET input, property sinks and object state for `PolyEvaluator`.
//!
//! Text the program's own user supplied (console, desktop text box, environment) carries
//! `LOCAL_INPUT`, text read back from a database row `STORED_INPUT` and a line of a file
//! `FILE_INPUT`. The first two can break a query apart. Naming a file or a program with a whole value
//! is what the program is for; added behind other text (`JOINED_INPUT`) the program meant to limit it.
//! Files hold whole queries and scripts too, so their lines count only behind other text.

use super::super::eval::{
    eval_binary, is_guess, CWE_MASK_LDAPI, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_SSRF,
    CWE_MASK_XPATHI, CWE_MASK_XSS, FILE_INPUT, GUESSED, JOINED_INPUT, LOCAL_INPUT, STORED_INPUT,
};
use super::super::frameworks::csharp;
use super::super::url_safety::{
    kept_only_mask, path_of_this_page, without_origin, NO_PARENT_STEP, ONE_SEGMENT,
};
use super::*;

/// Marker: a bare file name joined below a folder. At worst it is `..`, which no file API opens.
const BELOW_FOLDER: u32 = 1 << 27;

/// Marker, C# only: the answer of a service that got an id and no file name.
const LOOKED_UP: u32 = 1 << 28;

/// Type noted for the variable of a `catch` clause.
const CAUGHT: &str = "caught exception";

/// The origins this file knows.
const ORIGINS: u32 = LOCAL_INPUT | STORED_INPUT | FILE_INPUT;

/// Evaluator state only C# uses.
#[derive(Default)]
pub(super) struct CsState<'a> {
    /// Methods a call by name can be followed into.
    pub(super) methods: Option<&'a cs_calls::CsMethods<'a>>,
    /// Variables at the `break` and `continue` statements of each loop being run.
    pub(super) jumps: Vec<Option<Env>>,
    /// Between `BeginWriteTagHelperAttribute` and its end, output goes to a buffer that is encoded later.
    capturing: bool,
    /// Reader settings that process DTDs.
    dtd_settings: HashSet<String>,
    /// What variables and their fields hold, for the log.
    pub(super) held: HashMap<String, cs_log::Held>,
}

impl<'a> CsState<'a> {
    pub(super) fn with_methods(methods: &'a cs_calls::CsMethods<'a>) -> Self {
        Self {
            methods: Some(methods),
            ..Self::default()
        }
    }
}

/// The input origins that make sense for a weakness; other values come back as unknown.
pub(super) fn visible_args(cwe: &str, args: &[AbstractValue]) -> Vec<AbstractValue> {
    args.iter().map(|v| visible(cwe, v)).collect()
}

fn visible(cwe: &str, value: &AbstractValue) -> AbstractValue {
    let AbstractValue::Sanitized(m) = value else {
        return value.clone();
    };
    if m & BELOW_FOLDER != 0 && cwe == "CWE-22" {
        return AbstractValue::Unknown;
    }
    if m & LOOKED_UP != 0 && cwe == "CWE-22" && is_guess(value) {
        return AbstractValue::Unknown;
    }
    if m & ORIGINS == 0 {
        return value.clone();
    }
    let query = matches!(cwe, "CWE-89" | "CWE-90" | "CWE-643");
    let joined = m & JOINED_INPUT != 0;
    let local = query || cwe == "CWE-94" || (joined && matches!(cwe, "CWE-22" | "CWE-78"));
    let stored = query
        || matches!(cwe, "CWE-78" | "CWE-79")
        || (joined && matches!(cwe, "CWE-22" | "CWE-94"));
    let line = joined && (query || matches!(cwe, "CWE-22" | "CWE-78" | "CWE-79" | "CWE-94"));
    let seen = (m & LOCAL_INPUT != 0 && local)
        || (m & STORED_INPUT != 0 && stored)
        || (m & FILE_INPUT != 0 && line);
    if seen {
        value.clone()
    } else {
        AbstractValue::Unknown
    }
}

/// What a service made of the values it got. `exports.GetPath(id)` finds the file by itself, but
/// `themes.Pack(fileName)` may have used the name as it is.
pub(super) fn service_answer(
    receiver: &AbstractValue,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> AbstractValue {
    let cannot_leave = ONE_SEGMENT | NO_PARENT_STEP;
    let named = |value: &AbstractValue, by_name: bool| match value {
        AbstractValue::Sanitized(m) if is_guess(value) => m & LOOKED_UP == 0,
        AbstractValue::Sanitized(m) if m & cannot_leave == cannot_leave => false,
        other => other.is_unprotected() && by_name,
    };
    let from_name = named(receiver, true)
        || args
            .iter()
            .zip(raw_args)
            .any(|(value, raw)| named(value, names_a_file(raw)));
    AbstractValue::Sanitized(if from_name {
        GUESSED
    } else {
        GUESSED | LOOKED_UP
    })
}

/// `fileName`, `dto.Path`, `themeFolder`
fn names_a_file(expr: &str) -> bool {
    expr.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|word| {
            let word = word.to_ascii_lowercase();
            ["name", "file", "path", "folder", "dir", "directory"]
                .iter()
                .any(|w| word.ends_with(w))
        })
}

/// `value`, read from `field`, with the checks that field passed.
pub(super) fn checked(env: &Env, field: &str, value: AbstractValue) -> AbstractValue {
    match env.field_checks.get(field) {
        Some(mask) => value.with_sanitized(*mask),
        None => value,
    }
}

/// `Request.Path`, `context.Request.QueryString`: the whole path or query of this request.
pub(super) fn is_request_path(expr: &str) -> bool {
    expr.rsplit_once('.').is_some_and(|(owner, part)| {
        matches!(part, "Path" | "PathBase" | "QueryString")
            && owner.rsplit('.').next() == Some("Request")
    })
}

/// `value`, known to be an address on this site.
pub(super) fn on_this_site(value: &AbstractValue) -> AbstractValue {
    match path_of_this_page() {
        AbstractValue::Sanitized(mask) => value.with_sanitized(mask),
        _ => value.clone(),
    }
}

/// `Replace(".", "")` and `Replace("..", "_")` leave no `..` behind. `Replace("../", "")` does.
fn removes_parent_steps(raw_args: &[&str]) -> bool {
    let [dots, with, ..] = raw_args else {
        return false;
    };
    match *dots {
        r#"".""# | r#""..""# => {
            matches!(
                *with,
                r#""""# | r#""_""# | r#""-""# | "string.Empty" | "String.Empty"
            )
        }
        "'.'" => matches!(*with, "'_'" | "'-'"),
        _ => false,
    }
}

/// What is left of a value marked as one part of a path after a call that only shortens it or changes
/// its case, or puts in text without separators.
fn part_after_call(
    value: &AbstractValue,
    method: &str,
    raw_args: &[&str],
) -> Option<AbstractValue> {
    let AbstractValue::Sanitized(m) = value else {
        return None;
    };
    let kept = match method {
        "Substring" | "Trim" | "TrimStart" | "TrimEnd" | "ToLower" | "ToLowerInvariant"
        | "ToUpper" | "ToUpperInvariant" | "ToString" => ONE_SEGMENT | NO_PARENT_STEP,
        "Replace" if !raw_args.get(1)?.contains(['/', '\\']) => ONE_SEGMENT,
        _ => return None,
    };
    let marks = m & kept;
    (marks != 0 && value.is_unprotected())
        .then(|| AbstractValue::Sanitized(marks | (m & (ORIGINS | JOINED_INPUT))))
}

/// `name.Substring(name.LastIndexOf("."))`, also through `dot = name.LastIndexOf(".")`: the text has
/// one dot at most.
fn starts_at_last_dot(fn_text: &str, owner: &str, start: &str) -> bool {
    ["\".\"", "'.'"].iter().any(|dot| {
        let call = format!("{owner}.LastIndexOf({dot})");
        start == call
            || (is_plain_ident(start)
                && times_set(fn_text, start) == 1
                && fn_text.contains(&format!("{start} = {call};")))
    })
}

/// The text between the quotes of `"[^0-9]"` or `@"[^0-9]"`, when nothing in it is escaped.
fn plain_literal(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let text = raw.strip_prefix('@').unwrap_or(raw);
    let text = text.strip_prefix('"')?.strip_suffix('"')?;
    (!text.contains(['"', '\\'])).then_some(text)
}

/// `copy = new MemoryStream()`, then only `formatter.Serialize(copy, value)`: reading it back gives the
/// program's own object. `text` is the method around it.
pub(crate) fn holds_own_copy(text: &str, stream: &str) -> bool {
    let written = [
        format!("{stream}.Write"),
        format!("{stream}.SetLength"),
        format!("CopyTo({stream}"),
        format!("CopyToAsync({stream}"),
        format!("Writer({stream}"),
    ];
    is_plain_ident(stream)
        && times_set(text, stream) == 1
        && text.contains(&format!("{stream} = new MemoryStream()"))
        && text.contains(&format!(".Serialize({stream},"))
        && !written.iter().any(|w| text.contains(w.as_str()))
}

/// Request variables the web server sets by itself.
fn is_set_by_server(name: &str) -> bool {
    matches!(
        name,
        "APP_POOL_ID"
            | "APPL_MD_PATH"
            | "APPL_PHYSICAL_PATH"
            | "GATEWAY_INTERFACE"
            | "INSTANCE_ID"
            | "INSTANCE_META_PATH"
            | "LOCAL_ADDR"
            | "SERVER_PORT"
            | "SERVER_PORT_SECURE"
            | "SERVER_SOFTWARE"
    )
}

/// `List<Post>`, `IEnumerable<Post>`: things of a class, not text or data the caller sent.
fn lists_things(ty: &str) -> bool {
    let ty = ty.trim().trim_end_matches('?');
    let Some((list, item)) = ty.strip_suffix('>').and_then(|t| t.split_once('<')) else {
        return false;
    };
    let list = matches!(
        list.rsplit('.').next().unwrap_or(list),
        "List"
            | "IList"
            | "IEnumerable"
            | "ICollection"
            | "IReadOnlyList"
            | "IReadOnlyCollection"
            | "IQueryable"
    );
    let text = [
        "String", "Object", "Uri", "Json", "JToken", "JObject", "File", "Header", "Match", "Char",
        "Dto", "Model", "Input", "Request",
    ];
    list && is_plain_ident(item)
        && item.starts_with(|c: char| c.is_ascii_uppercase())
        && !text.iter().any(|w| item.contains(w))
}

/// `new FileInfo(path).Name` is the last part of the path only.
pub(super) fn file_part(object: &str, prop: &str, value: AbstractValue) -> AbstractValue {
    let info = ["new FileInfo(", "new System.IO.FileInfo("]
        .iter()
        .any(|start| object.starts_with(start));
    match prop {
        "Name" if info => value.with_sanitized(ONE_SEGMENT),
        "Extension" if info => value.with_sanitized(ONE_SEGMENT | NO_PARENT_STEP),
        _ => value,
    }
}

/// `Search.Hits`, `Posts.FindByTag`: looks for stored things by the text it gets.
fn looks_things_up(callee: &str) -> bool {
    let method = callee.rsplit('.').next().unwrap_or(callee);
    let reads = [
        "Search", "Find", "Get", "Query", "Hits", "Load", "Fetch", "List", "Select",
    ];
    let turns = [
        "Json", "Xml", "Pars", "erial", "Request", "Header", "Form", "Decod",
    ];
    reads.iter().any(|w| method.contains(w)) && !turns.iter().any(|w| callee.contains(w))
}

/// How often a function has `name = value`.
fn times_set(fn_text: &str, name: &str) -> usize {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
    fn_text
        .match_indices(name)
        .filter(|(at, _)| {
            let value = fn_text[at + name.len()..].trim_start().strip_prefix('=');
            !fn_text[..*at].ends_with(part) && value.is_some_and(|v| !v.starts_with(['=', '>']))
        })
        .count()
}

/// Variables that hold the folder of `path`: `dir = Path.GetDirectoryName(path)`, each set once.
pub(super) fn folders_of(fn_text: &str, path: &str) -> Vec<String> {
    let call = format!("= Path.GetDirectoryName({path});");
    if times_set(fn_text, path) != 1 {
        return Vec::new();
    }
    fn_text
        .match_indices(&call)
        .filter_map(|(at, _)| fn_text[..at].split_whitespace().next_back())
        .filter(|name| is_plain_ident(name) && times_set(fn_text, name) == 1)
        .map(str::to_owned)
        .collect()
}

/// `left + right`, noting input that is added behind text of the program.
pub(super) fn joined(left: &AbstractValue, right: &AbstractValue) -> AbstractValue {
    // `~/cart/` is a path of this site.
    let from_root = match left {
        AbstractValue::ConstStr(s) if !right.is_always_safe() => s
            .strip_prefix("~/")
            .filter(|rest| !rest.is_empty() && !rest.starts_with(['/', '\\']))
            .map(|rest| AbstractValue::ConstStr(format!("/{rest}"))),
        _ => None,
    };
    let left = from_root.as_ref().unwrap_or(left);
    let behind_text = match left {
        AbstractValue::ConstStr(s) => !s.trim().is_empty(),
        other => other.is_always_safe(),
    };
    let sum = cs_address::keep_address(left, right, eval_binary("+", left, right));
    match sum {
        AbstractValue::Sanitized(m) if behind_text && m & ORIGINS != 0 => {
            AbstractValue::Sanitized(m | JOINED_INPUT)
        }
        other => other,
    }
}

/// Calls that encode both `'` and `"`.
pub(super) fn escapes_quotes(callee: &str) -> bool {
    let (owner, name) = callee.rsplit_once('.').unwrap_or(("", callee));
    let owner = owner.rsplit('.').next().unwrap_or(owner);
    matches!(
        (owner, name),
        ("SecurityElement", "Escape")
            | (
                "HttpUtility" | "WebUtility" | "Server" | "AntiXssEncoder",
                "HtmlEncode"
            )
    )
}

/// `_files.GetFileUrl(id)`: a service answers, and what it makes of the text is not known. Text
/// functions are called on a class (`Uri.EscapeDataString`) or on the text.
pub(super) fn is_call_on_another_object(callee: &str) -> bool {
    let Some((object, method)) = callee.rsplit_once('.') else {
        return false;
    };
    let object = object.trim_start_matches("await ").trim();
    let object = object.strip_prefix("this.").unwrap_or(object);
    let plain = object
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'));
    let text = [
        "Append", "Format", "Replace", "Concat", "Join", "Insert", "Encod", "Decod",
    ];
    let builds = method.starts_with("ToString")
        || method == "ToAbsoluteUri"
        || text.iter().any(|w| method.contains(w));
    plain
        && !builds
        && (object == "Url"
            || object.ends_with(".Instance")
            || object.starts_with(|c: char| c == '_' || c.is_ascii_lowercase()))
}

/// The value of text built from `parts` by a call no rule knows.
pub(super) fn mixed<'v>(parts: impl Iterator<Item = &'v AbstractValue>) -> AbstractValue {
    let mut origin = 0;
    for value in parts.filter(|v| v.is_unprotected()) {
        match value {
            AbstractValue::Sanitized(m) if m & ORIGINS != 0 => {
                origin |= m & (ORIGINS | JOINED_INPUT);
            }
            _ => return AbstractValue::Tainted,
        }
    }
    if origin == 0 {
        AbstractValue::Unknown
    } else {
        AbstractValue::Sanitized(origin)
    }
}

/// `new MemoryStream(Encoding.UTF8.GetBytes("text"))`: the program's own data.
fn is_fixed_data(raw: &str) -> bool {
    let mut t = raw.trim();
    let mut wrapped = 0;
    while let Some(open) = t.find('(').filter(|_| t.ends_with(')')) {
        let callee = t[..open].trim();
        let short = callee.rsplit(['.', ' ']).next().unwrap_or("");
        if !matches!(short, "MemoryStream" | "GetBytes" | "FromBase64String") {
            return false;
        }
        t = t[open + 1..t.len() - 1].trim();
        wrapped += 1;
    }
    let t = t.trim_start_matches('@');
    wrapped > 0 && t.len() > 1 && t.starts_with('"') && t.ends_with('"') && {
        let inner = t[1..t.len() - 1].replace("\\\"", "").replace("\"\"", "");
        !inner.contains('"')
    }
}

/// `new byte[] { 1, 2 }`, `{ 1, 2 }`
fn is_byte_literal(raw: &str) -> bool {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let items = match compact.strip_prefix("newbyte[") {
        Some(rest) => rest.split_once("]{").map(|(_, t)| t),
        None => compact.strip_prefix('{'),
    };
    items.and_then(|t| t.strip_suffix('}')).is_some_and(|t| {
        !t.is_empty()
            && t.chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ',' | 'x' | 'X'))
    })
}

/// `folder + Path.DirectorySeparatorChar`, also inside `Path.GetFullPath(..)`, which keeps it.
pub(super) fn ends_with_separator(expr: &str) -> bool {
    let compact: String = expr.chars().filter(|c| !c.is_whitespace()).collect();
    let inner = compact
        .strip_prefix("Path.GetFullPath(")
        .and_then(|t| t.strip_suffix(')'))
        .unwrap_or(&compact);
    let inner = inner.strip_suffix(".ToString()").unwrap_or(inner);
    inner.ends_with("+Path.DirectorySeparatorChar") && !inner.contains(['?', ':'])
}

/// `if (!root.EndsWith(Path.DirectorySeparatorChar)) root += Path.DirectorySeparatorChar;`
pub(super) fn separator_added(fn_text: &str, name: &str) -> bool {
    is_plain_ident(name) && {
        let compact: String = fn_text.chars().filter(|c| !c.is_whitespace()).collect();
        compact.contains(&format!("(!{name}.EndsWith(Path.DirectorySeparatorChar"))
            && compact.contains(&format!("{name}+=Path.DirectorySeparatorChar"))
    }
}

/// Columns that hold numbers or dates by their name.
fn is_scalar_column(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "id", "count", "num", "number", "date", "time", "price", "qty", "quantity", "amount",
        "total", "age", "year", "status", "flag",
    ]
    .iter()
    .any(|t| key.ends_with(t))
}

/// `GetType(name)`, `CreateInstance(name)` or `CreateInstance(assembly, name)`. After a `Type`
/// object the arguments go to the constructor.
fn names_a_type(args: &[AbstractValue]) -> bool {
    let chosen = |i: usize| {
        args.get(i)
            .is_some_and(|v| visible("CWE-470", v).is_unprotected())
    };
    chosen(0) || (args.first().is_some_and(AbstractValue::is_always_safe) && chosen(1))
}

/// `Response.ContentType = "application/json"`: a browser runs no markup in such an answer. False when
/// the function also sets another type.
fn answers_no_page(text: &str) -> bool {
    let set = [
        "ContentType = \"",
        "\"Content-Type\", \"",
        "\"Content-Type\"] = \"",
    ];
    let mut types = set.iter().flat_map(|s| text.split(*s).skip(1)).peekable();
    let plain = ["application/json", "text/json", "text/plain", "text/css"];
    types.peek().is_some() && types.all(|t| plain.iter().any(|p| t.starts_with(p)))
}

/// `IThemesController`: a class behind it is a service of the program, not a web controller.
fn is_interface_name(ty: &str) -> bool {
    let name = ty.rsplit('.').next().unwrap_or(ty);
    let mut chars = name.chars();
    chars.next() == Some('I')
        && chars.next().is_some_and(char::is_uppercase)
        && chars.next().is_some_and(char::is_lowercase)
}

fn is_row_reader(ty: &str) -> bool {
    ty.ends_with("DataReader") || matches!(ty, "IDataRecord" | "DbDataRecord")
}

impl<'a> PolyEvaluator<'a> {
    pub(super) fn cs_type(&self, expr: &str) -> &str {
        let name = expr
            .trim()
            .trim_start_matches("this.")
            .trim_end_matches(['?', '!']);
        self.var_types.get(name).map_or("", String::as_str)
    }

    /// `_orders.Create(..)` where the type of `_orders` is declared in another file. A method of
    /// the same name here is a different one.
    pub(super) fn cs_is_foreign(&self, callee: &str) -> bool {
        let ty = callee.rsplit_once('.').map_or("", |(o, _)| self.cs_type(o));
        let declared = |name: &str| {
            ["class", "record", "struct", "interface"]
                .iter()
                .any(|kind| self.source.contains(&format!("{kind} {name}")))
        };
        !ty.is_empty() && !declared(ty) && !ty.strip_prefix('I').is_some_and(declared)
    }

    pub(super) fn cs_is_web(&self) -> bool {
        self.source.contains("System.Web") || self.source.contains("AspNetCore")
    }

    /// Sinks reached by `value` for one weakness.
    fn cs_reaches(value: &AbstractValue, cwe: &str, mask: u32) -> bool {
        let value = visible(cwe, value);
        if mask == 0 {
            value.is_unprotected()
        } else {
            value.is_tainted_for(mask)
        }
    }

    pub(super) fn cs_report(
        &mut self,
        line: u64,
        cwe: &'static str,
        rule: &'static str,
        text: &'static str,
    ) {
        let known = self
            .analysis
            .detected_sinks
            .iter()
            .any(|s| s.line == line && s.cwe == cwe);
        if !known {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe,
                rule_id: rule,
                message: text,
            });
        }
    }

    /// Public methods of a controller, page handlers, Minimal API lambdas (`app.MapGet(...)`),
    /// `[HttpGet]`/`[HttpPost]` actions, and web methods take their parameters from the request.
    pub(super) fn cs_is_action(&self, fn_node: Node<'a>) -> bool {
        if matches!(
            fn_node.kind(),
            "lambda_expression" | "anonymous_method_expression"
        ) {
            return self.cs_is_minimal_api_handler(fn_node);
        }
        if fn_node.kind() != "method_declaration" {
            return false;
        }
        let mut public = false;
        let mut web_method = false;
        let mut http_attr = false;
        for ch in fn_node.children(&mut fn_node.walk()) {
            match ch.kind() {
                "modifier" => match self.text(ch) {
                    "public" => public = true,
                    "static" | "override" | "abstract" => return false,
                    _ => {}
                },
                "attribute_list" => {
                    let text = self.text(ch);
                    if text.contains("NonAction") {
                        return false;
                    }
                    web_method |= text.contains("WebMethod");
                    http_attr |= [
                        "HttpGet",
                        "HttpPost",
                        "HttpPut",
                        "HttpDelete",
                        "HttpPatch",
                        "HttpHead",
                        "Route(",
                    ]
                    .iter()
                    .any(|a| text.contains(a));
                }
                _ => {}
            }
        }
        if !public {
            return false;
        }
        if web_method || http_attr {
            return true;
        }
        let Some(class) = fn_node.parent().and_then(|list| list.parent()) else {
            return false;
        };
        let bases = class
            .named_children(&mut class.walk())
            .find(|n| n.kind() == "base_list")
            .map_or("", |n| self.text(n));
        let base = |suffixes: &[&str]| {
            bases.trim_start_matches(':').split(',').any(|b| {
                let b = b.split('<').next().unwrap_or(b).trim();
                !is_interface_name(b) && suffixes.iter().any(|s| b.ends_with(s))
            })
        };
        let name = fn_node
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        let mvc = ["Mvc", "System.Web", "AspNetCore", "ActionResult"]
            .iter()
            .any(|t| self.source.contains(t));
        (mvc && base(&["Controller", "ControllerBase"]))
            || (base(&["PageModel"]) && (name.starts_with("OnGet") || name.starts_with("OnPost")))
    }

    /// `app.MapGet("/search", (string q, SqlConnection db) => ...)` Minimal API route handler.
    fn cs_is_minimal_api_handler(&self, fn_node: Node<'a>) -> bool {
        let mut cur = fn_node.parent();
        for _ in 0..4 {
            let Some(node) = cur else { break };
            if node.kind() == "invocation_expression" {
                let callee = node
                    .child_by_field_name("function")
                    .map_or("", |n| self.text(n));
                let method = callee.rsplit('.').next().unwrap_or(callee).trim();
                return matches!(
                    method,
                    "MapGet" | "MapPost" | "MapPut" | "MapDelete" | "MapPatch" | "MapMethods"
                );
            }
            cur = node.parent();
        }
        false
    }

    /// `box.Text`, `reader["name"]`, `entry.FullName`, `upload.FileName`
    pub(super) fn cs_input(&mut self, node: Node<'a>) -> Option<AbstractValue> {
        let object = node
            .child_by_field_name("expression")
            .or_else(|| node.named_child(0))?;
        let owner = self.text(object);
        let ty = self.cs_type(owner).to_owned();
        if node.kind() == "element_access_expression" {
            let key = node
                .child_by_field_name("subscript")
                .or_else(|| node.named_child(1))
                .map_or("", |n| self.text(n));
            let key = key.trim_matches(['[', ']']).trim();
            if owner.ends_with("ServerVariables") && is_set_by_server(key.trim_matches('"')) {
                return Some(AbstractValue::Unknown);
            }
            let row = is_row_reader(&ty) || ty == "DataRow";
            if row && key.starts_with('"') && !is_scalar_column(key.trim_matches('"')) {
                self.analysis.incomplete = true;
                return Some(AbstractValue::Sanitized(STORED_INPUT));
            }
            return None;
        }
        let prop = node
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        match prop {
            "Text" | "Value" | "SelectedValue" => {
                let name = owner.rsplit('.').next().unwrap_or(owner);
                let control = matches!(
                    (ty.as_str(), prop),
                    (
                        "TextBox" | "RichTextBox" | "MaskedTextBox" | "ComboBox",
                        "Text" | "SelectedValue"
                    ) | ("DropDownList" | "ListBox", "SelectedValue")
                        | (
                            "HiddenField"
                                | "HtmlInputText"
                                | "HtmlInputHidden"
                                | "HtmlInputPassword"
                                | "HtmlTextArea",
                            "Value"
                        )
                );
                // Web Forms declares its controls in another file: `txtName`, `nameTextBox`.
                let by_name = ty.is_empty()
                    && prop == "Text"
                    && is_plain_ident(name)
                    && (name.ends_with("TextBox")
                        || name.strip_prefix("txt").is_some_and(|rest| {
                            rest.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
                        }));
                if !control && !by_name {
                    return None;
                }
                let desktop = self.source.contains(&format!("Windows.Forms.{ty} "))
                    || !self.source.contains("System.Web");
                if desktop {
                    self.analysis.incomplete = true;
                    return Some(AbstractValue::Sanitized(LOCAL_INPUT));
                }
                Some(AbstractValue::Tainted)
            }
            "FullName" if ty == "ZipArchiveEntry" || ty == "TarEntry" => {
                Some(AbstractValue::Tainted)
            }
            "Name" if ty == "ZipEntry" || ty == "TarEntry" => Some(AbstractValue::Tainted),
            "FileName"
                if matches!(
                    ty.as_str(),
                    "IFormFile" | "HttpPostedFile" | "HttpPostedFileBase"
                ) =>
            {
                Some(AbstractValue::Tainted)
            }
            "Length" | "Count" => Some(AbstractValue::Unknown),
            _ => None,
        }
    }

    /// `foreach (var entry in archive.Entries)`, `foreach (DataRow row in t.Rows)`
    pub(super) fn note_cs_loop_type(&mut self, node: Node<'a>) {
        if node.kind() != "foreach_statement" {
            return;
        }
        self.note_cs_held_loop(node);
        let text = |field: &str| node.child_by_field_name(field).map_or("", |n| self.text(n));
        let (ty, name, over) = (text("type"), text("left"), text("right"));
        if !is_plain_ident(name) {
            return;
        }
        let ty = if ty != "var" {
            simple_type_name(ty)
        } else if over.ends_with(".Entries") && self.source.contains("ZipArchive") {
            "ZipArchiveEntry".to_owned()
        } else {
            String::new()
        };
        if ty.is_empty() {
            self.var_types.remove(name);
        } else {
            self.var_types.insert(name.to_owned(), ty);
        }
    }

    /// Types and settings that follow from `name = value`.
    pub(super) fn note_cs_binding(&mut self, name: &str, value: Option<Node<'a>>) {
        self.note_cs_held(name, value);
        let text = value.map_or("", |n| self.text(n)).trim();
        let ty = if text.contains(".ExecuteReader(") || text.contains(".ExecuteReaderAsync(") {
            "DbDataReader"
        } else if text.contains(".CreateClient(") {
            "HttpClient"
        } else if text.starts_with("XmlWriter.Create(") {
            "XmlWriter"
        } else if ["Path.", "string.", "String.", "$\"", "\"", "@\""]
            .iter()
            .any(|p| text.starts_with(p))
        {
            "string"
        } else {
            ""
        };
        if !ty.is_empty() && self.cs_type(name).is_empty() {
            self.var_types.insert(name.to_owned(), ty.to_owned());
        }
        if text.starts_with("new XmlReaderSettings") {
            if text.contains("DtdProcessing.Parse") {
                self.cs.dtd_settings.insert(name.to_owned());
            } else {
                self.cs.dtd_settings.remove(name);
            }
            if text.contains("XmlUrlResolver") {
                self.unsafe_xml_docs.insert(name.to_owned());
            }
        }
    }

    /// Calls that hand on text, and output calls that depend on state. Runs before the catalog.
    pub(super) fn eval_cs_call(
        &mut self,
        func_txt: &str,
        mname: &str,
        recv: &AbstractValue,
        args: &[AbstractValue],
        raw_args: &[&str],
        line: u64,
    ) -> Option<AbstractValue> {
        let owner = func_txt.rsplit_once('.').map_or("", |(o, _)| o.trim());
        match mname {
            "Write" | "WriteAsync" | "WriteLine"
                if owner.ends_with("Response") && raw_args.iter().any(|a| self.is_caught(a)) =>
            {
                self.cs_report(
                    line,
                    "CWE-209",
                    "otto.verifier.csharp.exception-exposure",
                    "Exception details with a stack trace are sent to the client.",
                );
            }
            "CreateEncryptor" | "CreateDecryptor" => {
                if let Some((key, value)) = raw_args.first().zip(args.first()) {
                    self.check_key(key, value, line);
                }
                if let Some((iv, value)) = raw_args.get(1).zip(args.get(1)) {
                    if mname == "CreateEncryptor" {
                        self.check_iv(iv, value, line);
                    }
                }
            }
            "BeginWriteTagHelperAttribute" => self.cs.capturing = true,
            "EndWriteTagHelperAttribute" => self.cs.capturing = false,
            "WriteLiteral" | "WriteLiteralTo" if matches!(owner, "" | "this") => {
                let value = args.last().cloned().unwrap_or(AbstractValue::Unknown);
                if !self.cs.capturing && Self::cs_reaches(&value, "CWE-79", CWE_MASK_XSS) {
                    self.cs_report(
                        line,
                        "CWE-79",
                        "otto.verifier.csharp.xss",
                        "Tainted value written unencoded by a Razor page.",
                    );
                }
            }
            "Deserialize" | "ReadObject"
                if recv.is_unprotected()
                    && args.first().is_some_and(AbstractValue::is_unprotected) =>
            {
                self.cs_report(
                    line,
                    "CWE-502",
                    "otto.verifier.csharp.unsafe-deserialization",
                    "Untrusted data is deserialized into a type the input chose.",
                );
            }
            "Create"
                if owner == "XmlReader"
                    && raw_args.get(1).is_some_and(|s| {
                        self.unsafe_xml_docs.contains(*s) && self.cs.dtd_settings.contains(*s)
                    })
                    && !args.first().is_some_and(AbstractValue::is_always_safe) =>
            {
                self.cs_report(
                    line,
                    "CWE-611",
                    "otto.verifier.csharp.xxe",
                    "XML is read with DTDs enabled and a resolver that loads external entities.",
                );
            }
            "WriteRaw"
                if self.cs_type(owner).starts_with("Xml")
                    && args
                        .first()
                        .is_some_and(|v| Self::cs_reaches(v, "CWE-91", CWE_MASK_XSS)) =>
            {
                self.cs_report(
                    line,
                    "CWE-91",
                    "otto.verifier.csharp.xml-injection",
                    "Untrusted text is written into XML without escaping.",
                );
            }
            _ => {}
        }
        match (owner, mname) {
            ("Console" | "System.Console", "ReadLine") => {
                self.analysis.incomplete = true;
                Some(AbstractValue::Sanitized(LOCAL_INPUT))
            }
            ("Environment" | "System.Environment", "GetEnvironmentVariable") => {
                let name = args.first()?.as_const_str().unwrap_or_default();
                let session = c_flow::SESSION_VARS.contains(&name.to_ascii_uppercase().as_str());
                self.analysis.incomplete = true;
                (!session).then_some(AbstractValue::Sanitized(LOCAL_INPUT))
            }
            (_, "GetStream") if self.cs_type(owner) == "TcpClient" => Some(AbstractValue::Tainted),
            (_, "OpenRead" | "DownloadString") if self.cs_type(owner) == "WebClient" => {
                self.analysis.incomplete = true;
                Some(AbstractValue::Sanitized(FILE_INPUT))
            }
            (_, "ReadLine" | "ReadLineAsync")
                if self.cs_type(owner) == "StreamReader" && !recv.is_any_tainted() =>
            {
                self.analysis.incomplete = true;
                Some(AbstractValue::Sanitized(FILE_INPUT))
            }
            (_, "GetBytes") if owner.contains("Encoding") => match args {
                [AbstractValue::ConstStr(text)] => Some(AbstractValue::ConstStr(text.clone())),
                _ => None,
            },
            ("string" | "String", "Format") => {
                let format = args.get(usize::from(
                    raw_args.first().is_some_and(|a| a.contains("Culture")),
                ))?;
                if Self::cs_reaches(format, "CWE-134", 0) {
                    self.cs_report(
                        line,
                        "CWE-134",
                        "otto.verifier.csharp.format-string",
                        "Untrusted text is used as a format string.",
                    );
                }
                None
            }
            ("Type", "GetType") | ("Activator" | "Assembly", "CreateInstance") | (_, "GetType")
                if (owner == "Type"
                    || owner == "Activator"
                    || self.cs_type(owner) == "Assembly")
                    && names_a_type(args) =>
            {
                self.cs_report(
                    line,
                    "CWE-470",
                    "otto.verifier.csharp.unsafe-reflection",
                    "Untrusted text chooses the type that is created.",
                );
                None
            }
            (_, "GetString" | "GetFieldValue<string>") if is_row_reader(self.cs_type(owner)) => {
                self.analysis.incomplete = true;
                Some(AbstractValue::Sanitized(STORED_INPUT))
            }
            ("RSA" | "DSA", "Create") => {
                self.check_key_size(args.first(), line);
                None
            }
            ("Path" | "System.IO.Path", "Combine" | "Join") => {
                let (last, folders) = args.split_last()?;
                let AbstractValue::Sanitized(m) = last else {
                    return None;
                };
                if m & ONE_SEGMENT == 0 || folders.iter().any(AbstractValue::is_any_tainted) {
                    return None;
                }
                Some(AbstractValue::Sanitized(if m & NO_PARENT_STEP != 0 {
                    CWE_MASK_PATH
                } else {
                    BELOW_FOLDER
                }))
            }
            ("Path" | "System.IO.Path", "GetFileNameWithoutExtension") => args
                .first()
                .filter(|path| path.is_any_tainted())
                .map(|path| path.with_sanitized(ONE_SEGMENT)),
            // Everything from the last dot on, and nothing for a name that ends in a dot.
            ("Path" | "System.IO.Path", "GetExtension") => args
                .first()
                .filter(|path| path.is_any_tainted())
                .map(|path| path.with_sanitized(ONE_SEGMENT | NO_PARENT_STEP)),
            ("Regex", "Replace") => {
                let pattern = plain_literal(raw_args.get(1)?)?;
                let with = match *raw_args.get(2)? {
                    "string.Empty" | "String.Empty" => "",
                    other => plain_literal(other)?,
                };
                let mask = kept_only_mask(pattern, with);
                let text = args.first().filter(|v| mask != 0 && v.is_any_tainted())?;
                Some(text.with_sanitized(mask))
            }
            (_, "Replace") if recv.is_unprotected() && removes_parent_steps(raw_args) => {
                Some(without_origin(recv.clone()).with_sanitized(NO_PARENT_STEP))
            }
            (_, "Substring")
                if recv.is_unprotected()
                    && raw_args
                        .first()
                        .is_some_and(|at| starts_at_last_dot(self.fn_text, owner, at)) =>
            {
                Some(AbstractValue::Tainted.with_sanitized(NO_PARENT_STEP))
            }
            _ if !args.iter().any(AbstractValue::is_any_tainted)
                && part_after_call(recv, mname, raw_args).is_some() =>
            {
                part_after_call(recv, mname, raw_args)
            }
            // The way from one address to another on the same server.
            (_, "MakeRelativeUri") => match args.first() {
                Some(target) if target.is_any_tainted() => Some(target.clone()),
                _ => recv
                    .is_any_tainted()
                    .then(|| recv.with_sanitized(CWE_MASK_REDIRECT | CWE_MASK_SSRF)),
            },
            _ => None,
        }
    }

    /// `text.Append(x)`, `text.AppendFormat("{0}", x)`. True when the call was one of these.
    pub(super) fn cs_append(
        &mut self,
        name: &str,
        mname: &str,
        args: &[AbstractValue],
        env: &mut Env,
    ) -> bool {
        if !matches!(
            mname,
            "Append" | "AppendLine" | "AppendFormat" | "AppendJoin"
        ) {
            return false;
        }
        let value = args
            .iter()
            .fold(env.get_var(name), |acc, v| joined(&acc, v));
        // Earlier unknown text stays unknown, never constant.
        let value = if value.is_always_safe() {
            AbstractValue::Unknown
        } else {
            value
        };
        env.vars.insert(name.to_owned(), value);
        env.normalized_vars.remove(name);
        self.fixed_host_url_vars.remove(name);
        true
    }

    /// `List<Post> hits = Search.Hits(text)`: the text only chose which posts come back.
    pub(super) fn cs_found_things(
        &self,
        declarator: Node<'a>,
        call: Option<Node<'a>>,
        value: AbstractValue,
    ) -> AbstractValue {
        let Some(call) = call.filter(|_| value.is_unprotected()) else {
            return value;
        };
        let call = match call.kind() {
            "await_expression" => call.named_child(0).unwrap_or(call),
            _ => call,
        };
        let ty = declarator
            .parent()
            .and_then(|d| d.child_by_field_name("type"))
            .map_or("", |n| self.text(n));
        let callee = call
            .child_by_field_name("function")
            .map_or("", |n| self.text(n));
        let method = callee.rsplit('.').next().unwrap_or(callee);
        if call.kind() == "invocation_expression"
            && lists_things(ty)
            && looks_things_up(callee)
            && !self.file_ctx.defined_fns.contains(method)
        {
            value.with_sanitized(GUESSED)
        } else {
            value
        }
    }

    /// `new FileInfo(path).Name` cuts text and opens no file.
    pub(super) fn cs_only_reads_name(&self, created: Node<'a>, ty: &str) -> bool {
        let member = created
            .parent()
            .filter(|p| p.kind() == "member_access_expression")
            .and_then(|p| p.child_by_field_name("name"));
        ty == "FileInfo" && member.is_some_and(|n| matches!(self.text(n), "Name" | "Extension"))
    }

    /// Whether a matched sink cannot be reached the way its rule describes.
    pub(super) fn cs_hit_is_harmless(&self, cwe: &str, mname: &str, raw_args: &[&str]) -> bool {
        if cwe == "CWE-79" {
            return matches!(mname, "Write" | "WriteAsync") && answers_no_page(self.fn_text);
        }
        cwe == "CWE-502"
            && ((matches!(mname, "Deserialize" | "UnsafeDeserialize")
                && raw_args
                    .first()
                    .is_some_and(|a| is_fixed_data(a) || holds_own_copy(self.fn_text, a)))
                // The use of the serializer decides.
                || (matches!(mname, "XmlSerializer" | "DataContractSerializer")
                    && (self.fn_text.contains(".Deserialize(")
                        || self.fn_text.contains(".ReadObject("))))
    }

    /// File names are safe for files only, so folder calls see them as plain input.
    pub(super) fn cs_folder_args(callee: &str, args: &[AbstractValue]) -> Vec<AbstractValue> {
        let folder = callee.starts_with("Directory") || callee.contains(".Directory");
        args.iter()
            .map(|v| match v {
                AbstractValue::Sanitized(m) if folder && m & BELOW_FOLDER != 0 => {
                    AbstractValue::Tainted
                }
                other => other.clone(),
            })
            .collect()
    }

    /// Constructors whose danger depends on their initializer or on the kind of argument.
    pub(super) fn check_cs_new(
        &mut self,
        ty: &str,
        initializer: Option<Node<'a>>,
        args: &[AbstractValue],
        raw_args: &[&str],
        line: u64,
        env: &mut Env,
    ) {
        if let Some(init) = initializer {
            for ch in init.named_children(&mut init.walk()) {
                if ch.kind() != "assignment_expression" {
                    continue;
                }
                let (Some(l), Some(r)) = (
                    ch.child_by_field_name("left"),
                    ch.child_by_field_name("right"),
                ) else {
                    continue;
                };
                let value = self.eval_expr(r, env);
                let at = self.line_of(ch);
                let prop_name = self.text(l);
                let rhs_txt = self.text(r);
                if prop_name == "Key" && csharp::is_symmetric_cipher(ty) {
                    self.check_key(rhs_txt, &value, at);
                }
                self.check_cs_security_option(ty, prop_name, rhs_txt, &value, Some(init), at);
                self.check_cs_property(ty, "", prop_name, &value, at);
            }
            let text = self.text(init);
            if ty == "XmlTextReader"
                && text.contains("DtdProcessing.Parse")
                && text.contains("XmlUrlResolver")
                && !args.first().is_some_and(AbstractValue::is_always_safe)
            {
                self.cs_report(
                    line,
                    "CWE-611",
                    "otto.verifier.csharp.xxe",
                    "XML is read with DTDs enabled and a resolver that loads external entities.",
                );
            }
        }
        let Some((first, raw)) = args.first().zip(raw_args.first()) else {
            return;
        };
        if matches!(
            ty,
            "RSACryptoServiceProvider" | "RSACng" | "DSACryptoServiceProvider"
        ) {
            self.check_key_size(Some(first), line);
        }
        if ty == "SymmetricSecurityKey"
            && (matches!(first, AbstractValue::ConstStr(s) if !s.is_empty())
                || self.is_fixed_key(raw))
        {
            self.cs_report(
                line,
                "CWE-798",
                "otto.verifier.csharp.hardcoded-jwt-secret",
                "Hardcoded JWT signing key passed to SymmetricSecurityKey.",
            );
        }
        self.check_cs_new_password(ty, args, raw_args.len(), line);
        if csharp::is_db_connection_type(ty) && Self::cs_reaches(first, "CWE-99", 0) {
            self.report_connection_string(line);
        }
        // `new StreamReader(stream)` opens nothing.
        if matches!(ty, "StreamReader" | "StreamWriter") {
            let named = raw
                .split('+')
                .any(|part| matches!(self.cs_type(part), "string" | "String"));
            let built = raw.contains('"') || raw.contains("Path.") || raw.contains("MapPath(");
            if (named || (built && !raw.contains("Stream")))
                && Self::cs_reaches(first, "CWE-22", CWE_MASK_PATH)
            {
                self.cs_report(
                    line,
                    "CWE-22",
                    "otto.verifier.csharp.path-traversal",
                    "Tainted path reaches System.IO stream/info constructor.",
                );
            }
        }
    }

    /// A key made of literals, directly or in a local that is set once and never filled later.
    fn is_fixed_key(&self, raw: &str) -> bool {
        let mut expr = raw.trim();
        for _ in 0..3 {
            if is_byte_literal(expr) || is_fixed_data(expr) {
                return true;
            }
            if !is_plain_ident(expr) {
                return false;
            }
            let mut sets = Vec::new();
            for (at, _) in self.fn_text.match_indices(expr) {
                let before = self.fn_text[..at].chars().next_back();
                let rest = &self.fn_text[at + expr.len()..];
                let part = |c: char| c.is_alphanumeric() || c == '_';
                if before.is_some_and(|c| part(c) || c == '.') || rest.starts_with(part) {
                    continue;
                }
                let head = self.fn_text[..at].trim_end();
                let filled = [
                    "GetBytes(",
                    "GetNonZeroBytes(",
                    "Fill(",
                    "Read(",
                    "Copy(",
                    "ref",
                    "out",
                ]
                .iter()
                .any(|f| head.ends_with(f));
                if filled || rest.starts_with('[') {
                    return false;
                }
                if let Some(value) = rest.trim_start().strip_prefix('=') {
                    if !value.starts_with('=') {
                        sets.push(value.split(';').next().unwrap_or(value).trim());
                    }
                }
            }
            let [only] = sets[..] else {
                return false;
            };
            expr = only;
        }
        false
    }

    /// The same first block for the same text, so equal messages show.
    fn check_iv(&mut self, raw: &str, value: &AbstractValue, line: u64) {
        let fixed = matches!(value, AbstractValue::ConstStr(s) if !s.is_empty());
        if fixed || self.is_fixed_key(raw) {
            self.cs_report(
                line,
                "CWE-329",
                "otto.verifier.csharp.fixed-iv",
                "Encryption starts from an initialization vector written in the source code.",
            );
        }
    }

    fn check_key(&mut self, raw: &str, value: &AbstractValue, line: u64) {
        let fixed = matches!(value, AbstractValue::ConstStr(s) if !s.is_empty());
        if fixed || self.is_fixed_key(raw) {
            self.cs_report(
                line,
                "CWE-321",
                "otto.verifier.csharp.hardcoded-key",
                "Encryption key is written in the source code.",
            );
        }
    }

    /// `ex`, `ex.ToString()`, `ex.StackTrace` of a caught exception.
    fn is_caught(&self, raw: &str) -> bool {
        let raw = raw.trim();
        let name = raw
            .strip_suffix(".ToString()")
            .or_else(|| raw.strip_suffix(".StackTrace"))
            .unwrap_or(raw);
        self.cs_type(name) == CAUGHT
    }

    /// `catch (Exception ex)`
    pub(super) fn note_cs_catch(&mut self, clause: Node<'a>) {
        let name = clause
            .named_children(&mut clause.walk())
            .find(|n| n.kind() == "catch_declaration")
            .and_then(|n| n.child_by_field_name("name"));
        if let Some(name) = name {
            self.var_types
                .insert(self.text(name).to_owned(), CAUGHT.to_owned());
        }
    }

    fn check_key_size(&mut self, bits: Option<&AbstractValue>, line: u64) {
        if matches!(bits, Some(AbstractValue::ConstInt(n)) if (1..2048).contains(n)) {
            self.cs_report(
                line,
                "CWE-326",
                "otto.verifier.csharp.weak-key-size",
                "RSA/DSA key is shorter than 2048 bits.",
            );
        }
    }

    /// `builder`: `options.Cookie` of the session or login set-up.
    fn report_cookie(&mut self, prop: &str, builder: bool, line: u64) {
        if prop == "HttpOnly" {
            // A page script has to read an anti-forgery token, and may read a theme.
            let text = self.fn_text.to_ascii_lowercase();
            let secret = ["session", "auth", "token", "jwt", "login"]
                .iter()
                .any(|w| text.contains(w));
            if (builder || secret) && !text.contains("xsrf") && !text.contains("csrf") {
                self.cs_report(
                    line,
                    "CWE-1004",
                    "otto.verifier.csharp.cookie-httponly-disabled",
                    "Cookie is readable by scripts (HttpOnly = false).",
                );
            }
        } else {
            self.cs_report(
                line,
                "CWE-614",
                "otto.verifier.csharp.cookie-secure-disabled",
                "Cookie is sent over plain HTTP (Secure turned off).",
            );
        }
    }

    fn report_connection_string(&mut self, line: u64) {
        self.cs_report(
            line,
            "CWE-99",
            "otto.verifier.csharp.connection-string-injection",
            "Untrusted text is part of a database connection string; use a connection string builder.",
        );
    }

    /// `cmd.CommandText = x`, `info.Arguments = x`, `Response.Headers["Location"] = x`
    pub(super) fn check_cs_assignment(
        &mut self,
        left: Node<'a>,
        right: Node<'a>,
        value: &AbstractValue,
    ) {
        self.note_cs_held_assignment(left, right);
        let line = self.line_of(left);
        let Some(object) = left
            .child_by_field_name("expression")
            .or_else(|| left.named_child(0))
        else {
            return;
        };
        let owner = self.text(object);
        if left.kind() == "element_access_expression" {
            let key = self.text(left)[owner.len()..]
                .trim()
                .trim_matches(['[', ']']);
            if key
                .trim()
                .trim_matches('"')
                .eq_ignore_ascii_case("location")
                && owner.ends_with("Headers")
            {
                self.report_location(value, line);
            }
            return;
        }
        if left.kind() != "member_access_expression" {
            return;
        }
        let prop = left
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        if prop == "DtdProcessing" && is_plain_ident(owner) {
            if self.text(right).ends_with("DtdProcessing.Parse") {
                self.cs.dtd_settings.insert(owner.to_owned());
            } else {
                self.cs.dtd_settings.remove(owner);
            }
        }
        if prop == "SecurePolicy" && self.text(right).ends_with("CookieSecurePolicy.None") {
            self.report_cookie(prop, true, line);
        }
        let ty = self.cs_type(owner).to_owned();
        let created = ["Aes", "TripleDES", "DES"]
            .iter()
            .any(|t| self.fn_text.contains(&format!("{owner} = {t}.Create(")));
        if prop == "Key" && (created || csharp::is_symmetric_cipher(&ty)) {
            self.check_key(self.text(right), value, line);
        }
        self.check_cs_security_option(&ty, prop, self.text(right), value, None, line);
        self.check_cs_property(&ty, owner, prop, value, line);
    }

    /// Json.NET `TypeNameHandling` != `None` and JWT `TokenValidationParameters` bypasses.
    fn check_cs_security_option(
        &mut self,
        ty: &str,
        prop: &str,
        rhs_txt: &str,
        value: &AbstractValue,
        init: Option<Node<'a>>,
        line: u64,
    ) {
        if prop == "TypeNameHandling" {
            let unsafe_mode = [
                "TypeNameHandling.All",
                "TypeNameHandling.Auto",
                "TypeNameHandling.Objects",
                "TypeNameHandling.Arrays",
            ]
            .iter()
            .any(|m| rhs_txt.contains(m));
            let has_binder = init.is_some_and(|n| self.text(n).contains("SerializationBinder"))
                || self.fn_text.contains("SerializationBinder");
            if unsafe_mode && !has_binder {
                self.cs_report(
                    line,
                    "CWE-502",
                    "otto.verifier.csharp.unsafe-deserialization",
                    "Json.NET TypeNameHandling other than None enables polymorphic gadget deserialization.",
                );
            }
            return;
        }
        let jwt_params =
            ty == "TokenValidationParameters" || self.fn_text.contains("TokenValidationParameters");
        if !jwt_params || !matches!(value, AbstractValue::ConstBool(false)) {
            return;
        }
        match prop {
            "ValidateIssuerSigningKey" | "RequireSignedTokens" => {
                self.cs_report(
                    line,
                    "CWE-347",
                    "otto.verifier.csharp.jwt-validation-disabled",
                    "JWT cryptographic signature validation is disabled in TokenValidationParameters.",
                );
            }
            "ValidateLifetime" => {
                let lower = self.fn_text.to_ascii_lowercase();
                if !lower.contains("refresh") && !lower.contains("expired") {
                    self.cs_report(
                        line,
                        "CWE-347",
                        "otto.verifier.csharp.jwt-lifetime-disabled",
                        "JWT token expiry validation (ValidateLifetime) is disabled in TokenValidationParameters.",
                    );
                }
            }
            _ => {}
        }
    }

    fn check_cs_property(
        &mut self,
        ty: &str,
        owner: &str,
        prop: &str,
        value: &AbstractValue,
        line: u64,
    ) {
        let name = owner
            .rsplit('.')
            .next()
            .unwrap_or(owner)
            .trim_start_matches('_')
            .to_ascii_lowercase();
        let web_control = self.cs_is_web()
            && csharp::is_unencoded_control(ty, &name)
            && !self.source.contains(&format!("Windows.Forms.{ty} "));
        let cookie = matches!(ty, "CookieOptions" | "HttpCookie" | "CookieBuilder")
            || owner.ends_with(".Cookie");
        if cookie
            && matches!(prop, "Secure" | "HttpOnly")
            && matches!(value, AbstractValue::ConstBool(false))
        {
            self.report_cookie(prop, owner.ends_with(".Cookie"), line);
            return;
        }
        let (cwe, mask, rule, text) = match prop {
            "Password" if ty == "NetworkCredential" => {
                return self.check_cs_password(Some(value), line, None);
            }
            "CommandText" => (
                "CWE-89",
                CWE_MASK_SQLI,
                "otto.verifier.csharp.sql-injection",
                "Tainted SQL is assigned to CommandText.",
            ),
            "FileName" | "Arguments"
                if ty == "ProcessStartInfo"
                    || matches!(name.as_str(), "psi" | "startinfo" | "processstartinfo") =>
            {
                (
                    "CWE-78",
                    CWE_MASK_CMDI,
                    "otto.verifier.csharp.command-injection",
                    "Tainted command reaches ProcessStartInfo.",
                )
            }
            "Filter" if matches!(ty, "DirectorySearcher" | "SearchRequest") => (
                "CWE-90",
                CWE_MASK_LDAPI,
                "otto.verifier.csharp.ldap-injection",
                "Tainted LDAP filter is assigned to a directory search.",
            ),
            "Path" if ty == "DirectoryEntry" => (
                "CWE-90",
                CWE_MASK_LDAPI,
                "otto.verifier.csharp.ldap-injection",
                "Tainted LDAP path reaches DirectoryEntry.",
            ),
            "XPath" | "XPathExpression" if ty == "XmlDataSource" => (
                "CWE-643",
                CWE_MASK_XPATHI,
                "otto.verifier.csharp.xpath-injection",
                "Tainted XPath expression is assigned to a data source.",
            ),
            "ConnectionString" if csharp::is_db_connection_type(ty) => {
                if Self::cs_reaches(value, "CWE-99", 0) {
                    self.report_connection_string(line);
                }
                return;
            }
            "RequestUri" if ty == "HttpRequestMessage" => (
                "CWE-918",
                0,
                "otto.verifier.csharp.ssrf",
                "Tainted URL reaches HttpRequestMessage.",
            ),
            "RedirectLocation" => return self.report_location(value, line),
            "Location" if name.ends_with("headers") => return self.report_location(value, line),
            "InnerHtml" => (
                "CWE-79",
                CWE_MASK_XSS,
                "otto.verifier.csharp.xss",
                "Tainted value is assigned to InnerHtml.",
            ),
            "Text" | "Caption" if web_control => (
                "CWE-79",
                CWE_MASK_XSS,
                "otto.verifier.csharp.xss",
                "Tainted value is assigned to a Web Forms control that does not encode it.",
            ),
            _ => return,
        };
        if cwe == "CWE-89" {
            self.note_cs_sink(line, mask, std::slice::from_ref(value));
        }
        if Self::cs_reaches(value, cwe, mask) {
            self.cs_report(line, cwe, rule, text);
        }
    }

    fn report_location(&mut self, value: &AbstractValue, line: u64) {
        if Self::cs_reaches(value, "CWE-601", CWE_MASK_REDIRECT) {
            self.cs_report(
                line,
                "CWE-601",
                "otto.verifier.csharp.open-redirect",
                "Tainted URL is sent in a Location header.",
            );
        }
    }

    /// `IHtmlString.ToHtmlString()` returns markup the page prints as it is.
    pub(super) fn check_cs_return(&mut self, value: Option<&AbstractValue>, line: u64) {
        let head = self.fn_text.split('{').next().unwrap_or("");
        if head.contains(" ToHtmlString(")
            && value.is_some_and(|v| Self::cs_reaches(v, "CWE-79", CWE_MASK_XSS))
        {
            self.cs_report(
                line,
                "CWE-79",
                "otto.verifier.csharp.xss",
                "Tainted value is returned as trusted HTML.",
            );
        }
    }
}
