//! A prompt can fail during launch, attachment validation or driver input.
//! While admission holds the prompt lock, let the launcher see its requested
//! settings but defer durable changes and timeline notices until acceptance.
//! Dropping a cancelled admission also puts back the previous policy.
use super::*;
use otto_core::agent_runtime::RuntimeCapabilities;

struct Before {
    model: Option<String>,
    reported: bool,
    effort: Option<String>,
    access: RuntimeAccessMode,
    capabilities: RuntimeCapabilities,
    epoch: u64,
    switch: bool,
}

pub(in crate::runtime) struct Admission<'a> {
    inner: &'a Arc<Inner>,
    live: &'a Live,
    before: Option<Box<Before>>,
}

impl<'a> Admission<'a> {
    pub(in crate::runtime) fn new(inner: &'a Arc<Inner>, live: &'a Live) -> Self {
        Self {
            inner,
            live,
            before: None,
        }
    }

    pub(super) fn stage(&mut self, st: &mut State) {
        debug_assert!(!st.staging_selection);
        st.staging_selection = true;
        self.before = Some(Box::new(Before {
            model: st.session.model.clone(),
            reported: st.model_from_provider,
            effort: st.session.effort.clone(),
            access: st.session.access_mode,
            capabilities: st.session.capabilities.clone(),
            epoch: st.epoch,
            // The outer provider switch already installed a provisional
            // target. Always replace both of the previous provider's pins.
            switch: st.handoff.is_some(),
        }));
    }

    pub(in crate::runtime) fn commit(&mut self, st: &mut State) {
        let Some(old) = self.before.take() else {
            return;
        };
        st.staging_selection = false;
        let model = pinned(st).cloned();
        let prior = old.model.as_deref().filter(|_| !old.reported);
        if old.switch || model.as_deref() != prior {
            let _ = self.live.persist.send(PersistOp::Model(model.clone()));
            if !old.switch {
                note_change(self.inner, self.live, st, "Model", prior, model.as_deref());
            }
        }
        let effort = st.session.effort.clone();
        if old.switch || old.effort != effort {
            let _ = self.live.persist.send(PersistOp::Effort(effort.clone()));
            if !old.switch {
                note_change(
                    self.inner,
                    self.live,
                    st,
                    "Effort",
                    old.effort.as_deref(),
                    effort.as_deref(),
                );
            }
        }
        let access = st.session.access_mode;
        if old.access != access {
            let _ = self.live.persist.send(PersistOp::Access(access));
            note_change(
                self.inner,
                self.live,
                st,
                "Access",
                Some(old.access.as_str()),
                Some(access.as_str()),
            );
        }
    }
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        let Some(old) = self.before.take() else {
            return;
        };
        let mut st = self.live.lock();
        st.staging_selection = false;
        // A new child may already be running with the provisional policy.
        // Never reuse it after the admission that requested it failed.
        let replaced = st.epoch != old.epoch;
        if replaced && st.proc.is_some() {
            if st.turn.is_some() {
                finish_turn(
                    self.inner,
                    self.live,
                    &mut st,
                    TurnTerminalStatus::Interrupted,
                    None,
                    None,
                );
            }
            if drop_proc(
                self.inner,
                self.live,
                &mut st,
                self.inner.config.close_grace,
            ) {
                retire(self.inner, &st.session);
            }
        }
        st.session.model = old.model;
        st.model_from_provider = old.reported;
        st.session.effort = old.effort;
        st.session.access_mode = old.access;
        st.session.capabilities = old.capabilities;
        st.switch_from = None;
        st.pending_model_switch = None;
        // The outer fresh-context rollback restores the old provider and
        // native identity before publishing its own stopped snapshot.
        if !st.fresh_starting {
            let (status, error) = current_status(&st);
            let status = if st.proc.is_none() {
                ProviderSessionStatus::Stopped
            } else {
                status
            };
            set_session_status(self.inner, self.live, &mut st, status, error);
        }
    }
}
