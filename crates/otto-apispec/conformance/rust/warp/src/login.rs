use std::convert::Infallible;
use warp::{Filter, Rejection, Reply, http::StatusCode, reject::Reject, reply};

#[derive(Debug)]
struct NoLogin;

impl Reject for NoLogin {}

pub fn with_login() -> impl Filter<Extract = (), Error = Rejection> + Clone {
    warp::header::optional::<String>("authorization")
        .and_then(|token: Option<String>| async move {
            if token.as_deref() == Some("Bearer letmein") { Ok(()) } else { Err(warp::reject::custom(NoLogin)) }
        })
        .untuple_one()
}

pub async fn refuse(err: Rejection) -> Result<impl Reply, Infallible> {
    let status = if err.find::<NoLogin>().is_some() {
        StatusCode::UNAUTHORIZED
    } else if err.find::<warp::body::BodyDeserializeError>().is_some() {
        StatusCode::BAD_REQUEST
    } else if err.find::<warp::reject::UnsupportedMediaType>().is_some() {
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    } else if err.is_not_found() {
        StatusCode::NOT_FOUND
    } else if err.find::<warp::reject::MethodNotAllowed>().is_some() {
        StatusCode::METHOD_NOT_ALLOWED
    } else {
        StatusCode::BAD_REQUEST
    };
    Ok(reply::with_header(status, "WWW-Authenticate", "Bearer"))
}
