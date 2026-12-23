use poem_openapi::{ApiResponse, Object, OpenApi, SecurityScheme, Tags, auth::Bearer, param::{Header, Path, Query}, payload::{Json, PlainText}};

#[derive(Tags)]
enum Topic {
    Storm,
}

#[derive(Object)]
struct Storm {
    id: u64,
    name: String,
    #[oai(rename = "wind_speed")]
    speed: f64,
    tracks: Vec<Track>,
    note: Option<String>,
}

#[derive(Object)]
struct Track {
    place: String,
    hours: u32,
}

#[derive(ApiResponse)]
enum FindStorm {
    #[oai(status = 200)]
    Found(Json<Storm>),
    #[oai(status = 404)]
    Missing,
}

#[derive(ApiResponse)]
enum CreateStorm {
    #[oai(status = 201)]
    Created(Json<Storm>),
}

#[derive(SecurityScheme)]
#[oai(ty = "bearer", checker = "check")]
struct Token(#[allow(dead_code)] String);

async fn check(_: &poem::Request, bearer: Bearer) -> Option<String> {
    (bearer.token == "letmein").then_some(bearer.token)
}

pub struct Storms;

#[OpenApi(prefix_path = "/storms", tag = "Topic::Storm")]
impl Storms {
    /// All storms
    #[oai(path = "/", method = "get")]
    async fn list(&self, #[oai(default = "one")] page: Query<u64>, name: Query<Option<String>>, #[oai(name = "X-Trace-Id")] trace: Header<Option<String>>) -> Json<Vec<Storm>> {
        Json(vec![sample(page.0, &(name.0.unwrap_or_default() + &trace.0.unwrap_or_default()))])
    }

    #[oai(path = "/:id", method = "get")]
    async fn show(&self, id: Path<u64>) -> FindStorm {
        if id.0 == 0 { FindStorm::Missing } else { FindStorm::Found(Json(sample(id.0, "Ida"))) }
    }

    #[oai(path = "/", method = "post")]
    async fn add(&self, _token: Token, storm: Json<Storm>) -> CreateStorm {
        CreateStorm::Created(storm)
    }
}

pub struct Alarms;

#[OpenApi]
impl Alarms {
    #[oai(path = "/alarm", method = "put", method = "post")]
    async fn alarm(&self, text: PlainText<String>) -> PlainText<String> {
        text
    }
}

fn one() -> u64 {
    1
}

fn sample(id: u64, name: &str) -> Storm {
    Storm { id, name: name.into(), speed: 33.5, tracks: vec![Track { place: "bay".into(), hours: 3 }], note: Some("far".into()) }
}
