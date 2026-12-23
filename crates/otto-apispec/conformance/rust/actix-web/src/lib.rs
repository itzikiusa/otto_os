mod boats;
mod login;

use actix_web::{HttpRequest, HttpResponse, Responder, delete, get, guard, head, http::Method, middleware::from_fn, options, route, routes, web};
use std::env;

const API: &str = "/api";

pub fn routes(cfg: &mut web::ServiceConfig) {
    cfg.service(home)
        .service(
            web::scope(API)
                .configure(boats::routes)
                .service(web::scope("/docks/{dock}").service(berth).route("/lights", web::put().to(done)))
                .route("/tide", web::get().to(|| async { "high" })),
        )
        .service(
            web::scope("/crew")
                .wrap(from_fn(login::needed))
                .service(web::resource("/rota").route(web::get().to(done)).route(web::delete().to(done)))
                .service(fire),
        )
        .service(probe)
        .service(probe_options)
        .service(any_of)
        .service(two_paths)
        .service(files)
        .route("/any", web::route().to(done))
        .route("/cache", web::method(Method::from_bytes(b"PURGE").unwrap()).to(done))
        .route("/guarded", web::route().guard(guard::Post()).to(done))
        .service(web::redirect("/old", "/"))
        .service(actix_files::Files::new("/assets", "public"))
        .route(&env::var("APP_HOOK_PATH").unwrap(), web::post().to(done));
    for gate in ["east", "west"] {
        cfg.route(&format!("/gates/{gate}"), web::get().to(done));
    }
}

async fn done() -> impl Responder {
    HttpResponse::NoContent()
}

#[get("/")]
async fn home() -> &'static str {
    "boatyard"
}

#[get("/berths/{no:[0-9]+}")]
async fn berth(path: web::Path<(String, u32)>) -> impl Responder {
    let (dock, no) = path.into_inner();
    web::Json(serde_json::json!({ "dock": dock, "no": no }))
}

#[delete("/{name}")]
async fn fire(_name: web::Path<String>) -> HttpResponse {
    HttpResponse::NoContent().finish()
}

#[head("/probe")]
async fn probe() -> HttpResponse {
    HttpResponse::NoContent().finish()
}

#[options("/probe")]
async fn probe_options() -> HttpResponse {
    HttpResponse::NoContent().finish()
}

#[route("/multi", method = "GET", method = "POST")]
async fn any_of(req: HttpRequest) -> String {
    req.method().to_string()
}

#[routes]
#[get("/ping")]
#[get("/health")]
async fn two_paths() -> &'static str {
    "ok"
}

#[get("/files/{path:.*}")]
async fn files(path: web::Path<String>) -> String {
    path.into_inner()
}
