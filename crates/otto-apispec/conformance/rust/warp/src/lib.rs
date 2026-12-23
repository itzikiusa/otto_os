mod casks;
mod login;

use login::with_login;
use std::{convert::Infallible, env};
use warp::{Filter, Rejection, Reply, http::{Method, StatusCode}, path::Tail};

pub fn routes() -> impl Filter<Extract = (impl Reply,), Error = Infallible> + Clone {
    let home = warp::path::end().and(warp::get()).map(|| "cooperage");
    let files = warp::path("files").and(warp::path::tail()).and(warp::get()).map(|path: Tail| path.as_str().to_owned());
    let bend = warp::path!("bends" / String / "to" / u32).and(warp::get()).map(|wood: String, degrees: u32| {
        warp::reply::json(&serde_json::json!({ "wood": wood, "degrees": degrees }))
    });
    let any = warp::path!("any").map(|| StatusCode::NO_CONTENT);
    let probe = warp::path!("probe").and(warp::head().or(warp::options()).unify()).map(|| StatusCode::NO_CONTENT);
    let sides = warp::path("sides")
        .and(warp::path("east").or(warp::path("west")).unify())
        .and(warp::path::end())
        .and(warp::get())
        .map(|| StatusCode::NO_CONTENT);
    let cache = warp::path!("cache").and(method("PURGE")).map(|| StatusCode::NO_CONTENT);
    let assets = warp::path("assets").and(warp::fs::dir("static"));
    let logo = warp::path!("logo.txt").and(warp::get()).and(warp::fs::file("static/logo.txt"));
    let live = warp::path!("live").and(warp::ws()).map(|ws: warp::ws::Ws| ws.on_upgrade(|_socket| async {}));
    let old = warp::path!("old").and(warp::get()).map(|| warp::redirect(warp::http::Uri::from_static("/")));

    // Verbs first, one prefix for all of them.
    let staff = warp::path("staff").and(with_login()).and(
        warp::get()
            .and(warp::path!("rota"))
            .map(|| StatusCode::NO_CONTENT)
            .or(warp::delete().and(warp::path!(String)).map(|_name: String| StatusCode::NO_CONTENT)),
    );

    let api = warp::path!("api" / "v1" / ..).and(casks::routes("staves".into()));

    home.or(files)
        .or(bend)
        .or(any)
        .or(probe)
        .or(sides)
        .or(cache)
        .or(logo)
        .or(live)
        .or(old)
        .or(staff)
        .or(api)
        .or(hook().and(warp::post()).map(|| StatusCode::NO_CONTENT))
        .or(assets)
        .recover(login::refuse)
}

/// The path of the hook comes from outside.
fn hook() -> impl Filter<Extract = (), Error = Rejection> + Clone {
    let path = env::var("APP_HOOK_PATH").unwrap();
    path.split('/')
        .filter(|part| !part.is_empty())
        .fold(warp::any().boxed(), |filter, part| filter.and(warp::path(part.to_owned())).boxed())
        .and(warp::path::end())
}

fn method(name: &'static str) -> impl Filter<Extract = (), Error = Rejection> + Clone {
    warp::method()
        .and_then(move |method: Method| async move { if method == name { Ok(()) } else { Err(warp::reject::not_found()) } })
        .untuple_one()
}
