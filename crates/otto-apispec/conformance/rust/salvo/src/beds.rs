use salvo::{oapi::{ToSchema, extract::{FormBody, HeaderParam, JsonBody, PathParam, QueryParam}}, prelude::*};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, ToSchema)]
struct Bed {
    id: u64,
    name: String,
    #[serde(rename = "row_no")]
    row: u32,
    #[serde(default)]
    herbs: Vec<Herb>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
struct Herb {
    kind: String,
    grams: f64,
}

#[derive(Serialize, Deserialize, ToSchema)]
struct Rename {
    name: String,
}

/// Handlers that describe themselves (salvo-oapi).
pub fn router() -> Router {
    Router::with_path("beds").get(list).post(add).push(
        Router::with_path("{id}")
            .get(show)
            .put(replace)
            .delete(remove)
            .push(Router::with_path("name").patch(rename))
            .push(Router::with_path("photo").post(photo)),
    )
}

#[endpoint]
async fn list(page: QueryParam<u64, false>, name: QueryParam<String, false>, trace: HeaderParam<String, false>) -> Json<Vec<Bed>> {
    let name = name.into_inner().unwrap_or("any".into()) + &trace.into_inner().unwrap_or_default();
    Json(vec![sample(page.into_inner().unwrap_or(1), &name)])
}

#[endpoint(status_codes(201, 400))]
async fn add(bed: JsonBody<Bed>, res: &mut Response) -> Json<Bed> {
    res.status_code(StatusCode::CREATED);
    Json(bed.into_inner())
}

#[endpoint]
async fn show(id: PathParam<u64>) -> Result<Json<Bed>, StatusError> {
    let id = id.into_inner();
    if id == 0 {
        return Err(StatusError::not_found());
    }
    Ok(Json(sample(id, "north")))
}

#[endpoint]
async fn replace(id: PathParam<u64>, bed: JsonBody<Bed>) -> Json<Bed> {
    let _ = id;
    Json(bed.into_inner())
}

#[endpoint]
async fn rename(id: PathParam<u64>, form: FormBody<Rename>) -> Json<Rename> {
    let _ = id;
    Json(form.into_inner())
}

#[endpoint]
async fn remove(id: PathParam<u64>, res: &mut Response) {
    let _ = id;
    res.status_code(StatusCode::NO_CONTENT);
}

#[handler]
async fn photo(req: &mut Request, res: &mut Response) {
    match req.file("photo").await {
        Some(file) => res.render(Json(serde_json::json!({ "size": file.size() }))),
        None => {
            res.status_code(StatusCode::BAD_REQUEST);
        }
    }
}

fn sample(id: u64, name: &str) -> Bed {
    Bed { id, name: name.into(), row: 2, herbs: vec![Herb { kind: "mint".into(), grams: 1.5 }], note: Some("dry".into()) }
}
