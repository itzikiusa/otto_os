use rocket::{Request, http::Status, request::{FromRequest, Outcome}};

pub struct Keeper(pub String);

#[rocket::async_trait]
impl<'r> FromRequest<'r> for Keeper {
    type Error = ();

    async fn from_request(req: &'r Request<'_>) -> Outcome<Self, ()> {
        match req.headers().get_one("Authorization") {
            Some("Bearer letmein") => Outcome::Success(Keeper("Ann".into())),
            _ => Outcome::Error((Status::Unauthorized, ())),
        }
    }
}
