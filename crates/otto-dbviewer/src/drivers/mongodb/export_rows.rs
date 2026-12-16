//! Streamed MongoDB export header and row projection.

use super::*;

/// A sparse document can introduce a new key without getting wider. Count
/// matched fields while projecting, so the check adds no second key scan.
pub(super) fn export_row(
    doc: &Document,
    columns: &[String],
    json: bool,
    n: usize,
) -> Result<Vec<Value>> {
    let mut matched = 0;
    let row = columns
        .iter()
        .map(|c| match doc.get(c) {
            Some(value) => {
                matched += 1;
                if json {
                    bson_to_json_typed(value)
                } else {
                    bson_to_json(value)
                }
            }
            None => Value::Null,
        })
        .collect();
    if !json && matched != doc.len() {
        return Err(types::invalid(format!(
            "Document {} contains fields missing from the CSV/TSV header. Export as JSON or NDJSON to keep every field.",
            n + 1
        )));
    }
    Ok(row)
}

/// Documents a delimited Mongo export reads ahead to build its header.
pub(super) const EXPORT_HEADER_SAMPLE: usize = 200;

/// Column order for the streaming Mongo export: the union of the documents'
/// keys, `_id` first (when present), then each new key in first-seen order.
pub(super) fn doc_columns(docs: &[Document]) -> Vec<String> {
    let mut cols: Vec<String> = Vec::new();
    if docs.iter().any(|d| d.contains_key("_id")) {
        cols.push("_id".to_string());
    }
    for key in docs.iter().flat_map(Document::keys) {
        if !cols.contains(key) {
            cols.push(key.clone());
        }
    }
    cols
}
