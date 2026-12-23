mod stations;
mod storms;

use poem::{Endpoint, EndpointExt, IntoEndpoint, Request, Result, Route, RouteMethod, endpoint::StaticFilesEndpoint, error::Error, get, handler, http::{Method, StatusCode}, middleware::CookieJarManager, post, web::{Json, Path}};
use poem_openapi::OpenApiService;
use std::env;

pub fn app() -> impl IntoEndpoint {
    let api = OpenApiService::new((storms::Storms, storms::Alarms), "Storms", "1").server("/storm-api");
    let mut app = Route::new()
        .at("/", get(home))
        .nest("/stations", stations::routes().with(CookieJarManager::new()))
        .nest("/staff", Route::new().at("/rota", get(done)).at("/:name", RouteMethod::new().delete(done)).around(login))
        .at("/probe", RouteMethod::new().head(done).options(done))
        .at("/files/*path", get(files))
        .at("/years/:year<\\d{4}>", get(year))
        .at("/winds/:from/to/:to", get(wind))
        .at("/any", done)
        .at("/cache", RouteMethod::new().method(Method::from_bytes(b"PURGE").unwrap(), done))
        .at("/secret", get(done).around(login))
        .nest("/assets", StaticFilesEndpoint::new("static"))
        .at("/storm-api.json", api.spec_endpoint())
        .nest("/storm-api", api)
        .at(env::var("APP_HOOK_PATH").unwrap(), post(done));
    for side in ["east", "west"] {
        app = app.at(format!("/sides/{side}"), get(done));
    }
    app
}

/// Lets a request through only with the token.
async fn login<E: Endpoint>(next: E, req: Request) -> Result<E::Output> {
    if req.header("Authorization") != Some("Bearer letmein") {
        return Err(Error::from_status(StatusCode::UNAUTHORIZED));
    }
    next.call(req).await
}

#[handler]
fn home() -> &'static str {
    "weathervane"
}

#[handler]
fn done() -> StatusCode {
    StatusCode::NO_CONTENT
}

#[handler]
fn files(Path(path): Path<String>) -> String {
    path
}

#[handler]
fn year(Path(year): Path<u32>) -> String {
    year.to_string()
}

#[handler]
fn wind(Path((from, to)): Path<(String, String)>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "from": from, "to": to }))
}
