//! C#: log forging and passwords written in the source.
//!
//! Text in a log is only a problem when an outsider can put a line break into it. So this looks at
//! what a value is, not only where it comes from: a number, an address object or a cleaned text is
//! left alone, and so is every value a call nobody read made.

use super::super::eval::{is_guess, CWE_MASK_CRLF, CWE_MASK_XSS};
use super::super::frameworks::csharp;
use super::*;

/// Nested expressions followed for one value.
const MAX_DEPTH: u8 = 24;

/// Calls that write a log entry.
const LOG_CALLS: &[&str] = &[
    ".Log",
    ".Trace(",
    ".Debug(",
    ".Info",
    ".Warn",
    ".Error",
    ".Critical(",
    ".Fatal",
    ".Verbose(",
    ".DebugFormat(",
];

/// Calls that set or use the password of an account or key file.
const ACCOUNT_CALLS: &[&str] = &[
    "CreateAsync(",
    "PasswordAsync(",
    "PasswordSignInAsync(",
    "HashPassword(",
    "NetworkCredential",
    "X509Certificate",
    "HasData(",
];

/// Words of a file that reads requests or asks another server.
const OUTSIDE_WORDS: &[&str] = &[
    "Controller",
    "PageModel",
    "Request",
    "[From",
    "WebMethod",
    "ReadAsStringAsync",
    "FromJsonAsync",
    "GetStringAsync",
    "DownloadString",
    "ReadAsAsync",
    "Api",
];

/// Names of a server address that comes from the settings.
const SERVER_SETTINGS: &[&str] = &["BaseUrl", "BaseAddress", "ServerUrl", "Host", "FullUri"];

/// Whether the file can hold a finding of this module.
pub(super) fn mentions(source: &str) -> bool {
    let has = |words: &[&str]| words.iter().any(|w| source.contains(w));
    has(ACCOUNT_CALLS)
        || (has(LOG_CALLS) && has(OUTSIDE_WORDS))
        || cs_services::mentions(source)
        || cs_settings::mentions(source)
}

/// Whether a function makes one of the calls this module looks at.
pub(super) fn mentions_call(text: &str) -> bool {
    LOG_CALLS
        .iter()
        .chain(ACCOUNT_CALLS)
        .any(|word| text.contains(word))
        || cs_services::mentions_call(text)
        || cs_settings::mentions(text)
}

/// What a value is, seen from the log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Held {
    /// Text from outside that can hold line breaks.
    Text,
    /// An object filled from outside: a request body, or the answer of another server.
    Object,
    /// Everything else, also what we cannot tell.
    #[default]
    Other,
}

impl Held {
    /// The value of an expression that gives one of two values.
    fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::Text, _) | (_, Self::Text) => Self::Text,
            (Self::Object, _) | (_, Self::Object) => Self::Object,
            _ => Self::Other,
        }
    }
}

fn is_log_method(name: &str) -> bool {
    matches!(
        name,
        "Log"
            | "LogTrace"
            | "LogDebug"
            | "LogInformation"
            | "LogWarning"
            | "LogError"
            | "LogCritical"
            | "Trace"
            | "Debug"
            | "Info"
            | "Information"
            | "Warn"
            | "Warning"
            | "Error"
            | "Critical"
            | "Fatal"
            | "Verbose"
            | "DebugFormat"
            | "InfoFormat"
            | "WarnFormat"
            | "ErrorFormat"
            | "FatalFormat"
    )
}

fn is_text_type(ty: &str) -> bool {
    let ty = ty.trim().trim_end_matches('?');
    matches!(ty, "string" | "String" | "System.String" | "StringValues")
}

/// Fields that hold free text by their name: `UserName`, `title`, `error_message`.
fn is_text_field(name: &str) -> bool {
    let at = name
        .rfind(|c: char| c.is_ascii_uppercase() || c == '_')
        .unwrap_or(0);
    let last = name[at..].trim_start_matches('_').to_ascii_lowercase();
    [last, name.to_ascii_lowercase()].iter().any(|word| {
        matches!(
            word.as_str(),
            "name"
                | "username"
                | "filename"
                | "login"
                | "email"
                | "title"
                | "text"
                | "message"
                | "description"
                | "comment"
                | "note"
                | "notes"
                | "subject"
                | "summary"
                | "caption"
                | "label"
                | "path"
                | "url"
                | "term"
                | "keyword"
                | "slug"
                | "city"
                | "phone"
                | "trace"
                | "agent"
        )
    })
}

/// `message.Content` of a request this program sends. A controller reads `Request.Content`.
fn is_own_request(owner: &str) -> bool {
    owner.to_ascii_lowercase().contains("request") && !owner.starts_with("Request")
}

/// `client.PostAsync($"{account}/messages.json", ..)`: the client knows its server. Not
/// `$"{settings.Url}/messages.json"`.
fn asks_below_a_server(text: &str) -> bool {
    text.split("Async(").skip(1).any(|rest| {
        let Some(rest) = rest.trim_start_matches('$').strip_prefix('"') else {
            return false;
        };
        let address = rest.split('"').next().unwrap_or("");
        let first = address.split('/').next().unwrap_or("").to_ascii_lowercase();
        let names_server = [
            "url", "uri", "host", "server", "base", "address", "endpoint",
        ]
        .iter()
        .any(|w| first.contains(w));
        address.contains('/') && !address.contains("://") && !names_server
    })
}

/// The last name of `this._users` or `Logs.Events`.
pub(super) fn last_name(expr: &str) -> &str {
    let expr = expr.trim().trim_end_matches(['?', '!']);
    expr.rsplit('.').next().unwrap_or(expr).trim()
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The type name that ends `before`, without its type arguments. `[]` for any array.
fn type_before(before: &str) -> Option<&str> {
    let mut ty = before.trim_end().trim_end_matches('?');
    if ty.ends_with(']') {
        return Some("[]");
    }
    if ty.ends_with('>') {
        let mut depth = 0i32;
        let open = ty.char_indices().rev().find(|(_, c)| {
            depth += match c {
                '>' => 1,
                '<' => -1,
                _ => 0,
            };
            depth == 0
        })?;
        ty = ty[..open.0].trim_end();
    }
    let start = ty
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_ident_char(*c))
        .last()?
        .0;
    let ty = &ty[start..];
    let plain = matches!(
        ty,
        "string" | "int" | "long" | "short" | "byte" | "bool" | "decimal" | "double" | "float"
    );
    (plain || ty.starts_with(|c: char| c.is_ascii_uppercase())).then_some(ty)
}

/// Types of what the file declares as `name`. `declares` looks at the text behind the name.
fn declared_types<'s>(
    source: &'s str,
    name: &'s str,
    declares: impl Fn(&str) -> bool + 's,
) -> impl Iterator<Item = &'s str> + 's {
    source.match_indices(name).filter_map(move |(at, _)| {
        let rest = &source[at + name.len()..];
        let before = &source[..at];
        let apart = before.ends_with(char::is_whitespace) && !rest.starts_with(is_ident_char);
        (apart && declares(rest.trim_start())).then(|| type_before(before))?
    })
}

/// `Name;`, `Name = x`, `Name { get; }`, or a parameter.
fn ends_declaration(rest: &str) -> bool {
    rest.starts_with([';', ',', ')', '{']) || (rest.starts_with('=') && !rest.starts_with("=="))
}

/// `{ get; set; }`
fn is_property_body(rest: &str) -> bool {
    rest.strip_prefix('{').is_some_and(|body| {
        let body = body.trim_start();
        ["get", "set", "init"].iter().any(|w| body.starts_with(w))
    })
}

/// A type whose methods send requests to another server: `IGitHubApi`, `BillingApiClient`.
pub(super) fn is_api_client_type(ty: &str) -> bool {
    let native = ["Win", "Native"].iter().any(|w| ty.contains(w));
    !native
        && ["Api", "ApiClient", "RestClient"]
            .iter()
            .any(|w| ty.ends_with(w))
}

/// Text that stands in for a password, or a value made up to keep the time of a check equal.
pub(super) fn is_placeholder(text: &str) -> bool {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    let mark = |c: char| matches!(c, '*' | '.' | '-' | '_' | 'x' | 'X');
    let framed = |open: &str, close: &str| text.starts_with(open) && text.ends_with(close);
    text.chars().all(mark)
        || framed("<", ">")
        || framed("{", "}")
        || framed("${", "}")
        || framed("%", "%")
        || [
            "dummy",
            "placeholder",
            "yourpassword",
            "your password",
            "your-password",
            "your_password",
        ]
        .iter()
        .any(|w| lower.contains(w))
}

/// The stored form of a real password: ASP.NET Identity, bcrypt, Argon2, or a plain digest.
fn is_password_hash(text: &str) -> bool {
    let known = ["AQAAAA", "$2a$", "$2b$", "$2y$", "$argon2"]
        .iter()
        .any(|start| text.starts_with(start));
    let digest = text.len() >= 32
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '$' | '.' | ':'));
    let mixed = text.contains(|c: char| c.is_ascii_digit())
        && text.contains(|c: char| c.is_ascii_alphabetic());
    (known && text.len() >= 20) || (digest && mixed)
}

/// Tests, samples and demos ship no accounts.
pub(super) fn is_test_code(source: &str) -> bool {
    let framework = [
        "using Xunit",
        "using NUnit",
        "using Moq",
        "VisualStudio.TestTools",
        "[Fact",
        "[TestMethod",
    ]
    .iter()
    .any(|w| source.contains(w));
    framework
        || source
            .lines()
            .filter_map(|line| line.trim_start().strip_prefix("namespace "))
            .flat_map(|name| name.split(['.', ';', ' ', '{']))
            .any(|part| {
                ["Test", "Tests", "Testing"]
                    .iter()
                    .any(|w| part.ends_with(w))
                    || matches!(
                        part,
                        "Sample" | "Samples" | "Example" | "Examples" | "Demo" | "Demos"
                    )
            })
}

impl<'a> PolyEvaluator<'a> {
    /// Checks one call. `args` are its evaluated arguments.
    pub(super) fn check_cs_text_sinks(
        &mut self,
        call: Node<'a>,
        args: &[AbstractValue],
        env: &mut Env,
    ) {
        let Some((object, name)) = self.cs_callee(call) else {
            return;
        };
        if is_log_method(name) {
            self.check_cs_log(call, object, env);
        } else if name == "HasData" {
            self.check_cs_seeded_accounts(call, env);
        } else {
            self.check_cs_account(call, object, name, args);
            if let Some(object) = object {
                self.check_cs_service(call, object, name, args);
            }
        }
    }

    /// The object a method is called on, and its name without type arguments.
    fn cs_callee(&self, call: Node<'a>) -> Option<(Option<Node<'a>>, &'a str)> {
        let function = call.child_by_field_name("function")?;
        let (object, name) = match function.kind() {
            "member_access_expression" => (
                function.child_by_field_name("expression"),
                function.child_by_field_name("name")?,
            ),
            "member_binding_expression" => (None, function.child_by_field_name("name")?),
            _ => (None, function),
        };
        let name = self.text(name);
        Some((object, name.split('<').next().unwrap_or(name).trim()))
    }

    /// The type a field, property or parameter of this file has, or nothing.
    pub(super) fn cs_declared_type(&self, name: &str) -> String {
        let known = self.cs_type(name);
        if !known.is_empty() || !is_plain_ident(name) {
            return known.to_owned();
        }
        let found = declared_types(self.source, name, ends_declaration).next();
        found.unwrap_or("").to_owned()
    }

    fn is_cs_logger(&self, call: Node<'a>, object: Option<Node<'a>>) -> bool {
        // `_logger?.LogError(..)`
        let object = object.or_else(|| {
            call.parent()
                .filter(|p| p.kind() == "conditional_access_expression")?
                .child_by_field_name("condition")
        });
        let text = object.map_or("", |o| self.text(o));
        let text = text.split(".ForContext").next().unwrap_or(text);
        let last = last_name(text);
        let ty = self.cs_declared_type(last);
        if ty.contains("Logger") || ty == "ILog" {
            return true;
        }
        let name = last
            .trim_start_matches("s_")
            .trim_start_matches('_')
            .to_ascii_lowercase();
        ty.is_empty() && (matches!(name.as_str(), "log" | "nlog") || name.ends_with("logger"))
    }

    /// `_logger.LogInformation("Login of {User}", dto.UserName)`
    fn check_cs_log(&mut self, call: Node<'a>, object: Option<Node<'a>>, env: &Env) {
        if !self.is_cs_logger(call, object) {
            return;
        }
        let Some(list) = call.child_by_field_name("arguments") else {
            return;
        };
        let forged = list
            .named_children(&mut list.walk())
            .any(|arg| self.cs_held(arg, None, Some(env), 0) == Held::Text);
        if forged {
            self.cs_report(
                self.line_of(call),
                "CWE-117",
                "otto.verifier.csharp.log-forging",
                "Untrusted text is written to the log; a line break in it can fake a log entry.",
            );
        }
    }

    /// What `node` holds. `base` is the value in front of `?.`. Without `env` checks made on a
    /// variable are not seen.
    fn cs_held(&self, node: Node<'a>, base: Option<Held>, env: Option<&Env>, depth: u8) -> Held {
        if depth > MAX_DEPTH {
            return Held::Other;
        }
        let held = |n: Node<'a>| self.cs_held(n, base, env, depth + 1);
        let field = |name: &str| node.child_by_field_name(name).map_or(Held::Other, held);
        let as_type = |name: &str, value: Held| {
            let ty = node.child_by_field_name(name).map_or("", |n| self.text(n));
            match value {
                Held::Text if !is_text_type(ty) && ty != "object" => Held::Other,
                Held::Object if is_text_type(ty) => Held::Text,
                other => other,
            }
        };
        match node.kind() {
            "argument" => {
                let last = node.named_child_count().saturating_sub(1) as u32;
                node.named_child(last).map_or(Held::Other, held)
            }
            "parenthesized_expression" | "await_expression" | "postfix_unary_expression" => {
                node.named_child(0).map_or(Held::Other, held)
            }
            "cast_expression" => as_type("type", field("value")),
            "as_expression" => as_type("right", field("left")),
            "binary_expression" => {
                let op = node
                    .child_by_field_name("operator")
                    .map_or("", |n| self.text(n));
                match (op, field("left").or(field("right"))) {
                    ("??", value) => value,
                    ("+", Held::Text) => Held::Text,
                    _ => Held::Other,
                }
            }
            "conditional_expression" => {
                let test = node
                    .child_by_field_name("condition")
                    .map_or("", |n| self.text(n));
                if test.contains("\\n") {
                    return Held::Other;
                }
                field("consequence").or(field("alternative"))
            }
            "interpolated_string_expression" => {
                let forged = node
                    .named_children(&mut node.walk())
                    .filter(|part| part.kind() == "interpolation")
                    .any(|part| {
                        part.named_children(&mut part.walk())
                            .find(|n| !n.kind().starts_with("interpolation_"))
                            .is_some_and(|n| held(n) == Held::Text)
                    });
                if forged {
                    Held::Text
                } else {
                    Held::Other
                }
            }
            "identifier" => self.cs_held_name(node, env),
            "member_access_expression" | "member_binding_expression" => {
                self.cs_held_member(node, base, env, depth)
            }
            "element_access_expression" => {
                let object = node
                    .child_by_field_name("expression")
                    .map_or("", |n| self.text(n));
                if self.is_cs_request_values(object) && last_name(object) == "Headers" {
                    return Held::Other;
                }
                if self.is_cs_request_values(object) || last_name(object) == "Request" {
                    return Held::Text;
                }
                match field("expression") {
                    Held::Object => Held::Object,
                    _ => Held::Other,
                }
            }
            "element_binding_expression" if base == Some(Held::Object) => Held::Object,
            "conditional_access_expression" => {
                let from = field("condition");
                let last = node.named_child_count().saturating_sub(1) as u32;
                node.named_child(last).map_or(Held::Other, |rest| {
                    self.cs_held(rest, Some(from), env, depth + 1)
                })
            }
            "invocation_expression" => self.cs_held_call(node, base, env, depth),
            // `new StreamReader(Request.Body)`
            "object_creation_expression" => {
                let reader = node
                    .child_by_field_name("type")
                    .is_some_and(|n| last_name(self.text(n)) == "StreamReader");
                let first = node
                    .child_by_field_name("arguments")
                    .and_then(|list| list.named_child(0));
                match first.filter(|_| reader).map(held) {
                    Some(Held::Object) => Held::Object,
                    _ => Held::Other,
                }
            }
            _ => Held::Other,
        }
    }

    /// The request being answered, not one this program sends.
    fn is_cs_request(&self, expr: &str) -> bool {
        match last_name(expr) {
            "Request" => true,
            name @ ("request" | "req" | "httpRequest") => matches!(
                self.cs_declared_type(name).as_str(),
                "HttpRequest" | "HttpRequestBase" | "HttpRequestData"
            ),
            _ => false,
        }
    }

    /// `Request.Query`, `context.Request.Form`
    fn is_cs_request_values(&self, expr: &str) -> bool {
        expr.rsplit_once('.').is_some_and(|(owner, part)| {
            matches!(
                last_name(part),
                "Query" | "QueryString" | "Form" | "Headers" | "Cookies" | "Params" | "RouteValues"
            ) && self.is_cs_request(owner)
        })
    }

    /// `int.TryParse(id, out _)` or `pattern.IsMatch(id)` somewhere in the function. Which texts
    /// are left after it is not followed.
    fn is_cs_checked(&self, expr: &str) -> bool {
        ["TryParse(", "IsMatch("].iter().any(|call| {
            let call = format!("{call}{expr}");
            self.fn_text
                .match_indices(&call)
                .any(|(at, _)| self.fn_text[at + call.len()..].starts_with([',', ')']))
        })
    }

    fn cs_held_name(&self, node: Node<'a>, env: Option<&Env>) -> Held {
        let name = self.text(node);
        if let Some(value) = env.map(|env| env.get_var(name)) {
            let encoded = CWE_MASK_CRLF | CWE_MASK_XSS;
            let safe = value.is_always_safe()
                || (!is_guess(&value)
                    && matches!(
                        value,
                        AbstractValue::Sanitized(m) | AbstractValue::SafeFor(m) if m & encoded != 0
                    ));
            if safe || self.is_cs_checked(name) {
                return Held::Other;
            }
        }
        match self.cs.held.get(name) {
            Some(held) => *held,
            None => self.cs_held_param(node, name),
        }
    }

    /// The value of a parameter nobody assigned to.
    fn cs_held_param(&self, node: Node<'a>, name: &str) -> Held {
        // A callback read on its own knows nothing about the variables around it.
        let mut outer = self.closure_depth;
        let mut at = node.parent();
        while let Some(function) = at {
            at = function.parent();
            if !is_function_node(function.kind()) {
                continue;
            }
            let Some(list) = function.child_by_field_name("parameters") else {
                return Held::Other;
            };
            // `x => ..`
            if list.named_child_count() == 0 && self.text(list) == name {
                return Held::Other;
            }
            let param = list.named_children(&mut list.walk()).find(|p| {
                p.child_by_field_name("name")
                    .is_some_and(|n| self.text(n) == name)
            });
            if let Some(param) = param {
                return self.cs_held_input(function, param);
            }
            if outer == 0 {
                return Held::Other;
            }
            outer -= 1;
        }
        Held::Other
    }

    /// The value the framework binds to a parameter.
    fn cs_held_input(&self, function: Node<'a>, param: Node<'a>) -> Held {
        let text = self.text(param);
        let ty = param
            .child_by_field_name("type")
            .map_or("", |n| self.text(n));
        let action = self.cs_is_action(function);
        let bound =
            csharp::is_cs_source_param(text) || (action && csharp::is_cs_action_param(text));
        if action && last_name(ty) == "IFormFile" {
            Held::Object
        } else if !bound || text.contains("RegularExpression") || text.contains("[FromHeader") {
            Held::Other
        } else if is_text_type(ty) {
            Held::Text
        } else {
            Held::Object
        }
    }

    /// `dto.Name`, `answer.Data.Title`, `Request.Query`
    fn cs_held_member(
        &self,
        node: Node<'a>,
        base: Option<Held>,
        env: Option<&Env>,
        depth: u8,
    ) -> Held {
        let whole = self.text(node);
        if let Some(held) = self.cs.held.get(whole) {
            return *held;
        }
        let name = node
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        let object = node.child_by_field_name("expression");
        let owner = object.map_or("", |o| self.text(o));
        // A server refuses a header with a line break in it.
        if self.is_cs_request_values(whole) && name != "Headers" {
            return Held::Object;
        }
        // The path and address of a request are escaped.
        if self.is_cs_request(owner) {
            return match name {
                "Body" | "InputStream" => Held::Object,
                _ => Held::Other,
            };
        }
        let from = match object {
            Some(object) => self.cs_held(object, base, env, depth + 1),
            None => base.unwrap_or_default(),
        };
        match from {
            Held::Text if name == "Value" => Held::Text,
            Held::Object if env.is_some() && self.is_cs_checked(whole) => Held::Other,
            Held::Object => self.cs_held_field(name),
            _ => Held::Other,
        }
    }

    /// A field of an object filled from outside.
    fn cs_held_field(&self, name: &str) -> Held {
        let mut declared = declared_types(self.source, name, is_property_body).peekable();
        if declared.peek().is_some() {
            return if declared.all(is_text_type) {
                Held::Text
            } else {
                Held::Object
            };
        }
        // `Uri` escapes line breaks in all its parts.
        if name.ends_with("Uri") || matches!(name, "Count" | "Length") {
            Held::Other
        } else if is_text_field(name) {
            Held::Text
        } else {
            Held::Object
        }
    }

    fn cs_held_call(
        &self,
        node: Node<'a>,
        base: Option<Held>,
        env: Option<&Env>,
        depth: u8,
    ) -> Held {
        let Some((object, name)) = self.cs_callee(node) else {
            return Held::Other;
        };
        let from = match object {
            Some(object) => self.cs_held(object, base, env, depth + 1),
            None => base.unwrap_or_default(),
        };
        let owner = object.map_or("", |o| self.text(o));
        let list = node.child_by_field_name("arguments");
        let given = list.map_or("", |n| self.text(n));
        let args: Vec<Held> = list.map_or_else(Vec::new, |list| {
            list.named_children(&mut list.walk())
                .map(|arg| self.cs_held(arg, None, env, depth + 1))
                .collect()
        });
        // `Deserialize<T>`
        let filled = || {
            let callee = node
                .child_by_field_name("function")
                .map_or("", |n| self.text(n));
            if callee.ends_with("<string>") {
                Held::Text
            } else {
                Held::Object
            }
        };
        match name {
            "Format" | "Concat" | "Join"
                if matches!(owner, "string" | "String") && args.contains(&Held::Text) =>
            {
                Held::Text
            }
            "Replace" if ["\\n", "\\r", "NewLine"].iter().any(|w| given.contains(w)) => Held::Other,
            "ToString" | "Trim" | "TrimStart" | "TrimEnd" | "ToLower" | "ToUpper"
            | "ToLowerInvariant" | "ToUpperInvariant" | "Substring" | "Replace" | "PadLeft"
            | "PadRight"
                if from == Held::Text =>
            {
                Held::Text
            }
            "First" | "FirstOrDefault" | "Last" | "LastOrDefault" | "Single"
            | "SingleOrDefault" | "ElementAt" | "Where" | "OrderBy" | "OrderByDescending"
            | "Take" | "Skip" | "Distinct" | "ToList" | "ToArray" | "ConfigureAwait" => from,
            "Get" if self.is_cs_request_values(owner) && last_name(owner) != "Headers" => {
                Held::Text
            }
            "ReadToEnd" | "ReadToEndAsync" | "ReadLine" | "ReadLineAsync"
                if from == Held::Object =>
            {
                Held::Text
            }
            "ReadAsStringAsync" | "GetStringAsync" | "GetFromJsonAsync" | "ReadFromJsonAsync"
            | "ReadAsAsync"
                if !is_own_request(owner) && self.cs_asks_fixed_server() =>
            {
                Held::Other
            }
            "ReadAsStringAsync" if !is_own_request(owner) => Held::Text,
            "GetStringAsync" | "DownloadString" | "DownloadStringTaskAsync"
                if self.is_cs_http_client(owner) =>
            {
                Held::Text
            }
            "GetFromJsonAsync" | "ReadFromJsonAsync" | "ReadAsAsync" => filled(),
            "Deserialize" | "DeserializeAsync" | "DeserializeObject"
                if matches!(last_name(owner), "JsonSerializer" | "JsonConvert")
                    && args.first().is_some_and(|a| *a != Held::Other) =>
            {
                filled()
            }
            _ if is_awaited(node)
                && is_api_client_type(&self.cs_declared_type(last_name(owner))) =>
            {
                Held::Object
            }
            _ => Held::Other,
        }
    }

    /// Whether every address in this method names the server it asks: `"https://api.shop.com/v1"`,
    /// here or in a constant, or the client was made for one server. A server the user enters can
    /// answer anything.
    fn cs_asks_fixed_server(&self) -> bool {
        let text = self.fn_text;
        let constants: Vec<&str> = self
            .file_ctx
            .cs
            .fixed_texts()
            .filter(|(name, value)| value.starts_with("https://") && text.contains(*name))
            .map(|(name, _)| name)
            .collect();
        let mut hosts = text
            .split("\"https://")
            .skip(1)
            .map(|rest| rest.split(['/', '"', '?']).next().unwrap_or(""))
            .peekable();
        (hosts.peek().is_some() || !constants.is_empty() || asks_below_a_server(text))
            && hosts.all(|host| !host.is_empty() && !host.contains('{'))
            && !SERVER_SETTINGS
                .iter()
                .any(|w| text.contains(w) && !constants.iter().any(|c| c.contains(w)))
    }

    fn is_cs_http_client(&self, owner: &str) -> bool {
        let name = last_name(owner);
        let ty = self.cs_declared_type(name);
        matches!(ty.as_str(), "HttpClient" | "WebClient")
            || (ty.is_empty() && name.to_ascii_lowercase().ends_with("httpclient"))
    }

    /// `name = value` of a declaration.
    pub(super) fn note_cs_held(&mut self, name: &str, value: Option<Node<'a>>) {
        let held = value.map_or(Held::Other, |v| self.cs_held(v, None, None, 0));
        self.set_cs_held(name, held);
        // `var user = new User { Name = dto.Name }`
        let Some(new) = value.filter(|v| v.kind().ends_with("object_creation_expression")) else {
            return;
        };
        let Some(init) = new
            .named_children(&mut new.walk())
            .find(|n| n.kind() == "initializer_expression")
        else {
            return;
        };
        for (left, right) in assignments(init) {
            let held = self.cs_held(right, None, None, 0);
            let key = format!("{name}.{}", self.text(left));
            self.cs.held.insert(key, held);
        }
    }

    /// Replaces what is known about `name` and its fields.
    fn set_cs_held(&mut self, name: &str, held: Held) {
        self.cs.held.retain(|key, _| {
            !key.strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('.'))
        });
        self.cs.held.insert(name.to_owned(), held);
    }

    /// `name = value`, `name += value`, `user.Name = value`
    pub(super) fn note_cs_held_assignment(&mut self, left: Node<'a>, right: Node<'a>) {
        if !matches!(left.kind(), "identifier" | "member_access_expression") {
            return;
        }
        let adds = left
            .parent()
            .and_then(|p| p.child_by_field_name("operator"))
            .is_some_and(|op| self.text(op) == "+=");
        if left.kind() == "identifier" && !adds {
            self.note_cs_held(self.text(left), Some(right));
            return;
        }
        let mut held = self.cs_held(right, None, None, 0);
        if adds {
            held = held.or(self.cs_held(left, None, None, 0));
        }
        self.set_cs_held(self.text(left), held);
    }

    /// `foreach (var movie in answer.Movies)`
    pub(super) fn note_cs_held_loop(&mut self, node: Node<'a>) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        let ty = node
            .child_by_field_name("type")
            .map_or("", |n| self.text(n));
        let held = match self.cs_held(right, None, None, 0) {
            Held::Object if is_text_type(ty) => Held::Text,
            Held::Object => Held::Object,
            _ => Held::Other,
        };
        self.set_cs_held(self.text(left), held);
    }

    /// What the parameters of a followed method hold for this call.
    pub(super) fn cs_held_args(
        &self,
        call: Node<'a>,
        params: &[(String, &'a str)],
        env: &Env,
    ) -> HashMap<String, Held> {
        let Some(list) = call.child_by_field_name("arguments") else {
            return HashMap::new();
        };
        let mut held = HashMap::new();
        for ((name, _), arg) in params.iter().zip(list.named_children(&mut list.walk())) {
            held.insert(name.clone(), self.cs_held(arg, None, Some(env), 0));
            // `Save(user)` after `user = new User { Name = dto.Name }`
            let given = self.text(arg);
            for (key, value) in &self.cs.held {
                let field = key.strip_prefix(given).filter(|f| f.starts_with('.'));
                if let Some(field) = field.filter(|_| is_plain_ident(given)) {
                    held.insert(format!("{name}{field}"), *value);
                }
            }
        }
        held
    }

    /// `users.CreateAsync(user, "secret")`, `hasher.HashPassword(user, "secret")`
    fn check_cs_account(
        &mut self,
        call: Node<'a>,
        object: Option<Node<'a>>,
        name: &str,
        args: &[AbstractValue],
    ) {
        let (index, wanted) = match name {
            "CreateAsync" | "AddPasswordAsync" => (1, "UserManager"),
            "ResetPasswordAsync" | "ChangePasswordAsync" => (2, "UserManager"),
            "PasswordSignInAsync" => (1, "SignInManager"),
            "HashPassword" => (1, "PasswordHasher"),
            "LoadPkcs12" | "LoadPkcs12FromFile" => (1, "X509CertificateLoader"),
            _ => return,
        };
        if !matches!(args.get(index), Some(AbstractValue::ConstStr(_))) {
            return;
        }
        let owner = object.map_or("", |o| self.text(o));
        let last = last_name(owner);
        let known = owner
            .to_ascii_lowercase()
            .contains(&wanted.to_ascii_lowercase())
            || self.cs_declared_type(last).contains(wanted);
        if known {
            self.check_cs_password(args.get(index), self.line_of(call), Some(call));
        }
    }

    /// `new NetworkCredential("user", "secret")`, `new X509Certificate2(path, "secret")`. The first
    /// `count` values of `args` are the arguments; those of an initializer follow them.
    pub(super) fn check_cs_new_password(
        &mut self,
        ty: &str,
        args: &[AbstractValue],
        count: usize,
        line: u64,
    ) {
        if count < 2 || !matches!(ty, "NetworkCredential" | "X509Certificate2") {
            return;
        }
        let anonymous = args
            .first()
            .and_then(AbstractValue::as_const_str)
            .is_some_and(|user| user.eq_ignore_ascii_case("anonymous"));
        if !anonymous {
            self.check_cs_password(args.get(1), line, None);
        }
    }

    /// Reports a password that is a literal or a constant.
    pub(super) fn check_cs_password(
        &mut self,
        value: Option<&AbstractValue>,
        line: u64,
        at: Option<Node<'a>>,
    ) {
        let Some(AbstractValue::ConstStr(text)) = value else {
            return;
        };
        let unused = at.is_some_and(|at| self.is_cs_unused_account(at));
        if !is_placeholder(text) && !unused && !is_test_code(self.source) {
            self.cs_report(
                line,
                "CWE-798",
                "otto.verifier.csharp.hardcoded-password",
                "The password of an account or key file is written in the source code.",
            );
        }
    }

    /// Inside the data of a deleted or locked account, or in code that runs on a developer's
    /// machine only.
    fn is_cs_unused_account(&self, at: Node<'a>) -> bool {
        let mut inner = at;
        while let Some(node) = inner.parent() {
            let off = match node.kind() {
                "initializer_expression" => self.is_cs_disabled(node),
                "if_statement" => {
                    let test = node
                        .child_by_field_name("condition")
                        .map_or("", |n| self.text(n));
                    let then = node.child_by_field_name("consequence").map(|n| n.id());
                    then == Some(inner.id())
                        && test.contains("IsDevelopment()")
                        && !test.contains(['!', '|'])
                }
                "preproc_if" => self
                    .text(node)
                    .trim_start_matches('#')
                    .trim_start()
                    .starts_with("if DEBUG"),
                _ => false,
            };
            if off {
                return true;
            }
            inner = node;
        }
        false
    }

    /// `new User { .., IsDeleted = true }`
    fn is_cs_disabled(&self, init: Node<'a>) -> bool {
        assignments(init).into_iter().any(|(left, right)| {
            let value = self.text(right);
            match self.text(left) {
                "IsDeleted" | "Deleted" | "IsDisabled" | "Disabled" | "IsLocked" | "IsBlocked"
                | "IsBanned" => value == "true",
                "IsActive" | "Active" | "IsEnabled" | "Enabled" => value == "false",
                "LockoutEnd" => value.ends_with(".MaxValue"),
                _ => false,
            }
        })
    }

    /// `builder.Entity<User>().HasData(new User { PasswordHash = "AQAAAA.." })`
    fn check_cs_seeded_accounts(&mut self, call: Node<'a>, env: &mut Env) {
        let mut stack: Vec<Node<'a>> = call.child_by_field_name("arguments").into_iter().collect();
        while let Some(node) = stack.pop() {
            stack.extend(node.named_children(&mut node.walk()));
            if node.kind() != "initializer_expression" {
                continue;
            }
            for (left, right) in assignments(node) {
                let hashed = match self.text(left) {
                    "PasswordHash" => true,
                    "Password" => false,
                    _ => continue,
                };
                if !right.kind().ends_with("string_literal") && right.kind() != "identifier" {
                    continue;
                }
                let value = self.eval_expr(right, env);
                let real = value
                    .as_const_str()
                    .is_some_and(|text| !hashed || is_password_hash(&text));
                if real {
                    self.check_cs_password(Some(&value), self.line_of(left), Some(left));
                }
            }
        }
    }
}

/// The `Name = value` entries of an object initializer.
fn assignments(init: Node<'_>) -> Vec<(Node<'_>, Node<'_>)> {
    init.named_children(&mut init.walk())
        .filter(|n| n.kind() == "assignment_expression")
        .filter_map(|n| {
            Some((
                n.child_by_field_name("left")?,
                n.child_by_field_name("right")?,
            ))
        })
        .collect()
}

/// `await api.GetUser(id)`, also with `.ConfigureAwait(false)` behind it.
fn is_awaited(call: Node<'_>) -> bool {
    let mut at = call;
    for _ in 0..4 {
        let Some(parent) = at.parent() else {
            return false;
        };
        match parent.kind() {
            "await_expression" => return true,
            "member_access_expression" | "invocation_expression" | "parenthesized_expression" => {
                at = parent;
            }
            _ => return false,
        }
    }
    false
}
