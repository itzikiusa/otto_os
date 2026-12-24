use crate::login::Login;
use dropshot::{HttpError, HttpResponseDeleted, HttpResponseOk, HttpResponseSeeOther, HttpResponseUpdatedNoContent, Path, RequestContext, WebsocketConnection, channel, endpoint, http_response_see_other};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, JsonSchema)]
struct AllPath {
    path: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct Slip {
    from: String,
    to: u32,
}

#[derive(Deserialize, JsonSchema)]
struct Person {
    #[serde(rename = "name")]
    _name: String,
}

#[endpoint { method = GET, path = "/", tags = ["yard"] }]
pub async fn home(_rqctx: RequestContext<()>) -> Result<HttpResponseOk<String>, HttpError> {
    Ok(HttpResponseOk("boatshed".into()))
}

/// Not part of the document.
#[endpoint { method = GET, path = "/files/{path:.*}", unpublished = true }]
pub async fn files(_rqctx: RequestContext<()>, path: Path<AllPath>) -> Result<HttpResponseOk<Vec<String>>, HttpError> {
    Ok(HttpResponseOk(path.into_inner().path))
}

#[endpoint { method = GET, path = "/slips/{from}/to/{to}", operation_id = "find_slip", deprecated = true }]
pub async fn slip(_rqctx: RequestContext<()>, path: Path<Slip>) -> Result<HttpResponseOk<Slip>, HttpError> {
    Ok(HttpResponseOk(path.into_inner()))
}

#[endpoint { method = GET, path = "/staff/rota" }]
pub async fn rota(_rqctx: RequestContext<()>, _login: Login) -> Result<HttpResponseOk<Vec<String>>, HttpError> {
    Ok(HttpResponseOk(vec!["Ann".into()]))
}

#[endpoint { method = DELETE, path = "/staff/people/{name}" }]
pub async fn dismiss(_rqctx: RequestContext<()>, _login: Login, _path: Path<Person>) -> Result<HttpResponseDeleted, HttpError> {
    Ok(HttpResponseDeleted())
}

#[endpoint { method = OPTIONS, path = "/probe" }]
pub async fn probe(_rqctx: RequestContext<()>) -> Result<HttpResponseUpdatedNoContent, HttpError> {
    Ok(HttpResponseUpdatedNoContent())
}

#[endpoint { method = GET, path = "/old" }]
pub async fn old(_rqctx: RequestContext<()>) -> Result<HttpResponseSeeOther, HttpError> {
    http_response_see_other("/".into())
}

#[channel { protocol = WEBSOCKETS, path = "/live" }]
pub async fn live(_rqctx: RequestContext<()>, _socket: WebsocketConnection) -> dropshot::WebsocketChannelResult {
    Ok(())
}
