//! Untrusted input source matchers for C# / .NET web, RPC, messaging, and cloud frameworks.

use super::helpers::{
    base_method, is_request_object, last_segment, lower_contains_any, receiver,
    split_top_level_segments,
};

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
    "HttpTrigger",
    "GraphQLName",
    "Argument",
];

/// Parameter types whose instances carry attacker-controlled external HTTP/OData/Lambda payloads.
const SOURCE_PARAM_TYPES: &[&str] = &[
    "ODataQueryOptions",
    "HttpRequestData",
    "APIGatewayProxyRequest",
    "APIGatewayHttpApiV2ProxyRequest",
    "APIGatewayCustomAuthorizerRequest",
    "DownstreamRequest",
];

/// Request members (ASP.NET Core, System.Web, Web API, Nancy, Carter, ServiceStack,
/// Azure Functions, AWS Lambda .NET, Ocelot, OpenRasta) that carry attacker-controlled data.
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
    "ContentType",
    "Files",
    "ServerVariables",
    "InputStream",
    "Unvalidated",
    "Content",
    "PathInfo",
    "FormData",
    "QueryParameters",
    "QueryStringParameters",
    "MultiValueQueryStringParameters",
    "PathParameters",
    "MultiValueHeaders",
    "StageVariables",
    "Entity",
];

/// Request methods returning attacker-controlled data.
const SOURCE_REQUEST_METHODS: &[&str] = &[
    "ReadFormAsync",
    "ReadFromJsonAsync",
    "ReadAsStringAsync",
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
    "GetQuery",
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

/// True when a parameter declaration (`[FromQuery] string id`, `[FromQuery(Name = "q")] string
/// q`, `[Microsoft.AspNetCore.Mvc.FromBody] Dto body`, `[HttpTrigger] HttpRequestData req`,
/// `ODataQueryOptions<User> options`, `APIGatewayProxyRequest request`) binds untrusted input.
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
    if has_source_attr {
        return !param_has_safe_type(after_last_attr);
    }
    param_has_source_type(after_last_attr)
}

/// Suffixes of types the container supplies, not the request.
const SERVICE_TYPE_SUFFIXES: &[&str] = &[
    "Service",
    "Context",
    "Manager",
    "Factory",
    "Repository",
    "Logger",
    "Provider",
    "Client",
    "Options",
    "Handler",
    "Validator",
    "Mediator",
    "Mapper",
];

/// True when an action binds this parameter from the request: `string name`, `LoginModel model`.
pub(crate) fn is_cs_action_param(param_text: &str) -> bool {
    if param_text.contains("Services]") || param_text.contains("Services(") {
        return false;
    }
    let after_attrs = param_text.rsplit(']').next().unwrap_or(param_text);
    // `string[] names`
    let after_attrs = if after_attrs.trim().contains(' ') {
        after_attrs
    } else {
        param_text
    };
    let Some(ty) = first_type_token(after_attrs) else {
        return false;
    };
    let ty = ty.trim_end_matches('?');
    let base = ty.split(['<', '[']).next().unwrap_or(ty);
    let mut first = base.chars();
    let interface = first.next() == Some('I') && first.next().is_some_and(char::is_uppercase);
    !param_has_safe_type(after_attrs)
        && !interface
        && !SERVICE_TYPE_SUFFIXES.iter().any(|s| base.ends_with(s))
}

fn first_type_token(after_attrs: &str) -> Option<&str> {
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
    tokens.next()
}

/// True when the type token following the attributes is a coerced primitive/Guid/date type.
fn param_has_safe_type(after_attrs: &str) -> bool {
    let Some(ty) = first_type_token(after_attrs) else {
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

/// True when the parameter type itself represents an external HTTP/OData/cloud request envelope.
fn param_has_source_type(after_attrs: &str) -> bool {
    let Some(ty) = first_type_token(after_attrs) else {
        return false;
    };
    let ty = ty.trim_end_matches('?');
    let ty = ty.split('<').next().unwrap_or(ty);
    let simple = ty.rsplit('.').next().unwrap_or(ty);
    SOURCE_PARAM_TYPES.contains(&simple)
}

/// True when a member-access / element-access expression reads attacker-controlled request,
/// RPC, GraphQL, OData, WCF, cloud, or message-broker data.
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
    is_framework_context_source_member(&segments)
}

fn is_framework_context_source_member(segments: &[&str]) -> bool {
    if segments.len() < 2 {
        return false;
    }
    let last = segments[segments.len() - 1]
        .split(['[', '('])
        .next()
        .unwrap_or("")
        .trim_end_matches(['?', '!']);
    let prev = segments[segments.len() - 2]
        .split(['[', '('])
        .next()
        .unwrap_or("")
        .trim_end_matches(['?', '!']);
    // MassTransit `context.Message` (consumed broker message).
    if last == "Message" && matches!(prev, "context" | "ctx" | "consumeContext") {
        return true;
    }
    // Blazor `NavigationManager.Uri`.
    if last == "Uri" && lower_contains_any(prev, &["navigation", "navmanager"]) {
        return true;
    }
    // Grpc.AspNetCore `ServerCallContext.RequestHeaders`.
    if last == "RequestHeaders" && lower_contains_any(prev, &["context", "ctx", "callcontext"]) {
        return true;
    }
    // NServiceBus `context.MessageHeaders` / `IncomingPhysicalMessageContext.Body`.
    if last == "MessageHeaders" && lower_contains_any(prev, &["context", "ctx", "handler"]) {
        return true;
    }
    if last == "Body" && lower_contains_any(prev, &["incomingphysicalmessage", "transportmessage"])
    {
        return true;
    }
    // Rebus `MessageContext.Current.Headers` / `TransportMessage`; Wolverine `envelope.Headers`.
    let prev_or_owner = if prev == "Current" && segments.len() >= 3 {
        segments[segments.len() - 3]
            .split(['[', '('])
            .next()
            .unwrap_or("")
            .trim_end_matches(['?', '!'])
    } else {
        prev
    };
    if matches!(last, "Headers" | "TransportMessage")
        && lower_contains_any(prev_or_owner, &["messagecontext", "envelope", "wolverine"])
    {
        return true;
    }
    if last == "Envelope" && lower_contains_any(prev, &["context", "ctx", "messagecontext"]) {
        return true;
    }
    // WCF `OperationContext.Current.IncomingMessageHeaders` / `WebOperationContext.Current.IncomingRequest`.
    if matches!(
        last,
        "IncomingMessageHeaders" | "IncomingMessageProperties" | "IncomingRequest"
    ) {
        return true;
    }
    // GraphQL.NET `context.Arguments`.
    if last == "Arguments" && lower_contains_any(prev, &["context", "ctx", "fieldcontext"]) {
        return true;
    }
    // OData `options.RawValues` / `options.Filter.RawValue` / `options.OrderBy.RawValue`.
    if matches!(last, "RawValue" | "RawValues")
        && lower_contains_any(
            prev,
            &["filter", "orderby", "odata", "queryoptions", "select"],
        )
    {
        return true;
    }
    // Quartz.NET `context.MergedJobDataMap` / `jobDataMap["k"]`.
    if last == "MergedJobDataMap" {
        return true;
    }
    // OpenRasta `CommunicationContext.Request`.
    if last == "Request" && lower_contains_any(prev, &["communicationcontext", "openrasta"]) {
        return true;
    }
    // AWS Lambda APIGatewayProxyRequest `ev.QueryStringParameters` / `evt.Body` / `input.Headers`.
    if matches!(
        last,
        "QueryStringParameters"
            | "MultiValueQueryStringParameters"
            | "PathParameters"
            | "MultiValueHeaders"
    ) {
        return true;
    }
    false
}

/// True when a call returns attacker-controlled request, RPC, GraphQL, or job-trigger data.
pub(crate) fn is_cs_source_call(func_txt: &str, mname: &str) -> bool {
    let m = base_method(mname);
    let recv = receiver(func_txt);
    let seg = last_segment(recv);
    if is_request_object(seg) && SOURCE_REQUEST_METHODS.contains(&m) {
        return true;
    }
    // Nancy module `this.Bind<T>()` / FastEndpoints `Query<T>("id")`, `Route<T>("id")`.
    if matches!(recv, "" | "this" | "base")
        && matches!(m, "Bind" | "BindTo" | "Query" | "Route" | "Form")
        && func_txt.contains('<')
    {
        return true;
    }
    // SignalR `Context.GetHttpContext()` / Grpc.AspNetCore `ServerCallContext.GetHttpContext()`.
    if m == "GetHttpContext" && lower_contains_any(seg, &["context", "ctx", "hub"]) {
        return true;
    }
    // HotChocolate `context.ArgumentValue<T>` / GraphQL.NET `context.GetArgument<T>`.
    if matches!(m, "ArgumentValue" | "GetArgument")
        && lower_contains_any(seg, &["context", "ctx", "resolver"])
    {
        return true;
    }
    // Giraffe / Suave interop (`ctx.BindQueryString<T>`, `ctx.BindJsonAsync<T>`, `TryGetQueryStringValue`).
    if matches!(
        m,
        "BindQueryString" | "BindJsonAsync" | "BindFormAsync" | "TryGetQueryStringValue"
    ) && lower_contains_any(seg, &["ctx", "context", "http"])
    {
        return true;
    }
    // Ocelot `HttpContext.Items.DownstreamRequest()`.
    if m == "DownstreamRequest" {
        return true;
    }
    // Quartz.NET `MergedJobDataMap.GetString("k")` / `jobDataMap.GetString("k")`.
    if matches!(m, "GetString" | "Get") && lower_contains_any(seg, &["jobdatamap"]) {
        return true;
    }
    // Hangfire `DashboardContext.Request.GetQuery("k")` is covered by `is_request_object` + `GetQuery`.
    // Any data accessor on a request collection (`Request.Query.Get`, `Request.Body.AsString`).
    if !recv.is_empty() && is_cs_source_member(recv) {
        return !NON_DATA_COLLECTION_METHODS.contains(&m);
    }
    false
}
