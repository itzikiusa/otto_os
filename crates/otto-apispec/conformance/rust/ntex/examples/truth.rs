//! Ntex cannot list its routes with their methods. The list in truth/routes.tsv is written by hand; the
//! running application has to confirm it (tools/prove.py).
use ntex::web::{App, HttpServer};

#[ntex::main]
async fn main() -> std::io::Result<()> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || prove(port));
    HttpServer::new(async |_| App::new().configure(telegraph::routes)).workers(2).listen(listener, ntex::SharedCfg::default())?.run().await
}

fn prove(port: u16) {
    std::thread::sleep(std::time::Duration::from_millis(700));
    let base = format!("http://127.0.0.1:{port}");
    let run = |args: &[&str]| assert!(std::process::Command::new("python3").args(args).status().unwrap().success());
    std::fs::copy("truth/routes.tsv", "routes.tsv").unwrap();
    run(&["routes_to_truth.py", "routes.tsv", "truth.json", "Ntex", "4.13.4", "hand-written list, confirmed by the running application (Ntex has no listing): every route answers, all other methods are refused", "--base", &base, "--style", "brace"]);
    run(&[&std::env::var("PROVE").unwrap(), "truth.json", &base]);
    std::process::exit(0);
}
