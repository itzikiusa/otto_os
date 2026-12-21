//! Reaching a running step from the run page: the live step threads a
//! person's message can join (`POST …/nodes/{node_id}/steer`), the answer to
//! a step's question by attention id, and the steps' typical times.
//!
//! The registry is process memory: `step_thread::run` opens an entry when an
//! agent step starts, names its thread once the runtime made it, and closes
//! it when the step ends. The steer route reads it, so a step can be steered
//! exactly while it has a live thread; `run_overview` lists those steps in
//! `can_steer`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use otto_core::agent_runtime::{QuestionAnswer, QuestionKind, RuntimeQuestion};
use otto_core::workflows::HumanEntry;
use otto_core::Id;

/// Records a person's entry on the step (`StepNote::Human`).
pub type Notify = Arc<dyn Fn(HumanEntry) + Send + Sync>;

struct Live {
    token: u64,
    thread: Option<Id>,
    notify: Notify,
}

type Key = (Id, String);

fn reg() -> &'static Mutex<(u64, HashMap<Key, Live>)> {
    static R: OnceLock<Mutex<(u64, HashMap<Key, Live>)>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// A loop's inner step (`<loop>#<i>.<k>`) is reached as its loop.
fn key(run: &str, node: &str) -> Key {
    (
        run.to_string(),
        node.split('#').next().unwrap_or(node).to_string(),
    )
}

/// Closes the step's entry when dropped (the step ended, however).
#[must_use = "the entry closes when the guard drops"]
pub struct StepGuard {
    key: Key,
    token: u64,
}

impl Drop for StepGuard {
    fn drop(&mut self) {
        let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
        if r.1.get(&self.key).is_some_and(|l| l.token == self.token) {
            r.1.remove(&self.key);
        }
    }
}

/// An agent step starts (its thread not made yet).
pub fn open(run: &str, node: &str, notify: Notify) -> StepGuard {
    let key = key(run, node);
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    r.0 += 1;
    let token = r.0;
    r.1.insert(
        key.clone(),
        Live {
            token,
            thread: None,
            notify,
        },
    );
    StepGuard { key, token }
}

/// The step's thread exists (`StepEvent::Started`).
pub fn started(guard: &StepGuard, thread: &Id) {
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = r.1.get_mut(&guard.key).filter(|l| l.token == guard.token) {
        l.thread = Some(thread.clone());
    }
}

/// Where a message to a running step goes.
pub enum Route {
    /// Its live thread, and how to record the message on the step.
    Thread(Id, Notify),
    /// An agent step whose thread is not made yet.
    NotStarted,
    /// No live agent thread (a terminal-runner or non-agent step).
    None,
}

pub fn route(run: &str, node: &str) -> Route {
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    match r.1.get(&key(run, node)) {
        Some(Live {
            thread: Some(t),
            notify,
            ..
        }) => Route::Thread(t.clone(), notify.clone()),
        Some(_) => Route::NotStarted,
        None => Route::None,
    }
}

/// The step takes a message now (`RunOverview::can_steer`).
pub fn steerable(run: &str, node: &str) -> bool {
    matches!(route(run, node), Route::Thread(..))
}

/// The `steer` entry a delivered message leaves on the step.
pub fn steer_entry(text: &str, by: &str, delivered: &str) -> HumanEntry {
    HumanEntry {
        kind: "steer".into(),
        ask: None,
        text: otto_core::text::clip_bytes(text, 2048).to_string(),
        met: None,
        revision: None,
        iteration: None,
        by: by.to_string(),
        at: chrono::Utc::now(),
        request_id: None,
        delivered: Some(delivered.into()),
    }
}

/// A person's free-text answer as the request's structured answers: a text
/// question (or one that allows free text) takes it as is; a choice takes
/// the option whose value or label it names (case-insensitive). `Err`: the
/// words a person reads (answer it in the conversation).
pub fn answers_from_text(
    questions: &[RuntimeQuestion],
    text: &str,
) -> Result<Vec<QuestionAnswer>, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("the answer is empty".into());
    }
    if questions.len() > 1
        && !questions
            .iter()
            .all(|q| q.allow_free_text || q.kind == QuestionKind::Text)
    {
        return Err("this request asks several questions — answer it in the conversation".into());
    }
    questions
        .iter()
        .map(|q| {
            let option = q
                .options
                .iter()
                .find(|o| o.value.eq_ignore_ascii_case(t) || o.label.eq_ignore_ascii_case(t));
            match (q.kind, option) {
                (QuestionKind::Single, Some(o)) => Ok(QuestionAnswer::Single {
                    question_id: q.id.clone(),
                    value: o.value.clone(),
                }),
                (QuestionKind::Multi, Some(o)) => Ok(QuestionAnswer::Multi {
                    question_id: q.id.clone(),
                    values: vec![o.value.clone()],
                }),
                _ if q.kind == QuestionKind::Text || q.allow_free_text => {
                    Ok(QuestionAnswer::Text {
                        question_id: q.id.clone(),
                        text: t.to_string(),
                    })
                }
                _ => {
                    let names: Vec<&str> = q.options.iter().map(|o| o.label.as_str()).collect();
                    Err(format!("choose one of: {}", names.join(", ")))
                }
            }
        })
        .collect()
}

/// The text of structured answers, as a repeated answer is compared.
pub fn answer_text(answers: &[QuestionAnswer]) -> String {
    let parts: Vec<String> = answers
        .iter()
        .map(|a| match a {
            QuestionAnswer::Text { text, .. } => text.trim().to_string(),
            other => other.values().join(", "),
        })
        .collect();
    parts.join("\n")
}

/// Whether a recorded answer is `answer`: the runtime keeps a structured
/// answer as `<question>: <answer>` lines, a free one as the text. An empty
/// record is no answer at all, so it never matches (a closed question's
/// empty record must not read as "already answered with this").
pub fn same_answer(recorded: &str, answer: &str) -> bool {
    let (r, a) = (recorded.trim(), answer.trim());
    if r.is_empty() {
        return false;
    }
    r == a
        || r.lines()
            .all(|l| l.trim() == a || l.trim_end().ends_with(&format!(": {a}")))
}

const TYPICAL_TTL: Duration = Duration::from_secs(300);

/// The workflow's typical run and step times, cached for 5 minutes (the
/// overview is recomputed on every step change). Empty when the read fails.
pub async fn typical(
    pool: &otto_state::DbPool,
    workflow_id: &str,
) -> Arc<otto_state::workflow_typical::Typical> {
    type Cache = Mutex<HashMap<String, (Instant, Arc<otto_state::workflow_typical::Typical>)>>;
    static C: OnceLock<Cache> = OnceLock::new();
    let cache = C.get_or_init(Default::default);
    if let Some((at, t)) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(workflow_id)
    {
        if at.elapsed() < TYPICAL_TTL {
            return t.clone();
        }
    }
    let t = Arc::new(
        otto_state::workflow_typical::typical(pool, workflow_id, 20)
            .await
            .unwrap_or_default(),
    );
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    if c.len() > 256 {
        c.clear();
    }
    c.insert(workflow_id.to_string(), (Instant::now(), t.clone()));
    t
}

/// Fill the overview's typical times (run and per step).
pub async fn fill_typical(
    pool: &otto_state::DbPool,
    workflow_id: &str,
    ov: &mut otto_core::workflows::RunOverview,
) {
    let t = typical(pool, workflow_id).await;
    ov.typical_ms = ov.typical_ms.or(t.run_ms);
    ov.steps_typical_ms = t.steps.clone().into_iter().collect::<BTreeMap<_, _>>();
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::agent_runtime::QuestionOption;

    fn q(kind: QuestionKind, free: bool) -> RuntimeQuestion {
        RuntimeQuestion {
            id: "q".into(),
            header: "Q".into(),
            prompt: "Which?".into(),
            kind,
            required: true,
            allow_empty: false,
            allow_free_text: free,
            options: vec![QuestionOption {
                value: "pg".into(),
                label: "Postgres".into(),
                description: None,
            }],
            open_url: None,
        }
    }

    #[test]
    fn a_free_text_answer_maps_onto_the_question() {
        let a = answers_from_text(&[q(QuestionKind::Single, false)], "postgres").unwrap();
        assert_eq!(answer_text(&a), "pg");
        assert!(answers_from_text(&[q(QuestionKind::Single, false)], "mysql").is_err());
        let a = answers_from_text(&[q(QuestionKind::Text, false)], " main ").unwrap();
        assert_eq!(answer_text(&a), "main");
        assert!(answers_from_text(&[q(QuestionKind::Text, false)], " ").is_err());
        assert!(same_answer("Which branch?: main", "main"));
        assert!(!same_answer("Which branch?: main", "dev"));
        assert!(!same_answer("", "main"));
        assert!(!same_answer("  \n", "main"));
    }

    #[test]
    fn a_step_is_steerable_only_while_its_thread_lives() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let g = open(
            "r-reach",
            "a#1.0",
            Arc::new(move |e| s2.lock().unwrap().push(e)),
        );
        assert!(matches!(route("r-reach", "a"), Route::NotStarted));
        started(&g, &"t1".to_string());
        assert!(steerable("r-reach", "a"));
        if let Route::Thread(t, notify) = route("r-reach", "a") {
            assert_eq!(t, "t1");
            notify(steer_entry("hi", "Ann", "now"));
        }
        assert_eq!(seen.lock().unwrap()[0].delivered.as_deref(), Some("now"));
        drop(g);
        assert!(matches!(route("r-reach", "a"), Route::None));
    }
}
