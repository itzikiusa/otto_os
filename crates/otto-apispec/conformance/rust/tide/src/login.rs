use crate::Harbour;
use tide::{Middleware, Next, Request, Response, StatusCode};

pub struct Login;

#[tide::utils::async_trait]
impl Middleware<Harbour> for Login {
    async fn handle(&self, req: Request<Harbour>, next: Next<'_, Harbour>) -> tide::Result {
        let token = req.header("Authorization").map(|v| v.as_str());
        if token != Some("Bearer letmein") {
            return Ok(Response::builder(StatusCode::Unauthorized).header("WWW-Authenticate", "Bearer").build());
        }
        Ok(next.run(req).await)
    }
}
