use loco_rs::prelude::*;

async fn beds(Path((hut, no)): Path<(String, u32)>) -> Result<Response> {
    format::json(data!({ "hut": hut, "no": no }))
}

async fn close() -> Result<Response> {
    format::empty()
}

/// Verb methods of Routes, a prefix with a parameter.
pub fn routes() -> Routes {
    Routes::at("huts/{hut}").get("/beds/{no}", beds).delete("/", close)
}
