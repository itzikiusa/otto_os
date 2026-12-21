//! Run-local checks before dispatch, and bounded single-use recovery of verified IDs.
//! Nothing from the recovery store is written to the database or returned to a caller.
use super::*;
use sha2::{Digest, Sha256};

type Vars = serde_json::Map<String, Value>;
type Fingerprint = [u8; 32];

pub(super) fn extracts(step: &Value) -> impl Iterator<Item = &Value> {
    step.get("extract")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn scripted(request: &ApiRequest) -> bool {
    request.extras.as_ref().is_some_and(|extras| {
        ["/scripts/pre", "/scripts/post"].iter().any(|path| {
            extras
                .pointer(path)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        })
    })
}

pub(super) fn protection_start(steps: &[Value]) -> Option<usize> {
    steps
        .iter()
        .position(|step| extracts(step).any(|e| e["protected"] == true))
}

/// A protected response can echo its input in any later field. Conservatively
/// restrict the whole suffix (including derived extractions) to one origin.
/// No scripts, dynamic origins or redirects in that suffix.
pub(super) fn check_plan(
    steps: &[Value],
    requests: &[ApiRequest],
    initial: &Vars,
    dataset: &[Vars],
) -> EngineResult<()> {
    let protected = protection_start(steps);
    let produced: BTreeSet<_> = steps
        .iter()
        .flat_map(extracts)
        .filter_map(|e| e["var"].as_str())
        .collect();
    for (i, (step, request)) in steps.iter().zip(requests).enumerate() {
        if step
            .get("timeout_ms")
            .is_some_and(|m| !matches!(m.as_u64(), Some(1..=3_600_000)))
        {
            return Err(EngineError::Invalid(format!(
                "Step {} needs a timeout between 1 and 3,600,000 ms.",
                i + 1
            )));
        }
        if extracts(step).any(|e| e.get("protected").is_some_and(|p| !p.is_boolean())) {
            return Err(EngineError::Invalid(format!(
                "Step {} has an invalid protection setting.",
                i + 1
            )));
        }
        if protected.is_some_and(|start| i >= start) && scripted(request) {
            return Err(EngineError::Invalid(format!(
                "Step {} has a script. Remove scripts from the protected steps before running.",
                i + 1
            )));
        }
    }
    if produced.is_empty() {
        return Ok(());
    }
    for (row_idx, row) in dataset.iter().enumerate() {
        let mut vars = initial.clone();
        vars.extend(row.clone());
        for (i, (step, request)) in steps.iter().zip(requests).enumerate() {
            let mut exec = request_to_execute(request);
            if exec.body_mode == "graphql" {
                if let Some(text) = request
                    .extras
                    .as_ref()
                    .and_then(|e| e.get("graphql_variables"))
                    .and_then(Value::as_str)
                {
                    exec.body.push_str(text);
                }
            }
            for name in unresolved_placeholders(&exec, &vars) {
                if produced.contains(name.as_str()) {
                    return Err(EngineError::Invalid(format!(
                        "Row {}, step {} ({}) needs {{{{{name}}}}} before it is extracted. Move its source earlier or provide a value in this row or environment.",
                        row_idx+1, i+1, request.name
                    )));
                }
            }
            for name in extracts(step).filter_map(|e| e["var"].as_str()) {
                vars.insert(name.to_owned(), Value::Null);
            }
        }
    }
    Ok(())
}

pub(super) fn origin(request: &ApiRequest, vars: &Vars) -> Option<String> {
    // Check the authority without evaluating dynamic placeholders twice.
    let mut raw = request.url.clone();
    for _ in 0..3 {
        if !raw.contains("{{") {
            break;
        }
        if raw
            .split("{{")
            .skip(1)
            .any(|token| token.trim_start().starts_with('$'))
        {
            return None;
        }
        raw = substitute_once_cow(&raw, vars).into_owned();
    }
    if raw.contains("{{") {
        return None;
    }
    let url = reqwest::Url::parse(&raw).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization())
}

pub(super) fn hide_evidence(result: &mut ApiRunStepResult) {
    result.response_excerpt = None;
    if result.error.is_some() {
        result.error = Some("Protected request failed. Response details are hidden.".into());
    }
    if let Some(assertions) = result.assertions.as_array_mut() {
        for (index, assertion) in assertions.iter_mut().enumerate() {
            assertion["desc"] = json!(format!("Protected check {}", index + 1));
            assertion["actual"] = Value::Null;
        }
    }
}

/// Hash the exact definitions including request versions, inputs and actor.
/// The digest is transient too. Never materialize a second dataset as bytes.
pub(super) fn fingerprint(
    actor: &Id,
    automation: &ApiAutomation,
    requests: &[ApiRequest],
    env: Option<&ApiEnvironment>,
    vars: &Vars,
    dataset: &[Vars],
) -> EngineResult<Fingerprint> {
    struct Writer(Sha256);
    impl std::io::Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut digest = Writer(Sha256::new());
    serde_json::to_writer(
        &mut digest,
        &(actor, automation, requests, env, vars, dataset),
    )
    .map_err(db_error)?;
    Ok(digest.0.finalize().into())
}

/// Recovery can only copy plain, explicitly extracted identifier fields from a
/// fully verified prefix. Scripts, non-ID fields and protected runs are excluded.
pub(super) fn identifier_names(
    steps: &[Value],
    requests: &[ApiRequest],
    index: usize,
) -> Option<BTreeSet<String>> {
    if index == 0 || protection_start(steps).is_some() || requests.iter().any(scripted) {
        return None;
    }
    let mut names = BTreeSet::new();
    for e in steps[..index].iter().flat_map(extracts) {
        let path = e["path"].as_str()?.rsplit('.').next()?;
        let key = e["var"].as_str()?;
        if !(path.eq_ignore_ascii_case("id") || path.ends_with("_id") || path.ends_with("Id"))
            || key.is_empty()
            || key.len() > 128
        {
            return None;
        }
        names.insert(key.to_owned());
    }
    (!names.is_empty() && names.len() <= 16).then_some(names)
}

pub(super) struct Checkpoint {
    pub row: usize,
    pub index: usize,
    pub ids: Vars,
    created: Instant,
    fingerprint: Fingerprint,
}

impl Checkpoint {
    pub fn verified(
        row: usize,
        index: usize,
        names: &BTreeSet<String>,
        vars: &Vars,
        fingerprint: Fingerprint,
    ) -> Option<Self> {
        let mut ids = Vars::new();
        for name in names {
            let value = vars.get(name)?;
            match value {
                Value::Number(n) if n.is_i64() || n.is_u64() => {}
                Value::String(s)
                    if !s.is_empty()
                        && s.len() <= 128
                        && s.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)) => {}
                _ => return None,
            }
            ids.insert(name.clone(), value.clone());
        }
        Some(Self {
            row,
            index,
            ids,
            fingerprint,
            created: Instant::now(),
        })
    }
}

fn checkpoints() -> &'static StdMutex<HashMap<Id, Checkpoint>> {
    static CACHE: OnceLock<StdMutex<HashMap<Id, Checkpoint>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

const LIFETIME: Duration = Duration::from_secs(15 * 60);
pub(super) fn remember(id: Id, checkpoint: Checkpoint) {
    let mut cache = checkpoints().lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 256 {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, c)| c.created)
            .map(|(id, _)| id.clone())
        {
            cache.remove(&oldest);
        }
    }
    cache.insert(id.clone(), checkpoint);
    drop(cache);
    tokio::spawn(async move {
        tokio::time::sleep(LIFETIME).await;
        checkpoints()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    });
}

pub(super) fn take(id: &Id, fingerprint: Fingerprint) -> EngineResult<Checkpoint> {
    let mut cache = checkpoints().lock().unwrap_or_else(|e| e.into_inner());
    if cache
        .get(id)
        .is_some_and(|c| c.created.elapsed() < LIFETIME && c.fingerprint == fingerprint)
    {
        return Ok(cache.remove(id).expect("checked under lock"));
    }
    Err(EngineError::Invalid("Cannot resume. The checkpoint expired, was used, or the saved requests, automation, user, environment or dataset changed. No requests were sent.".into()))
}
