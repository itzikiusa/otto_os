#[async_std::main]
async fn main() -> tide::Result<()> {
    mooring::app()?.listen("127.0.0.1:8080").await?;
    Ok(())
}
