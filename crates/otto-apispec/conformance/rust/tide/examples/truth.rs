//! Tide cannot list its routes. The list in truth/routes.tsv is written by hand; the running application
//! has to confirm it (tools/prove.py).
use tide::listener::{Listener, ToListener};

#[async_std::main]
async fn main() {
    let mut listener = "127.0.0.1:0".to_listener().unwrap();
    listener.bind(mooring::app().unwrap()).await.unwrap();
    let port = listener.info()[0].connection().rsplit(':').next().unwrap().parse().unwrap();
    std::thread::spawn(move || prove(port));
    listener.accept().await.unwrap();
}

fn prove(port: u16) {
    let base = format!("http://127.0.0.1:{port}");
    let run = |args: &[&str]| assert!(std::process::Command::new("python3").args(args).status().unwrap().success());
    std::fs::copy("truth/routes.tsv", "routes.tsv").unwrap();
    run(&["routes_to_truth.py", "routes.tsv", "truth.json", "Tide", "0.16.0", "hand-written list, confirmed by the running application (Tide has no listing): every route answers, all other methods are refused", "--base", &base, "--style", "colon"]);
    run(&[&std::env::var("PROVE").unwrap(), "truth.json", &base]);
    std::process::exit(0);
}
