mod keys;

use ntex::{http::Method, web::{self, HttpRequest, HttpResponse, guard, middleware::from_fn, types::{Json, Path}}};
use std::env;

pub fn routes(cfg: &mut web::ServiceConfig) {
    cfg.service((home, files))
        .service(web::scope("/api").service(web::scope("/v1").configure(keys::routes)).route("/ping", web::get().to(done)))
        .service(
            web::scope("/staff")
                .middleware(from_fn(async |req, next| {
                    if req.headers().get("authorization").is_none_or(|v| v != "Bearer letmein") {
                        return Ok(req.into_response(HttpResponse::Unauthorized().header("WWW-Authenticate", "Bearer").build()));
                    }
                    next.call(req).await
                }))
                .service(web::resource("/rota").route(web::get().to(done)))
                .service(dismiss),
        )
        .service((probe, probe_options, wire))
        .service(web::resource("/any").to(done))
        .service(web::resource(["/morse", "/morse/{code}"]).route(web::get().to(done)))
        .route("/cache", web::method(Method::from_bytes(b"PURGE").unwrap()).to(done))
        .route("/guarded", web::route().guard(guard::Post()).to(done))
        .service(ntex_files::Files::new("/assets", "static"))
        .route(&env::var("APP_HOOK_PATH").unwrap(), web::post().to(done));
    for side in ["east", "west"] {
        cfg.route(&format!("/sides/{side}"), web::get().to(done));
    }
}

async fn done() -> HttpResponse {
    HttpResponse::NoContent().build()
}

#[web::get("/")]
async fn home() -> &'static str {
    "telegraph"
}

#[web::get("/files/{path}*")]
async fn files(path: Path<String>) -> String {
    path.into_inner()
}

#[web::delete("/{name}")]
async fn dismiss(_name: Path<String>) -> HttpResponse {
    HttpResponse::NoContent().build()
}

#[web::head("/probe")]
async fn probe() -> HttpResponse {
    HttpResponse::NoContent().build()
}

#[web::options("/probe")]
async fn probe_options(_req: HttpRequest) -> HttpResponse {
    HttpResponse::NoContent().build()
}

#[web::get("/wires/{from}/to/{to:[a-z]+}")]
async fn wire(ends: Path<(String, String)>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "from": ends.0, "to": ends.1 }))
}
