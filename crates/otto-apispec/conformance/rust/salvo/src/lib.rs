mod beds;

use salvo::{oapi::OpenApi, prelude::*, serve_static::StaticDir};
use std::env;

const API: &str = "api";

pub fn router() -> Router {
    let mut router = Router::new()
        .get(home)
        .push(Router::with_path(API).push(beds::router()).push(Router::with_path("ping").goal(any)))
        .push(
            Router::with_path("staff")
                .hoop(login)
                .push(Router::with_path("rota").get(rota))
                .push(Router::with_path("{name}").delete(done)),
        )
        .push(Router::with_path("probe").head(done).options(done))
        .push(Router::with_path("files/{**path}").get(files))
        .push(Router::with_path("plots/{row:num}/{side|[a-z]+}").get(plot))
        .push(Router::with_path("guarded").filter(salvo::routing::filters::post()).goal(done))
        .push(Router::with_path("assets/{*path}").get(StaticDir::new("static")))
        .push(Router::with_path(env::var("APP_HOOK_PATH").unwrap()).post(done));
    for gate in ["east", "west"] {
        router = router.push(Router::with_path(format!("gates/{gate}")).get(done));
    }
    let doc = OpenApi::new("herbarium", "1").merge_router(&router);
    router.push(doc.into_router("/openapi.json"))
}

#[handler]
async fn home() -> &'static str {
    "herbarium"
}

#[handler]
async fn any(req: &mut Request) -> String {
    req.method().to_string()
}

#[handler]
async fn done(res: &mut Response) {
    res.status_code(StatusCode::NO_CONTENT);
}

#[handler]
async fn rota() -> Json<Vec<&'static str>> {
    Json(vec!["Ann"])
}

#[handler]
async fn files(req: &mut Request) -> String {
    req.param("path").unwrap_or_default()
}

#[handler]
async fn plot(req: &mut Request) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "row": req.param::<u32>("row"), "side": req.param::<String>("side") }))
}

#[handler]
async fn login(req: &mut Request, res: &mut Response, ctrl: &mut FlowCtrl) {
    if req.header::<String>("Authorization").as_deref() != Some("Bearer letmein") {
        res.status_code(StatusCode::UNAUTHORIZED);
        res.add_header("WWW-Authenticate", "Bearer", true).unwrap();
        ctrl.skip_rest();
    }
}
