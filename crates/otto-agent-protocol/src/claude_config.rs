//! Claude SDK controls are independent requests. The agent may acknowledge
//! the request after it has already read the next input. Keep the user line
//! here until the selected model and permissions are in effect.
use super::*;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Delivery {
    pub(super) turn: String,
    pub(super) steer: Option<String>,
    line: String,
    model: Option<String>,
    effort: Option<String>,
    mode: Option<(RuntimeAccessMode, bool)>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) enum Change {
    Model(String),
    Effort(String),
    Mode(RuntimeAccessMode, bool),
}

impl ClaudeDriver {
    pub(super) fn begin_delivery(&mut self, req: &RuntimePromptReq, steer: bool) -> DriverStep {
        // A cancelled previous request may still be in flight. The old
        // acknowledgement will arrive first, so queue a corrective control
        // even when the requested value matches our last confirmed value.
        let changing = self.control.as_ref().map(|(_, _, change)| change);
        let model = req.model.clone().filter(|m| {
            Some(m) != self.model.as_ref() || matches!(changing, Some(Change::Model(_)))
        });
        let effort = req.effort.clone().filter(|e| {
            Some(e) != self.effort.as_ref() || matches!(changing, Some(Change::Effort(_)))
        });
        let access = req.access_mode.unwrap_or(self.access);
        // Reassert plan for each plan turn. ExitPlanMode may have moved
        // the CLI back to its previous permission mode between messages.
        let mode = (!steer
            && (access != self.access
                || req.plan
                || self.plan
                || matches!(changing, Some(Change::Mode(_, _)))))
        .then_some((access, req.plan));
        let mut step = DriverStep::default();
        if steer && (model.is_some() || effort.is_some()) {
            step.pending_steer_id = Some(format!("{}:steer:{}", self.turn(), self.next_req + 1));
        }
        self.delivery = Some(Delivery {
            turn: self.turn(),
            steer: step.pending_steer_id.clone(),
            line: Self::user_line(req),
            model,
            effort,
            mode,
        });
        self.advance_delivery(&mut step);
        step
    }

    pub(super) fn advance_delivery(&mut self, step: &mut DriverStep) {
        if self.init_req.is_some() || self.control.is_some() {
            return;
        }
        let Some(mut pending) = self.delivery.take() else {
            return;
        };
        if self.turn_id.as_ref() != Some(&pending.turn) {
            return;
        }
        let (change, request) = if let Some(model) = pending.model.take() {
            let request = json!({"subtype":"set_model","model":model});
            (Change::Model(model), request)
        } else if let Some(level) = pending.effort.take() {
            let request = json!({"subtype":"apply_flag_settings","settings":{"effortLevel":level}});
            (Change::Effort(level), request)
        } else if let Some((access, plan)) = pending.mode.take() {
            let mode = if plan {
                "plan"
            } else {
                permission_mode(access)
            };
            (
                Change::Mode(access, plan),
                json!({"subtype":"set_permission_mode","mode":mode}),
            )
        } else {
            step.write(pending.line);
            if let Some(item_id) = pending.steer {
                step.push(DriverEvent::Interjection {
                    item_id,
                    status: TurnItemStatus::Completed,
                });
            } else {
                step.dispatch_turn = Some(pending.turn);
            }
            return;
        };
        let (id, line) = self.control_request(request);
        self.control = Some((id, pending.turn.clone(), change));
        self.delivery = Some(pending);
        step.write(line);
    }

    pub(super) fn selection_response(&mut self, step: &mut DriverStep, resp: &Value) {
        let Some((_, turn, change)) = self.control.take() else {
            return;
        };
        let active = self
            .delivery
            .as_ref()
            .is_some_and(|pending| pending.turn == turn);
        if resp.get("subtype").and_then(Value::as_str) != Some("success") {
            let failure = ProviderFailure {
                class: "provider_error".into(),
                message: resp
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Claude did not confirm the selected settings")
                    .to_string(),
                code: matches!(change, Change::Model(_))
                    .then(|| otto_core::agent_runtime::MODEL_SWITCH_REFUSED.to_string()),
                retryable: None,
            };
            match change {
                Change::Mode(_, _) => {
                    // The process may still have its old access. Refuse the
                    // turn and respawn under the requested policy next time.
                    self.delivery = None;
                    step.push(DriverEvent::Fatal(failure));
                    return;
                }
                Change::Model(_) if active => {
                    step.push(DriverEvent::Error(failure));
                    if let Some(item_id) = self.delivery.take().and_then(|p| p.steer) {
                        step.push(DriverEvent::Interjection {
                            item_id,
                            status: TurnItemStatus::Failed,
                        });
                    } else {
                        self.turn_id = None;
                        step.push(DriverEvent::Terminal {
                            status: TurnTerminalStatus::Failed,
                            failure: None,
                            reason: None,
                        });
                    }
                    return;
                }
                // A refused effort leaves the previous confirmed effort
                // active. Report that and let the message through.
                Change::Effort(_) if active => step.push(DriverEvent::Error(failure)),
                _ => {}
            }
        } else {
            match change {
                Change::Model(m) => {
                    self.model = Some(m.clone());
                    if active {
                        step.push(DriverEvent::ModelApplied {
                            turn_id: turn,
                            model: m,
                        });
                    }
                }
                Change::Effort(level) => {
                    self.effort = Some(level.clone());
                    if active {
                        step.push(DriverEvent::EffortApplied {
                            turn_id: turn,
                            level,
                            latest: true,
                        });
                    }
                }
                Change::Mode(access, plan) => {
                    self.access = access;
                    self.plan = plan;
                }
            }
        }
        self.advance_delivery(step);
    }

    /// A late acknowledgement must never release a stopped message or a
    /// steer whose turn ended while Claude was changing settings.
    pub(super) fn discard_delivery(&mut self, step: &mut DriverStep) -> bool {
        let Some(pending) = self.delivery.take() else {
            return false;
        };
        if let Some(item_id) = pending.steer {
            step.push(DriverEvent::Interjection {
                item_id,
                status: TurnItemStatus::Interrupted,
            });
            false
        } else {
            true
        }
    }
}
