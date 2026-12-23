use bytes::Buf;
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use warp::{Filter, Rejection, Reply, http::StatusCode, multipart::FormData, reply};

#[derive(Serialize, Deserialize)]
struct Cask {
    id: u64,
    name: String,
    #[serde(rename = "stave_no")]
    staves: u32,
    #[serde(default)]
    hoops: Vec<Hoop>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Hoop {
    metal: String,
    width: f64,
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

/// Every cask route, behind the prefix "casks".
pub fn routes(store: String) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    warp::path("casks").and(list(store).or(add()).or(show()).or(replace()).or(remove()).or(rename()).or(photo()))
}

fn with_store(store: String) -> impl Filter<Extract = (String,), Error = std::convert::Infallible> + Clone {
    warp::any().map(move || store.clone())
}

fn list(store: String) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    warp::path::end()
        .and(warp::get())
        .and(warp::query::<Search>())
        .and(warp::header::optional("x-trace-id"))
        .and(warp::cookie::optional("theme"))
        .and(with_store(store))
        .map(|search: Search, trace: Option<String>, theme: Option<String>, store: String| {
            let name = [search.name, trace, theme, Some(store)].into_iter().flatten().collect::<String>();
            reply::json(&vec![sample(search.page.unwrap_or(1), &name)])
        })
}

fn add() -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    warp::post()
        .and(warp::path::end())
        .and(warp::body::content_length_limit(1024 * 16))
        .and(warp::body::json())
        .map(|cask: Cask| reply::with_status(reply::json(&cask), StatusCode::CREATED))
}

fn show() -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    warp::path::param().and(warp::path::end()).and(warp::get()).and_then(find)
}

async fn find(id: u64) -> Result<impl Reply, Rejection> {
    if id == 0 {
        return Err(warp::reject::not_found());
    }
    Ok(reply::json(&sample(id, "oak")))
}

fn replace() -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    warp::path!(u64).and(warp::put()).and(warp::body::json()).then(|_id: u64, cask: Cask| async move { reply::json(&cask) })
}

fn remove() -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    warp::path!(u64).and(warp::delete()).map(|_id| StatusCode::NO_CONTENT)
}

fn rename() -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    warp::path!(u64 / "name").and(warp::patch()).and(warp::body::form()).map(|_id: u64, form: Rename| reply::json(&form))
}

fn photo() -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    warp::path!(u64 / "photo").and(warp::post()).and(warp::multipart::form()).and_then(|_id: u64, form: FormData| async move {
        let mut parts = form.map_err(|_| warp::reject::reject());
        while let Some(mut part) = parts.try_next().await? {
            if part.name() == "photo" {
                let mut size = 0;
                while let Some(Ok(piece)) = part.data().await {
                    size += piece.remaining();
                }
                return Ok::<_, Rejection>(reply::json(&serde_json::json!({ "size": size })));
            }
        }
        Err(warp::reject::reject())
    })
}

fn sample(id: u64, name: &str) -> Cask {
    Cask { id, name: name.into(), staves: 24, hoops: vec![Hoop { metal: "iron".into(), width: 3.5 }], note: Some("aged".into()) }
}
