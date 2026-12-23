use crate::Harbour;
use serde::{Deserialize, Serialize};
use tide::{Body, Request, Response, Server, StatusCode};

#[derive(Serialize, Deserialize)]
struct Buoy {
    id: u64,
    name: String,
    #[serde(rename = "mast_no")]
    mast: u32,
    #[serde(default)]
    sheets: Vec<Sheet>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Sheet {
    kind: String,
    length: f64,
}

#[derive(Deserialize)]
struct Search {
    page: Option<u64>,
    name: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Rename {
    name: String,
}

pub fn routes(harbour: Harbour) -> Server<Harbour> {
    let mut api = tide::with_state(harbour);
    api.at("/buoys").get(list).post(add);
    api.at("/buoys/:id").get(show).put(replace).delete(|_| async { Ok(Response::new(204)) });
    api.at("/buoys/:id/name").patch(rename);
    api
}

async fn list(req: Request<Harbour>) -> tide::Result<Body> {
    let search: Search = req.query()?;
    let trace = req.header("X-Trace-Id").map(|v| v.as_str()).unwrap_or("none");
    let theme = req.cookie("theme").map(|c| c.value().to_owned()).unwrap_or_default();
    let name = format!("{}{}{}{}", search.name.unwrap_or_default(), trace, theme, req.state().name);
    Body::from_json(&vec![sample(search.page.unwrap_or(1), &name)])
}

async fn add(mut req: Request<Harbour>) -> tide::Result {
    let buoy: Buoy = req.body_json().await?;
    Ok(Response::builder(StatusCode::Created).body(Body::from_json(&buoy)?).build())
}

async fn show(req: Request<Harbour>) -> tide::Result {
    let id: u64 = req.param("id")?.parse()?;
    if id == 0 {
        return Err(tide::Error::from_str(StatusCode::NotFound, "no such buoy"));
    }
    let mut res = Response::new(StatusCode::Ok);
    res.set_body(Body::from_json(&sample(id, "red"))?);
    Ok(res)
}

async fn replace(mut req: Request<Harbour>) -> tide::Result<Body> {
    let buoy: Buoy = req.body_json().await?;
    Body::from_json(&buoy)
}

async fn rename(mut req: Request<Harbour>) -> tide::Result<Body> {
    let form: Rename = req.body_form().await?;
    Body::from_json(&form)
}

fn sample(id: u64, name: &str) -> Buoy {
    Buoy { id, name: name.into(), mast: 2, sheets: vec![Sheet { kind: "jib".into(), length: 7.5 }], note: Some("worn".into()) }
}
