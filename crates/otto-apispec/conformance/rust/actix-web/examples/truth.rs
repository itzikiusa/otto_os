//! Asks the running application for Actix Web's own report of its routes and calls every one.
use actix_web::{App, HttpServer, introspection::IntrospectionTree, web};
use serde_json::Value;

fn main() {
    let (send, port) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        actix_web::rt::System::new().block_on(async {
            let server = HttpServer::new(|| {
                App::new()
                    .route("/truth-report", web::get().to(|tree: web::Data<IntrospectionTree>| async move { tree.report_as_json() }))
                    .configure(boatyard::routes)
            })
            .workers(2)
            .bind(("127.0.0.1", 0))
            .unwrap();
            send.send(server.addrs()[0].port()).unwrap();
            server.run().await.unwrap();
        })
    });
    let port = port.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let report = ureq::get(format!("http://127.0.0.1:{port}/truth-report")).call().unwrap().body_mut().read_to_string().unwrap();
    std::fs::write("report.json", &report).unwrap();
    let report: Value = serde_json::from_str(&report).unwrap();
    let mut rows = String::new();
    for item in report.as_array().unwrap() {
        let path = item["full_path"].as_str().unwrap();
        if path == "/truth-report" {
            continue;
        }
        if path == "/assets" {
            rows += "GET\t/assets/**\tstatic\n"; // actix-files
            continue;
        }
        let methods = item["methods"].as_array().unwrap();
        if methods.is_empty() && item["resource_type"] == "resource" {
            rows += &format!("ANY\t{path}\t\n");
        }
        for method in methods {
            rows += &format!("{}\t{path}\t\n", method.as_str().unwrap());
        }
    }
    std::fs::write("routes.tsv", rows).unwrap();
    let ok = std::process::Command::new("python3")
        .args(["routes_to_truth.py", "routes.tsv", "truth.json", "Actix Web", "4.24.2", "the introspection report of the running application (feature experimental-introspection); every route called", "--base", &format!("http://127.0.0.1:{port}")])
        .status()
        .unwrap();
    std::process::exit(ok.code().unwrap());
}
