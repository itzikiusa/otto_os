//! The API client's pure REST helpers (curl parsing, OpenAPI export, JSON
//! path, assertion evaluation) now live in [`otto_apiclient::rest`]; this
//! re-export keeps every `crate::api_helpers::…` path working
//! (architecture-1-07).

pub use otto_apiclient::rest::*;

/// Stream a stored Markdown report after checking its canonical location.
pub(crate) async fn markdown_report(
    root: &std::path::Path,
    relative: &str,
) -> crate::error::ApiResult<axum::response::Response> {
    use axum::response::IntoResponse;
    use otto_core::Error;
    let path = tokio::fs::canonicalize(root.join(relative))
        .await
        .map_err(|_| Error::NotFound("report file missing".into()))?;
    let root = tokio::fs::canonicalize(root)
        .await
        .map_err(|e| Error::Internal(format!("reports root: {e}")))?;
    if !path.starts_with(root) {
        return Err(Error::Forbidden("report path escapes the reports root".into()).into());
    }
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| Error::Internal(format!("open report: {e}")))?;
    let body = axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(file));
    Ok((
        [(
            axum::http::header::CONTENT_TYPE,
            "text/markdown; charset=utf-8",
        )],
        body,
    )
        .into_response())
}
