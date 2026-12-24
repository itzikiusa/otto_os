//! The conversation a running Claude process is in. A person can move it to
//! another one with Claude's own `/resume` or `/clear`, and the row keeps the id
//! it was started with. Claude writes a record per process,
//! `<config dir>/sessions/<pid>.json`, that names the current one.
//!
//! The format is Claude's own and undocumented: whatever is missing or looks
//! different says nothing, and Otto goes on with the id it has.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Claude writes the record some seconds after the process started, by its own
/// clock reading. An older one is of an earlier process with this pid.
const START_SLACK: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub(super) struct ClaudeRecord {
    /// Where the record can be, one file per config folder.
    files: Vec<PathBuf>,
    pid: u32,
    /// The start of the process.
    since: SystemTime,
}

impl ClaudeRecord {
    /// For the process `pid`. `projects`: the `<config dir>/projects` folders
    /// its session may write to.
    pub fn new<'a>(
        projects: impl Iterator<Item = &'a std::path::Path>,
        pid: u32,
        since: SystemTime,
    ) -> Self {
        let files = projects
            .filter_map(|p| Some(p.parent()?.join("sessions").join(format!("{pid}.json"))))
            .collect();
        Self { files, pid, since }
    }

    /// The id of the conversation the process is in now. Blocking.
    pub fn conversation(&self) -> Option<String> {
        self.files.iter().find_map(|file| {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
            let started = Duration::from_millis(record["startedAt"].as_u64()?);
            let own = record["pid"].as_u64() == Some(u64::from(self.pid))
                && SystemTime::UNIX_EPOCH + started + START_SLACK >= self.since;
            let id = record["sessionId"].as_str().filter(|id| !id.is_empty())?;
            own.then(|| id.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_names_the_conversation_of_its_own_process_only() {
        let config = tempfile::tempdir().unwrap();
        let projects = config.path().join("projects");
        std::fs::create_dir_all(config.path().join("sessions")).unwrap();
        let file = config.path().join("sessions/42.json");
        let since = SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_000_000);
        let record = ClaudeRecord::new([projects.as_path()].into_iter(), 42, since);
        assert_eq!(record.conversation(), None, "not written yet");
        let started = 1_790_000_003_000_u64;
        for (text, id) in [
            (
                format!(r#"{{"pid":42,"sessionId":"now","startedAt":{started}}}"#),
                Some("now"),
            ),
            // The pid was used before.
            (
                r#"{"pid":42,"sessionId":"old","startedAt":1789990000000}"#.into(),
                None,
            ),
            (
                format!(r#"{{"pid":7,"sessionId":"other","startedAt":{started}}}"#),
                None,
            ),
            // Another format, or a record that is half written.
            (format!(r#"{{"pid":42,"startedAt":{started}}}"#), None),
            (r#"{"pid":42,"sess"#.into(), None),
        ] {
            std::fs::write(&file, &text).unwrap();
            assert_eq!(record.conversation().as_deref(), id, "{text}");
        }
    }
}
