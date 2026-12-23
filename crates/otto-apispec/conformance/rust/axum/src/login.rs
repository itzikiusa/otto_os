use axum::{
    extract::Request,
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

pub async fn require_token(request: Request, next: Next) -> Response {
    let ok = request.headers().get(header::AUTHORIZATION).is_some_and(|v| v == "Bearer letmein");
    if !ok {
        return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")]).into_response();
    }
    next.run(request).await
}

pub async fn trace_only(request: Request, next: Next) -> Response {
    next.run(request).await
}
