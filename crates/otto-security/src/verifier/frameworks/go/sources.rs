//! Go untrusted input sources across stdlib `net/http`, web frameworks, routers, RPC,
//! GraphQL, WebSockets, and untrusted archive headers.
//!
//! `os.Getenv`, `os.LookupEnv`, `os.Args`, and `flag.*` are NEVER attacker-tainted sources here.

use super::{
    is_request_chain, mname_or_split, root_ident, segments, split_callee, CTX_ROOTS, REQUEST_ROOTS,
};

/// Attacker-controlled `*http.Request` and `connect.Request` fields.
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
    "Msg",
];

/// Attacker-controlled `*http.Request` and `go-restful` `*restful.Request` accessor methods.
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
    // go-restful (`emicklei/go-restful`)
    "QueryParameter",
    "QueryParameters",
    "PathParameter",
    "PathParameters",
    "HeaderParameter",
    "BodyParameter",
    "ReadEntity",
];

/// Request accessors on framework contexts (Gin, Echo, Fiber, Iris, Beego, Buffalo, Hertz,
/// Kratos, Fuego, fasthttp).
const CTX_SOURCE_METHODS: &[&str] = &[
    // Gin / Hertz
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
    // Echo / Fuego
    "QueryParam",
    "QueryParams",
    "QueryString",
    "PathParam",
    "FormValue",
    "FormParams",
    "ParamValues",
    "Cookies",
    "Header",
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
    "Form",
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

/// Package-level helper functions that return attacker-controlled HTTP/RPC/GraphQL/WebSocket data.
const PKG_SOURCE_CALLS: &[&str] = &[
    // Chi & Gorilla Mux
    "chi.URLParam",
    "chi.URLParamFromCtx",
    "chi.RouteContext",
    "mux.Vars",
    // gRPC / Go-Micro / Kitex / Twirp metadata
    "metadata.FromIncomingContext",
    "metadata.ValueFromIncomingContext",
    "metadata.FromContext",
    "metainfo.GetValue",
    "metainfo.GetAllValues",
    "metainfo.GetPersistentValue",
    "twirp.HTTPRequestHeaders",
    // go-zero (`zeromicro/go-zero/rest/httpx`)
    "httpx.Parse",
    "httpx.ParsePath",
    "httpx.ParseForm",
    "httpx.ParseHeaders",
    "httpx.ParseJsonBody",
    // Huma (`danielgtaylor/huma`)
    "huma.ReadCookie",
    "huma.ReadCookies",
    // gqlgen (`99designs/gqlgen`)
    "graphql.GetOperationContext",
    "graphql.GetFieldContext",
    "graphql.GetPathContext",
    // nhooyr.io/websocket (`wsjson`)
    "wsjson.Read",
];

/// Selector/member expression sources: `r.URL.Path`, `r.Header`, `r.Form`, `r.Body`,
/// `req.Msg`, `c.Request.URL.RawQuery`, `this.Ctx.Input.RequestBody`, `params.HTTPRequest.URL`,
/// `resolveParams.Args`, `tarHeader.Name`. Never `os.Args`/`os.Environ`.
pub(crate) fn is_go_source_member(txt: &str) -> bool {
    let segs: Vec<&str> = segments(txt).collect();
    let root = root_ident(txt);
    let req_at = if REQUEST_ROOTS.contains(&root) {
        Some(0)
    } else {
        segs.iter()
            .skip(1)
            .position(|s| matches!(*s, "Request" | "HTTPRequest"))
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
    if segs
        .windows(2)
        .any(|w| w[0] == "Input" && w[1] == "RequestBody")
    {
        return true;
    }
    // graphql-go `resolveParams.Args` (never `os.Args`).
    if matches!(root, "resolveParams" | "gqlParams")
        && segs.get(1).is_some_and(|f| matches!(*f, "Args" | "Source"))
    {
        return true;
    }
    // archive/tar & archive/zip untrusted archive entry paths (ZipSlip sources).
    let lower_root = root.to_ascii_lowercase();
    if matches!(
        lower_root.as_str(),
        "tarhdr" | "tarheader" | "zipfile" | "zfile" | "tar_hdr" | "zip_file"
    ) && segs
        .get(1)
        .is_some_and(|f| matches!(*f, "Name" | "Linkname"))
    {
        return true;
    }
    false
}

/// gRPC / Kitex / Go-Micro / Twirp protobuf getters on the request message
/// (`in.GetName()`, `req.GetQuery()`).
fn is_grpc_getter(root: &str, mname: &str) -> bool {
    matches!(root, "in" | "req" | "request" | "msg")
        && mname
            .strip_prefix("Get")
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// Call-expression sources across `net/http`, Gin, Echo, Fiber, Chi, Gorilla Mux, httprouter,
/// Beego, Iris, Revel, Buffalo, Hertz, Kratos, go-zero, go-restful, Huma, Fuego, gRPC, Kitex,
/// Connect-Go, Twirp, gqlgen, gorilla/websocket, nhooyr/websocket, melody, and archive/tar.
/// Never `os.Getenv`, `os.Args`, `flag.*`.
pub(crate) fn is_go_source_call(func_txt: &str, mname: &str) -> bool {
    let f = func_txt.trim();
    let mname = mname_or_split(f, mname);
    if PKG_SOURCE_CALLS.contains(&f) {
        return true;
    }
    let (recv, _) = split_callee(f);
    if recv.is_empty() {
        return false;
    }
    let root = root_ident(recv);
    if is_grpc_getter(root, mname) {
        return true;
    }
    // net/http, go-restful, Connect-Go, go-openapi, melody request accessors
    // (`r.FormValue`, `r.URL.Query().Get`, `c.Request.Header.Get`, `req.Header().Get`,
    // `params.HTTPRequest.URL.Query().Get`, `s.Request.URL.Query().Get`).
    let has_http_req = is_request_chain(recv) || segments(recv).skip(1).any(|s| s == "HTTPRequest");
    if has_http_req && (REQUEST_METHODS.contains(&mname) || is_go_source_member(recv)) {
        return true;
    }
    // Gin / Echo / Fiber / Iris / Beego / Buffalo / Hertz / Kratos / Fuego context accessors.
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
    // WebSocket reads (`gorilla/websocket` `ws.ReadMessage`/`ReadJSON`/`NextReader`,
    // `nhooyr.io/websocket` `ws.Read`/`ws.Reader`).
    let lower_root = root.to_ascii_lowercase();
    if (lower_root == "ws" || lower_root.contains("wsconn") || lower_root.contains("websocket"))
        && matches!(
            mname,
            "ReadMessage" | "ReadJSON" | "NextReader" | "Read" | "Reader"
        )
    {
        return true;
    }
    // `archive/tar` `tarReader.Next()` returns an untrusted `*tar.Header`.
    if matches!(lower_root.as_str(), "tr" | "tarreader" | "tar_reader") && mname == "Next" {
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
