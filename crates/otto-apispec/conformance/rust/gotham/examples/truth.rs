//! Gotham cannot list its routes. The list in truth/routes.tsv is written by hand; the running application
//! has to confirm it (tools/prove.py).
fn main() {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    std::thread::spawn(move || gotham::start(format!("127.0.0.1:{port}"), lightship::router()).unwrap());
    std::thread::sleep(std::time::Duration::from_millis(700));
    let base = format!("http://127.0.0.1:{port}");
    let run = |args: &[&str]| assert!(std::process::Command::new("python3").args(args).status().unwrap().success());
    std::fs::copy("truth/routes.tsv", "routes.tsv").unwrap();
    run(&["routes_to_truth.py", "routes.tsv", "truth.json", "Gotham", "0.8.1", "hand-written list, confirmed by the running application (Gotham has no listing): every route answers, all other methods are refused", "--base", &base, "--style", "colon"]);
    run(&[&std::env::var("PROVE").unwrap(), "truth.json", &base]);
    std::process::exit(0);
}
