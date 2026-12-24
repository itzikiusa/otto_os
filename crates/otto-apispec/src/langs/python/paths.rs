//! Path patterns of the Python frameworks, turned into plain templates.

use serde_json::{json, Value};

/// One path a pattern stands for.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Form {
    pub path: String,
    /// Parameters with a type of their own.
    pub types: Vec<(String, Value)>,
    /// What the router demands of them: a regular expression or its own word.
    pub patterns: Vec<(String, String)>,
    /// What the handler gets, when a converter makes something else of the text.
    pub turned: Vec<(String, Value)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dialect {
    /// Starlette, FastAPI, Litestar, Falcon: {name} and {name:type}.
    Braces,
    /// aiohttp and Pyramid: {name:regex}, and *rest and :name for Pyramid.
    BracesRegex,
    /// Flask and Django: <type:name>.
    Angle,
    /// Sanic: <name:type or regex>.
    Sanic,
    /// Bottle: <name:filter:setting> and :name.
    Bottle,
    /// Django Ninja: {type:name}.
    Ninja,
    /// Tornado and older Django: a regular expression.
    Regex,
}

const NO_FORM: &str = "The path is a pattern without an OpenAPI form.";

pub(super) fn converter(name: &str) -> Option<Value> {
    Some(match name {
        "int" => json!({"type": "integer"}),
        "float" | "number" => json!({"type": "number"}),
        "decimal" => json!({"type": "number"}),
        "uuid" => json!({"type": "string", "format": "uuid"}),
        "ymd" | "date" => json!({"type": "string", "format": "date"}),
        "datetime" | "dt" => json!({"type": "string", "format": "date-time"}),
        "slug" => json!({"type": "string", "pattern": "^[-a-zA-Z0-9_]+$"}),
        "alpha" => json!({"type": "string", "pattern": "^[A-Za-z]+$"}),
        "str" | "string" | "path" | "strorempty" | "default" | "ext" | "re" => return None,
        _ => return None,
    })
}

/// The type a regular expression on a parameter gives it.
pub(super) fn regex_schema(regex: &str) -> Option<Value> {
    let core = regex.trim_start_matches('^').trim_end_matches('$');
    match core {
        "\\d+" | "[0-9]+" | "\\d*" | "[1-9]\\d*" | "-?\\d+" | "[1-9][0-9]*" => {
            return Some(json!({"type": "integer"}))
        }
        "" | ".*" | ".+" | "[^/]+" | "[^/]*" | "[^/.]+" | ".*?" | ".+?" | "[^{}]+" | "[^{}/]+" => {
            return None
        }
        _ => {}
    }
    let words: Vec<&str> = core.split('|').collect();
    if words.len() > 1
        && words
            .iter()
            .all(|w| !w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || "-_".contains(c)))
    {
        return Some(json!({"type": "string", "enum": words}));
    }
    Some(json!({"type": "string", "pattern": format!("^{core}$")}))
}

/// Read a pattern. The names are those of the handler's parameters, for groups
/// without a name.
pub(super) fn forms(dialect: Dialect, raw: &str, names: &[String]) -> Result<Vec<Form>, String> {
    if dialect == Dialect::Regex {
        return regex_forms(raw, names);
    }
    let mut path = String::new();
    let mut types = Vec::new();
    let mut patterns = Vec::new();
    let mut turned = Vec::new();
    let chars: Vec<char> = raw.chars().collect();
    let mut at = 0;
    let (open, close) = match dialect {
        Dialect::Angle | Dialect::Sanic | Dialect::Bottle => ('<', '>'),
        _ => ('{', '}'),
    };
    while at < chars.len() {
        let c = chars[at];
        if c == open {
            let (inner, next) = enclosed(&chars, at, open, close).ok_or(NO_FORM)?;
            at = next;
            // <photo:(?P<photo>\d+)\.jpg>: only the group is the parameter.
            if let Some((name, label)) = inner.split_once(':').filter(|_| dialect == Dialect::Sanic)
            {
                if let Some(whole) = one_group(name, label) {
                    let whole = regex_forms(&whole, &[])?.pop().ok_or(NO_FORM)?;
                    path.push_str(&whole.path);
                    // The handler gets the text.
                    turned.extend(
                        whole
                            .types
                            .iter()
                            .map(|(n, _)| (n.clone(), json!({"type": "string"}))),
                    );
                    types.extend(whole.types);
                    patterns.extend(whole.patterns);
                    continue;
                }
            }
            if let Some((name, kind, endings)) = with_ending(dialect, &inner) {
                types.extend(
                    kind.and_then(converter)
                        .map(|schema| (name.to_owned(), schema)),
                );
                let text = json!({"type": "string"});
                match endings.as_slice() {
                    [one] => {
                        // The handler gets the ending all the same.
                        path.push_str(&format!("{{{name}}}.{one}"));
                        turned.push(("ext".to_owned(), text));
                    }
                    several => {
                        path.push_str(&format!("{{{name}}}.{{ext}}"));
                        let schema = if several.is_empty() {
                            text
                        } else {
                            json!({"type": "string", "enum": several})
                        };
                        types.push(("ext".to_owned(), schema));
                    }
                }
                continue;
            }
            let (name, schema) = field(dialect, &inner);
            if let Some(rule) = demanded(dialect, &inner) {
                patterns.push((name.clone(), rule));
            }
            path.push_str(&format!("{{{name}}}"));
            if let Some(schema) = schema {
                types.push((name, schema));
            }
            continue;
        }
        let start = path.is_empty() || path.ends_with('/');
        let old_name = c == ':'
            && matches!(dialect, Dialect::Bottle | Dialect::BracesRegex)
            && (start || dialect == Dialect::Bottle)
            && chars
                .get(at + 1)
                .is_some_and(|n| n.is_alphabetic() || *n == '_');
        let rest = c == '*' && start && dialect == Dialect::BracesRegex && at + 1 < chars.len();
        if old_name || rest {
            let from = at + 1;
            at = from;
            while chars
                .get(at)
                .is_some_and(|n| n.is_alphanumeric() || *n == '_')
            {
                at += 1;
            }
            let name: String = chars[from..at].iter().collect();
            // :name#regex# of Bottle
            if dialect == Dialect::Bottle && chars.get(at) == Some(&'#') {
                let from = at + 1;
                at = from;
                while chars.get(at).is_some_and(|n| *n != '#') {
                    at += 1;
                }
                let regex: String = chars[from..at].iter().collect();
                patterns.push((name.clone(), regex.clone()));
                if let Some(schema) = regex_schema(&regex) {
                    types.push((name.clone(), schema));
                }
                at += 1;
            }
            path.push_str(&format!("{{{name}}}"));
            continue;
        }
        if c == '\\' && dialect == Dialect::Bottle {
            at += 1;
            continue;
        }
        path.push(c);
        at += 1;
    }
    Ok(vec![Form {
        path,
        types,
        patterns,
        turned,
    }])
}

/// <name=int:ext=png|jpg> of Sanic: the name, its type and the endings.
fn with_ending(dialect: Dialect, inner: &str) -> Option<(&str, Option<&str>, Vec<&str>)> {
    if dialect != Dialect::Sanic {
        return None;
    }
    let (name, label) = inner.split_once(':')?;
    let endings = match label.split_once('=') {
        Some(("ext", list)) => list.split('|').collect(),
        None if label == "ext" => Vec::new(),
        _ => return None,
    };
    let (name, kind) = match name.split_once('=') {
        Some((name, kind)) => (name, Some(kind)),
        None => (name, None),
    };
    Some((name, kind, endings))
}

/// A parameter whose type is not one of the framework's own.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct OwnType {
    pub param: String,
    pub word: String,
    /// What stands in brackets after the word.
    pub setting: String,
}

/// Parameters with a type the repository has to define by itself.
pub(super) fn own_types(dialect: Dialect, raw: &str) -> Vec<OwnType> {
    let known: &[&str] = match dialect {
        Dialect::Angle | Dialect::Ninja => &[
            "string", "str", "int", "float", "path", "any", "uuid", "slug", "default",
        ],
        Dialect::Braces => &[
            "str",
            "int",
            "float",
            "path",
            "uuid",
            "dt",
            "date",
            "datetime",
            "decimal",
            "time",
            "timedelta",
            "number",
        ],
        Dialect::Sanic => &[
            "str",
            "string",
            "strorempty",
            "int",
            "number",
            "float",
            "alpha",
            "slug",
            "path",
            "ymd",
            "uuid",
            "ext",
        ],
        Dialect::Bottle => &["int", "float", "path", "re"],
        Dialect::BracesRegex | Dialect::Regex => return Vec::new(),
    };
    let (open, close) = match dialect {
        Dialect::Angle | Dialect::Sanic | Dialect::Bottle => ('<', '>'),
        _ => ('{', '}'),
    };
    let chars: Vec<char> = raw.chars().collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if chars[at] != open {
            at += 1;
            continue;
        }
        let Some((inner, next)) = enclosed(&chars, at, open, close) else {
            break;
        };
        at = next;
        let (param, kind) = match dialect {
            Dialect::Angle | Dialect::Ninja => match inner.rsplit_once(':') {
                Some((kind, name)) => (name, kind),
                None => continue,
            },
            _ => match inner.split_once(':') {
                Some((name, kind)) => (name, kind),
                None => continue,
            },
        };
        let (word, setting) = match dialect {
            Dialect::Bottle => kind.split_once(':').unwrap_or((kind, "")),
            _ => kind.split_once('(').map_or((kind, ""), |(w, rest)| {
                (w, rest.trim_end().trim_end_matches(')'))
            }),
        };
        let word = word.trim();
        let plain = !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_alphanumeric() || "_-.".contains(c));
        if plain && !known.contains(&word) {
            out.push(OwnType {
                param: param.trim().to_owned(),
                word: word.to_owned(),
                setting: setting.trim().to_owned(),
            });
        }
    }
    out
}

/// The least and the most a number may be, as Flask and Falcon write them:
/// int(min=1, max=9) or int(2, 1, 9), with the count of digits in front.
fn limited(mut schema: Value, setting: &str) -> Value {
    if !matches!(
        schema.get("type").and_then(Value::as_str),
        Some("integer" | "number")
    ) {
        return schema;
    }
    for (i, part) in setting.split(',').enumerate() {
        let (key, val) = match part.split_once('=') {
            Some((key, val)) => (key.trim(), val.trim()),
            None => (
                ["", "min", "max"].get(i).copied().unwrap_or(""),
                part.trim(),
            ),
        };
        let key = match key {
            "min" => "minimum",
            "max" => "maximum",
            _ => continue,
        };
        if let Ok(n) = val.parse::<i64>() {
            schema[key] = json!(n);
        } else if let Ok(n) = val.parse::<f64>() {
            schema[key] = json!(n);
        }
    }
    schema
}

/// The text between brackets that belong together, and what follows.
fn enclosed(chars: &[char], start: usize, open: char, close: char) -> Option<(String, usize)> {
    let mut depth = 0;
    let mut at = start;
    let mut quoted = false;
    while at < chars.len() {
        let c = chars[at];
        if c == '\\' {
            at += 2;
            continue;
        }
        if c == '"' || c == '\'' {
            quoted = !quoted;
        }
        if !quoted {
            if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
            }
        }
        at += 1;
        if depth == 0 {
            return Some((chars[start + 1..at - 1].iter().collect(), at));
        }
    }
    None
}

fn field(dialect: Dialect, inner: &str) -> (String, Option<Value>) {
    let inner = inner.trim();
    match dialect {
        Dialect::Angle | Dialect::Ninja => {
            // any(a, b):kind and string(length=2):lang carry settings.
            let Some((kind, name)) = inner.rsplit_once(':') else {
                return (inner.to_owned(), None);
            };
            let (word, setting) = match kind.split_once('(') {
                Some((word, rest)) => (word.trim(), rest.trim_end_matches(')')),
                None => (kind.trim(), ""),
            };
            let schema = match word {
                "any" => {
                    let words: Vec<&str> = setting
                        .split(',')
                        .map(|w| w.trim().trim_matches(['"', '\'']))
                        .filter(|w| !w.is_empty())
                        .collect();
                    Some(json!({"type": "string", "enum": words}))
                }
                "string" | "str" if !setting.is_empty() => {
                    let mut schema = json!({"type": "string"});
                    for part in setting.split(',') {
                        let Some((key, val)) = part.split_once('=') else {
                            continue;
                        };
                        let Ok(n) = val.trim().parse::<u64>() else {
                            continue;
                        };
                        match key.trim() {
                            "length" => {
                                schema["minLength"] = json!(n);
                                schema["maxLength"] = json!(n);
                            }
                            "minlength" => schema["minLength"] = json!(n),
                            "maxlength" => schema["maxLength"] = json!(n),
                            _ => {}
                        }
                    }
                    Some(schema)
                }
                "regex" | "re" => regex_schema(setting.trim_matches(['"', '\'', 'r'])),
                other => converter(other).map(|schema| limited(schema, setting)),
            };
            (name.trim().to_owned(), schema)
        }
        Dialect::Bottle => {
            let mut parts = inner.splitn(3, ':');
            let name = parts.next().unwrap_or("").to_owned();
            let schema = match (parts.next(), parts.next()) {
                (Some("re"), Some(regex)) => regex_schema(regex),
                (Some(kind), _) => converter(kind),
                _ => None,
            };
            (name, schema)
        }
        _ => {
            let Some((name, rule)) = inner.split_once(':') else {
                // Falcon and FastAPI allow blanks here.
                return (inner.trim_end_matches('?').to_owned(), None);
            };
            let word = rule.split('(').next().unwrap_or(rule).trim();
            let known = [
                "int",
                "float",
                "number",
                "uuid",
                "ymd",
                "date",
                "datetime",
                "dt",
                "slug",
                "alpha",
                "str",
                "string",
                "path",
                "strorempty",
                "ext",
                "decimal",
                "time",
                "timedelta",
            ];
            let schema = match dialect {
                Dialect::BracesRegex => regex_schema(rule),
                _ if known.contains(&word) => {
                    let setting = rule
                        .split_once('(')
                        .map_or("", |(_, rest)| rest.trim_end().trim_end_matches(')'));
                    converter(word).map(|schema| limited(schema, setting))
                }
                _ => regex_schema(rule),
            };
            (name.trim().to_owned(), schema)
        }
    }
}

/// The converter or regular expression in the brackets of a parameter. The
/// plain text of one segment demands nothing.
fn demanded(dialect: Dialect, inner: &str) -> Option<String> {
    let (_, rule) = match dialect {
        Dialect::Angle | Dialect::Ninja => {
            let (rule, name) = inner.rsplit_once(':')?;
            (name, rule)
        }
        _ => inner.split_once(':')?,
    };
    let rule = rule.trim();
    let rule = match dialect {
        Dialect::Bottle => rule.strip_prefix("re:").unwrap_or(rule),
        _ => rule,
    };
    let any = matches!(
        rule,
        "" | "str" | "string" | "default" | "[^/]+" | "[^{}/]+"
    );
    (!any).then(|| rule.to_owned())
}

/// A piece of a regular expression, each with what it can be.
type Choices = Vec<String>;

struct Rx<'a> {
    chars: Vec<char>,
    at: usize,
    names: &'a [String],
    unnamed: usize,
    pieces: usize,
    types: Vec<(String, Value)>,
    demands: Vec<(String, String)>,
}

fn regex_forms(raw: &str, names: &[String]) -> Result<Vec<Form>, String> {
    let core = raw
        .trim_start_matches("(?i)")
        .trim_start_matches('^')
        .trim_end_matches("\\Z")
        .trim_end_matches('$');
    // Every level of brackets is read with its own text.
    if core.len() > 4_000 || core.matches('(').count() > 200 {
        return Err(NO_FORM.to_owned());
    }
    let mut read = Rx {
        chars: core.chars().collect(),
        at: 0,
        names,
        unnamed: 0,
        pieces: 0,
        types: Vec::new(),
        demands: Vec::new(),
    };
    let parts = read.parts()?;
    let mut out = vec![String::new()];
    for choices in parts {
        let mut next = Vec::new();
        for base in &out {
            for choice in &choices {
                next.push(format!("{base}{choice}"));
            }
        }
        if next.len() > 32 {
            return Err(NO_FORM.to_owned());
        }
        out = next;
    }
    let mut done: Vec<Form> = Vec::new();
    for path in out {
        let types = read
            .types
            .iter()
            .filter(|(n, _)| path.contains(&format!("{{{n}}}")))
            .cloned()
            .collect();
        if !done.iter().any(|f| f.path == path) {
            let patterns = read
                .demands
                .iter()
                .filter(|(n, _)| path.contains(&format!("{{{n}}}")))
                .cloned()
                .collect();
            done.push(Form {
                path,
                types,
                patterns,
                turned: Vec::new(),
            });
        }
    }
    Ok(done)
}

impl Rx<'_> {
    fn parts(&mut self) -> Result<Vec<Choices>, String> {
        let mut out: Vec<Choices> = Vec::new();
        while self.at < self.chars.len() {
            let c = self.chars[self.at];
            match c {
                '\\' => {
                    self.at += 1;
                    let next = self.chars.get(self.at).copied().ok_or(NO_FORM)?;
                    if matches!(next, 'd' | 'w' | 'D' | 'W' | 'S') {
                        self.at -= 1;
                        let text = self.piece().ok_or(NO_FORM)?;
                        out.push(self.loose(&text));
                        continue;
                    }
                    if next.is_alphanumeric() {
                        return Err(NO_FORM.to_owned());
                    }
                    self.at += 1;
                    self.quantified(&mut out, next)?;
                }
                '(' => {
                    let (inner, next) = enclosed(&self.chars, self.at, '(', ')').ok_or(NO_FORM)?;
                    self.at = next;
                    let mut choices = self.group(&inner)?;
                    match self.chars.get(self.at) {
                        Some('?') => {
                            self.at += 1;
                            choices.insert(0, String::new());
                        }
                        Some('*' | '+' | '{') => return Err(NO_FORM.to_owned()),
                        _ => {}
                    }
                    out.push(choices);
                }
                // Everything below, without a name for it
                '.' if matches!(self.chars.get(self.at + 1), Some('*' | '+'))
                    && self.chars[self.at + 2..]
                        .iter()
                        .all(|c| matches!(c, '$' | '?')) =>
                {
                    self.at = self.chars.len();
                    out.push(vec!["{path}".to_owned()]);
                }
                // A dot nobody escaped, as in /feed.xml
                '.' if !matches!(self.chars.get(self.at + 1), Some('*' | '+' | '?' | '{')) => {
                    self.at += 1;
                    out.push(vec![".".to_owned()]);
                }
                // Any text of some kind, which the handler is not given
                '[' | '.' => {
                    let text = self.piece().ok_or(NO_FORM)?;
                    out.push(self.loose(&text));
                }
                '*' | '+' | '|' | '{' | '?' => return Err(NO_FORM.to_owned()),
                '^' | '$' => self.at += 1,
                _ => {
                    self.at += 1;
                    self.quantified(&mut out, c)?;
                }
            }
        }
        Ok(out)
    }

    /// [a-f0-9]{8}, \d+ or .+ without brackets around it.
    fn piece(&mut self) -> Option<String> {
        let start = self.at;
        match self.chars.get(self.at)? {
            '[' => {
                self.at += 2;
                while *self.chars.get(self.at)? != ']' {
                    self.at += if self.chars[self.at] == '\\' { 2 } else { 1 };
                }
                self.at += 1;
            }
            '\\' => self.at += 2,
            _ => self.at += 1,
        }
        match self.chars.get(self.at) {
            Some('*' | '+') => self.at += 1,
            Some('{') => {
                while *self.chars.get(self.at)? != '}' {
                    self.at += 1;
                }
                self.at += 1;
            }
            _ => {}
        }
        // As few as possible is still any number of them.
        if self.chars.get(self.at) == Some(&'?') {
            self.at += 1;
        }
        Some(self.chars.get(start..self.at)?.iter().collect())
    }

    /// A part of the path that varies and that the handler is not given.
    fn loose(&mut self, text: &str) -> Choices {
        self.pieces += 1;
        let name = format!("part{}", self.pieces);
        self.demands.push((name.clone(), text.to_owned()));
        if let Some(schema) = regex_schema(text) {
            self.types.push((name.clone(), schema));
        }
        vec![format!("{{{name}}}")]
    }

    /// One plain character, maybe with a question mark.
    fn quantified(&mut self, out: &mut Vec<Choices>, c: char) -> Result<(), String> {
        match self.chars.get(self.at) {
            Some('?') => {
                self.at += 1;
                // An optional slash at the end is the same path.
                if c == '/' && self.at >= self.chars.len() {
                    return Ok(());
                }
                out.push(vec![String::new(), c.to_string()]);
            }
            // Any number of slashes is written as one, or as none at the end.
            Some('*' | '+') if c == '/' => {
                self.at += 1;
                if self.at < self.chars.len() {
                    out.push(vec![c.to_string()]);
                }
            }
            Some('*' | '+') => return Err(NO_FORM.to_owned()),
            _ => out.push(vec![c.to_string()]),
        }
        Ok(())
    }

    fn group(&mut self, inner: &str) -> Result<Choices, String> {
        if let Some(rest) = inner.strip_prefix("?P<") {
            let (name, regex) = rest.split_once('>').ok_or(NO_FORM)?;
            self.demands.push((name.to_owned(), regex.to_owned()));
            if let Some(schema) = regex_schema(regex) {
                self.types.push((name.to_owned(), schema));
            }
            return Ok(vec![format!("{{{name}}}")]);
        }
        if let Some(rest) = inner.strip_prefix("?:") {
            let mut out = Vec::new();
            for choice in split_choices(rest) {
                let mut read = Rx {
                    chars: choice.chars().collect(),
                    at: 0,
                    names: self.names,
                    unnamed: self.unnamed,
                    pieces: self.pieces,
                    types: Vec::new(),
                    demands: Vec::new(),
                };
                let mut texts = vec![String::new()];
                for choices in read.parts()? {
                    texts = texts
                        .iter()
                        .flat_map(|t| choices.iter().map(move |c| format!("{t}{c}")))
                        .collect();
                }
                self.unnamed = read.unnamed;
                self.pieces = read.pieces;
                self.types.append(&mut read.types);
                self.demands.append(&mut read.demands);
                out.extend(texts);
            }
            return Ok(out);
        }
        if inner.starts_with('?') {
            return Err(NO_FORM.to_owned());
        }
        let name = self
            .names
            .get(self.unnamed)
            .cloned()
            .unwrap_or_else(|| format!("param{}", self.unnamed + 1));
        self.unnamed += 1;
        self.demands.push((name.clone(), inner.to_owned()));
        if let Some(schema) = regex_schema(inner) {
            self.types.push((name.clone(), schema));
        }
        Ok(vec![format!("{{{name}}}")])
    }
}

/// Split at | outside of brackets.
fn split_choices(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '|' if depth == 0 => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out
}

/// A pattern of Sanic with one group, which alone is the parameter; a group
/// without a name gets that of the parameter.
fn one_group(name: &str, label: &str) -> Option<String> {
    let named = format!("(?P<{name}>");
    if label.contains(&named) {
        return Some(label.to_owned());
    }
    let mut from = 0;
    let mut groups = Vec::new();
    while let Some(at) = label[from..].find('(').map(|i| i + from) {
        if !label[..at].ends_with('\\') {
            groups.push(at);
        }
        from = at + 1;
    }
    let [at] = groups.as_slice() else {
        return None;
    };
    (!label[at + 1..].starts_with('?'))
        .then(|| format!("{}{named}{}", &label[..*at], &label[at + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(dialect: Dialect, raw: &str) -> Vec<String> {
        forms(dialect, raw, &["first".to_owned()])
            .unwrap()
            .into_iter()
            .map(|f| f.path)
            .collect()
    }

    #[test]
    fn typed_parameters() {
        assert_eq!(
            paths(Dialect::Braces, "/a/{b:int}/{c:path}"),
            ["/a/{b}/{c}"]
        );
        assert_eq!(paths(Dialect::Angle, "/a/<int:b>/<c>"), ["/a/{b}/{c}"]);
        assert_eq!(paths(Dialect::Sanic, "/a/<b:int>"), ["/a/{b}"]);
        assert_eq!(paths(Dialect::Ninja, "/a/{int:b}"), ["/a/{b}"]);
        assert_eq!(
            paths(Dialect::Bottle, "/a/:b/<c:re:[a-z]+>"),
            ["/a/{b}/{c}"]
        );
        assert_eq!(
            paths(Dialect::BracesRegex, r"/a/{b:\d{4}}/*rest"),
            ["/a/{b}/{rest}"]
        );
        let typed = forms(Dialect::Angle, "/<any(red, blue):hue>", &[]).unwrap();
        assert_eq!(typed[0].types[0].1["enum"], json!(["red", "blue"]));
    }

    #[test]
    fn regular_expressions() {
        assert_eq!(
            paths(Dialect::Regex, r"^kilns/(?P<kiln>\d+)/$"),
            ["kilns/{kiln}/"]
        );
        assert_eq!(paths(Dialect::Regex, r"/glaze/([^/]+)"), ["/glaze/{first}"]);
        assert_eq!(
            paths(Dialect::Regex, r"/clay(?:/(\d+))?"),
            ["/clay", "/clay/{first}"]
        );
        assert_eq!(paths(Dialect::Regex, r"/clay/?"), ["/clay"]);
        assert_eq!(paths(Dialect::Regex, r"/v1\.json"), ["/v1.json"]);
        assert_eq!(paths(Dialect::Regex, r"/clay/.*"), ["/clay/{path}"]);
        assert_eq!(paths(Dialect::Regex, r"/clay/*"), ["/clay"]);
        assert_eq!(
            paths(Dialect::Regex, r"/clay/[a-f]{4}-\d+/x"),
            ["/clay/{part1}-{part2}/x"]
        );
        assert!(forms(Dialect::Regex, r"/clay(?!x)", &[]).is_err());
        assert!(forms(Dialect::Regex, r"/clay/[a-f", &[]).is_err());
    }
}
