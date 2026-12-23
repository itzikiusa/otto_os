use ntex::web::{App, HttpServer};

#[ntex::main]
async fn main() -> std::io::Result<()> {
    HttpServer::new(async |_| App::new().configure(telegraph::routes)).bind("127.0.0.1:8080", ntex::SharedCfg::default())?.run().await
}
