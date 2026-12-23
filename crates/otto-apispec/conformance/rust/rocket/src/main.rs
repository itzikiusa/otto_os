#[rocket::launch]
fn launch() -> _ {
    lantern::app(rocket::Config::figment())
}
