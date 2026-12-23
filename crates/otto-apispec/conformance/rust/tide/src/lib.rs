mod buoys;
mod login;

use login::Login;
use std::env;
use tide::{Redirect, Request, Response, Server, StatusCode, http::Method};

#[derive(Clone)]
pub struct Harbour {
    pub name: String,
}

pub fn app() -> tide::Result<Server<Harbour>> {
    let harbour = Harbour { name: "north".into() };
    let mut app = tide::with_state(harbour.clone());
    app.at("/").get(|_| async { Ok("mooring") });
    app.at("/api").at("/v1").nest(buoys::routes(harbour.clone()));

    let mut staff = tide::with_state(harbour);
    staff.with(Login);
    staff.at("/rota").get(done);
    staff.at("/:name").delete(done);
    app.at("/staff").nest(staff);

    app.at("/secret").with(Login).get(done);
    app.at("/probe").head(done).options(done);
    app.at("/files/*path").get(files);
    app.at("/ropes/:from/to/:to").get(rope);
    app.at("/any").all(done);
    app.at("/cache").method(Method::Report, done);
    app.at("/old").get(Redirect::new("/"));
    app.at("/skip/*").get(done);
    app.at("/assets").serve_dir("static/")?;
    app.at("/logo.txt").serve_file("static/logo.txt")?;
    for side in ["east", "west"] {
        app.at(&format!("/sides/{}", side)).get(done);
    }
    let mut tides = app.at("/tides");
    tides.get(done);
    tides.at("today").get(done).post(done);
    app.at(&env::var("APP_HOOK_PATH").unwrap()).post(done);
    Ok(app)
}

async fn done(_: Request<Harbour>) -> tide::Result {
    Ok(Response::new(StatusCode::NoContent))
}

async fn files(req: Request<Harbour>) -> tide::Result<String> {
    Ok(req.param("path")?.to_owned())
}

async fn rope(req: Request<Harbour>) -> tide::Result<serde_json::Value> {
    let (from, to) = (req.param("from")?, req.param("to")?);
    Ok(serde_json::json!({ "from": from, "to": to }))
}
