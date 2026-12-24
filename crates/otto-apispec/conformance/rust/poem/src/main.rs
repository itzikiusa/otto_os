use poem::{Server, listener::TcpListener};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    Server::new(TcpListener::bind("127.0.0.1:8080")).run(weathervane::app()).await
}
