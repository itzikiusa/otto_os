//! Writes the tree that Salvo's router prints, takes its OpenAPI document and calls every route.
use salvo::prelude::*;

fn main() {
    let router = herbarium::router();
    std::fs::write("router.txt", format!("{router:?}")).unwrap();
    eprintln!("{router:?}");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    runtime.spawn(async move {
        let acceptor = TcpListener::new(("127.0.0.1", port)).bind().await;
        Server::new(acceptor).serve(router).await;
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    let doc = ureq::get(format!("http://127.0.0.1:{port}/openapi.json")).call().unwrap().body_mut().read_to_string().unwrap();
    std::fs::write("openapi.json", doc).unwrap();
    assert!(std::process::Command::new("python3").arg("truth.py").status().unwrap().success());
    let ok = std::process::Command::new("python3")
        .args(["routes_to_truth.py", "routes.tsv", "truth.json", "Salvo", "1.3.0", "the route tree that the running router prints through Debug, plus its own OpenAPI document; every route called", "--base", &format!("http://127.0.0.1:{port}"), "--openapi", "openapi.json"])
        .status()
        .unwrap();
    std::process::exit(ok.code().unwrap());
}
