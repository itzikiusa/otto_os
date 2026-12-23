//! Axum has no route listing, but its router prints its path table and the methods of every route
//! through Debug. truth.py reads that text; every route is then called.
use std::{fs, process::Command};

fn main() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let app = lighthouse::app();
    fs::write("router.txt", format!("{app:?}")).unwrap();
    let port = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        port
    });
    let ok = Command::new("python3").args(["truth.py", &port.to_string()]).status().unwrap();
    std::process::exit(ok.code().unwrap());
}
