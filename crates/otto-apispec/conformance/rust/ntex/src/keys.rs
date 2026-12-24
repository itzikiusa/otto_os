use ntex::http::HttpMessage;
use ntex::web::{self, HttpRequest, HttpResponse, types::{Form, Json, Path, Query}};
use ntex_multipart::{MultipartForm, form::bytes::Bytes};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Key {
    id: u64,
    name: String,
    #[serde(rename = "coil_no")]
    coil: u32,
    #[serde(default)]
    parts: Vec<Part>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Part {
    kind: String,
    grams: f64,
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

#[derive(MultipartForm)]
struct Photo {
    photo: Bytes,
}

pub fn routes(cfg: &mut web::ServiceConfig) {
    cfg.service(web::resource("/keys").route(web::get().to(list)).route(web::post().to(add)))
        .service(web::resource("/keys/{id}").route(web::get().to(show)).route(web::put().to(replace)).route(web::delete().to(remove)))
        .service((rename, photo));
}

async fn list(search: Query<Search>, req: HttpRequest) -> Json<Vec<Key>> {
    let trace = req.headers().get("X-Trace-Id").and_then(|v| v.to_str().ok()).unwrap_or("none");
    let theme = req.cookie("theme").map(|c| c.value().to_owned()).unwrap_or_default();
    let name = format!("{}{trace}{theme}", search.name.clone().unwrap_or("any".into()));
    Json(vec![sample(search.page.unwrap_or(1), &name)])
}

async fn add(key: Json<Key>) -> HttpResponse {
    HttpResponse::Created().json(&*key)
}

async fn show(id: Path<u64>) -> HttpResponse {
    if *id == 0 {
        return HttpResponse::NotFound().build();
    }
    HttpResponse::Ok().json(&sample(*id, "brass"))
}

async fn replace(_id: Path<u64>, key: Json<Key>) -> Json<Key> {
    key
}

async fn remove(_id: Path<u64>) -> HttpResponse {
    HttpResponse::NoContent().build()
}

#[web::patch("/keys/{id}/name")]
async fn rename(_id: Path<u64>, form: Form<Rename>) -> Json<Rename> {
    Json(form.into_inner())
}

#[web::post("/keys/{id}/photo")]
async fn photo(_id: Path<u64>, form: MultipartForm<Photo>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "size": form.photo.data.len() }))
}

fn sample(id: u64, name: &str) -> Key {
    Key { id, name: name.into(), coil: 2, parts: vec![Part { kind: "arm".into(), grams: 12.5 }], note: Some("worn".into()) }
}
