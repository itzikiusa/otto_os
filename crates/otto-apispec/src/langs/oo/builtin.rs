//! What the standard libraries' collections, optionals and scope functions do
//! with values, and nothing more.

use super::collect;
use super::eval::{Args, CallIn, Frame, Host, Sym, Val, Vm};
use super::ir::Type;
use super::schema::{is_list, is_map, is_wrapper, unwrap};

fn typed(name: &str) -> Val {
    Val::Typed(Type::plain(name))
}

/// A property of a library type.
pub(crate) fn member(_vm: &Vm<'_>, ty: &Type, name: &str) -> Val {
    let inner = unwrap(ty);
    match name {
        "size" | "length" | "Count" | "Length" | "count" => typed("int"),
        "Result" | "Value" | "value" if is_wrapper(ty.simple()) || ty.nullable => Val::Typed(inner),
        "values" | "Values" if is_map(inner.simple()) => {
            Val::Typed(Type::array(inner.args.last().cloned().unwrap_or_default()))
        }
        "keys" | "Keys" if is_map(inner.simple()) => {
            Val::Typed(Type::array(inner.args.first().cloned().unwrap_or_default()))
        }
        _ => Val::Unknown,
    }
}

/// The type of what a library's method or property gives, where its name tells
/// it in every library.
pub(crate) fn by_name(s: &Sym) -> Option<&'static str> {
    // `Owner.name` may be a constant of any type.
    let on_value = match &s.recv {
        Some(Val::Sym(r)) => r.is_call || r.name.starts_with(char::is_lowercase),
        Some(_) => true,
        None => false,
    };
    if !on_value {
        return None;
    }
    Some(match s.name.as_str() {
        "asText" | "asString" | "textValue" | "getString" | "getAsString" if s.is_call => "String",
        "asInt" | "getInt" | "getInteger" | "getAsInt" if s.is_call => "int",
        "asLong" | "getLong" | "getAsLong" if s.is_call => "long",
        "asDouble" | "getDouble" | "getAsDouble" if s.is_call => "double",
        "asBoolean" | "getBoolean" | "getAsBoolean" | "equals" if s.is_call => "boolean",
        _ if !s.args.is_empty() => return None,
        "text"
        | "name"
        | "getName"
        | "toString"
        | "ToString"
        | "getFilename"
        | "getFileName"
        | "getOriginalFilename"
        | "getSubmittedFileName"
            if s.is_call =>
        {
            "String"
        }
        "fileName" | "filename" | "originalFilename" | "submittedFileName" | "FileName"
        | "contentType" | "getContentType" => "String",
        "size" | "getSize" | "length" | "Length" | "ContentLength" | "contentLength" => "long",
        "intValue" | "toInt" | "hashCode" | "getAsInt" if s.is_call => "int",
        "longValue" | "toLong" if s.is_call => "long",
        "doubleValue" | "toDouble" if s.is_call => "double",
        "booleanValue" | "toBoolean" | "isEmpty" | "isPresent" if s.is_call => "boolean",
        _ => return None,
    })
}

fn pairs(args: &Args) -> Val {
    let mut out = Vec::new();
    for (_, v) in args {
        match v {
            Val::List(p) if p.len() == 2 => match (&p[0], &p[1]) {
                (Val::Str(k), v) => out.push((k.clone(), v.clone())),
                _ => return Val::Unknown,
            },
            _ => return Val::Unknown,
        }
    }
    Val::Map(out)
}

/// A call no function of the program answers.
pub(crate) fn call(vm: &Vm<'_>, host: &mut dyn Host, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
    let values = || -> Vec<Val> { c.args.iter().map(|(_, v)| v.clone()).collect() };
    let Some(recv) = c.recv else {
        if let ("getClass" | "GetType", Some(Val::Obj(o))) = (c.name, frame.this.last()) {
            return Some(Val::Type(o.ty.clone()));
        }
        return free(vm, host, frame, c, values());
    };
    if frame.scope.unit.tongue == super::ir::Tongue::CSharp {
        if let Some(v) = super::reflect::call(vm, host, c) {
            return Some(v);
        }
    }
    if let Some(v) = collect::beans(vm, host, c) {
        return Some(v);
    }
    if !matches!(recv, Val::Map(_)) {
        if let Some(v) = super::reflect::annotated(vm, host, c) {
            return Some(v);
        }
    }
    let action = c.last().filter(|v| v.is_fn());
    // Kotlin's scope functions work on anything.
    if frame.scope.unit.tongue == super::ir::Tongue::Kotlin {
        if let Some(block) = action {
            let one = vec![(None, recv.clone())];
            match c.name {
                "let" => return Some(vm.invoke(host, block, one)),
                "also" => {
                    vm.invoke(host, block, one);
                    return Some(recv.clone());
                }
                "apply" => {
                    vm.invoke_on(host, block, recv.clone(), Vec::new());
                    return Some(recv.clone());
                }
                "run" => return Some(vm.invoke_on(host, block, recv.clone(), Vec::new())),
                _ => {}
            }
        }
    }
    match recv {
        Val::Sym(s) if !s.is_call => {
            if let Some(v) = library(&s.name, c, values()) {
                return Some(v);
            }
        }
        // `Uni.createFrom().item(x)`.
        Val::Sym(s) if s.name == "createFrom" => {
            return match c.name {
                "item" => c.arg(0).filter(|v| !v.is_fn()).cloned(),
                "items" | "iterable" => Some(listed(values())),
                "nullItem" | "voidItem" => Some(Val::Null),
                _ => None,
            };
        }
        Val::Type(t) => {
            if let Some(v) = class_call(vm, t, c.name) {
                return Some(v);
            }
        }
        Val::Str(text) => {
            let at = c.str(0).filter(|_| matches!(c.name, "split" | "Split"));
            return match at.filter(|_| !vm.shallow.get()) {
                // Java's takes a pattern: only one that is plain text is known.
                Some(at) if !at.is_empty() && !at.contains(['\\', '|', '.', '[', '*', '+']) => {
                    Some(Val::List(text.split(at).map(Val::str).collect()))
                }
                _ => text_call(text, c),
            };
        }
        Val::Map(map) if !vm.shallow.get() => {
            if let Some(v) = collect::map_call(vm, host, map, c) {
                return Some(v);
            }
            if let Some(v) = super::reflect::annotated(vm, host, c) {
                return Some(v);
            }
            return list_call(vm, host, &collect::pairs_of(map), c);
        }
        Val::List(list) => {
            let entry = matches!(c.name, "getKey" | "getValue") && c.args.is_empty();
            if entry && !vm.shallow.get() {
                return collect::property(recv, c.name);
            }
            return list_call(vm, host, list, c);
        }
        _ => {}
    }
    let ty = vm.type_of(recv);
    if matches!(c.name, "orElseThrow" | "getOrThrow" | "orThrow") {
        if let Some(action) = action {
            host.fork(true);
            let error = vm.invoke(host, action, Vec::new());
            host.thrown(vm, &error, c.line);
            host.branch();
            host.join(false);
        }
        return Some(ty.map_or_else(|| recv.clone(), |t| Val::Typed(unwrap(&t))));
    }
    typed_call(vm, host, &ty?, c)
}

fn free(
    vm: &Vm<'_>,
    host: &mut dyn Host,
    frame: &Frame,
    c: &CallIn<'_>,
    values: Vec<Val>,
) -> Option<Val> {
    Some(match c.name {
        "listOf" | "mutableListOf" | "setOf" | "mutableSetOf" | "arrayOf" | "arrayListOf"
        | "listOfNotNull" | "sequenceOf" | "persistentListOf" | "hashSetOf" | "linkedSetOf" => {
            if values.is_empty() {
                Val::Typed(Type::array(c.types.first().cloned().unwrap_or_default()))
            } else {
                Val::List(values)
            }
        }
        "flowOf" => Val::List(values),
        "emptyList" | "emptySet" | "emptyArray" => {
            Val::Typed(Type::array(c.types.first().cloned().unwrap_or_default()))
        }
        "mapOf" | "mutableMapOf" | "hashMapOf" | "linkedMapOf" => pairs(c.args),
        "buildMap" | "emptyMap" => Val::Typed(Type::of("Map", c.types.to_vec())),
        "lazy"
        | "runBlocking"
        | "coroutineScope"
        | "withContext"
        | "supervisorScope"
        | "async"
        | "synchronized"
        | "transaction"
        | "newSuspendedTransaction"
        | "dbQuery"
        | "runCatching" => {
            let block = c.last().filter(|v| v.is_fn())?;
            vm.invoke(host, block, Vec::new())
        }
        "run" => {
            let block = c.last().filter(|v| v.is_fn())?;
            vm.invoke(host, block, Vec::new())
        }
        "with" => {
            let on = c.arg(0)?.clone();
            vm.invoke_on(host, c.last()?, on, Vec::new())
        }
        "apply" | "also" => {
            let on = frame.this.last()?.clone();
            vm.invoke_on(host, c.last()?, on.clone(), Vec::new());
            on
        }
        "requireNotNull" | "checkNotNull" => c.arg(0)?.clone(),
        _ => return None,
    })
}

/// Several values given one by one or as one list.
fn listed(values: Vec<Val>) -> Val {
    match values.as_slice() {
        [Val::List(list)] => Val::List(list.clone()),
        [Val::Typed(t)] if is_list(t.simple()) => Val::Typed(t.clone()),
        _ => Val::List(values),
    }
}

/// What a class tells of itself.
fn class_call(vm: &Vm<'_>, ty: &Type, name: &str) -> Option<Val> {
    Some(match name {
        "getPackageName" => Val::str(&match vm.prog.class(&ty.name) {
            Some(class) => class.pkg.clone(),
            None => ty.name.rsplit_once('.')?.0.to_owned(),
        }),
        "getSimpleName" => Val::str(ty.simple()),
        "getName" => Val::str(&ty.name),
        _ => return None,
    })
}

/// Static helpers of library classes.
fn library(owner: &str, c: &CallIn<'_>, values: Vec<Val>) -> Option<Val> {
    Some(match (owner, c.name) {
        (
            "List" | "Set" | "Arrays" | "Stream" | "ImmutableList" | "ImmutableSet" | "Lists",
            "of" | "asList" | "copyOf",
        )
        | ("Collections", "singletonList" | "singleton") => match values.as_slice() {
            [Val::List(list)] => Val::List(list.clone()),
            [Val::Typed(t)] if c.name == "copyOf" => Val::Typed(t.clone()),
            _ => Val::List(values),
        },
        ("Map" | "ImmutableMap", "of") => {
            let mut out = Vec::new();
            for pair in values.chunks(2) {
                match pair {
                    [Val::Str(k), v] => out.push((k.clone(), v.clone())),
                    _ => return Some(typed("Map.")),
                }
            }
            Val::Map(out)
        }
        ("Map", "entry") => Val::List(values),
        ("StringUtils" | "Strings", "hasText" | "hasLength" | "isNotBlank" | "isNotEmpty") => {
            match c.arg(0) {
                Some(Val::Str(s)) => Val::Bool(!s.trim().is_empty()),
                _ => typed("boolean"),
            }
        }
        ("Map", "ofEntries") => pairs(c.args),
        ("Collections", "emptyList" | "emptySet") | ("Array" | "Enumerable", "Empty") => {
            Val::Typed(Type::array(c.types.first().cloned().unwrap_or_default()))
        }
        ("String" | "string", "format" | "Format") => format(c.str(0)?, &c.args[1..]),
        ("String", "valueOf") | ("Objects" | "Convert", "toString" | "ToString") => {
            match c.arg(0) {
                Some(Val::Str(s)) => Val::str(s),
                Some(Val::Int(n)) => Val::Str(n.to_string()),
                _ => typed("String"),
            }
        }
        ("string", "Join" | "Concat") => typed("String"),
        ("Integer", "parseInt" | "valueOf") | ("int", "Parse") => typed("int"),
        ("Long", "parseLong" | "valueOf") | ("long", "Parse") => typed("long"),
        ("Double", "parseDouble" | "valueOf") | ("double", "Parse") => typed("double"),
        ("Boolean", "parseBoolean" | "valueOf") | ("bool", "Parse") => typed("boolean"),
        (
            "Flux" | "Multi" | "Observable" | "Flowable",
            "just" | "fromIterable" | "of" | "fromArray",
        ) => listed(values),
        ("Future", "succeededFuture") => c.arg(0).cloned().unwrap_or(Val::Null),
        ("UUID", "fromString" | "randomUUID") | ("Guid", "Parse" | "NewGuid") => typed("UUID"),
        (
            "Mono" | "Uni" | "Optional" | "CompletableFuture" | "Task" | "Single" | "Maybe",
            "just" | "of" | "ofNullable" | "completedFuture" | "FromResult" | "justOrEmpty"
            | "item",
        ) => match c.arg(0)? {
            Val::Null => Val::Null,
            v => v.clone(),
        },
        ("Objects", "requireNonNull") => c.arg(0)?.clone(),
        ("LocalDateTime" | "Instant" | "OffsetDateTime" | "ZonedDateTime" | "LocalDate", "now") => {
            typed(owner)
        }
        ("System", "currentTimeMillis" | "nanoTime") => typed("long"),
        _ => return None,
    })
}

/// `%s` and `{0}` placeholders filled with known values.
fn format(pattern: &str, args: &[(Option<String>, Val)]) -> Val {
    let mut out = pattern.to_owned();
    for (i, (_, v)) in args.iter().enumerate() {
        let text = match v {
            Val::Str(s) => s.clone(),
            Val::Int(n) => n.to_string(),
            _ => return typed("String"),
        };
        let slot = format!("{{{i}}}");
        if out.contains(&slot) {
            out = out.replace(&slot, &text);
        } else if let Some(at) = out.find("%s").or_else(|| out.find("%d")) {
            out.replace_range(at..at + 2, &text);
        }
    }
    Val::Str(out)
}

/// `text.Trim('/')` with the characters to take away; blanks when none are given.
fn trimmed(text: &str, name: &str, args: &Args) -> Option<Val> {
    let mut chars = Vec::new();
    for (_, val) in args {
        for v in val.items() {
            chars.extend(v.as_str()?.chars());
        }
    }
    let goes = |ch: char| match chars.is_empty() {
        true => ch.is_whitespace(),
        false => chars.contains(&ch),
    };
    let lower = name.to_ascii_lowercase();
    Some(Val::str(match lower.as_str() {
        "trimend" => text.trim_end_matches(goes),
        "trimstart" => text.trim_start_matches(goes),
        _ => text.trim_matches(goes),
    }))
}

fn text_call(text: &str, c: &CallIn<'_>) -> Option<Val> {
    Some(match c.name {
        "concat" | "plus" => Val::Str(format!("{text}{}", c.str(0)?)),
        "formatted" | "format" => format(text, c.args),
        "trimIndent" | "strip" => Val::str(text.trim()),
        "trim" | "Trim" | "trimEnd" | "TrimEnd" | "trimStart" | "TrimStart" => {
            trimmed(text, c.name, c.args)?
        }
        "trimMargin" => Val::str(
            &text
                .lines()
                .map(|l| l.trim_start().trim_start_matches('|'))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        "toString" | "ToString" | "intern" | "toByteArray" | "getBytes" => Val::str(text),
        "toLowerCase" | "lowercase" | "ToLower" | "ToLowerInvariant" => {
            Val::Str(text.to_lowercase())
        }
        "toUpperCase" | "uppercase" | "ToUpper" | "ToUpperInvariant" => {
            Val::Str(text.to_uppercase())
        }
        "replace" | "Replace" => Val::Str(text.replace(c.str(0)?, c.str(1)?)),
        "removePrefix" => Val::str(text.strip_prefix(c.str(0)?).unwrap_or(text)),
        "removeSuffix" => Val::str(text.strip_suffix(c.str(0)?).unwrap_or(text)),
        "length" | "indexOf" | "toInt" | "hashCode" => typed("int"),
        "toLong" => typed("long"),
        "startsWith" | "endsWith" | "equals" | "contains" | "StartsWith" | "EndsWith"
        | "Equals" | "Contains"
            if c.args.len() == 1 && c.str(0).is_some() =>
        {
            let part = c.str(0)?;
            Val::Bool(match c.name {
                "startsWith" | "StartsWith" => text.starts_with(part),
                "endsWith" | "EndsWith" => text.ends_with(part),
                "equals" | "Equals" => text == part,
                _ => text.contains(part),
            })
        }
        "isEmpty" | "isBlank" | "equals" | "startsWith" | "endsWith" | "contains"
        | "isNotBlank" => typed("boolean"),
        _ => return None,
    })
}

const SAME: &[&str] = &[
    "stream",
    "toList",
    "toSet",
    "collect",
    "sorted",
    "sortedBy",
    "sortedByDescending",
    "distinct",
    "filter",
    "filterNot",
    "filterNotNull",
    "asSequence",
    "asIterable",
    "toMutableList",
    "parallelStream",
    "limit",
    "skip",
    "take",
    "drop",
    "reversed",
    "asReversed",
    "shuffled",
    "Where",
    "ToList",
    "ToArray",
    "ToListAsync",
    "ToArrayAsync",
    "OrderBy",
    "OrderByDescending",
    "ThenBy",
    "Skip",
    "Take",
    "AsNoTracking",
    "AsQueryable",
    "AsEnumerable",
    "Distinct",
    "Include",
    "ThenInclude",
    "AsReadOnly",
    "Cast",
    "OfType",
    "ToHashSet",
    "ToImmutableArray",
    "ToImmutableList",
    "iterator",
    "onEach",
    "peek",
    "log",
    "doOnNext",
    "doOnError",
    "timeout",
    "subscribeOn",
    "publishOn",
    "toTypedArray",
    "switchIfEmpty",
    "ConfigureAwait",
    "defaultIfEmpty",
    "Reverse",
    "check",
    "allowNullable",
];

const ONE: &[&str] = &[
    "first",
    "last",
    "firstOrNull",
    "lastOrNull",
    "single",
    "singleOrNull",
    "find",
    "findFirst",
    "findAny",
    "max",
    "min",
    "maxBy",
    "minBy",
    "random",
    "First",
    "FirstOrDefault",
    "FirstAsync",
    "FirstOrDefaultAsync",
    "Single",
    "SingleOrDefault",
    "SingleAsync",
    "SingleOrDefaultAsync",
    "Last",
    "LastOrDefault",
    "Find",
    "FindAsync",
    "elementAt",
    "next",
    "getFirst",
    "getLast",
    "getOrNull",
    "Max",
    "Min",
];

/// What a condition says about each item. Only asked while routes are set up: the
/// lists of a handler are examples.
fn tested(vm: &Vm<'_>, host: &mut dyn Host, list: &[Val], c: &CallIn<'_>) -> Option<Val> {
    const TESTS: &[&str] = &[
        "Where",
        "FindAll",
        "filter",
        "filterNot",
        "Any",
        "any",
        "anyMatch",
        "All",
        "all",
        "allMatch",
        "none",
        "First",
        "FirstOrDefault",
        "Single",
        "SingleOrDefault",
        "Find",
        "first",
        "firstOrNull",
        "find",
        "single",
        "singleOrNull",
    ];
    if vm.shallow.get() || !TESTS.contains(&c.name) || c.args.len() != 1 {
        return None;
    }
    let test = c.last().filter(|v| v.is_fn())?;
    let mut said = Vec::new();
    for item in list {
        said.push(match vm.invoke(host, test, vec![(None, item.clone())]) {
            Val::Bool(b) => Some(b),
            _ => None,
        });
    }
    let sure = |all: bool| said.iter().all(|s| *s == Some(all));
    let kept = |out: bool| {
        let rest = list.iter().zip(&said).filter(|(_, s)| **s != Some(out));
        rest.map(|(v, _)| v.clone()).collect::<Vec<Val>>()
    };
    Some(match c.name {
        "Where" | "FindAll" | "filter" => Val::List(kept(false)),
        "filterNot" => Val::List(kept(true)),
        "Any" | "any" | "anyMatch" if said.contains(&Some(true)) => Val::Bool(true),
        "Any" | "any" | "anyMatch" if sure(false) => Val::Bool(false),
        "All" | "all" | "allMatch" if said.contains(&Some(false)) => Val::Bool(false),
        "All" | "all" | "allMatch" if sure(true) => Val::Bool(true),
        "none" if said.contains(&Some(true)) => Val::Bool(false),
        "none" if sure(false) => Val::Bool(true),
        "Any" | "any" | "anyMatch" | "All" | "all" | "allMatch" | "none" => typed("boolean"),
        _ => match said.iter().position(|s| *s != Some(false)) {
            Some(at) if said[at] == Some(true) => list[at].clone(),
            Some(_) => Val::any(kept(false)),
            None => Val::Null,
        },
    })
}

/// Whether a list of types has one.
fn has_type(list: &[Val], wanted: Option<&Val>) -> Option<bool> {
    let name = |v: &Val| match v {
        Val::Type(t) => Some(t.name.clone()),
        _ => None,
    };
    let wanted = name(wanted?)?;
    let all: Option<Vec<String>> = list.iter().map(name).collect();
    Some(all?.contains(&wanted))
}

fn list_call(vm: &Vm<'_>, host: &mut dyn Host, list: &[Val], c: &CallIn<'_>) -> Option<Val> {
    if let Some(v) = tested(vm, host, list, c) {
        return Some(v);
    }
    let action = c.last().filter(|v| v.is_fn() || matches!(v, Val::Sym(_)));
    Some(match c.name {
        "forEach" | "ForEach" | "onEach" | "forEachOrdered" => {
            let action = action?.clone();
            for item in list {
                vm.invoke(host, &action, vec![(None, item.clone())]);
            }
            Val::List(list.to_vec())
        }
        "forEachIndexed" => {
            let action = action?.clone();
            for (i, item) in list.iter().enumerate() {
                let at = Val::Int(i64::try_from(i).unwrap_or(0));
                vm.invoke(host, &action, vec![(None, at), (None, item.clone())]);
            }
            Val::Null
        }
        "map" | "Select" | "mapNotNull" | "flatMap" | "SelectMany" => {
            let action = action?.clone();
            let mut out = Vec::new();
            for item in list {
                match vm.invoke(host, &action, vec![(None, item.clone())]) {
                    Val::List(inner) if c.name.starts_with(['f']) || c.name == "SelectMany" => {
                        out.extend(inner);
                    }
                    v => out.push(v),
                }
            }
            Val::List(out)
        }
        "toMap" => pairs(&list.iter().map(|v| (None, v.clone())).collect()),
        "reduce" | "fold" | "foldRight" | "Aggregate" => {
            let action = action?.clone();
            let mut items = list.iter().cloned();
            let mut at = match c.arg(0) {
                Some(v) if c.args.len() > 1 => v.clone(),
                _ => items.next()?,
            };
            for item in items {
                at = vm.invoke(host, &action, vec![(None, at), (None, item)]);
            }
            at
        }
        "toTypedArray" | "toArray" | "ToArray" | "ToList" => Val::List(list.to_vec()),
        "plus" | "Concat" => {
            let mut out = list.to_vec();
            out.extend(c.arg(0)?.items());
            Val::List(out)
        }
        "get" | "elementAt" => match c.arg(0)? {
            Val::Int(n) => list.get(usize::try_from(*n).ok()?)?.clone(),
            _ => return None,
        },
        "size" | "Count" if c.args.is_empty() && !vm.shallow.get() => {
            Val::Int(i64::try_from(list.len()).ok()?)
        }
        "size" | "count" | "Count" => typed("int"),
        "Contains" | "contains" if has_type(list, c.arg(0)).is_some() => {
            Val::Bool(has_type(list, c.arg(0))?)
        }
        "isEmpty" | "contains" | "Contains" | "any" | "Any" | "all" => typed("boolean"),
        "joinToString" => typed("String"),
        n if SAME.contains(&n) => Val::List(list.to_vec()),
        n if ONE.contains(&n) => Val::any(list.to_vec()),
        _ => return None,
    })
}

/// Calls on a value of which only the type is known.
/// Calls on a text that give another text.
fn gives_text(name: &str) -> bool {
    matches!(
        name,
        "uppercase"
            | "lowercase"
            | "toUpperCase"
            | "toLowerCase"
            | "ToUpper"
            | "ToLower"
            | "ToUpperInvariant"
            | "ToLowerInvariant"
            | "trim"
            | "Trim"
            | "strip"
            | "TrimStart"
            | "TrimEnd"
            | "trimStart"
            | "trimEnd"
            | "replace"
            | "Replace"
            | "replaceAll"
            | "replaceFirst"
            | "substring"
            | "Substring"
            | "substringBefore"
            | "substringAfter"
            | "removePrefix"
            | "removeSuffix"
            | "ifEmpty"
            | "ifBlank"
            | "orEmpty"
            | "repeat"
            | "concat"
            | "plus"
            | "padStart"
            | "padEnd"
            | "PadLeft"
            | "PadRight"
            | "reversed"
            | "take"
            | "drop"
            | "takeLast"
            | "dropLast"
            | "intern"
            | "trimIndent"
            | "trimMargin"
            | "Normalize"
            | "Insert"
            | "Remove"
    )
}

fn typed_call(vm: &Vm<'_>, host: &mut dyn Host, ty: &Type, c: &CallIn<'_>) -> Option<Val> {
    let inner = unwrap(ty);
    let action = c.last().filter(|v| v.is_fn()).cloned();
    let wrapped = is_wrapper(ty.simple());
    match c.name {
        "toString" | "ToString" | "name" => return Some(typed("String")),
        "equals" | "isEmpty" | "isPresent" | "contains" | "Any" | "AnyAsync" | "Contains"
        | "existsById" | "containsKey" => return Some(typed("boolean")),
        "size" | "count" | "Count" | "CountAsync" | "length" => return Some(typed("int")),
        "toInt" => return Some(typed("int")),
        "toLong" => return Some(typed("long")),
        name if matches!(inner.simple(), "String" | "string") && gives_text(name) => {
            return Some(typed("String"));
        }
        _ => {}
    }
    if is_list(inner.simple()) {
        let item = inner.args.last().cloned().unwrap_or_default();
        return Some(match c.name {
            "forEach" | "ForEach" | "onEach" | "forEachOrdered" => {
                for v in vm.loop_items(host, &Val::Typed(inner.clone()), None) {
                    vm.invoke(host, action.as_ref()?, vec![(None, v)]);
                }
                Val::Null
            }
            "map" | "Select" | "mapNotNull" | "flatMap" => {
                let given = vm.instance(host, &item);
                let made = vm.invoke(host, action.as_ref()?, vec![(None, given)]);
                let made = match vm.type_of(&made) {
                    Some(t) if c.name == "flatMap" && is_list(unwrap(&t).simple()) => {
                        unwrap(&t).args.last().cloned()
                    }
                    other => other,
                };
                Val::Typed(Type::array(made.unwrap_or_default()))
            }
            "get" | "removeAt" => Val::Typed(item),
            "collectList" => Val::Typed(inner),
            "groupBy" => Val::Typed(Type::of("Map", vec![Type::plain("String"), inner])),
            n if SAME.contains(&n) => Val::Typed(inner),
            n if ONE.contains(&n) => Val::Typed(item),
            _ => return None,
        });
    }
    if is_map(inner.simple()) {
        return match c.name {
            "get" | "getValue" | "getOrDefault" | "remove" | "put" => {
                Some(Val::Typed(inner.args.last().cloned().unwrap_or_default()))
            }
            "values" => Some(Val::Typed(Type::array(
                inner.args.last().cloned().unwrap_or_default(),
            ))),
            _ => None,
        };
    }
    if wrapped || ty.nullable {
        match c.name {
            "map" | "flatMap" | "thenApply" | "thenCompose" | "transform" | "onItem" | "chain"
            | "fold" | "ContinueWith" => {
                let given = vm.instance(host, &inner);
                return Some(vm.invoke(host, action.as_ref()?, vec![(None, given)]));
            }
            "get" | "orElse" | "orElseThrow" | "orElseGet" | "block" | "await" | "join"
            | "getOrThrow" | "getOrNull" | "GetAwaiter" | "GetResult" | "awaitSingle"
            | "awaitSingleOrNull" | "onErrorResume" | "indefinitely" | "getOrDefault"
            | "getOrElse" => {
                return Some(Val::Typed(inner));
            }
            n if SAME.contains(&n) => return Some(Val::Typed(ty.clone())),
            _ => {}
        }
    }
    repository(vm, &inner, c.name)
}

/// The methods a data repository inherits from its library, by their fixed names.
fn repository(vm: &Vm<'_>, ty: &Type, name: &str) -> Option<Val> {
    let class = vm.prog.class(&ty.name)?;
    let base = vm
        .prog
        .ancestors(class)
        .into_iter()
        .find(|t| t.simple().contains("Repository") && !t.args.is_empty())?;
    let entity = base.args[0].clone();
    Some(match name {
        "findById" | "getById" | "getReferenceById" | "save" | "saveAndFlush" | "update"
        | "findOne" | "findByIdOrNull" => Val::Typed(entity),
        "findAll" | "findAllById" | "saveAll" | "listAll" | "list" => {
            Val::Typed(Type::array(entity))
        }
        "count" => typed("long"),
        "existsById" => typed("boolean"),
        "deleteById" | "delete" | "deleteAll" | "persist" | "flush" => Val::Null,
        _ => return None,
    })
}
