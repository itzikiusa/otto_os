use axum::routing::{any, on, MethodFilter};
use loco_rs::prelude::*;

async fn index() -> Result<Response> {
    format::text("trailhead")
}

async fn page() -> Result<Response> {
    format::html("<h1>trailhead</h1>")
}

async fn empty() -> Result<Response> {
    format::render().status(204).empty()
}

async fn file(Path(path): Path<String>) -> Result<Response> {
    format::text(&path)
}

async fn old() -> Result<Response> {
    format::redirect("/")
}

pub fn routes() -> Routes {
    let mut routes = Routes::new()
        .add("/", get(index))
        .add("/page", get(page))
        .add("/probe", head(empty).options(empty))
        .add("/files/{*path}", get(file))
        .add("/any", any(empty))
        .add("/both", on(MethodFilter::PUT.or(MethodFilter::POST), empty))
        .add("/old", get(old))
        .add(&std::env::var("APP_HOOK_PATH").unwrap(), post(empty));
    for gate in ["east", "west"] {
        routes = routes.add(&format!("/gates/{gate}"), get(empty));
    }
    routes
}
