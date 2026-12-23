use dropshot::{Header, HttpError, HttpResponseCreated, HttpResponseDeleted, HttpResponseOk, MultipartBody, Path, Query, RequestContext, TypedBody};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const BASE_LIMIT: usize = 1024 * 1024;

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Shed {
    id: u64,
    name: String,
    #[serde(rename = "lot_no")]
    lot: u32,
    #[serde(default)]
    beams: Vec<Beam>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Beam {
    wood: String,
    length: f64,
}

#[derive(Deserialize, JsonSchema)]
pub struct Search {
    page: Option<u64>,
    name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub struct Trace {
    x_trace_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ShedId {
    id: u64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Rename {
    name: String,
}

#[derive(Serialize, JsonSchema)]
pub struct Stored {
    size: usize,
}

#[dropshot::api_description]
pub trait ShedApi {
    type Context;

    /// All sheds
    #[endpoint { method = GET, path = "/sheds" }]
    async fn list(rqctx: RequestContext<Self::Context>, search: Query<Search>, trace: Header<Trace>) -> Result<HttpResponseOk<Vec<Shed>>, HttpError>;

    #[endpoint { method = POST, path = "/sheds" }]
    async fn add(rqctx: RequestContext<Self::Context>, shed: TypedBody<Shed>) -> Result<HttpResponseCreated<Shed>, HttpError>;

    #[endpoint { method = GET, path = "/sheds/{id}" }]
    async fn show(rqctx: RequestContext<Self::Context>, path: Path<ShedId>) -> Result<HttpResponseOk<Shed>, HttpError>;

    #[endpoint { method = PUT, path = "/sheds/{id}" }]
    async fn replace(rqctx: RequestContext<Self::Context>, path: Path<ShedId>, shed: TypedBody<Shed>) -> Result<HttpResponseOk<Shed>, HttpError>;

    #[endpoint { method = PATCH, path = "/sheds/{id}/name", content_type = "application/x-www-form-urlencoded" }]
    async fn rename(rqctx: RequestContext<Self::Context>, path: Path<ShedId>, form: TypedBody<Rename>) -> Result<HttpResponseOk<Rename>, HttpError>;

    #[endpoint { method = DELETE, path = "/sheds/{id}" }]
    async fn remove(rqctx: RequestContext<Self::Context>, path: Path<ShedId>) -> Result<HttpResponseDeleted, HttpError>;

    #[endpoint { method = POST, path = "/sheds/{id}/photo", content_type = "multipart/form-data", request_body_max_bytes = BASE_LIMIT }]
    async fn photo(rqctx: RequestContext<Self::Context>, path: Path<ShedId>, form: MultipartBody) -> Result<HttpResponseOk<Stored>, HttpError>;
}

pub enum Sheds {}

impl ShedApi for Sheds {
    type Context = ();

    async fn list(_rqctx: RequestContext<()>, search: Query<Search>, trace: Header<Trace>) -> Result<HttpResponseOk<Vec<Shed>>, HttpError> {
        let search = search.into_inner();
        let name = search.name.unwrap_or("any".into()) + &trace.into_inner().x_trace_id.unwrap_or_default();
        Ok(HttpResponseOk(vec![sample(search.page.unwrap_or(1), &name)]))
    }

    async fn add(_rqctx: RequestContext<()>, shed: TypedBody<Shed>) -> Result<HttpResponseCreated<Shed>, HttpError> {
        Ok(HttpResponseCreated(shed.into_inner()))
    }

    async fn show(_rqctx: RequestContext<()>, path: Path<ShedId>) -> Result<HttpResponseOk<Shed>, HttpError> {
        let id = path.into_inner().id;
        if id == 0 {
            return Err(HttpError::for_not_found(None, "no such shed".into()));
        }
        Ok(HttpResponseOk(sample(id, "north")))
    }

    async fn replace(_rqctx: RequestContext<()>, _path: Path<ShedId>, shed: TypedBody<Shed>) -> Result<HttpResponseOk<Shed>, HttpError> {
        Ok(HttpResponseOk(shed.into_inner()))
    }

    async fn rename(_rqctx: RequestContext<()>, _path: Path<ShedId>, form: TypedBody<Rename>) -> Result<HttpResponseOk<Rename>, HttpError> {
        Ok(HttpResponseOk(form.into_inner()))
    }

    async fn remove(_rqctx: RequestContext<()>, _path: Path<ShedId>) -> Result<HttpResponseDeleted, HttpError> {
        Ok(HttpResponseDeleted())
    }

    async fn photo(_rqctx: RequestContext<()>, _path: Path<ShedId>, mut form: MultipartBody) -> Result<HttpResponseOk<Stored>, HttpError> {
        let bad = |_| HttpError::for_bad_request(None, "not a form".into());
        while let Some(field) = form.content.next_field().await.map_err(bad)? {
            if field.name() == Some("photo") {
                return Ok(HttpResponseOk(Stored { size: field.bytes().await.map_err(bad)?.len() }));
            }
        }
        Err(HttpError::for_bad_request(None, "no photo".into()))
    }
}

fn sample(id: u64, name: &str) -> Shed {
    Shed { id, name: name.into(), lot: 2, beams: vec![Beam { wood: "oak".into(), length: 7.5 }], note: Some("dry".into()) }
}
