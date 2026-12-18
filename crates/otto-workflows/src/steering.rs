//! Steering notes for a running or held run (goal.md §2.4), ported from
//! otto-automation's `goal_loop_steering`: queued in
//! `<context dir>/steering.json` (atomic write + rename) by
//! `POST /workflow-runs/{id}/steer`, then claimed and acknowledged after the
//! next agent turn completes successfully.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};

/// Maximum characters of one note.
pub const MAX_NOTE_CHARS: usize = 4_000;
/// Maximum notes waiting for the next agent step.
pub const MAX_QUEUED: usize = 20;
const FILE: &str = "steering.json";

/// One queued note and who wrote it (display name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    pub by: String,
}

/// Serializes queue and take, so a note queued while a step takes the queue
/// is never lost.
static LOCK: Mutex<()> = Mutex::new(());
static CLAIMS: otto_core::keyed_lock::KeyedLocks<PathBuf> =
    otto_core::keyed_lock::KeyedLocks::new();

/// A trimmed note, or why it is refused.
pub fn validate(raw: &str) -> Result<String> {
    let note = raw.trim();
    if note.is_empty() {
        return Err(Error::Invalid("steering note cannot be empty".into()));
    }
    if note.chars().nth(MAX_NOTE_CHARS).is_some() {
        return Err(Error::Invalid(format!(
            "steering note exceeds {MAX_NOTE_CHARS} characters"
        )));
    }
    Ok(note.to_string())
}

/// The queued notes, oldest first, without taking them.
pub fn peek(dir: &Path) -> Vec<Note> {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Queue a note; returns the queue. Conflict when [`MAX_QUEUED`] are waiting.
pub fn queue(dir: &Path, raw: &str, by: &str) -> Result<Vec<Note>> {
    let text = validate(raw)?;
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut notes = peek(dir);
    if notes.len() >= MAX_QUEUED {
        return Err(Error::Conflict(format!(
            "at most {MAX_QUEUED} steering notes may wait for the next step"
        )));
    }
    notes.push(Note {
        text,
        by: by.to_string(),
    });
    write_queue(dir, &notes)?;
    Ok(notes)
}

fn write_queue(dir: &Path, notes: &[Note]) -> Result<()> {
    let bytes = serde_json::to_vec(notes).map_err(|e| Error::Internal(e.to_string()))?;
    let tmp = dir.join(format!("{FILE}.tmp.{}", otto_core::new_id()));
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, dir.join(FILE)))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            Error::Internal(format!("write steering notes: {e}"))
        })
}

pub struct Claim {
    dir: PathBuf,
    notes: Vec<Note>,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

/// Keep the on-disk queue intact until an agent has finished the turn.
pub fn claim(dir: &Path) -> Option<Claim> {
    let guard = CLAIMS.try_lock(dir)?;
    let notes = peek(dir);
    (!notes.is_empty()).then(|| Claim {
        dir: dir.into(),
        notes,
        _guard: guard,
    })
}

impl Claim {
    pub fn section(&self) -> String {
        section(&self.notes)
    }

    pub fn acknowledge(self) -> Result<Vec<otto_core::workflows::HumanEntry>> {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let notes = peek(&self.dir);
        let remaining = notes.strip_prefix(self.notes.as_slice()).ok_or_else(|| {
            Error::Conflict("steering queue changed while delivering notes".into())
        })?;
        write_queue(&self.dir, remaining)?;
        Ok(entries(&self.notes))
    }
}

/// Queue a note on a run that is going or held (`POST /workflow-runs/{id}/steer`);
/// returns the waiting notes' texts.
pub async fn queue_for_run(
    repo: &otto_state::WorkflowsRepo,
    data_dir: &Path,
    run_id: &otto_core::Id,
    raw: &str,
    by: &str,
) -> Result<Vec<String>> {
    let run = repo.get_run(run_id).await?;
    let live = matches!(
        run.status,
        otto_core::workflows::RunStatus::Pending | otto_core::workflows::RunStatus::Running
    );
    if !live
        && !run
            .hold
            .as_ref()
            .is_some_and(|h| h.is_effective(run.status))
    {
        return Err(Error::Conflict("the run has finished".into()));
    }
    let dir = crate::context::RunContextFiles::create(data_dir, run_id).dir_str();
    let dir = dir.ok_or_else(|| Error::Internal("no context directory".into()))?;
    Ok(queue(Path::new(&dir), raw, by)?
        .into_iter()
        .map(|n| n.text)
        .collect())
}

fn entries(notes: &[Note]) -> Vec<otto_core::workflows::HumanEntry> {
    notes
        .iter()
        .map(|n| otto_core::workflows::HumanEntry {
            kind: "steer".into(),
            ask: None,
            text: otto_core::text::clip_bytes(&n.text, 2048).to_string(),
            met: None,
            revision: None,
            iteration: None,
            by: n.by.clone(),
            at: chrono::Utc::now(),
        })
        .collect()
}

/// The `[steering]` prompt section ("" for no notes).
pub fn section(notes: &[Note]) -> String {
    if notes.is_empty() {
        return String::new();
    }
    let mut names: Vec<&str> = Vec::new();
    for n in notes {
        if !names.contains(&n.by.as_str()) {
            names.push(&n.by);
        }
    }
    let mut out = format!(
        "\n\n[steering]\nNotes from {} while this run was going (newest last):\n",
        names.join(", ")
    );
    for (i, n) in notes.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", i + 1, n.text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_queue_in_order_and_the_next_step_takes_them_once() {
        let dir = tempfile::tempdir().unwrap();
        assert!(queue(dir.path(), "   ", "Ann").is_err());
        queue(dir.path(), "  focus on the auth tests ", "Ann").unwrap();
        let q = queue(dir.path(), "skip the UI", "Ben").unwrap();
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].text, "focus on the auth tests");
        let first = claim(dir.path()).unwrap();
        assert!(claim(dir.path()).is_none());
        drop(first);
        assert_eq!(peek(dir.path()), q);
        let second = claim(dir.path()).unwrap();
        let s = second.section();
        queue(dir.path(), "after the claim", "Ann").unwrap();
        assert_eq!(second.acknowledge().unwrap().len(), 2);
        assert_eq!(peek(dir.path())[0].text, "after the claim");
        assert!(s.contains("[steering]\nNotes from Ann, Ben while this run was going"));
        assert!(s.contains("1. focus on the auth tests\n2. skip the UI"));
        assert!(section(&[]).is_empty());
    }

    #[test]
    fn the_queue_and_a_note_are_capped() {
        let dir = tempfile::tempdir().unwrap();
        assert!(queue(dir.path(), &"x".repeat(MAX_NOTE_CHARS + 1), "Ann").is_err());
        for i in 0..MAX_QUEUED {
            queue(dir.path(), &format!("n{i}"), "Ann").unwrap();
        }
        let err = queue(dir.path(), "one more", "Ann").unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "{err}");
    }
}
