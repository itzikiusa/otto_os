//! agy `session/resume` replays no history. Read the native swarm board
//! once per process and native conversation, restore cards, and track live
//! members as background work. A `session/load` replay may already have
//! supplied cards for some members.

use otto_core::agent_runtime::RuntimeProvider;

use super::*;
use crate::acp::AcpDriver;

fn board_card(name: &str) -> TurnItem {
    item(
        format!("board:swarm:{name}"),
        TurnItemStatus::Running,
        Some(name.into()),
        TurnItemKind::Subagent {
            tool_name: "swarm".into(),
            description: Some(name.into()),
            subagent_type: Some("Swarm worker".into()),
            prompt: None,
            output: None,
            background: true,
            last_tool: None,
            tool_uses: 0,
        },
    )
}

/// Select the newest card for each member, including settled cards.
fn newest_cards<'a>(items: impl Iterator<Item = &'a TurnItem>) -> HashMap<&'a str, &'a TurnItem> {
    let mut known: HashMap<&str, &TurnItem> = HashMap::new();
    for i in items {
        if let TurnItemKind::Subagent {
            tool_name,
            description: Some(name),
            ..
        } = &i.kind
        {
            if tool_name == "swarm"
                && known
                    .get(name.as_str())
                    .is_none_or(|older| older.ordinal < i.ordinal)
            {
                known.insert(name, i);
            }
        }
    }
    known
}

pub(super) fn seed_cards(
    live: &Live,
    ctx: &LaunchContext,
    driver: &mut dyn StructuredDriver,
) -> Result<()> {
    if driver.provider() == RuntimeProvider::Agy && ctx.resume.is_some() {
        let cards = newest_cards(live.lock().proj.items.values())
            .into_iter()
            .map(|(name, card)| (name.to_string(), card.clone()))
            .collect();
        AcpDriver::seed_swarm_cards(driver, cards).map_err(|error| {
            Error::Internal(format!("could not seed resumed swarm cards: {error}"))
        })?;
    }
    Ok(())
}

fn reconcile_cards<'a>(
    items: impl Iterator<Item = &'a TurnItem>,
    members: &[(String, bool)],
) -> Vec<(String, TurnItem, bool)> {
    let known = newest_cards(items);
    members
        .iter()
        .map(|(name, killed)| {
            let existing = known.get(name.as_str()).copied();
            let mut card = existing.cloned().unwrap_or_else(|| board_card(name));
            let status = if *killed {
                TurnItemStatus::Interrupted
            } else {
                TurnItemStatus::Running
            };
            let changed = existing.is_none()
                || card.status != status
                || (!killed && !card.is_background_open());
            card.status = status;
            if let TurnItemKind::Subagent { background, .. } = &mut card.kind {
                *background = !killed;
            }
            if changed {
                let now = Utc::now();
                card.updated_at = now;
                card.completed_at = killed.then_some(now);
            }
            (name.clone(), card, changed)
        })
        .collect()
}

impl AgentRuntime {
    /// Reconcile agy's swarm board when the thread resumes.
    pub(super) async fn card_swarm_members(&self, live: &Arc<Live>) {
        if board_key(&live.lock()).is_none() {
            return;
        }
        let _spawn = live.spawn_lock.lock().await;
        let Some(brain) = crate::acp_sideband::default_agy_brain_dir() else {
            return;
        };
        let brain = PathBuf::from(brain);
        for _ in 0..3 {
            let (key, revision) = {
                let st = live.lock();
                let Some(key) = board_key(&st) else { return };
                let Some(proc) = st.proc.as_ref() else {
                    return;
                };
                let revision = AcpDriver::swarm_revision(proc.driver.as_ref());
                (key, revision)
            };
            let read_native = key.1.clone();
            let brain = brain.clone();
            let swarm = tokio::task::spawn_blocking(move || {
                crate::native_work::agy_swarm(&brain, &read_native, None)
            })
            .await;
            let mut st = live.lock();
            if board_key(&st).as_ref() != Some(&key) {
                return;
            }
            let Ok(swarm) = swarm else { return };
            let members: Vec<_> = swarm
                .into_iter()
                .flat_map(|s| s.members)
                .map(|m| (m.name, m.killed))
                .collect();
            let cards = reconcile_cards(st.proj.items.values(), &members);
            let board: Vec<_> = cards
                .iter()
                .map(|(name, card, _)| (name.clone(), card.clone()))
                .collect();
            let Some(proc) = st.proc.as_mut() else {
                return;
            };
            let driver = proc.driver.as_mut();
            let step = match AcpDriver::reconcile_swarm_board(driver, &board, revision) {
                Ok(Some(step)) => step,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(%error, "could not reconcile resumed agy swarm");
                    return;
                }
            };
            st.swarm_resume_key = Some(key);
            apply_board_update(&self.inner, live, &mut st, cards, step);
            return;
        }
    }
}

pub(super) fn apply_board_update(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    cards: Vec<(String, TurnItem, bool)>,
    step: DriverStep,
) {
    for (_, card, changed) in cards {
        if changed {
            upsert_item(inner, live, st, card);
        }
    }
    apply_step_with_activity(inner, live, st, step, true, true, false);
}

fn board_key(st: &State) -> Option<(u64, String)> {
    if st.session.provider != RuntimeProvider::Agy
        || !st.proj.session.as_ref().is_some_and(|p| {
            matches!(
                p.status,
                ProviderSessionStatus::Ready
                    | ProviderSessionStatus::Running
                    | ProviderSessionStatus::Waiting
            )
        })
    {
        return None;
    }
    let native = st.session.native_thread_id.as_ref()?;
    let epoch = st.proc.as_ref()?.epoch;
    if st
        .swarm_resume_key
        .as_ref()
        .is_some_and(|(e, id)| *e == epoch && id == native)
    {
        return None;
    }
    Some((epoch, native.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_reopens_an_existing_card_for_a_live_worker() {
        let mut card = board_card("worker");
        card.id = "previous:swarm:worker".into();
        card.status = TurnItemStatus::Interrupted;
        card.completed_at = Some(Utc::now());
        let cards = reconcile_cards([&card].into_iter(), &[("worker".into(), false)]);
        let (_, restored, changed) = &cards[0];
        assert!(*changed);
        assert_eq!(restored.id, card.id);
        assert!(restored.is_background_open());
        assert!(restored.completed_at.is_none());
    }

    #[test]
    fn only_members_without_a_card_get_one() {
        let card = crate::driver::item(
            "t1:swarm:echoer".into(),
            TurnItemStatus::Running,
            None,
            TurnItemKind::Subagent {
                tool_name: "swarm".into(),
                description: Some("echoer".into()),
                subagent_type: None,
                prompt: None,
                output: None,
                background: true,
                last_tool: None,
                tool_uses: 0,
            },
        );
        let made = reconcile_cards(
            [card].iter(),
            &[
                ("echoer".into(), false),
                ("old-1".into(), false),
                ("old-2".into(), true),
            ],
        );
        let names: Vec<(String, TurnItemStatus)> = made
            .iter()
            .filter(|(_, _, changed)| *changed)
            .map(|(_, i, _)| (i.id.to_string(), i.status))
            .collect();
        assert_eq!(
            names,
            [
                ("board:swarm:old-1".to_string(), TurnItemStatus::Running),
                ("board:swarm:old-2".to_string(), TurnItemStatus::Interrupted)
            ]
        );
        assert!(made[1].1.is_background_open());
    }
}
