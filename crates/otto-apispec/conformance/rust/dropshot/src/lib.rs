mod login;
mod sheds;
mod yard;

use dropshot::{ApiDescription, ApiEndpoint, ApiEndpointVersions, HttpError, HttpResponseUpdatedNoContent, RequestContext};
use http::Method;
use std::env;

pub fn api() -> ApiDescription<()> {
    // The sheds come from an API trait, everything else from functions.
    let mut api = sheds::shed_api_mod::api_description::<sheds::Sheds>().unwrap();
    api.register(yard::home).unwrap();
    api.register(yard::files).unwrap();
    api.register(yard::slip).unwrap();
    api.register(yard::rota).unwrap();
    api.register(yard::dismiss).unwrap();
    api.register(yard::probe).unwrap();
    api.register(yard::old).unwrap();
    api.register(yard::live).unwrap();
    for gate in ["east", "west"] {
        api.register(plain(&format!("gate_{gate}"), Method::GET, &format!("/gates/{gate}"))).unwrap();
    }
    api.register(plain("hook", Method::POST, &env::var("APP_HOOK_PATH").unwrap())).unwrap();
    api
}

fn plain(id: &str, method: Method, path: &str) -> ApiEndpoint<()> {
    ApiEndpoint::new(id.into(), done, method, "application/json", path, ApiEndpointVersions::All)
}

async fn done(_: RequestContext<()>) -> Result<HttpResponseUpdatedNoContent, HttpError> {
    Ok(HttpResponseUpdatedNoContent())
}
