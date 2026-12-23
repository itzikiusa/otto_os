use axum::{Json, http::{HeaderMap, StatusCode}};
use loco_rs::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Trail {
    id: u64,
    name: String,
    #[serde(rename = "map_no")]
    map: u32,
    #[serde(default)]
    legs: Vec<Leg>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Leg {
    kind: String,
    length: f64,
}

#[derive(Deserialize)]
pub struct Search {
    page: Option<u64>,
    name: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Rename {
    name: String,
}

pub fn routes() -> Routes {
    Routes::new()
        .prefix("trails")
        .add("/", get(list).post(add))
        .add("/{id}", get(show))
        .add("/{id}", put(replace).delete(remove))
        .add("/{id}/name", patch(rename))
        .add("/{id}/photo", post(photo))
}

#[debug_handler]
async fn list(Query(search): Query<Search>, headers: HeaderMap, cookies: cookie::CookieJar, State(_ctx): State<AppContext>) -> Result<Json<Vec<Trail>>> {
    let trace = headers.get("X-Trace-Id").and_then(|v| v.to_str().ok()).unwrap_or("none");
    let theme = cookies.get("theme").map(|c| c.value().to_owned()).unwrap_or_default();
    let name = format!("{}{trace}{theme}", search.name.unwrap_or("any".into()));
    Ok(Json(vec![sample(search.page.unwrap_or(1), &name)]))
}

async fn add(Json(trail): Json<Trail>) -> Result<Response> {
    format::render().status(StatusCode::CREATED).json(trail)
}

async fn show(Path(id): Path<u64>) -> Result<Response> {
    if id == 0 {
        return not_found();
    }
    format::json(sample(id, "ridge"))
}

async fn replace(Path(_id): Path<u64>, Json(trail): Json<Trail>) -> Result<Response> {
    format::json(trail)
}

async fn remove(Path(_id): Path<u64>) -> Result<Response> {
    format::render().status(204).empty()
}

async fn rename(Path(_id): Path<u64>, Form(form): Form<Rename>) -> Result<Json<Rename>> {
    Ok(Json(form))
}

async fn photo(Path(_id): Path<u64>, mut form: Multipart) -> Result<Response> {
    while let Some(field) = form.next_field().await.map_err(|_| Error::BadRequest("form".into()))? {
        if field.name() == Some("photo") {
            let size = field.bytes().await.map_err(|_| Error::BadRequest("file".into()))?.len();
            return format::json(data!({ "size": size }));
        }
    }
    bad_request("no photo")
}

fn sample(id: u64, name: &str) -> Trail {
    Trail { id, name: name.into(), map: 2, legs: vec![Leg { kind: "climb".into(), length: 4.5 }], note: Some("steep".into()) }
}
