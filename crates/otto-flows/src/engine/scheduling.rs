//! Admission is about the resource a command shares. A verifier reading
//! evidence or running isolated unit tests must not queue behind a benchmark.
//! This classifies work only. Command attestation is independent of admission.
use crate::types::{CheckKind, ThreadFlowCheck};
use futures_util::{StreamExt, stream::FuturesUnordered};
use otto_core::Result;

/// Refill on any success. Stop claiming work at the first error or pause
/// and drain the already running siblings so their work stays recoverable.
pub(super) async fn run<F>(pending: impl Iterator<Item = F>, width: usize) -> Result<bool>
where
    F: Future<Output = Result<bool>>,
{
    run_while(pending, width, || std::future::ready(false)).await
}

/// [`run`], where a job may end with `false` because of something only it
/// waits for: the others are still claimed while the run `goes` on.
pub(super) async fn run_while<F, G>(
    mut pending: impl Iterator<Item = F>,
    width: usize,
    goes: impl Fn() -> G,
) -> Result<bool>
where
    F: Future<Output = Result<bool>>,
    G: Future<Output = bool>,
{
    let mut active = pending
        .by_ref()
        .take(width.max(1))
        .collect::<FuturesUnordered<_>>();
    let mut result = Ok(true);
    while let Some(settled) = active.next().await {
        match settled {
            Err(err) if result.is_ok() => result = Err(err),
            Ok(done) if result.is_ok() => {
                let well = done && matches!(result, Ok(true));
                result = Ok(well);
                if (well || goes().await)
                    && let Some(next) = pending.next()
                {
                    active.push(next);
                }
            }
            _ => {}
        }
    }
    result
}

pub(super) fn shared(check: &ThreadFlowCheck, isolated: bool) -> bool {
    if check.kind == CheckKind::Inspect {
        return false;
    }
    let raw = check.command.as_deref().unwrap_or_default().trim();
    let Some((argv, shared_target)) = super::review::resource_args(raw) else {
        // A UI capture or a private local API may not need a shell command.
        return !raw.is_empty() || !isolated || check.kind == CheckKind::Metric;
    };
    let program = argv[0].rsplit('/').next().unwrap_or_default();
    let args: Vec<_> = argv.iter().skip(1).map(String::as_str).collect();
    // A project-provided heavy.sh already owns command-level admission.
    // Do not hold a second, daemon-wide slot while that command waits.
    if program == "heavy.sh"
        || (matches!(program, "sh" | "bash" | "zsh")
            && args
                .iter()
                .find(|p| !p.starts_with('-'))
                .is_some_and(|p| p.rsplit('/').next() == Some("heavy.sh")))
    {
        return false;
    }
    // A replay may build the subject and runs the same workload timed by
    // its accompanying speedup check. Keep that pair in the same turn.
    if !isolated || check.kind == CheckKind::Metric || check.source == "record" {
        return true;
    }
    let has = |word: &str| args.contains(&word);
    match program {
        "cargo" => {
            has("bench")
                || has("--release")
                || has("--workspace")
                || has("--all")
                || has("--profile")
                || has("--target-dir")
                || shared_target
                || args
                    .iter()
                    .any(|a| a.starts_with("--profile=") || a.starts_with("--target-dir="))
                || (args
                    .iter()
                    .any(|a| matches!(*a, "test" | "build" | "nextest" | "clippy"))
                    && !has("-p")
                    && !has("--package")
                    && !args
                        .iter()
                        .any(|a| a.starts_with("--package=") || a.starts_with("-p")))
        }
        "go" => has("./...") || has("-bench") || args.iter().any(|a| a.starts_with("-bench=")),
        "npm" | "pnpm" | "yarn" | "bun" => args.iter().any(|a| {
            matches!(
                *a,
                "build" | "test:e2e" | "bench" | "test:all" | "--workspaces"
            )
        }),
        "make" => args.is_empty() || has("all") || has("test") || has("build"),
        "xcodebuild" | "gradle" | "gradlew" | "bench" | "benchmark" => true,
        _ => raw.contains("scripts/check.sh") || raw.contains("perf-guard.sh"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    #[tokio::test]
    async fn a_job_that_waits_stops_the_others_only_when_the_run_stops() {
        for (goes, claimed) in [(true, 3), (false, 1)] {
            let started = AtomicUsize::new(0);
            let jobs = [false, true, true].into_iter().map(|done| {
                let started = &started;
                async move {
                    started.fetch_add(1, SeqCst);
                    Ok(done)
                }
            });
            let all = run_while(jobs, 1, || std::future::ready(goes)).await;
            assert!(!all.unwrap());
            assert_eq!(started.load(SeqCst), claimed);
        }
    }
}
