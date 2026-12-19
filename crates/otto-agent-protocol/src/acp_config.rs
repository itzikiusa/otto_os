//! ACP session options and the barrier between a selection and its prompt.
//! The model response can change both the available reasoning levels and
//! modes. Never send these requests in parallel, or dispatch work before a
//! mode change (in particular plan-only) is acknowledged.
use super::*;
use std::borrow::Cow;

/// Additional state remains optional when adopting an older holder.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Controls {
    model_id: Option<String>,
    effort_id: Option<String>,
    reported_model: Option<String>,
    // A subsequent mode change must not undo this turn's confirmed level.
    pub(super) queued_effort: Option<String>,
    // Candidate model tiers only apply once the model switch succeeds.
    inferred_efforts: Option<Vec<String>>,
    pub(super) builtin_context_target: bool,
    pub(super) workspace_background: Option<(String, String)>,
    pub(super) mode_target: Option<String>,
    opening: bool,
    opening_mode: Option<String>,
}

/// Both plain options and groups occur in real providers. The values are
/// opaque IDs, distinct from the localised names shown in provider clients.
fn values(option: &Value) -> Vec<String> {
    let mut values = Vec::new();
    let rows = option.get("options").and_then(Value::as_array);
    for row in rows.into_iter().flatten() {
        let group = row.get("options").and_then(Value::as_array);
        for entry in group.map_or(std::slice::from_ref(row), Vec::as_slice) {
            if let Some(v) = entry
                .get("value")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
            {
                if !values.iter().any(|old| old == v) {
                    values.push(v.to_string());
                }
            }
        }
    }
    values
}

#[derive(Default)]
struct Reported {
    model: Option<String>,
    mode: Option<String>,
    effort: Option<String>,
    has_effort_options: bool,
}

impl AcpDriver {
    pub(super) fn model_option(&self) -> Option<&str> {
        self.state
            .controls
            .model_id
            .as_deref()
            .or(self.flavor.model_config_id)
    }

    pub(super) fn effort_option(&self) -> Option<&str> {
        self.state
            .controls
            .effort_id
            .as_deref()
            .or(self.flavor.effort_config_id)
    }

    /// Category identifies the control, id identifies the wire request.
    /// Older CLIs omit category and some send only a changed control.
    fn read_options(&mut self, root: &Value) -> Reported {
        let mut reported = Reported::default();
        for c in root
            .get("configOptions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(id) = c
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if c.get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t != "select")
            {
                continue;
            }
            let category = c.get("category").and_then(Value::as_str);
            let current = c
                .get("currentValue")
                .and_then(Value::as_str)
                .filter(|v| !v.trim().is_empty())
                .map(str::to_string);
            if category == Some("thought_level") || self.effort_option() == Some(id) {
                self.state.controls.effort_id = Some(id.to_string());
                reported.effort = current;
                if c.get("options").is_some_and(Value::is_array) {
                    reported.has_effort_options = true;
                    self.state.effort_options =
                        values(c).into_iter().filter(|v| v != "default").collect();
                    self.state.effort_advertised = true;
                }
            } else if category == Some("model") || self.model_option() == Some(id) {
                self.state.controls.model_id = Some(id.to_string());
                reported.model = current;
            } else if category == Some("mode") || self.state.mode_config_id.as_deref() == Some(id) {
                let modes = values(c);
                // Muse can include an empty `mode` placeholder next to
                // usable legacy modes. Keep the advertised legacy wire.
                if !modes.is_empty() || self.state.mode_config_id.is_some() {
                    self.state.mode_config_id = Some(id.to_string());
                    reported.mode = current;
                    if c.get("options").is_some_and(Value::is_array) {
                        self.state.modes = modes;
                    }
                }
            }
        }
        reported
    }

    fn refresh_options(&mut self, step: &mut DriverStep, root: Option<&Value>) -> Reported {
        let Some(root) = root.filter(|r| r.get("configOptions").is_some()) else {
            return Reported::default();
        };
        let before = self.capabilities();
        let reported = self.read_options(root);
        if !self.state.controls.opening && before != self.capabilities() {
            step.push(DriverEvent::CapabilitiesChanged);
        }
        reported
    }

    pub(super) fn on_options_update(&mut self, step: &mut DriverStep, root: &Value) {
        if !matches!(self.state.phase, Phase::Ready) {
            return; // Historical settings replayed during session/load.
        }
        let reported = self.refresh_options(step, Some(root));
        if self.state.config_req.is_none() && !self.state.controls.opening {
            if let Some(m) = reported.model {
                self.state.controls.reported_model = Some(m.clone());
                if self.state.model.as_ref() != Some(&m) {
                    self.state.model = Some(m.clone());
                    step.push(DriverEvent::AgentSettings {
                        model: Some(m),
                        access: None,
                    });
                }
            }
        }
        if let Some(mode) = reported.mode {
            self.on_mode_update(step, &mode);
        }
    }

    pub(super) fn on_mode_update(&mut self, step: &mut DriverStep, mode: &str) {
        if self.state.phase == Phase::Ready
            && !self.state.controls.opening
            && self.state.mode_req.is_none()
        {
            self.record_mode(mode);
            self.follow_mode(step, mode);
        }
    }

    fn record_mode(&mut self, mode: &str) {
        self.state.plan_active = mode == "plan";
        if !self.state.plan_active {
            self.state.base_mode = Some(mode.to_owned());
        }
    }

    fn opening_mode(&self, current: Option<&str>) -> Option<String> {
        self.flavor
            .mode_id
            .and_then(|f| f(self.state.access))
            .filter(|want| current != Some(*want) && self.state.modes.iter().any(|m| m == want))
            .map(str::to_string)
    }

    /// An ACK can return the full session configuration. A different
    /// model or effort can put the session back in build mode, even when
    /// this turn started in plan. Reconcile before resuming the held prompt.
    fn mode_after_option(&mut self, step: &mut DriverStep, mode: Option<&str>) {
        let Some(mode) = mode else { return };
        if self.state.controls.opening {
            self.record_mode(mode);
            self.state.controls.opening_mode = self.opening_mode(Some(mode));
        } else {
            // Permission-backed modes must go through the same checks as
            // a session/update, including restoring a silently widened mode.
            self.on_mode_update(step, mode);
        }
    }

    /// Do not bounce between settings when applying one silently undoes
    /// another. The runtime retires the inconsistent session on Fatal.
    fn confirmed_controls_hold(&mut self, step: &mut DriverStep, reported: &Reported) -> bool {
        let mut changed = None;
        if let Some(model) = &reported.model {
            if self
                .state
                .controls
                .reported_model
                .as_ref()
                .is_some_and(|m| m != model)
            {
                self.state.model = Some(model.clone());
                changed = Some("model");
            }
            self.state.controls.reported_model = Some(model.clone());
        }
        if self
            .state
            .controls
            .queued_effort
            .as_ref()
            .zip(reported.effort.as_ref())
            .is_some_and(|(prior, actual)| prior != actual)
        {
            changed = Some("reasoning effort");
        }
        let Some(setting) = changed else { return true };
        self.state.controls.queued_effort = None;
        self.state.queued = None;
        self.state.turn_id = None;
        step.push(DriverEvent::Fatal(ProviderFailure {
            class: "configuration_changed".into(),
            message: format!("The agent changed the confirmed {setting} while applying the other settings. Check the selection and try again. No prompt was sent."),
            code: None,
            retryable: Some(true),
        }));
        false
    }

    /// Session creation or resume succeeded. The CLI's actual model is a
    /// reported default unless the user pinned one. A pin sent on the wire
    /// must be acknowledged before announcing readiness to the runtime.
    pub(super) fn configure_session(&mut self, step: &mut DriverStep, result: &Value) {
        self.state.available_models = result
            .pointer("/models/availableModels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| Some(m.get("modelId")?.as_str()?.to_string()))
            .collect();
        self.state.modes = result
            .pointer("/modes/availableModes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| Some(m.get("id")?.as_str()?.to_string()))
            .collect();
        let reported = self.read_options(result);
        let model = reported.model.or_else(|| {
            result
                .pointer("/models/currentModelId")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        let pinned = self.state.model.is_some();
        if !pinned {
            self.state.model = model.clone();
        }
        self.state.controls.reported_model = model;
        // Exact thought_level options belong to the active model and take
        // precedence over Antigravity's inferred model suffixes.
        if !reported.has_effort_options || self.state.model != self.state.controls.reported_model {
            if let Some(opts) = self
                .state
                .model
                .as_deref()
                .and_then(|m| self.efforts_for_model(m))
            {
                self.state.effort_options = opts;
            }
        }

        let mode = reported.mode.or_else(|| {
            result
                .pointer("/modes/currentModeId")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        self.state.plan_active = mode.as_deref() == Some("plan");
        self.state.base_mode = mode.clone().filter(|m| m != "plan").or_else(|| {
            self.state
                .modes
                .iter()
                .find(|m| matches!(m.as_str(), "build" | "default" | "normal"))
                .cloned()
        });
        self.state.controls.opening_mode = self.opening_mode(mode.as_deref());
        self.state.phase = Phase::Ready;
        self.state.controls.opening = true;
        if pinned && self.state.model != self.state.controls.reported_model {
            self.write_model_config(step);
        }
        self.continue_prompt(step);
    }

    /// A provider with no native plan support must never see a plan request
    /// as an ordinary instruction, even if it arrived before initialize.
    pub(super) fn validate_prompt(&self, req: &RuntimePromptReq) -> Result<(), DriverError> {
        let name = self.provider.as_str();
        if req.plan && !self.state.modes.iter().any(|m| m == "plan") {
            return Err(DriverError(format!("{name} has no plan mode")));
        }
        if !req.images.is_empty() && !self.state.images {
            return Err(DriverError(format!("{name} does not accept images")));
        }
        if !req.files.is_empty() && !self.state.embedded {
            return Err(DriverError(format!(
                "{name} does not accept file attachments"
            )));
        }
        Ok(())
    }

    fn waiting_for_reply(&self) -> bool {
        self.state.config_req.is_some()
            || self.state.mode_req.is_some()
            || self
                .state
                .pending_efforts
                .values()
                .any(|(turn, _)| self.state.turn_id.as_ref() == Some(turn))
    }

    fn continue_prompt(&mut self, step: &mut DriverStep) {
        if self.waiting_for_reply() {
            return;
        }
        if self.state.controls.opening {
            if let Some(mode) = self.state.controls.opening_mode.take() {
                let sid = self.state.session_id.clone().unwrap_or_default();
                self.set_mode(step, &sid, &mode);
                return;
            }
            self.state.controls.opening = false;
            step.push(DriverEvent::Ready {
                native_thread_id: self.state.session_id.clone(),
                model: self.state.model.clone(),
            });
            if self.state.queued.is_none() {
                self.state.sideband.ensure_idle_floor();
            }
        }
        if let Some((turn, req)) = self.state.queued.take() {
            self.prepare_prompt(step, turn, Cow::Owned(req));
        }
    }

    fn hold_prompt(&mut self, turn: String, req: Cow<'_, RuntimePromptReq>) {
        self.state.turn_id = Some(turn.clone());
        self.state.queued = Some((turn, req.into_owned()));
    }

    /// Borrow the common, unconfigured prompt. Retain attachments only
    /// while the provider is actually negotiating a control.
    pub(super) fn prepare_prompt(
        &mut self,
        step: &mut DriverStep,
        turn: String,
        mut req: Cow<'_, RuntimePromptReq>,
    ) {
        if self.state.phase != Phase::Ready || self.waiting_for_reply() {
            self.hold_prompt(turn, req);
            return;
        }
        let changed = req
            .model
            .as_ref()
            .is_some_and(|m| self.state.model.as_ref() != Some(m));
        if changed {
            self.state.controls.inferred_efforts =
                req.model.as_deref().and_then(|m| self.efforts_for_model(m));
            self.state.model = req.model.clone();
        }
        if changed || self.state.config_retry {
            self.state.config_retry = false;
            self.write_model_config(step);
            if self.state.config_req.is_some() {
                self.hold_prompt(turn, req);
                return;
            }
        }
        if let Err(DriverError(message)) = self.validate_prompt(&req) {
            self.state.turn_id = None;
            step.push(DriverEvent::Terminal {
                status: TurnTerminalStatus::Failed,
                failure: Some(ProviderFailure {
                    class: "unsupported_prompt".into(),
                    message,
                    code: None,
                    retryable: Some(false),
                }),
                reason: None,
            });
            return;
        }
        let sid = self.state.session_id.clone().unwrap_or_default();
        if let Some(raw) = req.effort.as_deref().filter(|e| !e.trim().is_empty()) {
            match self.resolve_effort(raw) {
                Ok(value) => {
                    if !raw.trim().eq_ignore_ascii_case(&value) {
                        step.push(DriverEvent::TurnItem(notice(
                            format!("{turn}:effort-adjusted"),
                            format!(
                                "{} offers {value} as the closest available effort to {raw}.",
                                provider_name(self.provider)
                            ),
                        )));
                    }
                    let (id, line) = self.request(
                        M_SET_CONFIG_OPTION,
                        json!({"sessionId":sid, "configId":self.effort_option(), "value":value}),
                    );
                    self.state.pending_efforts.insert(id, (turn.clone(), value));
                    req.to_mut().effort = None;
                    self.hold_prompt(turn, req);
                    step.write(line);
                    return;
                }
                Err(DriverError(why)) => {
                    step.push(DriverEvent::TurnItem(notice(
                        format!("{turn}:effort-dropped"),
                        format!(
                            "{why} — this turn runs at {}'s default effort.",
                            provider_name(self.provider)
                        ),
                    )));
                    req.to_mut().effort = None;
                }
            }
        }
        let access_changed = req.access_mode.is_some_and(|m| m != self.state.access);
        self.state.access = req.access_mode.unwrap_or(self.state.access);
        if req.plan && !self.state.plan_active {
            self.set_mode(step, &sid, "plan");
        } else if !req.plan && self.state.plan_active {
            let back = self
                .flavor
                .mode_id
                .and_then(|f| f(self.state.access))
                .map(str::to_string)
                .or_else(|| self.state.base_mode.clone());
            let Some(mode) = back else {
                self.fail_mode(step, "The provider did not offer a way to leave plan mode.");
                return;
            };
            self.set_mode(step, &sid, &mode);
        } else if access_changed && !req.plan {
            self.write_mode(step, &sid, self.state.access);
        }
        if self.state.mode_req.is_some() {
            self.hold_prompt(turn, req);
            return;
        }
        self.state.controls.queued_effort = None;
        self.dispatch_prompt(step, turn, &req);
    }

    pub(super) fn model_answer(
        &mut self,
        step: &mut DriverStep,
        result: Option<&Value>,
        error: Option<&Value>,
    ) {
        self.state.config_req = None;
        let reported = self.refresh_options(step, result);
        self.mode_after_option(step, reported.mode.as_deref());
        let mismatch = reported
            .model
            .as_ref()
            .is_some_and(|m| Some(m) != self.state.model.as_ref());
        if error.is_some() || mismatch {
            let refused = mismatch
                || error.and_then(|e| e.get("code")).and_then(Value::as_i64) == Some(-32602);
            let mut failure = error.map_or_else(
                || ProviderFailure {
                    class: "provider_error".into(),
                    code: None,
                    retryable: Some(false),
                    message: "The agent confirmed a different model.".into(),
                },
                |e| rpc_failure("provider_error", e),
            );
            failure.message = format!(
                "Could not apply the selected model. {} No prompt was sent.",
                failure.message
            );
            if refused {
                self.state.controls.inferred_efforts = None;
                self.state.model = reported
                    .model
                    .or_else(|| self.state.controls.reported_model.clone());
                self.state.controls.reported_model = self.state.model.clone();
                failure.code = Some(otto_core::agent_runtime::MODEL_SWITCH_REFUSED.into());
            }
            if self.state.controls.opening {
                step.push(DriverEvent::Fatal(failure));
                return;
            }
            self.state.config_retry = !refused;
            step.push(DriverEvent::Error(failure));
            if self.state.queued.take().is_some() {
                self.state.turn_id = None;
                step.push(DriverEvent::Terminal {
                    status: TurnTerminalStatus::Failed,
                    failure: None,
                    reason: None,
                });
            }
            return;
        }
        self.state.controls.reported_model = self.state.model.clone();
        if let Some(opts) = self.state.controls.inferred_efforts.take() {
            if !reported.has_effort_options && self.state.effort_options != opts {
                self.state.effort_options = opts;
                step.push(DriverEvent::CapabilitiesChanged);
            }
        }
        self.continue_prompt(step);
    }

    fn fail_mode(&mut self, step: &mut DriverStep, message: &str) {
        // A possibly wider process must not be reused after a failed mode
        // request. The next turn starts with the requested launch policy.
        step.push(DriverEvent::Fatal(ProviderFailure {
            class: "mode_refused".into(),
            message: format!("Could not confirm the selected mode. {message}"),
            code: None,
            retryable: Some(true),
        }));
    }

    pub(super) fn mode_answer(
        &mut self,
        step: &mut DriverStep,
        result: Option<&Value>,
        error: Option<&Value>,
    ) {
        self.state.mode_req = None;
        let target = self.state.controls.mode_target.take();
        if let Some(e) = error {
            self.fail_mode(step, &rpc_failure("provider_error", e).message);
            return;
        }
        let reported = self.refresh_options(step, result);
        if let Some(actual) = reported.mode.as_deref().or(target.as_deref()) {
            self.record_mode(actual);
        }
        if let Some(target) = target {
            if reported
                .mode
                .as_ref()
                .is_some_and(|actual| actual != &target)
            {
                self.fail_mode(step, "The agent confirmed a different mode.");
                return;
            }
        }
        if self.confirmed_controls_hold(step, &reported) {
            self.continue_prompt(step);
        }
    }

    pub(super) fn effort_answer(
        &mut self,
        step: &mut DriverStep,
        id: u64,
        turn_id: String,
        level: String,
        result: Option<&Value>,
        error: Option<&Value>,
    ) {
        if let Some(e) = error {
            let mut failure = rpc_failure("provider_error", e);
            failure.message = format!("Could not apply {level} reasoning. {}", failure.message);
            step.push(DriverEvent::Error(failure));
        } else {
            let latest = id > self.state.confirmed_effort_id;
            let mut actual = level;
            if latest {
                self.state.confirmed_effort_id = id;
                let reported = self.refresh_options(step, result);
                if !self.confirmed_controls_hold(step, &reported) {
                    return;
                }
                self.mode_after_option(step, reported.mode.as_deref());
                if let Some(reported) = reported.effort.filter(|e| e != &actual) {
                    step.push(DriverEvent::TurnItem(notice(
                        format!("{turn_id}:effort-adjusted"),
                        format!("The provider confirmed {reported} reasoning after Otto requested {actual}."),
                    )));
                    actual = reported;
                }
                self.state.controls.queued_effort = Some(actual.clone());
            }
            step.push(DriverEvent::EffortApplied {
                turn_id,
                level: actual,
                latest,
            });
        }
        self.continue_prompt(step);
    }
}
