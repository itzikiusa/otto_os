use axum::{
    Extension, Form, Json, Router,
    extract::{Multipart, Path, Query},
    http::{HeaderMap, StatusCode},
    middleware,
    routing::{get, patch, post},
};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};

use crate::login::require_token;

/// One light beam.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Beam {
    pub id: u64,
    pub colour: Colour,
    pub range_km: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub sectors: Vec<Sector>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Colour {
    White,
    Red,
    Green,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sector {
    pub from: u16,
    pub to: u16,
}

#[derive(Deserialize)]
pub struct NewBeam {
    colour: Colour,
    #[serde(rename = "rangeKm")]
    range_km: f64,
}

#[derive(Deserialize)]
struct Paging {
    page: Option<u32>,
    #[serde(default)]
    per_page: u32,
}

#[derive(Deserialize)]
struct NoteForm {
    note: String,
}

#[derive(Serialize)]
pub struct Problem {
    message: String,
}

type Failure = (StatusCode, Json<Problem>);

pub fn router() -> Router {
    Router::new()
        .route("/", get(list).post(create))
        .route("/{beam_id}", get(show).put(replace).delete(remove))
        .route("/{beam_id}/note", patch(note))
        .route("/{beam_id}/photo", post(photo))
        .route("/{beam_id}/sectors/{sector}", get(sector).layer(middleware::from_fn(require_token)))
        .layer(Extension(7_u8))
}

async fn list(Query(paging): Query<Paging>, headers: HeaderMap, jar: CookieJar) -> Json<Vec<Beam>> {
    let seen = (headers.get("x-trace-id").is_some(), jar.get("theme").is_some());
    Json(vec![Beam {
        id: paging.page.unwrap_or(1).into(),
        colour: Colour::Red,
        range_km: 12.5,
        note: Some(format!("{seen:?}")),
        sectors: vec![Sector { from: 0, to: paging.per_page as u16 }],
    }])
}

async fn create(Json(body): Json<NewBeam>) -> Result<(StatusCode, Json<Beam>), Failure> {
    if body.range_km <= 0.0 {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(Problem { message: "range".into() })));
    }
    Ok((StatusCode::CREATED, Json(Beam { id: 1, colour: body.colour, range_km: body.range_km, note: None, sectors: vec![] })))
}

async fn show(Path(beam_id): Path<u64>) -> Result<Json<Beam>, StatusCode> {
    if beam_id == 0 {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(Beam { id: beam_id, colour: Colour::White, range_km: 0.5, note: None, sectors: vec![] }))
}

async fn replace(Path(beam_id): Path<u64>, Json(mut beam): Json<Beam>) -> Json<Beam> {
    beam.id = beam_id;
    Json(beam)
}

async fn remove(Path(_): Path<u64>) -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn note(Path(_beam_id): Path<u64>, Form(form): Form<NoteForm>) -> (StatusCode, String) {
    (StatusCode::ACCEPTED, form.note)
}

async fn photo(mut form: Multipart) -> StatusCode {
    while let Ok(Some(_field)) = form.next_field().await {}
    StatusCode::CREATED
}

async fn sector(Path((_beam_id, sector)): Path<(u64, u16)>) -> Json<Sector> {
    Json(Sector { from: sector, to: sector })
}
