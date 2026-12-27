//! Request data that Go code receives through a pointer argument (`c.BodyParser(&in)`,
//! `json.NewDecoder(r.Body).Decode(&in)`), and the types that mark a value as a request.

use super::{root_ident, segments, split_callee, CTX_ROOTS, REQUEST_ROOTS};

/// Methods of a web-framework context that fill their pointer argument from the request.
const CTX_BINDERS: &[&str] = &[
    // Gin / Hertz
    "Bind",
    "BindJSON",
    "BindXML",
    "BindYAML",
    "BindTOML",
    "BindQuery",
    "BindHeader",
    "BindUri",
    "BindPath",
    "BindForm",
    "BindWith",
    "MustBindWith",
    "BindAndValidate",
    "ShouldBind",
    "ShouldBindJSON",
    "ShouldBindXML",
    "ShouldBindYAML",
    "ShouldBindTOML",
    "ShouldBindQuery",
    "ShouldBindHeader",
    "ShouldBindUri",
    "ShouldBindWith",
    "ShouldBindBodyWith",
    "ShouldBindBodyWithJSON",
    // Fiber
    "BodyParser",
    "QueryParser",
    "ParamsParser",
    "CookieParser",
    "ReqHeaderParser",
    // Iris
    "ReadBody",
    "ReadJSON",
    "ReadXML",
    "ReadYAML",
    "ReadForm",
    "ReadQuery",
    "ReadParams",
    "ReadHeaders",
    // Beego
    "ParseForm",
];

/// Fiber v3 `c.Bind().Body(&in)`.
const BIND_CHAIN: &[&str] = &[
    "Body", "JSON", "XML", "Form", "Query", "URI", "Header", "Cookie", "All",
];

/// True for a framework call that copies request data into its pointer argument.
pub(crate) fn is_go_binder(func_txt: &str, mname: &str) -> bool {
    let (recv, _) = split_callee(func_txt);
    if !CTX_ROOTS.contains(&root_ident(recv)) {
        return false;
    }
    if BIND_CHAIN.contains(&mname) && segments(recv).last() == Some("Bind") {
        return true;
    }
    recv == root_ident(recv) && CTX_BINDERS.contains(&mname)
}

/// True for a decoder, which copies its input (receiver or argument) into a pointer argument.
pub(crate) fn is_go_decoder(mname: &str) -> bool {
    let name = mname.to_ascii_lowercase();
    [
        "unmarshal",
        "decode",
        "bind",
        "readjson",
        "parsejson",
        "sscan",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

/// True for an identifier conventionally bound to `*http.Request`.
pub(crate) fn is_go_request_ident(ident: &str) -> bool {
    REQUEST_ROOTS.contains(&ident)
}

/// The receiver name the catalogs use for a parameter of this declared type.
pub(crate) fn conventional_receiver(ty: &str) -> Option<&'static str> {
    match ty.trim().trim_start_matches('*') {
        "gin.Context"
        | "fiber.Ctx"
        | "echo.Context"
        | "iris.Context"
        | "buffalo.Context"
        | "app.RequestContext"
        | "fasthttp.RequestCtx" => Some("c"),
        "http.Request" | "restful.Request" => Some("r"),
        _ => None,
    }
}

/// True for a type whose values cannot carry an injection payload.
/// Also accepts slices of numeric/boolean/time/UUID scalars (`[]int`, `[]int64`, `[]uuid.UUID`),
/// while intentionally excluding `[]byte`, `[]uint8`, `[]int8`, and `[]rune` text buffers.
pub(crate) fn is_go_scalar_type(ty: &str) -> bool {
    let clean = ty.trim();
    if let Some(elem) = clean.strip_prefix("[]") {
        return matches!(
            elem.trim_start_matches('*'),
            "int"
                | "int16"
                | "int32"
                | "int64"
                | "uint"
                | "uint16"
                | "uint32"
                | "uint64"
                | "float32"
                | "float64"
                | "bool"
                | "time.Time"
                | "time.Duration"
                | "uuid.UUID"
        );
    }
    matches!(
        clean.trim_start_matches('*'),
        "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "float32"
            | "float64"
            | "bool"
            | "time.Time"
            | "time.Duration"
            | "uuid.UUID"
    )
}
