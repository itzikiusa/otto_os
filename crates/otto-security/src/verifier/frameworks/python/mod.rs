//! Python framework catalog for the Stage-2 static verifier (pure, deterministic, zero I/O).
//!
//! Covers 150 genuine Python web, ASGI/WSGI, RPC, GraphQL, UI, ORM, SQL/analytics driver,
//! NoSQL/graph/search, cloud, task-queue, template, HTTP-client, browser-automation, shell/SSH,
//! deserialization, XML, LDAP, cryptography, and CWE-typed sanitizer libraries.
//!
//! Soundness rules:
//! - Process configuration (`os.environ`, `os.getenv`, `sys.argv`, Django `settings`) is never a
//!   taint source.
//! - Parameterized SQL/NoSQL APIs check only the query template, never the bound parameters.
//! - Auto-escaping template renderers and JSON / plain-text / redirect response builders are
//!   safe for XSS (`is_py_safe_response_call`); Django middleware `self.get_response(request)`
//!   is a pass-through and never a reflected-XSS sink.
//! - Sanitizers carry an exact CWE mask: an HTML escaper never refutes SQLi, CMDi, or path
//!   traversal, and bare sanitizer names require a verified library import.
//! - CWE-918 (SSRF), CWE-943 (NoSQL/query injection), and CWE-327/328 (weak crypto/hash) keep
//!   `mask == 0` so no dataflow sanitizer can refute them.
//! - Ambiguous or unmodeled calls return `None` so the caller keeps its conservative default.

mod sanitizers;
mod sinks_data;
mod sinks_extra;
mod sinks_web;
mod sources;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use super::super::eval::{
    AbstractValue, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_DESER, CWE_MASK_LDAPI, CWE_MASK_PATH,
    CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use super::{FrameworkSinkHit, SinkArgScope};

pub(crate) use sanitizers::{
    is_fixed_host_url_expr, is_py_safe_response_call, py_framework_sanitizer_mask,
};
pub(crate) use sources::{
    has_only_fixed_routes, is_py_annotated_source_param, is_py_framework_source_attr,
    is_py_framework_source_call, is_py_route_decorator, route_param_value,
};

/// Every genuine Python framework or library modeled in this catalog.
/// Each entry corresponds to active source, sink, safe-exemption, or CWE-typed sanitizer logic.
#[allow(dead_code)]
pub(crate) const CATALOG_FRAMEWORKS: &[&str] = &[
    // Web, ASGI/WSGI, RPC, GraphQL, UI & Serverless (41)
    "Django",
    "Flask",
    "Werkzeug",
    "FastAPI",
    "Django REST Framework",
    "Starlette",
    "Tornado",
    "aiohttp",
    "Quart",
    "Sanic",
    "Bottle",
    "Pyramid",
    "Falcon",
    "CherryPy",
    "Litestar",
    "Hug",
    "Connexion",
    "webapp2",
    "Django Ninja",
    "BlackSheep",
    "Robyn",
    "Starlite",
    "Masonite",
    "Responder",
    "Vibora",
    "Web2py",
    "py4web",
    "TurboGears",
    "Pylons",
    "Twisted Web",
    "gRPC Python",
    "Strawberry GraphQL",
    "Ariadne",
    "Graphene",
    "Nameko",
    "AWS Chalice",
    "Gradio",
    "Streamlit",
    "Plotly Dash",
    "NiceGUI",
    "Reflex",
    // SQL ORMs, Drivers & Analytics (37)
    "SQLAlchemy",
    "SQLModel",
    "Django ORM",
    "Peewee",
    "Tortoise ORM",
    "PonyORM",
    "Piccolo ORM",
    "Orator",
    "Masonite ORM",
    "SQLObject",
    "Records",
    "Dataset",
    "psycopg",
    "PyMySQL",
    "MySQLdb",
    "mysql-connector-python",
    "sqlite3",
    "aiosqlite",
    "aiomysql",
    "asyncmy",
    "asyncpg",
    "aiopg",
    "pyodbc",
    "pymssql",
    "oracledb",
    "cx_Oracle",
    "encode/databases",
    "Cassandra Python Driver",
    "ClickHouse",
    "pandas",
    "DuckDB",
    "Polars",
    "PySpark",
    "Snowflake Connector",
    "Google BigQuery",
    "Trino",
    "PyHive",
    // NoSQL, Graph, Search, Cloud, Cache & Task Queues (18)
    "PyMongo",
    "Motor",
    "MongoEngine",
    "Beanie",
    "ODMantic",
    "Neo4j Python Driver",
    "python-arango",
    "Couchbase",
    "boto3",
    "redis-py",
    "aioredis",
    "valkey-py",
    "Elasticsearch",
    "OpenSearch",
    "Celery",
    "Kombu",
    "RQ",
    "Dramatiq",
    // Template Engines (8)
    "Jinja2",
    "Mako",
    "Chameleon",
    "Genshi",
    "Cheetah3",
    "Airspeed",
    "Pystache",
    "Chevron",
    // HTTP Clients & Browser Automation (9)
    "requests",
    "httpx",
    "urllib",
    "urllib3",
    "PycURL",
    "httplib2",
    "Mechanize",
    "Playwright",
    "Selenium",
    // Command Execution & SSH (9)
    "Paramiko",
    "asyncio subprocess",
    "Pexpect",
    "Fabric",
    "Invoke",
    "Plumbum",
    "sh",
    "Sarge",
    "AsyncSSH",
    // Deserialization & Safe Parsing (14)
    "pickle",
    "dill",
    "cloudpickle",
    "marshal",
    "shelve",
    "jsonpickle",
    "joblib",
    "PyYAML",
    "ruamel.yaml",
    "NumPy",
    "PyTorch",
    "Pydantic",
    "cattrs",
    "msgpack",
    // XML, LDAP, Files, Crypto & Sanitizers (14)
    "lxml",
    "defusedxml",
    "xmltodict",
    "python-ldap",
    "ldap3",
    "aiofiles",
    "PyCryptodome",
    "cryptography",
    "Bleach",
    "nh3",
    "shlex",
    "pathvalidate",
    "MarkupSafe",
    "html",
];

/// CWE-918 has no dedicated sanitizer bit (`cwe_to_mask("CWE-918") == 0`): any taint reaches the
/// sink, and a zero mask never lets `all_sink_args_on_line_safe` refute a finding.
pub(super) const CWE_MASK_SSRF: u32 = 0;
/// CWE-943 (NoSQL / query-language injection) likewise has no sanitizer bit.
pub(super) const CWE_MASK_NOSQL: u32 = 0;
/// CWE-327 / CWE-328 (weak crypto / weak hash) are static findings and never have a sanitizer bit.
pub(super) const CWE_MASK_CRYPTO: u32 = 0;

/// Static description of a sink category; `at` binds the checked-argument scope.
#[derive(Clone, Copy)]
pub(super) struct Sink {
    pub(super) cwe: &'static str,
    pub(super) mask: u32,
    pub(super) rule_id: &'static str,
    pub(super) message: &'static str,
}

impl Sink {
    pub(super) const fn at(self, scope: SinkArgScope) -> FrameworkSinkHit {
        FrameworkSinkHit {
            cwe: self.cwe,
            mask: self.mask,
            rule_id: self.rule_id,
            message: self.message,
            scope,
        }
    }
}

pub(super) const SQLI: Sink = Sink {
    cwe: "CWE-89",
    mask: CWE_MASK_SQLI,
    rule_id: "otto.verifier.python.sql-injection",
    message: "Tainted SQL text reaches a framework/ORM raw query API.",
};
pub(super) const XSS: Sink = Sink {
    cwe: "CWE-79",
    mask: CWE_MASK_XSS,
    rule_id: "otto.verifier.python.reflected-xss",
    message: "Tainted content reaches an unescaped HTML response or safe-string marker.",
};
pub(super) const SSTI: Sink = Sink {
    cwe: "CWE-94",
    mask: CWE_MASK_CODE,
    rule_id: "otto.verifier.python.template-injection",
    message: "Tainted input is compiled as a server-side template (SSTI).",
};
pub(super) const REDIRECT: Sink = Sink {
    cwe: "CWE-601",
    mask: CWE_MASK_REDIRECT,
    rule_id: "otto.verifier.python.open-redirect",
    message: "Tainted URL reaches a framework HTTP redirect.",
};
pub(super) const PATH: Sink = Sink {
    cwe: "CWE-22",
    mask: CWE_MASK_PATH,
    rule_id: "otto.verifier.python.path-traversal",
    message: "Tainted path reaches a framework file-serving API.",
};
pub(super) const SSRF: Sink = Sink {
    cwe: "CWE-918",
    mask: CWE_MASK_SSRF,
    rule_id: "otto.verifier.python.ssrf",
    message: "Tainted URL reaches an outbound HTTP client request.",
};
pub(super) const CMDI: Sink = Sink {
    cwe: "CWE-78",
    mask: CWE_MASK_CMDI,
    rule_id: "otto.verifier.python.command-injection",
    message: "Tainted command reaches a shell/remote command execution API.",
};
pub(super) const DESER: Sink = Sink {
    cwe: "CWE-502",
    mask: CWE_MASK_DESER,
    rule_id: "otto.verifier.python.unsafe-deserialization",
    message: "Untrusted data reaches an unsafe deserializer.",
};
pub(super) const XXE: Sink = Sink {
    cwe: "CWE-611",
    mask: CWE_MASK_XXE,
    rule_id: "otto.verifier.python.xxe",
    message: "Untrusted XML reaches an lxml parser with default entity handling.",
};
pub(super) const NOSQL: Sink = Sink {
    cwe: "CWE-943",
    mask: CWE_MASK_NOSQL,
    rule_id: "otto.verifier.python.nosql-injection",
    message:
        "Tainted input reaches a NoSQL/graph/search query or raw command (Cypher, AQL, N1QL, PartiQL, Lucene, Redis).",
};
pub(super) const MONGO_JS: Sink = Sink {
    cwe: "CWE-943",
    mask: CWE_MASK_NOSQL,
    rule_id: "otto.verifier.python.nosql-js-injection",
    message: "Tainted input reaches MongoDB server-side JavaScript ($where / $function / Code).",
};
pub(super) const SCRIPT: Sink = Sink {
    cwe: "CWE-94",
    mask: CWE_MASK_CODE,
    rule_id: "otto.verifier.python.code-injection",
    message: "Tainted script reaches a Lua, browser, or search-engine script evaluator.",
};
pub(super) const PONY_CODE: Sink = Sink {
    cwe: "CWE-94",
    mask: CWE_MASK_CODE,
    rule_id: "otto.verifier.python.code-injection",
    message: "Tainted string query is compiled as Python source by PonyORM.",
};
pub(super) const CELERY_PICKLE: Sink = Sink {
    cwe: "CWE-502",
    mask: CWE_MASK_DESER,
    rule_id: "otto.verifier.python.unsafe-deserialization",
    message: "Task queue (Celery/Kombu/RQ/Dramatiq) is configured to accept pickle serialization.",
};
pub(super) const LDAPI: Sink = Sink {
    cwe: "CWE-90",
    mask: CWE_MASK_LDAPI,
    rule_id: "otto.verifier.python.ldap-injection",
    message: "Tainted filter reaches an LDAP directory search.",
};
pub(super) const WEAK_CRYPTO: Sink = Sink {
    cwe: "CWE-327",
    mask: CWE_MASK_CRYPTO,
    rule_id: "otto.verifier.python.weak-cipher",
    message: "Weak or broken cryptographic cipher/mode (DES/3DES/RC4/Blowfish/IDEA/ECB/PKCS1v1.5).",
};
pub(super) const WEAK_HASH: Sink = Sink {
    cwe: "CWE-328",
    mask: CWE_MASK_CRYPTO,
    rule_id: "otto.verifier.python.weak-hash",
    message: "Weak cryptographic hash algorithm (MD5/SHA-1) used.",
};
pub(super) const JWT_BYPASS: Sink = Sink {
    cwe: "CWE-347",
    mask: CWE_MASK_CRYPTO,
    rule_id: "otto.verifier.python.jwt-signature-bypass",
    message: "JWT signature verification is disabled or permits the insecure 'none' algorithm.",
};

// ---------------------------------------------------------------------------------------------
// Shared text & call helpers
// ---------------------------------------------------------------------------------------------

/// `func == name` or `func` ends with `.name` (so `flask.redirect` matches `redirect`, while
/// `my_redirect` does not).
pub(super) fn ends_with_name(func: &str, name: &str) -> bool {
    if func == name {
        return true;
    }
    func.len() > name.len()
        && func.ends_with(name)
        && func.as_bytes()[func.len() - name.len() - 1] == b'.'
}

/// Last dotted segment of a callee (`django.shortcuts.redirect` -> `redirect`).
pub(super) fn last_name(func: &str) -> &str {
    func.rsplit('.').next().unwrap_or(func)
}

pub(super) fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Byte offsets just past every whole-word occurrence of `word` in `hay` (a dotted prefix such as
/// `fastapi.Query` still counts, `BigQuery` does not).
pub(super) fn word_ends(hay: &str, word: &str) -> Vec<usize> {
    let bytes = hay.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(off) = hay[from..].find(word) {
        let start = from + off;
        let end = start + word.len();
        let left_ok = start == 0 || !is_ident_byte(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if left_ok && right_ok {
            out.push(end);
        }
        from = end;
    }
    out
}

/// One call site, as seen by the sink matchers.
pub(super) struct Call<'a> {
    pub(super) func: &'a str,
    pub(super) obj: &'a str,
    pub(super) m: &'a str,
    pub(super) pos: &'a [AbstractValue],
    pub(super) kw: &'a HashMap<String, AbstractValue>,
    pub(super) kw_raw: &'a HashMap<String, String>,
    pub(super) imports: &'a HashSet<String>,
}

impl Call<'_> {
    pub(super) fn named(&self, name: &str) -> bool {
        ends_with_name(self.func, name)
    }

    pub(super) fn imported(&self, needle: &str) -> bool {
        self.imports.iter().any(|i| i.contains(needle))
    }

    pub(super) fn contains_any_import(&self, needles: &[&str]) -> bool {
        needles.iter().any(|n| self.imported(n))
    }

    pub(super) fn kw_raw_has(&self, key: &str, needle_lower: &str) -> bool {
        self.kw_raw
            .get(key)
            .is_some_and(|r| r.to_ascii_lowercase().contains(needle_lower))
    }

    pub(super) fn kw_tainted(&self, keys: &[&str], mask: u32) -> bool {
        keys.iter()
            .any(|k| self.kw.get(*k).is_some_and(|v| v.is_tainted_for(mask)))
    }

    /// `true` / `false` keyword flag from either the evaluated value or the raw source text.
    pub(super) fn kw_flag(&self, key: &str) -> Option<bool> {
        if let Some(AbstractValue::ConstBool(b)) = self.kw.get(key) {
            return Some(*b);
        }
        match self.kw_raw.get(key).map(|s| s.trim()) {
            Some("True") => Some(true),
            Some("False") => Some(false),
            _ => None,
        }
    }

    /// Checks positional `idx`; otherwise the first present keyword alias in `kws`. A tainted
    /// keyword-only payload fires `Unconditional` (positional scopes cannot address keywords),
    /// and an untainted one yields `None` (nothing recordable, so nothing is refuted either).
    pub(super) fn arg_or_kw(
        &self,
        sink: Sink,
        idx: usize,
        kws: &[&str],
    ) -> Option<FrameworkSinkHit> {
        if self.pos.len() > idx {
            return Some(sink.at(SinkArgScope::Index(idx)));
        }
        let v = kws.iter().find_map(|k| self.kw.get(*k))?;
        v.is_tainted_for(sink.mask)
            .then(|| sink.at(SinkArgScope::Unconditional))
    }

    /// Same as `arg_or_kw` for multi-argument scopes (LDAP base + filter).
    ///
    /// Never refutes based solely on positional arguments when a relevant keyword argument (e.g.
    /// `search_filter=unknown`) is present and not provably safe.
    pub(super) fn first_n_or_kw(
        &self,
        sink: Sink,
        n: usize,
        kws: &[&str],
    ) -> Option<FrameworkSinkHit> {
        if self.kw_tainted(kws, sink.mask) {
            return Some(sink.at(SinkArgScope::Unconditional));
        }
        if kws.iter().any(|k| {
            self.kw
                .get(*k)
                .is_some_and(|v| !v.is_provably_safe_for(sink.mask))
        }) {
            return None;
        }
        (!self.pos.is_empty()).then(|| sink.at(SinkArgScope::FirstN(n)))
    }

    /// Checks ALL positional arguments plus any keyword aliases in `kws`.
    pub(super) fn all_or_kw(&self, sink: Sink, kws: &[&str]) -> Option<FrameworkSinkHit> {
        if self.kw_tainted(kws, sink.mask) {
            return Some(sink.at(SinkArgScope::Unconditional));
        }
        if kws.iter().any(|k| {
            self.kw
                .get(*k)
                .is_some_and(|v| !v.is_provably_safe_for(sink.mask))
        }) {
            return None;
        }
        (!self.pos.is_empty()).then(|| sink.at(SinkArgScope::All))
    }
}

/// Matches a modeled framework/library security sink and returns its CWE metadata plus the exact
/// argument scope to check. `None` means "not a modeled framework sink" (never "safe").
pub(crate) fn match_py_framework_sink(
    func_txt: &str,
    obj_txt: &str,
    mname: &str,
    pos_args: &[AbstractValue],
    kw_args: &HashMap<String, AbstractValue>,
    kw_raw: &HashMap<String, String>,
    imports: &HashSet<String>,
) -> Option<FrameworkSinkHit> {
    let c = Call {
        func: func_txt,
        obj: obj_txt,
        m: mname,
        pos: pos_args,
        kw: kw_args,
        kw_raw,
        imports,
    };
    sinks_data::match_sqli(&c)
        .or_else(|| sinks_web::match_ssti(&c))
        .or_else(|| sinks_web::match_xss(&c))
        .or_else(|| sinks_web::match_redirect(&c))
        .or_else(|| sinks_web::match_path(&c))
        .or_else(|| sinks_extra::match_ssrf(&c))
        .or_else(|| sinks_extra::match_cmdi(&c))
        .or_else(|| sinks_extra::match_deser(&c))
        .or_else(|| sinks_extra::match_xxe(&c))
        .or_else(|| sinks_data::match_nosql(&c))
        .or_else(|| sinks_data::match_redis(&c))
        .or_else(|| sinks_data::match_search_engine(&c))
        .or_else(|| sinks_extra::match_ldap(&c))
        .or_else(|| sinks_extra::match_task_queue_pickle(&c))
        .or_else(|| sinks_extra::match_crypto(&c))
        .or_else(|| sinks_extra::match_jwt(&c))
}

/// Fast prefilter: true when `src` may contain any modeled framework sink.
pub(crate) fn might_contain_py_framework_sink(src: &str) -> bool {
    const TOKENS: &[&str] = &[
        // SQL ORMs, drivers & analytics
        "execute",
        "text(",
        "literal_column",
        "RawSQL",
        ".raw(",
        ".extra(",
        "read_sql",
        "read_database",
        ".sql(",
        "executesql",
        "fetch",
        "SQL(",
        "execute_values",
        "execute_batch",
        "mogrify",
        "copy_expert",
        "callproc",
        "cmd_query",
        "_by_sql",
        "select(",
        "select_one(",
        ".statement(",
        "affecting_statement",
        "unprepared(",
        "queryAll(",
        "queryOne(",
        "bulk_query(",
        ".exec(",
        ".query(",
        "query_and_wait",
        ".command(",
        "query_df",
        "DDL(",
        "SimpleStatement",
        // NoSQL, graph, search, cloud, cache & queues
        "$where",
        "$function",
        "$accumulator",
        ".where(",
        "exec_js",
        "Code(",
        "__raw__",
        "neo4j",
        "arango",
        "couchbase",
        "execute_statement",
        "download_file",
        "upload_file",
        "get_object",
        "redis",
        "aioredis",
        "valkey",
        ".eval(",
        "register_script",
        "elasticsearch",
        "opensearch",
        "beanie",
        "odmantic",
        "serializer",
        "accept_content",
        "PickleEncoder",
        // Web, templates, UI, redirects & path
        "HttpResponse",
        "HtmlResponse",
        "mark_safe",
        "format_html",
        "SafeString",
        "Markup",
        "make_response",
        "Response(",
        "render_template_string",
        "Template",
        "from_string",
        "template(",
        "pystache",
        "chevron",
        "Cheetah",
        "airspeed",
        "XML(",
        "redirect",
        "Redirect",
        "redirectTo",
        "redirect_to",
        "moved_permanently",
        "see_other",
        "temporary_redirect",
        "permanent_redirect",
        "HTTPFound",
        "HTTPMoved",
        "HTTPSeeOther",
        "send_file",
        "send_from_directory",
        "static_file",
        "serve_file",
        "serve_html",
        ".download(",
        "static.File",
        "file(",
        "File(",
        "aiofiles",
        "html(",
        ".HTML(",
        "unsafe_allow_html",
        "st.html",
        "streamlit.html",
        "components.v1.html",
        "components.html",
        "DangerouslySetInnerHTML",
        "dangerously_allow_html",
        "ui.html",
        "add_head_html",
        "add_body_html",
        "run_javascript",
        "navigate.to",
        "rx.html",
        "reflex.html",
        "call_script",
        "self.write",
        "self.finish",
        "request.write",
        // HTTP clients & browser automation
        "requests",
        "httpx",
        "urlopen",
        "azure.",
        "HTTPConnection",
        "HTTPSConnection",
        "elementpath",
        "XPath",
        "xpathEval",
        "urllib",
        "aiohttp",
        "ClientSession",
        "PoolManager",
        "HTTPClient",
        "HTTPRequest",
        "pycurl",
        "setopt(",
        "httplib2",
        "mechanize",
        "playwright",
        "selenium",
        ".goto(",
        "set_content(",
        "execute_script(",
        // Command execution & SSH
        "exec_command",
        "create_subprocess",
        "subprocess_shell",
        "pexpect",
        "fabric",
        "invoke",
        "asyncssh",
        "sarge",
        "capture_stdout(",
        "plumbum",
        "sh.Command",
        "sh.bash",
        "sh.sh(",
        "getstatusoutput",
        "getoutput",
        // Deserialization, XML, LDAP, TLS & weak crypto
        "pickle",
        "cPickle",
        "cloudpickle",
        "dill.",
        "marshal",
        "shelve",
        "jsonpickle",
        "joblib",
        "yaml.",
        "ruamel",
        "YAML(",
        "np.load",
        "numpy.load",
        "torch.load",
        "lxml",
        "ldap",
        "verify=",
        "_create_unverified_context",
        "CERT_NONE",
        "ssl=False",
        "hashlib",
        "MD5",
        "SHA1",
        "SHA.new",
        "DES.new",
        "DES3",
        "ARC4",
        "Blowfish",
        "PKCS1_v1_5",
        "MODE_ECB",
        "TripleDES",
        "algorithms.IDEA",
        "modes.ECB",
        "jwt.decode",
        "jwt.encode",
        "verify_signature",
    ];
    static AC: std::sync::OnceLock<aho_corasick::AhoCorasick> = std::sync::OnceLock::new();
    AC.get_or_init(|| super::build_ac(TOKENS)).is_match(src)
}
