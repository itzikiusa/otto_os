use axum::Router;
use axum_extra::routing::{RouterExt, TypedPath};
use serde::Deserialize;

#[derive(TypedPath, Deserialize)]
#[typed_path("/boats/{boat_id}/crew/{member}")]
struct CrewMember {
    boat_id: u32,
    member: String,
}

#[derive(TypedPath)]
#[typed_path("/boats")]
struct Boats;

pub fn router() -> Router {
    Router::new().typed_get(boats).typed_post(boats).typed_delete(crew)
}

async fn boats(_: Boats) -> &'static str {
    "[]"
}

async fn crew(CrewMember { boat_id, member }: CrewMember) -> String {
    format!("{boat_id} {member}")
}
