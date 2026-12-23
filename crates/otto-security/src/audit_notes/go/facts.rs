//! What the code around a finding says about the call there: a script or a host that never changes,
//! a body or a certificate that is checked elsewhere, the name of an uploaded file.

use super::super::{file_mode, Sources, FILE_WORDS, SECRET_WORDS};
use super::markup::{is_text, split_top};
use super::{
    arguments, assigned, fixed, inside_braces, names_any, origin, uses, Function, LIMITED_BODY,
    LIMITED_BY_CALLERS, REQUEST_READS,
};

pub(super) const COMMANDS: [&str; 2] = ["exec.CommandContext(", "exec.Command("];
/// Calls that take an address, with the place of the address among the arguments.
const REQUESTS: [(&str, usize); 6] = [
    ("http.NewRequestWithContext(", 2),
    ("http.NewRequest(", 1),
    ("http.Get(", 0),
    ("http.Head(", 0),
    ("http.PostForm(", 0),
    ("http.Post(", 0),
];

/// `exec.Command(shell, "-c", script, name)`, where the script is always the same text. A shell
/// does not read what follows the script as code.
pub(super) fn runs_fixed_script(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    const FLAGS: [&str; 5] = ["\"-c\"", "\"-lc\"", "\"/c\"", "\"/C\"", "\"-Command\""];
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let raw = function.raw(src, path, line);
    let call = super::statement(&raw, function.at);
    let Some(start) = COMMANDS.iter().find(|start| call.contains(**start)) else {
        return false;
    };
    let args = arguments(&call, start).unwrap_or_default();
    let flag = args.iter().position(|arg| FLAGS.contains(arg));
    let script = flag.and_then(|at| args.get(at + 1).copied());
    script.is_some_and(|script| is_constant(&function, &super::code_only(script), 0))
}

/// Rights that give nothing away: none for other users, a program everyone may start, or a file
/// where nothing in the function names a secret.
pub(super) fn has_ordinary_rights(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let Some(mode) = file_mode(&src.line(path, line)) else {
        return false;
    };
    if mode & 0o007 == 0 || (mode & 0o111 == 0o111 && mode & 0o022 == 0) {
        return true;
    }
    let Some(function) = Function::around(src, path, line).filter(|_| mode & 0o133 == 0) else {
        return false;
    };
    // The settings the program reads are not the file it writes.
    let code = function.code.join("\n").replace("config.", ".");
    let call = src.line(path, line);
    let call = call.split(" //").next().unwrap_or("");
    let texts: Vec<&str> = call.split('"').skip(1).step_by(2).collect();
    !names_any(&code, &[SECRET_WORDS, FILE_WORDS])
        && !names_any(&texts.join("\n"), &[SECRET_WORDS, FILE_WORDS])
}

/// `server := graceful.WithDefaults(&http.Server{`
pub(super) fn wraps_server(line: &str) -> bool {
    let Some((before, _)) = line.split_once("(&http.Server{") else {
        return false;
    };
    let is_named = before.ends_with(|c: char| c.is_alphanumeric() || c == '_');
    is_named && before.contains("= ")
}

/// `tls.TLS_RSA_WITH_AES_128_GCM_SHA256` in a list of cipher suites.
pub(super) fn names_modern_suite(line: &str) -> bool {
    line.contains("tls.TLS_")
        && ["_GCM_", "CHACHA20"].iter().any(|kind| line.contains(kind))
        && !line.contains("InsecureSkipVerify")
}

/// `syscall.ForkExec("/bin/stty", []string{"stty", mode}, …)`, where nothing comes from outside.
pub(super) fn starts_fixed_program(function: &Function) -> bool {
    let call = function.statement(function.at);
    let args = arguments(&call, "syscall.ForkExec(").unwrap_or_default();
    let [program, list, ..] = args.as_slice() else {
        return false;
    };
    let is_changed = |name: &str| {
        let address = format!("&{name}");
        function.code.iter().any(|l| l.contains(&address))
    };
    let list = list.strip_prefix("[]string{");
    list.and_then(|list| list.strip_suffix('}'))
        .is_some_and(|list| {
            let mut parts = split_top(list, ',');
            parts.push(*program);
            parts
                .into_iter()
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .all(|part| is_constant(function, part, 0) && !is_changed(part))
        })
}

/// `os.OpenFile(path, os.O_RDWR, 0777)` opens a file that is there and makes none.
pub(super) fn opens_existing_file(call: &str) -> bool {
    let args = arguments(call, "os.OpenFile(").unwrap_or_default();
    args.get(1).is_some_and(|flags| {
        flags
            .split('|')
            .map(str::trim)
            .all(|flag| flag.starts_with("os.O_") && !flag.contains("CREAT"))
    })
}

/// `c := &http.Cookie{…}` and later `cookies = append(cookies, c)`.
pub(super) fn goes_into_list(function: &Function) -> bool {
    let Some((name, value)) = function.code[function.at].split_once(":=") else {
        return false;
    };
    let added = format!(", {})", name.trim());
    value.contains("http.Cookie{")
        && function
            .code
            .iter()
            .any(|l| l.contains("append(") && l.trim_end().ends_with(&added))
}

/// `stdin.Write(data)`, where `data` is JSON this function made.
pub(super) fn writes_json(function: &Function) -> bool {
    let call = function.statement(function.at);
    let args = arguments(&call, ".Write(").unwrap_or_default();
    let [data] = args.as_slice() else {
        return false;
    };
    let values = assigned(&function.code, data);
    !values.is_empty()
        && values
            .iter()
            .all(|value| value.trim_start().starts_with("json.Marshal"))
}

/// Fixed text, a name of the package, a variable that only holds such values, or a sum of them.
fn is_constant(function: &Function, expr: &str, depth: u8) -> bool {
    split_top(expr.trim(), '+').into_iter().all(|part| {
        if is_text(part) || function.is_package_name(part) {
            return true;
        }
        let values = assigned(&function.code, part);
        depth < 3
            && !values.is_empty()
            && values
                .iter()
                .all(|value| is_constant(function, value, depth + 1))
    })
}

/// Every address the request at the finding may go to, as `lines` write it. Empty when one of them
/// was not found.
fn addresses(function: &Function, lines: &[String]) -> Vec<String> {
    const CLIENT: [&str; 4] = [".Get(", ".Head(", ".PostForm(", ".Post("];
    let at = function.start_of(function.at);
    let code = &lines[..at];
    let address = |request: &str| -> Option<Vec<String>> {
        let named = REQUESTS
            .iter()
            .find_map(|(name, at)| arguments(request, name)?.get(*at).copied());
        let address = named.or_else(|| {
            CLIENT
                .iter()
                .find_map(|name| arguments(request, name)?.first().copied())
        })?;
        let values = assigned(code, address);
        Some(if values.is_empty() {
            vec![address.to_owned()]
        } else {
            values
        })
    };
    let call = super::statement(lines, at);
    let sent = arguments(&call, ".Do(").and_then(|args| args.first().copied());
    let Some(request) = sent else {
        return address(&call).unwrap_or_default();
    };
    let requests = assigned(code, request);
    let found: Option<Vec<Vec<String>>> = requests.iter().map(|r| address(r)).collect();
    found.unwrap_or_default().concat()
}

/// `source.BaseURL + "/product/" + id`, where `source` is an entry of a list in the code.
pub(super) fn has_listed_host(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let found = addresses(&function, &function.code);
    !found.is_empty()
        && found.iter().all(|address| {
            let parts = split_top(address.trim(), '+');
            let ends_host = parts.get(1).is_some_and(|next| next.starts_with("\"/"));
            ends_host && fixed::is_listed(src, path, &function, parts[0])
        })
}

/// `client.Do(req)` or `http.Get(address)`, where the address always starts with the same host.
pub(super) fn has_fixed_host(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let raw = function.raw(src, path, line);
    let starts_fixed = |value: &String| {
        let value = value.trim();
        let text = value.strip_prefix("fmt.Sprintf(").unwrap_or(value);
        ["\"https://", "\"http://"]
            .iter()
            .find_map(|scheme| text.strip_prefix(scheme))
            .and_then(|rest| rest.split('"').next())
            .and_then(|text| text.split_once('/'))
            .is_some_and(|(host, _)| !host.is_empty() && !host.contains(['%', '@']))
    };
    // `req.URL.Host = host`
    if raw[..=function.at]
        .iter()
        .any(|l| l.contains(".Host = ") || l.contains(".URL = "))
    {
        return false;
    }
    let found = addresses(&function, &raw);
    !found.is_empty() && found.iter().all(starts_fixed)
}

/// The path at the finding holds the name of an uploaded file and nothing else from the request.
/// Go's form parser cuts that name down to its last part.
pub(super) fn names_upload(function: &Function) -> bool {
    let call = function.statement(function.at);
    let from = origin(&function.code[..=function.at], &call);
    let other = [".Query", ".GetString(", ".Input", "Param", ".FormValue"];
    let is_upload = ["FormFile(", ".GetFile("]
        .iter()
        .any(|read| from.contains(read));
    let is_given = |(_, name): &(usize, &str)| {
        function
            .parameter_type(name)
            .is_some_and(|ty| ty.contains("string"))
    };
    is_upload
        && from.contains(".Filename")
        && !REQUEST_READS.iter().any(|read| from.contains(read))
        && !other.iter().any(|read| from.contains(read))
        && !names_any(&from, &[&["unescape", "decode", "removeall"]])
        && !super::names(&from).iter().any(is_given)
}

/// The fields of the `tls.Config{…}` that sets `InsecureSkipVerify` at the finding.
fn config_fields(function: &Function) -> Option<String> {
    let code = &function.code;
    if !code[function.at].contains("InsecureSkipVerify") {
        return None;
    }
    let start = code[..=function.at]
        .iter()
        .rposition(|l| l.contains("tls.Config{"))?;
    let text = code[start..].join("\n");
    let (_, rest) = text.split_once("tls.Config{")?;
    let fields = inside_braces(rest);
    let is_here = function.at - start <= fields.matches('\n').count();
    is_here.then(|| fields.to_owned())
}

/// The config at the finding shows a certificate that this file makes itself, and the file sends no
/// requests. That is the side of a server, which never looks at `InsecureSkipVerify`.
pub(super) fn is_server_config(src: &mut Sources<'_>, path: &str, function: &Function) -> bool {
    const CLIENT: [&str; 4] = [
        "TLSClientConfig",
        "tls.Dial",
        "http.Transport",
        "http.Client",
    ];
    let Some(fields) = config_fields(function) else {
        return false;
    };
    let shows_own = fields.contains("Certificates:") || fields.contains("GetCertificate:");
    let checks_other = fields.contains("RootCAs:") || fields.contains("ServerName:");
    let lines = src.lines(path);
    let mentions = |words: &[&str]| lines.iter().any(|l| words.iter().any(|w| l.contains(w)));
    shows_own
        && !checks_other
        && !names_any(function.name(), &[&["client"]])
        && mentions(&["x509.CreateCertificate("])
        && !mentions(&CLIENT)
}

/// The `tls.Config{…}` at the finding has its own check of the certificate, which can say no.
pub(super) fn checks_certificate(function: &Function) -> bool {
    let Some(fields) = config_fields(function) else {
        return false;
    };
    let can_refuse = |field: &str| {
        let Some((_, value)) = fields.split_once(field) else {
            return false;
        };
        let value = value.trim_start();
        if !value.starts_with("func(") {
            return !value.starts_with("nil");
        }
        let body = value
            .split_once('{')
            .map_or("", |(_, body)| inside_braces(body));
        body.match_indices("return ")
            .any(|(at, word)| !body[at + word.len()..].trim_start().starts_with("nil"))
    };
    can_refuse("VerifyConnection:") || can_refuse("VerifyPeerCertificate:")
}

/// Why the body has a limit when it is read here: this function sets one before, or every function
/// of the file that calls this one does.
pub(super) fn body_limit(
    src: &mut Sources<'_>,
    path: &str,
    function: &Function,
) -> Option<&'static str> {
    const LIMIT: &str = "http.MaxBytesReader(";
    let is_set = |l: &String| l.contains(LIMIT);
    if function.code[..function.at].iter().any(is_set) {
        return Some(LIMITED_BODY);
    }
    let name = function.name();
    // Another package can call an exported function.
    if !name.starts_with(|c: char| c.is_lowercase()) {
        return None;
    }
    let call = format!("{name}(");
    let (mut limited, mut called) = (false, false);
    for line in src.lines(path) {
        if line.starts_with("func ") {
            limited = false;
            continue;
        }
        let code = line.split("//").next().unwrap_or("");
        limited |= code.contains(LIMIT);
        // Also `s.name`, as a call or as a handler.
        if code.contains(name) && uses(&code.replace('.', " "), name) {
            if !limited || !code.contains(&call) {
                return None;
            }
            called = true;
        }
    }
    called.then_some(LIMITED_BY_CALLERS)
}
