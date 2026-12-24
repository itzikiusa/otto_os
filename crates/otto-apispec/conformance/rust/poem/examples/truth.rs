//! Poem cannot list its routes. The list in truth/routes.tsv is written by hand; the running application
//! has to confirm it (tools/prove.py). The OpenAPI service brings its own document.
use poem::{Server, listener::{Acceptor, Listener, TcpListener}};

fn main() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let acceptor = runtime.block_on(TcpListener::bind("127.0.0.1:0").into_acceptor()).unwrap();
    let port = acceptor.local_addr()[0].as_socket_addr().unwrap().port();
    runtime.spawn(Server::new_with_acceptor(acceptor).run(weathervane::app()));
    let doc = ureq::get(format!("http://127.0.0.1:{port}/storm-api.json")).call().unwrap().body_mut().read_to_string().unwrap();
    std::fs::write("openapi.json", doc.replace("\"/storms", "\"/storm-api/storms").replace("\"/alarm", "\"/storm-api/alarm")).unwrap();
    std::fs::copy("truth/routes.tsv", "routes.tsv").unwrap();
    let ok = std::process::Command::new("python3")
        .args(["routes_to_truth.py", "routes.tsv", "truth.json", "Poem", "3.1.12", "hand-written list, confirmed by the running application (Poem has no listing): every route answers, all other methods are refused; the OpenAPI document of poem-openapi for its part", "--base", &format!("http://127.0.0.1:{port}"), "--style", "colon", "--openapi", "openapi.json"])
        .status()
        .unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let proof = std::process::Command::new("python3").args([&std::env::var("PROVE").unwrap(), "truth.json", &base]).status().unwrap();
    assert!(proof.success());
    std::process::exit(ok.code().unwrap());
}
