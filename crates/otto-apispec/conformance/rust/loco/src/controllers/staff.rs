use loco_rs::prelude::*;

async fn rota(auth: auth::JWT) -> Result<Response> {
    format::json(vec![auth.claims.pid])
}

async fn dismiss(_auth: auth::JWT, Path(_name): Path<String>) -> Result<Response> {
    format::empty()
}

pub fn routes() -> Routes {
    Routes::new().prefix("staff").add("/rota", get(rota)).add("/{name}", delete(dismiss))
}
