mod beams;
mod keepers;
mod login;
mod typed;

use std::env;

use axum::{
    Json, Router,
    extract::{Path, WebSocketUpgrade},
    handler::Handler,
    http::StatusCode,
    middleware,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{MethodFilter, any, delete, get, get_service, on, options, post},
};
use tower_http::services::{ServeDir, ServeFile};

pub const API: &str = "/api/v1";
const HEALTH: &str = "/healthz";

pub fn app() -> Router {
    let api = Router::new()
        .nest("/beams", beams::router())
        .nest("/keepers", keepers::Keepers::default().into_router())
        .route_layer(middleware::from_fn(login::trace_only));

    let admin = Router::new()
        .route("/rebuild", post(async || StatusCode::ACCEPTED))
        .route("/logs/{day}", delete(remove_log).get(read_log))
        .route_layer(middleware::from_fn(login::require_token));

    let mut router = Router::new()
        .route("/", get(home))
        .route(HEALTH, get(|| async { "ok" }).head(|| async { StatusCode::OK }))
        .route("/echo", any(echo))
        .route("/probe", options(no_content).trace(no_content))
        .route("/either", on(MethodFilter::GET.or(MethodFilter::POST), no_content))
        .route("/files/{*path}", get(file))
        .route("/live", get(live))
        .route("/old", get(|| async { Redirect::permanent("/") }))
        .route(&format!("{API}/version"), get(version))
        .route_service("/favicon.ico", ServeFile::new("public/favicon.ico"))
        .route("/robots.txt", get_service(ServeFile::new("public/robots.txt")))
        .nest_service("/assets", ServeDir::new("public"))
        .nest(API, api)
        .merge(typed::router())
        .merge(admin_at("/admin", admin));

    for name in ["tide", "fog"] {
        router = router.route(&format!("/feeds/{name}"), get(no_content));
    }
    let feed = env::var("FEED_PATH").unwrap_or_else(|_| "/feed.xml".to_string());
    router = router.route(&feed, get(no_content));
    router = router.route(&env::var("APP_HOOK_PATH").unwrap(), post(no_content));

    router.fallback(not_found)
}

fn admin_at(prefix: &str, routes: Router) -> Router {
    Router::new().nest(prefix, routes)
}

async fn home() -> Html<&'static str> {
    Html("<h1>Lighthouse</h1>")
}

async fn echo(method: axum::http::Method) -> String {
    method.to_string()
}

async fn no_content() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn version() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "version": "1.0" }))
}

async fn file(Path(path): Path<String>) -> String {
    path
}

async fn read_log(Path(day): Path<String>) -> String {
    day
}

async fn remove_log(Path(_day): Path<String>) -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn live(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|_socket| async {})
}

async fn not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, "no such page")
}

#[allow(dead_code)]
fn assert_handler<H: Handler<T, ()>, T: 'static>(_: H) {}
