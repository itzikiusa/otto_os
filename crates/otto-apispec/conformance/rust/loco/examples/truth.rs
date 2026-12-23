//! Writes what "cargo loco routes" lists (boot::list_endpoints) and calls every route of the booted application.
use loco_rs::{app::Hooks, auth::jwt::JWT, boot::{StartMode, create_context, list_endpoints}, environment::Environment};
use trailhead::app::App;

#[tokio::main]
async fn main() {
    let environment = Environment::Development;
    let config = App::load_config(&environment).await.unwrap();
    let jwt = config.auth.as_ref().unwrap().jwt.as_ref().unwrap();
    let token = JWT::new(&jwt.secret).generate_token(3600, "ann".into(), Default::default()).unwrap();
    let ctx = create_context::<App>(&environment, config.clone()).await.unwrap();
    let mut rows = String::new();
    for route in list_endpoints::<App>(&ctx) {
        let kind = if route.uri.starts_with("/_") { "implicit" } else { "" };
        if route.actions.is_empty() {
            rows += &format!("ANY\t{}\t\n", route.uri); // axum::routing::any
        }
        for method in &route.actions {
            rows += &format!("{method}\t{}\t{kind}\n", route.uri.replace("{*path}", "{path...}"));
        }
    }
    rows += "GET\t/assets/**\timplicit\n"; // the static middleware of config/development.yaml
    std::fs::write("routes.tsv", rows).unwrap();
    let boot = App::boot(StartMode::ServerOnly, &environment, config).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = boot.router.unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    tokio::task::spawn_blocking(move || call(port, &token)).await.unwrap();
}

fn call(port: u16, token: &str) {
    let ok = std::process::Command::new("python3")
        .args(["routes_to_truth.py", "routes.tsv", "truth.json", "Loco", "1.4.0", "boot::list_endpoints of the application (what cargo loco routes prints); every route called", "--base", &format!("http://127.0.0.1:{port}")])
        .env("LOGIN", format!("Bearer {token}"))
        .status()
        .unwrap();
    std::process::exit(ok.code().unwrap());
}
