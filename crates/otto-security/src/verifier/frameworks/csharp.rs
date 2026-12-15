//! C# / .NET framework knowledge catalog (pure, deterministic, zero AI, zero I/O).
//!
//! Frameworks and libraries modeled (most used -> niche):
//! 1. ASP.NET Core MVC / Web API / Minimal APIs (`[FromQuery]`/`[FromRoute]`/`[FromBody]`/
//!    `[FromHeader]`/`[FromForm]`, `Request.Query`/`Form`/`Headers`/`Cookies`, `Content(x,
//!    "text/html")`, `Redirect`, `PhysicalFile`, `HtmlEncoder`/`UrlEncoder`)
//! 2. ASP.NET WebForms / System.Web (`Request.QueryString`/`Form`/`Params`, `Response.Write`,
//!    `Response.Redirect`, `Server.MapPath`, `HttpUtility`/`AntiXssEncoder`)
//! 3. Entity Framework Core / EF6 (`FromSqlRaw`/`ExecuteSqlRaw[Async]`/`SqlQueryRaw` arg 0 only;
//!    `FromSqlInterpolated`/`ExecuteSqlInterpolated` are parameterized and never matched)
//! 4. Dapper (`Query*`/`Execute*` on a connection: SQL template arg 0 only; `@id` params safe)
//! 5. ADO.NET (`SqlCommand`/`NpgsqlCommand`/`MySqlCommand`/`SqliteCommand`/`OdbcCommand`/...
//!    constructors, data adapters, and `ExecuteReader`/`ExecuteNonQuery`/`ExecuteScalar`)
//! 6. Razor / Blazor (`Html.Raw`, `HtmlString`/`MarkupString`, `NavigationManager.NavigateTo`,
//!    `[SupplyParameterFromQuery]`)
//! 7. Nancy / Carter / FastEndpoints / ServiceStack (`Request.Query`/`Form`, `Bind<T>()`,
//!    `Query<T>()`/`Route<T>()`, `GetParam`, `AsRedirect`, `HttpResult.Redirect`)
//! 8. System.Diagnostics.Process / System.IO / HttpClient / WebClient (CWE-78 / CWE-22 / CWE-918)
//! 9. Deserialization (`BinaryFormatter`, `SoapFormatter`, `NetDataContractSerializer`,
//!    `LosFormatter`, `ObjectStateFormatter`, `JavaScriptSerializer(SimpleTypeResolver)`,
//!    Json.NET `TypeNameHandling` != `None`) (CWE-502)
//! 10. System.Xml (`XmlDocument.LoadXml`/`Load` CWE-611, `SelectNodes`/`XPathNavigator.Select`/
//!     `Evaluate` CWE-643)
//! 11. System.DirectoryServices (LDAPi CWE-90) and System.Security.Cryptography (weak
//!     `MD5`/`SHA1` CWE-328, `DES`/`RC2`/`TripleDES` CWE-327)
//! 12. Npgsql / MySqlConnector / Microsoft.Data.Sqlite (ADO providers + `NpgsqlDataSource`)
//! 13. NHibernate (`CreateSQLQuery`, HQL `ISession.CreateQuery`)
//! 14. ServiceStack.OrmLite (`SqlList`/`SqlColumn`/`SqlScalar`/`ExecuteSql`, string `Select`)
//! 15. Linq2DB (`Execute`/`Query` on a `DataConnection`, `SetCommand`)
//! 16. Marten (`session.Query<T>(sql)` raw SQL; LINQ `Query<T>()` is safe)
//! 17. MongoDB.Driver (`$where`, `BsonDocument.Parse`, JSON-string filters, `JsonCommand`;
//!     `Builders<T>.Filter` / lambdas are safe) (CWE-943)
//! 18. StackExchange.Redis (`ScriptEvaluate` Lua text CWE-94, `Execute` command name CWE-943)
//! 19. Refit / RestSharp (`RestService.For`, `RestClient`/`RestRequest` SSRF CWE-918)
//! 20. MassTransit (`context.Message` consumed broker message source)
//! 21. Newtonsoft.Json (`TypeNameHandling` != `None` CWE-502)
//!
//! Calling convention shared by every exported function:
//! - `func_txt` is the callee expression text (`Request.Query.Get`, `conn.QueryAsync<User>`,
//!   `new SqlCommand`), `mname` the simple method name (generic suffix allowed).
//! - Object creation is matched when `func_txt` is `new T` / `T` (optionally namespace
//!   qualified) and `mname` is `T`.
//! - `raw_args` carries the raw source text of each positional argument (used only for
//!   option/flag detection such as `"text/html"` or `$"..."` interpolation exemptions).
//! - CWE-918 (SSRF) and weak-crypto hits carry `mask == 0`: the Stage-2 refuter never refutes
//!   a zero mask, so these can only ever be confirmed, never silently dropped.

use super::super::eval::{
    cwe_to_mask, AbstractValue, CWE_MASK_ALL_INJECTION, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_XSS,
};
use super::{contains_any, FrameworkSinkHit, SinkArgScope};

/// Value/primitive types whose model-bound parameter cannot carry injection payloads.
const SAFE_PARAM_TYPES: &[&str] = &[
    "int",
    "long",
    "short",
    "byte",
    "sbyte",
    "uint",
    "ulong",
    "ushort",
    "bool",
    "decimal",
    "double",
    "float",
    "char",
    "Int16",
    "Int32",
    "Int64",
    "UInt16",
    "UInt32",
    "UInt64",
    "Byte",
    "SByte",
    "Boolean",
    "Decimal",
    "Double",
    "Single",
    "Char",
    "Guid",
    "DateTime",
    "DateTimeOffset",
    "DateOnly",
    "TimeOnly",
    "TimeSpan",
    "CancellationToken",
];

/// Non-SQL connections/sessions that must not be treated as Dapper/ADO/ORM SQL connections.
const NON_SQL_RECVS: &[&str] = &[
    "redis", "mongo", "http", "ws", "hub", "signalr", "ssh", "tcp", "udp", "grpc", "rabbit",
    "kafka", "amqp", "user", "auth", "web", "asp", "elastic", "cosmos",
];

/// Parameter binding attributes whose bound value is attacker-controlled.
const SOURCE_PARAM_ATTRS: &[&str] = &[
    "FromQuery",
    "FromRoute",
    "FromBody",
    "FromHeader",
    "FromForm",
    "FromUri",
    "SupplyParameterFromQuery",
    "SupplyParameterFromForm",
    "QueryParam",
    "RouteParam",
    "BindFrom",
];

/// Request members (ASP.NET Core, System.Web, Web API, Nancy, Carter, ServiceStack) that carry
/// attacker-controlled data.
const SOURCE_REQUEST_MEMBERS: &[&str] = &[
    "Query",
    "QueryString",
    "Form",
    "Headers",
    "Cookies",
    "Params",
    "RouteValues",
    "Body",
    "BodyReader",
    "Path",
    "RawUrl",
    "Url",
    "UrlReferrer",
    "UserAgent",
    "Files",
    "ServerVariables",
    "InputStream",
    "Unvalidated",
    "Content",
    "PathInfo",
    "FormData",
    "QueryParameters",
];

/// Request methods returning attacker-controlled data.
const SOURCE_REQUEST_METHODS: &[&str] = &[
    "ReadFormAsync",
    "ReadFromJsonAsync",
    "GetQueryNameValuePairs",
    "GetParam",
    "GetHeader",
    "GetRawBody",
    "GetRawBodyAsync",
    "Bind",
    "BindAndValidate",
    "GetTypedHeaders",
    "GetDisplayUrl",
    "GetEncodedUrl",
];

/// Non-data accessors on a source collection (`Request.Query.ContainsKey("x")`).
const NON_DATA_COLLECTION_METHODS: &[&str] = &[
    "ContainsKey",
    "Contains",
    "Count",
    "Any",
    "TryGetValue",
    "Clear",
    "Remove",
    "Add",
    "Append",
    "Delete",
];

const ADO_COMMAND_TYPES: &[&str] = &[
    "SqlCommand",
    "NpgsqlCommand",
    "MySqlCommand",
    "SqliteCommand",
    "SQLiteCommand",
    "OdbcCommand",
    "OleDbCommand",
    "OracleCommand",
    "DB2Command",
    "FbCommand",
    "SqlDataAdapter",
    "NpgsqlDataAdapter",
    "MySqlDataAdapter",
    "SqliteDataAdapter",
    "SQLiteDataAdapter",
    "OdbcDataAdapter",
    "OleDbDataAdapter",
    "OracleDataAdapter",
];

const DAPPER_METHODS: &[&str] = &[
    "Query",
    "QueryAsync",
    "QueryFirst",
    "QueryFirstAsync",
    "QueryFirstOrDefault",
    "QueryFirstOrDefaultAsync",
    "QuerySingle",
    "QuerySingleAsync",
    "QuerySingleOrDefault",
    "QuerySingleOrDefaultAsync",
    "QueryMultiple",
    "QueryMultipleAsync",
    "Execute",
    "ExecuteAsync",
    "ExecuteScalar",
    "ExecuteScalarAsync",
    "ExecuteReader",
    "ExecuteReaderAsync",
];

const UNSAFE_FORMATTERS: &[&str] = &[
    "BinaryFormatter",
    "SoapFormatter",
    "NetDataContractSerializer",
    "LosFormatter",
    "ObjectStateFormatter",
];

const FILE_PATH_METHODS: &[&str] = &[
    "ReadAllText",
    "ReadAllTextAsync",
    "ReadAllBytes",
    "ReadAllBytesAsync",
    "ReadAllLines",
    "ReadAllLinesAsync",
    "ReadLines",
    "WriteAllText",
    "WriteAllTextAsync",
    "WriteAllBytes",
    "WriteAllBytesAsync",
    "WriteAllLines",
    "AppendAllText",
    "AppendAllTextAsync",
    "AppendText",
    "Open",
    "OpenRead",
    "OpenWrite",
    "OpenText",
    "Create",
    "CreateText",
    "Delete",
];

const HTTP_CLIENT_METHODS: &[&str] = &[
    "GetAsync",
    "GetStringAsync",
    "GetByteArrayAsync",
    "GetStreamAsync",
    "GetFromJsonAsync",
    "PostAsync",
    "PostAsJsonAsync",
    "PutAsync",
    "PutAsJsonAsync",
    "PatchAsync",
    "DeleteAsync",
];

const WEB_CLIENT_METHODS: &[&str] = &[
    "DownloadString",
    "DownloadStringTaskAsync",
    "DownloadData",
    "DownloadDataTaskAsync",
    "DownloadFile",
    "DownloadFileTaskAsync",
    "OpenRead",
    "OpenReadTaskAsync",
    "UploadString",
    "UploadData",
    "UploadValues",
];

/// Fast prefilter tokens: any file without one of these cannot contain a modeled sink.
const SINK_TOKENS: &[&str] = &[
    "CreateSQLQuery",
    "CreateQuery",
    "SqlList",
    "SqlColumn",
    "SqlScalar",
    "ExecuteSql",
    "SetCommand",
    "CreateCommand",
    "ScriptEvaluate",
    "BsonDocument",
    "JsonCommand",
    ".Find",
    "RestService",
    "RestClient",
    "RestRequest",
    "FromSqlRaw",
    "ExecuteSqlRaw",
    "SqlQueryRaw",
    "ExecuteSqlCommand",
    "SqlQuery",
    "Command(",
    "DataAdapter(",
    "ExecuteReader",
    "ExecuteNonQuery",
    "ExecuteScalar",
    ".Query",
    ".Execute",
    "Html.Raw",
    "HtmlString(",
    "MarkupString(",
    "NavigateTo",
    "Redirect",
    "Content(",
    "Text(",
    "Response.Write",
    ".Write(",
    "WriteAsync",
    "WriteFile",
    "TransmitFile",
    "PhysicalFile",
    "MapPath",
    "Process.Start",
    "ProcessStartInfo",
    "File.",
    "Directory.",
    "FileStream(",
    "FileInfo(",
    "DirectoryInfo(",
    "HttpClient",
    "WebClient",
    "WebRequest",
    "HttpRequestMessage(",
    "Async(",
    "Download",
    "Deserialize",
    "ReadObject",
    "JavaScriptSerializer",
    "TypeNameHandling",
    "LoadXml",
    ".Load(",
    "XmlReader",
    "SelectNodes",
    "SelectSingleNode",
    "XPath",
    "DirectorySearcher",
    "DirectoryEntry",
    "SearchRequest(",
    "MD5",
    "SHA1",
    "DES",
    "RC2",
    "HashAlgorithm.Create",
];

// ---------------------------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------------------------

/// Strips a trailing balanced generic argument list (`Query<User>` -> `Query`).
fn strip_generic(s: &str) -> &str {
    let t = s.trim();
    if !t.ends_with('>') {
        return t;
    }
    let mut depth = 0i32;
    for (i, ch) in t.char_indices().rev() {
        match ch {
            '>' => depth += 1,
            '<' => {
                depth -= 1;
                if depth == 0 {
                    return t[..i].trim_end();
                }
            }
            _ => {}
        }
    }
    t
}

/// Simple method name without generic arguments.
fn base_method(mname: &str) -> &str {
    strip_generic(mname)
}

/// Byte index of the last top-level member separator (`.` / `?.`) outside brackets/strings.
fn last_separator(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut last = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\\' {
                i += 1;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'(' | b'[' | b'<' | b'{' => depth += 1,
                b')' | b']' | b'>' | b'}' => depth -= 1,
                b'.' if depth == 0 => last = Some(i),
                _ => {}
            }
        }
        i += 1;
    }
    last
}

/// Receiver expression of a call (`Request.Query.Get` -> `Request.Query`), `""` when bare.
fn receiver(func_txt: &str) -> &str {
    let f = strip_generic(func_txt.trim());
    let f = f.strip_prefix("new ").unwrap_or(f).trim();
    match last_separator(f) {
        Some(i) => f[..i].trim_end_matches(['?', '!']).trim(),
        None => "",
    }
}

/// Last member segment of an expression with index/call/null-forgiving suffixes removed.
fn last_segment(expr: &str) -> &str {
    let e = expr.trim();
    let seg = match last_separator(e) {
        Some(i) => &e[i + 1..],
        None => e,
    };
    let seg = seg.split(['[', '(']).next().unwrap_or(seg);
    strip_generic(
        seg.trim_end_matches(['?', '!'])
            .trim()
            .trim_start_matches('@'),
    )
}

/// Simple type name of an object-creation callee (`new System.Data.SqlClient.SqlCommand`).
fn simple_type(func_txt: &str) -> &str {
    let f = func_txt.trim();
    let f = f.strip_prefix("new ").unwrap_or(f).trim();
    last_segment(f)
}

fn is_ctor_of(func_txt: &str, mname: &str, types: &[&str]) -> bool {
    let ty = simple_type(func_txt);
    let ty = if ty.is_empty() {
        base_method(mname)
    } else {
        ty
    };
    types.contains(&ty) && (ty == base_method(mname) || func_txt.trim_start().starts_with("new "))
}

/// Bare controller/endpoint helper call (`Redirect(url)`, `this.Content(...)`, `Results.X`).
fn is_result_helper_receiver(recv: &str) -> bool {
    matches!(
        recv,
        "" | "this" | "base" | "Results" | "TypedResults" | "Controller" | "ControllerBase"
    )
}

fn is_response_receiver(recv: &str) -> bool {
    let seg = last_segment(recv);
    seg == "Response" || seg == "response" || seg == "res" || seg == "resp"
}

fn is_request_object(seg: &str) -> bool {
    let lower = seg.to_ascii_lowercase();
    lower.ends_with("request") || lower == "req"
}

fn lower_contains_any(s: &str, needles: &[&str]) -> bool {
    let lower = s.to_ascii_lowercase();
    needles.iter().any(|n| lower.contains(n))
}

fn type_or_recv_is(recv_type: Option<&str>, recv: &str, names: &[&str]) -> bool {
    if let Some(t) = recv_type {
        let t = strip_generic(t.rsplit('.').next().unwrap_or(t));
        if names.contains(&t) {
            return true;
        }
    }
    let lower = recv.to_ascii_lowercase();
    names
        .iter()
        .any(|n| recv.contains(n) || lower.contains(&n.to_ascii_lowercase()))
}

/// Constant-string view of argument `idx` (folded value first, raw literal text second).
fn arg_text_contains(
    args: &[AbstractValue],
    raw_args: &[&str],
    idx: usize,
    needles: &[&str],
) -> bool {
    if let Some(AbstractValue::ConstStr(s)) = args.get(idx) {
        if lower_contains_any(s, needles) {
            return true;
        }
    }
    raw_args
        .get(idx)
        .is_some_and(|r| lower_contains_any(r, needles))
}

fn raw_any_contains(raw_args: &[&str], needles: &[&str]) -> bool {
    raw_args.iter().any(|r| contains_any(r, needles))
}

/// `$"..."` / `$@"..."` / `@$"..."` interpolated literal (EF converts it to parameters).
fn is_interpolated_literal(raw: Option<&&str>) -> bool {
    raw.is_some_and(|r| {
        let t = r.trim();
        t.starts_with("$\"") || t.starts_with("$@\"") || t.starts_with("@$\"")
    })
}

/// True when the raw URL expression starts with a fixed `http://host/` or `https://host/`
/// prefix (dynamic path/query segments on a compile-time-constant host are not SSRF).
fn is_fixed_host_url(raw: Option<&&str>) -> bool {
    let Some(r) = raw else {
        return false;
    };
    let t = r.trim().trim_start_matches(['$', '@']);
    let Some(after_quote) = t.strip_prefix('"') else {
        return false;
    };
    let rest = after_quote
        .strip_prefix("https://")
        .or_else(|| after_quote.strip_prefix("http://"));
    let Some(rest) = rest else {
        return false;
    };
    let Some(slash) = rest.find('/') else {
        return false;
    };
    let host = &rest[..slash];
    !host.is_empty() && !host.contains(['{', '}', '"', '+', '@', ' ', '\t'])
}

/// True when receiver/type is an actual .NET HTTP client (`HttpClient`, `WebClient`, `RestClient`),
/// never an arbitrary typed API client such as `orderClient` or `userClient`.
fn is_http_client_receiver(recv_type: Option<&str>, recv: &str) -> bool {
    if type_or_recv_is(
        recv_type,
        recv,
        &[
            "HttpClient",
            "WebClient",
            "RestClient",
            "IHttpClientFactory",
        ],
    ) {
        return true;
    }
    let seg_l = last_segment(recv)
        .trim_start_matches('_')
        .to_ascii_lowercase();
    matches!(
        seg_l.as_str(),
        "http"
            | "httpclient"
            | "http_client"
            | "webclient"
            | "web_client"
            | "restclient"
            | "rest_client"
            | "wc"
    )
}

fn hit(
    cwe: &'static str,
    rule_id: &'static str,
    message: &'static str,
    scope: SinkArgScope,
) -> Option<FrameworkSinkHit> {
    Some(FrameworkSinkHit {
        cwe,
        mask: cwe_to_mask(cwe),
        rule_id,
        message,
        scope,
    })
}

// ---------------------------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------------------------

/// True when a parameter declaration (`[FromQuery] string id`, `[FromQuery(Name = "q")] string
/// q`, `[Microsoft.AspNetCore.Mvc.FromBody] Dto body`) binds attacker-controlled data.
/// `[FromServices]`/`[FromKeyedServices]` and coerced numeric/bool/Guid/date types are never sources.
pub(crate) fn is_cs_source_param(param_text: &str) -> bool {
    let mut has_source_attr = false;
    let mut rest = param_text;
    let mut after_last_attr = param_text;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let close = after.find(']').unwrap_or(after.len());
        let attr_list = &after[..close];
        for attr in attr_list.split(',') {
            let name = attr.split('(').next().unwrap_or(attr).trim();
            let name = name.rsplit('.').next().unwrap_or(name).trim();
            let name = name.strip_suffix("Attribute").unwrap_or(name);
            if SOURCE_PARAM_ATTRS.contains(&name) {
                has_source_attr = true;
            }
        }
        let next_idx = (close + 1).min(after.len());
        after_last_attr = &after[next_idx..];
        rest = after_last_attr;
    }
    if !has_source_attr {
        return false;
    }
    !param_has_safe_type(after_last_attr)
}

/// True when the type token following the attributes is a coerced primitive/Guid/date type.
fn param_has_safe_type(after_attrs: &str) -> bool {
    let mut tokens = after_attrs.split_whitespace().peekable();
    while let Some(&tok) = tokens.peek() {
        if matches!(
            tok,
            "public"
                | "private"
                | "protected"
                | "internal"
                | "required"
                | "readonly"
                | "in"
                | "out"
                | "ref"
                | "params"
        ) {
            tokens.next();
        } else {
            break;
        }
    }
    let Some(ty) = tokens.next() else {
        return false;
    };
    let ty = ty.trim_end_matches('?');
    let ty = ty.strip_prefix("System.").unwrap_or(ty);
    if let Some(inner) = ty
        .strip_prefix("Nullable<")
        .and_then(|s| s.strip_suffix('>'))
    {
        let inner = inner.strip_prefix("System.").unwrap_or(inner);
        return SAFE_PARAM_TYPES.contains(&inner);
    }
    SAFE_PARAM_TYPES.contains(&ty)
}

/// True when a member-access / element-access expression reads attacker-controlled request
/// data: `Request.Query["id"]`, `HttpContext.Request.Form["x"]`, `Request.QueryString["q"]`,
/// `Request["q"]` (WebForms indexer), `req.Headers["X"]` (Carter), `this.Request.Cookies`.
pub(crate) fn is_cs_source_member(member_txt: &str) -> bool {
    let compact: String = member_txt.chars().filter(|c| !c.is_whitespace()).collect();
    let segments = split_top_level_segments(&compact);
    for (i, seg) in segments.iter().enumerate() {
        let name = seg
            .split('[')
            .next()
            .unwrap_or(seg)
            .trim_end_matches(['?', '!']);
        if !is_request_object(name) {
            continue;
        }
        // `Request["q"]` (System.Web indexer reads QueryString/Form/Cookies/ServerVariables).
        if seg.contains('[') && name == "Request" {
            return true;
        }
        if let Some(next) = segments.get(i + 1) {
            let member = next.split(['[', '(']).next().unwrap_or(next);
            if SOURCE_REQUEST_MEMBERS.contains(&member.trim_end_matches(['?', '!'])) {
                return true;
            }
        }
    }
    // MassTransit `context.Message` (consumed broker message) is externally supplied.
    if segments.len() >= 2
        && segments[segments.len() - 1] == "Message"
        && matches!(
            segments[segments.len() - 2],
            "context" | "ctx" | "consumeContext"
        )
    {
        return true;
    }
    // Blazor `NavigationManager.Uri` holds the attacker-controlled current URL.
    segments.len() >= 2
        && segments[segments.len() - 1] == "Uri"
        && lower_contains_any(segments[segments.len() - 2], &["navigation", "navmanager"])
}

fn split_top_level_segments(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = first_top_level_separator(rest) {
        out.push(&rest[..i]);
        rest = &rest[i + 1..];
    }
    out.push(rest);
    out.into_iter()
        .map(|p| p.trim_end_matches('?'))
        .filter(|p| !p.is_empty())
        .collect()
}

fn first_top_level_separator(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_str = false;
    let mut prev = 0u8;
    for (i, b) in s.bytes().enumerate() {
        if in_str {
            if b == b'"' && prev != b'\\' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'(' | b'[' | b'<' => depth += 1,
                b')' | b']' | b'>' => depth -= 1,
                b'.' if depth == 0 => return Some(i),
                _ => {}
            }
        }
        prev = b;
    }
    None
}

/// True when a call returns attacker-controlled request data:
/// `Request.ReadFormAsync()`, `Request.QueryString.Get("q")`, `Request.Form.GetValues("x")`,
/// `req.Bind<T>()` (Nancy/Carter), `Request.GetParam("x")` (ServiceStack),
/// `Query<int>("id")`/`Route<string>("slug")` (FastEndpoints), `Request.Content.ReadAsStringAsync()`.
pub(crate) fn is_cs_source_call(func_txt: &str, mname: &str) -> bool {
    let m = base_method(mname);
    let recv = receiver(func_txt);
    if is_request_object(last_segment(recv)) && SOURCE_REQUEST_METHODS.contains(&m) {
        return true;
    }
    // Nancy module `this.Bind<T>()` / FastEndpoints endpoint `Query<T>("id")`, `Route<T>("id")`.
    if matches!(recv, "" | "this" | "base")
        && matches!(m, "Bind" | "BindTo" | "Query" | "Route" | "Form")
        && func_txt.contains('<')
    {
        return true;
    }
    // Any data accessor on a request collection (`Request.Query.Get`, `Request.Body.AsString`).
    if !recv.is_empty() && is_cs_source_member(recv) {
        return !NON_DATA_COLLECTION_METHODS.contains(&m);
    }
    false
}

// ---------------------------------------------------------------------------------------------
// Sanitizers
// ---------------------------------------------------------------------------------------------

/// CWE-typed sanitizer mask for a call, or `None` when the call is not a modeled sanitizer.
/// An HTML encoder never sanitizes SQLi / CMDi / Path; a file-name extractor never XSS.
pub(crate) fn cs_sanitizer_mask(func_txt: &str, mname: &str) -> Option<u16> {
    let m = base_method(mname);
    let recv = receiver(func_txt);
    let seg = last_segment(recv);
    let encoder_owner = matches!(
        seg,
        "HttpUtility"
            | "WebUtility"
            | "AntiXssEncoder"
            | "Encoder"
            | "Server"
            | "HttpServerUtility"
            | "Sanitizer"
    );
    match m {
        "HtmlEncode"
        | "HtmlAttributeEncode"
        | "XmlEncode"
        | "XmlAttributeEncode"
        | "HtmlFormUrlEncode"
            if encoder_owner =>
        {
            Some(CWE_MASK_XSS)
        }
        "UrlEncode" if encoder_owner => Some(CWE_MASK_XSS | CWE_MASK_CRLF),
        // UrlPathEncode encodes only spaces and non-ASCII bytes — `<script>` passes through!
        "UrlPathEncode" if encoder_owner => Some(CWE_MASK_CRLF),
        "Encode" if recv.contains("HtmlEncoder") => Some(CWE_MASK_XSS),
        "Encode" if recv.contains("UrlEncoder") => Some(CWE_MASK_XSS | CWE_MASK_CRLF),
        "EscapeDataString" if seg == "Uri" => Some(CWE_MASK_XSS | CWE_MASK_CRLF),
        "Escape" if seg == "SecurityElement" => Some(CWE_MASK_XSS),
        "Sanitize" | "SanitizeDocument"
            if lower_contains_any(recv, &["htmlsanitizer"]) || seg == "Sanitizer" =>
        {
            Some(CWE_MASK_XSS)
        }
        // Only LDAP filter encoding escapes `*()` (DN encoders do not).
        "LdapFilterEncode" => Some(CWE_MASK_LDAPI),
        "Parse"
            if matches!(
                seg,
                "int"
                    | "long"
                    | "short"
                    | "byte"
                    | "uint"
                    | "ulong"
                    | "Int16"
                    | "Int32"
                    | "Int64"
                    | "UInt32"
                    | "UInt64"
                    | "Guid"
                    | "decimal"
                    | "Decimal"
                    | "double"
                    | "Double"
                    | "float"
                    | "Single"
                    | "bool"
                    | "Boolean"
            ) =>
        {
            Some(CWE_MASK_ALL_INJECTION)
        }
        "ToInt16" | "ToInt32" | "ToInt64" | "ToUInt32" | "ToUInt64" | "ToDouble" | "ToDecimal"
        | "ToBoolean"
            if seg == "Convert" =>
        {
            Some(CWE_MASK_ALL_INJECTION)
        }
        _ => None,
    }
}

/// True when a call is a path normalizer (`Path.GetFullPath`), NOT a standalone path sanitizer
/// (a subsequent prefix check promotes normalized paths to `Sanitized(CWE_MASK_PATH)`).
pub(crate) fn is_cs_path_normalizer(func_txt: &str, mname: &str) -> bool {
    base_method(mname) == "GetFullPath" && last_segment(receiver(func_txt)) == "Path"
}

// ---------------------------------------------------------------------------------------------
// Sinks
// ---------------------------------------------------------------------------------------------

/// Matches a C# / .NET framework security sink.
///
/// `recv_type` is the receiver's declared simple/qualified type when known (`XmlDocument`,
/// `BinaryFormatter`, `HttpClient`); when `None`, receiver text heuristics apply.
pub(crate) fn match_cs_sink(
    func_txt: &str,
    mname: &str,
    recv_type: Option<&str>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    let m = base_method(mname);
    let recv = receiver(func_txt);
    match_cs_orm_nosql(func_txt, m, recv, args, raw_args)
        .or_else(|| match_cs_sql(func_txt, m, recv, recv_type, raw_args))
        .or_else(|| match_cs_web(func_txt, m, recv, recv_type, args, raw_args))
        .or_else(|| match_cs_io(func_txt, m, recv, recv_type, raw_args))
        .or_else(|| match_cs_deser_xml(func_txt, m, recv, recv_type, raw_args))
        .or_else(|| match_cs_ldap_crypto(func_txt, m, recv, recv_type, raw_args))
}

/// NHibernate, ServiceStack.OrmLite, Linq2DB, Marten, Npgsql data sources, MongoDB.Driver,
/// StackExchange.Redis and outbound REST clients (Refit / RestSharp).
fn match_cs_orm_nosql(
    func_txt: &str,
    m: &str,
    recv: &str,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const SQL: &str = "otto.verifier.csharp.sql-injection";
    const NOSQL: &str = "otto.verifier.csharp.nosql-injection";
    const SSRF: &str = "otto.verifier.csharp.ssrf";
    let seg = last_segment(recv);
    let has_args = !args.is_empty() || !raw_args.is_empty();
    let raw0 = raw_args.first().copied().unwrap_or("");
    let is_session =
        lower_contains_any(seg, &["session"]) && !lower_contains_any(seg, NON_SQL_RECVS);
    let is_redis = lower_contains_any(seg, &["redis"]);
    let db_like = (lower_contains_any(seg, &["conn", "db"]) || is_session)
        && !lower_contains_any(seg, NON_SQL_RECVS);
    match m {
        // NHibernate native SQL / HQL text (`session.Query<T>()` LINQ takes no string).
        "CreateSQLQuery" => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches NHibernate CreateSQLQuery.",
                SinkArgScope::Index(0),
            );
        }
        "CreateQuery" if is_session => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted HQL reaches NHibernate ISession.CreateQuery.",
                SinkArgScope::Index(0),
            );
        }
        // ServiceStack.OrmLite raw SQL helpers.
        "SqlList" | "SqlListAsync" | "SqlColumn" | "SqlColumnAsync" | "SqlScalar"
        | "SqlScalarAsync" | "ExecuteSql" | "ExecuteSqlAsync" => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches ServiceStack.OrmLite raw SQL API.",
                SinkArgScope::Index(0),
            );
        }
        // OrmLite `db.Select<T>("Age > " + x)` string overload (typed expressions/lambdas are safe).
        "Select" | "SelectAsync" | "Single" | "SingleAsync"
            if db_like && raw0.contains('"') && !raw0.contains("=>") =>
        {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL fragment reaches OrmLite Select/Single string overload.",
                SinkArgScope::Index(0),
            );
        }
        // Linq2DB `db.SetCommand(sql)`; Npgsql `dataSource.CreateCommand(sql)`.
        "SetCommand" => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches Linq2DB SetCommand.",
                SinkArgScope::Index(0),
            );
        }
        "CreateCommand" if has_args && lower_contains_any(seg, &["source"]) => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches NpgsqlDataSource.CreateCommand.",
                SinkArgScope::Index(0),
            );
        }
        // Marten `session.Query<T>("where data ->> 'x' = ...")` raw SQL (no-arg LINQ is safe).
        "Query" | "QueryAsync" if is_session && has_args && !raw0.contains("=>") => {
            return hit(
                "CWE-89",
                SQL,
                "Tainted SQL reaches Marten session raw Query.",
                SinkArgScope::Index(0),
            );
        }
        "ScriptEvaluate" | "ScriptEvaluateAsync" => {
            return hit(
                "CWE-94",
                "otto.verifier.csharp.redis-lua-injection",
                "Tainted Lua script text reaches StackExchange.Redis ScriptEvaluate (keys/values are safe).",
                SinkArgScope::Index(0),
            );
        }
        "Execute" | "ExecuteAsync" if is_redis => {
            return hit(
                "CWE-943",
                NOSQL,
                "Tainted command name reaches StackExchange.Redis Execute.",
                SinkArgScope::Index(0),
            );
        }
        "Parse" if seg == "BsonDocument" => {
            return hit(
                "CWE-943",
                NOSQL,
                "Tainted JSON parsed into a MongoDB filter document.",
                SinkArgScope::Index(0),
            );
        }
        "Find"
        | "FindAsync"
        | "FindSync"
        | "CountDocuments"
        | "CountDocumentsAsync"
        | "DeleteOne"
        | "DeleteMany"
        | "DeleteOneAsync"
        | "DeleteManyAsync"
            if lower_contains_any(seg, &["collection", "coll"])
                && raw0.contains('"')
                && !raw0.contains("=>")
                && !raw0.contains("Builders") =>
        {
            return hit(
                "CWE-943",
                NOSQL,
                "Tainted JSON string filter reaches MongoDB.Driver collection query.",
                SinkArgScope::Index(0),
            );
        }
        "For" if seg == "RestService" && !is_fixed_host_url(raw_args.first()) => {
            return hit(
                "CWE-918",
                SSRF,
                "Tainted base URL reaches Refit RestService.For.",
                SinkArgScope::Index(0),
            );
        }
        _ => {}
    }
    if is_ctor_of(func_txt, m, &["BsonDocument"]) && raw0.contains("$where") {
        return hit(
            "CWE-94",
            "otto.verifier.csharp.mongodb-where-injection",
            "Tainted JavaScript reaches a MongoDB $where filter.",
            SinkArgScope::Index(1),
        );
    }
    if is_ctor_of(func_txt, m, &["JsonCommand", "BsonDocumentCommand"]) {
        return hit(
            "CWE-943",
            NOSQL,
            "Tainted JSON reaches a MongoDB database command.",
            SinkArgScope::Index(0),
        );
    }
    if is_ctor_of(func_txt, m, &["RestClient", "RestRequest"])
        && has_args
        && !is_fixed_host_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches RestSharp RestClient/RestRequest.",
            SinkArgScope::Index(0),
        );
    }
    None
}

/// EF Core / EF6, Dapper and ADO.NET (SQL template argument only, never bound parameters).
fn match_cs_sql(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.csharp.sql-injection";
    match m {
        // Parameterized FormattableString APIs: never sinks.
        "FromSqlInterpolated"
        | "ExecuteSqlInterpolated"
        | "ExecuteSqlInterpolatedAsync"
        | "FromSql" => return None,
        "FromSqlRaw" | "ExecuteSqlRaw" | "ExecuteSqlRawAsync" | "SqlQueryRaw" => {
            return hit(
                "CWE-89",
                RULE,
                "Tainted SQL reaches Entity Framework raw SQL API (FromSqlRaw/ExecuteSqlRaw).",
                SinkArgScope::Index(0),
            );
        }
        // EF Core 2 / EF6 overloads: an interpolated literal binds as FormattableString.
        "ExecuteSqlCommand" | "ExecuteSqlCommandAsync" | "SqlQuery"
            if (m != "SqlQuery" || recv.contains("Database"))
                && !is_interpolated_literal(raw_args.first()) =>
        {
            return hit(
                "CWE-89",
                RULE,
                "Tainted SQL reaches Entity Framework ExecuteSqlCommand/SqlQuery.",
                SinkArgScope::Index(0),
            );
        }
        _ => {}
    }
    if is_ctor_of(func_txt, m, ADO_COMMAND_TYPES) {
        return hit(
            "CWE-89",
            RULE,
            "Tainted SQL reaches an ADO.NET command/data-adapter constructor.",
            SinkArgScope::Index(0),
        );
    }
    if DAPPER_METHODS.contains(&m) {
        if recv == "SqlMapper" {
            return hit(
                "CWE-89",
                RULE,
                "Tainted SQL template reaches Dapper SqlMapper.",
                SinkArgScope::Index(1),
            );
        }
        let seg = last_segment(recv);
        let is_conn = (recv_type
            .is_some_and(|t| t.contains("Connection") || t.contains("Transaction"))
            || lower_contains_any(seg, &["conn", "cnn", "transaction"])
            || matches!(seg, "db" | "_db" | "Db" | "database" | "_database"))
            && !lower_contains_any(seg, NON_SQL_RECVS);
        if is_conn {
            return hit(
                "CWE-89",
                RULE,
                "Tainted SQL template reaches Dapper query/execute (bound parameters are safe).",
                SinkArgScope::Index(0),
            );
        }
    }
    if matches!(
        m,
        "ExecuteReader"
            | "ExecuteReaderAsync"
            | "ExecuteNonQuery"
            | "ExecuteNonQueryAsync"
            | "ExecuteScalar"
            | "ExecuteScalarAsync"
            | "Fill"
    ) {
        let is_cmd = recv_type
            .is_some_and(|t| t.ends_with("Command") || t.ends_with("DataAdapter"))
            || lower_contains_any(last_segment(recv), &["cmd", "command", "adapter"]);
        if is_cmd {
            return hit(
                "CWE-89",
                RULE,
                "ADO.NET command built from tainted SQL is executed.",
                SinkArgScope::Receiver,
            );
        }
    }
    None
}

/// ASP.NET Core, WebForms, Razor/Blazor, Nancy, ServiceStack response sinks.
fn match_cs_web(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const XSS: &str = "otto.verifier.csharp.xss";
    const REDIRECT: &str = "otto.verifier.csharp.open-redirect";
    const PATH: &str = "otto.verifier.csharp.path-traversal";
    let html_types = ["text/html", "application/xhtml", "mediatypenames.text.html"];
    match m {
        // `LocalRedirect*` rejects non-local URLs; `RedirectToAction`/`RedirectToPage` are routed.
        "LocalRedirect"
        | "LocalRedirectPermanent"
        | "RedirectToAction"
        | "RedirectToPage"
        | "RedirectToRoute" => None,
        "Redirect"
        | "RedirectPermanent"
        | "RedirectPreserveMethod"
        | "RedirectPermanentPreserveMethod"
            if is_result_helper_receiver(recv)
                || is_response_receiver(recv)
                || last_segment(recv) == "HttpResult" =>
        {
            hit(
                "CWE-601",
                REDIRECT,
                "Tainted URL reaches an HTTP redirect.",
                SinkArgScope::Index(0),
            )
        }
        "AsRedirect" => hit(
            "CWE-601",
            REDIRECT,
            "Tainted URL reaches Nancy Response.AsRedirect.",
            SinkArgScope::Index(0),
        ),
        "NavigateTo"
            if type_or_recv_is(recv_type, recv, &["NavigationManager"])
                || lower_contains_any(recv, &["navigation", "navmanager"]) =>
        {
            hit(
                "CWE-601",
                REDIRECT,
                "Tainted URL reaches Blazor NavigationManager.NavigateTo.",
                SinkArgScope::Index(0),
            )
        }
        "Raw" if last_segment(recv) == "Html" || recv.ends_with("HtmlHelper") => hit(
            "CWE-79",
            XSS,
            "Tainted value rendered unencoded via Razor Html.Raw.",
            SinkArgScope::Index(0),
        ),
        "Content" | "Text"
            if is_result_helper_receiver(recv)
                && arg_text_contains(args, raw_args, 1, &html_types) =>
        {
            hit(
                "CWE-79",
                XSS,
                "Tainted value returned as text/html content.",
                SinkArgScope::Index(0),
            )
        }
        "Write" | "WriteAsync"
            if is_response_receiver(recv) || recv.ends_with("Response.Output") =>
        {
            hit(
                "CWE-79",
                XSS,
                "Tainted value written raw to the HTTP response.",
                SinkArgScope::All,
            )
        }
        "WriteFile" | "TransmitFile" | "SendFileAsync" if is_response_receiver(recv) => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches HTTP response file transmission.",
            SinkArgScope::Index(0),
        ),
        "PhysicalFile" if is_result_helper_receiver(recv) => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches PhysicalFile result.",
            SinkArgScope::Index(0),
        ),
        "MapPath" if matches!(last_segment(recv), "Server" | "HostingEnvironment") => hit(
            "CWE-22",
            PATH,
            "Tainted path reaches Server.MapPath.",
            SinkArgScope::Index(0),
        ),
        _ => {
            if is_ctor_of(func_txt, m, &["HtmlString", "MarkupString"]) {
                return hit(
                    "CWE-79",
                    XSS,
                    "Tainted value wrapped as trusted HtmlString/MarkupString.",
                    SinkArgScope::Index(0),
                );
            }
            if is_ctor_of(func_txt, m, &["RedirectResult"]) {
                return hit(
                    "CWE-601",
                    REDIRECT,
                    "Tainted URL reaches RedirectResult.",
                    SinkArgScope::Index(0),
                );
            }
            if is_ctor_of(func_txt, m, &["PhysicalFileResult"]) {
                return hit(
                    "CWE-22",
                    PATH,
                    "Tainted path reaches PhysicalFileResult.",
                    SinkArgScope::Index(0),
                );
            }
            None
        }
    }
}

/// System.Diagnostics.Process, System.IO and HttpClient / WebClient / WebRequest.
fn match_cs_io(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const CMD: &str = "otto.verifier.csharp.command-injection";
    const PATH: &str = "otto.verifier.csharp.path-traversal";
    const SSRF: &str = "otto.verifier.csharp.ssrf";
    let seg = last_segment(recv);
    if m == "Start" && seg == "Process" {
        return hit(
            "CWE-78",
            CMD,
            "Tainted command reaches System.Diagnostics.Process.Start.",
            SinkArgScope::All,
        );
    }
    if is_ctor_of(func_txt, m, &["ProcessStartInfo"]) {
        return hit(
            "CWE-78",
            CMD,
            "Tainted command reaches ProcessStartInfo.",
            SinkArgScope::All,
        );
    }
    if seg == "File" || seg == "Directory" {
        let multi_path = matches!(m, "Copy" | "Move" | "Replace");
        let dir_search = seg == "Directory"
            && matches!(
                m,
                "GetFiles" | "GetDirectories" | "EnumerateFiles" | "EnumerateDirectories"
            );
        let dir_op = seg == "Directory" && matches!(m, "Delete" | "CreateDirectory");
        if multi_path || dir_search {
            return hit(
                "CWE-22",
                PATH,
                "Tainted path reaches System.IO copy/move/search.",
                SinkArgScope::All,
            );
        }
        if dir_op || (seg == "File" && FILE_PATH_METHODS.contains(&m)) {
            return hit(
                "CWE-22",
                PATH,
                "Tainted path reaches System.IO file API.",
                SinkArgScope::Index(0),
            );
        }
        return None;
    }
    if is_ctor_of(func_txt, m, &["FileStream", "FileInfo", "DirectoryInfo"]) {
        return hit(
            "CWE-22",
            PATH,
            "Tainted path reaches System.IO stream/info constructor.",
            SinkArgScope::Index(0),
        );
    }
    if is_http_client_receiver(recv_type, recv)
        && (HTTP_CLIENT_METHODS.contains(&m) || WEB_CLIENT_METHODS.contains(&m))
        && !is_fixed_host_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches an outbound HttpClient/WebClient request.",
            SinkArgScope::Index(0),
        );
    }
    if matches!(m, "Create" | "CreateHttp")
        && matches!(seg, "WebRequest" | "HttpWebRequest")
        && !is_fixed_host_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches WebRequest.Create.",
            SinkArgScope::Index(0),
        );
    }
    if is_ctor_of(func_txt, m, &["HttpRequestMessage"]) && !is_fixed_host_url(raw_args.get(1)) {
        return hit(
            "CWE-918",
            SSRF,
            "Tainted URL reaches HttpRequestMessage.",
            SinkArgScope::All,
        );
    }
    None
}

/// Unsafe deserialization and System.Xml (XXE / XPath injection).
fn match_cs_deser_xml(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const DESER: &str = "otto.verifier.csharp.unsafe-deserialization";
    const XXE: &str = "otto.verifier.csharp.xxe";
    const XPATH: &str = "otto.verifier.csharp.xpath-injection";
    if matches!(
        m,
        "Deserialize" | "UnsafeDeserialize" | "UnsafeDeserializeMethodResponse" | "ReadObject"
    ) && type_or_recv_is(recv_type, recv, UNSAFE_FORMATTERS)
    {
        return hit(
            "CWE-502",
            DESER,
            "Type-unsafe .NET formatter (BinaryFormatter/SoapFormatter/LosFormatter/...) deserializes data.",
            SinkArgScope::Unconditional,
        );
    }
    if is_ctor_of(func_txt, m, &["JavaScriptSerializer"])
        && raw_any_contains(raw_args, &["SimpleTypeResolver"])
    {
        return hit(
            "CWE-502",
            DESER,
            "JavaScriptSerializer with SimpleTypeResolver enables arbitrary type instantiation.",
            SinkArgScope::Unconditional,
        );
    }
    if matches!(
        m,
        "DeserializeObject" | "PopulateObject" | "Create" | "CreateDefault"
    ) && matches!(last_segment(recv), "JsonConvert" | "JsonSerializer")
        && raw_any_contains(
            raw_args,
            &[
                "TypeNameHandling.All",
                "TypeNameHandling.Auto",
                "TypeNameHandling.Objects",
                "TypeNameHandling.Arrays",
            ],
        )
    {
        return hit(
            "CWE-502",
            DESER,
            "Json.NET TypeNameHandling other than None enables polymorphic gadget deserialization.",
            SinkArgScope::Unconditional,
        );
    }
    // XmlDocument.XmlResolver defaults to null on .NET Framework 4.5.2+ and all .NET Core/.NET
    // versions, so Load/LoadXml is safe by default; only explicit DtdProcessing.Parse is XXE.
    let seg = last_segment(recv);
    if m == "Create" && seg == "XmlReader" && raw_any_contains(raw_args, &["DtdProcessing.Parse"]) {
        return hit(
            "CWE-611",
            XXE,
            "XmlReader created with DtdProcessing.Parse.",
            SinkArgScope::Unconditional,
        );
    }
    if matches!(m, "SelectNodes" | "SelectSingleNode") {
        return hit(
            "CWE-643",
            XPATH,
            "Tainted XPath expression reaches XmlNode.SelectNodes/SelectSingleNode.",
            SinkArgScope::Index(0),
        );
    }
    let is_nav = type_or_recv_is(recv_type, recv, &["XPathNavigator"])
        || lower_contains_any(seg, &["nav", "xpath"]);
    if matches!(m, "Select" | "Evaluate" | "Compile" | "Matches")
        && (is_nav || seg == "XPathExpression")
    {
        return hit(
            "CWE-643",
            XPATH,
            "Tainted XPath expression reaches XPathNavigator.Select/Evaluate.",
            SinkArgScope::Index(0),
        );
    }
    None
}

/// System.DirectoryServices LDAP queries and System.Security.Cryptography weak algorithms.
fn match_cs_ldap_crypto(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const LDAP: &str = "otto.verifier.csharp.ldap-injection";
    const HASH: &str = "otto.verifier.csharp.weak-hash";
    const CIPHER: &str = "otto.verifier.csharp.weak-cipher";
    if is_ctor_of(func_txt, m, &["DirectorySearcher"]) {
        return hit(
            "CWE-90",
            LDAP,
            "Tainted LDAP filter reaches DirectorySearcher.",
            SinkArgScope::All,
        );
    }
    if is_ctor_of(func_txt, m, &["DirectoryEntry"]) {
        return hit(
            "CWE-90",
            LDAP,
            "Tainted LDAP path reaches DirectoryEntry.",
            SinkArgScope::Index(0),
        );
    }
    if is_ctor_of(func_txt, m, &["SearchRequest"]) {
        return hit(
            "CWE-90",
            LDAP,
            "Tainted LDAP base/filter reaches SearchRequest.",
            SinkArgScope::All,
        );
    }
    if matches!(m, "FindOne" | "FindAll")
        && (type_or_recv_is(recv_type, recv, &["DirectorySearcher"])
            || lower_contains_any(last_segment(recv), &["search"]))
    {
        return hit(
            "CWE-90",
            LDAP,
            "DirectorySearcher with a tainted filter is executed.",
            SinkArgScope::Receiver,
        );
    }
    let seg = last_segment(recv);
    let weak_hash_owner = matches!(seg, "MD5" | "SHA1" | "MD5Cng" | "SHA1Cng");
    if weak_hash_owner && matches!(m, "Create" | "HashData" | "HashDataAsync") {
        return hit(
            "CWE-328",
            HASH,
            "Weak hash algorithm (MD5/SHA-1) used.",
            SinkArgScope::Unconditional,
        );
    }
    if m == "Create"
        && seg == "HashAlgorithm"
        && raw_any_contains(raw_args, &["\"MD5\"", "\"SHA1\"", "\"SHA-1\""])
    {
        return hit(
            "CWE-328",
            HASH,
            "Weak hash algorithm (MD5/SHA-1) requested by name.",
            SinkArgScope::Unconditional,
        );
    }
    if is_ctor_of(
        func_txt,
        m,
        &[
            "MD5CryptoServiceProvider",
            "SHA1Managed",
            "SHA1CryptoServiceProvider",
            "MD5Cng",
            "SHA1Cng",
        ],
    ) {
        return hit(
            "CWE-328",
            HASH,
            "Weak hash algorithm (MD5/SHA-1) instantiated.",
            SinkArgScope::Unconditional,
        );
    }
    let weak_cipher_owner = matches!(seg, "DES" | "RC2" | "TripleDES");
    if (weak_cipher_owner && m == "Create")
        || is_ctor_of(
            func_txt,
            m,
            &[
                "DESCryptoServiceProvider",
                "RC2CryptoServiceProvider",
                "TripleDESCryptoServiceProvider",
            ],
        )
    {
        return hit(
            "CWE-327",
            CIPHER,
            "Broken/weak cipher (DES/RC2/3DES) used.",
            SinkArgScope::Unconditional,
        );
    }
    None
}

/// Cheap prefilter: false means the source provably contains no modeled C# sink token.
pub(crate) fn might_contain_cs_sink(src: &str) -> bool {
    contains_any(src, SINK_TOKENS)
}

#[cfg(test)]
mod tests {
    use super::super::super::eval::{
        CWE_MASK_CMDI, CWE_MASK_DESER, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XPATHI,
        CWE_MASK_XXE,
    };
    use super::*;

    fn s(v: &str) -> AbstractValue {
        AbstractValue::ConstStr(v.to_string())
    }

    fn sink(func: &str, m: &str) -> Option<FrameworkSinkHit> {
        match_cs_sink(func, m, None, &[], &[])
    }

    fn sink_raw(func: &str, m: &str, raw: &[&str]) -> Option<FrameworkSinkHit> {
        let args: Vec<AbstractValue> = raw.iter().map(|_| AbstractValue::Tainted).collect();
        match_cs_sink(func, m, None, &args, raw)
    }

    fn cwe(h: Option<FrameworkSinkHit>) -> &'static str {
        h.map(|h| h.cwe).unwrap_or("none")
    }

    // 1. ASP.NET Core MVC / Minimal APIs
    #[test]
    fn aspnet_core_sources_sinks_and_encoders() {
        assert!(is_cs_source_param("[FromQuery] string id"));
        assert!(is_cs_source_param("[FromQuery(Name = \"q\")] string q"));
        assert!(is_cs_source_param(
            "[Microsoft.AspNetCore.Mvc.FromBody] UserDto body"
        ));
        assert!(is_cs_source_param("[FromRoute] string slug"));
        assert!(!is_cs_source_param("[FromRoute] int id"));
        assert!(!is_cs_source_param("[FromQuery] Guid? userId"));
        assert!(is_cs_source_param("[FromHeader(Name = \"X-Id\")] string h"));
        assert!(is_cs_source_param("[FromForm] IFormFile file"));
        assert!(!is_cs_source_param("[FromServices] IUserService svc"));
        assert!(!is_cs_source_param("string id"));
        assert!(is_cs_source_member("Request.Query[\"id\"]"));
        assert!(is_cs_source_member("HttpContext.Request.Form[\"x\"]"));
        assert!(is_cs_source_member("this.Request.Headers[\"User-Agent\"]"));
        assert!(is_cs_source_member("Request.Cookies[\"sid\"]"));
        assert!(!is_cs_source_member("Request.Method"));
        assert!(!is_cs_source_member("Response.Headers"));
        assert!(is_cs_source_call("Request.ReadFormAsync", "ReadFormAsync"));
        assert!(!is_cs_source_call(
            "Request.Query.ContainsKey",
            "ContainsKey"
        ));

        let h = match_cs_sink(
            "Content",
            "Content",
            None,
            &[AbstractValue::Tainted, s("text/html")],
            &[],
        );
        assert_eq!(cwe(h), "CWE-79");
        assert_eq!(h.unwrap().scope, SinkArgScope::Index(0));
        assert!(match_cs_sink(
            "Content",
            "Content",
            None,
            &[AbstractValue::Tainted, s("application/json")],
            &[]
        )
        .is_none());
        assert!(
            match_cs_sink("Content", "Content", None, &[AbstractValue::Tainted], &[]).is_none()
        );
        assert_eq!(
            cwe(sink_raw(
                "Results.Content",
                "Content",
                &["x", "\"text/html\""]
            )),
            "CWE-79"
        );
        assert_eq!(cwe(sink("Redirect", "Redirect")), "CWE-601");
        assert_eq!(cwe(sink("Results.Redirect", "Redirect")), "CWE-601");
        assert!(sink("LocalRedirect", "LocalRedirect").is_none());
        assert!(sink("RedirectToAction", "RedirectToAction").is_none());
        assert_eq!(cwe(sink("PhysicalFile", "PhysicalFile")), "CWE-22");
        assert_eq!(
            cs_sanitizer_mask("HtmlEncoder.Default.Encode", "Encode"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(
            cs_sanitizer_mask("UrlEncoder.Default.Encode", "Encode"),
            Some(CWE_MASK_XSS | CWE_MASK_CRLF)
        );
        let m = cs_sanitizer_mask("HtmlEncoder.Default.Encode", "Encode").unwrap();
        assert!(AbstractValue::Sanitized(m).is_tainted_for(CWE_MASK_SQLI));
        assert!(!AbstractValue::Sanitized(m).is_tainted_for(CWE_MASK_XSS));
    }

    // 2. ASP.NET WebForms / System.Web
    #[test]
    fn webforms_sources_sinks_and_encoders() {
        assert!(is_cs_source_member("Request.QueryString[\"q\"]"));
        assert!(is_cs_source_member("Request.Params[\"q\"]"));
        assert!(is_cs_source_member("Request[\"q\"]"));
        assert!(is_cs_source_member(
            "HttpContext.Current.Request.Form[\"name\"]"
        ));
        assert!(is_cs_source_call("Request.QueryString.Get", "Get"));
        assert!(is_cs_source_call("Request.Form.GetValues", "GetValues"));
        assert_eq!(cwe(sink("Response.Write", "Write")), "CWE-79");
        assert_eq!(
            sink("Response.Write", "Write").unwrap().scope,
            SinkArgScope::All
        );
        assert_eq!(
            cwe(sink("HttpContext.Current.Response.Write", "Write")),
            "CWE-79"
        );
        assert_eq!(cwe(sink("Response.Redirect", "Redirect")), "CWE-601");
        assert_eq!(cwe(sink("Server.MapPath", "MapPath")), "CWE-22");
        assert!(sink("writer.Write", "Write").is_none());
        assert_eq!(
            cs_sanitizer_mask("HttpUtility.HtmlEncode", "HtmlEncode"),
            Some(CWE_MASK_XSS)
        );
        // UrlPathEncode encodes only spaces & non-ASCII (`<script>` passes through) -> CRLF only!
        assert_eq!(
            cs_sanitizer_mask("HttpUtility.UrlPathEncode", "UrlPathEncode"),
            Some(CWE_MASK_CRLF)
        );
        assert_eq!(
            cs_sanitizer_mask(
                "HttpUtility.JavaScriptStringEncode",
                "JavaScriptStringEncode"
            ),
            None
        );
        assert_eq!(
            cs_sanitizer_mask("AntiXssEncoder.HtmlEncode", "HtmlEncode"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(
            cs_sanitizer_mask("Server.HtmlEncode", "HtmlEncode"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(cs_sanitizer_mask("MyHelper.HtmlEncode", "HtmlEncode"), None);
    }

    // 3. Entity Framework Core
    #[test]
    fn ef_core_raw_vs_interpolated() {
        for m in [
            "FromSqlRaw",
            "ExecuteSqlRaw",
            "ExecuteSqlRawAsync",
            "SqlQueryRaw",
        ] {
            let h = sink(&format!("db.Users.{m}"), m).unwrap();
            assert_eq!(h.cwe, "CWE-89");
            assert_eq!(h.mask, CWE_MASK_SQLI);
            assert_eq!(h.scope, SinkArgScope::Index(0));
            // Parameterized positional values beyond arg 0 are never checked.
            let args = [s("SELECT * FROM u WHERE id = {0}"), AbstractValue::Tainted];
            assert_eq!(
                h.relevant_args(None, &args),
                vec![s("SELECT * FROM u WHERE id = {0}")]
            );
        }
        for m in [
            "FromSqlInterpolated",
            "ExecuteSqlInterpolated",
            "ExecuteSqlInterpolatedAsync",
            "FromSql",
        ] {
            assert!(
                sink(&format!("db.Users.{m}"), m).is_none(),
                "{m} must be safe"
            );
        }
        assert_eq!(
            cwe(sink_raw(
                "db.Database.ExecuteSqlCommand",
                "ExecuteSqlCommand",
                &["\"DELETE \" + id"]
            )),
            "CWE-89"
        );
        assert!(sink_raw(
            "db.Database.ExecuteSqlCommand",
            "ExecuteSqlCommand",
            &["$\"DELETE {id}\""]
        )
        .is_none());
        assert_eq!(
            cwe(sink_raw(
                "ctx.Database.SqlQuery<User>",
                "SqlQuery<User>",
                &["sql"]
            )),
            "CWE-89"
        );
    }

    // 4. Dapper
    #[test]
    fn dapper_template_only() {
        let h = sink("conn.Query<User>", "Query<User>").unwrap();
        assert_eq!(h.scope, SinkArgScope::Index(0));
        let args = [s("SELECT * FROM u WHERE id = @id"), AbstractValue::Tainted];
        assert!(h
            .relevant_args(None, &args)
            .iter()
            .all(|v| v.is_provably_safe_for(CWE_MASK_SQLI)));
        for m in [
            "QueryAsync",
            "QueryFirst",
            "QuerySingle",
            "Execute",
            "ExecuteAsync",
        ] {
            assert_eq!(cwe(sink(&format!("connection.{m}"), m)), "CWE-89", "{m}");
        }
        assert_eq!(
            cwe(sink(
                "_db.QueryFirstOrDefaultAsync<User>",
                "QueryFirstOrDefaultAsync<User>"
            )),
            "CWE-89"
        );
        assert_eq!(
            sink("SqlMapper.Query", "Query").unwrap().scope,
            SinkArgScope::Index(1)
        );
        assert!(sink("_mediator.Execute", "Execute").is_none());
        assert!(sink("items.Query", "Query").is_none());
    }

    // 5. ADO.NET
    #[test]
    fn ado_net_commands() {
        for t in [
            "SqlCommand",
            "NpgsqlCommand",
            "MySqlCommand",
            "SqliteCommand",
            "OdbcCommand",
        ] {
            let h = sink(&format!("new {t}"), t).unwrap();
            assert_eq!(h.cwe, "CWE-89");
            assert_eq!(h.scope, SinkArgScope::Index(0));
        }
        assert_eq!(
            cwe(sink("new System.Data.SqlClient.SqlCommand", "SqlCommand")),
            "CWE-89"
        );
        assert_eq!(cwe(sink("new SqlDataAdapter", "SqlDataAdapter")), "CWE-89");
        let h = sink("cmd.ExecuteReader", "ExecuteReader").unwrap();
        assert_eq!(h.scope, SinkArgScope::Receiver);
        assert_eq!(
            cwe(sink("command.ExecuteNonQuery", "ExecuteNonQuery")),
            "CWE-89"
        );
        assert!(sink("reader.ExecuteReader", "ExecuteReader").is_none());
    }

    // 6. Razor / Blazor
    #[test]
    fn razor_blazor() {
        assert_eq!(cwe(sink("Html.Raw", "Raw")), "CWE-79");
        assert_eq!(cwe(sink("@Html.Raw", "Raw")), "CWE-79");
        assert_eq!(cwe(sink("new HtmlString", "HtmlString")), "CWE-79");
        assert_eq!(cwe(sink("new MarkupString", "MarkupString")), "CWE-79");
        assert_eq!(
            cwe(sink("NavigationManager.NavigateTo", "NavigateTo")),
            "CWE-601"
        );
        assert_eq!(cwe(sink("Nav.NavigateTo", "NavigateTo")), "none");
        assert_eq!(
            cwe(match_cs_sink(
                "Nav.NavigateTo",
                "NavigateTo",
                Some("NavigationManager"),
                &[],
                &[]
            )),
            "CWE-601"
        );
        assert!(is_cs_source_param(
            "[SupplyParameterFromQuery] public string Q { get; set; }"
        ));
        assert!(is_cs_source_member("NavigationManager.Uri"));
        assert!(sink("Json.Raw", "Raw").is_none());
    }

    // 7. Nancy / Carter / FastEndpoints / ServiceStack
    #[test]
    fn nancy_carter_fastendpoints_servicestack() {
        assert!(is_cs_source_member("this.Request.Query[\"name\"]"));
        assert!(is_cs_source_member("req.Query[\"id\"]"));
        assert!(is_cs_source_member("request.Form[\"x\"]"));
        assert!(is_cs_source_call("this.Bind<User>", "Bind<User>"));
        assert!(is_cs_source_call("req.Bind<User>", "Bind<User>"));
        assert!(is_cs_source_call(
            "req.BindAndValidate<User>",
            "BindAndValidate<User>"
        ));
        assert!(is_cs_source_call("Query<int>", "Query<int>"));
        assert!(is_cs_source_call("Route<string>", "Route<string>"));
        assert!(is_cs_source_call("base.Request.GetParam", "GetParam"));
        assert!(is_cs_source_call("Request.Body.AsString", "AsString"));
        assert_eq!(cwe(sink("Response.AsRedirect", "AsRedirect")), "CWE-601");
        assert_eq!(cwe(sink("HttpResult.Redirect", "Redirect")), "CWE-601");
        assert_eq!(cwe(sink("res.Redirect", "Redirect")), "CWE-601");
        assert!(sink("router.Redirect", "Redirect").is_none());
    }

    // 8. Process / System.IO / HttpClient / WebClient
    #[test]
    fn process_file_http() {
        let h = sink("Process.Start", "Start").unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-78", CWE_MASK_CMDI, SinkArgScope::All)
        );
        assert_eq!(
            cwe(sink("System.Diagnostics.Process.Start", "Start")),
            "CWE-78"
        );
        let psi = sink("new ProcessStartInfo", "ProcessStartInfo").unwrap();
        assert_eq!((psi.cwe, psi.scope), ("CWE-78", SinkArgScope::All));
        assert!(sink("timer.Start", "Start").is_none());
        for m in ["ReadAllText", "WriteAllText", "Open", "OpenRead", "Delete"] {
            assert_eq!(cwe(sink(&format!("File.{m}"), m)), "CWE-22", "{m}");
        }
        assert_eq!(sink("File.Copy", "Copy").unwrap().scope, SinkArgScope::All);
        assert_eq!(
            sink("File.Replace", "Replace").unwrap().scope,
            SinkArgScope::All
        );
        assert_eq!(
            cwe(sink("System.IO.File.ReadAllBytes", "ReadAllBytes")),
            "CWE-22"
        );
        assert_eq!(cwe(sink("new FileStream", "FileStream")), "CWE-22");
        assert_eq!(
            sink("Directory.GetFiles", "GetFiles").unwrap().scope,
            SinkArgScope::All
        );
        assert!(sink("File.Exists", "Exists").is_none());
        let h = sink("_httpClient.GetAsync", "GetAsync").unwrap();
        assert_eq!((h.cwe, h.mask), ("CWE-918", 0));
        assert!(
            h.mask == 0 && AbstractValue::Sanitized(CWE_MASK_ALL_INJECTION).is_tainted_for(h.mask)
        );
        // Arbitrary typed API clients must NOT fire SSRF; only actual HttpClient/WebClient/RestClient.
        assert!(sink("orderClient.GetAsync", "GetAsync").is_none());
        assert!(sink("userApiClient.GetAsync", "GetAsync").is_none());
        assert!(sink("client.GetStringAsync", "GetStringAsync").is_none());
        assert_eq!(
            cwe(match_cs_sink(
                "client.GetStringAsync",
                "GetStringAsync",
                Some("HttpClient"),
                &[AbstractValue::Tainted],
                &["url"],
            )),
            "CWE-918"
        );
        // Fixed-host URL prefixes (only path/query dynamic) must NOT fire SSRF.
        assert!(sink_raw(
            "_httpClient.GetAsync",
            "GetAsync",
            &["\"https://api.example.com/users/\" + id"]
        )
        .is_none());
        assert!(sink_raw(
            "_httpClient.GetAsync",
            "GetAsync",
            &["$\"https://api.example.com/users/{id}\""]
        )
        .is_none());
        assert_eq!(
            cwe(sink_raw(
                "_httpClient.GetAsync",
                "GetAsync",
                &["\"https://\" + host + \"/x\""]
            )),
            "CWE-918"
        );
        assert_eq!(
            cwe(sink("new WebClient().DownloadString", "DownloadString")),
            "CWE-918"
        );
        assert_eq!(cwe(sink("wc.DownloadString", "DownloadString")), "CWE-918");
        assert_eq!(cwe(sink("WebRequest.Create", "Create")), "CWE-918");
        assert!(sink("cache.GetAsync", "GetAsync").is_none());
        // Path.GetFileName("..") returns ".." -> NOT a CWE-22 sanitizer!
        assert_eq!(cs_sanitizer_mask("Path.GetFileName", "GetFileName"), None);
        assert_eq!(
            cs_sanitizer_mask("int.Parse", "Parse"),
            Some(CWE_MASK_ALL_INJECTION)
        );
        assert_eq!(
            cs_sanitizer_mask("Convert.ToInt32", "ToInt32"),
            Some(CWE_MASK_ALL_INJECTION)
        );
        assert_eq!(cs_sanitizer_mask("JsonDocument.Parse", "Parse"), None);
    }

    // 9. Deserialization
    #[test]
    fn deserialization() {
        let h = sink("new BinaryFormatter().Deserialize", "Deserialize").unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-502", CWE_MASK_DESER, SinkArgScope::Unconditional)
        );
        assert_eq!(
            cwe(sink("binaryFormatter.Deserialize", "Deserialize")),
            "CWE-502"
        );
        assert_eq!(
            cwe(match_cs_sink(
                "f.Deserialize",
                "Deserialize",
                Some("SoapFormatter"),
                &[],
                &[]
            )),
            "CWE-502"
        );
        assert_eq!(
            cwe(sink(
                "new NetDataContractSerializer().ReadObject",
                "ReadObject"
            )),
            "CWE-502"
        );
        assert_eq!(
            cwe(sink("losFormatter.Deserialize", "Deserialize")),
            "CWE-502"
        );
        assert!(sink("JsonSerializer.Deserialize<User>", "Deserialize<User>").is_none());
        assert_eq!(
            cwe(sink_raw(
                "new JavaScriptSerializer",
                "JavaScriptSerializer",
                &["new SimpleTypeResolver()"]
            )),
            "CWE-502"
        );
        assert!(sink("new JavaScriptSerializer", "JavaScriptSerializer").is_none());
        assert_eq!(
            cwe(sink_raw(
                "JsonConvert.DeserializeObject",
                "DeserializeObject",
                &[
                    "json",
                    "new JsonSerializerSettings { TypeNameHandling = TypeNameHandling.All }"
                ]
            )),
            "CWE-502"
        );
        assert!(sink_raw(
            "JsonConvert.DeserializeObject<User>",
            "DeserializeObject<User>",
            &["json"]
        )
        .is_none());
    }

    // 10. System.Xml
    #[test]
    fn system_xml() {
        // XmlDocument.XmlResolver defaults to null on .NET Core / .NET 5+ -> NOT flagged as XXE.
        assert!(sink("xmlDoc.LoadXml", "LoadXml").is_none());
        assert!(sink("doc.Load", "Load").is_none());
        assert!(match_cs_sink("d.Load", "Load", Some("XmlDocument"), &[], &[]).is_none());
        assert!(sink("Assembly.Load", "Load").is_none());
        assert!(sink("XDocument.Load", "Load").is_none());
        let h = sink("root.SelectNodes", "SelectNodes").unwrap();
        assert_eq!((h.cwe, h.mask), ("CWE-643", CWE_MASK_XPATHI));
        assert_eq!(cwe(sink("navigator.Select", "Select")), "CWE-643");
        assert_eq!(cwe(sink("nav.Evaluate", "Evaluate")), "CWE-643");
        assert_eq!(cwe(sink("XPathExpression.Compile", "Compile")), "CWE-643");
        assert!(
            sink("users.Select", "Select").is_none(),
            "LINQ Select is never XPath"
        );
        let xxe = sink_raw(
            "XmlReader.Create",
            "Create",
            &[
                "s",
                "new XmlReaderSettings { DtdProcessing = DtdProcessing.Parse }",
            ],
        )
        .unwrap();
        assert_eq!((xxe.cwe, xxe.mask), ("CWE-611", CWE_MASK_XXE));
        assert!(sink_raw("XmlReader.Create", "Create", &["s"]).is_none());
    }

    // 11. DirectoryServices & Cryptography
    #[test]
    fn ldap_and_crypto() {
        let h = sink("new DirectorySearcher", "DirectorySearcher").unwrap();
        assert_eq!(h.cwe, "CWE-90");
        assert_eq!(cwe(sink("new DirectoryEntry", "DirectoryEntry")), "CWE-90");
        assert_eq!(
            sink("searcher.FindAll", "FindAll").unwrap().scope,
            SinkArgScope::Receiver
        );
        assert_eq!(
            cs_sanitizer_mask("Encoder.LdapFilterEncode", "LdapFilterEncode"),
            Some(CWE_MASK_LDAPI)
        );
        assert_eq!(
            cs_sanitizer_mask(
                "Encoder.LdapDistinguishedNameEncode",
                "LdapDistinguishedNameEncode"
            ),
            None
        );
        assert_eq!(
            sink("new SearchRequest", "SearchRequest").unwrap().scope,
            SinkArgScope::All
        );
        for (f, m) in [
            ("MD5.Create", "Create"),
            ("SHA1.Create", "Create"),
            ("SHA1.HashData", "HashData"),
        ] {
            let h = sink(f, m).unwrap();
            assert_eq!((h.cwe, h.scope), ("CWE-328", SinkArgScope::Unconditional));
        }
        assert_eq!(
            cwe(sink(
                "new MD5CryptoServiceProvider",
                "MD5CryptoServiceProvider"
            )),
            "CWE-328"
        );
        assert_eq!(cwe(sink("DES.Create", "Create")), "CWE-327");
        assert_eq!(cwe(sink("RC2.Create", "Create")), "CWE-327");
        assert_eq!(
            cwe(sink(
                "new TripleDESCryptoServiceProvider",
                "TripleDESCryptoServiceProvider"
            )),
            "CWE-327"
        );
        assert!(sink("SHA256.Create", "Create").is_none());
        assert!(sink("Aes.Create", "Create").is_none());
        assert_eq!(
            cwe(sink_raw("HashAlgorithm.Create", "Create", &["\"MD5\""])),
            "CWE-328"
        );
    }

    #[test]
    fn orm_nosql_and_rest_clients() {
        let raw = |r: &[&str]| -> Vec<AbstractValue> {
            r.iter().map(|_| AbstractValue::Tainted).collect()
        };
        let m = |f: &str, mn: &str, r: &[&str]| match_cs_sink(f, mn, None, &raw(r), r);
        // NHibernate
        assert_eq!(
            cwe(m("session.CreateSQLQuery", "CreateSQLQuery", &["sql"])),
            "CWE-89"
        );
        assert_eq!(
            cwe(m("_session.CreateQuery", "CreateQuery", &["hql"])),
            "CWE-89"
        );
        assert!(
            m("session.Query<User>", "Query<User>", &[]).is_none(),
            "NHibernate LINQ is safe"
        );
        // ServiceStack.OrmLite
        for mn in ["SqlList", "SqlColumn", "SqlScalar", "ExecuteSql"] {
            assert_eq!(
                cwe(m(&format!("db.{mn}<User>"), mn, &["sql"])),
                "CWE-89",
                "{mn}"
            );
        }
        assert_eq!(
            cwe(m("db.Select<User>", "Select<User>", &["\"Age > \" + age"])),
            "CWE-89"
        );
        assert!(m("db.Select<User>", "Select<User>", &["x => x.Age > age"]).is_none());
        let h = m(
            "db.Single<User>",
            "Single<User>",
            &["\"Id = @id\"", "new { id }"],
        )
        .unwrap();
        assert_eq!(h.scope, SinkArgScope::Index(0));
        // Linq2DB
        assert_eq!(cwe(m("db.SetCommand", "SetCommand", &["sql"])), "CWE-89");
        assert_eq!(cwe(m("db.Execute", "Execute", &["sql"])), "CWE-89");
        // Npgsql data source
        assert_eq!(
            cwe(m("dataSource.CreateCommand", "CreateCommand", &["sql"])),
            "CWE-89"
        );
        assert!(m("conn.CreateCommand", "CreateCommand", &[]).is_none());
        // Marten
        assert_eq!(
            cwe(m(
                "session.Query<User>",
                "Query<User>",
                &["\"where data->>'n' = '\" + n"]
            )),
            "CWE-89"
        );
        // MongoDB.Driver
        assert_eq!(
            cwe(m("new BsonDocument", "BsonDocument", &["\"$where\"", "js"])),
            "CWE-94"
        );
        assert_eq!(
            m("new BsonDocument", "BsonDocument", &["\"$where\"", "js"])
                .unwrap()
                .mask,
            super::super::super::eval::CWE_MASK_CODE
        );
        // Non-HTTP clients & non-SQL connections must not FP
        assert!(sink("redisClient.GetAsync", "GetAsync").is_none());
        assert!(sink("s3Client.GetAsync", "GetAsync").is_none());
        assert!(sink("cacheClient.GetStringAsync", "GetStringAsync").is_none());
        assert_eq!(cwe(sink("redisConn.Execute", "Execute")), "CWE-943");
        assert!(sink("hubConnection.Execute", "Execute").is_none());
        assert!(sink("sshConn.Execute", "Execute").is_none());
        assert!(sink("httpSession.Query", "Query").is_none());
        // Path.GetFullPath is a normalizer, NOT a sanitizer
        assert_eq!(cs_sanitizer_mask("Path.GetFullPath", "GetFullPath"), None);
        assert!(is_cs_path_normalizer("Path.GetFullPath", "GetFullPath"));
        assert_eq!(cs_sanitizer_mask("domSanitizer.Sanitize", "Sanitize"), None);
        assert_eq!(
            cs_sanitizer_mask("htmlSanitizer.Sanitize", "Sanitize"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(
            m("new BsonDocument", "BsonDocument", &["\"$where\"", "js"])
                .unwrap()
                .scope,
            SinkArgScope::Index(1)
        );
        assert!(m("new BsonDocument", "BsonDocument", &["\"name\"", "n"]).is_none());
        assert_eq!(cwe(m("BsonDocument.Parse", "Parse", &["json"])), "CWE-943");
        assert_eq!(
            cwe(m(
                "collection.Find",
                "Find",
                &["\"{ name: '\" + n + \"' }\""]
            )),
            "CWE-943"
        );
        assert!(m("collection.Find", "Find", &["x => x.Name == n"]).is_none());
        assert!(m(
            "collection.Find",
            "Find",
            &["Builders<User>.Filter.Eq(\"name\", n)"]
        )
        .is_none());
        // StackExchange.Redis
        assert_eq!(
            cwe(m(
                "db.ScriptEvaluate",
                "ScriptEvaluate",
                &["script", "keys"]
            )),
            "CWE-94"
        );
        assert_eq!(
            m("db.ScriptEvaluate", "ScriptEvaluate", &["s"])
                .unwrap()
                .mask,
            super::super::super::eval::CWE_MASK_CODE
        );
        assert_eq!(cwe(m("redis.Execute", "Execute", &["cmd"])), "CWE-943");
        assert!(m("redis.StringGet", "StringGet", &["key"]).is_none());
        // Refit / RestSharp
        assert_eq!(
            cwe(m("RestService.For<IApi>", "For<IApi>", &["url"])),
            "CWE-918"
        );
        assert_eq!(cwe(m("new RestClient", "RestClient", &["url"])), "CWE-918");
        assert_eq!(
            cwe(m("new RestRequest", "RestRequest", &["path"])),
            "CWE-918"
        );
        // MassTransit
        assert!(is_cs_source_member("context.Message"));
        assert!(!is_cs_source_member("ex.Message"));
    }

    #[test]
    fn redirect_mask_and_prefilter() {
        assert_eq!(
            sink("Redirect", "Redirect").unwrap().mask,
            CWE_MASK_REDIRECT
        );
        assert!(might_contain_cs_sink("var c = new SqlCommand(sql, conn);"));
        assert!(might_contain_cs_sink("return Redirect(url);"));
        assert!(might_contain_cs_sink("var h = MD5.Create();"));
        assert!(!might_contain_cs_sink(
            "public class Foo { int Add(int a, int b) => a + b; }"
        ));
    }
}
