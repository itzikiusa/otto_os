//! Writes Rocket::routes() of the launched application and calls every route.
use rocket::{Config, fairing::AdHoc};

#[rocket::main]
async fn main() {
    let figment = Config::figment().merge(("port", 0)).merge(("address", "127.0.0.1")).merge(("log_level", "critical"));
    let app = lantern::app(figment).attach(AdHoc::on_liftoff("truth", |rocket| {
        Box::pin(async move {
            let rows: Vec<String> = rocket
                .routes()
                .map(|route| {
                    let files = route.name.as_deref().is_some_and(|n| n.starts_with("FileServer"));
                    // The query of a route comes apart: its names stand in the path form of routes_to_truth.py.
                    let query: Vec<String> = route.uri.query().map(|q| q.split('&').map(|p| {
                        let name = p.split('=').next().unwrap().trim_matches(['<', '>']);
                        format!("{name}={{{name}}}")
                    }).collect()).unwrap_or_default();
                    let path = if files { "/assets/**".to_string() } else { route.uri.path().replace("..>", "...}").replace('<', "{").replace('>', "}").replace("{_}", "*") };
                    format!("{}\t{path}{}{}\t{}\n", route.method, if query.is_empty() { "" } else { "?" }, query.join("&"), if files { "static" } else { "" })
                })
                .collect();
            std::fs::write("routes.tsv", rows.concat()).unwrap();
            let port = rocket.config().port;
            std::thread::spawn(move || {
    let ok = std::process::Command::new("python3")
        .args(["routes_to_truth.py", "routes.tsv", "truth.json", "Rocket", "0.5.4", "Rocket::routes() of the launched application; every route called", "--base", &format!("http://127.0.0.1:{port}")])
        .status()
        .unwrap();
    std::process::exit(ok.code().unwrap());
            });
        })
    }));
    app.launch().await.unwrap();
}
