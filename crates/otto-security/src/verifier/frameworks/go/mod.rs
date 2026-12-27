//! Go framework knowledge catalog for the Stage-2 polyglot verifier.
//!
//! Covers 105+ distinct Go stdlib packages and ecosystem frameworks/libraries across web servers,
//! routers, RPC/GraphQL, template engines, SQL ORMs/drivers, NoSQL/graph/search stores, HTTP
//! clients/crawlers, scripting engines, filesystem/archives, weak crypto, and CWE-typed
//! sanitizers.
//!
//! Inputs are call/selector source texts as produced by tree-sitter-go (`func_txt` is the
//! callee text such as `db.Model(&User{}).Where`, `mname` its final selector, `args_txt` the
//! source text of each positional argument). Everything is pure string inspection: zero regex,
//! zero I/O, zero AI. `os.Getenv` / `os.Args` / flags are NEVER attacker-tainted sources here.

mod binding;
mod data;
mod sanitizers;
mod sources;
mod system;
mod web;

#[cfg(test)]
mod tests;

use crate::verifier::eval::{
    CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XPATHI,
    CWE_MASK_XSS,
};
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

pub(crate) use binding::{
    conventional_receiver, is_go_binder, is_go_decoder, is_go_request_ident, is_go_scalar_type,
};
pub(crate) use data::is_query_clause;
pub(crate) use sanitizers::go_sanitizer_mask;
pub(crate) use sources::{is_go_source_call, is_go_source_member};
pub(crate) use web::{go_imports_text_template, match_go_text_template_exec};

/// Authoritative list of modeled Go stdlib packages and ecosystem frameworks/libraries.
/// Every entry has active matcher logic (source, sink, safe exemption, or CWE-typed sanitizer)
/// and unit test coverage in `tests.rs`.
#[allow(dead_code)]
pub(crate) const CATALOG_FRAMEWORKS: &[&str] = &[
    // Standard library
    "net/http",
    "database/sql",
    "os/exec",
    "syscall",
    "os",
    "io/ioutil",
    "html/template",
    "text/template",
    "html",
    "net/url",
    "strconv",
    "crypto/md5",
    "crypto/sha1",
    "crypto/des",
    "crypto/rc4",
    "crypto/tls",
    "archive/tar",
    "archive/zip",
    // Web frameworks & routers
    "gin-gonic/gin",
    "labstack/echo",
    "gofiber/fiber",
    "go-chi/chi",
    "go-chi/render",
    "gorilla/mux",
    "julienschmidt/httprouter",
    "valyala/fasthttp",
    "beego/beego",
    "kataras/iris",
    "revel/revel",
    "gobuffalo/buffalo",
    "cloudwego/hertz",
    "go-kratos/kratos",
    "zeromicro/go-zero",
    "emicklei/go-restful",
    "danielgtaylor/huma",
    "go-fuego/fuego",
    "urfave/negroni",
    "go-openapi/runtime",
    "gorilla/websocket",
    "nhooyr.io/websocket",
    "olahol/melody",
    // RPC & GraphQL
    "google.golang.org/grpc",
    "go-kit/kit",
    "go-micro.dev/v4",
    "cloudwego/kitex",
    "connectrpc.com/connect",
    "twitchtv/twirp",
    "99designs/gqlgen",
    "graphql-go/graphql",
    // Template & view engines
    "a-h/templ",
    "flosch/pongo2",
    "CloudyKit/jet",
    "aymerick/raymond",
    "valyala/quicktemplate",
    "cbroglie/mustache",
    "yuin/goldmark",
    "golang.org/x/net/html",
    // SQL ORMs, query builders & drivers
    "gorm.io/gorm",
    "jmoiron/sqlx",
    "jackc/pgx",
    "entgo.io/ent",
    "uptrace/bun",
    "volatiletech/sqlboiler",
    "go-jet/jet",
    "Masterminds/squirrel",
    "go-pg/pg",
    "ClickHouse/clickhouse-go",
    "mattn/go-sqlite3",
    "go-sql-driver/mysql",
    "lib/pq",
    "xorm.io/xorm",
    "upper.io/db",
    "gocraft/dbr",
    "stephenafamo/bob",
    "vingarcia/ksql",
    "gobuffalo/pop",
    "doug-martin/goqu",
    "huandu/go-sqlbuilder",
    // NoSQL, graph, search & KV stores
    "go.mongodb.org/mongo-driver",
    "redis/go-redis",
    "gomodule/redigo",
    "redis/rueidis",
    "gocql/gocql",
    "neo4j/neo4j-go-driver",
    "elastic/go-elasticsearch",
    "olivere/elastic",
    "opensearch-project/opensearch-go",
    "dgraph-io/badger",
    "go.etcd.io/bbolt",
    // Outbound HTTP clients, crawlers & headless browsers
    "go-resty/resty",
    "imroc/req",
    "hashicorp/go-retryablehttp",
    "hashicorp/go-cleanhttp",
    "gojek/heimdall",
    "dghubble/sling",
    "parnurzeal/gorequest",
    "h2non/gentleman",
    "gocolly/colly",
    "chromedp/chromedp",
    "go-rod/rod",
    "carlmjohnson/requests",
    // Sanitizers, escapers, LDAP & XML/XPath/JSON
    "microcosm-cc/bluemonday",
    "kennygrant/sanitize",
    "asaskevich/govalidator",
    "google/uuid",
    "alessio/shellescape",
    "kballard/go-shellquote",
    "go-ldap/ldap",
    "antchfx/xmlquery",
    "beevik/etree",
    "gopkg.in/xmlpath",
    "lestrrat-go/libxml2",
    "tidwall/gjson",
    // Scripting, expression eval & command wrappers
    "robertkrimen/otto",
    "dop251/goja",
    "expr-lang/expr",
    "google/cel-go",
    "go.starlark.net/starlark",
    "yuin/gopher-lua",
    "bitfield/script",
    "mvdan.cc/sh",
    "go-cmd/cmd",
    "codeskyblue/go-sh",
    // Filesystem, SFTP & extended weak crypto/SSH
    "spf13/afero",
    "pkg/sftp",
    "golang.org/x/crypto/md4",
    "golang.org/x/crypto/ripemd160",
    "golang.org/x/crypto/blowfish",
    "golang.org/x/crypto/ssh",
];

/// SSRF (CWE-918), NoSQLi (CWE-943), weak crypto (CWE-327/328), and TLS bypass (CWE-295)
/// have no sanitizer bit: mask 0 means the refuter never refutes on them.
pub(super) const NO_SANITIZER_MASK: u32 = 0;

/// Receiver identifiers conventionally bound to a framework request context
/// (Gin/Echo/Fiber/Buffalo/Hertz/Fuego `c`, Iris/fasthttp/Kratos `ctx`, Beego `this`/`c`).
pub(super) const CTX_ROOTS: &[&str] = &["c", "ctx", "context", "gc", "ec", "fc", "this", "ctrl"];

/// Receiver identifiers conventionally bound to `*http.Request` or `restful.Request`.
pub(super) const REQUEST_ROOTS: &[&str] = &["r", "req", "request", "httpReq", "httpRequest", "hr"];

/// Writer identifiers conventionally bound to `http.ResponseWriter` or `negroni.ResponseWriter`.
const RESPONSE_WRITERS: &[&str] = &[
    // fasthttp `fmt.Fprintf(ctx, ...)` (`*fasthttp.RequestCtx` is an io.Writer; a
    // `context.Context` never is).
    "ctx",
    "w",
    "rw",
    "nrw",
    "resp",
    "res",
    "writer",
    "wr",
    "response",
    "httpWriter",
];

const GO_SINK_TOKENS: &[&str] = &[
    // Process & shell execution
    "exec.Command",
    "syscall.Exec",
    "syscall.ForkExec",
    "os.StartProcess",
    "script.Exec",
    "script.File",
    "script.Get",
    "script.Post",
    "cmd.NewCmd",
    "sh.Command",
    "shell.Expand",
    "shell.Fields",
    ".Start(",
    ".Output(",
    ".CombinedOutput(",
    // SQL & ORMs
    "Query",
    "Exec",
    "Raw(",
    "Where(",
    "WhereOr(",
    "Order(",
    "OrderBy(",
    "Having(",
    "Select(",
    ".Table(",
    ".Group(",
    ".Joins(",
    ".Join(",
    ".JoinOn(",
    ".Pluck(",
    ".Distinct(",
    "Get(",
    "NamedQuery",
    "NamedExec",
    "sq.Expr",
    "squirrel.Expr",
    "queries.Raw",
    "qm.",
    "RawStatement",
    "sql.Expr",
    "sql.Raw",
    "bun.Safe",
    "gorm.Expr",
    "pg.Safe",
    "NewRaw",
    "OrderExpr",
    "ColumnExpr",
    "TableExpr(",
    "GroupExpr(",
    "PrepareBatch",
    "AsyncInsert",
    ".SQL(",
    "SelectBySql",
    "InsertBySql",
    "UpdateBySql",
    "DeleteBySql",
    "dbr.Expr",
    "bob.Raw",
    "psql.Raw",
    "sm.",
    "RawQuery",
    "goqu.L(",
    "goqu.Literal(",
    "sqlbuilder.Build",
    // NoSQL, graph, search & KV
    "$where",
    "$function",
    "$accumulator",
    "Eval(",
    "EvalRO(",
    ".Do(",
    ".Send(",
    "NewLuaScript",
    ".Script(",
    "ExecuteQuery",
    ".Run(",
    "WithQuery(",
    "NewScript",
    "NewQueryStringQuery",
    "NewRawStringQuery",
    "badger.DefaultOptions",
    "bolt.Open",
    "bbolt.Open",
    // Filesystem & archives
    "os.Open",
    "os.ReadFile",
    "os.WriteFile",
    "os.Create",
    "os.Remove",
    "os.Mkdir",
    "os.ReadDir",
    "os.Truncate",
    "os.Rename",
    "os.Symlink",
    "os.Link",
    ".Linkname",
    "ioutil.",
    "afero.",
    "zip.OpenReader",
    ".Open(",
    ".OpenFile(",
    ".Create(",
    ".Remove(",
    ".RemoveDirectory(",
    ".Mkdir(",
    ".MkdirAll(",
    "ServeFile",
    // HTTP redirects & SSRF clients/crawlers
    "Redirect",
    "http.Get",
    "http.Post",
    "http.Head",
    "http.NewRequest",
    "fasthttp.",
    ".R().",
    "req.Get",
    "req.Post",
    "req.Put",
    "req.Patch",
    "req.Delete",
    "req.Head",
    "req.Must",
    "retryablehttp.",
    "cleanhttp.",
    "sling.New",
    "gorequest.New",
    "gentleman.New",
    ".URL(",
    ".Visit(",
    "chromedp.Navigate",
    "chromedp.Evaluate",
    ".Navigate(",
    "MustPage(",
    "MustEval(",
    "requests.URL",
    "websocket.Dial",
    ".Dial(",
    ".DialContext(",
    "grpc.NewClient",
    "NewClient(",
    // Templates, HTML & XSS
    "template.",
    "templ.Raw",
    "templ.URL",
    "templ.UnsafeScript",
    "pongo2.From",
    ".Parse(",
    "GetTemplate(",
    "raymond.",
    ".N().",
    "mustache.",
    "WithUnsafe(",
    "html.Render(",
    "render.HTML(",
    "fmt.Fprint",
    "io.WriteString",
    ".Write(",
    ".WriteString(",
    ".WriteErrorString(",
    ".Writef(",
    "Output.Body",
    ".Data(",
    ".String(",
    ".HTML(",
    ".HTMLBlob(",
    ".Send",
    ".File(",
    ".Attachment(",
    ".Download(",
    ".RenderHTML(",
    ".RenderHtml(",
    ".RenderFileName(",
    ".Inline(",
    "SetBody",
    // Cookies
    "Cookie{",
    ".SetCookie(",
    "sessions.Options{",
    "session.Options{",
    "session.CookieOptions{",
    "NewCookieStore(",
    // Fixed accounts and secrets compared as text
    "Pass:",
    "Secret !=",
    "Secret() !=",
    "ecret != ",
    "oken != ",
    "oken() != ",
    "Key != ",
    "Key() != ",
    "ignature != ",
    // Passwords in logs, fixed passwords and fixed keys
    "assword)",
    "assword,",
    "assword:",
    "wd)",
    "wd,",
    "wd:",
    "assphrase)",
    "assphrase,",
    // Passwords compared as text, and servers without a time limit
    "assword ==",
    "assword !=",
    "== pass",
    "!= pass",
    "assword(",
    "http.Server{",
    ".NewCipher(",
    ".NewTripleDESCipher(",
    "chacha20poly1305.New",
    // Weak crypto & insecure TLS/SSH
    "md5.",
    "md4.",
    "sha1.",
    "ripemd160.",
    "des.New",
    "rc4.New",
    "blowfish.New",
    "InsecureSkipVerify",
    "InsecureIgnoreHostKey",
    "SigningMethodNone",
    "UnsafeAllowNoneSignatureType",
    "WithoutClaimsValidation",
    "rand.Int",
    "rand.Uint",
    "rand.Float",
    // LDAP, XPath, XML/XXE & scripting eval
    "ldap.NewSearchRequest",
    "xmlquery.",
    "htmlquery.",
    "xpath.",
    "FindElement",
    "CompilePath",
    "xmlpath.",
    "jsonquery.",
    "goxpath.",
    "xpathparser.",
    "EvalXPath",
    "SearchWithVariables",
    "SelectElement",
    "gowebsocket.",
    ".BuildProxy(",
    "websocket.New",
    "Location",
    "edir",
    "XMLParseNoEnt",
    "RunString(",
    "RunScript(",
    "goja.Compile",
    "goja.MustCompile",
    "expr.Compile",
    "expr.Eval",
    ".Compile(",
    "starlark.ExecFile",
    "starlark.Eval",
    "DoString(",
    "LoadString(",
    "DoFile(",
    "LoadFile(",
];

pub(super) const fn hit(
    cwe: &'static str,
    mask: u32,
    rule_id: &'static str,
    message: &'static str,
    scope: SinkArgScope,
) -> FrameworkSinkHit {
    FrameworkSinkHit {
        cwe,
        mask,
        rule_id,
        message,
        scope,
    }
}

pub(super) const fn sqli(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-89",
        CWE_MASK_SQLI,
        "otto.verifier.go.sql-injection",
        message,
        scope,
    )
}

pub(super) const fn nosqli(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-943",
        NO_SANITIZER_MASK,
        "otto.verifier.go.nosql-injection",
        message,
        scope,
    )
}

pub(super) const fn xss(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-79",
        CWE_MASK_XSS,
        "otto.verifier.go.xss",
        message,
        scope,
    )
}

pub(super) const fn path(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-22",
        CWE_MASK_PATH,
        "otto.verifier.go.path-traversal",
        message,
        scope,
    )
}

pub(super) const fn redirect(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-601",
        CWE_MASK_REDIRECT,
        "otto.verifier.go.open-redirect",
        message,
        scope,
    )
}

pub(super) const fn ssrf(scope: SinkArgScope) -> FrameworkSinkHit {
    hit(
        "CWE-918",
        NO_SANITIZER_MASK,
        "otto.verifier.go.ssrf",
        "Tainted URL reaches an outbound Go HTTP client request.",
        scope,
    )
}

pub(super) const fn cmdi(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-78",
        CWE_MASK_CMDI,
        "otto.verifier.go.command-injection",
        message,
        scope,
    )
}

pub(super) const fn code(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-94",
        CWE_MASK_CODE,
        "otto.verifier.go.code-injection",
        message,
        scope,
    )
}

pub(super) const fn xpath(scope: SinkArgScope) -> FrameworkSinkHit {
    hit(
        "CWE-643",
        CWE_MASK_XPATHI,
        "otto.verifier.go.xpath-injection",
        "Tainted XPath expression reaches Go XML/XPath library.",
        scope,
    )
}

/// Splits `recv.Method` into (`recv`, `Method`); a bare `Func` yields an empty receiver.
pub(super) fn split_callee(func_txt: &str) -> (&str, &str) {
    let f = func_txt.trim();
    match f.rsplit_once('.') {
        Some((recv, m)) => (recv.trim(), m.trim()),
        None => ("", f),
    }
}

/// First identifier of a selector chain (`c` for `c.Request.URL`, `db` for `db.Model(x).Where`).
/// Request values another site cannot make a victim's browser send in a link, so redirecting to
/// them is not an open redirect. `r.URL` carries no host on a server request.
pub(crate) fn is_unforgeable_redirect(arg: &str) -> bool {
    let a = arg.trim();
    if a.contains('+') {
        return false;
    }
    a.ends_with(".URL.String()")
        || a.ends_with(".UserAgent()")
        || a.ends_with(".Referer()")
        || [
            ".Header.Get(",
            ".Trailer.Get(",
            ".Cookies()[",
            ".PostFormValue(",
            ".PostForm.Get(",
            ".PostForm[",
            ".MultipartForm.Value[",
        ]
        .iter()
        .any(|read| a.contains(read) && a.starts_with(|c: char| c.is_ascii_alphabetic()))
}

pub(crate) fn root_ident(chain: &str) -> &str {
    let t = chain.trim().trim_start_matches(['&', '*', '(']);
    let end = t.find(['.', '(', '[', ')', ' ']).unwrap_or(t.len());
    &t[..end]
}

/// Selector segments with call parens / index suffixes removed (`r.URL.Query()` -> r, URL, Query).
pub(super) fn segments(chain: &str) -> impl Iterator<Item = &str> {
    chain.split('.').map(|s| {
        let s = s.trim();
        let end = s.find(['(', '[']).unwrap_or(s.len());
        &s[..end]
    })
}

/// True when `chain` starts at an `*http.Request` value (`r`, `req`, `c.Request`,
/// `c.Request()`, `this.Ctx.Request`, `s.Request`).
pub(super) fn is_request_chain(chain: &str) -> bool {
    REQUEST_ROOTS.contains(&root_ident(chain)) || segments(chain).skip(1).any(|s| s == "Request")
}

pub(super) fn mname_or_split<'a>(func_txt: &'a str, mname: &'a str) -> &'a str {
    if mname.is_empty() {
        split_callee(func_txt).1
    } else {
        mname
    }
}

/// True when `inner` is the interior of a single Go double-quoted string literal (no unescaped
/// closing quote anywhere inside, so `"a" + "b"` and `"ls " + x` are rejected).
fn is_single_double_quoted_body(inner: &str) -> bool {
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() {
                    return false;
                }
                i += 2;
            }
            b'"' => return false,
            _ => i += 1,
        }
    }
    true
}

/// True when `a` is an entire integer literal (decimal/hex with optional `_` separators).
pub(super) fn is_int_literal(a: &str) -> bool {
    if let Some(hex) = a.strip_prefix("0x").or_else(|| a.strip_prefix("0X")) {
        !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_')
    } else {
        !a.is_empty()
            && a.as_bytes()[0].is_ascii_digit()
            && a.bytes().all(|b| b.is_ascii_digit() || b == b'_')
    }
}

/// True when `a` is a single Go HTTP status constant (`http.StatusFound`, `fiber.StatusOK`, ...),
/// with no trailing operators or concatenation.
pub(super) fn is_status_const(a: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "http.Status",
        "fiber.Status",
        "iris.Status",
        "consts.Status",
        "fasthttp.Status",
        "StatusCode",
    ];
    PREFIXES.iter().any(|p| {
        a.strip_prefix(p).is_some_and(|rest| {
            !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    })
}

/// True ONLY when the ENTIRE trimmed argument is a single closed Go literal (double-quoted or
/// raw backtick string, integer, `nil`/`true`/`false`, or status constant) with no concatenation,
/// function calls, or binary operators.
pub(super) fn is_literal_arg(arg: &str) -> bool {
    let a = arg.trim();
    if a.is_empty() {
        return false;
    }
    if let Some(inner) = a.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return is_single_double_quoted_body(inner);
    }
    if let Some(inner) = a.strip_prefix('`').and_then(|s| s.strip_suffix('`')) {
        return !inner.contains('`');
    }
    is_int_literal(a) || matches!(a, "nil" | "true" | "false") || is_status_const(a)
}

fn is_plain_ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `ctx`, `r.Context()`, `context.Background()`, `c.Request.Context()`, `reqCtx`.
/// Rejects binary expressions such as `"SELECT " + reqCtx`.
pub(super) fn looks_like_context(arg: &str) -> bool {
    let a = arg.trim();
    if a.contains(['+', '"', '`', ' ']) {
        return false;
    }
    a == "ctx"
        || a == "context"
        || a.starts_with("context.")
        || a.ends_with(".Context()")
        || (is_plain_ident(a) && (a.ends_with("Ctx") || a.ends_with("ctx")))
}

/// True for `http.ResponseWriter`-like writers; NEVER `os.Stdout`, `os.Stderr`, `buf`, files.
pub(super) fn is_response_writer(txt: &str) -> bool {
    let t = txt.trim();
    if t.starts_with("os.") || t.starts_with('&') {
        return false;
    }
    RESPONSE_WRITERS.contains(&t)
        || t.ends_with(".Writer")
        || t.ends_with("ResponseWriter")
        || t.ends_with(".Response()")
}

fn go_sink_ac() -> &'static aho_corasick::AhoCorasick {
    static AC: std::sync::OnceLock<aho_corasick::AhoCorasick> = std::sync::OnceLock::new();
    AC.get_or_init(|| super::build_ac(GO_SINK_TOKENS))
}

/// Cheap substring prefilter for files that may contain a modeled Go sink.
pub(crate) fn might_contain_go_sink(src: &str) -> bool {
    go_sink_ac().is_match(src)
}

pub(crate) fn go_sink_lines(src: &str) -> Vec<u64> {
    super::sink_lines_for_ac(src, go_sink_ac())
}

/// Matches a Go framework security sink. `args_txt` holds the source text of each positional
/// argument (used for writer / context / status-code / structured-condition disambiguation).
/// `c.JSON`, `c.XML`, Gin `c.HTML` template data, and `json.NewEncoder(w).Encode` are SAFE.
pub(crate) fn match_go_sink(
    func_txt: &str,
    mname: &str,
    args_txt: &[&str],
) -> Option<FrameworkSinkHit> {
    let f = func_txt.trim();
    let mname = mname_or_split(f, mname);
    system::match_go_system_sink(f, mname, args_txt)
        .or_else(|| web::match_go_web_sink(f, mname, args_txt))
        .or_else(|| data::match_go_data_sink(f, mname, args_txt))
}
