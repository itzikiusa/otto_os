//! Go framework knowledge catalog for the Stage-2 polyglot verifier.
//!
//! Frameworks & libraries (28+, ordered most used -> niche):
//! 1. `net/http` + `database/sql` + `os/exec` + `os` + `html/template` + `text/template` (stdlib)
//! 2. Gin (`gin-gonic/gin`)
//! 3. Echo (`labstack/echo`)
//! 4. Fiber (`gofiber/fiber`)
//! 5. Chi (`go-chi/chi`)
//! 6. Gorilla Mux (`gorilla/mux`)
//! 7. HttpRouter (`julienschmidt/httprouter`)
//! 8. fasthttp (`valyala/fasthttp`)
//! 9. Beego (`beego/beego`)
//! 10. Iris (`kataras/iris`)
//! 11. Revel (`revel/revel`)
//! 12. Buffalo (`gobuffalo/buffalo`)
//! 13. Hertz (`cloudwego/hertz`)
//! 14. Kratos (`go-kratos/kratos`)
//! 15. gRPC-Go / Go-Kit / Go-Micro (`google.golang.org/grpc`, `go-kit/kit`, `go-micro`)
//! 16. GORM (`gorm.io/gorm`)
//! 17. sqlx (`jmoiron/sqlx`)
//! 18. pgx (`jackc/pgx`)
//! 19. Ent (`entgo.io/ent`)
//! 20. Bun (`uptrace/bun`)
//! 21. SQLBoiler (`volatiletech/sqlboiler`)
//! 22. Jet (`go-jet/jet`)
//! 23. Squirrel (`Masterminds/squirrel`)
//! 24. go-pg (`go-pg/pg`)
//! 25. ClickHouse-go (`ClickHouse/clickhouse-go`) + `database/sql` drivers (`go-sqlite3`,
//!     `go-sql-driver/mysql`, `lib/pq`)
//! 26. mongo-go-driver (`go.mongodb.org/mongo-driver`)
//! 27. go-redis (`redis/go-redis`)
//! 28. Resty (`go-resty/resty`)
//! 29. `crypto/md5|sha1|des|rc4`, `go-ldap/ldap`, `antchfx/xmlquery`, `bluemonday`
//!
//! Inputs are call/selector source texts as produced by tree-sitter-go (`func_txt` is the
//! callee text such as `db.Model(&User{}).Where`, `mname` its final selector, `args_txt` the
//! source text of each positional argument). Everything is pure string inspection: zero regex,
//! zero I/O. `os.Getenv` / `os.Args` / flags are NEVER attacker-tainted sources here.

// Exported entry points are consumed by `polyglot.rs` once wired; tests exercise all of them.

use super::super::eval::{
    CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_REDIRECT,
    CWE_MASK_SQLI, CWE_MASK_XPATHI, CWE_MASK_XSS,
};
use super::{contains_any, FrameworkSinkHit, SinkArgScope};

/// SSRF (CWE-918) has no sanitizer bit: mask 0 means "every tainted/sanitized value is still
/// tainted" and the refuter never refutes on it (see `cwe_to_mask`).
const SSRF_MASK: u16 = 0;

/// Receiver identifiers conventionally bound to a framework request context
/// (Gin/Echo/Fiber/Buffalo `c`, Iris/fasthttp `ctx`, Beego controller `this`/`c`).
const CTX_ROOTS: &[&str] = &["c", "ctx", "context", "gc", "ec", "fc", "this", "ctrl"];

/// Receiver identifiers conventionally bound to `*http.Request`.
const REQUEST_ROOTS: &[&str] = &["r", "req", "request", "httpReq", "httpRequest", "hr"];

/// Attacker-controlled `*http.Request` fields.
const REQUEST_FIELDS: &[&str] = &[
    "URL",
    "Form",
    "PostForm",
    "MultipartForm",
    "Header",
    "Body",
    "RequestURI",
    "Trailer",
    "Host",
];

/// Attacker-controlled `*http.Request` accessor methods.
const REQUEST_METHODS: &[&str] = &[
    "FormValue",
    "PostFormValue",
    "Cookie",
    "Cookies",
    "Referer",
    "UserAgent",
    "PathValue",
    "FormFile",
    "MultipartReader",
    "BasicAuth",
];

/// Request accessors on framework contexts (Gin, Echo, Fiber, Iris, Beego, Buffalo).
const CTX_SOURCE_METHODS: &[&str] = &[
    // Gin
    "Query",
    "DefaultQuery",
    "GetQuery",
    "QueryArray",
    "GetQueryArray",
    "QueryMap",
    "GetQueryMap",
    "Param",
    "PostForm",
    "DefaultPostForm",
    "GetPostForm",
    "PostFormArray",
    "GetPostFormArray",
    "PostFormMap",
    "GetPostFormMap",
    "FormFile",
    "MultipartForm",
    "GetHeader",
    "Cookie",
    "GetRawData",
    // Echo
    "QueryParam",
    "QueryParams",
    "QueryString",
    "FormValue",
    "FormParams",
    "ParamValues",
    "Cookies",
    // Fiber (Note: bare `c.Get` is intentionally excluded because Gin's `c.Get(key)` reads
    // server-side middleware context storage, not attacker HTTP input.)
    "Params",
    "AllParams",
    "Queries",
    "GetReqHeaders",
    "Body",
    "BodyRaw",
    "OriginalURL",
    // Iris
    "URLParam",
    "URLParamDefault",
    "URLParamTrim",
    "URLParams",
    "PostValue",
    "PostValueDefault",
    "PostValueTrim",
    "PostValues",
    "FormValues",
    "FormValueDefault",
    "GetCookie",
    "GetBody",
    // Beego controller
    "GetString",
    "GetStrings",
    // Kratos
    "Vars",
    // fasthttp `*fasthttp.RequestCtx`
    "QueryArgs",
    "PostArgs",
    "PostBody",
    "RequestURI",
    "Referer",
    "UserAgent",
];

/// Beego `Ctx.Input` accessors.
const BEEGO_INPUT_METHODS: &[&str] = &[
    "Query", "Param", "Header", "Cookie", "GetData", "URI", "URL", "Referer", "Params",
];

/// Writer identifiers conventionally bound to `http.ResponseWriter`.
const RESPONSE_WRITERS: &[&str] = &[
    // fasthttp `fmt.Fprintf(ctx, ...)` (`*fasthttp.RequestCtx` is an io.Writer; a
    // `context.Context` never is).
    "ctx",
    "w",
    "rw",
    "resp",
    "res",
    "writer",
    "wr",
    "response",
    "httpWriter",
];

const GO_SINK_TOKENS: &[&str] = &[
    "exec.Command",
    "syscall.Exec",
    "os.StartProcess",
    "Query",
    "Exec",
    "Raw(",
    "Where(",
    "Order(",
    "Having(",
    "Select(",
    "Get(",
    "NamedQuery",
    "NamedExec",
    "os.Open",
    "os.ReadFile",
    "os.WriteFile",
    "os.Create",
    "os.Remove",
    "ioutil.",
    "ServeFile",
    "Redirect",
    "http.Get",
    "http.Post",
    "http.Head",
    "http.NewRequest",
    "template.",
    "fmt.Fprint",
    "io.WriteString",
    ".Write(",
    ".WriteString(",
    ".Data(",
    ".String(",
    ".HTML(",
    ".HTMLBlob(",
    ".Send",
    ".File(",
    ".Attachment(",
    ".Download(",
    ".RenderHTML(",
    "md5.",
    "sha1.",
    "des.New",
    "rc4.New",
    "ldap.NewSearchRequest",
    "xmlquery.",
    "htmlquery.",
    "xpath.",
    "sq.Expr",
    "squirrel.Expr",
    "queries.Raw",
    "qm.",
    "RawStatement",
    "sql.Expr",
    "bun.Safe",
    "NewRaw",
    "OrderExpr",
    "ColumnExpr",
    "$where",
    "Eval(",
    "fasthttp.",
    ".R().",
    "SetBody",
    "PrepareBatch",
    "AsyncInsert",
];

const fn hit(
    cwe: &'static str,
    mask: u16,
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

const fn sqli(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-89",
        CWE_MASK_SQLI,
        "otto.verifier.go.sql-injection",
        message,
        scope,
    )
}

const fn xss(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-79",
        CWE_MASK_XSS,
        "otto.verifier.go.xss",
        message,
        scope,
    )
}

const fn path(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-22",
        CWE_MASK_PATH,
        "otto.verifier.go.path-traversal",
        message,
        scope,
    )
}

const fn redirect(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-601",
        CWE_MASK_REDIRECT,
        "otto.verifier.go.open-redirect",
        message,
        scope,
    )
}

const fn ssrf(scope: SinkArgScope) -> FrameworkSinkHit {
    hit(
        "CWE-918",
        SSRF_MASK,
        "otto.verifier.go.ssrf",
        "Tainted URL reaches an outbound Go HTTP client request.",
        scope,
    )
}

const fn cmdi(scope: SinkArgScope, message: &'static str) -> FrameworkSinkHit {
    hit(
        "CWE-78",
        CWE_MASK_CMDI,
        "otto.verifier.go.command-injection",
        message,
        scope,
    )
}

/// Splits `recv.Method` into (`recv`, `Method`); a bare `Func` yields an empty receiver.
fn split_callee(func_txt: &str) -> (&str, &str) {
    let f = func_txt.trim();
    match f.rsplit_once('.') {
        Some((recv, m)) => (recv.trim(), m.trim()),
        None => ("", f),
    }
}

/// First identifier of a selector chain (`c` for `c.Request.URL`, `db` for `db.Model(x).Where`).
fn root_ident(chain: &str) -> &str {
    let t = chain.trim().trim_start_matches(['&', '*', '(']);
    let end = t.find(['.', '(', '[', ')', ' ']).unwrap_or(t.len());
    &t[..end]
}

/// Selector segments with call parens / index suffixes removed (`r.URL.Query()` -> r, URL, Query).
fn segments(chain: &str) -> impl Iterator<Item = &str> {
    chain.split('.').map(|s| {
        let s = s.trim();
        let end = s.find(['(', '[']).unwrap_or(s.len());
        &s[..end]
    })
}

/// True when `chain` starts at an `*http.Request` value (`r`, `req`, `c.Request`,
/// `c.Request()`, `this.Ctx.Request`).
fn is_request_chain(chain: &str) -> bool {
    REQUEST_ROOTS.contains(&root_ident(chain)) || segments(chain).skip(1).any(|s| s == "Request")
}

fn mname_or_split<'a>(func_txt: &'a str, mname: &'a str) -> &'a str {
    if mname.is_empty() {
        split_callee(func_txt).1
    } else {
        mname
    }
}

/// Selector/member expression sources: `r.URL.Path`, `r.Header`, `r.Form`, `r.Body`,
/// `c.Request.URL.RawQuery`, `this.Ctx.Input.RequestBody`. Never `os.Args`/`os.Environ`.
pub(crate) fn is_go_source_member(txt: &str) -> bool {
    let segs: Vec<&str> = segments(txt).collect();
    let req_at = if REQUEST_ROOTS.contains(&root_ident(txt)) {
        Some(0)
    } else {
        segs.iter()
            .skip(1)
            .position(|s| *s == "Request")
            .map(|i| i + 1)
    };
    if let Some(i) = req_at {
        if segs
            .get(i + 1)
            .is_some_and(|field| REQUEST_FIELDS.contains(field))
        {
            return true;
        }
    }
    // Beego `this.Ctx.Input.RequestBody` (raw request body bytes).
    segs.windows(2)
        .any(|w| w[0] == "Input" && w[1] == "RequestBody")
}

/// gRPC protobuf getters on the request message (`in.GetName()`, `req.GetQuery()`).
fn is_grpc_getter(root: &str, mname: &str) -> bool {
    matches!(root, "in" | "req" | "request" | "msg")
        && mname
            .strip_prefix("Get")
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// Call-expression sources across `net/http`, Gin, Echo, Fiber, Chi, Gorilla Mux, httprouter,
/// Beego, Iris, Revel, and Buffalo. Never `os.Getenv`, `os.Args`, `flag.*`.
pub(crate) fn is_go_source_call(func_txt: &str, mname: &str) -> bool {
    let f = func_txt.trim();
    let mname = mname_or_split(f, mname);
    // Chi / Gorilla Mux / gRPC metadata package-level helpers.
    if matches!(
        f,
        "chi.URLParam"
            | "chi.URLParamFromCtx"
            | "mux.Vars"
            | "chi.RouteContext"
            | "metadata.FromIncomingContext"
            | "metadata.ValueFromIncomingContext"
    ) {
        return true;
    }
    let (recv, _) = split_callee(f);
    if recv.is_empty() {
        return false;
    }
    if is_grpc_getter(root_ident(recv), mname) {
        return true;
    }
    // net/http request accessors (`r.FormValue`, `r.URL.Query().Get`, `c.Request.Header.Get`).
    if is_request_chain(recv) && (REQUEST_METHODS.contains(&mname) || is_go_source_member(recv)) {
        return true;
    }
    let root = root_ident(recv);
    // Gin / Echo / Fiber / Iris / Beego / Buffalo context accessors on a bare context receiver.
    if recv == root && CTX_ROOTS.contains(&root) && CTX_SOURCE_METHODS.contains(&mname) {
        return true;
    }
    let last = segments(recv).last().unwrap_or("");
    // Beego `c.Ctx.Input.Query("q")`, `ctx.Input.Param(":id")`.
    if last == "Input" && BEEGO_INPUT_METHODS.contains(&mname) {
        return true;
    }
    // fasthttp `ctx.QueryArgs().Peek("q")`, `ctx.PostArgs().Peek("q")`.
    if CTX_ROOTS.contains(&root) && segments(recv).any(|s| matches!(s, "QueryArgs" | "PostArgs")) {
        return true;
    }
    // Iris `ctx.Params().Get`, Revel `c.Params.Get` / `c.Params.Query.Get`, Gin `c.Params.ByName`,
    // httprouter `ps.ByName("id")`.
    let params_like = matches!(last, "Params" | "Query" | "Form" | "Route")
        && segments(recv).any(|s| s == "Params");
    if params_like
        && CTX_ROOTS.contains(&root)
        && matches!(
            mname,
            "Get" | "GetString" | "GetDefault" | "GetTrim" | "ByName"
        )
    {
        return true;
    }
    mname == "ByName" && matches!(root, "ps" | "params" | "p")
}

/// CWE-typed Go sanitizers.
///
/// Soundness invariants:
/// - An HTML escaper never sets SQLI/CMDI/PATH bits.
/// - `url.PathEscape` leaves `:` unescaped (`javascript:alert%281%29`), so it is CRLF-only.
/// - `filepath.Base` / `path.Base` return `".."` for `".."`, so they are NOT path sanitizers.
/// - `ldap.EscapeDN` does not escape `*()`, so only `ldap.EscapeFilter` sets `CWE_MASK_LDAPI`.
/// - `template.JSEscapeString` does not HTML-entity-encode quotes for HTML attribute contexts.
/// - `url.Parse` and `filepath.Clean` are NOT sanitizers.
pub(crate) fn go_sanitizer_mask(func_txt: &str, mname: &str) -> Option<u16> {
    let f = func_txt.trim();
    let mname = mname_or_split(f, mname);
    match f {
        "html.EscapeString" | "template.HTMLEscapeString" | "template.HTMLEscaper" => {
            Some(CWE_MASK_XSS)
        }
        "url.QueryEscape" => Some(CWE_MASK_CRLF | CWE_MASK_XSS),
        "url.PathEscape" => Some(CWE_MASK_CRLF),
        "pq.QuoteIdentifier" | "pq.QuoteLiteral" => Some(CWE_MASK_SQLI),
        "ldap.EscapeFilter" => Some(CWE_MASK_LDAPI),
        "shellescape.Quote" | "shellquote.Join" => Some(CWE_MASK_CMDI),
        _ => {
            // bluemonday `bluemonday.UGCPolicy().Sanitize(x)` (require explicit library token).
            if matches!(mname, "Sanitize" | "SanitizeBytes") && f.contains("bluemonday") {
                return Some(CWE_MASK_XSS);
            }
            // pgx `pgx.Identifier{"t"}.Sanitize()` quotes SQL identifiers.
            if mname == "Sanitize" && f.contains("pgx.Identifier") {
                return Some(CWE_MASK_SQLI);
            }
            None
        }
    }
}

/// Cheap substring prefilter for files that may contain a modeled Go sink.
pub(crate) fn might_contain_go_sink(src: &str) -> bool {
    contains_any(src, GO_SINK_TOKENS)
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
    match_go_stdlib_sink(f, mname, args_txt)
        .or_else(|| match_go_orm_pkg_sink(f))
        .or_else(|| match_go_client_sink(f, mname, args_txt))
        .or_else(|| match_go_output_sink(f, mname, args_txt))
        .or_else(|| match_go_ctx_sink(f, mname, args_txt))
        .or_else(|| match_go_nosql_sink(f, mname, args_txt))
        .or_else(|| match_go_sql_sink(f, mname, args_txt))
}

/// Package-level raw-SQL constructors: SQLBoiler, Jet, Ent, Bun, Squirrel.
fn match_go_orm_pkg_sink(f: &str) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let msg = match f {
        "queries.Raw" => "Tainted raw SQL reaches SQLBoiler queries.Raw.",
        "qm.Where" | "qm.Or" | "qm.And" | "qm.OrderBy" | "qm.GroupBy" | "qm.Having"
        | "qm.Select" | "qm.SQL" | "qm.InnerJoin" | "qm.LeftOuterJoin" | "qm.From" => {
            "Tainted SQL clause reaches SQLBoiler query mod."
        }
        "postgres.RawStatement"
        | "mysql.RawStatement"
        | "sqlite.RawStatement"
        | "postgres.Raw"
        | "mysql.Raw"
        | "sqlite.Raw"
        | "jet.Raw" => "Tainted raw SQL reaches go-jet Raw/RawStatement.",
        "sql.Expr" | "sql.ExprP" => "Tainted SQL fragment reaches Ent dialect/sql expression.",
        "bun.Safe" => "Tainted SQL marked safe via bun.Safe.",
        "sq.Expr" | "squirrel.Expr" => "Tainted raw SQL reaches squirrel.Expr.",
        _ => return None,
    };
    Some(sqli(Index(0), msg))
}

const HTTP_VERBS: &[&str] = &["Get", "Head", "Post", "PostForm", "Put", "Patch", "Delete"];

/// Outbound HTTP clients (CWE-918): `http.DefaultClient`, named `*http.Client`, Resty,
/// fasthttp. go-redis `client.Get(ctx, key)` (context first) is never matched.
fn match_go_client_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    match f {
        "fasthttp.Get" | "fasthttp.GetTimeout" => return Some(ssrf(Index(1))),
        "fasthttp.ServeFile" => {
            return Some(path(Index(1), "Tainted path reaches fasthttp.ServeFile."))
        }
        _ => {}
    }
    let (recv, _) = split_callee(f);
    let first = args_txt.first().copied().unwrap_or("");
    // Resty `client.R().Get(url)` / `resty.New().R().Execute("GET", url)`.
    if recv.ends_with(".R()") || recv.contains(".R().") {
        if HTTP_VERBS.contains(&mname) || mname == "Options" {
            return Some(ssrf(Index(0)));
        }
        if mname == "Execute" {
            return Some(ssrf(Index(1)));
        }
        return None;
    }
    let http_client = recv == "http.DefaultClient"
        || matches!(
            recv,
            "client" | "httpClient" | "hc" | "cli" | "c.client" | "s.client"
        );
    if http_client
        && matches!(mname, "Get" | "Head" | "Post" | "PostForm")
        && !first.starts_with('&')
        && !looks_like_context(first)
    {
        return Some(ssrf(Index(0)));
    }
    None
}

/// mongo-go-driver `$where` server-side JavaScript filters and go-redis `Eval` Lua scripts
/// (both CWE-94 code injection).
fn match_go_nosql_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let mongo_op = matches!(
        mname,
        "Find"
            | "FindOne"
            | "Aggregate"
            | "CountDocuments"
            | "DeleteOne"
            | "DeleteMany"
            | "UpdateOne"
            | "UpdateMany"
            | "FindOneAndUpdate"
            | "FindOneAndDelete"
            | "FindOneAndReplace"
    );
    if mongo_op {
        let where_at = args_txt.iter().position(|a| a.contains("\"$where\""))?;
        return Some(hit(
            "CWE-94",
            CWE_MASK_CODE,
            "otto.verifier.go.nosql-code-injection",
            "Tainted JavaScript reaches a MongoDB $where filter.",
            Index(where_at),
        ));
    }
    let (recv, _) = split_callee(f);
    let redis_like = contains_any(
        &root_ident(recv).to_ascii_lowercase(),
        &["rdb", "redis", "client", "cache", "rc"],
    );
    if matches!(mname, "Eval" | "EvalRO")
        && redis_like
        && args_txt.first().is_some_and(|a| looks_like_context(a))
    {
        return Some(hit(
            "CWE-94",
            CWE_MASK_CODE,
            "otto.verifier.go.lua-injection",
            "Tainted Lua script reaches go-redis Eval.",
            Index(1),
        ));
    }
    None
}

fn match_go_stdlib_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index, Unconditional};
    let h = match f {
        "md5.New" | "md5.Sum" | "sha1.New" | "sha1.Sum" => hit(
            "CWE-328",
            0,
            "otto.verifier.go.weak-hash",
            "Weak cryptographic hash (MD5/SHA-1) used in Go.",
            Unconditional,
        ),
        "des.NewCipher" | "des.NewTripleDESCipher" | "rc4.NewCipher" => hit(
            "CWE-327",
            0,
            "otto.verifier.go.weak-cipher",
            "Broken cipher (DES/3DES/RC4) used in Go.",
            Unconditional,
        ),
        "exec.Command" | "exec.CommandContext" | "syscall.Exec" | "syscall.ForkExec" => {
            cmdi(All, "Tainted argument reaches os/exec process execution.")
        }
        "os.StartProcess" => cmdi(All, "Tainted argument reaches os.StartProcess."),
        "http.Get" | "http.Head" | "http.Post" | "http.PostForm" => ssrf(Index(0)),
        "http.NewRequest" => ssrf(Index(1)),
        "http.NewRequestWithContext" => ssrf(Index(2)),
        "http.Redirect" => redirect(Index(2), "Tainted URL reaches http.Redirect."),
        "http.ServeFile" => path(Index(2), "Tainted path reaches http.ServeFile."),
        "os.Open" | "os.OpenFile" | "os.ReadFile" | "os.WriteFile" | "os.Create" | "os.Remove"
        | "os.RemoveAll" | "os.Mkdir" | "os.MkdirAll" | "os.ReadDir" | "os.Truncate"
        | "ioutil.ReadFile" | "ioutil.WriteFile" | "ioutil.ReadDir" => {
            path(Index(0), "Tainted path reaches Go filesystem API.")
        }
        "os.Rename" | "os.Symlink" | "os.Link" => {
            path(All, "Tainted path reaches Go filesystem API.")
        }
        "template.HTML" | "template.JS" | "template.HTMLAttr" | "template.CSS"
        | "template.JSStr" | "template.Srcset" | "template.URL" => xss(
            Index(0),
            "Tainted data marked trusted via html/template type conversion.",
        ),
        "ldap.NewSearchRequest" => hit(
            "CWE-90",
            CWE_MASK_LDAPI,
            "otto.verifier.go.ldap-injection",
            "Tainted base DN or filter reaches ldap.NewSearchRequest.",
            All,
        ),
        "xmlquery.Find" | "xmlquery.FindOne" | "xmlquery.Query" | "xmlquery.QueryAll"
        | "htmlquery.Find" | "htmlquery.FindOne" | "htmlquery.Query" | "htmlquery.QueryAll" => {
            xpath(Index(1))
        }
        "xpath.Compile" | "xpath.MustCompile" => xpath(Index(0)),
        _ => return match_go_template_parse(f, mname, args_txt),
    };
    Some(h)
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
fn is_int_literal(a: &str) -> bool {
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
fn is_status_const(a: &str) -> bool {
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
fn is_literal_arg(arg: &str) -> bool {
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

const fn xpath(scope: SinkArgScope) -> FrameworkSinkHit {
    hit(
        "CWE-643",
        CWE_MASK_XPATHI,
        "otto.verifier.go.xpath-injection",
        "Tainted XPath expression reaches antchfx xpath/xmlquery.",
        scope,
    )
}

/// `template.New("x").Parse(src)` / `template.Must(...Parse(src))`: tainted template source is
/// server-side template injection under both `html/template` and `text/template`.
fn match_go_template_parse(f: &str, mname: &str, _args: &[&str]) -> Option<FrameworkSinkHit> {
    if mname == "Parse" && (f.contains("template.New(") || f.contains("template.Must(")) {
        return Some(hit(
            "CWE-94",
            CWE_MASK_CODE,
            "otto.verifier.go.template-injection",
            "Tainted template source parsed by Go template engine.",
            SinkArgScope::Index(0),
        ));
    }
    None
}

/// `text/template` performs NO HTML escaping: `tmpl.Execute(w, data)` to an HTTP writer is XSS
/// when the file imports `text/template` (and not `html/template` under the same name).
pub(crate) fn go_imports_text_template(src: &str) -> bool {
    src.contains("\"text/template\"") && !src.contains("\"html/template\"")
}

/// Text-template execution sink; callers pass `imports_text_template` from
/// [`go_imports_text_template`] (a `html/template` file is auto-escaped and never matches).
pub(crate) fn match_go_text_template_exec(
    mname: &str,
    args_txt: &[&str],
    imports_text_template: bool,
) -> Option<FrameworkSinkHit> {
    if !imports_text_template {
        return None;
    }
    let scope = match mname {
        "Execute" => SinkArgScope::Index(1),
        "ExecuteTemplate" => SinkArgScope::All,
        _ => return None,
    };
    if !args_txt.first().is_some_and(|w| is_response_writer(w)) {
        return None;
    }
    Some(xss(
        scope,
        "Tainted data rendered by text/template (no HTML auto-escaping) to HTTP output.",
    ))
}

/// True for `http.ResponseWriter`-like writers; NEVER `os.Stdout`, `os.Stderr`, `buf`, files.
fn is_response_writer(txt: &str) -> bool {
    let t = txt.trim();
    if t.starts_with("os.") || t.starts_with('&') {
        return false;
    }
    RESPONSE_WRITERS.contains(&t)
        || t.ends_with(".Writer")
        || t.ends_with("ResponseWriter")
        || t.ends_with(".Response()")
}

/// `fmt.Fprint*` / `io.WriteString` / `w.Write` ONLY on HTTP response writers.
fn match_go_output_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    let to_http = args_txt.first().is_some_and(|w| is_response_writer(w));
    if to_http && matches!(f, "fmt.Fprintf" | "fmt.Fprint" | "fmt.Fprintln") {
        return Some(xss(
            All,
            "Tainted data written unescaped to the HTTP response writer.",
        ));
    }
    if to_http && f == "io.WriteString" {
        return Some(xss(
            Index(1),
            "Tainted data written unescaped to the HTTP response writer.",
        ));
    }
    let (recv, _) = split_callee(f);
    if matches!(mname, "Write" | "WriteString") && is_response_writer(recv) {
        return Some(xss(
            Index(0),
            "Tainted data written unescaped to the HTTP response writer.",
        ));
    }
    None
}

/// True ONLY when `arg` is a pure HTTP status literal or status constant (`200`, `http.StatusOK`),
/// never a concatenated or arithmetic expression.
fn looks_like_status(arg: &str) -> bool {
    let a = arg.trim();
    is_int_literal(a) || is_status_const(a)
}

/// Context-bound response sinks for Gin, Echo, Fiber, Beego, Iris, Revel, and Buffalo.
fn match_go_ctx_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    let (recv, _) = split_callee(f);
    let root = root_ident(recv);
    if !CTX_ROOTS.contains(&root) {
        return None;
    }
    let last = segments(recv).last().unwrap_or("");
    let bare = recv == root;
    // Beego `c.Ctx.WriteString`, `c.Ctx.Output.Body`, `c.Ctx.Output.Download`.
    if last == "Ctx" && mname == "WriteString" {
        return Some(xss(Index(0), "Tainted data written to Beego Ctx output."));
    }
    if last == "Output" {
        return match mname {
            "Body" => Some(xss(Index(0), "Tainted data written to Beego Output body.")),
            "Download" => Some(path(
                Index(0),
                "Tainted path reaches Beego Output.Download.",
            )),
            _ => None,
        };
    }
    // Gin/Echo `c.String`, Fiber `c.Send*`, fasthttp `ctx.SetBody*` default to
    // `text/plain; charset=utf-8`: XSS only when the chain declares HTML (`c.Type("html")`).
    if matches!(
        mname,
        "String" | "SendString" | "Send" | "SetBodyString" | "SetBody" | "SetBodyRaw"
    ) {
        if !(f.contains("text/html") || f.contains("Type(\"html\")")) {
            return None;
        }
        let scope = if mname == "String" { All } else { Index(0) };
        return Some(xss(
            scope,
            "Tainted data written to an HTML-typed framework response.",
        ));
    }
    if !bare {
        return None;
    }
    let status_first = args_txt.first().is_some_and(|a| looks_like_status(a));
    let h = match mname {
        // Gin/Echo/Buffalo/Hertz `(code, url)` and Fiber/Beego/Iris/Revel `(url, code)`:
        // default to `All` so a constant status variable at arg 0 can never refute a tainted URL.
        "Redirect" => redirect(All, "Tainted URL reaches framework context Redirect."),
        // Echo `c.HTML(code, html)` raw HTML. Gin `c.HTML(code, name, data)` arg 1 is the template
        // NAME; data at arg 2 is rendered by auto-escaping html/template and is never checked.
        "HTML" | "HTMLBlob" if status_first => xss(Index(1), "Tainted HTML reaches Echo c.HTML."),
        // Iris `ctx.HTML(format, args...)` / `ctx.Writef` (variadic -> `All`).
        "HTML" | "Writef" => xss(All, "Tainted HTML reaches Iris context writer."),
        "Data" => {
            if args_txt.get(1).is_some_and(|a| {
                is_literal_arg(a)
                    && contains_any(
                        &a.to_ascii_lowercase(),
                        &["json", "octet-stream", "image/", "protobuf", "plain"],
                    )
            }) {
                return None;
            }
            xss(Index(2), "Tainted bytes written raw via Gin c.Data.")
        }
        "WriteString" | "Write" | "RenderHTML" | "RenderHtml" => xss(
            Index(0),
            "Tainted data written raw to the framework response.",
        ),
        "File" | "FileAttachment" | "Attachment" | "SendFile" | "Download" | "ServeFile"
        | "RenderFileName" | "Inline" => {
            path(Index(0), "Tainted path reaches framework file response.")
        }
        _ => return None,
    };
    Some(h)
}

/// Receivers whose `Exec`/`Query` take bound VALUES, not SQL (`stmt.Exec(userId)`).
fn is_prepared_stmt(root: &str) -> bool {
    let l = root.to_ascii_lowercase();
    l == "ps" || l.contains("stmt") || l.contains("prepared")
}

fn is_plain_ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `ctx`, `r.Context()`, `context.Background()`, `c.Request.Context()`, `reqCtx`.
/// Rejects binary expressions such as `"SELECT " + reqCtx`.
fn looks_like_context(arg: &str) -> bool {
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

/// Query-builder receivers for GORM / Bun / go-pg / Squirrel string-condition methods
/// (`db.Where`, `s.db.Model(&u).Order`, `db.NewSelect().Model(&u).OrderExpr`).
/// Uses segment boundaries for `tx` so `ctx`/`context` never match.
fn is_query_builder(recv: &str) -> bool {
    if recv.contains(".Model(") || recv.contains(".Table(") {
        return true;
    }
    let chain = recv.to_ascii_lowercase();
    let matched = segments(&chain).any(|seg| {
        matches!(seg, "db" | "tx" | "sq" | "orm")
            || seg.ends_with("db")
            || seg.starts_with("db")
            || seg.ends_with("_tx")
            || seg.starts_with("tx_")
            || contains_any(seg, &["gorm", "conn", "query", "session", "builder"])
    });
    matched
}

/// database/sql, pgx, sqlx, GORM, Squirrel: ONLY the SQL template argument is checked.
fn match_go_sql_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let (recv, _) = split_callee(f);
    if recv.is_empty() {
        return None;
    }
    let root = root_ident(recv);
    if (recv == root && CTX_ROOTS.contains(&root))
        || is_request_chain(recv)
        || is_prepared_stmt(root)
    {
        return None;
    }
    let first = args_txt.first().copied().unwrap_or("").trim();
    let ctx_first = looks_like_context(first);
    let msg = "Tainted SQL reaches Go database query execution.";
    let idx = match mname {
        // go-pg `db.Query(&model, sql, params)` / `db.Query(pg.Scan(&n), sql)`.
        "Query" | "QueryOne" if first.starts_with('&') || first.starts_with("pg.Scan(") => 1,
        // database/sql (go-sqlite3, go-sql-driver/mysql, lib/pq) + pgx / ClickHouse-go
        // (`conn.Query(ctx, sql)`) + GORM / go-pg `db.Exec(sql, vals...)`.
        "Query" | "QueryRow" | "Exec" | "Prepare" | "ExecOne" => usize::from(ctx_first),
        "QueryContext" | "QueryRowContext" | "ExecContext" | "PrepareContext" => 1,
        // ClickHouse-go v2 `conn.Select(ctx, &dest, sql)`, batches and async inserts.
        "Select" if ctx_first => 2,
        "PrepareBatch" | "AsyncInsert" => 1,
        // sqlx.
        "Queryx" | "QueryRowx" | "MustExec" | "NamedQuery" | "NamedExec" | "Preparex"
        | "PrepareNamed" => usize::from(ctx_first),
        "QueryxContext"
        | "QueryRowxContext"
        | "MustExecContext"
        | "NamedQueryContext"
        | "NamedExecContext"
        | "PreparexContext"
        | "PrepareNamedContext" => 1,
        // sqlx `db.Get(&u, sql, args...)` / `db.Select(&us, sql)`; GORM `db.Select("cols")`.
        "Get" if first.starts_with('&') => 1,
        "Select" if first.starts_with('&') => 1,
        "GetContext" | "SelectContext" => 2,
        // GORM / Squirrel string conditions: struct/map conditions are parameterized.
        "Raw" | "Where" | "Or" | "Not" | "Order" | "Having" | "Group" | "Joins" | "Select"
        | "Distinct" | "Pluck" | "Table" | "NewRaw" | "OrderExpr" | "ColumnExpr" | "TableExpr"
        | "WhereOr" | "GroupExpr" | "ModelTableExpr" | "Join" | "JoinOn"
            if is_query_builder(recv) =>
        {
            if first.starts_with('&') || first.starts_with("map[") || first.contains('{') {
                return None;
            }
            0
        }
        _ => return None,
    };
    Some(sqli(Index(idx), msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idx(h: Option<FrameworkSinkHit>) -> Option<(&'static str, SinkArgScope)> {
        h.map(|h| (h.cwe, h.scope))
    }

    // ---- 1. net/http + database/sql + os/exec + html/template ----

    #[test]
    fn nethttp_sources() {
        assert!(is_go_source_call("r.URL.Query().Get", "Get"));
        assert!(is_go_source_call("r.FormValue", "FormValue"));
        assert!(is_go_source_call("r.PostFormValue", "PostFormValue"));
        assert!(is_go_source_call("r.Header.Get", "Get"));
        assert!(is_go_source_call("r.Cookie", "Cookie"));
        assert!(is_go_source_call("req.PathValue", ""));
        assert!(is_go_source_member("r.URL.Path"));
        assert!(is_go_source_member("r.Body"));
        assert!(is_go_source_member("req.Form"));
        assert!(!is_go_source_call("r.Context", "Context"));
        assert!(!is_go_source_call("r.ParseForm", "ParseForm"));
        assert!(!is_go_source_member("cfg.URL"));
    }

    #[test]
    fn env_and_args_never_sources() {
        assert!(!is_go_source_call("os.Getenv", "Getenv"));
        assert!(!is_go_source_call("os.LookupEnv", "LookupEnv"));
        assert!(!is_go_source_member("os.Args"));
        assert!(!is_go_source_call("flag.String", "String"));
    }

    #[test]
    fn database_sql_checks_only_sql_arg() {
        assert_eq!(
            idx(match_go_sink("db.Query", "Query", &["q", "id"])),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert_eq!(
            idx(match_go_sink(
                "db.QueryContext",
                "QueryContext",
                &["ctx", "q", "id"]
            )),
            Some(("CWE-89", SinkArgScope::Index(1)))
        );
        assert_eq!(
            idx(match_go_sink("db.ExecContext", "", &["r.Context()", "q"])),
            Some(("CWE-89", SinkArgScope::Index(1)))
        );
        assert!(match_go_sink("stmt.Exec", "Exec", &["userId"]).is_none());
        assert!(match_go_sink("r.URL.Query", "Query", &[]).is_none());
    }

    #[test]
    fn nethttp_sinks() {
        assert_eq!(
            idx(match_go_sink(
                "exec.Command",
                "Command",
                &["\"sh\"", "\"-c\"", "x"]
            )),
            Some(("CWE-78", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink(
                "exec.CommandContext",
                "",
                &["ctx", "\"sh\"", "\"-c\"", "\"ls \" + r.FormValue(\"d\")"]
            )),
            Some(("CWE-78", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink(
                "os.StartProcess",
                "",
                &["bin", "argv", "attr"]
            )),
            Some(("CWE-78", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink(
                "http.Redirect",
                "Redirect",
                &["w", "r", "u", "302"]
            )),
            Some(("CWE-601", SinkArgScope::Index(2)))
        );
        for f in ["http.Get", "http.Post", "http.Head"] {
            let h = match_go_sink(f, "", &["u"]).unwrap();
            assert_eq!(
                (h.cwe, h.mask, h.scope),
                ("CWE-918", 0, SinkArgScope::Index(0))
            );
        }
        for f in [
            "os.Open",
            "os.ReadFile",
            "os.WriteFile",
            "os.Create",
            "os.Remove",
        ] {
            assert_eq!(
                idx(match_go_sink(f, "", &["p"])),
                Some(("CWE-22", SinkArgScope::Index(0)))
            );
        }
        assert_eq!(
            idx(match_go_sink("template.HTML", "HTML", &["s"])),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
    }

    #[test]
    fn fprintf_only_on_http_writers() {
        assert_eq!(
            idx(match_go_sink(
                "fmt.Fprintf",
                "Fprintf",
                &["w", "\"<p>%s</p>\"", "\"Hi \" + name"]
            )),
            Some(("CWE-79", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink(
                "fmt.Fprintf",
                "",
                &["w", "\"%s %s\"", "a", "b"]
            )),
            Some(("CWE-79", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink("io.WriteString", "", &["w", "s"])),
            Some(("CWE-79", SinkArgScope::Index(1)))
        );
        assert!(match_go_sink("io.WriteString", "", &["c.Writer", "s"]).is_some());
        assert!(match_go_sink("w.Write", "Write", &["b"]).is_some());
        for wr in ["os.Stderr", "os.Stdout", "buf", "&buf", "f", "sb"] {
            assert!(match_go_sink("fmt.Fprintf", "Fprintf", &[wr, "\"%s\"", "x"]).is_none());
            assert!(match_go_sink("io.WriteString", "", &[wr, "x"]).is_none());
        }
        assert!(match_go_sink("buf.WriteString", "WriteString", &["x"]).is_none());
        assert!(match_go_sink("json.NewEncoder(w).Encode", "Encode", &["v"]).is_none());
    }

    #[test]
    fn is_literal_arg_rejects_concat_and_ops() {
        assert!(is_literal_arg("\"sh\""));
        assert!(is_literal_arg("\"a\\\"b\""));
        assert!(is_literal_arg("\"a\\\\\""));
        assert!(is_literal_arg("`raw`"));
        assert!(is_literal_arg("302"));
        assert!(is_literal_arg("nil"));
        assert!(is_literal_arg("true"));
        assert!(is_literal_arg("http.StatusFound"));
        assert!(!is_literal_arg("\"ls \" + r.FormValue(\"d\")"));
        assert!(!is_literal_arg("\"a\" + \"b\""));
        assert!(!is_literal_arg("\"a\\\\\" + \"b\""));
        assert!(!is_literal_arg("`a` + `b`"));
        assert!(!is_literal_arg("302 + x"));
        assert!(!is_literal_arg("http.StatusFound + x"));
        assert!(!is_literal_arg(""));
    }

    #[test]
    fn stdlib_sanitizers_are_cwe_typed() {
        assert_eq!(
            go_sanitizer_mask("html.EscapeString", ""),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(
            go_sanitizer_mask("template.HTMLEscapeString", ""),
            Some(CWE_MASK_XSS)
        );
        // JS escapers do not HTML-entity-encode quotes for HTML attributes.
        assert_eq!(go_sanitizer_mask("template.JSEscapeString", ""), None);
        assert_eq!(go_sanitizer_mask("template.JSEscaper", ""), None);
        // Basename returns ".." for "..": never a CWE-22 path sanitizer.
        assert_eq!(go_sanitizer_mask("filepath.Base", "Base"), None);
        assert_eq!(go_sanitizer_mask("path.Base", "Base"), None);
        // url.PathEscape leaves ':' unescaped (javascript: URI): CRLF bit ONLY.
        assert_eq!(go_sanitizer_mask("url.PathEscape", ""), Some(CWE_MASK_CRLF));
        let p = go_sanitizer_mask("url.PathEscape", "").unwrap();
        assert_eq!(p & (CWE_MASK_XSS | CWE_MASK_REDIRECT), 0);
        let q = go_sanitizer_mask("url.QueryEscape", "").unwrap();
        assert_eq!(
            q & (CWE_MASK_SQLI | CWE_MASK_CMDI | CWE_MASK_PATH | CWE_MASK_REDIRECT),
            0
        );
        let h = go_sanitizer_mask("html.EscapeString", "").unwrap();
        assert_eq!(h & (CWE_MASK_SQLI | CWE_MASK_CMDI | CWE_MASK_PATH), 0);
        assert_eq!(go_sanitizer_mask("filepath.Clean", "Clean"), None);
        assert_eq!(go_sanitizer_mask("url.Parse", "Parse"), None);
        assert_eq!(go_sanitizer_mask("strings.TrimSpace", ""), None);
    }

    // ---- 2. Gin ----

    #[test]
    fn gin_sources_and_sinks() {
        for m in [
            "Query",
            "DefaultQuery",
            "Param",
            "PostForm",
            "DefaultPostForm",
            "GetHeader",
        ] {
            assert!(is_go_source_call(&format!("c.{m}"), m), "{m}");
        }
        // Gin `c.Get(key)` reads server-side middleware context storage, never attacker input.
        assert!(!is_go_source_call("c.Get", "Get"));
        assert!(!is_go_source_call("ctx.UserValue", "UserValue"));
        assert!(is_go_source_call("c.Cookie", "Cookie"));
        assert!(is_go_source_call("c.Request.URL.Query().Get", "Get"));
        assert!(is_go_source_member("c.Request.Header"));
        assert_eq!(
            idx(match_go_sink(
                "c.Redirect",
                "Redirect",
                &["http.StatusFound", "u"]
            )),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink("c.Redirect", "Redirect", &["302", "u"])),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink("c.Redirect", "Redirect", &["code", "u"])),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink(
                "c.Data",
                "Data",
                &["200", "\"text/html\"", "b"]
            )),
            Some(("CWE-79", SinkArgScope::Index(2)))
        );
        assert!(match_go_sink("c.Data", "Data", &["200", "\"application/json\"", "b"]).is_none());
        // Concatenated content type must not be exempted as a safe JSON literal.
        assert!(
            match_go_sink("c.Data", "Data", &["200", "\"application/json\" + ct", "b"]).is_some()
        );
        assert!(match_go_sink("c.String", "String", &["200", "\"%s\"", "x"]).is_none());
        assert_eq!(
            idx(match_go_sink("c.File", "File", &["p"])),
            Some(("CWE-22", SinkArgScope::Index(0)))
        );
        // Gin c.HTML renders an auto-escaped template: only the (constant) name arg is checked.
        assert_eq!(
            idx(match_go_sink(
                "c.HTML",
                "HTML",
                &["200", "\"index.tmpl\"", "data"]
            )),
            Some(("CWE-79", SinkArgScope::Index(1)))
        );
        assert_eq!(
            idx(match_go_sink("c.Redirect", "Redirect", &[])),
            Some(("CWE-601", SinkArgScope::All))
        );
    }

    #[test]
    fn gin_json_and_query_not_sql() {
        for m in [
            "JSON",
            "IndentedJSON",
            "PureJSON",
            "SecureJSON",
            "XML",
            "YAML",
        ] {
            assert!(
                match_go_sink(&format!("c.{m}"), m, &["200", "obj"]).is_none(),
                "{m}"
            );
        }
        assert!(match_go_sink("c.Query", "Query", &["\"id\""]).is_none());
    }

    // ---- 3. Echo ----

    #[test]
    fn echo_sources_and_sinks() {
        for m in [
            "QueryParam",
            "Param",
            "FormValue",
            "Cookie",
            "QueryParams",
            "FormParams",
        ] {
            assert!(is_go_source_call(&format!("c.{m}"), m), "{m}");
        }
        assert!(is_go_source_call("c.Request().Header.Get", "Get"));
        assert_eq!(
            idx(match_go_sink("c.HTML", "HTML", &["http.StatusOK", "html"])),
            Some(("CWE-79", SinkArgScope::Index(1)))
        );
        assert_eq!(
            idx(match_go_sink(
                "c.Redirect",
                "Redirect",
                &["http.StatusMovedPermanently", "u"]
            )),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink("c.Attachment", "Attachment", &["p", "n"])),
            Some(("CWE-22", SinkArgScope::Index(0)))
        );
        assert!(match_go_sink("c.JSON", "JSON", &["200", "v"]).is_none());
        assert!(match_go_sink("c.JSONBlob", "JSONBlob", &["200", "v"]).is_none());
    }

    // ---- 4. Fiber ----

    #[test]
    fn fiber_sources_and_sinks() {
        for m in [
            "Query",
            "Params",
            "Queries",
            "GetReqHeaders",
            "FormValue",
            "Cookies",
            "Body",
        ] {
            assert!(is_go_source_call(&format!("c.{m}"), m), "{m}");
        }
        assert!(!is_go_source_call("c.Get", "Get"));
        // Fiber `SendString` defaults to text/plain: XSS only with an HTML content type.
        assert!(match_go_sink("c.SendString", "SendString", &["s"]).is_none());
        assert!(match_go_sink("c.Send", "Send", &["b"]).is_none());
        assert_eq!(
            idx(match_go_sink(
                "c.Type(\"html\").SendString",
                "SendString",
                &["s"]
            )),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            idx(match_go_sink("c.Redirect", "Redirect", &["u"])),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink(
                "c.Redirect",
                "Redirect",
                &["u", "fiber.StatusFound"]
            )),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink("c.SendFile", "SendFile", &["p"])),
            Some(("CWE-22", SinkArgScope::Index(0)))
        );
        assert!(match_go_sink("c.JSON", "JSON", &["v"]).is_none());
    }

    // ---- 5. Chi / 6. Gorilla Mux / httprouter ----

    #[test]
    fn chi_mux_httprouter_sources() {
        assert!(is_go_source_call("chi.URLParam", "URLParam"));
        assert!(is_go_source_call("chi.URLParamFromCtx", "URLParamFromCtx"));
        assert!(is_go_source_call("mux.Vars", "Vars"));
        assert!(is_go_source_call("ps.ByName", "ByName"));
        assert!(!is_go_source_call("mux.NewRouter", "NewRouter"));
        assert!(!is_go_source_call("chi.NewRouter", "NewRouter"));
    }

    // ---- 7. GORM / Squirrel ----

    #[test]
    fn gorm_checks_only_sql_string() {
        for m in ["Raw", "Exec", "Where", "Order", "Having", "Group", "Joins"] {
            assert_eq!(
                idx(match_go_sink(&format!("db.{m}"), m, &["q", "userId"])),
                Some(("CWE-89", SinkArgScope::Index(0))),
                "{m}"
            );
        }
        // `db.Where("id = ?", userId)` -> only the constant template is checked.
        let h = match_go_sink("db.Where", "Where", &["\"id = ?\"", "userId"]).unwrap();
        assert_eq!(h.scope, SinkArgScope::Index(0));
        assert!(match_go_sink("db.Where", "Where", &["&User{Name: n}"]).is_none());
        assert!(
            match_go_sink("db.Where", "Where", &["map[string]interface{}{\"n\": n}"]).is_none()
        );
        assert!(match_go_sink("db.Model(&User{}).Where", "Where", &["\"name = \" + n"]).is_some());
        assert!(match_go_sink("tx.Order", "Order", &["sort"]).is_some());
        assert!(match_go_sink("list.Order", "Order", &["x"]).is_none());
        assert!(match_go_sink("userRepo.Select", "Select", &["filter"]).is_none());
        assert!(match_go_sink("myCtx.Where", "Where", &["x"]).is_none());
        assert!(match_go_sink("appContext.Select", "Select", &["x"]).is_none());
        // Concatenated SQL ending with a `*Ctx` identifier must not be mistaken for a context arg.
        assert_eq!(
            idx(match_go_sink(
                "db.Query",
                "Query",
                &["\"SELECT * FROM t WHERE c = \" + reqCtx"]
            )),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert_eq!(
            idx(match_go_sink("sq.Expr", "Expr", &["s"])),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
    }

    // ---- 8. sqlx ----

    #[test]
    fn sqlx_checks_only_sql_arg() {
        assert_eq!(
            idx(match_go_sink("db.Select", "Select", &["&users", "q", "id"])),
            Some(("CWE-89", SinkArgScope::Index(1)))
        );
        assert_eq!(
            idx(match_go_sink("db.Get", "Get", &["&u", "q", "id"])),
            Some(("CWE-89", SinkArgScope::Index(1)))
        );
        assert_eq!(
            idx(match_go_sink(
                "db.GetContext",
                "GetContext",
                &["ctx", "&u", "q"]
            )),
            Some(("CWE-89", SinkArgScope::Index(2)))
        );
        for m in ["Queryx", "MustExec", "NamedQuery", "NamedExec"] {
            assert_eq!(
                idx(match_go_sink(&format!("db.{m}"), m, &["q", "arg"])),
                Some(("CWE-89", SinkArgScope::Index(0))),
                "{m}"
            );
        }
        assert!(match_go_sink("cache.Get", "Get", &["key"]).is_none());
        assert!(match_go_sink("m.Get", "Get", &["\"k\""]).is_none());
    }

    // ---- 9. pgx ----

    #[test]
    fn pgx_sql_after_ctx() {
        for m in ["Query", "QueryRow", "Exec"] {
            assert_eq!(
                idx(match_go_sink(&format!("conn.{m}"), m, &["ctx", "q", "id"])),
                Some(("CWE-89", SinkArgScope::Index(1))),
                "{m}"
            );
        }
        assert_eq!(
            idx(match_go_sink(
                "pool.Query",
                "Query",
                &["context.Background()", "q"]
            )),
            Some(("CWE-89", SinkArgScope::Index(1)))
        );
    }

    // ---- 10. Beego / Iris / Revel / Buffalo ----

    #[test]
    fn beego_iris_revel_buffalo() {
        assert!(is_go_source_call("c.GetString", "GetString"));
        assert!(is_go_source_call("this.GetString", "GetString"));
        assert!(is_go_source_call("c.Ctx.Input.Query", "Query"));
        assert!(is_go_source_call("ctx.Input.Param", "Param"));
        assert!(is_go_source_member("this.Ctx.Input.RequestBody"));
        assert!(is_go_source_call("ctx.URLParam", "URLParam"));
        assert!(is_go_source_call("ctx.FormValue", "FormValue"));
        assert!(is_go_source_call("ctx.Params().Get", "Get"));
        assert!(is_go_source_call("c.Params.Get", "Get"));
        assert!(is_go_source_call("c.Params.Query.Get", "Get"));
        assert_eq!(
            idx(match_go_sink("c.Ctx.WriteString", "WriteString", &["s"])),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            idx(match_go_sink("c.Ctx.Output.Body", "Body", &["b"])),
            Some(("CWE-79", SinkArgScope::Index(0)))
        );
        assert_eq!(
            idx(match_go_sink(
                "ctx.HTML",
                "HTML",
                &["\"<b>%s</b>\"", "n", "x"]
            )),
            Some(("CWE-79", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink(
                "ctx.HTML",
                "HTML",
                &["\"<b>%s</b>\"", "\"x\" + v"]
            )),
            Some(("CWE-79", SinkArgScope::All))
        );
        // Beego / Iris / Revel / Buffalo redirects all use `All`.
        assert_eq!(
            idx(match_go_sink("c.Redirect", "Redirect", &["u", "302"])),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert_eq!(
            idx(match_go_sink("c.Redirect", "Redirect", &["302", "u"])),
            Some(("CWE-601", SinkArgScope::All))
        );
        assert!(match_go_sink("c.RenderHTML", "RenderHTML", &["s"]).is_some());
        assert!(!is_go_source_call("c.Ctx.Input.IsAjax", "IsAjax"));
    }

    // ---- 11. crypto / text/template / ldap / xpath ----

    #[test]
    fn weak_crypto_unconditional() {
        for f in ["md5.New", "md5.Sum", "sha1.New", "sha1.Sum"] {
            let h = match_go_sink(f, "", &[]).unwrap();
            assert_eq!((h.cwe, h.scope), ("CWE-328", SinkArgScope::Unconditional));
        }
        for f in ["des.NewCipher", "des.NewTripleDESCipher", "rc4.NewCipher"] {
            let h = match_go_sink(f, "", &["k"]).unwrap();
            assert_eq!((h.cwe, h.scope), ("CWE-327", SinkArgScope::Unconditional));
        }
        assert!(match_go_sink("sha256.Sum256", "", &["b"]).is_none());
    }

    #[test]
    fn templates_ldap_xpath() {
        let src_text = "import (\n\"text/template\"\n)";
        let src_html = "import (\n\"html/template\"\n)";
        assert!(go_imports_text_template(src_text));
        assert!(!go_imports_text_template(src_html));
        assert_eq!(
            idx(match_go_text_template_exec("Execute", &["w", "data"], true)),
            Some(("CWE-79", SinkArgScope::Index(1)))
        );
        assert!(match_go_text_template_exec("Execute", &["w", "data"], false).is_none());
        assert!(match_go_text_template_exec("Execute", &["os.Stdout", "d"], true).is_none());
        assert_eq!(
            idx(match_go_sink(
                "template.New(\"x\").Parse",
                "Parse",
                &["src"]
            )),
            Some(("CWE-94", SinkArgScope::Index(0)))
        );
        assert!(match_go_sink("url.Parse", "Parse", &["u"]).is_none());
        let l = match_go_sink("ldap.NewSearchRequest", "", &["base"]).unwrap();
        assert_eq!((l.cwe, l.mask), ("CWE-90", CWE_MASK_LDAPI));
        let args = [
            "\"ou=\" + x",
            "ldap.ScopeWholeSubtree",
            "ldap.NeverDerefAliases",
            "0",
            "0",
            "false",
            "\"(cn=admin)\"",
            "nil",
            "nil",
        ];
        let l = match_go_sink("ldap.NewSearchRequest", "", &args).unwrap();
        assert_eq!(l.scope, SinkArgScope::All);
        assert_eq!(
            go_sanitizer_mask("ldap.EscapeFilter", ""),
            Some(CWE_MASK_LDAPI)
        );
        // DN escaper does not escape `*()` for LDAP filter context.
        assert_eq!(go_sanitizer_mask("ldap.EscapeDN", ""), None);
        assert_eq!(
            idx(match_go_sink("xmlquery.Find", "Find", &["doc", "expr"])),
            Some(("CWE-643", SinkArgScope::Index(1)))
        );
    }

    #[test]
    fn third_party_sanitizers() {
        assert_eq!(
            go_sanitizer_mask("bluemonday.UGCPolicy().Sanitize", "Sanitize"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(go_sanitizer_mask("myPolicy.Sanitize", "Sanitize"), None);
        assert_eq!(
            go_sanitizer_mask("pgx.Identifier{\"t\"}.Sanitize", "Sanitize"),
            Some(CWE_MASK_SQLI)
        );
        assert_eq!(go_sanitizer_mask("myIdentifier.Sanitize", "Sanitize"), None);
        assert_eq!(
            go_sanitizer_mask("pq.QuoteIdentifier", ""),
            Some(CWE_MASK_SQLI)
        );
        assert_eq!(
            go_sanitizer_mask("shellescape.Quote", ""),
            Some(CWE_MASK_CMDI)
        );
        // SecureJoin(root, sub) takes the untrusted sub-path at arg 1: never a sanitizer.
        assert_eq!(go_sanitizer_mask("securejoin.SecureJoin", ""), None);
    }

    // ---- 12+. Ent / Bun / SQLBoiler / Jet / go-pg / ClickHouse-go / drivers ----

    #[test]
    fn orm_extensions() {
        for f in ["queries.Raw", "qm.Where", "qm.OrderBy", "qm.SQL"] {
            assert_eq!(
                idx(match_go_sink(f, "", &["q", "id"])),
                Some(("CWE-89", SinkArgScope::Index(0))),
                "{f}"
            );
        }
        for f in [
            "postgres.RawStatement",
            "mysql.Raw",
            "sql.ExprP",
            "bun.Safe",
        ] {
            assert!(match_go_sink(f, "", &["q"]).is_some(), "{f}");
        }
        // Bun
        assert_eq!(
            idx(match_go_sink("db.NewRaw", "NewRaw", &["q", "id"])),
            Some(("CWE-89", SinkArgScope::Index(0)))
        );
        assert!(match_go_sink("db.NewSelect().Model(&u).OrderExpr", "", &["o"]).is_some());
        assert!(match_go_sink(
            "db.NewSelect().Model(&u).Where",
            "Where",
            &["\"id = ?\"", "id"]
        )
        .is_some_and(|h| h.scope == SinkArgScope::Index(0)));
        // go-pg: model first, SQL second.
        assert_eq!(
            idx(match_go_sink("db.Query", "Query", &["&users", "q", "p"])),
            Some(("CWE-89", SinkArgScope::Index(1)))
        );
        assert_eq!(
            idx(match_go_sink(
                "db.QueryOne",
                "QueryOne",
                &["pg.Scan(&n)", "q"]
            )),
            Some(("CWE-89", SinkArgScope::Index(1)))
        );
        // ClickHouse-go v2.
        assert_eq!(
            idx(match_go_sink(
                "conn.Select",
                "Select",
                &["ctx", "&rows", "q"]
            )),
            Some(("CWE-89", SinkArgScope::Index(2)))
        );
        assert_eq!(
            idx(match_go_sink("conn.PrepareBatch", "", &["ctx", "q"])),
            Some(("CWE-89", SinkArgScope::Index(1)))
        );
        // Struct-field receivers (`s.db.Query`).
        assert!(match_go_sink("s.db.Model(&u).Order", "Order", &["sort"]).is_some());
        assert!(match_go_sink("s.db.Query", "Query", &["q"]).is_some());
    }

    #[test]
    fn mongo_and_redis() {
        let h = match_go_sink("coll.Find", "Find", &["ctx", "bson.M{\"$where\": js}"]).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-94", CWE_MASK_CODE, SinkArgScope::Index(1))
        );
        assert!(match_go_sink("coll.Find", "Find", &["ctx", "bson.M{\"name\": n}"]).is_none());
        assert!(match_go_sink("db.Find", "Find", &["&users"]).is_none());
        assert_eq!(
            idx(match_go_sink(
                "rdb.Eval",
                "Eval",
                &["ctx", "script", "keys"]
            )),
            Some(("CWE-94", SinkArgScope::Index(1)))
        );
        assert!(match_go_sink("rdb.Get", "Get", &["ctx", "key"]).is_none());
        assert!(match_go_sink("client.Get", "Get", &["ctx", "key"]).is_none());
    }

    #[test]
    fn http_clients_resty_fasthttp() {
        assert_eq!(
            idx(match_go_sink("client.R().Get", "Get", &["u"])),
            Some(("CWE-918", SinkArgScope::Index(0)))
        );
        assert_eq!(
            idx(match_go_sink(
                "resty.New().R().Execute",
                "",
                &["\"GET\"", "u"]
            )),
            Some(("CWE-918", SinkArgScope::Index(1)))
        );
        assert!(match_go_sink("http.DefaultClient.Get", "Get", &["u"]).is_some());
        assert!(match_go_sink("client.Get", "Get", &["u"]).is_some());
        assert_eq!(
            idx(match_go_sink(
                "http.NewRequestWithContext",
                "",
                &["ctx", "m", "u", "nil"]
            )),
            Some(("CWE-918", SinkArgScope::Index(2)))
        );
        assert_eq!(
            idx(match_go_sink("fasthttp.Get", "", &["nil", "u"])),
            Some(("CWE-918", SinkArgScope::Index(1)))
        );
        assert!(is_go_source_call("ctx.QueryArgs().Peek", "Peek"));
        assert!(is_go_source_call("ctx.PostArgs().Peek", "Peek"));
        assert!(is_go_source_call("ctx.Request.Header.Peek", "Peek"));
        assert!(match_go_sink("ctx.SetBodyString", "", &["s"]).is_none());
        assert!(match_go_sink(
            "ctx.SetContentType(\"text/html\").SetBodyString",
            "",
            &["s"]
        )
        .is_some());
        assert!(match_go_sink("fmt.Fprintf", "", &["ctx", "\"%s\"", "s"]).is_some());
        assert_eq!(
            idx(match_go_sink(
                "ctx.Redirect",
                "Redirect",
                &["u", "fasthttp.StatusFound"]
            )),
            Some(("CWE-601", SinkArgScope::All))
        );
    }

    #[test]
    fn grpc_gokit_micro_hertz_kratos() {
        assert!(is_go_source_call("in.GetName", "GetName"));
        assert!(is_go_source_call("req.GetQuery", "GetQuery"));
        // A bare `in` struct parameter (`func run(in Config)`) is not a gRPC source.
        assert!(!is_go_source_member("in.Name"));
        assert!(!is_go_source_member("in.Path"));
        assert!(is_go_source_call("metadata.FromIncomingContext", ""));
        assert!(!is_go_source_call("in.Read", "Read"));
        assert!(!is_go_source_call("svc.GetUser", "GetUser"));
        // Hertz `c.Query` / `c.Redirect(consts.StatusFound, []byte(u))`.
        assert!(is_go_source_call("c.Query", "Query"));
        assert_eq!(
            idx(match_go_sink(
                "c.Redirect",
                "",
                &["consts.StatusFound", "[]byte(u)"]
            )),
            Some(("CWE-601", SinkArgScope::All))
        );
        // Kratos `ctx.Vars()`.
        assert!(is_go_source_call("ctx.Vars", "Vars"));
    }

    #[test]
    fn prefilter() {
        assert!(might_contain_go_sink("db.Query(q)"));
        assert!(might_contain_go_sink("c.Redirect(302, u)"));
        assert!(might_contain_go_sink("h := md5.New()"));
        assert!(!might_contain_go_sink(
            "func add(a, b int) int { return a + b }"
        ));
    }
}
