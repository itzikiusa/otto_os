use std::sync::Arc;

use axum::{
    Json, Router,
    extract::State,
    routing::{MethodRouter, get},
};

#[derive(Default)]
pub struct Keepers {
    names: Vec<String>,
}

type Shared = Arc<Keepers>;

impl Keepers {
    pub fn into_router(self) -> Router {
        Router::new()
            .route("/", get(Self::list))
            .route("/{keeper}/shifts", shifts())
            .with_state(Arc::new(self))
    }

    async fn list(State(keepers): State<Shared>) -> Json<Vec<String>> {
        Json([keepers.names.as_slice(), &["Ada".to_string()]].concat())
    }
}

fn shifts() -> MethodRouter<Shared> {
    get(Keepers::list).post(Keepers::list)
}
