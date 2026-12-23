//! What a fact collector may not read on MongoDB: [`crate::bounded`].

use mongodb::bson::{Bson, Document};

use super::{parse_command, split_statements};

/// Why `statement` is not for a fact collector.
pub(crate) fn withheld(statement: &str) -> Option<&'static str> {
    let statements = split_statements(statement);
    let [one] = statements.as_slice() else {
        return Some("it is not exactly one statement");
    };
    let Ok(parsed) = parse_command(one) else {
        return Some("Otto cannot parse it");
    };
    let pipeline = parsed.pipeline.unwrap_or_default();
    let others = system(&parsed.collection) || pipeline.iter().any(reads_system);
    others.then_some("it can show other people's queries or password hashes")
}

fn system(collection: &str) -> bool {
    collection.starts_with("system.")
}

/// Does a stage, at any depth, read a system collection or what runs now?
fn reads_system(stage: &Document) -> bool {
    fn inside(value: &Bson) -> bool {
        match value {
            Bson::Document(d) => reads_system(d),
            Bson::Array(a) => a.iter().any(inside),
            _ => false,
        }
    }
    stage.iter().any(|(key, value)| {
        let named = ["from", "coll", "$unionWith"].contains(&key.as_str());
        let running = [
            "$currentOp",
            "$listSessions",
            "$listLocalSessions",
            "$planCacheStats",
        ];
        running.contains(&key.as_str())
            || (named && value.as_str().is_some_and(system))
            || inside(value)
    })
}
