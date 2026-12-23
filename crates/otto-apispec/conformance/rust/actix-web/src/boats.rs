use actix_multipart::form::{MultipartForm, tempfile::TempFile};
use actix_web::{HttpRequest, HttpResponse, Responder, get, patch, post, web};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Boat {
    id: u64,
    name: String,
    #[serde(rename = "keel_no")]
    keel: u32,
    #[serde(default)]
    sails: Vec<Sail>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Sail {
    kind: String,
    area: f64,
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
    photo: TempFile,
}

pub fn routes(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/boats")
            .service(list)
            .service(web::resource("").route(web::post().to(add)))
            .service(web::resource("/{id}").name("boat").get(show).put(replace).delete(async || HttpResponse::NoContent()))
            .service(rename)
            .service(photo),
    );
}

#[get("")]
async fn list(search: web::Query<Search>, req: HttpRequest) -> web::Json<Vec<Boat>> {
    let trace = req.headers().get("X-Trace-Id").and_then(|v| v.to_str().ok()).unwrap_or("none").to_owned();
    let theme = req.cookie("theme").map(|c| c.value().to_owned()).unwrap_or_default();
    let name = search.name.clone().unwrap_or("any".into());
    web::Json(vec![sample(search.page.unwrap_or(1), &(name + &trace + &theme))])
}

async fn add(boat: web::Json<Boat>) -> impl Responder {
    HttpResponse::Created().json(boat)
}

async fn show(id: web::Path<u64>) -> actix_web::Result<web::Json<Boat>> {
    if *id == 0 {
        return Err(actix_web::error::ErrorNotFound("no such boat"));
    }
    Ok(web::Json(sample(*id, "Ark")))
}

async fn replace(_id: web::Path<u64>, boat: web::Json<Boat>) -> web::Json<Boat> {
    boat
}

#[patch("/{id}/name")]
async fn rename(form: web::Form<Rename>) -> web::Json<Rename> {
    web::Json(form.into_inner())
}

#[post("/{id}/photo")]
async fn photo(MultipartForm(form): MultipartForm<Photo>) -> impl Responder {
    web::Json(serde_json::json!({ "size": form.photo.size }))
}

fn sample(id: u64, name: &str) -> Boat {
    Boat { id, name: name.into(), keel: 3, sails: vec![Sail { kind: "jib".into(), area: 12.5 }], note: Some("dry".into()) }
}
