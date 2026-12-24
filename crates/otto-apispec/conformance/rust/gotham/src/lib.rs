mod lamps;
mod login;

use gotham::{
    helpers::http::{Body, response::{create_empty_response, create_response, create_temporary_redirect}},
    hyper::{Method, Response, StatusCode},
    middleware::cookie::CookieParser,
    pipeline::{new_pipeline, single_pipeline},
    prelude::*,
    router::{Router, build_router, build_simple_router},
    state::State,
};
use serde::Deserialize;
use std::env;

const STAFF: &str = "/staff";

pub fn router() -> Router {
    let (chain, pipelines) = single_pipeline(new_pipeline().add(CookieParser).build());
    build_router(chain, pipelines, |route| {
        route.get("/").to(home);
        route.scope("/api", |route| {
            route.scope("/v1", lamps::routes);
            route.get("/ping").to(done);
        });
        route.delegate(STAFF).to_router(staff());
        route.associate("/probe", |probe| {
            probe.head().to(done);
            probe.options().to(done);
        });
        route.get_or_head("/status").to(done);
        route.request(vec![Method::PUT, Method::POST], "/both").to(done);
        route.request(vec![Method::from_bytes(b"PURGE").unwrap()], "/cache").to(done);
        route.get("/files/*").with_path_extractor::<Parts>().to(files);
        route.get("/seas/:from/to/:to:[a-z]+").with_path_extractor::<Trip>().to(trip);
        route.get("/old").to(old);
        route.get("/assets/*").to_dir("static");
        route.get("/logo.txt").to_file("static/logo.txt");
        for side in ["east", "west"] {
            route.get(&format!("/sides/{side}")).to(done);
        }
        route.post(&env::var("APP_HOOK_PATH").unwrap()).to(done);
    })
}

/// A router of its own, behind the login.
fn staff() -> Router {
    let (chain, pipelines) = single_pipeline(new_pipeline().add(login::Login).build());
    build_router(chain, pipelines, |route| {
        route.get("/rota").to(done);
        route.delete("/people/:name").to(done);
        route.delegate("/notes").to_router(build_simple_router(|route| {
            route.get("/latest").to(done);
        }));
    })
}

#[derive(Deserialize, StateData, StaticResponseExtender)]
struct Parts {
    #[serde(rename = "*")]
    parts: Vec<String>,
}

#[derive(Deserialize, StateData, StaticResponseExtender)]
struct Trip {
    from: String,
    to: String,
}

fn home(state: State) -> (State, &'static str) {
    (state, "lightship")
}

pub(crate) fn done(state: State) -> (State, Response<Body>) {
    let res = create_empty_response(&state, StatusCode::NO_CONTENT);
    (state, res)
}

fn files(state: State) -> (State, String) {
    let path = Parts::borrow_from(&state).parts.join("/");
    (state, path)
}

fn trip(state: State) -> (State, Response<Body>) {
    let trip = Trip::borrow_from(&state);
    let body = serde_json::json!({ "from": trip.from, "to": trip.to }).to_string();
    let res = create_response(&state, StatusCode::OK, mime::APPLICATION_JSON, body);
    (state, res)
}

fn old(state: State) -> (State, Response<Body>) {
    let res = create_temporary_redirect(&state, "/");
    (state, res)
}
