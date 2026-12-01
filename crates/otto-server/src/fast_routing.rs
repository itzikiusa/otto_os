//! Type-erased Axum routing helpers for `otto-server`.
//!
//! Each `axum::routing::{get,post,...}(handler)` call normally instantiates a
//! distinct `HandlerService<H, T, ServerCtx>` wrapped in `MapIntoResponse`,
//! `MapFuture`, and `BoxCloneSyncService`. In `otto-server` (600+ handlers and
//! ~600 transitive crates with 250+ `tower_service::Service` impls), solving
//! `Service::{Error,Future,Response}` across ~1,850 distinct service types
//! accounts for ~50 s of single-threaded `rustc` trait-solver time.
//!
//! Erasing each handler once through [`ErasedHandler`] before handing it to
//! concrete non-generic `MethodRouter` builders collapses those ~1,850
//! `tower_service::Service` instantiations down to 6 (one per HTTP method)
//! while preserving 100% identical runtime extraction and response semantics.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::handler::Handler;
use axum::response::Response;
use axum::routing::MethodRouter;
use axum::Router;

use crate::state::ServerCtx;

type BoxedResponseFuture = Pin<Box<dyn Future<Output = Response> + Send>>;
type ErasedFn = dyn Fn(Request, ServerCtx) -> BoxedResponseFuture + Send + Sync;

#[derive(Clone)]
pub struct ErasedHandler(Arc<ErasedFn>);

impl ErasedHandler {
    #[inline]
    pub fn new<H, T>(handler: H) -> Self
    where
        H: Handler<T, ServerCtx>,
        T: 'static,
    {
        Self(Arc::new(move |req, state| {
            Box::pin(handler.clone().call(req, state))
        }))
    }
}

async fn invoke(ep: ErasedHandler, state: ServerCtx, req: Request) -> Response {
    (ep.0)(req, state).await
}

fn get_inner(ep: ErasedHandler) -> MethodRouter<ServerCtx> {
    axum::routing::get(move |State(ctx): State<ServerCtx>, req: Request| invoke(ep, ctx, req))
}

fn post_inner(ep: ErasedHandler) -> MethodRouter<ServerCtx> {
    axum::routing::post(move |State(ctx): State<ServerCtx>, req: Request| invoke(ep, ctx, req))
}

fn put_inner(ep: ErasedHandler) -> MethodRouter<ServerCtx> {
    axum::routing::put(move |State(ctx): State<ServerCtx>, req: Request| invoke(ep, ctx, req))
}

fn patch_inner(ep: ErasedHandler) -> MethodRouter<ServerCtx> {
    axum::routing::patch(move |State(ctx): State<ServerCtx>, req: Request| invoke(ep, ctx, req))
}

fn delete_inner(ep: ErasedHandler) -> MethodRouter<ServerCtx> {
    axum::routing::delete(move |State(ctx): State<ServerCtx>, req: Request| invoke(ep, ctx, req))
}

fn any_inner(ep: ErasedHandler) -> MethodRouter<ServerCtx> {
    axum::routing::any(move |State(ctx): State<ServerCtx>, req: Request| invoke(ep, ctx, req))
}

/// Drop-in wrapper over [`MethodRouter<ServerCtx>`] whose chained `.get` /
/// `.post` / `.put` / `.patch` / `.delete` methods all route through the 6
/// non-generic erased builders above.
pub struct FastMethodRouter(pub MethodRouter<ServerCtx>);

impl FastMethodRouter {
    pub fn get<H, T>(self, handler: H) -> Self
    where
        H: Handler<T, ServerCtx>,
        T: 'static,
    {
        Self(self.0.merge(get_inner(ErasedHandler::new(handler))))
    }

    pub fn post<H, T>(self, handler: H) -> Self
    where
        H: Handler<T, ServerCtx>,
        T: 'static,
    {
        Self(self.0.merge(post_inner(ErasedHandler::new(handler))))
    }

    pub fn put<H, T>(self, handler: H) -> Self
    where
        H: Handler<T, ServerCtx>,
        T: 'static,
    {
        Self(self.0.merge(put_inner(ErasedHandler::new(handler))))
    }

    pub fn patch<H, T>(self, handler: H) -> Self
    where
        H: Handler<T, ServerCtx>,
        T: 'static,
    {
        Self(self.0.merge(patch_inner(ErasedHandler::new(handler))))
    }

    pub fn delete<H, T>(self, handler: H) -> Self
    where
        H: Handler<T, ServerCtx>,
        T: 'static,
    {
        Self(self.0.merge(delete_inner(ErasedHandler::new(handler))))
    }

    pub fn layer_body_limit(self, limit: axum::extract::DefaultBodyLimit) -> Self {
        Self(self.0.layer(limit))
    }

    pub fn into_inner(self) -> MethodRouter<ServerCtx> {
        self.0
    }
}

impl From<FastMethodRouter> for MethodRouter<ServerCtx> {
    fn from(mr: FastMethodRouter) -> Self {
        mr.0
    }
}

pub fn get<H, T>(handler: H) -> FastMethodRouter
where
    H: Handler<T, ServerCtx>,
    T: 'static,
{
    FastMethodRouter(get_inner(ErasedHandler::new(handler)))
}

pub fn post<H, T>(handler: H) -> FastMethodRouter
where
    H: Handler<T, ServerCtx>,
    T: 'static,
{
    FastMethodRouter(post_inner(ErasedHandler::new(handler)))
}

pub fn put<H, T>(handler: H) -> FastMethodRouter
where
    H: Handler<T, ServerCtx>,
    T: 'static,
{
    FastMethodRouter(put_inner(ErasedHandler::new(handler)))
}

pub fn patch<H, T>(handler: H) -> FastMethodRouter
where
    H: Handler<T, ServerCtx>,
    T: 'static,
{
    FastMethodRouter(patch_inner(ErasedHandler::new(handler)))
}

pub fn delete<H, T>(handler: H) -> FastMethodRouter
where
    H: Handler<T, ServerCtx>,
    T: 'static,
{
    FastMethodRouter(delete_inner(ErasedHandler::new(handler)))
}

pub fn any<H, T>(handler: H) -> FastMethodRouter
where
    H: Handler<T, ServerCtx>,
    T: 'static,
{
    FastMethodRouter(any_inner(ErasedHandler::new(handler)))
}

/// Drop-in wrapper over [`Router<ServerCtx>`] accepting [`FastMethodRouter`]
/// (or plain [`MethodRouter<ServerCtx>`]) in `.route(...)`.
pub struct FastRouter(Router<ServerCtx>);

impl Default for FastRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl FastRouter {
    pub fn new() -> Self {
        Self(Router::new())
    }

    pub fn from_router(router: Router<ServerCtx>) -> Self {
        Self(router)
    }

    pub fn route(self, path: &str, method_router: impl Into<MethodRouter<ServerCtx>>) -> Self {
        Self(self.0.route(path, method_router.into()))
    }

    pub fn merge(self, other: impl Into<Router<ServerCtx>>) -> Self {
        Self(self.0.merge(other.into()))
    }

    pub fn with_state(self, state: ServerCtx) -> Router {
        self.0.with_state(state)
    }

    pub fn into_router(self) -> Router<ServerCtx> {
        self.0
    }
}

impl From<FastRouter> for Router<ServerCtx> {
    fn from(r: FastRouter) -> Self {
        r.0
    }
}
