use actix_web::{Error, HttpResponse, body::{BoxBody, MessageBody}, dev::{ServiceRequest, ServiceResponse}, http::header, middleware::Next};

pub async fn needed<B: MessageBody + 'static>(req: ServiceRequest, next: Next<B>) -> Result<ServiceResponse<BoxBody>, Error> {
    if req.headers().get(header::AUTHORIZATION).is_some_and(|v| v == "Bearer letmein") {
        return Ok(next.call(req).await?.map_into_boxed_body());
    }
    let refused = HttpResponse::Unauthorized().insert_header((header::WWW_AUTHENTICATE, "Bearer")).finish();
    Ok(req.into_response(refused))
}
