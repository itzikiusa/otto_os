//! One small invented program per framework.

use super::items::add_file;
use super::read_program;
use crate::langs::tokens::check::{answer, fields, needs, op, routes};
use crate::langs::tokens::syn::Program;
use crate::langs::Found;
use crate::model::{Auth, Op, Place, Request, Scheme};

fn read(files: &[(&str, &str)]) -> Found {
    let mut p = Program::default();
    for (rel, text) in files {
        add_file(&mut p, rel, text);
    }
    read_program(&p)
}

fn params(op: &Op) -> Vec<String> {
    let mut out: Vec<String> = op
        .params
        .iter()
        .map(|p| {
            let mark = if p.required { "" } else { "?" };
            format!("{}:{}{mark}", p.place.name(), p.name)
        })
        .collect();
    out.sort();
    out
}

fn statuses(op: &Op) -> Vec<i64> {
    op.replies.iter().filter_map(|r| r.status).collect()
}

fn mime(op: &Op) -> &str {
    match &op.request {
        Request::Bodies { bodies, .. } => &bodies[0].mime,
        _ => "",
    }
}

#[test]
fn axum_across_files() {
    let found = read(&[
        (
            "src/main.rs",
            r#"
use axum::{routing::{get, post}, Router, middleware};
mod users;
const API: &str = "/api";
#[tokio::main]
async fn main() {
    let app = Router::new()
        .route("/", get(|| async { "hi" }))
        .nest(&format!("{API}/v1"), v1())
        .nest_service("/assets", ServeDir::new("public"))
        .fallback(missing);
    axum::serve(listener, app).await.unwrap();
}
fn v1() -> Router {
    Router::new()
        .nest("/users", users::router())
        .route("/health", get(health).head(health))
}
async fn health() -> StatusCode { StatusCode::NO_CONTENT }
async fn missing() {}
"#,
        ),
        (
            "src/users.rs",
            r#"
use axum::{extract::{Path, Query, State}, routing::get, Json, Router, http::{HeaderMap, StatusCode}};
pub fn router() -> Router {
    Router::new()
        .route("/", get(list).post(create))
        .route("/{id}", get(one).delete(remove))
        .route_layer(middleware::from_fn(require_auth))
        .route("/open/:slug", get(one))
}
async fn require_auth(req: Request, next: Next) -> Result<Response, StatusCode> {
    let h = req.headers().get("Authorization").ok_or(StatusCode::UNAUTHORIZED)?;
    if !h.to_str().unwrap().starts_with("Bearer ") { return Err(StatusCode::UNAUTHORIZED); }
    Ok(next.run(req).await)
}
#[derive(Deserialize)]
struct Filter { page: Option<u32>, name: String }
#[derive(Serialize)]
struct User { id: u64, name: String }
#[derive(Deserialize)]
struct NewUser { name: String }
/// List the users.
async fn list(Query(f): Query<Filter>, headers: HeaderMap) -> Json<Vec<User>> {
    let t = headers.get("x-tenant");
    Json(vec![])
}
async fn create(State(db): State<Db>, Json(body): Json<NewUser>) -> impl IntoResponse {
    if body.name.is_empty() { return Err(StatusCode::BAD_REQUEST); }
    let user: User = db.insert(body).await;
    Ok((StatusCode::CREATED, Json(user)))
}
async fn one(Path(id): Path<u64>) -> Result<Json<User>, StatusCode> {
    find(id).map(Json).ok_or(StatusCode::NOT_FOUND)
}
async fn remove(Path(id): Path<u64>) -> StatusCode { StatusCode::NO_CONTENT }
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/v1/users/{id}",
            "GET /",
            "GET /api/v1/health",
            "GET /api/v1/users",
            "GET /api/v1/users/open/{slug}",
            "GET /api/v1/users/{id}",
            "GET /assets/*",
            "HEAD /api/v1/health",
            "POST /api/v1/users",
        ]
    );
    let list = op(&found, "GET", "/api/v1/users");
    assert_eq!(
        params(list),
        ["header:x-tenant?", "query:name", "query:page?"]
    );
    assert_eq!(list.summary.as_deref(), Some("List the users"));
    assert!(matches!(&list.auth, Auth::Schemes { any_of, .. } if any_of[0] == [Scheme::Bearer]));
    let create = op(&found, "POST", "/api/v1/users");
    assert_eq!(mime(create), "application/json");
    // Its own 400, and Axum's for a body that can't be read.
    assert_eq!(statuses(create), [201, 400, 400]);
    let one = op(&found, "GET", "/api/v1/users/{id}");
    assert_eq!(one.params[0].schema["format"], "int64");
    assert_eq!(statuses(one), [200, 404]);
    // Added after the layer, so it needs no login.
    let open = op(&found, "GET", "/api/v1/users/open/{slug}");
    assert!(matches!(open.auth, Auth::None));
    assert!(found.needs_look.is_empty(), "{:?}", found.needs_look);
}

#[test]
fn axum_with_documented_functions() {
    let found = read(&[(
        "src/main.rs",
        r#"
use utoipa_axum::{router::OpenApiRouter, routes};
fn app() -> OpenApiRouter {
    OpenApiRouter::new().nest("/api", OpenApiRouter::new().routes(routes!(find, add)))
}
#[derive(Serialize, ToSchema)] struct Pet { id: i32 }
#[utoipa::path(get, path = "/pets/{id}", tag = "pets",
    params(("id" = i32, Path, description = "Pet id")),
    responses((status = 200, body = Pet), (status = NOT_FOUND, description = "none")),
    security(("api_key" = [])))]
async fn find(Path(id): Path<i32>) -> impl IntoResponse { todo!() }
#[utoipa::path(post, path = "/pets", request_body = Pet, responses((status = 201, body = Pet)))]
async fn add(Json(p): Json<Pet>) -> impl IntoResponse { todo!() }
"#,
    )]);
    assert_eq!(routes(&found), ["GET /api/pets/{id}", "POST /api/pets"]);
    let find = op(&found, "GET", "/api/pets/{id}");
    assert_eq!(statuses(find), [200, 404]);
    assert_eq!(find.tags, ["pets"]);
    assert_eq!(find.params[0].description.as_deref(), Some("Pet id"));
}

#[test]
fn actix_scopes_resources_and_attributes() {
    let found = read(&[
        (
            "src/main.rs",
            r#"
use actix_web::{web, App, HttpServer, HttpResponse, Responder, guard};
use actix_web_httpauth::middleware::HttpAuthentication;
mod items;
#[actix_web::main]
async fn main() -> std::io::Result<()> {
    HttpServer::new(move || {
        App::new()
            .app_data(web::Data::new(state()))
            .service(index)
            .service(
                web::scope("/api")
                    .wrap(HttpAuthentication::bearer(validator))
                    .configure(items::config)
                    .service(web::resource("/things/{id}")
                        .route(web::get().to(items::one))
                        .route(web::delete().to(|| HttpResponse::NoContent()))),
            )
            .route("/ping", web::route().guard(guard::Get()).to(ping))
    })
    .bind(("0.0.0.0", 80))?.run().await
}
#[get("/")]
async fn index() -> impl Responder { "hello" }
#[get("/never")]
async fn never() -> impl Responder { "hello" }
async fn ping() -> HttpResponse { HttpResponse::Ok().body("pong") }
"#,
        ),
        (
            "src/items.rs",
            r#"
use actix_web::{web, HttpRequest, HttpResponse, Error, error};
#[derive(Deserialize)] pub struct Item { name: String }
pub fn config(cfg: &mut web::ServiceConfig) {
    cfg.service(web::scope("/items").route("", web::post().to(create)).route("/{tail:.*}", web::get().to(one)));
}
async fn create(item: web::Json<Item>, form: web::Query<Item>) -> Result<HttpResponse, Error> {
    if item.name.is_empty() { return Err(error::ErrorBadRequest("name")); }
    Ok(HttpResponse::Created().json(item.into_inner()))
}
pub async fn one(req: HttpRequest, id: web::Path<(u32,)>) -> HttpResponse {
    let trace = req.headers().get("X-Trace");
    HttpResponse::NotFound().finish()
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /api/things/{id}",
            "GET /",
            "GET /api/items/{tail}",
            "GET /api/things/{id}",
            "GET /ping",
            "POST /api/items",
        ]
    );
    let create = op(&found, "POST", "/api/items");
    assert_eq!(statuses(create), [201, 400]);
    assert_eq!(params(create), ["query:name"]);
    assert!(matches!(&create.auth, Auth::Schemes { any_of, .. } if any_of[0] == [Scheme::Bearer]));
    assert!(matches!(op(&found, "GET", "/ping").auth, Auth::None));
    assert_eq!(found.needs_look.len(), 1);
    assert_eq!(found.needs_look[0].text, "GET /never");
}

#[test]
fn rocket_paths_queries_and_guards() {
    let found = read(&[(
        "src/main.rs",
        r#"
use rocket::{get, post, routes, form::Form, serde::json::Json, http::Status, response::status};
#[derive(FromForm)] struct Page { page: usize, #[field(name = "per-page")] per: Option<usize> }
#[derive(Serialize, Deserialize)] struct Note { text: String }
struct Key(String);
#[rocket::async_trait]
impl<'r> FromRequest<'r> for Key {
    type Error = ();
    async fn from_request(req: &'r Request<'_>) -> Outcome<Self, ()> {
        match req.headers().get_one("x-api-key") { Some(k) => Outcome::Success(Key(k.into())), None => Outcome::Error((Status::Unauthorized, ())) }
    }
}
#[get("/notes/<id>?<full>&<page..>", rank = 2)]
fn note(id: u32, full: Option<bool>, page: Page) -> Option<Json<Note>> { None }
#[post("/notes", data = "<note>")]
fn add(note: Json<Note>, key: Key) -> status::Created<Json<Note>> { status::Created::new("/x").body(note) }
#[route("/any/<path..>", method = PROPFIND)]
fn any(path: PathBuf) -> &'static str { "x" }
#[launch]
fn rocket() -> _ {
    rocket::build().mount("/api", routes![note, add]).mount("/", routes![any]).mount("/public", FileServer::from("www"))
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "GET /api/notes/{id}",
            "GET /public/*",
            "POST /api/notes",
            "PROPFIND /any/{path}",
        ]
    );
    let note = op(&found, "GET", "/api/notes/{id}");
    assert_eq!(
        params(note),
        ["path:id", "query:full?", "query:page", "query:per-page?"]
    );
    assert_eq!(statuses(note), [200, 404]);
    let add = op(&found, "POST", "/api/notes");
    assert_eq!(mime(add), "application/json");
    assert_eq!(statuses(add), [201]);
    let key = Scheme::Header("x-api-key".to_owned());
    assert!(matches!(&add.auth, Auth::Schemes { any_of, .. } if any_of[0] == [key]));
}

#[test]
fn warp_filters_add_up() {
    let found = read(&[(
        "src/main.rs",
        r#"
use warp::Filter;
#[derive(Deserialize, Serialize)] struct Todo { id: u64 }
#[derive(Deserialize)] struct Opts { limit: Option<usize> }
#[tokio::main]
async fn main() {
    let api = warp::path("v1").and(todos(db()));
    let hello = warp::path!("hello" / String).map(|name| format!("hi {name}"));
    warp::serve(api.or(hello).with(warp::log("x"))).run(([0,0,0,0], 80)).await;
}
fn with_db(db: Db) -> impl Filter<Extract = (Db,), Error = Infallible> + Clone { warp::any().map(move || db.clone()) }
fn todos(db: Db) -> impl Filter<Extract = impl warp::Reply, Error = warp::Rejection> + Clone {
    list(db.clone()).or(update(db))
}
fn list(db: Db) -> impl Filter<Extract = impl warp::Reply, Error = warp::Rejection> + Clone {
    warp::path!("todos").and(warp::get()).and(warp::query::<Opts>()).and(with_db(db)).and_then(list_todos)
}
fn update(db: Db) -> impl Filter<Extract = impl warp::Reply, Error = warp::Rejection> + Clone {
    warp::path!("todos" / u64).and(warp::put()).and(warp::body::json()).and(warp::header::<String>("x-id")).and(with_db(db)).and_then(update_todo)
}
async fn list_todos(opts: Opts, db: Db) -> Result<impl warp::Reply, Infallible> { let all: Vec<Todo> = vec![]; Ok(warp::reply::json(&all)) }
async fn update_todo(id: u64, todo: Todo, x: String, db: Db) -> Result<impl warp::Reply, Infallible> {
    if id == 0 { return Ok(StatusCode::NOT_FOUND); }
    Ok(StatusCode::OK)
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        ["ANY /hello/{name}", "GET /v1/todos", "PUT /v1/todos/{id}"]
    );
    assert_eq!(params(op(&found, "GET", "/v1/todos")), ["query:limit?"]);
    let update = op(&found, "PUT", "/v1/todos/{id}");
    assert_eq!(params(update), ["header:x-id", "path:id"]);
    assert_eq!(mime(update), "application/json");
    assert_eq!(statuses(update), [200, 404]);
    assert!(found.components.schemas.contains_key("Todo"));
}

#[test]
fn poem_and_its_api_types() {
    let found = read(&[(
        "src/main.rs",
        r#"
use poem::{get, handler, Route, Server, web::Path};
use poem_openapi::{payload::Json, param::{Path as P, Query}, OpenApi, OpenApiService, Object, ApiResponse};
#[derive(Object)] struct Pet { id: i64, #[oai(rename = "petName")] name: String }
#[derive(ApiResponse)]
enum Found { #[oai(status = 200)] Ok(Json<Pet>), #[oai(status = 404)] Missing }
struct Api;
#[OpenApi(prefix_path = "/pets")]
impl Api {
    #[oai(path = "/:id", method = "get")]
    async fn find(&self, id: P<i64>, #[oai(name = "long")] full: Query<Option<bool>>) -> Found { Found::Missing }
    #[oai(path = "/", method = "post", operation_id = "makePet")]
    async fn make(&self, pet: Json<Pet>) -> Json<i64> { Json(1) }
}
#[handler]
fn hello(Path(name): Path<String>) -> String { name }
#[tokio::main]
async fn main() {
    let service = OpenApiService::new(Api, "Pets", "1").server("/api");
    let ui = service.swagger_ui();
    let app = Route::new().nest("/api", service).nest("/docs", ui).at("/hello/:name<\\w+>", get(hello).post(hello));
    Server::new(TcpListener::bind("0:80")).run(app).await;
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "GET /api/pets/{id}",
            "GET /hello/{name}",
            "POST /api/pets",
            "POST /hello/{name}"
        ]
    );
    let find = op(&found, "GET", "/api/pets/{id}");
    assert_eq!(params(find), ["path:id", "query:long?"]);
    assert_eq!(statuses(find), [200, 404]);
    let make = op(&found, "POST", "/api/pets");
    assert_eq!(make.operation_id.as_deref(), Some("makePet"));
    let pet = &found.components.schemas["Pet"];
    assert!(pet["properties"].get("petName").is_some());
}

#[test]
fn salvo_trees() {
    let found = read(&[(
        "src/main.rs",
        r#"
use salvo::prelude::*;
#[derive(Deserialize, ToSchema)] struct User { id: u32 }
#[endpoint(tags("users"), status_codes(201, 409))]
async fn create(body: JsonBody<User>, x: QueryParam<String, false>) -> Result<StatusCode, StatusError> { Ok(StatusCode::CREATED) }
#[handler]
async fn show(req: &mut Request, res: &mut Response) {
    let id = req.param::<i64>("id").unwrap();
    let q: Option<String> = req.query("q");
    res.status_code(StatusCode::ACCEPTED);
    res.render(Json(User { id: 1 }));
}
#[handler]
async fn auth_check(req: &mut Request, depot: &mut Depot, res: &mut Response, ctrl: &mut FlowCtrl) {
    if req.header::<String>("x-api-key").is_none() { ctrl.skip_rest(); }
}
fn route() -> Router {
    Router::new().push(
        Router::with_path("users").hoop(auth_check).post(create)
            .push(Router::with_path("{id:num}").get(show))
            .push(Router::with_path("<name>/<**rest>").delete(show)))
        .then(|r| r.push(Router::with_path("ping").goal(show)))
}
#[tokio::main]
async fn main() { Server::new(acceptor).serve(route()).await; }
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "ANY /ping",
            "DELETE /users/{name}/{rest}",
            "GET /users/{id}",
            "POST /users",
        ]
    );
    let show = op(&found, "GET", "/users/{id}");
    assert_eq!(params(show), ["path:id", "query:q?"]);
    assert_eq!(statuses(show), [202]);
    assert!(matches!(show.auth, Auth::Schemes { .. }));
    let create = op(&found, "POST", "/users");
    assert_eq!(params(create), ["query:x?"]);
    assert_eq!(statuses(create), [201, 409]);
}

#[test]
fn tide_routes() {
    let found = read(&[(
        "src/main.rs",
        r#"
use tide::{Request, Response, StatusCode, prelude::*};
#[derive(Deserialize)] struct Animal { name: String }
#[derive(Deserialize)] struct Q { page: u8 }
#[async_std::main]
async fn main() -> tide::Result<()> {
    let mut app = tide::new();
    app.at("/orders/:kind").post(order);
    let mut api = tide::with_state(1);
    api.at("/a").get(|req: Request<_>| async move { Ok(json!({"n": 1})) }).delete(gone);
    api.at("/files/*").all(gone);
    app.at("/api").nest(api);
    app.at("/static").serve_dir("public/")?;
    app.listen("127.0.0.1:80").await?;
    Ok(())
}
async fn order(mut req: Request<()>) -> tide::Result {
    let Animal { name } = req.body_json().await?;
    let q: Q = req.query()?;
    let kind = req.param("kind")?;
    Ok(Response::builder(201).body("ok").build())
}
async fn gone(req: Request<u32>) -> tide::Result { Ok(Response::new(StatusCode::Gone)) }
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "ANY /api/files/*",
            "DELETE /api/a",
            "GET /api/a",
            "GET /static/*",
            "POST /orders/{kind}",
        ]
    );
    let order = op(&found, "POST", "/orders/{kind}");
    assert_eq!(params(order), ["path:kind", "query:page"]);
    assert_eq!(statuses(order), [201]);
    assert_eq!(mime(order), "application/json");
}

#[test]
fn ntex_is_told_from_actix() {
    let found = read(&[(
        "src/main.rs",
        r#"
use ntex::web::{self, App, HttpResponse, HttpServer};
#[web::get("/hi/{name}")]
async fn hi(name: web::types::Path<String>) -> HttpResponse { HttpResponse::Ok().body("x") }
#[ntex::main]
async fn main() -> std::io::Result<()> {
    HttpServer::new(async || App::new().service((hi, web::scope("/s").route("/x", web::post().to(hi)))))
        .bind("0:80")?.run().await
}
"#,
    )]);
    assert_eq!(routes(&found), ["GET /hi/{name}", "POST /s/x"]);
    assert!(found.ops.iter().all(|o| o.framework == "ntex"));
}

#[test]
fn gotham_scopes_and_extractors() {
    let found = read(&[(
        "src/main.rs",
        r#"
use gotham::router::{build_simple_router, Router, builder::*};
#[derive(Deserialize, StateData, StaticResponseExtender)] struct Id { id: u32 }
#[derive(Deserialize, StateData, StaticResponseExtender)] struct Q { page: Option<u8> }
fn show(state: State) -> (State, (mime::Mime, String)) { (state, (mime::TEXT_PLAIN, "x".to_string())) }
fn make(state: State) -> (State, Response<Body>) { let r = create_empty_response(&state, StatusCode::CREATED); (state, r) }
fn router() -> Router {
    build_simple_router(|route| {
        route.get_or_head("/").to(show);
        route.scope("/shop", |route| {
            route.get("/items/:id:[0-9]+").with_path_extractor::<Id>().with_query_string_extractor::<Q>().to(show);
            route.associate("/cart", |assoc| { assoc.post().to(make); assoc.patch().to(make); });
        });
        route.delegate("/admin").to_router(admin());
    })
}
fn admin() -> Router { build_simple_router(|route| { route.request(vec![Method::DELETE], "/x").to(make); }) }
fn main() { gotham::start("0:80", router()) }
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /admin/x",
            "GET /",
            "GET /shop/items/{id}",
            "HEAD /",
            "PATCH /shop/cart",
            "POST /shop/cart",
        ]
    );
    let item = op(&found, "GET", "/shop/items/{id}");
    assert_eq!(params(item), ["path:id", "query:page?"]);
}

#[test]
fn loco_prefixes() {
    let found = read(&[
        (
            "src/app.rs",
            r#"
use loco_rs::{app::{AppContext, Hooks}, controller::AppRoutes};
use crate::controllers;
impl Hooks for App {
    fn routes(_ctx: &AppContext) -> AppRoutes {
        AppRoutes::with_default_routes()
            .prefix("api")
            .add_route(controllers::notes::routes())
            .nest_route("v2", controllers::notes::more())
    }
}
"#,
        ),
        (
            "src/controllers/notes.rs",
            r#"
use loco_rs::prelude::*;
#[derive(Deserialize)] pub struct Params { title: String }
pub async fn add(auth: auth::JWT, State(ctx): State<AppContext>, Json(p): Json<Params>) -> Result<Response> { format::json(p) }
pub async fn list() -> Result<Response> { format::empty() }
pub fn routes() -> Routes { Routes::new().prefix("notes").add("/", get(list)).add("/", post(add)) }
pub fn more() -> Routes { Routes::at("more").add("{id}", get(list)) }
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /_health",
            "GET /_ping",
            "GET /_readiness",
            "GET /api/notes",
            "GET /api/v2/more/{id}",
            "POST /api/notes",
        ]
    );
    let add = op(&found, "POST", "/api/notes");
    assert!(matches!(&add.auth, Auth::Schemes { any_of, .. } if any_of[0] == [Scheme::Bearer]));
}

#[test]
fn dropshot_endpoints() {
    let found = read(&[(
        "src/main.rs",
        r#"
use dropshot::{endpoint, ApiDescription, HttpError, HttpResponseOk, HttpResponseCreated, Path, Query, TypedBody, RequestContext};
#[derive(Deserialize, JsonSchema)] struct Which { id: Uuid }
#[derive(Deserialize, JsonSchema)] struct Opt { all: bool }
#[derive(Serialize, Deserialize, JsonSchema)] struct Disk { name: String }
#[endpoint { method = GET, path = "/disks/{id}", tags = ["disks"] }]
async fn get_disk(rqctx: RequestContext<()>, path: Path<Which>, q: Query<Opt>) -> Result<HttpResponseOk<Disk>, HttpError> { todo!() }
#[endpoint { method = POST, path = "/disks" }]
async fn make_disk(rqctx: RequestContext<()>, body: TypedBody<Disk>) -> Result<HttpResponseCreated<Disk>, HttpError> { Err(HttpError::for_bad_request(None, "x".into())) }
fn main() { let mut api = ApiDescription::new(); api.register(get_disk).unwrap(); api.register(make_disk).unwrap(); }
"#,
    )]);
    assert_eq!(routes(&found), ["GET /disks/{id}", "POST /disks"]);
    let get = op(&found, "GET", "/disks/{id}");
    assert_eq!(params(get), ["path:id", "query:all"]);
    assert_eq!(
        get.params
            .iter()
            .find(|p| p.place == Place::Path)
            .map(|p| p.schema["format"].clone()),
        Some("uuid".into())
    );
    assert_eq!(get.tags, ["disks"]);
    assert_eq!(statuses(op(&found, "POST", "/disks")), [201, 400, 4, 5]);
}

#[test]
fn an_unknown_framework_by_its_shape() {
    let found = read(&[(
        "src/main.rs",
        r#"
use homemade::Site;
fn main() {
    let mut site = Site::open();
    site.get("/pages/:slug", page);
    site.group("/admin", |g| { g.post("/pages", |r| "ok"); });
    site.add_route(Method::PUT, "/pages/:slug", page);
    let body = client.get("/remote");
}
fn page(r: Ask) -> String { String::new() }
#[delete("/pages/{slug}")]
fn drop_page(slug: String) {}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /pages/{slug}",
            "GET /pages/{slug}",
            "POST /admin/pages",
            "PUT /pages/{slug}",
        ]
    );
    assert!(found.ops.iter().all(|o| o.framework == "generic"));
}

#[test]
fn a_path_known_only_at_run_time_is_shown() {
    let found = read(&[(
        "src/main.rs",
        r#"
use axum::{routing::get, Router};
fn main() {
    let base = std::env::var("BASE").unwrap();
    let app = Router::new().route(&base, get(home));
}
async fn home() {}
"#,
    )]);
    assert!(found.ops.is_empty());
    assert_eq!(found.needs_look.len(), 1);
    assert_eq!(found.needs_look[0].line, 5);
}

#[test]
fn routers_built_in_other_ways() {
    let found = read(&[(
        "src/main.rs",
        r#"
use axum::{routing::{get, on, MethodFilter}, Router};
#[derive(Default)]
struct Depot { crates: u32 }
fn app() -> Router {
    let base = std::env::var("BASE").unwrap_or("/depot".to_string());
    Router::default()
        .route("/pallets", get(pallets))
        .nest(&base, inner())
        .nest(&std::env::var("SIDE").unwrap(), side())
}
fn inner() -> Router { Router::new().route("/bins", get(pallets)) }
fn side() -> Router { Router::new().route("/ramps", get(pallets)) }
async fn pallets() -> &'static str { "none" }
"#,
    )]);
    assert_eq!(routes(&found), ["GET /depot/bins", "GET /pallets"]);
    let looks: Vec<u32> = found.needs_look.iter().map(|n| n.line).collect();
    assert_eq!(
        looks,
        [10],
        "a prefix that is not known is shown where it is mounted"
    );
}

#[test]
fn methods_with_other_names() {
    let found = read(&[(
        "src/main.rs",
        r#"
use actix_web::{web, App, HttpResponse, http::Method};
fn app(verb: Method) {
    App::new()
        .route("/a", web::method(Method::from_bytes(b"LOCK").unwrap()).to(done))
        .route("/b", web::method(verb).to(done))
        .service(web::redirect("/c", "/a"));
}
async fn done() -> HttpResponse { HttpResponse::NoContent().finish() }
"#,
    )]);
    assert_eq!(routes(&found), ["ANY /c", "LOCK /a"]);
    assert_eq!(statuses(op(&found, "ANY", "/c")), [307]);
    assert_eq!(found.needs_look.len(), 1);
}

#[test]
fn helpers_get_what_the_caller_gives() {
    let found = read(&[(
        "src/main.rs",
        r#"
use gotham::{prelude::*, router::{build_simple_router, Router}, state::State, hyper::{Body, Response, StatusCode, body}, helpers::http::response::create_response};
#[derive(serde::Serialize, serde::Deserialize)]
struct Kite { colour: String, tail: u32 }
fn router() -> Router {
    build_simple_router(|route| {
        route.get("/kites").to(list);
        route.post("/kites").to_async(add);
    })
}
fn send<T: serde::Serialize>(state: &State, status: StatusCode, value: &T) -> Response<Body> {
    create_response(state, status, mime::APPLICATION_JSON, serde_json::to_string(value).unwrap())
}
async fn take<T: serde::de::DeserializeOwned>(state: &mut State) -> Result<T, ()> {
    let bytes = body::to_bytes(Body::take_from(state)).await.map_err(|_| ())?;
    serde_json::from_slice(&bytes).map_err(|_| ())
}
fn list(state: State) -> (State, Response<Body>) {
    let all = vec![Kite { colour: "red".into(), tail: 3 }];
    let res = send(&state, StatusCode::OK, &all);
    (state, res)
}
async fn add(mut state: State) -> HandlerResult {
    let kite: Kite = take(&mut state).await.unwrap();
    let res = if kite.tail == 0 {
        send(&state, StatusCode::CONFLICT, &serde_json::json!({ "why": "no tail" }))
    } else {
        send(&state, StatusCode::CREATED, &kite)
    };
    Ok((state, res))
}
"#,
    )]);
    assert_eq!(
        answer(&found, op(&found, "GET", "/kites"), 200),
        ["colour", "tail"]
    );
    let add = op(&found, "POST", "/kites");
    assert_eq!(statuses(add), [201, 409]);
    assert_eq!(answer(&found, add, 201), ["colour", "tail"]);
    assert_eq!(answer(&found, add, 409), ["why"]);
    assert_eq!(
        (mime(add), fields(&found, add)),
        ("application/json", vec!["colour".into(), "tail".into()])
    );
}

#[test]
fn a_response_changed_in_a_variable() {
    let found = read(&[(
        "src/main.rs",
        r#"
use tide::{Body, Request, Response, Redirect, StatusCode, http::{Method, mime}};
#[derive(serde::Serialize, serde::Deserialize)]
struct Loom { warp: u32 }
fn app() {
    let mut app = tide::new();
    app.at("/looms").post(add).method(Method::Search, find);
    app.at("/start").get(Redirect::permanent("/looms"));
    app.at("/notes.log").serve_file("notes.log").unwrap();
}
async fn add(mut req: Request<()>) -> tide::Result {
    let loom: Loom = req.body_json().await?;
    let mut res = Response::new(StatusCode::Ok);
    res.set_status(StatusCode::Created);
    res.set_body(Body::from_json(&loom)?);
    Ok(res)
}
async fn find(_: Request<()>) -> tide::Result { Ok("none".into()) }
"#,
    )]);
    let add = op(&found, "POST", "/looms");
    assert_eq!(
        (statuses(add), answer(&found, add, 201)),
        (vec![201], vec!["warp".to_owned()])
    );
    assert!(routes(&found).contains(&"SEARCH /looms".to_owned()));
    assert_eq!(statuses(op(&found, "GET", "/start")), [308]);
    let notes = op(&found, "GET", "/notes.log");
    assert_eq!(
        notes.replies[0].mime.as_deref(),
        Some("application/octet-stream")
    );
}

#[test]
fn one_resource_with_several_patterns() {
    let found = read(&[(
        "src/main.rs",
        r#"
use ntex::web::{self, App, HttpResponse};
fn app() { App::new().service(web::resource(["/hats", "/hats/{size}"]).route(web::get().to(hats))); }
async fn hats(size: web::types::Path<u32>) -> HttpResponse {
    if *size > 70 { return HttpResponse::NotFound().finish(); }
    HttpResponse::Ok().json(&serde_json::json!({ "left": 4 }))
}
"#,
    )]);
    assert_eq!(routes(&found), ["GET /hats", "GET /hats/{size}"]);
    let one = op(&found, "GET", "/hats/{size}");
    assert_eq!(
        (statuses(one), answer(&found, one, 200)),
        (vec![200, 404], vec!["left".to_owned()])
    );
}

#[test]
fn dropshot_endpoints_made_by_hand() {
    let found = read(&[(
        "src/main.rs",
        r#"
use dropshot::{ApiDescription, ApiEndpoint, ApiEndpointVersions, HttpError, HttpResponseOk, RequestContext, SharedExtractor};
struct Badge;
impl SharedExtractor for Badge {
    async fn from_request<C>(rqctx: &RequestContext<C>) -> Result<Self, HttpError> {
        match rqctx.request.headers().get("Authorization") {
            Some(v) if v == "Bearer x" => Ok(Badge),
            _ => Err(HttpError::for_client_error(None, ClientErrorStatusCode::UNAUTHORIZED, "no".into())),
        }
    }
}
fn api() {
    let mut api = ApiDescription::new();
    api.register(ApiEndpoint::new("gulls".into(), gulls, Method::GET, "application/json", "/gulls", ApiEndpointVersions::All)).unwrap();
    api.register(ApiEndpoint::new("auks".into(), gulls, Method::GET, "application/json", &path(), ApiEndpointVersions::All)).unwrap();
}
async fn gulls(_: RequestContext<()>, _who: Badge) -> Result<HttpResponseOk<Vec<String>>, HttpError> { Ok(HttpResponseOk(vec![])) }
"#,
    )]);
    let gulls = op(&found, "GET", "/gulls");
    // 4 and 5 stand for 4XX and 5XX.
    assert_eq!(statuses(gulls), [200, 4, 5]);
    assert_eq!(
        answer(&found, gulls, 4),
        ["error_code", "message", "request_id"]
    );
    assert!(needs(gulls, &Scheme::Bearer));
    assert_eq!(found.needs_look.len(), 1);
}

#[test]
fn warp_filters_that_ask_for_a_method() {
    let found = read(&[(
        "src/main.rs",
        r#"
use warp::{Filter, http::{Method, StatusCode}};
async fn main() {
    let only = |name: &'static str| warp::method()
        .and_then(move |m: Method| async move { if m == name { Ok(()) } else { Err(warp::reject()) } })
        .untuple_one();
    let lock = warp::path!("door").and(only("LOCK")).map(|| StatusCode::NO_CONTENT);
    let talk = warp::path!("talk").and(warp::ws()).map(|ws: warp::ws::Ws| ws.on_upgrade(|_| async {}));
    let old = warp::path!("gate").and(warp::get()).and(warp::cookie::optional("lang"))
        .map(|_l: Option<String>| warp::redirect::see_other(warp::http::Uri::from_static("/door")));
    let send = warp::path!("plans").and(warp::post()).and(warp::multipart::form()).and_then(|form: FormData| async move {
        while let Some(Ok(mut part)) = form.next().await {
            if part.name() == "plan" { let bytes = part.data().await; }
        }
        Ok::<_, warp::Rejection>(StatusCode::ACCEPTED)
    });
    warp::serve(lock.or(talk).or(old).or(send)).run(([127, 0, 0, 1], 80)).await;
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        ["GET /gate", "GET /talk", "LOCK /door", "POST /plans"]
    );
    let old = op(&found, "GET", "/gate");
    assert_eq!(
        (params(old), statuses(old)),
        (vec!["cookie:lang?".to_owned()], vec![303])
    );
    let send = op(&found, "POST", "/plans");
    assert_eq!(
        (fields(&found, send), statuses(send)),
        (vec!["plan".to_owned()], vec![202])
    );
}

#[test]
fn what_a_framework_answers_itself() {
    let found = read(&[(
        "src/main.rs",
        r##"
use rocket::{get, routes, catch, catchers, http::Status, serde::json::Json};
#[get("/hives/<id>?<season>")]
fn hive(id: u32, season: Option<String>) -> Result<Json<Vec<u8>>, Status> { Err(Status::NotFound) }
#[catch(404)]
fn lost() -> Json<Lost> { Json(Lost { hint: String::new() }) }
#[derive(serde::Serialize)]
struct Lost { hint: String }
#[launch]
fn rocket() -> _ { rocket::build().mount("/bees", routes![hive]).register("/", catchers![lost]) }
"##,
    )]);
    let hive = op(&found, "GET", "/bees/hives/{id}");
    assert_eq!(answer(&found, hive, 404), ["hint"]);
    let found = read(&[(
        "src/main.rs",
        r#"
use axum::{extract::{Multipart, Path}, routing::post, http::StatusCode, Json, Router};
fn app() -> Router { Router::new().route("/reels/{side}/{turn}", post(send)) }
async fn send(Path((side, turn)): Path<(String, u8)>, mut form: Multipart) -> Result<Json<serde_json::Value>, (StatusCode, Json<Oops>)> {
    while let Some(field) = form.next_field().await.unwrap() {
        match field.name() { Some("tape") => { field.bytes().await; } Some("label") => { field.text().await; } _ => {} }
    }
    if turn == 0 { return Err((StatusCode::BAD_REQUEST, Json(Oops { why: 1 }))); }
    Ok(Json(serde_json::json!({ "side": side, "turn": turn })))
}
#[derive(serde::Serialize)]
struct Oops { why: u8 }
"#,
    )]);
    let send = op(&found, "POST", "/reels/{side}/{turn}");
    assert_eq!(fields(&found, send), ["label", "tape"]);
    let told = send
        .replies
        .iter()
        .find(|r| r.status == Some(200))
        .unwrap()
        .schema
        .clone()
        .unwrap();
    assert_eq!(told["properties"]["side"]["type"], "string");
    assert_eq!(told["properties"]["turn"]["type"], "integer");
    let refused: Vec<_> = send
        .replies
        .iter()
        .filter(|r| r.status == Some(400))
        .map(|r| r.mime.as_deref().unwrap())
        .collect();
    assert_eq!(refused, ["application/json", "text/plain"]);
}

#[test]
fn hosts_choose_the_route() {
    let found = read(&[
        (
            "a/src/main.rs",
            r#"
use actix_web::{guard, web, App, HttpServer, HttpResponse};
fn main() {
    HttpServer::new(|| App::new()
        .service(web::scope("/").guard(guard::Host("shop.reef.example")).route("", web::get().to(shop)))
        .route("/", web::route().guard(guard::All(guard::Get()).and(guard::Host("reef.example"))).to(shop))
        .route("/", web::get().to(shop)));
}
async fn shop() -> HttpResponse { HttpResponse::Ok().finish() }
"#,
        ),
        (
            "b/src/main.rs",
            r#"
use poem::{get, handler, Route, RouteDomain, Server};
#[handler] fn tide() -> String { "x".into() }
async fn main() {
    let app = RouteDomain::new().at("tide.example", Route::new().at("/now", get(tide))).at("+.example", get(tide));
    Server::new(listener).run(app).await;
}
"#,
        ),
        (
            "c/src/main.rs",
            r#"
use warp::Filter;
async fn main() {
    let kelp = warp::host::exact("kelp.example").and(warp::path!("beds" / u32)).and(warp::get()).map(|id| format!("{id}"));
    warp::serve(kelp).run(([0, 0, 0, 0], 80)).await;
}
"#,
        ),
        (
            "d/src/main.rs",
            r#"
use salvo::prelude::*;
#[handler] async fn urchin() -> &'static str { "x" }
async fn main() {
    let router = Router::new().push(Router::with_filter(filters::host("urchin.example")).path("spines").get(urchin));
    Server::new(acceptor).serve(router).await;
}
"#,
        ),
    ]);
    let mut all: Vec<String> = found
        .ops
        .iter()
        .map(|o| {
            format!(
                "{} {}{}",
                o.method,
                o.host.as_deref().unwrap_or("*"),
                o.path
            )
        })
        .collect();
    all.sort();
    assert_eq!(
        all,
        [
            "GET */",
            "GET +.example/",
            "GET kelp.example/beds/{id}",
            "GET reef.example/",
            "GET shop.reef.example/",
            "GET tide.example/now",
            "GET urchin.example/spines",
        ]
    );
    assert!(found.ops.iter().all(|o| matches!(o.auth, Auth::None)));
}

#[test]
fn tide_servers_with_a_state() {
    let found = read(&[
        (
            "src/main.rs",
            r#"
use tide::Server;
mod web;
pub struct Shop { repo: Repo }
async fn main() -> Result<(), std::io::Error> {
    let app = web::build(Shop { repo: Repo::new() });
    app.listen("0.0.0.0:80").await
}
"#,
        ),
        (
            "src/web.rs",
            r#"
use crate::Shop;
use tide::{Server, Request, Response};
pub fn build(shop: Shop) -> Server<Shop> {
    let mut app = Server::with_state(shop);
    app.at("/api").nest(inner);
    pens(&mut app);
    app
}
fn pens(app: &mut Server<Shop>) {
    app.at("/pens").get(|_| async { Ok("a") }).post(add);
}
async fn add(_: Request<Shop>) -> tide::Result { Ok(Response::new(201)) }
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /pens", "POST /pens"]);
}

#[test]
fn ntex_handlers_with_the_state_of_the_application() {
    let found = read(&[(
        "src/main.rs",
        r#"
use ntex::web;
pub fn setup(config: &mut web::ServiceConfig<Shop>) {
    config.service(web::scope("/{version}").configure(|c| pens(c)));
}
fn pens(config: &mut web::ServiceConfig<Shop>) {
    config.service(web::resource("/pens").guard(web::guard::Post()).to_with_state(add));
    config.service(web::resource("/pens").guard(web::guard::Get()).to_with_state(all));
}
async fn add(shop: &Shop, _: (), body: web::types::Json<Pen>) -> web::HttpResponse { web::HttpResponse::Created().finish() }
async fn all(shop: &Shop) -> web::HttpResponse { web::HttpResponse::Ok().finish() }
#[ntex::main]
async fn main() -> std::io::Result<()> {
    web::HttpServer::new(|| web::App::new().configure(setup)).bind("0.0.0.0:80")?.run().await
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        ["GET /{version}/pens", "POST /{version}/pens"]
    );
}

#[test]
fn a_function_of_a_file_is_not_the_one_of_a_module_in_it() {
    let found = read(&[
        (
            "src/main.rs",
            r#"
use axum::Router;
mod v1;
async fn main() {
    let app = Router::new().nest("/api", v1::router());
    axum::serve(listener, app).await.unwrap();
}
"#,
        ),
        (
            "src/v1/mod.rs",
            r#"
use axum::{Router, routing::get};
pub fn router() -> Router { Router::new().route("/pens", get(|| async { "a" })).merge(inner::router()) }
mod inner {
    pub fn router() -> Router { Router::new().route("/echo", get(|| async { "b" })) }
}
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /api/echo", "GET /api/pens"]);
}

#[test]
fn modules_for_tests_in_files_of_their_own() {
    let of = |rel: &str, text: &str| super::test_modules(rel, text);
    let text = "#[cfg(test)]\nmod tests;\n#[cfg(test)]\npub(crate) mod fakes;\nmod real;\n#[cfg(test)]\nmod here { }\n";
    assert_eq!(
        of("src/pens.rs", text),
        ["src/pens/tests", "src/pens/fakes"]
    );
    assert_eq!(
        of("src/pens/mod.rs", text),
        ["src/pens/tests", "src/pens/fakes"]
    );
    assert_eq!(of("lib.rs", text), ["tests", "fakes"]);
}

#[test]
fn code_that_costs_much_and_says_nothing_does_not_hide_the_routes() {
    // Each of these calls the next one three times.
    let mut text = String::from("use axum::{Router, routing::get};\n");
    for i in 0..24 {
        let next = i + 1;
        let line = format!(
            "fn step{i}(r: &Pool) {{ let x = Router::name(); step{next}(r); step{next}(r); step{next}(r); }}\n"
        );
        text.push_str(&line);
    }
    text.push_str("fn step24(r: &Pool) { let x = Router::name(); }\n");
    text.push_str(
        "async fn main() { step0(pool); let app = Router::new().route(\"/pens\", get(all)); }\n",
    );
    let found = read(&[("src/main.rs", &text)]);
    assert_eq!(routes(&found), ["GET /pens"]);
    assert!(!found.truncated);
}

#[test]
fn actix_modules_taken_in_whole() {
    let routes_rs = r#"
use actix_web::web::*;
use crate::pens::{all, one};
pub fn configure(cfg: &mut ServiceConfig) {
    cfg.service(scope("/pens").route("", get().to(all)).service(resource("/{id}").route(delete().to(one))));
}
"#;
    let found = read(&[
        ("src/main.rs", "use actix_web::{App, HttpServer}; mod routes; fn main() { HttpServer::new(|| App::new().configure(routes::configure)); }"),
        ("src/routes.rs", routes_rs),
        ("src/pens.rs", "pub async fn all() {} pub async fn one() {}"),
    ]);
    assert_eq!(routes(&found), ["DELETE /pens/{id}", "GET /pens"]);
}

#[test]
fn crates_in_folders_of_another_name() {
    let mut p = Program::default();
    add_file(
        &mut p,
        "libs/api/src/lib.rs",
        "pub const BASE: &str = \"/base\";",
    );
    add_file(
        &mut p,
        "src/main.rs",
        "use actix_web::{web, App, HttpServer}; async fn h() {}
         fn main() { HttpServer::new(|| App::new().service(web::scope(shop_api::BASE).route(\"/x\", web::get().to(h)))); }",
    );
    super::items::add_crate(
        &mut p,
        "libs/api/Cargo.toml",
        "[package]\nname = \"shop_api\"\n",
    );
    assert_eq!(routes(&read_program(&p)), ["GET /base/x"]);
}

#[test]
fn prefixes_on_modules_and_joined_lists() {
    let actix = r#"
use actix_web::{scope, web, App, HttpServer};
#[scope("/box")]
mod lids { #[actix_web::get("/lid")] pub async fn lid() {} }
fn main() { HttpServer::new(|| App::new().service(web::scope("/all").service(lids::lid))); }
"#;
    assert_eq!(
        routes(&read(&[("src/main.rs", actix)])),
        ["GET /all/box/lid"]
    );
    let rocket = r#"
#[macro_use] extern crate rocket;
#[get("/a")] fn a() {}
#[post("/b")] fn b() {}
#[put("/c")] fn c() {}
fn more() -> Vec<rocket::Route> { let mut all = routes![b]; all.append(&mut routes![c]); all }
#[launch] fn rocket() -> _ { rocket::build().mount("/x", [routes![a], more()].concat()) }
"#;
    assert_eq!(
        routes(&read(&[("src/main.rs", rocket)])),
        ["GET /x/a", "POST /x/b", "PUT /x/c"]
    );
}

#[test]
fn types_with_other_names_and_endpoints_left_out() {
    let state = "pub type Shop = axum::Router<State>;\npub struct State;\n";
    let main = r#"
use axum::routing::get;
use crate::state::Shop;
mod state;
fn pens() -> Shop { Shop::new().route("/pens", get(h)) }
async fn h() {}
fn main() { let app = Shop::default().nest("/api", pens()); axum::serve(l, app); }
"#;
    let found = read(&[("src/state.rs", state), ("src/main.rs", main)]);
    assert_eq!(routes(&found), ["GET /api/pens"]);
    let main = r#"
use dropshot::{endpoint, ApiDescription, HttpResponseOk, RequestContext};
#[endpoint { method = GET, path = "/pens" }]
async fn pens(r: RequestContext<()>) -> Result<HttpResponseOk<()>, HttpError> { todo!() }
#[endpoint { method = PUT, path = "/lost" }]
async fn lost(r: RequestContext<()>) -> Result<HttpResponseOk<()>, HttpError> { todo!() }
type Api = ApiDescription<Ctx>;
fn all(api: &mut Api) { api.register(pens).unwrap(); }
fn main() { let mut api = Api::new(); all(&mut api); }
"#;
    let found = read(&[("src/main.rs", main)]);
    assert_eq!(routes(&found), ["GET /pens"]);
    assert_eq!(found.needs_look.len(), 1);
    assert_eq!(found.needs_look[0].text, "PUT /lost");
}

#[test]
fn a_helper_that_chooses_by_method() {
    let main = r#"
use axum::{http::Method, routing::{get, post, put}, Router};
fn with(app: Router, verb: Method, path: &str) -> Router {
    match verb {
        Method::GET => app.route(path, get(show)),
        Method::POST => app.route(path, post(show)),
        _ => app.route(path, put(show)),
    }
}
async fn show() {}
fn main() {
    let app = with(Router::new(), Method::GET, "/pens");
    let app = with(app, Method::POST, "/caps");
    let app = with(app, Method::PUT, "/inks");
    axum::serve(listener, app);
}
"#;
    let found = read(&[("src/main.rs", main)]);
    assert_eq!(routes(&found), ["GET /pens", "POST /caps", "PUT /inks"]);
}
