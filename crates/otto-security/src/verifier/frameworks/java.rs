//! Java framework knowledge catalog for the Stage-2 Java abstract interpreter (`eval.rs`).
//!
//! Frameworks are modelled from most used to niche:
//!
//! 1. Spring Boot / MVC / WebFlux / JDBC / Data / LDAP / Expression Language (SpEL)
//! 2. Jakarta / Javax Servlet and JSP
//! 3. Hibernate / Jakarta Persistence (JPA)
//! 4. MyBatis (SqlRunner, the `SQL` provider builder, MyBatis-Plus wrappers)
//! 5. Jakarta REST: JAX-RS, RESTEasy, Jersey, Quarkus REST
//! 6. Micronaut
//! 7. Eclipse Vert.x
//! 8. Apache Struts 2 (OGNL, ValueStack)
//! 9. Play Framework (Java API)
//! 10. Dropwizard / JDBI / jOOQ
//! 11. Netty, Undertow, Javalin, SparkJava
//! 12. QueryDSL, EclipseLink, Ebean, Sql2o, Apache Commons DbUtils, R2DBC
//! 13. Apache Cassandra (DataStax driver, Spring Data Cassandra), ClickHouse Java client
//! 14. MongoDB Java driver / Spring Data MongoDB (raw JSON, `$where`), Neo4j, Elasticsearch
//! 15. Redis: Jedis, Lettuce, Redisson, Spring Data Redis (Lua `EVAL`)
//! 16. Helidon, Ratpack, Ktor (JVM)
//! 17. Apache CXF, Apache Camel
//! 18. Template engines: Thymeleaf, FreeMarker, Velocity, Pebble, Jinjava, Groovy templates
//! 19. Expression / script engines: SpEL, Jakarta EL, OGNL, MVEL, JEXL, Groovy, JSR-223, Rhino
//! 20. HTTP clients: OkHttp, Apache HttpClient, Feign, Retrofit, Spring RestClient / WebClient,
//!     java.net.http, Vert.x WebClient, Play WS
//! 21. Ecosystem libraries: Jackson, Fastjson, XStream, SnakeYAML, Kryo, Hessian, Commons Exec,
//!     and the OWASP Encoder, ESAPI, Commons Text/Lang/IO, Guava, Jsoup, OWASP HTML Sanitizer
//!     and Unbescape sanitizers.
//!
//! Contract with the interpreter:
//! - Every matcher is pure string matching over the call shape the interpreter already has
//!   (`obj_txt`, resolved receiver class, method name, evaluated arguments). No regex, no I/O.
//! - Unknown APIs return `None` / `false`, so the interpreter keeps its conservative default.
//! - SQL sinks check ONLY the SQL text argument; bound parameters never make a call tainted.
//!   MyBatis `SqlSession.selectList("mapper.id", param)` is deliberately not a sink: argument 0
//!   names a mapped statement and the parameter is bound by the mapper.
//! - Generic `.execute(...)` is a SQL sink only on a JDBC / JDBI receiver, never on an HTTP
//!   client or executor (`httpClient.execute(get)`, `executor.execute(task)`).
//! - Sanitizer masks are CWE-typed: an HTML escaper never sanitizes SQL, command, or path data.
//!   ESAPI `encodeForSQL(codec, input)` style APIs take their input at a non-zero index, reported
//!   by [`framework_sanitizer_input_index`].
//! - CWE-918 (SSRF) and CWE-943 (NoSQL injection) have no dedicated `CWE_MASK_*` bit, so their
//!   hits carry mask `0`; `is_tainted_for(0)` treats any tainted or partially sanitized value as
//!   tainted, which keeps those sinks conservative.

use super::super::eval::{
    cwe_to_mask, AbstractValue, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CRLF,
    CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_XPATHI, CWE_MASK_XSS,
};
use super::{contains_any, FrameworkSinkHit, SinkArgScope};

// ---------------------------------------------------------------------------------------------
// Sources: annotated handler parameters
// ---------------------------------------------------------------------------------------------

/// Parameter annotations whose value is bound from the HTTP request (or an inbound message).
const SOURCE_ANNOTATIONS: &[&str] = &[
    // Spring MVC / WebFlux / Spring Messaging
    "RequestParam",
    "PathVariable",
    "RequestBody",
    "RequestHeader",
    "CookieValue",
    "MatrixVariable",
    "RequestPart",
    "ModelAttribute",
    "Payload",
    "DestinationVariable",
    // Jakarta REST (JAX-RS, RESTEasy, Jersey, Dropwizard, Quarkus)
    "QueryParam",
    "PathParam",
    "HeaderParam",
    "CookieParam",
    "FormParam",
    "MatrixParam",
    "BeanParam",
    "MultipartForm",
    "RestQuery",
    "RestPath",
    "RestHeader",
    "RestCookie",
    "RestForm",
    "RestMatrix",
    // Micronaut (`@PathVariable` / `@CookieValue` shared with Spring above)
    "QueryValue",
    "Header",
    "Body",
    "Part",
    "RequestBean",
];

/// Declared parameter types that cannot carry an injection payload once the framework has
/// converted the request text (conversion fails with a 400 instead).
const SCALAR_SAFE_TYPES: &[&str] = &[
    "int",
    "long",
    "short",
    "byte",
    "double",
    "float",
    "boolean",
    "Integer",
    "Long",
    "Short",
    "Byte",
    "Double",
    "Float",
    "Boolean",
    "BigDecimal",
    "BigInteger",
    "UUID",
    "LocalDate",
    "LocalDateTime",
    "LocalTime",
    "Instant",
    "OffsetDateTime",
    "ZonedDateTime",
    "Duration",
    "OptionalInt",
    "OptionalLong",
    "OptionalDouble",
];

/// Returns true when a formal parameter (full source text, e.g.
/// `@RequestParam(value = "id", required = false) String id`) is bound from the request by a
/// framework annotation. Parameters converted to numeric, boolean, UUID or date types are not
/// sources (the framework rejects non-conforming input before the handler runs).
pub(crate) fn is_annotated_source_param(param_text: &str) -> bool {
    let (names, rest) = split_param_annotations(param_text);
    if !names.iter().any(|n| SOURCE_ANNOTATIONS.contains(n)) {
        return false;
    }
    match declared_simple_type(&rest) {
        Some(ty) => !SCALAR_SAFE_TYPES.contains(&ty.as_str()),
        None => true,
    }
}

/// Splits a formal parameter into its annotation simple names and the remaining
/// `[final] Type name` text (annotation arguments removed).
fn split_param_annotations(param_text: &str) -> (Vec<&str>, String) {
    let bytes = param_text.as_bytes();
    let mut names = Vec::new();
    let mut rest = String::with_capacity(param_text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            let ch = param_text[i..].chars().next().unwrap_or(' ');
            rest.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let start = i + 1;
        let mut end = start;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'$' | b'.'))
        {
            end += 1;
        }
        let qualified = &param_text[start..end];
        names.push(qualified.rsplit('.').next().unwrap_or(qualified));
        i = skip_annotation_args(bytes, end);
        rest.push(' ');
    }
    (names, rest)
}

/// Skips an optional parenthesised annotation argument list starting at `from` (string and
/// char literals may contain parentheses). Returns the index just after the list.
fn skip_annotation_args(bytes: &[u8], from: usize) -> usize {
    let mut j = from;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if j >= bytes.len() || bytes[j] != b'(' {
        return from;
    }
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    while j < bytes.len() {
        let b = bytes[j];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => depth += 1,
                b')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return j + 1;
                    }
                }
                _ => {}
            }
        }
        j += 1;
    }
    bytes.len()
}

/// Extracts the simple declared type from `[final] Type name` (generics, arrays, varargs and
/// package qualifiers stripped).
fn declared_simple_type(rest: &str) -> Option<String> {
    let toks: Vec<&str> = rest.split_whitespace().filter(|t| *t != "final").collect();
    if toks.len() < 2 {
        return None;
    }
    let ty = toks[..toks.len() - 1].join(" ");
    let base = ty.split('<').next().unwrap_or(&ty).trim();
    let base = base.trim_end_matches("...").trim_end_matches("[]").trim();
    let simple = base.rsplit('.').next().unwrap_or(base).trim();
    (!simple.is_empty()).then(|| simple.to_owned())
}

// ---------------------------------------------------------------------------------------------
// Sources: request objects and accessor calls
// ---------------------------------------------------------------------------------------------

/// Simple type names of inbound request objects (their accessors return attacker data).
/// Ambiguous names (`Request`, `Context`, `HttpHeaders`) are handled per method in
/// [`is_framework_source_call`] instead, because they also name outbound or unrelated types.
const REQUEST_TYPES: &[&str] = &[
    // Servlet / JSP / Spring MVC
    "HttpServletRequest",
    "ServletRequest",
    "HttpServletRequestWrapper",
    "ServletRequestWrapper",
    "MultipartHttpServletRequest",
    "StandardMultipartHttpServletRequest",
    "Cookie",
    "Part",
    "MultipartFile",
    "WebRequest",
    "NativeWebRequest",
    "ServletWebRequest",
    // Spring WebFlux
    "ServerHttpRequest",
    "ServerRequest",
    "ServerWebExchange",
    "FilePart",
    // Jakarta REST
    "UriInfo",
    "ContainerRequestContext",
    // Netty
    "FullHttpRequest",
    "QueryStringDecoder",
    // Undertow / Vert.x / Play
    "HttpServerExchange",
    "RoutingContext",
    "HttpServerRequest",
    "RequestHeader",
];

/// Returns true when `simple_ty` names an inbound framework request object.
pub(crate) fn is_framework_request_type(simple_ty: &str) -> bool {
    REQUEST_TYPES.contains(&simple_ty)
}

struct SourceSpec {
    classes: &'static [&'static str],
    methods: &'static [&'static str],
}

const SERVLET_REQUEST_METHODS: &[&str] = &[
    "getParameter",
    "getParameterValues",
    "getParameterMap",
    "getParameterNames",
    "getHeader",
    "getHeaders",
    "getHeaderNames",
    "getCookies",
    "getQueryString",
    "getRequestURI",
    "getRequestURL",
    "getPathInfo",
    "getPathTranslated",
    "getInputStream",
    "getReader",
    "getPart",
    "getParts",
    "getFile",
    "getFiles",
    "getFileMap",
    "getMultiFileMap",
];

const SPRING_REACTIVE_REQUEST_METHODS: &[&str] = &[
    "getQueryParams",
    "getHeaders",
    "getCookies",
    "getURI",
    "getPath",
    "getBody",
];

const VERTX_REQUEST_METHODS: &[&str] = &[
    "getParam",
    "params",
    "getHeader",
    "headers",
    "getFormAttribute",
    "formAttributes",
    "uri",
    "path",
    "query",
    "absoluteURI",
    "getCookie",
    "cookieMap",
    "body",
];

const QUERY_STRING_DECODER_METHODS: &[&str] = &["parameters", "path", "rawQuery", "rawPath", "uri"];

const SOURCE_SPECS: &[SourceSpec] = &[
    SourceSpec {
        classes: &[
            "HttpServletRequest",
            "ServletRequest",
            "HttpServletRequestWrapper",
            "ServletRequestWrapper",
            "MultipartHttpServletRequest",
            "StandardMultipartHttpServletRequest",
        ],
        methods: SERVLET_REQUEST_METHODS,
    },
    SourceSpec {
        classes: &["Cookie"],
        methods: &["getValue", "getName", "getComment", "getDomain", "getPath"],
    },
    SourceSpec {
        classes: &["Part"],
        methods: &[
            "getInputStream",
            "getSubmittedFileName",
            "getHeader",
            "getHeaders",
            "getName",
        ],
    },
    SourceSpec {
        classes: &["MultipartFile", "FilePart"],
        methods: &[
            "getOriginalFilename",
            "getBytes",
            "getInputStream",
            "getResource",
            "getName",
            "getContentType",
            "filename",
            "content",
        ],
    },
    SourceSpec {
        classes: &["WebRequest", "NativeWebRequest", "ServletWebRequest"],
        methods: &[
            "getParameter",
            "getParameterValues",
            "getParameterMap",
            "getParameterNames",
            "getHeader",
            "getHeaderValues",
            "getHeaderNames",
        ],
    },
    SourceSpec {
        classes: &["ServerHttpRequest"],
        methods: SPRING_REACTIVE_REQUEST_METHODS,
    },
    SourceSpec {
        classes: &["ServerRequest"],
        methods: &[
            "queryParam",
            "queryParams",
            "pathVariable",
            "pathVariables",
            "headers",
            "cookies",
            "bodyToMono",
            "bodyToFlux",
            "body",
            "uri",
            "path",
            "formData",
            "multipartData",
            // Helidon SE `ServerRequest`
            "query",
            "prologue",
            "requestedUri",
            "param",
            "content",
        ],
    },
    SourceSpec {
        classes: &["ServerWebExchange"],
        methods: &["getFormData", "getMultipartData"],
    },
    SourceSpec {
        classes: &["HttpHeaders"],
        methods: &[
            "getFirst",
            "get",
            "getAll",
            "getHeaderString",
            "getRequestHeader",
            "getRequestHeaders",
            "getCookies",
            "getValuesAsList",
            "getOrEmpty",
            "toSingleValueMap",
        ],
    },
    SourceSpec {
        classes: &["UriInfo"],
        methods: &[
            "getQueryParameters",
            "getPathParameters",
            "getRequestUri",
            "getPath",
            "getAbsolutePath",
            "getPathSegments",
            "getRequestUriBuilder",
        ],
    },
    SourceSpec {
        classes: &["ContainerRequestContext"],
        methods: &[
            "getHeaderString",
            "getHeaders",
            "getCookies",
            "getEntityStream",
        ],
    },
    SourceSpec {
        // Micronaut inbound request accessors that do not collide with `java.net.http.HttpRequest`
        classes: &["HttpRequest", "MutableHttpRequest"],
        methods: &["getParameters", "getCookies"],
    },
    SourceSpec {
        classes: &["FullHttpRequest"],
        methods: &["uri", "getUri", "headers", "content"],
    },
    SourceSpec {
        classes: &["QueryStringDecoder"],
        methods: QUERY_STRING_DECODER_METHODS,
    },
    SourceSpec {
        classes: &["HttpServerExchange"],
        methods: &[
            "getQueryParameters",
            "getPathParameters",
            "getQueryString",
            "getRequestURI",
            "getRequestURL",
            "getRequestPath",
            "getRelativePath",
            "getRequestHeaders",
            "getRequestCookies",
            "getRequestCookie",
            "requestCookies",
            "getInputStream",
        ],
    },
    SourceSpec {
        classes: &["RoutingContext"],
        methods: &[
            "queryParam",
            "queryParams",
            "pathParam",
            "pathParams",
            "getBodyAsString",
            "getBodyAsJson",
            "getBodyAsJsonArray",
            "getBody",
            "body",
            "fileUploads",
            "getCookie",
            "cookieMap",
            "normalizedPath",
        ],
    },
    SourceSpec {
        classes: &["HttpServerRequest"],
        methods: VERTX_REQUEST_METHODS,
    },
    SourceSpec {
        // Javalin `io.javalin.http.Context`
        classes: &["Context"],
        methods: &[
            "queryParam",
            "queryParams",
            "queryParamMap",
            "queryParamAsClass",
            "pathParam",
            "pathParamMap",
            "pathParamAsClass",
            "formParam",
            "formParams",
            "formParamMap",
            "formParamAsClass",
            "header",
            "headerMap",
            "headerAsClass",
            "cookie",
            "cookieMap",
            "body",
            "bodyAsBytes",
            "bodyAsClass",
            "uploadedFile",
            "uploadedFiles",
            "queryString",
            "fullUrl",
            "url",
            "path",
        ],
    },
    SourceSpec {
        // Play `Http.RequestHeader` (never collides with outbound `okhttp3.Request`)
        classes: &["RequestHeader"],
        methods: &[
            "queryString",
            "getQueryString",
            "header",
            "getHeaders",
            "headers",
            "cookie",
            "cookies",
            "uri",
            "path",
        ],
    },
    SourceSpec {
        // Play `Http.Request`, SparkJava `spark.Request`, Ratpack `ratpack.http.Request` —
        // deliberately omits `okhttp3.Request` methods (`url`, `header`, `headers`, `body`).
        classes: &["Request"],
        methods: &[
            "queryString",
            "getQueryString",
            "cookie",
            "cookies",
            "bodyAsBytes",
            "pathInfo",
            "queryParams",
            "queryParamsValues",
            "queryParamOrDefault",
            "queryMap",
            "params",
            "splat",
            // Ratpack `ratpack.http.Request`
            "getQuery",
            "getQueryParams",
            "getRawUri",
            "getCookies",
            "oneCookie",
        ],
    },
    SourceSpec {
        classes: &["ActionContext", "ServletActionContext"],
        methods: &["getParameters"],
    },
];

/// Accessor names specific enough to a request API to be a source on any receiver.
const DISTINCT_SOURCE_METHODS: &[&str] = &[
    "getQueryParameters",
    "getPathParameters",
    "getQueryParams",
    "getHeaderString",
    "getRequestCookies",
    "getOriginalFilename",
    "getSubmittedFileName",
    "getBodyAsString",
    "getBodyAsJson",
    "getFormAttribute",
    "formAttributes",
    "getMultipartData",
    "queryParamMap",
    "formParamMap",
    "pathParamMap",
    "queryParamsValues",
];

/// Javalin / Vert.x `RoutingContext` accessors on the conventional `ctx` handler parameter
/// (lambda parameters often have no resolvable declared type).
const CTX_SOURCE_METHODS: &[&str] = &[
    "queryParam",
    "queryParams",
    "pathParam",
    "pathParams",
    "formParam",
    "formParams",
    "queryParamAsClass",
    "pathParamAsClass",
    "formParamAsClass",
    "bodyAsClass",
    "uploadedFile",
    "uploadedFiles",
    "fileUploads",
    // Ratpack `Context`
    "getPathTokens",
    "getAllPathTokens",
];

/// Returns true when the call reads attacker-controlled data from a framework request API.
pub(crate) fn is_framework_source_call(
    recv_class: Option<&str>,
    obj_txt: &str,
    mname: &str,
) -> bool {
    if let Some(cls) = recv_class {
        if SOURCE_SPECS
            .iter()
            .any(|s| s.classes.contains(&cls) && s.methods.contains(&mname))
        {
            return true;
        }
    }
    DISTINCT_SOURCE_METHODS.contains(&mname) || is_chained_source_call(obj_txt.trim(), mname)
}

/// Source accessors reached through a call chain or a conventional untyped handler parameter.
fn is_chained_source_call(obj: &str, mname: &str) -> bool {
    // Vert.x `ctx.request().getParam("q")`
    if obj.ends_with(".request()") && VERTX_REQUEST_METHODS.contains(&mname) {
        return true;
    }
    // Spring WebFlux `exchange.getRequest().getQueryParams()`, Struts / servlet `getRequest()`
    if obj.ends_with("getRequest()")
        && (SPRING_REACTIVE_REQUEST_METHODS.contains(&mname)
            || SERVLET_REQUEST_METHODS.contains(&mname))
    {
        return true;
    }
    // Netty `new QueryStringDecoder(req.uri()).parameters()`
    if obj.starts_with("new QueryStringDecoder") && QUERY_STRING_DECODER_METHODS.contains(&mname) {
        return true;
    }
    // Struts 2 `ActionContext.getContext().getParameters()`
    if obj.contains("ActionContext") && matches!(mname, "getParameters" | "getParams") {
        return true;
    }
    // Apache Camel inbound message `exchange.getIn().getBody(String.class)`
    if (obj.ends_with("getIn()") || obj.ends_with("getMessage()"))
        && matches!(
            mname,
            "getBody" | "getHeader" | "getHeaders" | "getMandatoryBody"
        )
    {
        return true;
    }
    // Ktor `call.receiveText()` / `call.receiveParameters()`
    if (obj == "call" || obj.ends_with(".call"))
        && matches!(
            mname,
            "receiveText"
                | "receiveParameters"
                | "receive"
                | "receiveNullable"
                | "receiveMultipart"
        )
    {
        return true;
    }
    matches!(obj, "ctx" | "context" | "rc" | "routingContext")
        && CTX_SOURCE_METHODS.contains(&mname)
}

// ---------------------------------------------------------------------------------------------
// Sanitizers (strictly CWE-typed, exact known library receivers only)
// ---------------------------------------------------------------------------------------------

/// URL-component encoders neutralize HTML markup and CR/LF, NEVER open redirects
/// (`"https://" + UriUtils.encode(host, UTF_8)` leaves `evil.com` intact).
const URL_COMPONENT_MASK: u16 = CWE_MASK_XSS | CWE_MASK_CRLF;

/// Matches ONLY an exact simple class name (`HtmlUtils`) or dot-qualified class name
/// (`org.springframework.web.util.HtmlUtils`), never an arbitrary identifier suffix such as
/// `myHtmlUtils`.
pub(crate) fn is_exact_class_receiver(obj: &str, class_name: &str) -> bool {
    obj == class_name
        || obj
            .strip_suffix(class_name)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

/// Returns the CWE mask a framework / library sanitizer call protects against, or `None` when
/// the call is not a modelled sanitizer. The sanitized input is the argument at
/// [`framework_sanitizer_input_index`].
pub(crate) fn framework_sanitizer_mask(obj_txt: &str, mname: &str) -> Option<u16> {
    let obj = obj_txt.trim();
    if obj.is_empty() {
        return None;
    }
    spring_sanitizer_mask(obj, mname)
        .or_else(|| owasp_encoder_mask(obj, mname))
        .or_else(|| esapi_mask(obj, mname))
        .or_else(|| commons_sanitizer_mask(obj, mname))
        .or_else(|| guava_jsoup_mask(obj, mname))
        .or_else(|| unbescape_mask(obj, mname))
}

/// Index of the argument a sanitizer cleans (ESAPI codec / validator APIs take a leading
/// codec or context argument).
pub(crate) fn framework_sanitizer_input_index(mname: &str) -> usize {
    match mname {
        "encodeForOS"
        | "getValidFileName"
        | "getValidDirectoryPath"
        | "getValidRedirectLocation"
        | "getValidSafeHTML" => 1,
        _ => 0,
    }
}

fn spring_sanitizer_mask(obj: &str, mname: &str) -> Option<u16> {
    if is_exact_class_receiver(obj, "HtmlUtils")
        && matches!(mname, "htmlEscape" | "htmlEscapeDecimal" | "htmlEscapeHex")
    {
        return Some(CWE_MASK_XSS);
    }
    if is_exact_class_receiver(obj, "UriUtils") {
        // `encode` escapes every non-unreserved char (neutralizes HTML markup and CR/LF,
        // NOT open redirect); component encoders keep `/` and `:` so they neutralize CR/LF only.
        return match mname {
            "encode" => Some(URL_COMPONENT_MASK),
            "encodePath" | "encodePathSegment" | "encodeQuery" | "encodeQueryParam"
            | "encodeFragment" => Some(CWE_MASK_CRLF),
            _ => None,
        };
    }
    if is_exact_class_receiver(obj, "NumberUtils")
        && matches!(
            mname,
            "parseNumber"
                | "toInt"
                | "toLong"
                | "toDouble"
                | "toFloat"
                | "toShort"
                | "toByte"
                | "createInteger"
                | "createLong"
                | "createBigInteger"
                | "createBigDecimal"
                | "createDouble"
                | "createFloat"
                | "createNumber"
        )
    {
        return Some(CWE_MASK_ALL_INJECTION);
    }
    if is_exact_class_receiver(obj, "StringUtils") && mname == "trimAllWhitespace" {
        return Some(CWE_MASK_CRLF);
    }
    None
}

fn owasp_encoder_mask(obj: &str, mname: &str) -> Option<u16> {
    if !is_exact_class_receiver(obj, "Encode") {
        return None;
    }
    match mname {
        // HTML / XML text & attribute escapers only — never forCDATA, forXmlComment,
        // forJavaScript*, or forCss* (none of which escape HTML `<`/`>`).
        "forHtml"
        | "forHtmlContent"
        | "forHtmlAttribute"
        | "forHtmlUnquotedAttribute"
        | "forXml"
        | "forXmlContent"
        | "forXmlAttribute" => Some(CWE_MASK_XSS),
        "forUriComponent" => Some(URL_COMPONENT_MASK),
        "forUri" => Some(CWE_MASK_CRLF),
        _ => None,
    }
}

fn esapi_mask(obj: &str, mname: &str) -> Option<u16> {
    let is_esapi_encoder = is_exact_class_receiver(obj, "ESAPI")
        || obj == "ESAPI.encoder()"
        || obj.ends_with(".ESAPI.encoder()");
    if is_esapi_encoder {
        let mask = match mname {
            // HTML/XML encoders only; JS/CSS/VBScript do not escape HTML `<`/`>`,
            // `encodeForSQL` does not add quotes (numeric SQLi bypass), and `encodeForDN`
            // does not escape LDAP filter `*()`.
            "encodeForHTML"
            | "encodeForHTMLAttribute"
            | "encodeForXML"
            | "encodeForXMLAttribute" => Some(CWE_MASK_XSS),
            "encodeForURL" => Some(URL_COMPONENT_MASK),
            "encodeForOS" => Some(CWE_MASK_CMDI),
            "encodeForLDAP" => Some(CWE_MASK_LDAPI),
            "encodeForXPath" => Some(CWE_MASK_XPATHI),
            _ => None,
        };
        if mask.is_some() {
            return mask;
        }
    }
    let is_esapi_validator = is_exact_class_receiver(obj, "ESAPI")
        || obj == "ESAPI.validator()"
        || obj.ends_with(".ESAPI.validator()");
    if is_esapi_validator {
        return match mname {
            "getValidFileName" | "getValidDirectoryPath" => Some(CWE_MASK_PATH),
            "getValidRedirectLocation" => Some(CWE_MASK_REDIRECT),
            "getValidSafeHTML" => Some(CWE_MASK_XSS),
            _ => None,
        };
    }
    None
}

fn commons_sanitizer_mask(obj: &str, mname: &str) -> Option<u16> {
    if is_exact_class_receiver(obj, "StringEscapeUtils")
        && matches!(
            mname,
            "escapeHtml4"
                | "escapeHtml3"
                | "escapeHtml"
                | "escapeXml"
                | "escapeXml10"
                | "escapeXml11"
        )
    {
        return Some(CWE_MASK_XSS);
    }
    if is_exact_class_receiver(obj, "StringUtils")
        && matches!(mname, "normalizeSpace" | "deleteWhitespace")
    {
        return Some(CWE_MASK_CRLF);
    }
    if is_exact_class_receiver(obj, "TextUtils") && mname == "htmlEncode" {
        // Struts 2 `org.apache.struts2.util.TextUtils`
        return Some(CWE_MASK_XSS);
    }
    None
}

fn guava_jsoup_mask(obj: &str, mname: &str) -> Option<u16> {
    if mname == "escape" {
        if obj == "HtmlEscapers.htmlEscaper()"
            || obj.ends_with(".HtmlEscapers.htmlEscaper()")
            || obj == "XmlEscapers.xmlContentEscaper()"
            || obj.ends_with(".XmlEscapers.xmlContentEscaper()")
            || obj == "XmlEscapers.xmlAttributeEscaper()"
            || obj.ends_with(".XmlEscapers.xmlAttributeEscaper()")
            || is_exact_class_receiver(obj, "Entities")
        {
            return Some(CWE_MASK_XSS);
        }
        if obj == "UrlEscapers.urlFormParameterEscaper()"
            || obj.ends_with(".UrlEscapers.urlFormParameterEscaper()")
        {
            return Some(URL_COMPONENT_MASK);
        }
        if obj == "UrlEscapers.urlPathSegmentEscaper()"
            || obj.ends_with(".UrlEscapers.urlPathSegmentEscaper()")
            || obj == "UrlEscapers.urlFragmentEscaper()"
            || obj.ends_with(".UrlEscapers.urlFragmentEscaper()")
        {
            return Some(CWE_MASK_CRLF);
        }
    }
    if mname == "tryParse"
        && (is_exact_class_receiver(obj, "Ints")
            || is_exact_class_receiver(obj, "Longs")
            || is_exact_class_receiver(obj, "Doubles")
            || is_exact_class_receiver(obj, "Floats"))
    {
        return Some(CWE_MASK_ALL_INJECTION);
    }
    if mname == "clean" && is_exact_class_receiver(obj, "Jsoup") {
        return Some(CWE_MASK_XSS);
    }
    // OWASP Java HTML Sanitizer `Sanitizers.*.sanitize(html)`
    if mname == "sanitize" && (obj.starts_with("Sanitizers.") || obj.contains(".Sanitizers.")) {
        return Some(CWE_MASK_XSS);
    }
    None
}

fn unbescape_mask(obj: &str, mname: &str) -> Option<u16> {
    let xss = (is_exact_class_receiver(obj, "HtmlEscape") && mname.starts_with("escapeHtml"))
        || (is_exact_class_receiver(obj, "XmlEscape") && mname.starts_with("escapeXml"));
    if xss {
        return Some(CWE_MASK_XSS);
    }
    if is_exact_class_receiver(obj, "UriEscape") && mname.starts_with("escapeUri") {
        return Some(CWE_MASK_CRLF);
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Safe framework builders & URL prefix helper (prevents augmentation false positives)
// ---------------------------------------------------------------------------------------------

const SPRING_LDAP_VALUE_FILTERS: &[&str] = &[
    "EqualsFilter",
    "LikeFilter",
    "WhitespaceWildcardsFilter",
    "GreaterThanOrEqualsFilter",
    "LessThanOrEqualsFilter",
    "PresentFilter",
];

const SPRING_LDAP_COMPOSITE_FILTERS: &[&str] = &["AndFilter", "OrFilter", "NotFilter"];

/// Evaluates known safe framework constructors (such as Spring LDAP `EqualsFilter`) whose
/// value arguments are automatically escaped for their target domain.
pub(crate) fn eval_safe_builder_ctor(
    ctor_ty: &str,
    args: &[AbstractValue],
) -> Option<AbstractValue> {
    if SPRING_LDAP_VALUE_FILTERS.contains(&ctor_ty) {
        // Arg 0 is the LDAP attribute name (not escaped); arg 1+ is the auto-escaped value.
        if args
            .first()
            .is_some_and(|a| a.is_tainted_for(CWE_MASK_LDAPI))
        {
            return Some(AbstractValue::Tainted);
        }
        let val = args
            .iter()
            .skip(1)
            .fold(AbstractValue::Clean, |acc, v| acc.join(v));
        return Some(val.with_sanitized(CWE_MASK_LDAPI));
    }
    if SPRING_LDAP_COMPOSITE_FILTERS.contains(&ctor_ty) {
        let joined = args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v));
        return Some(if joined.is_tainted_for(CWE_MASK_LDAPI) {
            AbstractValue::Tainted
        } else {
            joined.with_sanitized(CWE_MASK_LDAPI)
        });
    }
    None
}

/// Evaluates known safe framework builder method calls (Spring LDAP `Filter.encode()`,
/// `LdapQueryBuilder.query().where("uid").is(user)`).
pub(crate) fn eval_safe_builder_call(
    obj_txt: &str,
    recv_class: Option<&str>,
    recv_val: &AbstractValue,
    mname: &str,
    args: &[AbstractValue],
) -> Option<AbstractValue> {
    let is_ldap_filter = recv_class.is_some_and(|c| {
        SPRING_LDAP_VALUE_FILTERS.contains(&c)
            || SPRING_LDAP_COMPOSITE_FILTERS.contains(&c)
            || matches!(c, "Filter" | "AbstractFilter" | "BinaryLogicalFilter")
    });
    if is_ldap_filter {
        if mname == "encode" && args.is_empty() {
            return Some(recv_val.clone());
        }
        if matches!(mname, "and" | "or") {
            let joined = args.iter().fold(recv_val.clone(), |acc, v| acc.join(v));
            return Some(if joined.is_tainted_for(CWE_MASK_LDAPI) {
                AbstractValue::Tainted
            } else {
                joined.with_sanitized(CWE_MASK_LDAPI)
            });
        }
    }
    // Spring LDAP `LdapQueryBuilder.query().where("uid").is(val)`
    if is_exact_class_receiver(obj_txt, "LdapQueryBuilder") && mname == "query" {
        return Some(AbstractValue::SafeFor(CWE_MASK_LDAPI));
    }
    let is_ldap_query_chain = recv_class.is_some_and(|c| {
        matches!(
            c,
            "LdapQueryBuilder" | "ContainerCriteria" | "ConditionCriteria"
        )
    }) || obj_txt.contains("LdapQueryBuilder")
        || obj_txt.ends_with("query()")
        || obj_txt.contains(".where(");
    if is_ldap_query_chain {
        if matches!(mname, "where" | "and" | "or") {
            if recv_val.is_tainted_for(CWE_MASK_LDAPI)
                || args
                    .first()
                    .is_some_and(|a| a.is_tainted_for(CWE_MASK_LDAPI))
            {
                return Some(AbstractValue::Tainted);
            }
            return Some(AbstractValue::SafeFor(CWE_MASK_LDAPI));
        }
        if matches!(
            mname,
            "is" | "like" | "gte" | "lte" | "whitespaceWildcardsLike" | "isPresent"
        ) {
            if recv_val.is_tainted_for(CWE_MASK_LDAPI) {
                return Some(AbstractValue::Tainted);
            }
            return Some(
                args.first()
                    .map(|a| a.with_sanitized(CWE_MASK_LDAPI))
                    .unwrap_or(AbstractValue::SafeFor(CWE_MASK_LDAPI)),
            );
        }
    }
    None
}

/// Returns true when `prefix` starts with `http://` or `https://` followed by a non-empty
/// constant host/authority (no URI-template `{`/`}`, userinfo `@`, query `?`, fragment `#`,
/// or whitespace) terminated by `/`, so appending untrusted text after it cannot control the
/// scheme or target host.
pub(crate) fn is_fixed_host_url_prefix(prefix: &str) -> bool {
    let Some(rest) = prefix
        .strip_prefix("https://")
        .or_else(|| prefix.strip_prefix("http://"))
    else {
        return false;
    };
    let Some(slash) = rest.find('/') else {
        return false;
    };
    let host = &rest[..slash];
    !host.is_empty()
        && !host.bytes().any(|b| {
            matches!(
                b,
                b'{' | b'}' | b'@' | b'?' | b'#' | b'\\' | b' ' | b'\t' | b'\r' | b'\n'
            )
        })
}

/// Joins all-`ConstStr` path constructor/factory arguments (`new File("/srv", "data")`,
/// `Paths.get("/srv", "data")`) into a single `ConstStr` path.
pub(crate) fn join_const_path_args(args: &[AbstractValue]) -> Option<AbstractValue> {
    if args.is_empty() {
        return None;
    }
    let mut parts = Vec::with_capacity(args.len());
    for a in args {
        match a {
            AbstractValue::ConstStr(s) => parts.push(s.as_str()),
            _ => return None,
        }
    }
    let mut out = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 && !out.ends_with(['/', '\\']) && !p.starts_with(['/', '\\']) {
            out.push('/');
        }
        out.push_str(p);
    }
    Some(AbstractValue::ConstStr(out))
}

/// Returns true when a constant `Path` string represents a non-trivial base directory
/// (rejecting empty strings, `/`, `\`, `.`, `..`, and bare Windows drive roots like `C:\`).
pub(crate) fn is_nontrivial_const_path_dir(s: &str) -> bool {
    let trimmed = s.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return false;
    }
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return false;
    }
    true
}

/// Extracts a leading package qualifier from a Java type or static class receiver
/// (`com.other.QueryText` -> `Some("com.other")`, `QueryText` -> `None`).
pub(crate) fn extract_type_package(raw: &str) -> Option<String> {
    let no_generics = raw.split('<').next().unwrap_or(raw).trim();
    let no_arr = no_generics.trim_end_matches("[]").trim();
    let (pkg, cls) = no_arr.rsplit_once('.')?;
    let pkg = pkg.trim();
    let cls = cls.trim();
    if !pkg.is_empty()
        && cls.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && pkg.split('.').all(|seg| {
            !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    {
        Some(pkg.to_owned())
    } else {
        None
    }
}

/// Standard Servlet / JDK external input sources (HTTP servlet requests, readers, scanners,
/// JDBC `ResultSet`, raw sockets/URL connections).
pub(crate) fn is_external_source_call(
    recv_class: Option<&str>,
    obj_txt: &str,
    mname: &str,
) -> bool {
    let low = obj_txt.to_ascii_lowercase();
    let looks_req = recv_class.is_some_and(is_framework_request_type)
        || low.contains("request")
        || low.contains("req")
        || low.contains("cookie");
    if looks_req
        && matches!(
            mname,
            "getParameter"
                | "getParameterValues"
                | "getParameterMap"
                | "getParameterNames"
                | "getHeader"
                | "getHeaders"
                | "getHeaderNames"
                | "getCookies"
                | "getQueryString"
                | "getRequestURI"
                | "getRequestURL"
                | "getPathInfo"
                | "getInputStream"
                | "getReader"
                | "getValue"
                | "getName"
        )
    {
        return true;
    }
    (mname == "readLine"
        && matches!(
            recv_class,
            Some("BufferedReader" | "Console" | "DataInputStream")
        ))
        || (matches!(mname, "nextLine" | "next") && recv_class == Some("Scanner"))
        || (mname == "getString" && (recv_class == Some("ResultSet") || low.contains("resultset")))
        || (mname == "getInputStream"
            && matches!(
                recv_class,
                Some("Socket" | "URLConnection" | "HttpURLConnection")
            ))
}

pub(crate) fn is_trusted_jvm_property(prop: &str) -> bool {
    matches!(
        prop,
        "os.name"
            | "os.arch"
            | "os.version"
            | "user.dir"
            | "user.home"
            | "user.name"
            | "java.io.tmpdir"
            | "java.home"
            | "java.version"
            | "file.separator"
            | "path.separator"
            | "line.separator"
    )
}

/// Pure JDK static/instance method evaluation (`String`, `Integer.parseInt`, `Base64`,
/// `Paths.get`/`Path.of`, `String` instance transforms, and `Path` value-preserving getters).
pub(crate) fn eval_jdk_pure_method(
    obj_txt: &str,
    is_instance_receiver: bool,
    recv_class: Option<&str>,
    recv: &AbstractValue,
    mname: &str,
    args: &[AbstractValue],
) -> Option<AbstractValue> {
    if obj_txt == "String" {
        return match mname {
            "valueOf" => Some(args.first().cloned().unwrap_or(AbstractValue::Unknown)),
            "format" => Some(args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v))),
            _ => None,
        };
    }
    if matches!(
        mname,
        "parseInt" | "parseLong" | "parseDouble" | "parseFloat" | "parseBoolean"
    ) && matches!(
        obj_txt,
        "Integer" | "Long" | "Double" | "Float" | "Boolean" | "Short" | "Byte"
    ) {
        return Some(AbstractValue::Clean);
    }
    if matches!(mname, "get" | "of")
        && (is_exact_class_receiver(obj_txt, "Paths") || is_exact_class_receiver(obj_txt, "Path"))
    {
        if let Some(const_path) = join_const_path_args(args) {
            return Some(const_path);
        }
        return Some(
            if args.iter().any(|a| matches!(a, AbstractValue::Tainted)) {
                AbstractValue::Tainted
            } else {
                AbstractValue::Unknown
            },
        );
    }
    if matches!(
        mname,
        "decode" | "decodeBase64" | "encodeBase64" | "encodeToString"
    ) && (obj_txt.contains("Base64")
        || obj_txt.contains("Decoder")
        || obj_txt.contains("Encoder"))
    {
        let input = args.first().unwrap_or(recv);
        return Some(if input.is_always_safe() {
            AbstractValue::Clean
        } else if matches!(input, AbstractValue::Tainted) {
            AbstractValue::Tainted
        } else {
            AbstractValue::Unknown
        });
    }
    // Instance-only JDK methods: never apply to static utility classes, unqualified calls, or
    // receivers whose known class is outside standard JDK value types (so user-defined overrides
    // like `SafeBox.toString()` or non-JDK `foo.length()` are never intercepted).
    if !is_instance_receiver {
        return None;
    }
    if let Some(cls) = recv_class {
        if !matches!(
            cls,
            "String"
                | "CharSequence"
                | "StringBuilder"
                | "StringBuffer"
                | "File"
                | "Path"
                | "URI"
                | "URL"
                | "StringTokenizer"
                | "Class"
                | "Integer"
                | "Long"
                | "Short"
                | "Byte"
                | "Double"
                | "Float"
                | "Boolean"
                | "Character"
                | "UUID"
                | "BigInteger"
                | "BigDecimal"
        ) {
            return None;
        }
    }
    match mname {
        "charAt" => {
            if let (AbstractValue::ConstStr(s), Some(i)) =
                (recv, args.first().and_then(AbstractValue::as_const_int))
            {
                if i >= 0 {
                    if let Some(ch) = s.chars().nth(i as usize) {
                        return Some(AbstractValue::ConstChar(ch));
                    }
                }
            }
            Some(if recv.is_always_safe() {
                AbstractValue::Clean
            } else {
                recv.clone()
            })
        }
        "length" => {
            if let AbstractValue::ConstStr(s) = recv {
                return Some(AbstractValue::ConstInt(s.chars().count() as i64));
            }
            Some(AbstractValue::Clean)
        }
        "substring" => {
            if let AbstractValue::ConstStr(s) = recv {
                let chars: Vec<char> = s.chars().collect();
                if let Some(start) = args.first().and_then(AbstractValue::as_const_int) {
                    let st = start.max(0) as usize;
                    let end = args
                        .get(1)
                        .and_then(AbstractValue::as_const_int)
                        .map(|e| e.max(0) as usize)
                        .unwrap_or(chars.len());
                    if st <= end && end <= chars.len() {
                        return Some(AbstractValue::ConstStr(chars[st..end].iter().collect()));
                    }
                }
            }
            Some(recv.clone())
        }
        "toLowerCase" => Some(match recv {
            AbstractValue::ConstStr(s) => AbstractValue::ConstStr(s.to_lowercase()),
            _ => recv.clone(),
        }),
        "toUpperCase" => Some(match recv {
            AbstractValue::ConstStr(s) => AbstractValue::ConstStr(s.to_uppercase()),
            _ => recv.clone(),
        }),
        "trim" | "strip" => Some(match recv {
            AbstractValue::ConstStr(s) => AbstractValue::ConstStr(s.trim().to_owned()),
            _ => recv.clone(),
        }),
        "concat" => {
            let rhs = args.first().unwrap_or(&AbstractValue::Unknown);
            Some(match (recv.as_const_str(), rhs.as_const_str()) {
                (Some(a), Some(b)) => AbstractValue::ConstStr(format!("{a}{b}")),
                _ => recv.join(rhs),
            })
        }
        "split" => Some(if recv.is_always_safe() {
            AbstractValue::Clean
        } else {
            recv.clone()
        }),
        "equals" => {
            if let (AbstractValue::ConstStr(a), Some(AbstractValue::ConstStr(b))) =
                (recv, args.first())
            {
                return Some(AbstractValue::ConstBool(a == b));
            }
            Some(AbstractValue::Unknown)
        }
        "equalsIgnoreCase" => {
            if let (AbstractValue::ConstStr(a), Some(AbstractValue::ConstStr(b))) =
                (recv, args.first())
            {
                return Some(AbstractValue::ConstBool(a.eq_ignore_ascii_case(b)));
            }
            Some(AbstractValue::Unknown)
        }
        "startsWith" => {
            if let (AbstractValue::ConstStr(a), Some(AbstractValue::ConstStr(b))) =
                (recv, args.first())
            {
                return Some(AbstractValue::ConstBool(a.starts_with(b.as_str())));
            }
            Some(AbstractValue::Unknown)
        }
        "endsWith" => {
            if let (AbstractValue::ConstStr(a), Some(AbstractValue::ConstStr(b))) =
                (recv, args.first())
            {
                return Some(AbstractValue::ConstBool(a.ends_with(b.as_str())));
            }
            Some(AbstractValue::Unknown)
        }
        "indexOf" => {
            if let (AbstractValue::ConstStr(a), Some(AbstractValue::ConstStr(b))) =
                (recv, args.first())
            {
                let idx = a.find(b.as_str()).map(|i| i as i64).unwrap_or(-1);
                return Some(AbstractValue::ConstInt(idx));
            }
            Some(AbstractValue::Clean)
        }
        "toCharArray" | "getBytes" | "toString" | "getAbsolutePath" | "getCanonicalPath"
        | "getPath" | "getFile" | "getFD" | "toPath" | "toFile" | "toURI" | "toURL"
        | "nextToken" | "normalize" | "toAbsolutePath" | "getFileName"
            if args.is_empty() =>
        {
            Some(recv.clone())
        }
        "getResource" | "getResourceAsStream" => {
            if args.iter().all(AbstractValue::is_always_safe) {
                Some(AbstractValue::Clean)
            } else {
                Some(AbstractValue::Unknown)
            }
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Sinks
// ---------------------------------------------------------------------------------------------

/// Call shape shared by all sink matchers.
struct Call<'a> {
    obj: &'a str,
    low: String,
    recv: Option<&'a str>,
    m: &'a str,
    args: &'a [AbstractValue],
}

impl Call<'_> {
    fn recv_is(&self, classes: &[&str]) -> bool {
        self.recv.is_some_and(|c| classes.contains(&c))
    }

    fn recv_has(&self, needle: &str) -> bool {
        self.recv.is_some_and(|c| c.contains(needle))
    }

    fn low_has(&self, needles: &[&str]) -> bool {
        contains_any(&self.low, needles)
    }

    fn m_in(&self, names: &[&str]) -> bool {
        names.contains(&self.m)
    }

    /// HTTP clients and executors: their `execute` / `query` are never SQL.
    fn is_http_or_executor(&self) -> bool {
        self.low_has(&["http", "client", "executor", "resttemplate"])
            || self.recv_has("Http")
            || self.recv_has("Client")
            || self.recv_has("Executor")
    }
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

/// Matches a method call against the Java framework sink catalog.
pub(crate) fn match_framework_sink(
    obj_txt: &str,
    recv_class: Option<&str>,
    mname: &str,
    args: &[AbstractValue],
) -> Option<FrameworkSinkHit> {
    let obj = obj_txt.trim();
    let call = Call {
        obj,
        low: obj.to_ascii_lowercase(),
        recv: recv_class,
        m: mname,
        args,
    };
    match_deser_sink(&call)
        .or_else(|| match_expression_language_sink(&call))
        .or_else(|| match_script_engine_sink(&call))
        .or_else(|| match_template_sink(&call))
        .or_else(|| match_ssrf_sink(&call))
        .or_else(|| match_spring_sql_sink(&call))
        .or_else(|| match_orm_sql_sink(&call))
        .or_else(|| match_lightweight_sql_sink(&call))
        .or_else(|| match_datastore_sql_sink(&call))
        .or_else(|| match_nosql_sink(&call))
        .or_else(|| match_integration_sink(&call))
        .or_else(|| match_redirect_sink(&call))
        .or_else(|| match_xss_sink(&call))
        .or_else(|| match_header_session_sink(&call))
        .or_else(|| match_path_sink(&call))
        .or_else(|| match_misc_sink(&call))
}

/// Matches a constructor call (`new HttpGet(url)`, `new RedirectView(url)`,
/// `new BasicDBObject("$where", js)`, ...) by its type name (simple or qualified, generics
/// allowed) and, where the danger depends on a literal key, its evaluated arguments.
pub(crate) fn match_framework_constructor_sink(
    ctor_ty: &str,
    args: &[AbstractValue],
) -> Option<FrameworkSinkHit> {
    let base = ctor_ty.split('<').next().unwrap_or(ctor_ty).trim();
    let simple = base.rsplit('.').next().unwrap_or(base);
    if let Some(hit) = match_datastore_constructor_sink(simple, args) {
        return Some(hit);
    }
    match simple {
        "HttpGet" | "HttpPost" | "HttpPut" | "HttpDelete" | "HttpPatch" | "HttpHead"
        | "HttpOptions" | "HttpTrace" => hit(
            "CWE-918",
            "otto.verifier.java.apache-httpclient-ssrf",
            "Tainted URL reaches an Apache HttpClient request constructor.",
            SinkArgScope::Index(0),
        ),
        "UrlResource" => hit(
            "CWE-918",
            "otto.verifier.java.spring-urlresource-ssrf",
            "Tainted URL reaches a Spring UrlResource.",
            SinkArgScope::All,
        ),
        "RedirectView" => hit(
            "CWE-601",
            "otto.verifier.java.spring-redirectview",
            "Tainted URL reaches a Spring RedirectView.",
            SinkArgScope::Index(0),
        ),
        "FileSystemResource" | "PathResource" => hit(
            "CWE-22",
            "otto.verifier.java.spring-resource-path",
            "Tainted path reaches a Spring file-system Resource.",
            SinkArgScope::Index(0),
        ),
        "BasicQuery" => hit(
            "CWE-943",
            "otto.verifier.java.spring-data-mongo-nosqli",
            "Tainted JSON query text reaches a Spring Data MongoDB BasicQuery.",
            SinkArgScope::All,
        ),
        "Template" => hit(
            "CWE-94",
            "otto.verifier.java.freemarker-ssti",
            "Tainted template source reaches a FreeMarker Template constructor.",
            SinkArgScope::All,
        ),
        "CommandLine" => hit(
            "CWE-78",
            "otto.verifier.java.commons-exec-cmdi",
            "Tainted executable reaches an Apache Commons Exec CommandLine.",
            SinkArgScope::Index(0),
        ),
        _ => None,
    }
}

/// MongoDB JavaScript operators that execute server-side code.
fn is_mongo_js_operator(v: Option<&AbstractValue>) -> bool {
    matches!(v, Some(AbstractValue::ConstStr(k)) if matches!(k.as_str(), "$where" | "$function" | "$accumulator"))
}

/// Database / data-store constructors: raw SQL / CQL call objects, raw query documents and
/// Redis Lua scripts.
fn match_datastore_constructor_sink(
    simple: &str,
    args: &[AbstractValue],
) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    match simple {
        // EclipseLink raw SQL calls / queries, DataStax driver 3.x statements
        "SQLCall" | "DataReadQuery" | "DataModifyQuery" | "SimpleStatement" => hit(
            "CWE-89",
            "otto.verifier.java.raw-sql-object",
            SQL_MSG,
            Index(0),
        ),
        // Spring Data Elasticsearch / Neo4j raw string queries
        "StringQuery" => hit(
            "CWE-943",
            "otto.verifier.java.raw-nosql-query",
            NOSQL_MSG,
            Index(0),
        ),
        // MongoDB `new BasicDBObject("$where", js)` / `new Document("$where", js)`
        "BasicDBObject" | "Document" | "BsonDocument" if is_mongo_js_operator(args.first()) => hit(
            "CWE-943",
            "otto.verifier.java.mongo-where-injection",
            NOSQL_MSG,
            Index(1),
        ),
        // Spring Data Redis Lua script
        "DefaultRedisScript" => hit(
            "CWE-94",
            "otto.verifier.java.redis-lua-injection",
            CODE_MSG,
            Index(0),
        ),
        _ => None,
    }
}

const DESER_MSG: &str = "Tainted data reaches an unsafe deserializer.";

fn match_deser_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    // Legacy `enableDefaultTyping*` is unconditionally unsafe; `activateDefaultTyping*`
    // accepts a `PolymorphicTypeValidator` at arg 0, so do NOT raise unconditional High when
    // a validator argument is present.
    if c.m_in(&["enableDefaultTyping", "enableDefaultTypingAsProperty"])
        || (c.m_in(&["activateDefaultTyping", "activateDefaultTypingAsProperty"])
            && c.args.is_empty())
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.jackson-default-typing",
            "Jackson polymorphic default typing enables gadget-chain deserialization.",
            SinkArgScope::Unconditional,
        );
    }
    if c.m == "setAutoTypeSupport" && matches!(c.args.first(), Some(AbstractValue::ConstBool(true)))
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.fastjson-autotype",
            "Fastjson autoType support enables arbitrary class deserialization.",
            SinkArgScope::Unconditional,
        );
    }
    if c.m == "fromXML" {
        return hit(
            "CWE-502",
            "otto.verifier.java.xstream-deser",
            DESER_MSG,
            SinkArgScope::Index(0),
        );
    }
    if c.m_in(&["load", "loadAll", "loadAs"])
        && (c.recv_is(&["Yaml"]) || c.obj.contains("new Yaml(") || c.low.ends_with("yaml"))
        && !c.obj.contains("SafeConstructor")
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.snakeyaml-deser",
            DESER_MSG,
            SinkArgScope::Index(0),
        );
    }
    let stream_types = [
        "ObjectInputStream",
        "XMLDecoder",
        "HessianInput",
        "Hessian2Input",
    ];
    if c.m_in(&["readObject", "readUnshared"])
        && (c.recv_is(&stream_types) || contains_any(c.obj, &stream_types))
        && !c.recv_is(&["ValidatingObjectInputStream"])
        && !c.obj.contains("ValidatingObjectInputStream")
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.object-stream-deser",
            DESER_MSG,
            SinkArgScope::Receiver,
        );
    }
    if c.m_in(&["readClassAndObject", "readObject", "readObjectOrNull"])
        && (c.recv_is(&["Kryo"]) || c.low.contains("kryo"))
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.kryo-deser",
            DESER_MSG,
            SinkArgScope::Index(0),
        );
    }
    None
}

const CODE_MSG: &str = "Tainted data is evaluated as an expression, script, or template.";

fn match_expression_language_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{FirstN, Index};
    if c.m_in(&["parseExpression", "parseRaw"])
        && (c.recv_has("ExpressionParser")
            || c.obj.contains("ExpressionParser")
            || c.low.contains("parser"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.spring-spel",
            CODE_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["ELProcessor"]) || c.low.contains("elprocessor"))
        && c.m_in(&["eval", "getValue", "setValue"])
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.jakarta-el",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m == "createMethodExpression" || (c.m == "createValueExpression" && c.args.len() != 2) {
        return hit(
            "CWE-94",
            "otto.verifier.java.jakarta-el",
            CODE_MSG,
            Index(1),
        );
    }
    if (c.obj == "Ognl" || c.obj.ends_with(".Ognl"))
        && c.m_in(&["getValue", "setValue", "parseExpression", "compile"])
    {
        return hit("CWE-94", "otto.verifier.java.ognl", CODE_MSG, Index(0));
    }
    if (c.recv_is(&["OgnlUtil"]) || c.low.contains("ognlutil"))
        && c.m_in(&["getValue", "setValue", "compile", "callMethod"])
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.struts-ognl",
            CODE_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["ValueStack", "OgnlValueStack"]) || c.obj.contains("ValueStack"))
        && c.m_in(&["findValue", "findString", "setValue", "setParameter"])
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.struts-valuestack",
            CODE_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("TextParseUtil")
        && c.m_in(&["translateVariables", "translateVariablesCollection"])
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.struts-ognl",
            CODE_MSG,
            FirstN(2),
        );
    }
    if (c.obj == "MVEL" || c.obj.ends_with(".MVEL"))
        && c.m_in(&[
            "eval",
            "evalToString",
            "evalToBoolean",
            "compileExpression",
            "compileSetExpression",
        ])
    {
        return hit("CWE-94", "otto.verifier.java.mvel", CODE_MSG, Index(0));
    }
    if c.obj.ends_with("TemplateRuntime") && c.m == "eval" {
        return hit("CWE-94", "otto.verifier.java.mvel", CODE_MSG, Index(0));
    }
    if (c.recv_has("Jexl") || c.low.contains("jexl"))
        && c.m_in(&["createExpression", "createScript", "createTemplate"])
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.jexl",
            CODE_MSG,
            SinkArgScope::All,
        );
    }
    None
}

fn match_script_engine_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{Index, Last};
    let jsr223 = c.recv_is(&[
        "ScriptEngine",
        "Compilable",
        "AbstractScriptEngine",
        "NashornScriptEngine",
        "GraalJSScriptEngine",
    ]) || c.obj.contains("getEngineBy")
        || (c.low.contains("engine") && !c.low.contains("template"));
    if jsr223 && c.m == "eval" {
        return hit(
            "CWE-94",
            "otto.verifier.java.script-engine",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m == "compile" && (c.recv_is(&["Compilable"]) || c.obj.contains("Compilable")) {
        return hit(
            "CWE-94",
            "otto.verifier.java.script-engine",
            CODE_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["GroovyShell"]) || c.obj.contains("GroovyShell"))
        && c.m_in(&["evaluate", "parse", "run"])
    {
        return hit("CWE-94", "otto.verifier.java.groovy", CODE_MSG, Index(0));
    }
    if c.m == "parseClass"
        && (c.recv_is(&["GroovyClassLoader"]) || c.low.contains("groovyclassloader"))
    {
        return hit("CWE-94", "otto.verifier.java.groovy", CODE_MSG, Index(0));
    }
    if (c.obj == "Eval" || c.obj.ends_with(".Eval")) && c.m_in(&["me", "x", "xy", "xyz"]) {
        return hit("CWE-94", "otto.verifier.java.groovy", CODE_MSG, Last);
    }
    // Rhino: `evaluateString(scope, source, ...)` takes source at arg 1;
    // `compileString(source, sourceName, lineno, sd)` takes source at arg 0.
    if c.m == "evaluateString" {
        return hit("CWE-94", "otto.verifier.java.rhino", CODE_MSG, Index(1));
    }
    if c.m == "compileString" {
        return hit("CWE-94", "otto.verifier.java.rhino", CODE_MSG, Index(0));
    }
    None
}

fn match_template_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{Index, Last};
    if c.m == "evaluate"
        && (c.obj == "Velocity"
            || c.obj.ends_with(".Velocity")
            || c.recv_is(&["VelocityEngine", "RuntimeInstance", "RuntimeServices"])
            || c.low.contains("velocity"))
    {
        return hit("CWE-94", "otto.verifier.java.velocity-ssti", CODE_MSG, Last);
    }
    if c.m == "putTemplate" && (c.recv_is(&["StringTemplateLoader"]) || c.low.contains("loader")) {
        return hit(
            "CWE-94",
            "otto.verifier.java.freemarker-ssti",
            CODE_MSG,
            Index(1),
        );
    }
    if c.m == "getLiteralTemplate" {
        return hit(
            "CWE-94",
            "otto.verifier.java.pebble-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m_in(&["render", "renderForResult"])
        && (c.recv_is(&["Jinjava"]) || c.low.contains("jinjava"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.jinjava-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m == "createTemplate"
        && (c.recv.is_some_and(|r| r.ends_with("TemplateEngine"))
            || c.obj.contains("TemplateEngine"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.groovy-template-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    None
}

const SSRF_MSG: &str =
    "Tainted URL reaches an outbound HTTP request (server-side request forgery).";

const REST_TEMPLATE_METHODS: &[&str] = &[
    "getForObject",
    "getForEntity",
    "postForObject",
    "postForEntity",
    "postForLocation",
    "exchange",
    "execute",
    "put",
    "delete",
    "headForHeaders",
    "optionsForAllow",
    "patchForObject",
];

const HTTP_VERB_FACTORIES: &[&str] = &[
    "get", "post", "put", "delete", "head", "patch", "options", "trace", "Get", "Post", "Put",
    "Delete", "Head", "Patch", "Options", "Trace", "GET", "POST", "PUT", "DELETE", "HEAD", "PATCH",
    "OPTIONS",
];

fn match_ssrf_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index, Last, Receiver};
    const RULE: &str = "otto.verifier.java.ssrf";
    // Spring RestTemplate (its `execute` is HTTP, never SQL). Use `All` so URI template
    // variable arguments (`rest.getForObject("http://{h}/x", String.class, h)`) are checked.
    if (c.recv_is(&["RestTemplate", "RestOperations", "TestRestTemplate"])
        || c.low.contains("resttemplate"))
        && c.m_in(REST_TEMPLATE_METHODS)
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.spring-resttemplate-ssrf",
            SSRF_MSG,
            All,
        );
    }
    // Spring WebClient / RestClient, java.net.http builders: `.uri(template, vars...)`
    if c.m == "uri"
        && (c.low_has(&["webclient", "restclient", "httprequest", "client"])
            || c.recv.is_some_and(|r| r.ends_with("UriSpec")))
    {
        return hit("CWE-918", RULE, SSRF_MSG, All);
    }
    if c.m == "create" && matches!(c.obj, "WebClient" | "RestClient" | "HttpClient") {
        return hit("CWE-918", RULE, SSRF_MSG, All);
    }
    if c.m_in(&["baseUrl", "baseUri"])
        && (c.low.contains("builder") || c.recv.is_some_and(|r| r.ends_with("Builder")))
    {
        return hit("CWE-918", RULE, SSRF_MSG, All);
    }
    // java.net.http `HttpRequest.newBuilder(uri)`, Micronaut `HttpRequest.GET(uri)`
    if c.obj == "HttpRequest" && (c.m == "newBuilder" || c.m_in(HTTP_VERB_FACTORIES)) {
        return hit("CWE-918", RULE, SSRF_MSG, Index(0));
    }
    // Feign `Feign.builder().target(Api.class, url)`
    if c.m == "target" && c.obj.contains("Feign") {
        return hit("CWE-918", RULE, SSRF_MSG, Last);
    }
    // JAX-RS / Jersey / RESTEasy / Dropwizard JerseyClient `client.target(url)`
    if c.m == "target"
        && (c.recv_is(&["Client", "JerseyClient", "ResteasyClient"]) || c.low.contains("client"))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.jaxrs-client-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // Micronaut HttpClient
    if c.m_in(&[
        "retrieve",
        "exchange",
        "jsonStream",
        "dataStream",
        "exchangeStream",
        "eventStream",
    ]) && (c.recv_has("HttpClient") || c.low.contains("client"))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.micronaut-client-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // java.net.URL `new URL(url).openConnection()` (the URL receiver carries the taint)
    if c.m_in(&["openConnection", "openStream"])
        && (c.recv_is(&["URL"]) || c.obj.contains("new URL(") || c.obj.contains("toURL()"))
    {
        return hit("CWE-918", RULE, SSRF_MSG, Receiver);
    }
    match_http_library_ssrf(c)
}

fn match_http_library_ssrf(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    // Play WSClient `ws.url(url)`
    if c.m == "url"
        && (c.recv_is(&["WSClient", "StandaloneWSClient", "AhcWSClient"])
            || c.low == "ws"
            || c.low.ends_with("wsclient"))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.play-ws-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // OkHttp `new Request.Builder().url(url)`, `HttpUrl.parse(url)`
    if c.m == "url" && (c.obj.contains("Request.Builder") || c.recv_is(&["Builder"])) {
        return hit(
            "CWE-918",
            "otto.verifier.java.okhttp-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    if c.obj == "HttpUrl" && c.m_in(&["parse", "get"]) {
        return hit(
            "CWE-918",
            "otto.verifier.java.okhttp-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // Apache HttpClient 5 fluent `Request.get(url)` and request builders
    if (c.obj == "Request" || c.obj.ends_with("RequestBuilder") || c.obj == "RequestEntity")
        && c.m_in(HTTP_VERB_FACTORIES)
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.apache-httpclient-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    if c.m == "setUri" && (c.recv_has("Request") || c.low_has(&["request", "builder"])) {
        return hit(
            "CWE-918",
            "otto.verifier.java.apache-httpclient-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // Vert.x WebClient absolute-URL requests
    if c.m_in(&[
        "getAbs",
        "postAbs",
        "putAbs",
        "deleteAbs",
        "headAbs",
        "patchAbs",
    ]) {
        return hit(
            "CWE-918",
            "otto.verifier.java.vertx-webclient-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    if c.m == "requestAbs" {
        return hit(
            "CWE-918",
            "otto.verifier.java.vertx-webclient-ssrf",
            SSRF_MSG,
            Index(1),
        );
    }
    None
}

const SQL_MSG: &str =
    "Tainted SQL text reaches query execution (only the SQL argument is checked; bound parameters are safe).";

const SPRING_JDBC_METHODS: &[&str] = &[
    "query",
    "queryForObject",
    "queryForList",
    "queryForMap",
    "queryForRowSet",
    "queryForStream",
    "queryForLong",
    "queryForInt",
    "update",
    "execute",
];

fn match_spring_sql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    let jdbc = c.low.contains("jdbc") || c.recv_has("Jdbc") || c.recv_has("JDBC");
    // `batchUpdate(String... sql)` accepts multiple SQL statements across positional args.
    if jdbc && !c.low.contains(".sql(") && c.m == "batchUpdate" {
        return hit(
            "CWE-89",
            "otto.verifier.java.spring-jdbc-sqli",
            SQL_MSG,
            All,
        );
    }
    if jdbc && !c.low.contains(".sql(") && c.m_in(SPRING_JDBC_METHODS) {
        return hit(
            "CWE-89",
            "otto.verifier.java.spring-jdbc-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    if c.m == "sql" && (jdbc || c.recv_is(&["DatabaseClient"]) || c.low.contains("databaseclient"))
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.spring-jdbc-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    if (c.obj == "JpaSort" || c.obj.ends_with(".JpaSort")) && c.m == "unsafe" {
        return hit(
            "CWE-89",
            "otto.verifier.java.spring-data-jpasort-sqli",
            SQL_MSG,
            All,
        );
    }
    if c.m == "executeCommand"
        && (c.recv_has("MongoTemplate")
            || c.recv_is(&["MongoOperations", "ReactiveMongoOperations"])
            || c.low.contains("mongotemplate"))
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.spring-data-mongo-nosqli",
            "Tainted command JSON reaches MongoTemplate.executeCommand.",
            Index(0),
        );
    }
    None
}

const JPA_QUERY_METHODS: &[&str] = &[
    "createQuery",
    "createNativeQuery",
    "createSQLQuery",
    "createSelectionQuery",
    "createMutationQuery",
    "createNativeMutationQuery",
];

const MYBATIS_SQL_BUILDER: &[&str] = &[
    "SELECT",
    "SELECT_DISTINCT",
    "FROM",
    "JOIN",
    "INNER_JOIN",
    "LEFT_OUTER_JOIN",
    "RIGHT_OUTER_JOIN",
    "OUTER_JOIN",
    "WHERE",
    "GROUP_BY",
    "HAVING",
    "ORDER_BY",
    "SET",
    "VALUES",
    "INTO_COLUMNS",
    "INTO_VALUES",
    "UPDATE",
    "DELETE_FROM",
    "INSERT_INTO",
    "LIMIT",
    "OFFSET",
];

fn match_orm_sql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    if c.m_in(JPA_QUERY_METHODS) {
        let orm_recv = c.m_in(&[
            "createNativeQuery",
            "createSQLQuery",
            "createNativeMutationQuery",
        ]) || c.recv_is(&[
            "EntityManager",
            "Session",
            "StatelessSession",
            "SharedSessionContract",
        ]) || c.low.contains("entitymanager")
            || c.low.contains("session")
            || c.low == "em"
            || c.low.ends_with(".em");
        if orm_recv {
            return hit(
                "CWE-89",
                "otto.verifier.java.jpa-hibernate-sqli",
                SQL_MSG,
                Index(0),
            );
        }
    }
    if c.obj.ends_with("Restrictions") && c.m == "sqlRestriction" {
        return hit(
            "CWE-89",
            "otto.verifier.java.jpa-hibernate-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["SqlRunner"]) || c.low.contains("sqlrunner"))
        && c.m_in(&[
            "selectOne",
            "selectAll",
            "insert",
            "update",
            "delete",
            "run",
        ])
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.mybatis-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["SQL", "AbstractSQL"]) || c.obj.contains("new SQL()"))
        && c.m_in(MYBATIS_SQL_BUILDER)
    {
        return hit("CWE-89", "otto.verifier.java.mybatis-sqli", SQL_MSG, All);
    }
    if c.recv_has("Wrapper") || c.low.contains("wrapper") {
        // Every MyBatis-Plus raw-SQL wrapper method has a `(boolean condition, ...)` overload
        // that shifts all arguments by 1; use `All` so shifted SQL arguments are never refuted.
        if c.m_in(&[
            "apply",
            "last",
            "exists",
            "notExists",
            "having",
            "setSql",
            "inSql",
            "notInSql",
            "eqSql",
            "gtSql",
            "geSql",
            "ltSql",
            "leSql",
        ]) {
            return hit(
                "CWE-89",
                "otto.verifier.java.mybatis-plus-sqli",
                SQL_MSG,
                All,
            );
        }
    }
    None
}

const VERTX_SQL_TYPES: &[&str] = &[
    "SqlClient",
    "Pool",
    "SqlConnection",
    "PgPool",
    "MySQLPool",
    "JDBCPool",
    "PgConnection",
    "MySQLConnection",
    "OraclePool",
    "OracleConnection",
    "MSSQLPool",
    "MSSQLConnection",
    "DB2Pool",
];

fn match_lightweight_sql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    // JDBI (Dropwizard)
    if (c.recv_is(&["Handle"])
        || c.low == "handle"
        || c.low.ends_with(".handle")
        || c.low.contains("jdbi"))
        && c.m_in(&[
            "createQuery",
            "createUpdate",
            "createCall",
            "createScript",
            "prepareBatch",
            "execute",
            "select",
        ])
        && !c.is_http_or_executor()
    {
        return hit("CWE-89", "otto.verifier.java.jdbi-sqli", SQL_MSG, Index(0));
    }
    // Vert.x reactive SQL clients
    if (c.recv_is(VERTX_SQL_TYPES)
        || c.low_has(&["pool", "sqlclient", "sqlconnection", "pgclient"]))
        && c.m_in(&["query", "preparedQuery"])
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.vertx-sql-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    // Vert.x legacy JDBC client
    if c.recv_is(&["JDBCClient", "SQLClient", "SQLConnection", "SQLOperations"])
        && c.m_in(&[
            "query",
            "queryWithParams",
            "querySingle",
            "querySingleWithParams",
            "update",
            "updateWithParams",
            "call",
            "callWithParams",
            "execute",
        ])
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.vertx-sql-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    // jOOQ plain-SQL API
    let dsl_static = c.obj == "DSL" || c.obj.ends_with(".DSL");
    if dsl_static && c.m_in(&["condition", "field", "table", "sql", "query", "resultQuery"]) {
        return hit("CWE-89", "otto.verifier.java.jooq-sqli", SQL_MSG, Index(0));
    }
    if !dsl_static
        && (c.recv_is(&["DSLContext"]) || c.low.contains("dsl"))
        && c.m_in(&[
            "fetch",
            "fetchOne",
            "fetchOptional",
            "fetchSingle",
            "fetchLazy",
            "fetchStream",
            "fetchValue",
            "fetchMany",
            "execute",
            "resultQuery",
            "query",
        ])
    {
        return hit("CWE-89", "otto.verifier.java.jooq-sqli", SQL_MSG, Index(0));
    }
    None
}

const EBEAN_SQL_METHODS: &[&str] = &[
    "sqlQuery",
    "createSqlQuery",
    "sqlUpdate",
    "createSqlUpdate",
    "createCallableSql",
];

const QUERYDSL_TYPED_TEMPLATES: &[&str] = &[
    "numberTemplate",
    "dateTemplate",
    "dateTimeTemplate",
    "timeTemplate",
    "comparableTemplate",
    "simpleTemplate",
    "enumTemplate",
    "template",
];

/// Cassandra, ClickHouse, QueryDSL, EclipseLink, Ebean, Sql2o, Commons DbUtils and R2DBC raw
/// SQL / CQL entry points (bound values are never checked).
fn match_datastore_sql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let cassandra = c.recv_is(&["CqlSession", "Session", "AsyncCqlSession"])
        || c.recv_has("Cassandra")
        || c.low_has(&["cqlsession", "cassandra"]);
    if cassandra
        && c.m_in(&[
            "execute",
            "executeAsync",
            "executeReactive",
            "prepare",
            "prepareAsync",
            "select",
            "selectOne",
            "stream",
            "slice",
        ])
        && !c.is_http_or_executor()
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.cassandra-cqli",
            SQL_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("SimpleStatement") && c.m_in(&["newInstance", "builder"]) {
        return hit(
            "CWE-89",
            "otto.verifier.java.cassandra-cqli",
            SQL_MSG,
            Index(0),
        );
    }
    // Cassandra `QueryBuilder.raw(cql)`, Ebean `where().raw(sql)`
    if c.m == "raw"
        && (c.obj.ends_with("QueryBuilder") || c.obj.contains("where()") || c.obj.ends_with("Expr"))
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.raw-sql-fragment",
            SQL_MSG,
            Index(0),
        );
    }
    if (c.recv_has("ClickHouse") || c.low.contains("clickhouse"))
        && c.m_in(&["query", "queryAll", "queryRecords", "execute", "sql"])
    {
        return hit(
            "CWE-89",
            "otto.verifier.java.clickhouse-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("Expressions") {
        if c.m_in(&["stringTemplate", "booleanTemplate"]) {
            return hit(
                "CWE-89",
                "otto.verifier.java.querydsl-template-sqli",
                SQL_MSG,
                Index(0),
            );
        }
        if c.m_in(QUERYDSL_TYPED_TEMPLATES) {
            return hit(
                "CWE-89",
                "otto.verifier.java.querydsl-template-sqli",
                SQL_MSG,
                Index(1),
            );
        }
    }
    if c.m_in(&["executeSQL", "executeNonSelectingSQL"]) {
        return hit(
            "CWE-89",
            "otto.verifier.java.eclipselink-sqli",
            SQL_MSG,
            Index(0),
        );
    }
    let ebean = matches!(c.obj, "DB" | "Ebean")
        || c.recv_is(&["Database", "EbeanServer"])
        || c.low.contains("ebean");
    if ebean && c.m_in(EBEAN_SQL_METHODS) {
        return hit("CWE-89", "otto.verifier.java.ebean-sqli", SQL_MSG, Index(0));
    }
    if ebean && c.m_in(&["findNative", "createQuery"]) {
        return hit("CWE-89", "otto.verifier.java.ebean-sqli", SQL_MSG, Index(1));
    }
    if c.m_in(&["createQuery", "createQueryWithParams"])
        && (c.recv_is(&["Sql2o", "Connection"])
            || c.low.contains("sql2o")
            || matches!(c.low.as_str(), "con" | "conn" | "connection"))
    {
        return hit("CWE-89", "otto.verifier.java.sql2o-sqli", SQL_MSG, Index(0));
    }
    // Commons DbUtils: `query(sql, rsh, params)` / `update(sql, param)` or
    // `query(conn, sql, rsh, params)` / `update(conn, sql, param)`.
    // Disambiguate using arg 0: a `Connection` is never `ConstStr` or tainted.
    if (c.recv_is(&["QueryRunner", "AsyncQueryRunner"])
        || c.low.contains("queryrunner")
        || c.low == "run")
        && c.m_in(&[
            "query",
            "update",
            "insert",
            "execute",
            "batch",
            "insertBatch",
        ])
    {
        let scope = if matches!(c.args.first(), Some(AbstractValue::ConstStr(_)))
            || c.args.first().is_some_and(AbstractValue::is_any_tainted)
            || c.args.len() < 2
        {
            Index(0)
        } else {
            Index(1)
        };
        return hit("CWE-89", "otto.verifier.java.dbutils-sqli", SQL_MSG, scope);
    }
    // R2DBC `connection.createStatement(sql)` (JDBC's no-argument form has nothing to check)
    if c.m == "createStatement" && (c.recv_has("Connection") || c.low.contains("conn")) {
        return hit("CWE-89", "otto.verifier.java.r2dbc-sqli", SQL_MSG, Index(0));
    }
    None
}

const NOSQL_MSG: &str =
    "Tainted data reaches a raw NoSQL query, command document, or server-side script.";

const REDIS_COMMAND_TYPES: &[&str] = &[
    "Jedis",
    "JedisCluster",
    "JedisPooled",
    "UnifiedJedis",
    "RedisCommands",
    "RedisAsyncCommands",
    "RedisReactiveCommands",
    "RedisClusterCommands",
];

/// MongoDB, Redis, Neo4j and Elasticsearch raw query / script entry points.
fn match_nosql_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    if c.m == "parse"
        && (c.obj.ends_with("Document")
            || c.obj.ends_with("BasicDBObject")
            || c.obj.ends_with("BsonDocument"))
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.mongo-raw-json",
            NOSQL_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("Filters") && c.m == "where" {
        return hit(
            "CWE-943",
            "otto.verifier.java.mongo-where-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    if c.m_in(&["put", "append"]) && is_mongo_js_operator(c.args.first()) {
        return hit(
            "CWE-943",
            "otto.verifier.java.mongo-where-injection",
            NOSQL_MSG,
            Index(1),
        );
    }
    // Redisson `redisson.getScript().eval(mode, lua, returnType)` (script is argument 1)
    if c.m == "eval" && (c.obj.ends_with("getScript()") || c.recv_is(&["RScript"])) {
        return hit(
            "CWE-94",
            "otto.verifier.java.redis-lua-injection",
            CODE_MSG,
            Index(1),
        );
    }
    let redis =
        c.recv_is(REDIS_COMMAND_TYPES) || c.low_has(&["jedis", "redis", "lettuce", "commands"]);
    if redis && c.m_in(&["eval", "evalReadonly", "scriptLoad"]) {
        return hit(
            "CWE-94",
            "otto.verifier.java.redis-lua-injection",
            CODE_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("RedisScript") && c.m == "of" {
        return hit(
            "CWE-94",
            "otto.verifier.java.redis-lua-injection",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m == "executableQuery"
        || ((c.recv_has("Neo4j") || c.low.contains("neo4j")) && c.m_in(&["query", "run"]))
    {
        return hit(
            "CWE-943",
            "otto.verifier.java.neo4j-cypher-injection",
            NOSQL_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("QueryBuilders") && c.m == "wrapperQuery" {
        return hit(
            "CWE-943",
            "otto.verifier.java.elasticsearch-raw-query",
            NOSQL_MSG,
            Index(0),
        );
    }
    None
}

/// Minimum argument count at which a Camel template call's argument 0 is the endpoint URI
/// (shorter overloads send the body to the default endpoint).
fn camel_endpoint_min_args(m: &str) -> Option<usize> {
    match m {
        "to" | "receive" | "receiveBody" | "receiveBodyNoWait" => Some(1),
        "sendBody" | "requestBody" | "asyncSendBody" | "asyncRequestBody" | "send" | "request" => {
            Some(2)
        }
        "sendBodyAndHeaders" | "requestBodyAndHeaders" => Some(3),
        "sendBodyAndHeader" | "requestBodyAndHeader" => Some(4),
        _ => None,
    }
}

/// Apache Camel, Apache CXF, Thymeleaf, Ktor, Helidon and Ratpack sinks.
fn match_integration_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let camel_template = c.recv_is(&[
        "ProducerTemplate",
        "FluentProducerTemplate",
        "ConsumerTemplate",
    ]) || c.low_has(&["producertemplate", "consumertemplate"]);
    if camel_template && camel_endpoint_min_args(c.m).is_some_and(|n| c.args.len() >= n) {
        return hit(
            "CWE-918",
            "otto.verifier.java.camel-endpoint-injection",
            "Tainted endpoint URI reaches a Camel producer/consumer template.",
            Index(0),
        );
    }
    if (c.obj.ends_with("SimpleBuilder") && c.m_in(&["simple", "simpleExpression"]))
        || (c.m_in(&["createExpression", "createPredicate"]) && c.low.contains("language"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.camel-expression",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m_in(&["process", "processThrottled"])
        && (c.recv_is(&[
            "TemplateEngine",
            "SpringTemplateEngine",
            "SpringWebFluxTemplateEngine",
            "ITemplateEngine",
        ]) || c.low.contains("templateengine"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.thymeleaf-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    if (c.obj.ends_with("JAXRSClientFactory") && c.m == "create")
        || (c.m == "setAddress" && (c.recv_has("FactoryBean") || c.low.contains("factory")))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.cxf-client-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // Ktor / Helidon typed HTTP clients `client.get(url)` (receiver type required: `get` is
    // far too common to match by name)
    if c.recv_is(&["HttpClient", "WebClient", "Http1Client", "Http2Client"])
        && c.m_in(&[
            "get",
            "post",
            "put",
            "delete",
            "patch",
            "head",
            "options",
            "request",
            "prepareGet",
            "preparePost",
        ])
    {
        return hit("CWE-918", "otto.verifier.java.ssrf", SSRF_MSG, Index(0));
    }
    if c.m == "respondRedirect" {
        return hit(
            "CWE-601",
            "otto.verifier.java.ktor-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    // Ratpack `response.send("text/html", body)` / `contentType("text/html").send(body)`
    if c.m == "send" && c.low.contains("response") {
        let html_ct =
            matches!(c.args.first(), Some(AbstractValue::ConstStr(ct)) if ct.contains("html"));
        if html_ct && c.args.len() >= 2 {
            return hit(
                "CWE-79",
                "otto.verifier.java.ratpack-xss",
                XSS_MSG,
                Index(1),
            );
        }
        if c.low.contains("contenttype(\"text/html") {
            return hit(
                "CWE-79",
                "otto.verifier.java.ratpack-xss",
                XSS_MSG,
                Index(0),
            );
        }
    }
    None
}

const REDIRECT_MSG: &str = "Tainted URL reaches an HTTP redirect (open redirect).";

fn match_redirect_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    if c.m == "sendRedirect" {
        return hit(
            "CWE-601",
            "otto.verifier.java.servlet-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    // JAX-RS `Response.seeOther(uri)`, Micronaut `HttpResponse.redirect(uri)` (static refs)
    if c.obj.ends_with("Response")
        && c.m_in(&[
            "seeOther",
            "temporaryRedirect",
            "permanentRedirect",
            "redirect",
        ])
    {
        return hit(
            "CWE-601",
            "otto.verifier.java.rest-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    // Javalin `ctx.redirect`, Vert.x `RoutingContext.redirect`, Spark `res.redirect`,
    // Play `Results.redirect` / inherited `redirect(...)`
    if c.m == "redirect"
        && (c.recv_is(&["Context", "RoutingContext", "Response"])
            || matches!(
                c.obj,
                "" | "this"
                    | "ctx"
                    | "context"
                    | "rc"
                    | "routingContext"
                    | "res"
                    | "resp"
                    | "response"
                    | "Results"
                    | "Controller"
            )
            || c.obj.ends_with(".Results"))
    {
        return hit(
            "CWE-601",
            "otto.verifier.java.web-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    // Spring `ResponseEntity.status(FOUND).location(uri)`, JAX-RS `Response.ok().location(uri)`
    if c.m == "location"
        && (contains_any(c.obj, &["ResponseEntity", "Response.", "HttpResponse"])
            || c.recv_is(&["ResponseBuilder", "BodyBuilder", "HeadersBuilder"]))
    {
        return hit(
            "CWE-601",
            "otto.verifier.java.rest-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    if c.m == "setLocation" && (c.recv_is(&["HttpHeaders"]) || c.low.contains("headers")) {
        return hit(
            "CWE-601",
            "otto.verifier.java.spring-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    None
}

const XSS_MSG: &str = "Tainted data is written to an HTML response without encoding.";

fn match_xss_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    // Servlet / JSP writers (a plain file `PrintWriter` is deliberately not matched)
    if c.m_in(&["print", "println", "write", "format", "printf", "append"])
        && (c.obj.contains("getWriter()")
            || c.obj.contains("getOutputStream()")
            || c.recv_is(&["JspWriter", "ServletOutputStream"]))
    {
        return hit("CWE-79", "otto.verifier.java.servlet-xss", XSS_MSG, All);
    }
    // Javalin `ctx.html(...)`
    if c.m == "html" && (c.recv_is(&["Context"]) || matches!(c.obj, "ctx" | "context")) {
        return hit(
            "CWE-79",
            "otto.verifier.java.javalin-xss",
            XSS_MSG,
            Index(0),
        );
    }
    // Vert.x `ctx.response().end(...)` / `RoutingContext.end(...)`
    if (c.m_in(&["end", "write"])
        && (c.recv_is(&["HttpServerResponse"]) || c.obj.ends_with("response()")))
        || (c.m == "end" && c.recv_is(&["RoutingContext"]))
    {
        return hit("CWE-79", "otto.verifier.java.vertx-xss", XSS_MSG, Index(0));
    }
    // SparkJava `res.body(html)` (default content type is text/html)
    if c.m == "body"
        && c.obj != "Response"
        && (c.recv_is(&["Response"]) || matches!(c.obj, "res" | "response"))
    {
        return hit("CWE-79", "otto.verifier.java.spark-xss", XSS_MSG, Index(0));
    }
    // Undertow `exchange.getResponseSender().send(...)`
    if c.m == "send" && c.obj.contains("getResponseSender()") {
        return hit(
            "CWE-79",
            "otto.verifier.java.undertow-xss",
            XSS_MSG,
            Index(0),
        );
    }
    None
}

fn match_header_session_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::FirstN;
    let servlet_response = c.recv_is(&[
        "HttpServletResponse",
        "ServletResponse",
        "HttpServletResponseWrapper",
    ]) || c.low.contains("response")
        || matches!(c.low.as_str(), "resp" | "res");
    if c.m_in(&["addHeader", "setHeader"]) && servlet_response {
        return hit(
            "CWE-113",
            "otto.verifier.java.servlet-header-injection",
            "Tainted data reaches an HTTP response header (CRLF injection).",
            FirstN(2),
        );
    }
    if c.m_in(&["setAttribute", "putValue"])
        && (c.recv_is(&["HttpSession"])
            || c.obj.contains("getSession(")
            || c.low.contains("session"))
    {
        return hit(
            "CWE-501",
            "otto.verifier.java.servlet-trust-boundary",
            "Tainted data is stored in the HTTP session (trust boundary violation).",
            FirstN(2),
        );
    }
    None
}

const PATH_MSG: &str = "Tainted path reaches a file or resource API (path traversal).";

const VERTX_FS_ONE_PATH: &[&str] = &[
    "readFile",
    "readFileBlocking",
    "open",
    "openBlocking",
    "writeFile",
    "writeFileBlocking",
    "delete",
    "deleteBlocking",
    "deleteRecursive",
    "deleteRecursiveBlocking",
    "readDir",
    "readDirBlocking",
    "mkdir",
    "mkdirBlocking",
    "mkdirs",
    "mkdirsBlocking",
    "createFile",
    "createFileBlocking",
    "truncate",
    "truncateBlocking",
];

const VERTX_FS_TWO_PATHS: &[&str] = &[
    "copy",
    "copyBlocking",
    "copyRecursive",
    "copyRecursiveBlocking",
    "move",
    "moveBlocking",
];

fn match_path_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{FirstN, Index};
    if c.m == "getRequestDispatcher" {
        return hit(
            "CWE-22",
            "otto.verifier.java.servlet-dispatcher-path",
            PATH_MSG,
            Index(0),
        );
    }
    if c.m_in(&["forward", "include"]) && (c.recv_is(&["PageContext"]) || c.low == "pagecontext") {
        return hit(
            "CWE-22",
            "otto.verifier.java.jsp-include-path",
            PATH_MSG,
            Index(0),
        );
    }
    if c.m_in(&[
        "getResourceAsStream",
        "getResource",
        "getRealPath",
        "getResourcePaths",
    ]) && (c.recv_is(&["ServletContext"]) || c.obj.contains("ServletContext"))
    {
        return hit(
            "CWE-22",
            "otto.verifier.java.servlet-context-path",
            PATH_MSG,
            Index(0),
        );
    }
    if c.m == "getResource"
        && (c.recv_is(&[
            "ResourceLoader",
            "DefaultResourceLoader",
            "ResourcePatternResolver",
            "ApplicationContext",
            "WebApplicationContext",
        ]) || c.low_has(&["resourceloader", "applicationcontext"]))
    {
        return hit(
            "CWE-22",
            "otto.verifier.java.spring-resource-path",
            PATH_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("ResourceUtils") && c.m_in(&["getFile", "getURL"]) {
        return hit(
            "CWE-22",
            "otto.verifier.java.spring-resource-path",
            PATH_MSG,
            Index(0),
        );
    }
    let vertx_fs = c.recv_is(&["FileSystem"])
        || c.obj.ends_with("fileSystem()")
        || c.low.contains("filesystem")
        || c.low == "fs";
    if vertx_fs && c.m_in(VERTX_FS_ONE_PATH) {
        return hit(
            "CWE-22",
            "otto.verifier.java.vertx-fs-path",
            PATH_MSG,
            Index(0),
        );
    }
    if vertx_fs && c.m_in(VERTX_FS_TWO_PATHS) {
        return hit(
            "CWE-22",
            "otto.verifier.java.vertx-fs-path",
            PATH_MSG,
            FirstN(2),
        );
    }
    if c.m == "sendFile" && (c.recv_is(&["HttpServerResponse"]) || c.obj.ends_with("response()")) {
        return hit(
            "CWE-22",
            "otto.verifier.java.vertx-fs-path",
            PATH_MSG,
            Index(0),
        );
    }
    None
}

fn match_misc_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    if (c.recv_is(&["LdapTemplate", "LdapOperations"]) || c.low.contains("ldaptemplate"))
        && c.m_in(&[
            "search",
            "searchForObject",
            "searchForContext",
            "authenticate",
            "find",
        ])
    {
        return hit(
            "CWE-90",
            "otto.verifier.java.spring-ldap-injection",
            "Tainted LDAP base or filter reaches Spring LdapTemplate.",
            SinkArgScope::FirstN(2),
        );
    }
    if c.obj.ends_with("CommandLine") && c.m == "parse" {
        return hit(
            "CWE-78",
            "otto.verifier.java.commons-exec-cmdi",
            "Tainted command line reaches Apache Commons Exec.",
            SinkArgScope::All,
        );
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Prefilter
// ---------------------------------------------------------------------------------------------

/// Sinks that fire without any tainted argument.
const UNCONDITIONAL_TOKENS: &[&str] = &[
    "enableDefaultTyping",
    "activateDefaultTyping",
    "setAutoTypeSupport",
];

const SINK_TOKENS: &[&str] = &[
    // SQL
    "jdbc",
    "Jdbc",
    "JDBC",
    "createQuery",
    "createNativeQuery",
    "createSQLQuery",
    "createSelectionQuery",
    "createMutationQuery",
    "sqlRestriction",
    "SqlRunner",
    "new SQL()",
    "Wrapper",
    "createUpdate",
    "preparedQuery",
    ".query(",
    ".execute(",
    ".select(",
    ".sql(",
    "DSL",
    "JpaSort",
    "executeCommand",
    "BasicQuery",
    // Code / template / deserialization
    "parseExpression",
    "parseRaw",
    "ELProcessor",
    "createValueExpression",
    "createMethodExpression",
    "Ognl",
    "ValueStack",
    "TextParseUtil",
    "MVEL",
    "TemplateRuntime",
    "Jexl",
    "jexl",
    ".eval(",
    "GroovyShell",
    "parseClass",
    "Eval.",
    "evaluateString",
    "compileString",
    "Velocity",
    "velocity",
    "putTemplate",
    "getLiteralTemplate",
    "Jinjava",
    "createTemplate",
    "Template(",
    "fromXML",
    "Yaml",
    "readObject",
    "readUnshared",
    "readClassAndObject",
    // SSRF
    "RestTemplate",
    "restTemplate",
    "WebClient",
    "webClient",
    "RestClient",
    "restClient",
    ".uri(",
    ".target(",
    "retrieve(",
    "exchange(",
    "baseUrl",
    "baseUri",
    "HttpRequest",
    ".url(",
    "HttpUrl",
    "HttpGet",
    "HttpPost",
    "HttpPut",
    "HttpDelete",
    "HttpPatch",
    "HttpHead",
    "RequestBuilder",
    "Request.",
    "setUri",
    "Abs(",
    "openConnection",
    "openStream",
    "UrlResource",
    // Web responses
    "sendRedirect",
    "redirect",
    "seeOther",
    "temporaryRedirect",
    "permanentRedirect",
    ".location(",
    "setLocation",
    "RedirectView",
    "getWriter",
    "getOutputStream",
    "JspWriter",
    ".html(",
    ".end(",
    ".write(",
    ".body(",
    "getResponseSender",
    "addHeader",
    "setHeader",
    "setAttribute",
    "putValue",
    // Paths / LDAP / commands
    "getRequestDispatcher",
    "pageContext",
    "getResourceAsStream",
    "getResource",
    "getRealPath",
    "ResourceUtils",
    "FileSystemResource",
    "PathResource",
    "fileSystem",
    "FileSystem",
    "sendFile",
    "LdapTemplate",
    "ldapTemplate",
    "CommandLine",
    // Data stores (Cassandra, ClickHouse, QueryDSL, EclipseLink, Ebean, Sql2o, DbUtils, R2DBC,
    // MongoDB, Redis, Neo4j, Elasticsearch)
    "Cassandra",
    "cassandra",
    "CqlSession",
    "SimpleStatement",
    "raw(",
    "ClickHouse",
    "clickhouse",
    "Expressions.",
    "executeSQL",
    "executeNonSelectingSQL",
    "SQLCall",
    "DataReadQuery",
    "DataModifyQuery",
    "sqlQuery",
    "SqlQuery",
    "sqlUpdate",
    "SqlUpdate",
    "findNative",
    "QueryRunner",
    "createStatement",
    ".parse(",
    "Filters.where",
    "$where",
    "$function",
    "$accumulator",
    "BasicDBObject",
    "Jedis",
    "jedis",
    "Redis",
    "redis",
    "commands",
    "getScript()",
    "executableQuery",
    "Neo4j",
    "neo4j",
    "wrapperQuery",
    "StringQuery",
    // Integration frameworks (Camel, CXF, Thymeleaf, Ktor, Helidon, Ratpack)
    "ProducerTemplate",
    "producerTemplate",
    "ConsumerTemplate",
    "SimpleBuilder",
    "createExpression",
    "createPredicate",
    ".process(",
    "JAXRSClientFactory",
    "setAddress",
    "respondRedirect",
    ".send(",
    ".get(",
    ".post(",
];

const SOURCE_TOKENS: &[&str] = &[
    "@",
    "Request",
    "request",
    "req",
    "Context",
    "ctx",
    "Exchange",
    "exchange",
    "Cookie",
    "UriInfo",
    "Param",
    "getenv",
    "Reader",
    "Socket",
    "InputStream",
    "Scanner",
    "args",
];

/// Cheap textual prefilter: false only when the file cannot contain a framework sink reached
/// by an untrusted source (or an unconditional configuration sink).
pub(crate) fn might_contain_framework_sink(src: &str) -> bool {
    if contains_any(src, UNCONDITIONAL_TOKENS) {
        return true;
    }
    contains_any(src, SINK_TOKENS) && contains_any(src, SOURCE_TOKENS)
}

#[cfg(test)]
mod tests {
    use super::super::super::eval::CWE_MASK_SQLI;
    use super::*;
    use AbstractValue::{Clean, ConstBool, ConstStr, SafeFor, Tainted, Unknown};

    fn s(v: &str) -> AbstractValue {
        ConstStr(v.to_owned())
    }

    /// Mirrors interpreter usage: the sink fires when it is unconditional or a relevant
    /// argument (or the receiver value) is tainted for the hit's CWE mask.
    fn fires_with(
        obj: &str,
        recv: Option<&str>,
        m: &str,
        recv_val: AbstractValue,
        args: &[AbstractValue],
    ) -> Option<&'static str> {
        let hit = match_framework_sink(obj, recv, m, args)?;
        if hit.scope == SinkArgScope::Unconditional {
            return Some(hit.cwe);
        }
        hit.relevant_args(Some(&recv_val), args)
            .iter()
            .any(|v| v.is_tainted_for(hit.mask))
            .then_some(hit.cwe)
    }

    fn fires(
        obj: &str,
        recv: Option<&str>,
        m: &str,
        args: &[AbstractValue],
    ) -> Option<&'static str> {
        fires_with(obj, recv, m, Unknown, args)
    }

    fn scope_of(obj: &str, recv: Option<&str>, m: &str) -> Option<SinkArgScope> {
        match_framework_sink(obj, recv, m, &[]).map(|h| h.scope)
    }

    // ---- parameter annotation parsing --------------------------------------------------------

    #[test]
    fn annotation_parser_handles_args_qualifiers_and_literals() {
        assert!(is_annotated_source_param(
            r#"@RequestParam(value = "a)b", required = false) String q"#
        ));
        assert!(is_annotated_source_param(
            "@org.springframework.web.bind.annotation.RequestParam String q"
        ));
        assert!(is_annotated_source_param(
            "final @PathVariable(\"id\") String id"
        ));
        assert!(is_annotated_source_param(
            "@Valid @RequestBody Map<String, Object> body"
        ));
        assert!(is_annotated_source_param("@RequestParam List<Long> ids"));
        assert!(is_annotated_source_param("@RequestParam(')') char c"));
        assert!(!is_annotated_source_param(
            "@Value(\"${app.name}\") String name"
        ));
        assert!(!is_annotated_source_param("String plain"));
        assert!(!is_annotated_source_param("@RequestAttribute String attr"));
    }

    #[test]
    fn scalar_typed_params_are_not_sources() {
        assert!(!is_annotated_source_param("@RequestParam int page"));
        assert!(!is_annotated_source_param("@PathVariable(\"id\") Long id"));
        assert!(!is_annotated_source_param(
            "@QueryParam(\"u\") java.util.UUID u"
        ));
        assert!(!is_annotated_source_param("@QueryValue boolean flag"));
        assert!(!is_annotated_source_param("@RequestParam long... ids"));
    }

    // ---- 1. Spring --------------------------------------------------------------------------

    #[test]
    fn spring_annotated_sources() {
        for p in [
            "@RequestParam String q",
            "@PathVariable String id",
            "@RequestBody String body",
            "@RequestHeader(\"X-Token\") String token",
            "@CookieValue(\"sid\") String sid",
            "@MatrixVariable String mv",
            "@RequestPart(\"file\") MultipartFile file",
            "@ModelAttribute UserForm form",
        ] {
            assert!(is_annotated_source_param(p), "{p}");
        }
    }

    #[test]
    fn spring_request_sources() {
        assert!(is_framework_request_type("MultipartFile"));
        assert!(is_framework_request_type("ServerHttpRequest"));
        assert!(is_framework_source_call(
            Some("MultipartFile"),
            "file",
            "getOriginalFilename"
        ));
        assert!(is_framework_source_call(
            Some("ServerRequest"),
            "request",
            "queryParam"
        ));
        assert!(is_framework_source_call(
            None,
            "exchange.getRequest()",
            "getQueryParams"
        ));
        assert!(is_framework_source_call(
            Some("WebRequest"),
            "webRequest",
            "getParameter"
        ));
        assert!(!is_framework_source_call(
            Some("MultipartFile"),
            "file",
            "isEmpty"
        ));
    }

    #[test]
    fn spring_jdbc_checks_only_sql_argument() {
        for m in [
            "query",
            "queryForObject",
            "queryForList",
            "update",
            "execute",
        ] {
            assert_eq!(
                fires("jdbcTemplate", Some("JdbcTemplate"), m, &[Tainted]),
                Some("CWE-89"),
                "{m}"
            );
            assert_eq!(
                fires(
                    "jdbcTemplate",
                    Some("JdbcTemplate"),
                    m,
                    &[s("SELECT * FROM t WHERE id = ?"), Tainted]
                ),
                None,
                "{m} with bound parameter"
            );
        }
        // `batchUpdate(String... sql)` accepts multiple SQL statements -> `All` scope.
        assert_eq!(
            scope_of("jdbcTemplate", Some("JdbcTemplate"), "batchUpdate"),
            Some(SinkArgScope::All)
        );
        assert_eq!(
            fires(
                "jdbcTemplate",
                Some("JdbcTemplate"),
                "batchUpdate",
                &[s("DELETE FROM a"), Tainted]
            ),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "namedJdbc",
                Some("NamedParameterJdbcTemplate"),
                "query",
                &[Tainted, Unknown]
            ),
            Some("CWE-89")
        );
        assert_eq!(
            scope_of("jdbcTemplate", None, "query"),
            Some(SinkArgScope::Index(0))
        );
        assert_eq!(
            fires("jdbcClient", Some("JdbcClient"), "sql", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("JpaSort", None, "unsafe", &[Clean, Tainted]),
            Some("CWE-89")
        );
    }

    #[test]
    fn spring_spel_ssrf_ldap_and_mongo() {
        assert_eq!(
            fires(
                "new SpelExpressionParser()",
                None,
                "parseExpression",
                &[Tainted]
            ),
            Some("CWE-94")
        );
        assert_eq!(
            fires(
                "parser",
                Some("ExpressionParser"),
                "parseExpression",
                &[s("1 + 1")]
            ),
            None
        );
        assert_eq!(
            fires(
                "restTemplate",
                Some("RestTemplate"),
                "getForObject",
                &[Tainted, Clean]
            ),
            Some("CWE-918")
        );
        // URI template variable in trailing arg (`"http://{h}/x"`, String.class, h) must fire!
        assert_eq!(
            fires(
                "restTemplate",
                Some("RestTemplate"),
                "getForObject",
                &[s("http://{h}/x"), Clean, Tainted]
            ),
            Some("CWE-918")
        );
        assert_eq!(
            fires(
                "webClient.get()",
                None,
                "uri",
                &[s("http://{h}/x"), Tainted]
            ),
            Some("CWE-918")
        );
        // RestTemplate.execute is an HTTP call, never SQL.
        let hit = match_framework_sink("restTemplate", Some("RestTemplate"), "execute", &[Tainted])
            .unwrap();
        assert_eq!(hit.cwe, "CWE-918");
        assert_eq!(
            fires("webClient.get()", None, "uri", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires("WebClient", None, "create", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires("WebClient.builder()", None, "baseUrl", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires(
                "ldapTemplate",
                Some("LdapTemplate"),
                "search",
                &[s("ou=people"), Tainted, Unknown]
            ),
            Some("CWE-90")
        );
        assert_eq!(
            fires(
                "mongoTemplate",
                Some("MongoTemplate"),
                "executeCommand",
                &[Tainted]
            ),
            Some("CWE-943")
        );
        assert_eq!(
            fires(
                "ResponseEntity.status(HttpStatus.FOUND)",
                None,
                "location",
                &[Tainted]
            ),
            Some("CWE-601")
        );
        assert_eq!(
            fires("resourceLoader", None, "getResource", &[Tainted]),
            Some("CWE-22")
        );
    }

    #[test]
    fn spring_sanitizers_are_cwe_typed() {
        let html = framework_sanitizer_mask("HtmlUtils", "htmlEscape").unwrap();
        assert_eq!(html, CWE_MASK_XSS);
        assert!(Sanitized(html).is_provably_safe_for(CWE_MASK_XSS));
        assert!(Sanitized(html).is_tainted_for(CWE_MASK_SQLI));
        // Loose receiver suffix must NOT match Spring `HtmlUtils`.
        assert_eq!(framework_sanitizer_mask("myHtmlUtils", "htmlEscape"), None);
        assert_eq!(
            framework_sanitizer_mask("org.springframework.web.util.HtmlUtils", "htmlEscape"),
            Some(CWE_MASK_XSS)
        );
        // JS escaping does NOT neutralize HTML tags (`<`/`>`).
        assert_eq!(
            framework_sanitizer_mask("JavaScriptUtils", "javaScriptEscape"),
            None
        );
        // URL-component encoding neutralizes XSS + CRLF, NEVER open redirect.
        let full = framework_sanitizer_mask("UriUtils", "encode").unwrap();
        assert_eq!(full, CWE_MASK_XSS | CWE_MASK_CRLF);
        assert_eq!(full & CWE_MASK_REDIRECT, 0);
        let path = framework_sanitizer_mask("UriUtils", "encodePath").unwrap();
        assert_eq!(path, CWE_MASK_CRLF);
        assert_eq!(framework_sanitizer_mask("UriUtils", "decode"), None);
        assert_eq!(
            framework_sanitizer_mask("NumberUtils", "parseNumber"),
            Some(CWE_MASK_ALL_INJECTION)
        );
    }

    use AbstractValue::Sanitized;

    // ---- 2. Servlet / JSP -------------------------------------------------------------------

    #[test]
    fn servlet_sources() {
        for ty in ["HttpServletRequest", "ServletRequest", "Cookie", "Part"] {
            assert!(is_framework_request_type(ty), "{ty}");
        }
        assert!(!is_framework_request_type("HttpServletResponse"));
        assert!(is_framework_source_call(
            Some("HttpServletRequest"),
            "request",
            "getParameter"
        ));
        assert!(is_framework_source_call(Some("Cookie"), "c", "getValue"));
        assert!(is_framework_source_call(
            Some("Part"),
            "part",
            "getSubmittedFileName"
        ));
        assert!(!is_framework_source_call(
            Some("HttpServletRequest"),
            "request",
            "getMethod"
        ));
    }

    #[test]
    fn servlet_sinks() {
        assert_eq!(
            fires("response", None, "sendRedirect", &[Tainted]),
            Some("CWE-601")
        );
        assert_eq!(fires("response", None, "sendRedirect", &[s("/home")]), None);
        assert_eq!(
            fires(
                "response",
                Some("HttpServletResponse"),
                "setHeader",
                &[s("X-A"), Tainted]
            ),
            Some("CWE-113")
        );
        assert_eq!(
            fires("response.getWriter()", None, "println", &[Tainted]),
            Some("CWE-79")
        );
        assert_eq!(
            fires("out", Some("JspWriter"), "print", &[Tainted]),
            Some("CWE-79")
        );
        assert_eq!(
            fires(
                "session",
                Some("HttpSession"),
                "setAttribute",
                &[s("user"), Tainted]
            ),
            Some("CWE-501")
        );
        assert_eq!(
            fires("request", None, "getRequestDispatcher", &[Tainted]),
            Some("CWE-22")
        );
        assert_eq!(
            fires(
                "getServletContext()",
                Some("ServletContext"),
                "getResourceAsStream",
                &[Tainted]
            ),
            Some("CWE-22")
        );
    }

    #[test]
    fn servlet_non_fp() {
        // A file PrintWriter is not an HTTP response.
        assert!(match_framework_sink("pw", Some("PrintWriter"), "println", &[Tainted]).is_none());
        // Outbound request headers are not response header injection.
        assert!(
            match_framework_sink("httpGet", Some("HttpGet"), "setHeader", &[s("A"), Tainted])
                .is_none()
        );
    }

    // ---- 3. Hibernate / JPA -----------------------------------------------------------------

    #[test]
    fn jpa_hibernate_check_only_query_text() {
        assert_eq!(
            fires("em", Some("EntityManager"), "createQuery", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "entityManager",
                None,
                "createNativeQuery",
                &[Tainted, Clean]
            ),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "em",
                Some("EntityManager"),
                "createQuery",
                &[s("FROM User u WHERE u.id = :id"), Tainted]
            ),
            None
        );
        assert_eq!(
            fires(
                "sessionFactory.getCurrentSession()",
                None,
                "createSQLQuery",
                &[Tainted]
            ),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "session",
                Some("Session"),
                "createQuery",
                &[s("from User"), Tainted]
            ),
            None
        );
        assert_eq!(
            fires("Restrictions", None, "sqlRestriction", &[Tainted]),
            Some("CWE-89")
        );
        // An unrelated `createQuery` (e.g. a search DSL) is not matched.
        assert!(match_framework_sink("queryBuilder", None, "createQuery", &[Tainted]).is_none());
    }

    // ---- 4. MyBatis -------------------------------------------------------------------------

    #[test]
    fn mybatis_mapper_calls_are_safe_and_raw_sql_is_not() {
        // Mapped statement id + bound parameter: not a sink.
        for m in ["selectList", "selectOne", "insert", "update", "delete"] {
            assert!(
                match_framework_sink(
                    "sqlSession",
                    Some("SqlSession"),
                    m,
                    &[s("ns.find"), Tainted]
                )
                .is_none(),
                "{m}"
            );
        }
        assert_eq!(
            fires("sqlRunner", Some("SqlRunner"), "selectAll", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("new SQL()", None, "WHERE", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(fires("new SQL()", None, "WHERE", &[s("id = #{id}")]), None);
        assert_eq!(
            fires("queryWrapper", None, "last", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("wrapper", None, "inSql", &[s("id"), Tainted]),
            Some("CWE-89")
        );
        // MyBatis-Plus boolean-condition overloads shift all args by 1; `All` scope catches both.
        assert_eq!(
            fires(
                "wrapper",
                None,
                "inSql",
                &[ConstBool(true), s("id"), Tainted]
            ),
            Some("CWE-89")
        );
        assert_eq!(
            fires("wrapper", None, "apply", &[ConstBool(true), Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("wrapper", None, "inSql", &[Tainted, s("select id from t")]),
            Some("CWE-89")
        );
    }

    // ---- 5. Jakarta REST / Quarkus ----------------------------------------------------------

    #[test]
    fn jaxrs_sources_and_sinks() {
        for p in [
            "@QueryParam(\"q\") String q",
            "@PathParam(\"id\") String id",
            "@HeaderParam(\"X\") String x",
            "@CookieParam(\"c\") String c",
            "@FormParam(\"f\") String f",
            "@RestQuery String q",
        ] {
            assert!(is_annotated_source_param(p), "{p}");
        }
        assert!(is_framework_request_type("UriInfo"));
        assert!(is_framework_source_call(
            Some("UriInfo"),
            "uriInfo",
            "getQueryParameters"
        ));
        assert!(is_framework_source_call(None, "headers", "getHeaderString"));
        assert_eq!(
            fires("Response", None, "seeOther", &[Tainted]),
            Some("CWE-601")
        );
        assert_eq!(
            fires("Response", None, "temporaryRedirect", &[Tainted]),
            Some("CWE-601")
        );
        assert_eq!(
            fires("Response.ok()", None, "location", &[Tainted]),
            Some("CWE-601")
        );
        assert_eq!(
            fires("client", Some("Client"), "target", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires(
                "ClientBuilder.newClient()",
                None,
                "target",
                &[s("https://api.example.com")]
            ),
            None
        );
        assert_eq!(
            fires(
                "RestClientBuilder.newBuilder()",
                None,
                "baseUri",
                &[Tainted]
            ),
            Some("CWE-918")
        );
    }

    // ---- 6. Micronaut -----------------------------------------------------------------------

    #[test]
    fn micronaut_sources_and_sinks() {
        for p in [
            "@QueryValue String q",
            "@PathVariable String id",
            "@Header(\"X-Token\") String token",
            "@CookieValue(\"sid\") String sid",
            "@Body String body",
        ] {
            assert!(is_annotated_source_param(p), "{p}");
        }
        // Outbound `HttpRequest` / `RequestEntity` must NOT be treated as inbound request types.
        assert!(!is_framework_request_type("HttpRequest"));
        assert!(!is_framework_request_type("RequestEntity"));
        assert!(is_framework_source_call(
            Some("HttpRequest"),
            "request",
            "getParameters"
        ));
        assert!(!is_framework_source_call(
            Some("HttpRequest"),
            "request",
            "getUri"
        ));
        assert!(!is_framework_source_call(
            Some("RequestEntity"),
            "entity",
            "getBody"
        ));
        assert_eq!(
            fires("httpClient.toBlocking()", None, "retrieve", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires("client", Some("HttpClient"), "exchange", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires("HttpRequest", None, "GET", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires("HttpResponse", None, "redirect", &[Tainted]),
            Some("CWE-601")
        );
    }

    // ---- 7. Vert.x --------------------------------------------------------------------------

    #[test]
    fn vertx_sources_and_sinks() {
        assert!(is_framework_request_type("RoutingContext"));
        assert!(is_framework_source_call(
            Some("RoutingContext"),
            "ctx",
            "queryParam"
        ));
        assert!(is_framework_source_call(None, "ctx", "pathParam"));
        assert!(is_framework_source_call(None, "ctx.request()", "getParam"));
        assert!(is_framework_source_call(
            Some("HttpServerRequest"),
            "req",
            "getHeader"
        ));
        assert_eq!(
            fires("pool", Some("Pool"), "preparedQuery", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("client", Some("SqlClient"), "query", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "pool",
                Some("Pool"),
                "preparedQuery",
                &[s("SELECT * FROM t WHERE id = $1")]
            ),
            None
        );
        // `.execute(Tuple.of(tainted))` binds values: not SQL.
        assert!(
            match_framework_sink("pool.preparedQuery(sql)", None, "execute", &[Tainted]).is_none()
        );
        assert_eq!(
            fires("ctx.response()", None, "end", &[Tainted]),
            Some("CWE-79")
        );
        assert_eq!(
            fires("ctx", Some("RoutingContext"), "redirect", &[Tainted]),
            Some("CWE-601")
        );
        assert_eq!(
            fires("vertx.fileSystem()", None, "readFile", &[Tainted]),
            Some("CWE-22")
        );
        assert_eq!(
            fires("fs", Some("FileSystem"), "open", &[Tainted, Unknown]),
            Some("CWE-22")
        );
        assert_eq!(fires("client", None, "getAbs", &[Tainted]), Some("CWE-918"));
    }

    // ---- 8. Struts 2 ------------------------------------------------------------------------

    #[test]
    fn struts_sources_and_ognl() {
        assert!(is_framework_source_call(
            None,
            "ActionContext.getContext()",
            "getParameters"
        ));
        assert!(is_framework_source_call(
            None,
            "ServletActionContext.getRequest()",
            "getParameter"
        ));
        assert_eq!(
            fires("Ognl", None, "getValue", &[Tainted, Unknown, Unknown]),
            Some("CWE-94")
        );
        assert_eq!(
            fires("Ognl", None, "setValue", &[Tainted, Unknown, Unknown]),
            Some("CWE-94")
        );
        assert_eq!(
            fires("Ognl", None, "getValue", &[s("name"), Tainted, Unknown]),
            None
        );
        assert_eq!(
            fires(
                "ActionContext.getContext().getValueStack()",
                None,
                "findValue",
                &[Tainted]
            ),
            Some("CWE-94")
        );
        assert_eq!(
            fires(
                "TextParseUtil",
                None,
                "translateVariables",
                &[Tainted, Unknown]
            ),
            Some("CWE-94")
        );
        assert_eq!(
            fires(
                "ServletActionContext.getResponse()",
                None,
                "sendRedirect",
                &[Tainted]
            ),
            Some("CWE-601")
        );
        assert_eq!(
            framework_sanitizer_mask("TextUtils", "htmlEncode"),
            Some(CWE_MASK_XSS)
        );
    }

    // ---- 9. Play ----------------------------------------------------------------------------

    #[test]
    fn play_sources_and_sinks() {
        assert!(is_framework_source_call(
            Some("Request"),
            "request",
            "queryString"
        ));
        assert!(is_framework_source_call(
            Some("Request"),
            "request",
            "getQueryString"
        ));
        assert!(is_framework_source_call(
            Some("RequestHeader"),
            "rh",
            "header"
        ));
        // Outbound `okhttp3.Request` methods (`url`, `header`, `headers`, `body`) must NOT be sources.
        for m in ["url", "header", "headers", "body"] {
            assert!(
                !is_framework_source_call(Some("Request"), "request", m),
                "okhttp3.Request.{m} must not be treated as inbound source"
            );
        }
        assert!(is_framework_source_call(
            Some("RequestHeader"),
            "rh",
            "cookie"
        ));
        assert_eq!(
            fires("Results", None, "redirect", &[Tainted]),
            Some("CWE-601")
        );
        assert_eq!(fires("", None, "redirect", &[Tainted]), Some("CWE-601"));
        assert_eq!(fires("", None, "redirect", &[s("/login")]), None);
        assert_eq!(
            fires("ws", Some("WSClient"), "url", &[Tainted]),
            Some("CWE-918")
        );
    }

    // ---- 10. Dropwizard / JDBI / jOOQ -------------------------------------------------------

    #[test]
    fn jdbi_and_jooq() {
        for m in ["createQuery", "createUpdate", "execute", "select"] {
            assert_eq!(
                fires("handle", Some("Handle"), m, &[Tainted]),
                Some("CWE-89"),
                "{m}"
            );
            assert_eq!(
                fires(
                    "handle",
                    Some("Handle"),
                    m,
                    &[s("SELECT * FROM t WHERE id = ?"), Tainted]
                ),
                None,
                "{m} bound"
            );
        }
        assert_eq!(
            fires("jerseyClient", Some("JerseyClient"), "target", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires("dsl", Some("DSLContext"), "fetch", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(fires("DSL", None, "condition", &[Tainted]), Some("CWE-89"));
    }

    #[test]
    fn generic_execute_is_never_sql() {
        for (obj, recv) in [
            ("httpClient", Some("CloseableHttpClient")),
            ("client", Some("HttpClient")),
            ("executor", Some("ExecutorService")),
            ("client.newCall(request)", None),
            ("commandHandler", Some("CommandHandler")),
            ("requestHandler", None),
            ("task", None),
        ] {
            let hit = match_framework_sink(obj, recv, "execute", &[Tainted]);
            assert!(hit.is_none_or(|h| h.cwe != "CWE-89"), "{obj}");
        }
        assert_eq!(
            fires("this.handle", None, "createQuery", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("jdbiHandle", None, "select", &[Tainted]),
            Some("CWE-89")
        );
    }

    // ---- 11. Netty / Undertow / Javalin / SparkJava -----------------------------------------

    #[test]
    fn netty_undertow_sources() {
        assert!(is_framework_request_type("FullHttpRequest"));
        assert!(is_framework_source_call(
            None,
            "new QueryStringDecoder(req.uri())",
            "parameters"
        ));
        assert!(is_framework_source_call(
            Some("QueryStringDecoder"),
            "decoder",
            "parameters"
        ));
        assert!(is_framework_source_call(
            Some("FullHttpRequest"),
            "req",
            "uri"
        ));
        assert!(is_framework_source_call(
            Some("HttpServerExchange"),
            "exchange",
            "getQueryParameters"
        ));
        assert!(is_framework_source_call(
            None,
            "exchange",
            "getRequestCookies"
        ));
        assert_eq!(
            fires("exchange.getResponseSender()", None, "send", &[Tainted]),
            Some("CWE-79")
        );
    }

    #[test]
    fn javalin_and_spark() {
        for m in [
            "queryParam",
            "pathParam",
            "formParam",
            "header",
            "cookie",
            "body",
        ] {
            assert!(is_framework_source_call(Some("Context"), "ctx", m), "{m}");
        }
        assert!(!is_framework_source_call(Some("Context"), "ctx", "status"));
        assert_eq!(
            fires("ctx", Some("Context"), "html", &[Tainted]),
            Some("CWE-79")
        );
        assert_eq!(fires("ctx", None, "redirect", &[Tainted]), Some("CWE-601"));
        for m in ["queryParams", "params", "splat", "queryMap"] {
            assert!(is_framework_source_call(Some("Request"), "req", m), "{m}");
        }
        assert_eq!(fires("res", None, "redirect", &[Tainted]), Some("CWE-601"));
        assert_eq!(fires("res", None, "body", &[Tainted]), Some("CWE-79"));
    }

    // ---- 12. Ecosystem libraries ------------------------------------------------------------

    #[test]
    fn deserialization_sinks() {
        assert_eq!(
            fires("mapper", Some("ObjectMapper"), "enableDefaultTyping", &[]),
            Some("CWE-502")
        );
        // `activateDefaultTyping` with a `PolymorphicTypeValidator` arg must NOT fire unconditional High.
        assert!(match_framework_sink(
            "mapper",
            Some("ObjectMapper"),
            "activateDefaultTyping",
            &[Unknown]
        )
        .is_none());
        assert_eq!(
            fires("mapper", Some("ObjectMapper"), "activateDefaultTyping", &[]),
            Some("CWE-502")
        );
        assert_eq!(
            fires(
                "ParserConfig.getGlobalInstance()",
                None,
                "setAutoTypeSupport",
                &[ConstBool(true)]
            ),
            Some("CWE-502")
        );
        assert!(match_framework_sink(
            "ParserConfig.getGlobalInstance()",
            None,
            "setAutoTypeSupport",
            &[ConstBool(false)]
        )
        .is_none());
        assert_eq!(
            fires("xstream", Some("XStream"), "fromXML", &[Tainted]),
            Some("CWE-502")
        );
        assert_eq!(
            fires("new Yaml()", None, "load", &[Tainted]),
            Some("CWE-502")
        );
        assert!(
            match_framework_sink("new Yaml(new SafeConstructor())", None, "load", &[Tainted])
                .is_none()
        );
        assert_eq!(
            fires_with("ois", Some("ObjectInputStream"), "readObject", Tainted, &[]),
            Some("CWE-502")
        );
        assert_eq!(
            fires_with("ois", Some("ObjectInputStream"), "readObject", Clean, &[]),
            None
        );
        assert!(match_framework_sink(
            "vois",
            Some("ValidatingObjectInputStream"),
            "readObject",
            &[]
        )
        .is_none());
        assert_eq!(
            fires("kryo", Some("Kryo"), "readClassAndObject", &[Tainted]),
            Some("CWE-502")
        );
    }

    #[test]
    fn code_and_template_injection_sinks() {
        assert_eq!(
            fires(
                "Velocity",
                None,
                "evaluate",
                &[Unknown, Unknown, s("tag"), Tainted]
            ),
            Some("CWE-94")
        );
        assert_eq!(
            fires(
                "Velocity",
                None,
                "evaluate",
                &[Unknown, Unknown, Tainted, s("Hello $name")]
            ),
            None
        );
        assert_eq!(
            fires("manager.getEngineByName(\"js\")", None, "eval", &[Tainted]),
            Some("CWE-94")
        );
        assert_eq!(
            fires("engine", Some("ScriptEngine"), "eval", &[Tainted]),
            Some("CWE-94")
        );
        assert_eq!(
            fires("MVEL", None, "eval", &[Tainted, Unknown]),
            Some("CWE-94")
        );
        assert_eq!(
            fires(
                "loader",
                Some("StringTemplateLoader"),
                "putTemplate",
                &[s("t"), Tainted]
            ),
            Some("CWE-94")
        );
        assert_eq!(
            fires("new GroovyShell()", None, "evaluate", &[Tainted]),
            Some("CWE-94")
        );
        assert_eq!(
            fires("jexl", Some("JexlEngine"), "createExpression", &[Tainted]),
            Some("CWE-94")
        );
        let ctor = match_framework_constructor_sink("freemarker.template.Template", &[]).unwrap();
        assert_eq!(ctor.scope, SinkArgScope::All);
        // Rhino: `compileString` takes source at arg 0; `evaluateString` takes source at arg 1.
        assert_eq!(
            fires(
                "cx",
                None,
                "compileString",
                &[Tainted, s("x"), Clean, Clean]
            ),
            Some("CWE-94")
        );
        assert_eq!(
            fires(
                "cx",
                None,
                "compileString",
                &[s("1+1"), Tainted, Clean, Clean]
            ),
            None
        );
        assert_eq!(
            fires(
                "cx",
                None,
                "evaluateString",
                &[Unknown, Tainted, s("x"), Clean, Clean]
            ),
            Some("CWE-94")
        );
    }

    #[test]
    fn http_client_ssrf_sinks() {
        assert_eq!(
            fires("new Request.Builder()", None, "url", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(fires("HttpUrl", None, "parse", &[Tainted]), Some("CWE-918"));
        assert_eq!(fires("Request", None, "get", &[Tainted]), Some("CWE-918"));
        assert_eq!(
            fires("ClassicRequestBuilder", None, "get", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires("HttpRequest.newBuilder()", None, "uri", &[Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires("Feign.builder()", None, "target", &[Unknown, Tainted]),
            Some("CWE-918")
        );
        assert_eq!(
            fires_with("new URL(target)", None, "openConnection", Tainted, &[]),
            Some("CWE-918")
        );
        for ty in [
            "HttpGet",
            "HttpPost",
            "org.apache.http.client.methods.HttpPut",
        ] {
            let h = match_framework_constructor_sink(ty, &[Tainted]).unwrap();
            assert_eq!(
                (h.cwe, h.scope),
                ("CWE-918", SinkArgScope::Index(0)),
                "{ty}"
            );
            assert_eq!(h.mask, 0);
        }
        assert_eq!(
            match_framework_constructor_sink("RedirectView", &[])
                .unwrap()
                .cwe,
            "CWE-601"
        );
        assert!(match_framework_constructor_sink("StringBuilder", &[]).is_none());
        // OkHttp `client.newCall(request).execute()` is not a sink at all.
        assert!(match_framework_sink("client.newCall(request)", None, "execute", &[]).is_none());
    }

    #[test]
    fn ecosystem_sanitizers_are_cwe_typed() {
        assert_eq!(
            framework_sanitizer_mask("Encode", "forHtml"),
            Some(CWE_MASK_XSS)
        );
        // JS/CDATA/XML-comment/CSS encoders do NOT neutralize HTML `<`/`>` in HTML body context.
        for (obj, m) in [
            ("Encode", "forJavaScript"),
            ("Encode", "forJavaScriptBlock"),
            ("Encode", "forCDATA"),
            ("Encode", "forXmlComment"),
            ("Encode", "forCssString"),
            ("StringEscapeUtils", "escapeEcmaScript"),
            ("StringEscapeUtils", "escapeJavaScript"),
            ("JavaScriptEscape", "escapeJavaScript"),
            ("ESAPI.encoder()", "encodeForJavaScript"),
        ] {
            assert_eq!(framework_sanitizer_mask(obj, m), None, "{obj}.{m}");
        }
        // URL-component encoding neutralizes XSS + CRLF, NEVER open redirect.
        assert_eq!(
            framework_sanitizer_mask("Encode", "forUriComponent"),
            Some(CWE_MASK_XSS | CWE_MASK_CRLF)
        );
        assert_eq!(
            framework_sanitizer_mask("ESAPI.encoder()", "encodeForURL"),
            Some(CWE_MASK_XSS | CWE_MASK_CRLF)
        );
        // `encodeForSQL` (no quotes -> numeric SQLi bypass) and `encodeForDN` (no `*()` filter
        // escaping) must NOT be credited as SQLi / LDAP-filter sanitizers.
        assert_eq!(
            framework_sanitizer_mask("ESAPI.encoder()", "encodeForSQL"),
            None
        );
        assert_eq!(
            framework_sanitizer_mask("ESAPI.encoder()", "encodeForDN"),
            None
        );
        assert_eq!(
            framework_sanitizer_mask("ESAPI.encoder()", "encodeForOS"),
            Some(CWE_MASK_CMDI)
        );
        assert_eq!(
            framework_sanitizer_mask("ESAPI.encoder()", "encodeForLDAP"),
            Some(CWE_MASK_LDAPI)
        );
        assert_eq!(
            framework_sanitizer_mask("ESAPI.encoder()", "encodeForXPath"),
            Some(CWE_MASK_XPATHI)
        );
        assert_eq!(
            framework_sanitizer_mask("ESAPI.validator()", "getValidFileName"),
            Some(CWE_MASK_PATH)
        );
        assert_eq!(framework_sanitizer_input_index("encodeForOS"), 1);
        assert_eq!(framework_sanitizer_input_index("getValidFileName"), 1);
        assert_eq!(framework_sanitizer_input_index("forHtml"), 0);
        assert_eq!(
            framework_sanitizer_mask("StringEscapeUtils", "escapeHtml4"),
            Some(CWE_MASK_XSS)
        );
        // Basename-style path helpers return `".."` for `".."` and must NOT carry CWE_MASK_PATH.
        assert_eq!(framework_sanitizer_mask("FilenameUtils", "getName"), None);
        assert_eq!(
            framework_sanitizer_mask("FilenameUtils", "getBaseName"),
            None
        );
        assert_eq!(
            framework_sanitizer_mask("StringUtils", "normalizeSpace"),
            Some(CWE_MASK_CRLF)
        );
        assert_eq!(
            framework_sanitizer_mask("HtmlEscapers.htmlEscaper()", "escape"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(
            framework_sanitizer_mask("UrlEscapers.urlPathSegmentEscaper()", "escape"),
            Some(CWE_MASK_CRLF)
        );
        assert_eq!(
            framework_sanitizer_mask("Jsoup", "clean"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(
            framework_sanitizer_mask("Sanitizers.FORMATTING", "sanitize"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(framework_sanitizer_mask("myPolicy", "sanitize"), None);
        assert_eq!(
            framework_sanitizer_mask("HtmlEscape", "escapeHtml5"),
            Some(CWE_MASK_XSS)
        );
        assert_eq!(
            framework_sanitizer_mask("Ints", "tryParse"),
            Some(CWE_MASK_ALL_INJECTION)
        );
        // Loose receiver suffixes & bare calls must never match library sanitizers.
        for (obj, m) in [
            ("", "htmlEscape"),
            ("myEncode", "forHtml"),
            ("customEncoder", "encodeForHTML"),
            ("myStringEscapeUtils", "escapeHtml4"),
            ("myJsoup", "clean"),
            ("text", "escape"),
            ("Encode", "toString"),
            ("list", "sanitize"),
        ] {
            assert_eq!(framework_sanitizer_mask(obj, m), None, "{obj}.{m}");
        }
        // An HTML escaper never refutes SQLi / command / path / redirect findings.
        for (obj, m) in [
            ("Encode", "forHtml"),
            ("Jsoup", "clean"),
            ("StringEscapeUtils", "escapeHtml4"),
        ] {
            let v = Sanitized(framework_sanitizer_mask(obj, m).unwrap());
            for mask in [
                CWE_MASK_SQLI,
                CWE_MASK_CMDI,
                CWE_MASK_PATH,
                CWE_MASK_REDIRECT,
            ] {
                assert!(v.is_tainted_for(mask), "{obj}.{m} vs {mask}");
            }
        }
    }

    #[test]
    fn spring_ldap_safe_builders_and_fixed_host_ssrf_prefix() {
        // Safe Spring LDAP `EqualsFilter("uid", tainted).encode()` -> LDAP-sanitized, SQLi-tainted.
        let f = eval_safe_builder_ctor("EqualsFilter", &[s("uid"), Tainted]).unwrap();
        assert!(!f.is_tainted_for(CWE_MASK_LDAPI));
        assert!(f.is_tainted_for(CWE_MASK_SQLI));
        let enc = eval_safe_builder_call("ef", Some("EqualsFilter"), &f, "encode", &[]).unwrap();
        assert!(!enc.is_tainted_for(CWE_MASK_LDAPI));
        // Tainted attribute name in `EqualsFilter(taintedAttr, "x")` stays Tainted!
        let bad = eval_safe_builder_ctor("EqualsFilter", &[Tainted, s("x")]).unwrap();
        assert!(bad.is_tainted_for(CWE_MASK_LDAPI));
        // `LdapQueryBuilder.query().where("uid").is(tainted)` -> LDAP-sanitized.
        let q = eval_safe_builder_call("LdapQueryBuilder", None, &Unknown, "query", &[]).unwrap();
        assert_eq!(q, SafeFor(CWE_MASK_LDAPI));
        let w = eval_safe_builder_call("LdapQueryBuilder.query()", None, &q, "where", &[s("uid")])
            .unwrap();
        let pred = eval_safe_builder_call(
            "LdapQueryBuilder.query().where(\"uid\")",
            None,
            &w,
            "is",
            &[Tainted],
        )
        .unwrap();
        assert!(!pred.is_tainted_for(CWE_MASK_LDAPI));
        assert!(pred.is_tainted_for(CWE_MASK_SQLI));

        // Fixed-host SSRF prefix checks.
        assert!(is_fixed_host_url_prefix("https://api.x/users/"));
        assert!(is_fixed_host_url_prefix("http://internal.svc:8080/v1/"));
        assert!(is_fixed_host_url_prefix("https://api.x/users/{id}"));
        assert!(!is_fixed_host_url_prefix("http://{h}/x"));
        assert!(!is_fixed_host_url_prefix("https://api.x"));
        assert!(!is_fixed_host_url_prefix("https://"));
        assert!(!is_fixed_host_url_prefix("https://user@api.x/"));
        assert!(!is_fixed_host_url_prefix("/relative/path/"));
    }

    // ---- 12-13. Extra SQL / CQL data access libraries ----------------------------------------

    #[test]
    fn querydsl_eclipselink_ebean_sql2o_dbutils_r2dbc() {
        assert_eq!(
            fires("Expressions", None, "stringTemplate", &[Tainted, Unknown]),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "Expressions",
                None,
                "booleanTemplate",
                &[s("{0} = 1"), Tainted]
            ),
            None
        );
        assert_eq!(
            fires("Expressions", None, "numberTemplate", &[Clean, Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("session", None, "executeSQL", &[Tainted]),
            Some("CWE-89")
        );
        let ctor = match_framework_constructor_sink("SQLCall", &[Tainted]).unwrap();
        assert_eq!((ctor.cwe, ctor.scope), ("CWE-89", SinkArgScope::Index(0)));
        assert_eq!(fires("DB", None, "sqlQuery", &[Tainted]), Some("CWE-89"));
        assert_eq!(
            fires("DB", None, "findNative", &[Clean, Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("query.where()", None, "raw", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("con", Some("Connection"), "createQuery", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "run",
                Some("QueryRunner"),
                "query",
                &[Unknown, Tainted, Unknown]
            ),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "queryRunner",
                Some("QueryRunner"),
                "update",
                &[Tainted, Clean]
            ),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "queryRunner",
                Some("QueryRunner"),
                "update",
                &[s("UPDATE u SET name = ?"), Tainted]
            ),
            None
        );
        assert_eq!(
            fires(
                "queryRunner",
                Some("QueryRunner"),
                "update",
                &[Unknown, s("UPDATE u SET name = ?"), Tainted]
            ),
            None
        );
        assert_eq!(
            fires(
                "run",
                Some("QueryRunner"),
                "query",
                &[s("SELECT * FROM t WHERE id = ?"), Unknown, Tainted]
            ),
            None
        );
        assert_eq!(
            fires(
                "connection",
                Some("Connection"),
                "createStatement",
                &[Tainted]
            ),
            Some("CWE-89")
        );
        // JDBC's no-argument `createStatement()` has nothing to check.
        assert_eq!(
            fires("connection", Some("Connection"), "createStatement", &[]),
            None
        );
    }

    #[test]
    fn cassandra_and_clickhouse() {
        assert_eq!(
            fires("session", Some("CqlSession"), "execute", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires(
                "session",
                Some("CqlSession"),
                "execute",
                &[s("SELECT * FROM u WHERE id = ?"), Tainted]
            ),
            None
        );
        assert_eq!(
            fires("cassandraTemplate", None, "select", &[Tainted, Unknown]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("SimpleStatement", None, "newInstance", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("QueryBuilder", None, "raw", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("clickHouseClient", None, "query", &[Tainted]),
            Some("CWE-89")
        );
        assert_eq!(
            fires("clickHouseClient", None, "query", &[s("SELECT 1")]),
            None
        );
    }

    // ---- 14-15. NoSQL / Redis ---------------------------------------------------------------

    #[test]
    fn mongo_neo4j_elasticsearch() {
        assert_eq!(
            fires("Document", None, "parse", &[Tainted]),
            Some("CWE-943")
        );
        assert_eq!(
            fires("BasicDBObject", None, "parse", &[Tainted]),
            Some("CWE-943")
        );
        assert_eq!(fires("Filters", None, "where", &[Tainted]), Some("CWE-943"));
        assert_eq!(
            fires("query", None, "put", &[s("$where"), Tainted]),
            Some("CWE-943")
        );
        // A regular field filter is a bound value, not a NoSQL injection.
        assert!(match_framework_sink("query", None, "put", &[s("name"), Tainted]).is_none());
        let where_ctor =
            match_framework_constructor_sink("BasicDBObject", &[s("$where"), Tainted]).unwrap();
        assert_eq!(where_ctor.scope, SinkArgScope::Index(1));
        assert!(match_framework_constructor_sink("Document", &[s("name"), Tainted]).is_none());
        assert_eq!(
            fires("mongoTemplate", None, "executeCommand", &[Tainted]),
            Some("CWE-943")
        );
        assert_eq!(
            fires("driver", None, "executableQuery", &[Tainted]),
            Some("CWE-943")
        );
        assert_eq!(
            fires("neo4jClient", None, "query", &[Tainted]),
            Some("CWE-943")
        );
        assert_eq!(
            fires("QueryBuilders", None, "wrapperQuery", &[Tainted]),
            Some("CWE-943")
        );
        assert!(match_framework_constructor_sink("StringQuery", &[Tainted]).is_some());
    }

    #[test]
    fn redis_lua_scripts() {
        assert_eq!(
            fires("jedis", Some("Jedis"), "eval", &[Tainted]),
            Some("CWE-94")
        );
        assert_eq!(
            fires("jedis", Some("Jedis"), "eval", &[s("return 1"), Tainted]),
            None
        );
        assert_eq!(
            fires(
                "commands",
                Some("RedisCommands"),
                "eval",
                &[Tainted, Unknown]
            ),
            Some("CWE-94")
        );
        assert_eq!(
            fires(
                "redisson.getScript()",
                None,
                "eval",
                &[Unknown, Tainted, Unknown]
            ),
            Some("CWE-94")
        );
        assert_eq!(fires("RedisScript", None, "of", &[Tainted]), Some("CWE-94"));
        assert!(match_framework_constructor_sink("DefaultRedisScript", &[Tainted]).is_some());
        // Plain key/value commands are not injection sinks.
        assert!(match_framework_sink("jedis", Some("Jedis"), "set", &[Tainted, Tainted]).is_none());
    }

    // ---- 16-17. Helidon / Ratpack / Ktor / CXF / Camel / Thymeleaf --------------------------

    #[test]
    fn helidon_ratpack_ktor_sources() {
        assert!(is_framework_source_call(
            Some("ServerRequest"),
            "req",
            "query"
        ));
        assert!(is_framework_source_call(
            Some("ServerRequest"),
            "req",
            "content"
        ));
        assert!(is_framework_source_call(
            Some("Request"),
            "request",
            "getQuery"
        ));
        assert!(is_framework_source_call(
            Some("Request"),
            "request",
            "oneCookie"
        ));
        assert!(is_framework_source_call(None, "ctx", "getPathTokens"));
        assert!(is_framework_source_call(
            None,
            "ctx.getRequest()",
            "getQueryParams"
        ));
        assert!(is_framework_source_call(None, "call", "receiveText"));
        assert!(is_framework_source_call(
            None,
            "exchange.getIn()",
            "getBody"
        ));
        assert!(is_framework_source_call(
            None,
            "exchange.getIn()",
            "getHeader"
        ));
        assert!(!is_framework_source_call(
            None,
            "exchange.getIn()",
            "setBody"
        ));
    }

    #[test]
    fn integration_framework_sinks() {
        assert_eq!(
            fires(
                "producerTemplate",
                Some("ProducerTemplate"),
                "sendBody",
                &[Tainted, Unknown]
            ),
            Some("CWE-918")
        );
        // Single-argument `sendBody(body)` targets the default endpoint: the body is data.
        assert!(match_framework_sink(
            "producerTemplate",
            Some("ProducerTemplate"),
            "sendBody",
            &[Tainted]
        )
        .is_none());
        // Kafka / JMS producers must not be misclassified as Camel ProducerTemplate.
        for (obj, recv) in [
            ("kafkaProducer", Some("KafkaProducer")),
            ("messageProducer", Some("MessageProducer")),
            ("producer", None),
        ] {
            assert!(
                match_framework_sink(obj, recv, "send", &[Tainted, Unknown]).is_none(),
                "{obj}"
            );
        }
        assert_eq!(
            fires("SimpleBuilder", None, "simple", &[Tainted]),
            Some("CWE-94")
        );
        assert_eq!(
            fires(
                "templateEngine",
                Some("SpringTemplateEngine"),
                "process",
                &[Tainted, Unknown]
            ),
            Some("CWE-94")
        );
        assert_eq!(
            fires(
                "templateEngine",
                Some("TemplateEngine"),
                "process",
                &[s("home"), Tainted]
            ),
            None
        );
        assert_eq!(
            fires("JAXRSClientFactory", None, "create", &[Tainted, Unknown]),
            Some("CWE-918")
        );
        assert_eq!(
            fires(
                "factory",
                Some("JaxWsProxyFactoryBean"),
                "setAddress",
                &[Tainted]
            ),
            Some("CWE-918")
        );
        assert_eq!(
            fires("client", Some("HttpClient"), "get", &[Tainted]),
            Some("CWE-918")
        );
        assert!(match_framework_sink("cache", Some("Cache"), "get", &[Tainted]).is_none());
        assert_eq!(
            fires("call", None, "respondRedirect", &[Tainted]),
            Some("CWE-601")
        );
        assert_eq!(
            fires(
                "ctx.getResponse()",
                None,
                "send",
                &[s("text/html"), Tainted]
            ),
            Some("CWE-79")
        );
        assert_eq!(fires("ctx.getResponse()", None, "send", &[Tainted]), None);
    }

    #[test]
    fn prefilter() {
        assert!(might_contain_framework_sink(
            "class A { void f(@RequestParam String q) { jdbcTemplate.query(q, m); } }"
        ));
        assert!(might_contain_framework_sink(
            "mapper.enableDefaultTyping();"
        ));
        assert!(!might_contain_framework_sink(
            "class A { int add(int a, int b) { return a + b; } }"
        ));
    }
}
