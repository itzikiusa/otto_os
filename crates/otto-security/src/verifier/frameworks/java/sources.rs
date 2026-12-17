//! Java framework & JDK taint sources, annotation parsing, and inbound request accessors.

// ---------------------------------------------------------------------------------------------
// Sources: annotated handler parameters
// ---------------------------------------------------------------------------------------------

/// Parameter annotations whose value is bound from the HTTP request (or an inbound message).
const SOURCE_ANNOTATIONS: &[&str] = &[
    // Spring MVC / WebFlux / Spring Messaging / Spring Kafka / Spring AMQP
    "RequestParam",
    "PathVariable",
    "RequestBody",
    "RequestHeader",
    "CookieValue",
    "MatrixVariable",
    "RequestPart",
    "ModelAttribute",
    "Payload",
    "Headers",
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
    // Netflix DGS (GraphQL)
    "InputArgument",
    // Azure Functions Java triggers
    "HttpTrigger",
    "QueueTrigger",
    "ServiceBusQueueTrigger",
    "EventHubTrigger",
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
    // Vaadin / Wicket / JSF / Armeria / Pippo
    "VaadinRequest",
    "PageParameters",
    "ExternalContext",
    "ServiceRequestContext",
    "AggregatedHttpRequest",
    "RouteContext",
    // GraphQL / DGS / Messaging / Serverless
    "DataFetchingEnvironment",
    "DgsDataFetchingEnvironment",
    "ConsumerRecord",
    "Delivery",
    "TextMessage",
    "MapMessage",
    "BytesMessage",
    "APIGatewayProxyRequestEvent",
    "APIGatewayV2HTTPEvent",
    "SQSMessage",
    "SNSRecord",
    "HttpRequestMessage",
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

const JSF_EXTERNAL_CONTEXT_METHODS: &[&str] = &[
    "getRequestParameterMap",
    "getRequestParameterValuesMap",
    "getRequestHeaderMap",
    "getRequestHeaderValuesMap",
    "getRequestCookieMap",
    "getRequestPathInfo",
    "getRequestServletPath",
];

const SOURCE_SPECS: &[SourceSpec] = &[
    SourceSpec {
        classes: &[
            "HttpServletRequest",
            "ServletRequest",
            "HttpServletRequestWrapper",
            "ServletRequestWrapper",
            "MultipartHttpServletRequest",
            "StandardMultipartHttpServletRequest",
            "VaadinRequest",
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
            // Apache Wicket `WebRequest`
            "getQueryParameters",
            "getPostParameters",
            "getRequestParameters",
            "getCookie",
            "getCookies",
        ],
    },
    SourceSpec {
        classes: &["PageParameters"],
        methods: &["get", "getValues", "getNamedKeys"],
    },
    SourceSpec {
        classes: &["ExternalContext"],
        methods: JSF_EXTERNAL_CONTEXT_METHODS,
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
        // Javalin `io.javalin.http.Context`, Jooby `io.jooby.Context`, Ninja `ninja.Context`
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
            // Jooby `Context`
            "query",
            "form",
            "multipart",
            "lookup",
            // Ninja `Context`
            "getParameter",
            "getParameters",
            "getPathParameter",
            "getHeader",
            "getHeaders",
            "getCookie",
            "getCookies",
            "getRequestPath",
            "getRequestContent",
        ],
    },
    SourceSpec {
        // LINE Armeria
        classes: &["ServiceRequestContext"],
        methods: &[
            "queryParam",
            "queryParams",
            "pathParam",
            "pathParams",
            "query",
            "path",
            "request",
        ],
    },
    SourceSpec {
        classes: &["AggregatedHttpRequest"],
        methods: &["contentUtf8", "content", "headers", "path"],
    },
    SourceSpec {
        // Pippo `RouteContext`
        classes: &["RouteContext"],
        methods: &["getParameter", "getParameters", "getHeader", "getRequest"],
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
        // Play `Http.Request`, SparkJava `spark.Request`, Ratpack `ratpack.http.Request`,
        // Blade `com.blade.mvc.http.Request` — deliberately omits `okhttp3.Request` methods
        // (`url`, `header`, `headers`, `body`).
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
            // Blade `Request`
            "query",
            "form",
            "cookieRaw",
            "pathString",
        ],
    },
    SourceSpec {
        classes: &["ActionContext", "ServletActionContext"],
        methods: &["getParameters"],
    },
    SourceSpec {
        // GraphQL Java / Netflix DGS
        classes: &["DataFetchingEnvironment", "DgsDataFetchingEnvironment"],
        methods: &["getArgument", "getArguments", "getArgumentOrDefault"],
    },
    SourceSpec {
        // gRPC-Java `io.grpc.Metadata`
        classes: &["Metadata"],
        methods: &["get", "getAll"],
    },
    SourceSpec {
        // Apache Dubbo `RpcContext`
        classes: &["RpcContext"],
        methods: &["getAttachment", "getAttachments", "getObjectAttachment"],
    },
    SourceSpec {
        // Spring Kafka `ConsumerRecord`
        classes: &["ConsumerRecord"],
        methods: &["value", "key", "headers"],
    },
    SourceSpec {
        // RabbitMQ / Spring AMQP
        classes: &["Delivery"],
        methods: &["getBody", "getProperties"],
    },
    SourceSpec {
        classes: &["MessageProperties"],
        methods: &["getHeader", "getHeaders"],
    },
    SourceSpec {
        // Jakarta JMS message types
        classes: &["TextMessage"],
        methods: &["getText", "getStringProperty"],
    },
    SourceSpec {
        classes: &["MapMessage"],
        methods: &["getString", "getObject", "getBytes"],
    },
    SourceSpec {
        classes: &["BytesMessage"],
        methods: &["readUTF", "readBytes"],
    },
    SourceSpec {
        // AWS Lambda Java events
        classes: &["APIGatewayProxyRequestEvent", "APIGatewayV2HTTPEvent"],
        methods: &[
            "getBody",
            "getQueryStringParameters",
            "getMultiValueQueryStringParameters",
            "getPathParameters",
            "getHeaders",
            "getMultiValueHeaders",
            "getPath",
            "getRawPath",
            "getRawQueryString",
            "getCookies",
        ],
    },
    SourceSpec {
        classes: &["SQSMessage", "SNSRecord"],
        methods: &["getBody", "getMessage", "getMessageAttributes"],
    },
    SourceSpec {
        // Azure Functions Java
        classes: &["HttpRequestMessage"],
        methods: &["getBody", "getQueryParameters", "getHeaders", "getUri"],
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
    "getRequestParameterMap",
    "getRequestParameterValuesMap",
    "getQueryStringParameters",
    "getMultiValueQueryStringParameters",
];

/// Javalin / Vert.x `RoutingContext` / Jooby accessors on the conventional `ctx` handler
/// parameter (lambda parameters often have no resolvable declared type).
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
    // Jooby `Context`
    "query",
    "form",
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
    // JSF `FacesContext.getCurrentInstance().getExternalContext().getRequestParameterMap()`
    if obj.ends_with("getExternalContext()") && JSF_EXTERNAL_CONTEXT_METHODS.contains(&mname) {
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
    // Apache Dubbo `RpcContext.getContext().getAttachment("k")`
    if obj.contains("RpcContext")
        && matches!(
            mname,
            "getAttachment" | "getAttachments" | "getObjectAttachment"
        )
    {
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
