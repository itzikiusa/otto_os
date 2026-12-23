//! Whether markup built in Go code holds only fixed text, numbers and escaped values.

use super::{arguments, assigned, names, uses, Function};

/// Calls that turn text into markup.
const MARKUP: &[&str] = &[
    "template.HTML(",
    "template.HTMLAttr(",
    "template.JS(",
    "template.CSS(",
    "template.URL(",
];
/// Calls whose result holds the arguments and nothing else.
const PASSES_ON: &[&str] = &[
    "HTML",
    "HTMLAttr",
    "JS",
    "CSS",
    "URL",
    "string",
    "Sprintf",
    "Sprint",
    "Join",
    "Iif",
    "If",
    "Ternary",
    "Or",
    "TrimSpace",
    "ToLower",
    "ToUpper",
    "Repeat",
    "append",
];
const NUMBERS: &[&str] = &[
    "len", "int", "int32", "int64", "uint", "uint32", "uint64", "float64", "bool",
];
/// Values the server makes itself.
const OWN_VALUES: &[&str] = &["nonce", "csrf", "uuid", "policy"];

/// Every part of the markup built at the finding is fixed text, a number, a setting or escaped.
pub(super) fn is_escaped(function: &Function) -> bool {
    let statement = function.statement(function.at);
    let made = MARKUP.iter().filter_map(|call| statement.find(*call)).min();
    let start = made.or_else(|| statement.find('=').map(|at| at + 1));
    let Some(expr) = start.map(|at| statement[at..].trim()) else {
        return false;
    };
    let expr = match (made, closing(expr)) {
        (Some(_), Some(end)) => &expr[..=end],
        (Some(_), None) => return false,
        _ => expr,
    };
    is_inert(function, expr, &mut Vec::new())
}

/// The place of the bracket that closes the first `(`.
pub(super) fn closing(text: &str) -> Option<usize> {
    let from = text.find('(')?;
    let mut depth = 0;
    let end = text[from..].find(|c: char| {
        depth += i32::from(c == '(') - i32::from(c == ')');
        depth == 0
    })?;
    Some(from + end)
}

/// The parts of `text` between separators that stand outside all brackets.
pub(super) fn split_top(text: &str, separator: char) -> Vec<&str> {
    let mut found = Vec::new();
    let (mut depth, mut from) = (0, 0);
    for (at, c) in text.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ if c == separator && depth == 0 => {
                found.push(text[from..at].trim());
                from = at + c.len_utf8();
            }
            _ => {}
        }
    }
    found.push(text[from..].trim());
    found
}

pub(super) fn is_text(expr: &str) -> bool {
    let quoted = |quote: char| {
        expr.strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
            .is_some_and(|inner| !inner.contains(quote))
    };
    quoted('"') || quoted('`') || quoted('\'')
}

/// `package.Name(a, b)` split into its name and its arguments, when the call is all of `expr`.
pub(super) fn whole_call(expr: &str) -> Option<(&str, Vec<&str>)> {
    let at = expr.find('(')?;
    let callee = &expr[..at];
    let is_name = !callee.is_empty()
        && callee
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
    if !is_name || closing(expr) != Some(expr.len() - 1) {
        return None;
    }
    let mut args = arguments(expr, &expr[..=at])?;
    args.retain(|arg| !arg.is_empty());
    Some((callee, args))
}

fn is_inert(function: &Function, expr: &str, seen: &mut Vec<String>) -> bool {
    let expr = expr.trim().trim_end_matches("...");
    let parts = split_top(expr, '+');
    if parts.len() > 1 {
        return parts.iter().all(|part| is_inert(function, part, seen));
    }
    let is_number = !expr.is_empty() && expr.chars().all(|c| c.is_ascii_digit() || c == '.');
    if is_text(expr) || is_number {
        return true;
    }
    let list = expr.strip_prefix("[]string{");
    if let Some(items) = list.and_then(|items| items.strip_suffix('}')) {
        return split_top(items, ',')
            .iter()
            .all(|item| item.is_empty() || is_inert(function, item, seen));
    }
    if let Some((callee, args)) = whole_call(expr) {
        return is_inert_call(function, callee, &args, seen);
    }
    // `name == ""` in a choice between two texts.
    if [" == ", " != ", " > ", " < "]
        .iter()
        .any(|c| expr.contains(c))
    {
        return true;
    }
    is_inert_name(function, expr, seen)
}

fn is_inert_call(function: &Function, callee: &str, args: &[&str], seen: &mut Vec<String>) -> bool {
    let name = callee.rsplit('.').next().unwrap_or(callee);
    let lower = name.to_ascii_lowercase();
    if lower.contains("escape") && !lower.contains("unescape") {
        return true;
    }
    let number = NUMBERS.contains(&callee)
        || callee == "strconv.Itoa"
        || callee.starts_with("strconv.Format");
    if number {
        return true;
    }
    let own = OWN_VALUES.iter().any(|word| lower.contains(word)) || name == "Format";
    let passes_on = PASSES_ON.contains(&name) && !args.is_empty();
    (own || passes_on) && args.iter().all(|arg| is_inert(function, arg, seen))
}

/// A variable that only ever holds such values, a number, or a setting of another package.
fn is_inert_name(function: &Function, expr: &str, seen: &mut Vec<String>) -> bool {
    let name = expr.split('[').next().unwrap_or("");
    let is_chain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
    if !is_chain {
        return false;
    }
    if name.contains('.') {
        return function.is_package_value(name);
    }
    if seen.iter().any(|s| s == name) {
        return true;
    }
    seen.push(name.to_owned());
    if let Some(ty) = function.parameter_type(name) {
        return NUMBERS.contains(&ty.as_str());
    }
    let values = assigned(&function.code, name);
    !values.is_empty() && values.iter().all(|value| is_inert(function, value, seen))
}

impl Function {
    /// `setting.StaticURLPrefix`: an exported value of a package, not a field of a variable.
    pub(super) fn is_package_value(&self, chain: &str) -> bool {
        let Some((package, value)) = chain.split_once('.') else {
            return false;
        };
        let exported = value.starts_with(|c: char| c.is_uppercase());
        // Also the parameters of the functions inside this one.
        let is_variable = self.parameter_type(package).is_some()
            || !assigned(&self.code, package).is_empty()
            || self.code.iter().any(|l| {
                let declares = l.contains("func(") || l.trim_start().starts_with("var ");
                declares && uses(l, package)
            });
        exported && !is_variable && !package.is_empty() && self.receiver() != Some(package)
    }

    /// `h` in `func (h *Handler) get(`.
    pub(super) fn receiver(&self) -> Option<&str> {
        let head = self.code[0].strip_prefix("func (")?;
        names(head).first().map(|(_, name)| *name)
    }

    /// The text of the function up to its body.
    pub(super) fn signature(&self) -> String {
        let mut text = String::new();
        for line in self.code.iter().take(30) {
            text.push_str(line);
            text.push(' ');
            if line.trim_end().ends_with(['{', '}']) {
                break;
            }
        }
        text
    }

    /// The type of a parameter: `string` for `a` and `b` in `func f(a, b string)`.
    pub(super) fn parameter_type(&self, name: &str) -> Option<String> {
        let head = self.signature();
        let head = head.strip_prefix("func ")?.trim_start();
        let head = if head.starts_with('(') {
            head.split_once(')')?.1
        } else {
            head
        };
        let list = &head[head.find('(')? + 1..closing(head)?];
        let mut found = false;
        for part in split_top(list, ',') {
            let (parameter, ty) = part
                .split_once(char::is_whitespace)
                .map_or((part, ""), |(parameter, ty)| (parameter, ty.trim()));
            found |= parameter == name;
            if found && !ty.is_empty() {
                return Some(ty.to_owned());
            }
        }
        None
    }
}
