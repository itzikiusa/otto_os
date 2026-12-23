#[tokio::main]
async fn main() {
    warp::serve(cooperage::routes()).run(([127, 0, 0, 1], 8080)).await;
}
