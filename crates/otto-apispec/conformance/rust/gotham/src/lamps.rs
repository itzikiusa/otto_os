use crate::done;
use cookie::CookieJar;
use gotham::{
    handler::{HandlerError, MapHandlerError},
    helpers::http::{Body, response::{create_empty_response, create_response}},
    hyper::{HeaderMap, Response, StatusCode},
    prelude::*,
    router::builder::ScopeBuilder,
    pipeline::PipelineHandleChain,
    state::State,
};
use http_body_util::BodyExt;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::panic::RefUnwindSafe;

#[derive(Serialize, Deserialize)]
struct Lamp {
    id: u64,
    name: String,
    #[serde(rename = "post_no")]
    post: u32,
    #[serde(default)]
    parts: Vec<Part>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Part {
    kind: String,
    length: f64,
}

#[derive(Deserialize, StateData, StaticResponseExtender)]
struct Search {
    page: Option<u64>,
    name: Option<String>,
}

#[derive(Deserialize, StateData, StaticResponseExtender)]
struct LampId {
    id: u64,
}

#[derive(Serialize, Deserialize)]
struct Rename {
    name: String,
}

pub fn routes<C, P>(route: &mut ScopeBuilder<C, P>)
where
    C: PipelineHandleChain<P> + Copy + Send + Sync + 'static,
    P: RefUnwindSafe + Send + Sync + 'static,
{
    route.get("/lamps").with_query_string_extractor::<Search>().to(list);
    route.post("/lamps").to_async_borrowing(add);
    route.associate("/lamps/:id", |lamp| {
        let mut lamp = lamp.with_path_extractor::<LampId>();
        lamp.get().to(show);
        lamp.put().to_async_borrowing(replace);
        lamp.delete().to(done);
    });
    route.patch("/lamps/:id/name").with_path_extractor::<LampId>().to_async_borrowing(rename);
}

fn list(state: State) -> (State, Response<Body>) {
    let search = Search::borrow_from(&state);
    let trace = HeaderMap::borrow_from(&state).get("X-Trace-Id").and_then(|v| v.to_str().ok()).unwrap_or("none");
    let theme = CookieJar::borrow_from(&state).get("theme").map(|c| c.value()).unwrap_or_default();
    let name = format!("{}{trace}{theme}", search.name.as_deref().unwrap_or("any"));
    let res = json(&state, StatusCode::OK, &[sample(search.page.unwrap_or(1), &name)]);
    (state, res)
}

fn show(state: State) -> (State, Response<Body>) {
    let id = LampId::borrow_from(&state).id;
    let res = if id == 0 { create_empty_response(&state, StatusCode::NOT_FOUND) } else { json(&state, StatusCode::OK, &sample(id, "red")) };
    (state, res)
}

async fn add(state: &mut State) -> Result<Response<Body>, HandlerError> {
    let lamp: Lamp = read(state).await?;
    Ok(json(state, StatusCode::CREATED, &lamp))
}

async fn replace(state: &mut State) -> Result<Response<Body>, HandlerError> {
    let lamp: Lamp = read(state).await?;
    Ok(json(state, StatusCode::OK, &lamp))
}

async fn rename(state: &mut State) -> Result<Response<Body>, HandlerError> {
    let bytes = body(state).await?;
    let form: Rename = serde_urlencoded::from_bytes(&bytes).map_err_with_status(StatusCode::BAD_REQUEST)?;
    Ok(json(state, StatusCode::OK, &form))
}

async fn body(state: &mut State) -> Result<Vec<u8>, HandlerError> {
    let whole = Body::take_from(state).collect().await.map_err_with_status(StatusCode::BAD_REQUEST)?;
    Ok(whole.to_bytes().to_vec())
}

async fn read<T: DeserializeOwned>(state: &mut State) -> Result<T, HandlerError> {
    serde_json::from_slice(&body(state).await?).map_err_with_status(StatusCode::BAD_REQUEST)
}

fn json<T: Serialize + ?Sized>(state: &State, status: StatusCode, value: &T) -> Response<Body> {
    create_response(state, status, mime::APPLICATION_JSON, serde_json::to_vec(value).unwrap())
}

fn sample(id: u64, name: &str) -> Lamp {
    Lamp { id, name: name.into(), post: 2, parts: vec![Part { kind: "wick".into(), length: 7.5 }], note: Some("dim".into()) }
}
