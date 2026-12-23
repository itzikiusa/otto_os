//! Warp has no route list: its routes are filters. The list in truth/routes.tsv is written by hand; the
//! running application has to confirm it (tools/prove.py).
#[tokio::main]
async fn main() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(warp::serve(cooperage::routes()).incoming(listener).run());
    tokio::task::spawn_blocking(move || prove(port)).await.unwrap();
}

fn prove(port: u16) {
    let base = format!("http://127.0.0.1:{port}");
    let run = |args: &[&str]| assert!(std::process::Command::new("python3").args(args).status().unwrap().success());
    std::fs::copy("truth/routes.tsv", "routes.tsv").unwrap();
    run(&["routes_to_truth.py", "routes.tsv", "truth.json", "Warp", "0.4.4", "hand-written list, confirmed by the running application (Warp has no listing): every route answers, all other methods are refused", "--base", &base, "--style", "brace"]);
    run(&[&std::env::var("PROVE").unwrap(), "truth.json", &base]);
    std::process::exit(0);
}
