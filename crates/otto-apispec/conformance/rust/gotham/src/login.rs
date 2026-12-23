use gotham::{
    handler::HandlerFuture,
    helpers::http::response::create_empty_response,
    hyper::{HeaderMap, StatusCode, header::WWW_AUTHENTICATE},
    middleware::Middleware,
    prelude::*,
    state::State,
};
use std::pin::Pin;

#[derive(Clone, NewMiddleware)]
pub struct Login;

impl Middleware for Login {
    fn call<Chain>(self, state: State, chain: Chain) -> Pin<Box<HandlerFuture>>
    where
        Chain: FnOnce(State) -> Pin<Box<HandlerFuture>> + Send + 'static,
    {
        if HeaderMap::borrow_from(&state).get("Authorization").is_some_and(|v| v == "Bearer letmein") {
            return chain(state);
        }
        let mut res = create_empty_response(&state, StatusCode::UNAUTHORIZED);
        res.headers_mut().insert(WWW_AUTHENTICATE, "Bearer".parse().unwrap());
        Box::pin(async move { Ok((state, res)) })
    }
}
