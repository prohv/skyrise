//! Own plan progress, the pinned target and the pause for confirmation.
use std::time::Duration;
use tokio::time::Instant;

use tracing::{error, info, warn};

use super::state::{CommandClass, EngineState, StageTimings};
use super::Engine;
use crate::drivers::observe::RefMap;
use crate::feedback::{play_tone, FeedbackTone};
use crate::policy::PolicyDecision;
use crate::types::{ExecutionOutcome, Plan, Step};

#[derive(Debug, Clone)]
pub(super) struct RunningPlan {
    origin: Option<crate::input::foreground::Foreground>,
    plan: Plan,
    step_index: usize,
    deadline: Instant,
    pinned_target_id: Option<String>,
    tier: &'static str,
    timings: StageTimings,
    ref_map: RefMap,
    native_results: Vec<String>,
}

impl Engine {
    pub(super) async fn start_plan(
        &mut self,
        plan: Plan,
        tier: &'static str,
        timings: StageTimings,
    ) {
        // A launcher has no tab handle for subsequent interaction.
        if plan.steps.len() > 1
            && plan.steps.iter().any(|step| match step {
                Step::Open { workspace, .. } => self.drivers.launch_only(*workspace),
                _ => false,
            })
        {
            self.status = "Chrome profile supports open and search only";
            self.state = EngineState::Idle;
            return;
        }
        let max_steps = self.config.general.max_plan_steps.clamp(1, 5);
        let cost = plan
            .steps
            .iter()
            .map(|s| match s {
                Step::Parallel(batch) => batch.len(),
                _ => 1,
            })
            .sum::<usize>();
        if cost > max_steps {
            warn!(
                max_steps,
                steps = plan.steps.len(),
                "plan exceeds step limit"
            );
            self.status = "Too many steps";
            self.running_plan = None;
            self.state = EngineState::Idle;
            return;
        }
        let timeout_secs = self.config.general.plan_timeout_secs.max(1);
        self.running_plan = Some(RunningPlan {
            origin: self.page_origin.clone(),
            plan,
            step_index: 0,
            deadline: Instant::now() + Duration::from_secs(timeout_secs),
            pinned_target_id: None,
            tier,
            timings,
            ref_map: RefMap::default(),
            native_results: Vec::new(),
        });
        self.advance_running_plan().await;
    }

    async fn advance_running_plan(&mut self) {
        self.state = EngineState::RunningPlan;

        loop {
            let Some(rp) = self.running_plan.as_mut() else {
                self.state = EngineState::Idle;
                return;
            };

            if rp.step_index >= rp.plan.steps.len() {
                self.status = if self.drivers.launch_only(rp.plan.workspace)
                    && matches!(rp.plan.steps.as_slice(), [Step::Open { .. }])
                {
                    "Sent to Chrome profile"
                } else {
                    "Done"
                };
                let total_ms = rp.timings.input_ms
                    + rp.timings.tier0_ms
                    + rp.timings.planner_ms
                    + rp.timings.policy_ms
                    + rp.timings.driver_ms;
                info!(
                    input_ms = rp.timings.input_ms,
                    tier0_ms = rp.timings.tier0_ms,
                    planner_ms = rp.timings.planner_ms,
                    policy_ms = rp.timings.policy_ms,
                    driver_ms = rp.timings.driver_ms,
                    total_ms,
                    tier = rp.tier,
                    steps = rp.step_index,
                    "plan complete"
                );
                let completed = self.running_plan.take().unwrap();
                self.state = EngineState::Idle;
                if !completed.native_results.is_empty() {
                    self.native_reply = Some(completed.native_results.join(" | "));
                }
                if let Some(id) = completed.pinned_target_id.as_deref() {
                    if let Some(step) = completed.plan.steps.last() {
                        self.remember_destination(id, step).await;
                    }
                }
                return;
            }

            if Instant::now() >= rp.deadline {
                warn!("RunningPlan exceeded wall-clock deadline");
                self.abort_active_plan("plan timed out");
                return;
            }

            if let Step::Windows(action) = &mut rp.plan.steps[rp.step_index] {
                if !action.bind_result(rp.native_results.last()) {
                    self.abort_active_plan("missing previous result");
                    return;
                }
            }
            let step = rp.plan.steps[rp.step_index].clone();
            let policy_start = Instant::now();
            let decision = self.policy.evaluate_step(&step);
            rp.timings.policy_ms += policy_start.elapsed().as_millis();

            match decision {
                PolicyDecision::RequireConfirm => {
                    self.status = "Type confirm or cancel";
                    if let Step::Windows(action) = &step {
                        self.native_reply = Some(format!(
                            "Step {}/{} - {}? Type confirm or cancel",
                            rp.step_index + 1,
                            rp.plan.steps.len(),
                            action.label()
                        ));
                    }
                    self.state = EngineState::AwaitingConfirm {
                        until: rp.deadline.min(Instant::now() + Duration::from_secs(15)),
                    };
                    play_tone(FeedbackTone::Confirm);
                    warn!(
                        step_index=rp.step_index,
                        "CONFIRM REQUIRED: press confirm hotkey (or type 'confirm') or Esc to cancel"
                    );
                    return;
                }
                PolicyDecision::ExecuteNow => {
                    if !self.execute_current_step(step).await {
                        return;
                    }
                }
            }
        }
    }

    pub(super) async fn confirm_plan(&mut self) {
        let EngineState::AwaitingConfirm { until } = self.state else {
            self.status = "Nothing to confirm";
            return;
        };
        // The paused plan owns the only copy of the action and its exact tab ID.
        let step = self
            .running_plan
            .as_ref()
            .filter(|p| Instant::now() < p.deadline.min(until))
            .and_then(|p| p.plan.steps.get(p.step_index))
            .cloned();
        let Some(step) = step else {
            self.abort_active_plan("pending confirmation expired");
            self.status = "Confirmation expired";
            return;
        };
        self.state = EngineState::RunningPlan;
        // User think time is outside the command budget. The original plan deadline still applies.
        let (budget, _) = CommandClass::Shortcut.limits(&self.config.general.command_limits);
        let resume = async {
            if self.execute_current_step(step).await {
                self.advance_running_plan().await;
            }
        };
        if tokio::time::timeout(budget, resume).await.is_err() {
            self.command_timeout();
        }
    }

    async fn execute_current_step(&mut self, step: Step) -> bool {
        let Some(rp) = self.running_plan.as_mut() else {
            self.state = EngineState::Idle;
            return false;
        };

        // A model-selected tab action may resume after a confirmation pause.
        if let (
            Some(origin),
            Step::Focus { surface_id }
            | Step::Close { surface_id }
            | Step::Draft {
                surface_id: Some(surface_id),
                ..
            },
        ) = (&rp.origin, &step)
        {
            if origin.verify(&self.drivers, surface_id).await.is_err() {
                self.abort_active_plan("original browser tab changed");
                self.status = "Refocus the page and try again";
                return false;
            }
        }
        let driver_start = Instant::now();
        let execution =
            self.drivers
                .execute_step(&step, rp.pinned_target_id.as_deref(), &mut rp.ref_map);
        let Ok(res) = tokio::time::timeout_at(rp.deadline, execution).await else {
            self.status = if matches!(step, Step::Windows(_) | Step::Parallel(_)) {
                "Windows timed out - check the result"
            } else {
                "Plan timed out - check the page"
            };
            self.abort_active_plan("plan deadline reached during step");
            return false;
        };
        let driver_ms = driver_start.elapsed().as_millis();
        rp.timings.driver_ms += driver_ms;

        match res {
            Ok((resolved_id, ExecutionOutcome::Done(detail))) => {
                if rp.pinned_target_id.is_none() {
                    rp.pinned_target_id = resolved_id;
                }
                rp.step_index += 1;
                if matches!(step, Step::Windows(_) | Step::Parallel(_)) {
                    rp.native_results.push(detail);
                    info!(step_index = rp.step_index, "Windows action complete");
                } else {
                    info!(step_index = rp.step_index, outcome = %detail, "step complete");
                }
                true
            }
            Ok((_, ExecutionOutcome::Ignored(reason))) => {
                info!(reason = %reason, "step ignored");
                self.running_plan = None;
                self.state = EngineState::Idle;
                false
            }
            Err(e) => {
                if matches!(step, Step::Windows(_) | Step::Parallel(_)) {
                    self.status = "Windows action failed";
                    self.native_reply = Some(format!(
                        "Windows step {} failed. Check target and permissions",
                        rp.step_index + 1
                    ));
                } else if matches!(&step,Step::Open{workspace,..} if self.drivers.launch_only(*workspace))
                {
                    self.status = "Check Chrome profile";
                } else if matches!(e, crate::error::DriverError::Unverified(_)) {
                    self.status = "Check the page - unverified";
                }
                play_tone(FeedbackTone::Error);
                error!(error = %e, "step execution failed");
                if let Some(rp) = self.running_plan.as_mut() {
                    rp.ref_map.clear();
                }
                self.running_plan = None;
                self.state = EngineState::Idle;
                false
            }
        }
    }
}
