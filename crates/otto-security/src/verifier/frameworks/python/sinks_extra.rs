//! Ecosystem sinks for Python frameworks: outbound HTTP/browser SSRF (CWE-918),
//! remote/async/shell command execution (CWE-78), deserialization & safe parsing exemptions
//! (CWE-502), XML XXE & defused exemptions (CWE-611), LDAP injection (CWE-90), task-queue
//! pickle configuration (CWE-502), and weak cryptographic algorithms/hashes (CWE-327/328).

use super::super::{contains_any, FrameworkSinkHit, SinkArgScope};
use super::sanitizers::is_fixed_host_url_expr;
use super::{
    last_name, Call, CELERY_PICKLE, CMDI, DESER, JWT_BYPASS, LDAPI, SCRIPT, SSRF, WEAK_CRYPTO,
    WEAK_HASH, XXE,
};

// ---------------------------------------------------------------------------------------------
// Outbound HTTP clients & browser automation (SSRF CWE-918 / JS eval CWE-94)
// ---------------------------------------------------------------------------------------------

/// Outbound HTTP clients (CWE-918). Suppresses fixed-host URLs (`"https://api.x/users/" + id`)
/// to avoid augmentation FPs (SSRF has mask 0, so suppression never refutes Stage-1 findings).
fn ssrf_arg_or_kw(c: &Call<'_>, idx: usize, kws: &[&str]) -> Option<FrameworkSinkHit> {
    if c.pos.len() > idx {
        let (raw_key, fixed_key) = match idx {
            0 => ("#0", "#fixed_host_0"),
            1 => ("#1", "#fixed_host_1"),
            _ => ("", ""),
        };
        if !fixed_key.is_empty() && c.kw_raw.contains_key(fixed_key) {
            return None;
        }
        if !raw_key.is_empty()
            && c.kw_raw
                .get(raw_key)
                .is_some_and(|r| is_fixed_host_url_expr(r))
        {
            return None;
        }
        return Some(SSRF.at(SinkArgScope::Index(idx)));
    }
    if c.kw_raw.contains_key("#fixed_host_url")
        || kws
            .iter()
            .any(|k| c.kw_raw.get(*k).is_some_and(|r| is_fixed_host_url_expr(r)))
    {
        return None;
    }
    let v = kws.iter().find_map(|k| c.kw.get(*k))?;
    v.is_tainted_for(SSRF.mask)
        .then(|| SSRF.at(SinkArgScope::Unconditional))
}

/// Outbound HTTP clients (requests, httpx, urllib, urllib3, aiohttp, tornado.httpclient,
/// httplib2, PycURL, Mechanize) and headless browsers (Playwright, Selenium).
pub(super) fn match_ssrf(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    let verb = matches!(
        c.m,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
    );
    let generic = matches!(c.m, "request" | "stream");
    if c.obj.contains("PoolManager") || (c.obj == "http" && c.imported("urllib3")) {
        return matches!(c.m, "request" | "urlopen" | "request_encode_url")
            .then(|| ssrf_arg_or_kw(c, 1, &["url"]))
            .flatten();
    }
    if matches!(c.obj, "requests" | "httpx" | "aiohttp" | "requests.api") || is_http_client_obj(c) {
        if verb {
            return ssrf_arg_or_kw(c, 0, &["url"]);
        }
        if generic {
            return ssrf_arg_or_kw(c, 1, &["url"]);
        }
        return None;
    }
    if c.named("urlopen") {
        return ssrf_arg_or_kw(c, 0, &["url"]);
    }
    if matches!(
        c.func,
        "urllib.request.Request" | "urllib2.Request" | "request.Request"
    ) {
        return ssrf_arg_or_kw(c, 0, &["url"]);
    }
    if matches!(c.m, "HTTPConnection" | "HTTPSConnection")
        && c.contains_any_import(&["http.client", "httplib"])
    {
        return ssrf_arg_or_kw(c, 0, &["host"]);
    }
    match_azure_client(c).or_else(|| match_extra_http_and_browser(c))
}

/// Azure clients send the caller's credential to the URL they are given.
fn match_azure_client(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if !c.imported("azure.") {
        return None;
    }
    const URLS: &[&str] = &[
        "vault_url",
        "account_url",
        "endpoint",
        "file_url",
        "blob_url",
        "container_url",
        "share_url",
        "directory_url",
        "queue_url",
        "table_url",
    ];
    let takes_url = matches!(
        c.m,
        "SecretClient"
            | "KeyClient"
            | "CertificateClient"
            | "BlobServiceClient"
            | "ContainerClient"
            | "BlobClient"
            | "ShareServiceClient"
            | "ShareClient"
            | "ShareFileClient"
            | "QueueServiceClient"
            | "DataLakeServiceClient"
            | "download_blob_from_url"
            | "upload_blob_to_url"
    ) || (c.m.starts_with("from_") && c.m.ends_with("_url"));
    takes_url.then(|| ssrf_arg_or_kw(c, 0, URLS)).flatten()
}

fn match_extra_http_and_browser(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    // tornado.httpclient: `AsyncHTTPClient().fetch(url)`, `HTTPClient().fetch(url)`, `HTTPRequest(url)`.
    if c.m == "fetch"
        && !c.obj.is_empty()
        && (c.obj.contains("HTTPClient") || c.imported("tornado.httpclient"))
    {
        return ssrf_arg_or_kw(c, 0, &["request", "url"]);
    }
    if c.named("HTTPRequest") && c.imported("tornado") {
        return ssrf_arg_or_kw(c, 0, &["url"]);
    }
    // httplib2: `Http().request(uri, method=...)` (uri is positional arg 0).
    if c.m == "request" && !c.obj.is_empty() && (c.obj.contains("Http(") || c.imported("httplib2"))
    {
        return ssrf_arg_or_kw(c, 0, &["uri"]);
    }
    // PycURL: `c.setopt(pycurl.URL, url)` (only URL option is SSRF, never TIMEOUT/etc.).
    if c.m == "setopt"
        && !c.obj.is_empty()
        && (c.imported("pycurl") || c.obj.to_ascii_lowercase().contains("curl"))
    {
        let is_url_opt = c
            .kw_raw
            .get("#0")
            .is_some_and(|r| contains_any(r, &["URL", "CURLOPT_URL"]));
        return is_url_opt.then(|| ssrf_arg_or_kw(c, 1, &[])).flatten();
    }
    // Mechanize: `Browser().open(url)` / `br.open(url)`.
    if c.m == "open" && !c.obj.is_empty() && (c.obj.contains("Browser") || c.imported("mechanize"))
    {
        return ssrf_arg_or_kw(c, 0, &["url_or_request", "url"]);
    }
    // Playwright: `page.goto(url)` SSRF and `page.evaluate(expr)` code injection.
    if !c.obj.is_empty() && c.imported("playwright") {
        if c.m == "goto" {
            return ssrf_arg_or_kw(c, 0, &["url"]);
        }
        if c.m == "evaluate" {
            return c.arg_or_kw(SCRIPT, 0, &["expression"]);
        }
    }
    // Selenium: `driver.get(url)` SSRF and `driver.execute_script(script)` code injection.
    if !c.obj.is_empty() && c.imported("selenium") {
        if c.m == "get" {
            let lower = c.obj.to_ascii_lowercase();
            if contains_any(
                &lower,
                &["driver", "browser", "webdriver", "chrome", "firefox"],
            ) {
                return ssrf_arg_or_kw(c, 0, &["url"]);
            }
        }
        if matches!(c.m, "execute_script" | "execute_async_script") {
            return c.arg_or_kw(SCRIPT, 0, &["script"]);
        }
    }
    None
}

/// `aiohttp.ClientSession()`, `httpx.AsyncClient()`, `requests.Session()` receivers, or a
/// `session` / `client` variable in a module importing an HTTP client library.
fn is_http_client_obj(c: &Call<'_>) -> bool {
    if contains_any(
        c.obj,
        &[
            "ClientSession",
            "AsyncClient",
            "httpx.Client",
            "requests.Session",
            "requests.session",
        ],
    ) {
        return true;
    }
    let lower = c.obj.to_ascii_lowercase();
    // Never treat DB/ORM/web-cookie session objects (`db_session`, `sql_session`, or bare `session`
    // in Flask/Quart/SQLAlchemy/SQLModel/Django/Neo4j modules) as HTTP SSRF clients.
    if lower.starts_with("db_")
        || lower.starts_with("sql_")
        || lower.starts_with("neo4j_")
        || (lower == "session"
            && c.contains_any_import(&[
                "flask",
                "quart",
                "sqlalchemy",
                "sqlmodel",
                "neo4j",
                "django",
            ]))
    {
        return false;
    }
    let named = lower.ends_with("session")
        || matches!(
            lower.as_str(),
            "client" | "http_client" | "async_client" | "httpx_client"
        );
    // A bare `client` in a module that also talks to a datastore or cloud SDK is not unambiguously HTTP.
    if lower == "client"
        && c.contains_any_import(&[
            "redis",
            "aioredis",
            "valkey",
            "pymongo",
            "elasticsearch",
            "opensearch",
            "clickhouse",
            "neo4j",
            "arango",
            "couchbase",
            "boto3",
            "botocore",
            "bigquery",
            "snowflake",
        ])
    {
        return false;
    }
    named && c.contains_any_import(&["requests", "httpx", "aiohttp"])
}

// ---------------------------------------------------------------------------------------------
// Command execution & SSH (CWE-78)
// ---------------------------------------------------------------------------------------------

/// Remote / async / pty / shell command execution (Paramiko, asyncio, Pexpect, Fabric,
/// Invoke, AsyncSSH, Sarge, sh, Plumbum).
pub(super) fn match_cmdi(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.m == "exec_command" && !c.obj.is_empty() {
        return c.arg_or_kw(CMDI, 0, &["command"]);
    }
    if matches!(
        c.func,
        "asyncio.create_subprocess_exec"
            | "create_subprocess_exec"
            | "pexpect.spawn"
            | "pexpect.spawnu"
            | "pexpect.run"
            | "pexpect.runu"
            | "popen_spawn.PopenSpawn"
            | "pexpect.popen_spawn.PopenSpawn"
    ) {
        return c.all_or_kw(CMDI, &["program", "cmd", "command", "args"]);
    }
    if matches!(
        c.func,
        "asyncio.create_subprocess_shell"
            | "create_subprocess_shell"
            | "subprocess.getstatusoutput"
            | "commands.getoutput"
            | "commands.getstatusoutput"
            | "os.popen2"
            | "os.popen3"
            | "os.popen4"
            | "platform.popen"
            | "popen2.popen2"
            | "popen2.popen3"
            | "popen2.popen4"
            | "popen2.Popen3"
            | "popen2.Popen4"
    ) {
        return c.all_or_kw(CMDI, &["cmd", "command"]);
    }
    if c.m == "subprocess_exec" && !c.obj.is_empty() {
        return c.all_or_kw(CMDI, &["program", "cmd", "args"]);
    }
    if c.m == "subprocess_shell" && !c.obj.is_empty() {
        return c.arg_or_kw(CMDI, 1, &["cmd"]);
    }
    match_cmdi_extra(c)
}

fn match_cmdi_extra(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    let non_shell_recv = matches!(c.obj, "subprocess" | "asyncio" | "loop" | "app" | "uvicorn")
        || (c.imported("neo4j") && matches!(c.obj, "session" | "tx"));
    // Fabric (`c.run`, `c.sudo`, `c.local`) and Invoke (`c.run`, `invoke.run`).
    if matches!(c.m, "run" | "sudo" | "local")
        && !c.obj.is_empty()
        && !non_shell_recv
        && c.imported("fabric")
    {
        return c.arg_or_kw(CMDI, 0, &["command"]);
    }
    if c.m == "run" && !c.obj.is_empty() && !non_shell_recv && c.imported("invoke") {
        return c.arg_or_kw(CMDI, 0, &["command"]);
    }
    // AsyncSSH (`conn.run`, `conn.create_process`, `conn.create_session`).
    if matches!(c.m, "run" | "create_process" | "create_session")
        && !c.obj.is_empty()
        && !non_shell_recv
        && c.imported("asyncssh")
    {
        return c.arg_or_kw(CMDI, 0, &["command"]);
    }
    // Sarge (`sarge.run`, `sarge.capture_stdout`, `sarge.Command`, ...).
    if matches!(
        c.func,
        "sarge.run"
            | "sarge.capture_stdout"
            | "sarge.capture_stderr"
            | "sarge.capture_both"
            | "sarge.get_stdout"
            | "sarge.get_stderr"
            | "sarge.get_both"
            | "sarge.Command"
    ) || (c.obj.is_empty()
        && c.imported("sarge")
        && matches!(
            c.m,
            "run"
                | "capture_stdout"
                | "capture_stderr"
                | "capture_both"
                | "get_stdout"
                | "get_stderr"
                | "get_both"
                | "Command"
        ))
    {
        return c.arg_or_kw(CMDI, 0, &["commands", "args"]);
    }
    // `sh` library (`sh.Command`, `sh.sh`, `sh.bash`, `sh.zsh`).
    if c.func == "sh.Command"
        || (c.obj == "sh"
            && c.imported("sh")
            && matches!(c.m, "Command" | "sh" | "bash" | "zsh" | "dash"))
    {
        return c.all_or_kw(CMDI, &["path"]);
    }
    // Plumbum (`plumbum.local.get`, `local.cmd`, `SshMachine().run`, `cmd.run`).
    if c.obj.contains("SshMachine") && matches!(c.m, "run" | "popen") {
        return c.all_or_kw(CMDI, &["args"]);
    }
    if c.imported("plumbum")
        && ((c.obj == "local" && matches!(c.m, "get" | "cmd" | "run" | "popen"))
            || (c.m == "run" && !c.obj.is_empty() && !non_shell_recv))
    {
        return c.all_or_kw(CMDI, &["args"]);
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Deserialization & safe structured parsing (CWE-502)
// ---------------------------------------------------------------------------------------------

/// Unsafe deserializers (CWE-502) with explicit safe-parsing exemptions for `ruamel.yaml`
/// `YAML()` / `YAML(typ='safe')`, `Pydantic`, `cattrs`, and `msgpack`.
pub(super) fn match_deser(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    const DATA_KWS: &[&str] = &[
        "data",
        "file",
        "filename",
        "s",
        "string",
        "stream",
        "filepath_or_buffer",
    ];
    // Explicit safe structured deserialization exemptions: never CWE-502.
    if matches!(
        c.func,
        "msgpack.unpackb" | "msgpack.unpack" | "msgpack.loads"
    ) || c.func == "cattrs.structure"
        || (c.m == "structure" && c.imported("cattrs"))
        || (matches!(c.m, "model_validate_json" | "parse_raw") && c.imported("pydantic"))
    {
        return None;
    }
    // ruamel.yaml: `YAML(typ='unsafe').load` is unsafe; default `YAML().load` / `typ='safe'` is safe.
    if matches!(c.m, "load" | "load_all") && c.obj.contains("YAML") {
        return c
            .obj
            .contains("unsafe")
            .then(|| c.arg_or_kw(DESER, 0, &["stream"]))
            .flatten();
    }
    if matches!(
        c.func,
        "ruamel.yaml.unsafe_load" | "ruamel.yaml.unsafe_load_all"
    ) {
        return c.arg_or_kw(DESER, 0, &["stream"]);
    }
    if matches!(c.func, "ruamel.yaml.load" | "ruamel.yaml.load_all") {
        return match_yaml_load(c);
    }
    match c.func {
        "pickle.loads"
        | "pickle.load"
        | "pickle.Unpickler"
        | "_pickle.loads"
        | "_pickle.load"
        | "cPickle.loads"
        | "cPickle.load"
        | "dill.loads"
        | "dill.load"
        | "cloudpickle.loads"
        | "cloudpickle.load"
        | "marshal.loads"
        | "marshal.load"
        | "jsonpickle.decode"
        | "shelve.open"
        | "joblib.load"
        | "pd.read_pickle"
        | "pandas.read_pickle"
        | "yaml.unsafe_load"
        | "yaml.unsafe_load_all" => c.arg_or_kw(DESER, 0, DATA_KWS),
        "yaml.load" | "yaml.load_all" => {
            // `from ruamel.yaml import YAML; yaml = YAML(); yaml.load(data)` defaults to safe rt.
            let ruamel_yaml_instance = c
                .imports
                .iter()
                .any(|i| i.contains("ruamel") && i.contains("YAML"))
                && !c
                    .imports
                    .iter()
                    .any(|i| i.trim() == "import yaml" || i.starts_with("import yaml "));
            if ruamel_yaml_instance {
                return None;
            }
            match_yaml_load(c)
        }
        "np.load" | "numpy.load" if c.kw_flag("allow_pickle") == Some(true) => {
            c.arg_or_kw(DESER, 0, &["file"])
        }
        "torch.load" if c.kw_flag("weights_only") == Some(false) => c.arg_or_kw(DESER, 0, &["f"]),
        _ => None,
    }
}

fn match_yaml_load(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if let Some(raw) = c.kw_raw.get("Loader") {
        if contains_any(raw, &["SafeLoader", "BaseLoader"]) {
            return None;
        }
        return c.arg_or_kw(DESER, 0, &["stream"]);
    }
    // A positional loader cannot be resolved from evaluated values; stay unmodeled.
    if c.pos.len() >= 2 {
        return None;
    }
    c.arg_or_kw(DESER, 0, &["stream"])
}

// ---------------------------------------------------------------------------------------------
// XML (CWE-611), LDAP (CWE-90), Task Queues (CWE-502), Weak Crypto/Hash (CWE-327/328)
// ---------------------------------------------------------------------------------------------

/// lxml parsers (CWE-611). Stdlib `xml.etree` / `ElementTree`, `defusedxml`, and `xmltodict`
/// never match, and an explicit parser argument is left to the caller's hardened-parser tracking.
pub(super) fn match_xxe(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if !matches!(
        c.m,
        "fromstring" | "parse" | "XML" | "iterparse" | "XMLID" | "fromstringlist"
    ) {
        return None;
    }
    if c.obj.starts_with("xml.")
        || c.obj == "xmltodict"
        || c.obj.starts_with("xmltodict.")
        || contains_any(c.obj, &["ElementTree", "defused", "cElementTree"])
        || c.obj == "ET"
    {
        return None;
    }
    let seg = last_name(c.obj);
    let lxml = c.obj.contains("lxml")
        || (matches!(seg, "etree" | "objectify")
            && c.imports
                .iter()
                .any(|i| i.contains("lxml") && i.contains(seg)));
    if !lxml || c.pos.len() >= 2 || c.kw.contains_key("parser") {
        return None;
    }
    (!c.pos.is_empty()).then(|| XXE.at(SinkArgScope::Index(0)))
}

/// The base is an LDAP name and the filter has its own syntax, so each needs its own escaping.
fn ldap_search(
    c: &Call<'_>,
    filter: usize,
    base: &str,
    filter_kw: &str,
) -> Option<FrameworkSinkHit> {
    use crate::verifier::{eval::AbstractValue, url_safety::LDAP_NAME};
    let escaped = |v: Option<&AbstractValue>| {
        v.is_some_and(|v| !v.is_always_safe() && v.is_provably_safe_for(LDAP_NAME))
    };
    if escaped(c.pos.first()) && c.pos.len() > filter {
        return Some(LDAPI.at(SinkArgScope::Index(filter)));
    }
    if escaped(c.kw.get(base)) || escaped(c.pos.first()) {
        return c
            .kw_tainted(&[filter_kw], LDAPI.mask)
            .then(|| LDAPI.at(SinkArgScope::Unconditional));
    }
    c.first_n_or_kw(LDAPI, filter + 1, &[filter_kw, base])
}

/// python-ldap (`search_s` family: base, scope, filter) and ldap3 (`search`: base, filter).
pub(super) fn match_ldap(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.obj.is_empty() || matches!(c.obj, "re" | "regex") {
        return None;
    }
    match c.m {
        "search_s" | "search_st" | "search_ext_s" | "search_ext" => {
            ldap_search(c, 2, "base", "filterstr")
        }
        "search" => {
            let lower = c.obj.to_ascii_lowercase();
            if !(lower.contains("conn") || lower.contains("ldap")) {
                return None;
            }
            if c.imported("ldap3") {
                ldap_search(c, 1, "search_base", "search_filter")
            } else if c.imported("ldap") {
                ldap_search(c, 2, "base", "filterstr")
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Task queues configured to accept pickle (CWE-502): Celery, Kombu, RQ, Dramatiq.
pub(super) fn match_task_queue_pickle(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if c.imported("celery") || c.imported("kombu") {
        let pickle = [
            "task_serializer",
            "result_serializer",
            "accept_content",
            "serializer",
            "CELERY_TASK_SERIALIZER",
            "CELERY_ACCEPT_CONTENT",
        ]
        .iter()
        .any(|k| c.kw_raw_has(k, "pickle"));
        if pickle {
            return Some(CELERY_PICKLE.at(SinkArgScope::Unconditional));
        }
    }
    if c.imported("rq") && c.kw_raw_has("serializer", "pickle") {
        return Some(CELERY_PICKLE.at(SinkArgScope::Unconditional));
    }
    if c.named("PickleEncoder") && (c.imported("dramatiq") || c.func.contains("dramatiq")) {
        return Some(CELERY_PICKLE.at(SinkArgScope::Unconditional));
    }
    if c.m == "set_encoder"
        && c.imported("dramatiq")
        && c.kw_raw
            .get("#0")
            .is_some_and(|r| r.contains("PickleEncoder"))
    {
        return Some(CELERY_PICKLE.at(SinkArgScope::Unconditional));
    }
    None
}

/// Weak cryptographic hashes (CWE-328) and ciphers/modes (CWE-327) in `PyCryptodome` and
/// `cryptography`. Uses `mask == 0` and `Unconditional` so no dataflow sanitizer can refute it.
pub(super) fn match_crypto(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    let pycryptodome_imp = c.contains_any_import(&["Crypto", "Cryptodome"]);
    // PyCryptodome weak hashes: `MD5.new`, `SHA1.new`, `SHA.new`.
    if c.m == "new" {
        let obj_last = last_name(c.obj);
        let qualified_crypto = c.obj.contains("Crypto.") || c.obj.contains("Cryptodome.");
        if matches!(obj_last, "MD5" | "SHA1" | "SHA") && (qualified_crypto || pycryptodome_imp) {
            return Some(WEAK_HASH.at(SinkArgScope::Unconditional));
        }
        if matches!(
            obj_last,
            "DES" | "DES3" | "ARC4" | "Blowfish" | "PKCS1_v1_5"
        ) && (qualified_crypto || pycryptodome_imp)
        {
            return Some(WEAK_CRYPTO.at(SinkArgScope::Unconditional));
        }
        if obj_last == "AES" && (qualified_crypto || pycryptodome_imp) {
            let ecb = c.kw_raw_has("mode", "mode_ecb")
                || c.kw_raw.get("#1").is_some_and(|r| r.contains("MODE_ECB"));
            if ecb {
                return Some(WEAK_CRYPTO.at(SinkArgScope::Unconditional));
            }
        }
    }
    // `cryptography` weak hashes (`hashes.MD5()`, `hashes.SHA1()`) and ciphers/modes.
    let crypto_imp = c.imported("cryptography");
    let last = last_name(c.func);
    if matches!(last, "MD5" | "SHA1")
        && (c.obj == "hashes" || c.obj.ends_with(".hashes") || (c.obj.is_empty() && crypto_imp))
    {
        return Some(WEAK_HASH.at(SinkArgScope::Unconditional));
    }
    if matches!(last, "TripleDES" | "Blowfish" | "ARC4" | "IDEA")
        && (c.obj == "algorithms"
            || c.obj.ends_with(".algorithms")
            || (c.obj.is_empty() && crypto_imp))
    {
        return Some(WEAK_CRYPTO.at(SinkArgScope::Unconditional));
    }
    if last == "ECB"
        && (c.obj == "modes" || c.obj.ends_with(".modes") || (c.obj.is_empty() && crypto_imp))
    {
        return Some(WEAK_CRYPTO.at(SinkArgScope::Unconditional));
    }
    None
}

/// JWT signature verification bypasses in PyJWT and python-jose (CWE-347):
/// - `jwt.decode(tok, options={"verify_signature": False})`
/// - `jwt.decode(tok, verify=False)` (PyJWT 1.x / python-jose)
/// - `jwt.decode(..., algorithms=["none"])` or `jwt.encode(..., algorithm="none")`
pub(super) fn match_jwt(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    let is_jwt = matches!(c.obj, "jwt" | "pyjwt")
        || c.obj.ends_with(".jwt")
        || (c.obj.is_empty() && c.contains_any_import(&["import jwt", "from jwt", "from jose"]));
    if !is_jwt || !matches!(c.m, "decode" | "encode") {
        return None;
    }
    if c.m == "decode" {
        if c.kw_flag("verify") == Some(false) {
            return Some(JWT_BYPASS.at(SinkArgScope::Unconditional));
        }
        if let Some(opts) = c.kw_raw.get("options") {
            let compact: String = opts
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .collect::<String>()
                .to_ascii_lowercase();
            if compact.contains("'verify_signature':false")
                || compact.contains("\"verify_signature\":false")
            {
                return Some(JWT_BYPASS.at(SinkArgScope::Unconditional));
            }
        }
    }
    for key in ["algorithms", "algorithm"] {
        if let Some(raw) = c.kw_raw.get(key) {
            let lower = raw.to_ascii_lowercase();
            if lower.contains("'none'") || lower.contains("\"none\"") {
                return Some(JWT_BYPASS.at(SinkArgScope::Unconditional));
            }
        }
    }
    None
}
