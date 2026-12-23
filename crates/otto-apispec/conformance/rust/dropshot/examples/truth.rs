//! Writes the endpoints that Dropshot's router holds and its OpenAPI document, and calls every one.
use dropshot::{ConfigDropshot, ConfigLogging, ConfigLoggingLevel, ServerBuilder};

#[tokio::main]
async fn main() {
    let doc = boatshed::api().openapi("boatshed", semver::Version::new(1, 0, 0)).json().unwrap();
    std::fs::write("openapi.json", doc.to_string()).unwrap();
    let router = boatshed::api().into_router();
    let rows: String = router
        .endpoints(None)
        .map(|(path, method, _)| {
            let kind = if path == "/live" { "websocket" } else { "" };
            format!("{method}\t{}\t{kind}\n", path.replace("{path:.*}", "{path...}"))
        })
        .collect();
    eprintln!("{rows}");
    std::fs::write("routes.tsv", rows).unwrap();
    let log = ConfigLogging::StderrTerminal { level: ConfigLoggingLevel::Critical }.to_logger("truth").unwrap();
    let config = ConfigDropshot { bind_address: "127.0.0.1:0".parse().unwrap(), ..Default::default() };
    let server = ServerBuilder::new(boatshed::api(), (), log).config(config).start().unwrap();
    let port = server.local_addr().port();
    tokio::task::spawn_blocking(move || call(port)).await.unwrap();
}

fn call(port: u16) {
    let ok = std::process::Command::new("python3")
        .args(["routes_to_truth.py", "routes.tsv", "truth.json", "Dropshot", "0.18.0", "the endpoints of the router of the application plus its own OpenAPI document; every route called", "--base", &format!("http://127.0.0.1:{port}"), "--openapi", "openapi.json"])
        .status()
        .unwrap();
    std::process::exit(ok.code().unwrap());
}
