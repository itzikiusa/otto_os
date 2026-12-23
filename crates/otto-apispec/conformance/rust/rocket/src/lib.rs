#[macro_use]
extern crate rocket;

mod lanterns;
mod login;

use login::Keeper;
use rocket::{Build, Rocket, figment::Figment, fs::{FileServer, relative}, http::Status, response::Redirect, serde::json::{Value, json}};
use std::path::PathBuf;

pub fn app(figment: Figment) -> Rocket<Build> {
    rocket::custom(figment)
        .mount("/", routes![home, files, walk, any_segment, old, probe, probe_options, patrol, night_first, hour])
        .mount("/api/lanterns", lanterns::routes())
        .mount("/staff", routes![rota, dismiss])
        .mount("/assets", FileServer::from(relative!("static")))
        .mount(std::env::var("APP_HOOK_PATH").unwrap(), routes![hook])
        .register("/", catchers![nothing])
}

#[get("/")]
fn home() -> &'static str {
    "lantern"
}

#[get("/files/<path..>")]
fn files(path: PathBuf) -> String {
    path.display().to_string()
}

#[get("/walks/<walk>/stops/<no>")]
fn walk(walk: &str, no: usize) -> Value {
    json!({ "walk": walk, "no": no })
}

#[get("/some/<_>/thing")]
fn any_segment() -> Status {
    Status::NoContent
}

#[get("/old")]
fn old() -> Redirect {
    Redirect::to(uri!(home))
}

#[head("/probe")]
fn probe() -> Status {
    Status::NoContent
}

#[options("/probe")]
fn probe_options() -> Status {
    Status::NoContent
}

#[route(PUT, uri = "/patrol/<_night>", rank = 2)]
fn patrol(_night: u8) -> Status {
    Status::NoContent
}

#[get("/nights/first")]
fn night_first() -> &'static str {
    "first"
}

/// Asks for a query value: without it the route does not match.
#[get("/hour?<tower>&fixed=yes")]
fn hour(tower: &str) -> String {
    tower.to_owned()
}

#[get("/rota")]
fn rota(keeper: Keeper) -> Value {
    json!([keeper.0])
}

#[delete("/<_name>")]
fn dismiss(_keeper: Keeper, _name: &str) -> Status {
    Status::NoContent
}

#[post("/")]
fn hook() -> Status {
    Status::NoContent
}

#[catch(404)]
fn nothing() -> &'static str {
    "nothing"
}
