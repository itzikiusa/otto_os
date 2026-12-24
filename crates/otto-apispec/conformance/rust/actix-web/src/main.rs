use actix_web::{App, HttpServer, middleware::NormalizePath};

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    HttpServer::new(|| App::new().wrap(NormalizePath::trim()).configure(boatyard::routes))
        .bind(("127.0.0.1", 8080))?
        .run()
        .await
}
