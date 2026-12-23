use rocket::{Route, form::Form, fs::TempFile, http::{CookieJar, Status}, request::{FromRequest, Outcome, Request}, response::status::Custom, serde::{Deserialize, Serialize, json::{Json, Value, json}}};

#[derive(Serialize, Deserialize)]
#[serde(crate = "rocket::serde")]
struct Lantern {
    id: u64,
    name: String,
    #[serde(rename = "shelf_no")]
    shelf: u32,
    #[serde(default)]
    parts: Vec<Part>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(crate = "rocket::serde")]
struct Part {
    kind: String,
    grams: f64,
}

#[derive(FromForm)]
struct Rename<'r> {
    name: &'r str,
}

#[derive(FromForm)]
struct Photo<'r> {
    photo: TempFile<'r>,
}

struct Trace(String);

#[rocket::async_trait]
impl<'r> FromRequest<'r> for Trace {
    type Error = ();

    async fn from_request(req: &'r Request<'_>) -> Outcome<Self, ()> {
        Outcome::Success(Trace(req.headers().get_one("X-Trace-Id").unwrap_or("none").to_owned()))
    }
}

pub fn routes() -> Vec<Route> {
    routes![list, show, add, replace, rename, remove, photo]
}

#[get("/?<page>&<name>")]
fn list(page: Option<u64>, name: Option<&str>, trace: Trace, cookies: &CookieJar<'_>) -> Json<Vec<Lantern>> {
    let theme = cookies.get("theme").map(|c| c.value()).unwrap_or_default();
    Json(vec![sample(page.unwrap_or(1), &format!("{}{}{theme}", name.unwrap_or("any"), trace.0))])
}

#[get("/<id>")]
fn show(id: u64) -> Option<Json<Lantern>> {
    (id != 0).then(|| Json(sample(id, "storm")))
}

#[post("/", format = "json", data = "<lantern>")]
fn add(lantern: Json<Lantern>) -> Custom<Json<Lantern>> {
    Custom(Status::Created, lantern)
}

#[put("/<_id>", data = "<lantern>")]
fn replace(_id: u64, lantern: Json<Lantern>) -> Json<Lantern> {
    lantern
}

#[patch("/<_id>/name", data = "<form>")]
fn rename(_id: u64, form: Form<Rename<'_>>) -> Value {
    json!({ "name": form.name })
}

#[delete("/<_id>")]
fn remove(_id: u64) -> Status {
    Status::NoContent
}

#[post("/<_id>/photo", data = "<form>")]
async fn photo(_id: u64, form: Form<Photo<'_>>) -> Value {
    json!({ "size": form.photo.len() })
}

fn sample(id: u64, name: &str) -> Lantern {
    Lantern { id, name: name.into(), shelf: 2, parts: vec![Part { kind: "wick".into(), grams: 3.5 }], note: Some("lit".into()) }
}
