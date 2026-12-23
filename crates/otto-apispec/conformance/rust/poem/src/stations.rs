use poem::{IntoResponse, Request, Response, Result, Route, error::NotFoundError, get, handler, http::StatusCode, patch, post, web::{Form, Json, Multipart, Path, Query, cookie::CookieJar}};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Station {
    id: u64,
    name: String,
    #[serde(rename = "mast_no")]
    mast: u32,
    #[serde(default)]
    readings: Vec<Reading>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Reading {
    kind: String,
    value: f64,
}

#[derive(Deserialize)]
struct Search {
    page: Option<u64>,
    name: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Rename {
    name: String,
}

pub fn routes() -> Route {
    Route::new()
        .at("/", get(list).post(add))
        .at("/:id", get(show).put(replace).delete(remove))
        .at("/:id/name", patch(rename))
        .at("/:id/photo", post(photo))
}

#[handler]
fn list(Query(search): Query<Search>, req: &Request, cookies: &CookieJar) -> Json<Vec<Station>> {
    let trace = req.header("X-Trace-Id").unwrap_or("none");
    let theme = cookies.get("theme").map(|c| c.value_str().to_owned()).unwrap_or_default();
    Json(vec![sample(search.page.unwrap_or(1), &format!("{}{trace}{theme}", search.name.unwrap_or("any".into())))])
}

#[handler]
fn add(Json(station): Json<Station>) -> Response {
    Json(station).with_status(StatusCode::CREATED).into_response()
}

#[handler]
fn show(Path(id): Path<u64>) -> Result<Json<Station>> {
    if id == 0 {
        return Err(NotFoundError.into());
    }
    Ok(Json(sample(id, "north")))
}

#[handler]
fn replace(Path(_id): Path<u64>, station: Json<Station>) -> Json<Station> {
    station
}

#[handler]
fn remove(Path(_id): Path<u64>) -> StatusCode {
    StatusCode::NO_CONTENT
}

#[handler]
fn rename(Form(form): Form<Rename>) -> Json<Rename> {
    Json(form)
}

#[handler]
async fn photo(mut form: Multipart) -> Result<Json<serde_json::Value>> {
    while let Some(field) = form.next_field().await? {
        if field.name() == Some("photo") {
            let size = field.bytes().await.map_err(|e| poem::Error::new(e, StatusCode::BAD_REQUEST))?.len();
            return Ok(Json(serde_json::json!({ "size": size })));
        }
    }
    Err(StatusCode::BAD_REQUEST.into())
}

fn sample(id: u64, name: &str) -> Station {
    Station { id, name: name.into(), mast: 2, readings: vec![Reading { kind: "wind".into(), value: 7.5 }], note: Some("calm".into()) }
}
