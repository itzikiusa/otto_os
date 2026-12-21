//! Hard task caps. Every new attempt consumes its own reservation before
//! dispatch. A resumed turn uses the existing one. A crash or an ambiguous
//! outcome never refunds money a worker might already have spent.
use otto_core::agent_runtime::{SubThreadUse, TurnTokenUsage};
use otto_core::api::TaskBudget;
use otto_core::{Error, Result};
use otto_state::DbPool;

fn micros(amount: f64) -> Option<i64> {
    (amount.is_finite() && (0.0..=1_000_000_000.).contains(&amount))
        .then(|| (amount * 1_000_000.).round() as i64)
}

pub fn validate(config: TaskBudget) -> Result<()> {
    match (micros(config.cap_usd), micros(config.reserve_usd)) {
        (Some(cap), Some(hold)) if hold > 0 && hold <= cap => Ok(()),
        _ => Err(Error::Invalid(
            "Set a positive task cap and a positive step reservation no larger than the cap."
                .into(),
        )),
    }
}

fn database(error: sqlx::Error) -> Error {
    tracing::error!(%error, "task budget storage failed");
    Error::Internal("Task budget unavailable. Check local storage before resuming.".into())
}

pub struct Reservation {
    pool: DbPool,
    id: String,
}

impl Reservation {
    /// Serialize the balance check and debit with SQLite's immediate writer
    /// transaction. No provider calls, locks or analytics reads inside it.
    pub async fn acquire(
        pool: &DbPool,
        config: TaskBudget,
        workspace: &str,
        task: &str,
        model: Option<&str>,
        resume: Option<(&str, u32)>,
    ) -> Result<Self> {
        validate(config)?;
        let cap = micros(config.cap_usd).expect("validated");
        let hold = micros(config.reserve_usd).expect("validated");
        let mut tx = pool.begin().await.map_err(database)?;
        if let Some((thread, ordinal)) = resume {
            let id: Option<String> = sqlx::query_scalar(
                "SELECT id FROM task_budget_reservations
                 WHERE workspace_id = ? AND task_id = ? AND thread_id = ? AND start_ordinal = ?",
            )
            .bind(workspace)
            .bind(task)
            .bind(thread)
            .bind(ordinal)
            .fetch_optional(&mut *tx)
            .await
            .map_err(database)?;
            if let Some(id) = id {
                tx.commit().await.map_err(database)?;
                return Ok(Self {
                    pool: pool.clone(),
                    id,
                });
            }
        }
        if !model.is_some_and(crate::is_priced) {
            return Err(Error::Invalid(
                "Task budget paused. Select a model with a known price before starting this step."
                    .into(),
            ));
        }
        let (used, missing): (i64, i64) = sqlx::query_as(
            "SELECT COALESCE(SUM(COALESCE(paid_micros, held_micros)), 0), COALESCE(MAX(missing_price), 0)
             FROM task_budget_reservations WHERE workspace_id = ? AND task_id = ?",
        )
        .bind(workspace).bind(task)
        .fetch_one(&mut *tx).await.map_err(database)?;
        if missing != 0 {
            return Err(Error::Invalid("Task budget paused. A previous step has incomplete cost data and its reservation is still held.".into()));
        }
        if used > cap - hold {
            return Err(Error::Invalid(format!(
                "Task budget paused. Paid or reserved ${:.2} of ${:.2}. The next step needs ${:.2}.",
                used as f64 / 1_000_000., config.cap_usd, config.reserve_usd,
            )));
        }
        let id = otto_core::new_id();
        sqlx::query("INSERT INTO task_budget_reservations
            (id, workspace_id, task_id, held_micros, thread_id, start_ordinal) VALUES (?,?,?,?,?,?)")
            .bind(&id).bind(workspace).bind(task).bind(hold)
            .bind(resume.map(|(t, _)| t)).bind(resume.map(|(_, n)| n))
            .execute(&mut *tx).await.map_err(database)?;
        tx.commit().await.map_err(database)?;
        Ok(Self {
            pool: pool.clone(),
            id,
        })
    }

    pub async fn started(&self, thread: &str, ordinal: u32) -> Result<()> {
        sqlx::query(
            "UPDATE task_budget_reservations SET thread_id = ?, start_ordinal = ?
                    WHERE id = ? AND thread_id IS NULL",
        )
        .bind(thread)
        .bind(ordinal)
        .bind(&self.id)
        .execute(&self.pool)
        .await
        .map_err(database)?;
        Ok(())
    }

    /// A repeated settlement never debits twice. An initially unpriced
    /// result may be reconciled when a resumed step supplies its actual cost.
    pub async fn settle(&self, usd: Option<f64>) -> Result<()> {
        let paid = usd.and_then(micros);
        sqlx::query(
            "UPDATE task_budget_reservations SET paid_micros = ?, missing_price = ?
                     WHERE id = ? AND paid_micros IS NULL",
        )
        .bind(paid)
        .bind(paid.is_none())
        .bind(&self.id)
        .execute(&self.pool)
        .await
        .map_err(database)?;
        Ok(())
    }
}

/// The runner's usage includes the delegated totals. Subtract each child
/// before pricing its tokens at its own rate. Never add their totals twice.
pub fn task_cost(
    model: Option<&str>,
    usage: &TurnTokenUsage,
    sub_threads: &[SubThreadUse],
) -> Option<f64> {
    let mut parent = usage.clone();
    let mut reported = None;
    let mut children = 0.;
    for child in sub_threads {
        let u = &child.usage;
        children += step_cost(child.model.as_deref(), u)?;
        parent.input_tokens = parent.input_tokens.checked_sub(u.input_tokens)?;
        parent.output_tokens = parent.output_tokens.checked_sub(u.output_tokens)?;
        let subtract =
            |total: Option<u64>, n: Option<u64>| total.unwrap_or(0).checked_sub(n.unwrap_or(0));
        parent.cached_input_tokens =
            Some(subtract(parent.cached_input_tokens, u.cached_input_tokens)?);
        parent.cache_write_tokens =
            Some(subtract(parent.cache_write_tokens, u.cache_write_tokens)?);
        parent.reasoning_tokens = Some(subtract(parent.reasoning_tokens, u.reasoning_tokens)?);
        if let Some(child_cost) = u.cost_usd {
            *reported.get_or_insert(0.) += child_cost;
        }
    }
    if let Some(sum) = reported {
        // TurnTokenUsage::add includes just the reported components. If all
        // reported dollars came from children, price the parent by its tokens
        // instead of inferring that it was free.
        let rest = parent.cost_usd? - sum;
        if rest < 0. {
            return None;
        }
        parent.cost_usd = (rest > 0.).then_some(rest);
    }
    Some(children + step_cost(model, &parent)?)
}

/// Estimate only priced counts. Incomplete or absent packets carry no cost
/// unless the provider reported one explicitly (zero is a valid report).
fn step_cost(model: Option<&str>, usage: &TurnTokenUsage) -> Option<f64> {
    if let Some(cost) = usage.cost_usd {
        return micros(cost).map(|_| cost);
    }
    let model = model.filter(|m| crate::is_priced(m))?;
    if usage.unreported.is_some() || (usage.input_tokens == 0 && usage.output_tokens == 0) {
        return None;
    }
    let read = usage
        .cached_input_tokens
        .unwrap_or(0)
        .min(usage.input_tokens);
    let write = usage
        .cache_write_tokens
        .unwrap_or(0)
        .min(usage.input_tokens - read);
    Some(crate::estimate_cost(
        model,
        usage.input_tokens - read - write,
        usage
            .output_tokens
            .saturating_add(usage.reasoning_tokens.unwrap_or(0)),
        read,
        write,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: TaskBudget = TaskBudget {
        cap_usd: 10.,
        reserve_usd: 1.,
    };
    async fn reserve(db: &DbPool, task: &str) -> Result<Reservation> {
        Reservation::acquire(db, BUDGET, "ws", task, Some("sonnet"), None).await
    }

    #[tokio::test]
    async fn ten_workers_restart_and_reconcile_once() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("budget.db");
        {
            let db = otto_state::open(&file).await.unwrap();
            let result = futures_util::future::join_all((0..12).map(|_| reserve(&db, "a"))).await;
            assert_eq!(result.iter().filter(|r| r.is_ok()).count(), 10);
            let first = result.into_iter().flatten().next().unwrap();
            first.started("worker", 3).await.unwrap();
        }
        let db = otto_state::open(&file).await.unwrap();
        assert!(reserve(&db, "a").await.is_err());
        let resumed = Reservation::acquire(&db, BUDGET, "ws", "a", None, Some(("worker", 3)))
            .await
            .unwrap();
        resumed.settle(Some(0.)).await.unwrap();
        resumed.settle(Some(5.)).await.unwrap();
        let retry = reserve(&db, "a").await.unwrap();
        assert!(reserve(&db, "a").await.is_err());
        retry.settle(None).await.unwrap();
        assert!(reserve(&db, "a")
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("incomplete"));
        assert!(reserve(&db, "b").await.is_ok());
        assert!(
            Reservation::acquire(&db, BUDGET, "ws", "b", Some("unknown"), None)
                .await
                .is_err()
        );
    }

    #[test]
    fn delegated_costs_are_charged_once_even_for_mixed_reporting() {
        let own = TurnTokenUsage {
            input_tokens: 1000,
            ..Default::default()
        };
        let mut aggregate = own.clone();
        let mut children = Vec::new();
        for (i, price) in [Some(0.1), Some(0.2), None].into_iter().enumerate() {
            let usage = TurnTokenUsage {
                output_tokens: 200,
                cost_usd: price,
                ..Default::default()
            };
            aggregate.add(&usage);
            children.push(SubThreadUse {
                id: i.to_string(),
                provider: "claude".into(),
                model: Some("opus".into()),
                title: None,
                status: "completed".into(),
                usage,
            });
        }
        let expected = 0.3
            + step_cost(Some("opus"), &children[2].usage).unwrap()
            + step_cost(Some("sonnet"), &own).unwrap();
        assert!(
            (task_cost(Some("sonnet"), &aggregate, &children).unwrap() - expected).abs() < 1e-9
        );
        children[2].model = None;
        assert_eq!(task_cost(Some("sonnet"), &aggregate, &children), None);
    }

    #[test]
    fn explicit_zero_missing_and_cache_mix_are_distinct() {
        let mut usage = TurnTokenUsage::default();
        assert_eq!(step_cost(Some("sonnet"), &usage), None);
        usage.cost_usd = Some(0.);
        assert_eq!(step_cost(None, &usage), Some(0.));
        usage.cost_usd = None;
        usage.input_tokens = 1000;
        assert_eq!(step_cost(Some("unknown"), &usage), None);
        let regular = step_cost(Some("sonnet"), &usage).unwrap();
        usage.cached_input_tokens = Some(900);
        assert!(step_cost(Some("sonnet"), &usage).unwrap() < regular);
    }
}
