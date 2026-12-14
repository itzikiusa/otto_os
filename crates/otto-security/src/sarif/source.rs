//! Retain comparable document provenance without retaining remote addresses,
//! paths or raw revision identifiers. This is a claim by the file, never a
//! statement about the current checkout or the identity of its author.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Source {
    #[serde(skip_serializing_if = "Option::is_none")]
    repository_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision_sha256: Option<String>,
}

fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

fn valid_hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|c| c.is_ascii_hexdigit())
}

impl Source {
    pub(super) fn validated(value: Value) -> Option<Self> {
        let source: Self = serde_json::from_value(value).ok()?;
        if source.repository_sha256.is_none() && source.revision_sha256.is_none() {
            return None;
        }
        for field in [&source.repository_sha256, &source.revision_sha256]
            .into_iter()
            .flatten()
        {
            if !valid_hex(field, 64) || field.bytes().any(|b| b.is_ascii_uppercase()) {
                return None;
            }
        }
        Some(source)
    }

    fn from_run(run: &Value) -> Option<Self> {
        let stored = run.pointer("/properties/ottoReportedSource");
        let Some(raw) = run.get("versionControlProvenance") else {
            return Self::validated(stored?.clone());
        };
        let [item] = raw.as_array()?.as_slice() else {
            return None;
        };
        if stored.is_some() || item.get("mappedTo").is_some() {
            return None;
        }
        let repository_sha256 = item
            .get("repositoryUri")
            .and_then(Value::as_str)
            .filter(|v| {
                !v.is_empty()
                    && v.len() <= 4096
                    && v.trim() == *v
                    && !v.contains(['@', '?', '#', '%', '\\'])
                    && !v.chars().any(char::is_control)
            })
            .map(digest);
        let revision_sha256 = item
            .get("revisionId")
            .and_then(Value::as_str)
            .filter(|v| valid_hex(v, 40) || valid_hex(v, 64))
            .map(|v| digest(&v.to_ascii_lowercase()));
        (repository_sha256.is_some() || revision_sha256.is_some()).then_some(Self {
            repository_sha256,
            revision_sha256,
        })
    }

    // Otto coalesces results into one exported run. Never attribute the first
    // run's source to another run with a different or absent source.
    pub(super) fn from_document(document: &Value) -> Option<Self> {
        let mut runs = document.get("runs")?.as_array()?.iter();
        let first = Self::from_run(runs.next()?)?;
        runs.all(|run| Self::from_run(run).as_ref() == Some(&first))
            .then_some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(repo: &str, revision: &str) -> Value {
        json!({"versionControlProvenance":[{"repositoryUri":repo,"revisionId":revision}]})
    }

    #[test]
    fn only_unambiguous_sources_survive_coalescing() {
        let first = run("lint-fixture", &"A".repeat(40));
        let same = run("lint-fixture", &"a".repeat(40));
        let source = Source::from_document(&json!({"runs":[first, same]})).unwrap();
        assert_eq!(source.revision_sha256, Some(digest(&"a".repeat(40))));
        assert_eq!(source.repository_sha256, Some(digest("lint-fixture")));
        for other in [
            json!({}),
            run("different", &"a".repeat(40)),
            run("lint-fixture", &"b".repeat(40)),
        ] {
            assert!(Source::from_document(&json!({"runs":[first,other]})).is_none());
        }
        let mut mapped = first;
        mapped["versionControlProvenance"][0]["mappedTo"] = json!({"uri":"src/"});
        assert!(Source::from_run(&mapped).is_none());
    }

    #[test]
    fn no_raw_address_or_arbitrary_property_is_forwarded() {
        for address in [
            "https://example.invalid/repo?ref=private",
            "https://user@example.invalid/repo",
            "file:///a%20b",
        ] {
            let item = Source::from_run(&run(address, &"f".repeat(64))).unwrap();
            assert!(item.repository_sha256.is_none());
            assert_eq!(item.revision_sha256, Some(digest(&"f".repeat(64))));
        }
        assert!(Source::from_run(&run("", "short")).is_none());
        assert!(Source::validated(json!({"revisionSha256":"not a digest"})).is_none());
        assert!(
            Source::validated(json!({"revisionSha256":"0".repeat(64),"label":"private"})).is_none()
        );
    }
}
