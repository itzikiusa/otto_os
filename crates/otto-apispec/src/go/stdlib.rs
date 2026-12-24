//! What the reader knows about the Go standard library and the web frameworks
//! without reading their source.

use std::rc::Rc;

use super::types::{basic, named, Ty};
use super::value::{Fw, Val, K};

pub(crate) fn is_fiber(pkg: &str) -> bool {
    pkg == "fiber" || pkg.starts_with("github.com/gofiber/fiber")
}

fn is_gin(pkg: &str) -> bool {
    pkg == "gin" || pkg == "github.com/gin-gonic/gin"
}

pub(crate) fn is_echo(pkg: &str) -> bool {
    pkg == "echo" || pkg.starts_with("github.com/labstack/echo")
}

/// Chi's helper package for bodies.
pub(crate) fn is_render(pkg: &str) -> bool {
    pkg == "render" || pkg == "github.com/go-chi/render"
}

/// Whether an import path is this module's own package, in any major version,
/// and not one of the packages inside it.
fn is_module(pkg: &str, module: &str) -> bool {
    pkg == module.rsplit('/').next().unwrap_or(module)
        || pkg.strip_prefix(module).is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .strip_prefix("/v")
                    .is_some_and(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
        })
}

/// Handlers that serve the files of a folder.
pub(crate) fn is_file_server(val: &Val) -> bool {
    let K::Extern(e) = &val.k else {
        return false;
    };
    let (pkg, name) = (e.0.as_str(), e.1.as_str());
    (is_http(pkg) && matches!(name, "FileServer" | "FileServerFS"))
        || (is_fiber(pkg)
            && name == "New"
            && (pkg.ends_with("middleware/static") || pkg.ends_with("middleware/filesystem")))
}

/// The `H`, `M` or `Map` a framework offers for short: `map[string]any`.
pub(crate) fn is_short_map(pkg: &str, name: &str) -> bool {
    matches!(name, "Map" | "H" | "M") && (is_framework(pkg) || is_render(pkg))
}

fn is_chi(pkg: &str) -> bool {
    pkg == "chi" || pkg.starts_with("github.com/go-chi/chi")
}

fn is_mux(pkg: &str) -> bool {
    pkg == "mux" || pkg == "github.com/gorilla/mux"
}

pub(crate) fn is_http(pkg: &str) -> bool {
    pkg == "http" || pkg == "net/http"
}

fn is_httprouter(pkg: &str) -> bool {
    pkg == "httprouter" || pkg == "github.com/julienschmidt/httprouter"
}

fn is_hertz(pkg: &str) -> bool {
    pkg.starts_with("github.com/cloudwego/hertz")
}

pub(crate) fn is_iris(pkg: &str) -> bool {
    pkg == "iris" || pkg.starts_with("github.com/kataras/iris")
}

pub(crate) fn is_beego(pkg: &str) -> bool {
    pkg == "beego"
        || pkg == "github.com/astaxie/beego"
        || pkg.starts_with("github.com/astaxie/beego/context")
        || pkg == "github.com/beego/beego"
        || pkg.starts_with("github.com/beego/beego/v2/server/web")
}

pub(crate) fn is_restful(pkg: &str) -> bool {
    pkg == "restful" || pkg.starts_with("github.com/emicklei/go-restful")
}

pub(crate) fn is_huma(pkg: &str) -> bool {
    pkg == "huma" || pkg.starts_with("github.com/danielgtaylor/huma")
}

pub(crate) fn is_gozero(pkg: &str) -> bool {
    pkg.starts_with("github.com/zeromicro/go-zero/rest")
        || pkg.starts_with("github.com/tal-tech/go-zero/rest")
}

/// Framework packages whose own code is never followed.
pub(crate) fn is_framework(pkg: &str) -> bool {
    is_fiber(pkg)
        || is_gin(pkg)
        || is_echo(pkg)
        || is_chi(pkg)
        || is_mux(pkg)
        || is_httprouter(pkg)
        || is_hertz(pkg)
        || is_iris(pkg)
        || is_beego(pkg)
        || is_restful(pkg)
        || is_huma(pkg)
        || is_gozero(pkg)
}

/// Whether a module is a framework, or one with parts of it.
pub(crate) fn is_framework_module(module: &str) -> bool {
    is_framework(module)
        || [
            "github.com/zeromicro/go-zero",
            "github.com/cloudwego/hertz",
            "github.com/labstack/echo",
            "github.com/beego/beego",
        ]
        .iter()
        .any(|name| module.starts_with(name))
}

/// Packages of the standard library that may be given the request without
/// deciding anything about the reply.
pub(crate) fn is_plain_standard(pkg: &str) -> bool {
    matches!(
        pkg,
        "context"
            | "fmt"
            | "log"
            | "log/slog"
            | "net/http"
            | "http"
            | "io"
            | "bytes"
            | "errors"
            | "strings"
            | "strconv"
            | "time"
            | "net"
            | "net/url"
            | "reflect"
            | "sync"
            | "os"
    )
}

/// `http.Server`.
pub(crate) fn is_server(ty: &Ty) -> bool {
    ty.is_named(is_http, &["Server"])
}

/// Framework name of a router type.
pub(crate) fn router_type(ty: &Ty) -> Option<&'static str> {
    let n = ty.named()?;
    let is = |names: &[&str]| names.contains(&n.name.as_str());
    if is_fiber(&n.pkg) && is(&["App", "Router", "Group"]) {
        Some("go-fiber")
    } else if is_gin(&n.pkg) && is(&["Engine", "RouterGroup", "IRouter", "IRoutes"]) {
        Some("go-gin")
    } else if is_echo(&n.pkg) && is(&["Echo", "Group"]) {
        Some("go-echo")
    } else if is_chi(&n.pkg) && is(&["Router", "Mux"]) {
        Some("go-chi")
    } else if is_mux(&n.pkg) && is(&["Router"]) {
        Some("go-gorilla-mux")
    } else if is_http(&n.pkg) && is(&["ServeMux"]) {
        Some("go-net-http")
    } else if is_httprouter(&n.pkg) && is(&["Router"]) {
        Some("go-httprouter")
    } else if is_hertz(&n.pkg) && is(&["Hertz", "Engine", "RouterGroup", "IRouter", "IRoutes"]) {
        Some("go-hertz")
    } else if is_iris(&n.pkg) && is(&["Application", "Party", "APIBuilder"]) {
        Some("go-iris")
    } else if is_beego(&n.pkg) && is(&["HttpServer", "App", "Namespace", "ControllerRegister"]) {
        Some("go-beego")
    } else if is_restful(&n.pkg) && is(&["WebService", "Container"]) {
        Some("go-restful")
    } else if is_huma(&n.pkg) && is(&["API", "Group"]) {
        Some("go-huma")
    } else if is_gozero(&n.pkg) && is(&["Server"]) {
        Some("go-zero")
    } else {
        None
    }
}

/// Router types that are interfaces, so that they can be nil.
pub(crate) fn is_router_interface(ty: &Ty) -> bool {
    let named = |test: fn(&str) -> bool, names: &[&str]| matches!(ty, Ty::Named(n) if test(&n.pkg) && names.contains(&n.name.as_str()));
    named(is_chi, &["Router"])
        || named(is_fiber, &["Router"])
        || named(is_gin, &["IRouter", "IRoutes"])
        || named(is_hertz, &["IRouter", "IRoutes"])
        || named(is_iris, &["Party"])
        || named(is_huma, &["API"])
        || named(is_http, &["Handler"])
}

/// Framework of a request context type.
pub(crate) fn ctx_type(ty: &Ty) -> Option<Fw> {
    let n = ty.named()?;
    if is_fiber(&n.pkg) && n.name == "Ctx" {
        Some(Fw::Fiber)
    } else if is_gin(&n.pkg) && n.name == "Context" {
        Some(Fw::Gin)
    } else if is_echo(&n.pkg) && n.name == "Context" {
        Some(Fw::Echo)
    } else if is_hertz(&n.pkg) && n.name == "RequestContext" {
        Some(Fw::Hertz)
    } else if is_iris(&n.pkg) && n.name == "Context" {
        Some(Fw::Iris)
    } else if is_beego(&n.pkg) && n.name == "Context" {
        Some(Fw::Beego)
    } else if is_beego(&n.pkg) && n.name == "Controller" {
        Some(Fw::Controller)
    } else if is_restful(&n.pkg) && n.name == "Request" {
        Some(Fw::RestRequest)
    } else if is_restful(&n.pkg) && n.name == "Response" {
        Some(Fw::RestResponse)
    } else if is_httprouter(&n.pkg) && n.name == "Params" {
        Some(Fw::RouterParams)
    } else if is_http(&n.pkg) && n.name == "Request" {
        Some(Fw::Request)
    } else if is_http(&n.pkg) && n.name == "ResponseWriter" {
        Some(Fw::Writer)
    } else {
        None
    }
}

/// Framework types that name a handler function.
pub(crate) fn is_handler_type(ty: &Ty) -> bool {
    ty.is_named(is_fiber, &["Handler"])
        || ty.is_named(is_gin, &["HandlerFunc"])
        || ty.is_named(is_echo, &["HandlerFunc", "MiddlewareFunc"])
        || ty.is_named(is_http, &["HandlerFunc", "Handler"])
        || ty.is_named(is_hertz, &["HandlerFunc"])
        || ty.is_named(is_iris, &["Handler"])
        || ty.is_named(is_httprouter, &["Handle"])
        || ty.is_named(is_mux, &["MiddlewareFunc"])
        || ty.is_named(is_restful, &["RouteFunction", "FilterFunction"])
        || ty.is_named(is_gozero, &["Middleware", "Route"])
}

/// Functions that create a router.
pub(crate) fn makes_router(pkg: &str, name: &str) -> Option<&'static str> {
    if is_module(pkg, "github.com/gofiber/fiber") && name == "New" {
        Some("go-fiber")
    } else if is_gin(pkg) && matches!(name, "New" | "Default") {
        Some("go-gin")
    } else if is_module(pkg, "github.com/labstack/echo") && name == "New" {
        Some("go-echo")
    } else if is_chi(pkg) && matches!(name, "NewRouter" | "NewMux") {
        Some("go-chi")
    } else if is_mux(pkg) && name == "NewRouter" {
        Some("go-gorilla-mux")
    } else if is_http(pkg) && name == "NewServeMux" {
        Some("go-net-http")
    } else if is_httprouter(pkg) && name == "New" {
        Some("go-httprouter")
    } else if is_hertz(pkg)
        && (pkg.ends_with("/server") || pkg.ends_with("/route"))
        && matches!(name, "Default" | "New" | "NewEngine")
    {
        Some("go-hertz")
    } else if is_module(pkg, "github.com/kataras/iris") && matches!(name, "New" | "Default") {
        Some("go-iris")
    } else if is_beego(pkg) && matches!(name, "NewHttpSever" | "NewHttpServerWithCfg" | "NewApp") {
        Some("go-beego")
    } else if is_restful(pkg) && name == "NewContainer" {
        Some("go-restful")
    } else if is_gozero(pkg) && matches!(name, "MustNewServer" | "NewServer") {
        Some("go-zero")
    } else {
        None
    }
}

const STATUSES: &[(&str, i64)] = &[
    ("Continue", 100),
    ("SwitchingProtocols", 101),
    ("Processing", 102),
    ("EarlyHints", 103),
    ("OK", 200),
    ("Created", 201),
    ("Accepted", 202),
    ("NonAuthoritativeInfo", 203),
    ("NonAuthoritativeInformation", 203),
    ("NoContent", 204),
    ("ResetContent", 205),
    ("PartialContent", 206),
    ("MultiStatus", 207),
    ("AlreadyReported", 208),
    ("IMUsed", 226),
    ("MultipleChoices", 300),
    ("MovedPermanently", 301),
    ("Found", 302),
    ("SeeOther", 303),
    ("NotModified", 304),
    ("UseProxy", 305),
    ("TemporaryRedirect", 307),
    ("PermanentRedirect", 308),
    ("BadRequest", 400),
    ("Unauthorized", 401),
    ("PaymentRequired", 402),
    ("Forbidden", 403),
    ("NotFound", 404),
    ("MethodNotAllowed", 405),
    ("NotAcceptable", 406),
    ("ProxyAuthRequired", 407),
    ("RequestTimeout", 408),
    ("Conflict", 409),
    ("Gone", 410),
    ("LengthRequired", 411),
    ("PreconditionFailed", 412),
    ("RequestEntityTooLarge", 413),
    ("RequestURITooLong", 414),
    ("UnsupportedMediaType", 415),
    ("RequestedRangeNotSatisfiable", 416),
    ("ExpectationFailed", 417),
    ("Teapot", 418),
    ("MisdirectedRequest", 421),
    ("UnprocessableEntity", 422),
    ("Locked", 423),
    ("FailedDependency", 424),
    ("TooEarly", 425),
    ("UpgradeRequired", 426),
    ("PreconditionRequired", 428),
    ("TooManyRequests", 429),
    ("RequestHeaderFieldsTooLarge", 431),
    ("UnavailableForLegalReasons", 451),
    ("InternalServerError", 500),
    ("NotImplemented", 501),
    ("BadGateway", 502),
    ("ServiceUnavailable", 503),
    ("GatewayTimeout", 504),
    ("HTTPVersionNotSupported", 505),
    ("VariantAlsoNegotiates", 506),
    ("InsufficientStorage", 507),
    ("LoopDetected", 508),
    ("NotExtended", 510),
    ("NetworkAuthenticationRequired", 511),
];

pub(crate) fn status_by_name(name: &str) -> Option<i64> {
    STATUSES.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// The usual phrase of a status, for response descriptions.
pub(crate) fn status_text(code: i64) -> Option<String> {
    let (name, _) = STATUSES.iter().find(|(_, c)| *c == code)?;
    if *name == "OK" {
        return Some("OK".to_owned());
    }
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push(' ');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    Some(out)
}

const METHODS: &[&str] = &[
    "Get", "Head", "Post", "Put", "Patch", "Delete", "Connect", "Options", "Trace", "Query",
];

/// Constants of `net/http` and the frameworks.
pub(crate) fn constant(pkg: &str, name: &str) -> Option<Val> {
    if !(is_http(pkg) || is_framework(pkg)) {
        return None;
    }
    // Iris spells its constants the same way; go-restful and Hertz re-export.
    if let Some(method) = name.strip_prefix("Method") {
        if METHODS.contains(&method) {
            return Some(Val::str(method.to_ascii_uppercase()));
        }
    }
    if let Some(status) = name.strip_prefix("Status") {
        return status_by_name(status).map(Val::int);
    }
    if is_restful(pkg) {
        return match name {
            "MIME_JSON" => Some(Val::str("application/json")),
            "MIME_XML" => Some(Val::str("application/xml")),
            "MIME_ZIP" => Some(Val::str("application/zip")),
            "MIME_OCTET" => Some(Val::str("application/octet-stream")),
            _ => None,
        };
    }
    if is_fiber(pkg) || is_echo(pkg) {
        if let Some(header) = name.strip_prefix("Header") {
            return Some(Val::str(header_name(header)));
        }
        let error = name.strip_prefix("Err");
        let status = error.map(|e| e.strip_prefix("Status").unwrap_or(e));
        if let Some(status) = status.and_then(status_by_name) {
            return Some(http_error(pkg, Val::int(status), None));
        }
        let mime = match name {
            "MIMEApplicationJSON" | "MIMEApplicationJSONCharsetUTF8" => "application/json",
            "MIMEApplicationXML" | "MIMEApplicationXMLCharsetUTF8" => "application/xml",
            "MIMETextXML" => "text/xml",
            "MIMETextHTML" | "MIMETextHTMLCharsetUTF8" => "text/html",
            "MIMETextPlain" | "MIMETextPlainCharsetUTF8" => "text/plain",
            "MIMEOctetStream" => "application/octet-stream",
            "MIMEApplicationForm" => "application/x-www-form-urlencoded",
            "MIMEMultipartForm" => "multipart/form-data",
            _ => return None,
        };
        return Some(Val::str(mime));
    }
    None
}

/// The error a Fiber or Echo handler returns to have a status sent for it.
pub(crate) fn http_error(pkg: &str, code: Val, message: Option<Val>) -> Val {
    let message = message.unwrap_or_else(|| Val::of(Ty::Basic("string")));
    let ty = if is_echo(pkg) {
        named("github.com/labstack/echo/v4", "HTTPError")
    } else {
        named("github.com/gofiber/fiber/v2", "Error")
    };
    Val::with(
        Ty::Ptr(Rc::new(ty)),
        K::Struct {
            fields: Rc::new(vec![
                ("Code".to_owned(), code),
                ("Message".to_owned(), message),
            ]),
            complete: true,
        },
    )
}

/// `XForwardedFor` to `X-Forwarded-For`.
fn header_name(name: &str) -> String {
    match name {
        "ETag" => return "ETag".to_owned(),
        "DNT" | "TE" => return name.to_owned(),
        "WWWAuthenticate" => return "WWW-Authenticate".to_owned(),
        "XRequestID" => return "X-Request-ID".to_owned(),
        _ => {}
    }
    let mut out = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if i > 0
            && c.is_ascii_uppercase()
            && (chars[i - 1].is_ascii_lowercase()
                || i == 1
                || chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase()))
        {
            out.push('-');
        }
        out.push(*c);
    }
    out
}

/// Result type of a standard library call.
pub(crate) fn result_of(pkg: &str, name: &str) -> Ty {
    let string = || Ty::Basic("string");
    let pair = |first: Ty| Ty::Tuple(Rc::new(vec![first, Ty::Basic("error")]));
    match (pkg, name) {
        ("fmt", "Sprintf" | "Sprint" | "Sprintln") => string(),
        ("fmt", "Errorf") | ("errors", "New" | "Join" | "Unwrap") => Ty::Basic("error"),
        ("strings", "Split" | "SplitN" | "Fields" | "FieldsFunc" | "SplitAfter") => {
            Ty::Slice(Rc::new(string()))
        }
        (
            "strings",
            "Contains" | "HasPrefix" | "HasSuffix" | "EqualFold" | "ContainsAny" | "ContainsRune",
        ) => Ty::Basic("bool"),
        ("strings", "Index" | "LastIndex" | "Count" | "Compare" | "IndexByte") => Ty::Basic("int"),
        ("strings", "Cut") => Ty::Tuple(Rc::new(vec![string(), string(), Ty::Basic("bool")])),
        ("strings", "NewReader" | "NewReplacer") => Ty::Unknown,
        ("strings" | "path" | "path/filepath", _) => string(),
        ("strconv", "Atoi") => pair(Ty::Basic("int")),
        ("strconv", "ParseInt") => pair(Ty::Basic("int64")),
        ("strconv", "ParseUint") => pair(Ty::Basic("uint64")),
        ("strconv", "ParseFloat") => pair(Ty::Basic("float64")),
        ("strconv", "ParseBool") => pair(Ty::Basic("bool")),
        ("strconv", _) => string(),
        ("time", "Now" | "Unix" | "UnixMilli" | "Date") => named("time", "Time"),
        ("time", "Parse" | "ParseInLocation") => pair(named("time", "Time")),
        ("time", "Since" | "Until") => named("time", "Duration"),
        ("time", "ParseDuration") => pair(named("time", "Duration")),
        ("os", "Getenv") => string(),
        (p, "Marshal" | "MarshalIndent") if p.ends_with("json") || p.ends_with("xml") => {
            pair(Ty::Slice(Rc::new(Ty::Basic("byte"))))
        }
        ("io", "ReadAll") => pair(Ty::Slice(Rc::new(Ty::Basic("byte")))),
        ("math", _) => Ty::Basic("float64"),
        ("sort" | "slices", "Contains" | "SliceIsSorted") => Ty::Basic("bool"),
        _ => Ty::Unknown,
    }
}

/// Result type of a method on a standard library or basic type.
pub(crate) fn method_result(ty: &Ty, name: &str) -> Ty {
    // Whatever has this method is an error.
    if name == "Error" {
        return Ty::Basic("string");
    }
    if ty.is_named(|p| p == "mime/multipart", &["FileHeader"]) {
        return match name {
            "Filename" => Ty::Basic("string"),
            "Size" => Ty::Basic("int64"),
            _ => Ty::Unknown,
        };
    }
    if ty.is_named(|p| p == "time", &["Time"]) {
        return match name {
            "Unix" | "UnixMilli" | "UnixNano" | "UnixMicro" => Ty::Basic("int64"),
            "Year" | "Day" | "Hour" | "Minute" | "Second" | "YearDay" => Ty::Basic("int"),
            "Add" | "AddDate" | "UTC" | "Local" | "In" | "Truncate" | "Round" => {
                named("time", "Time")
            }
            "Sub" => named("time", "Duration"),
            "Before" | "After" | "Equal" | "IsZero" => Ty::Basic("bool"),
            "Format" | "String" => Ty::Basic("string"),
            _ => Ty::Unknown,
        };
    }
    if ty.is_named(|p| p == "time", &["Duration"]) {
        return match name {
            "Seconds" | "Minutes" | "Hours" => Ty::Basic("float64"),
            "Milliseconds" | "Nanoseconds" | "Microseconds" => Ty::Basic("int64"),
            _ => Ty::Basic("string"),
        };
    }
    if name == "String" {
        return Ty::Basic("string");
    }
    Ty::Unknown
}

/// Result type of a builtin function that does not depend on its arguments.
pub(crate) fn builtin_result(name: &str) -> Option<Ty> {
    match name {
        "len" | "cap" | "copy" => basic("int"),
        _ => None,
    }
}
