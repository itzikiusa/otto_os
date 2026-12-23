use async_trait::async_trait;
use dropshot::{ApiEndpointBodyContentType, ClientErrorStatusCode, ExtensionMode, ExtractorMetadata, HttpError, RequestContext, ServerContext, SharedExtractor};

pub struct Login;

#[async_trait]
impl SharedExtractor for Login {
    async fn from_request<C: ServerContext>(rqctx: &RequestContext<C>) -> Result<Self, HttpError> {
        match rqctx.request.headers().get("Authorization") {
            Some(token) if token == "Bearer letmein" => Ok(Login),
            _ => Err(HttpError::for_client_error(None, ClientErrorStatusCode::UNAUTHORIZED, "log in first".into())),
        }
    }

    fn metadata(_: ApiEndpointBodyContentType) -> ExtractorMetadata {
        ExtractorMetadata { extension_mode: ExtensionMode::None, parameters: vec![] }
    }
}
