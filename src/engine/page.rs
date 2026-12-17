//! Observe one pinned tab, validate a bounded operation and report its outcome.
use std::time::Instant;

use tracing::{info, warn};

use super::state::EngineState;
use super::Engine;
use crate::drivers::observe::{self, RefMap};
use crate::drivers::player::{self, Hint};
use crate::error::EngineError;
use crate::feedback::{play_tone, FeedbackTone};
use crate::policy::{validate_tier2_action, PolicyDecision};
use crate::types::{ControlAction, ExecutionOutcome, Step, Surface, Workspace};

impl Engine {
    pub(super) async fn player_action(
        &mut self,
        goal: &str,
        id: &str,
        ws: Workspace,
        hint: Hint,
    ) -> Result<ExecutionOutcome, EngineError> {
        let ctx = player::inspect(self.drivers.browser(ws), id, hint.home, hint.speed).await?;
        if hint.site.is_some_and(|host| {
            host != ctx.site && !(host == "www.youtube.com" && ctx.site == "youtube.com")
        }) {
            return Err(EngineError::Planner("media site changed".into()));
        }
        let start = Instant::now();
        let action = self
            .planner
            .choose_player_action(goal, &ctx, hint.speed)
            .await?;
        info!(
            site = %ctx.site,
            items = ctx.items.len(),
            inference_ms = start.elapsed().as_millis(),
            "player decision"
        );
        self.perform_page_step(id, Step::Playback(action), RefMap::default())
            .await
    }

    pub(super) async fn page_action(
        &mut self,
        goal: &str,
        id: &str,
        surfaces: &[Surface],
        direct: bool,
    ) -> Result<ExecutionOutcome, EngineError> {
        let surface = surfaces
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| EngineError::Planner("missing selected tab".into()))?;
        // Preserve the dedicated verified player when a less common phrasing
        // reached the page through the general router.
        if !direct && player::site(surface).is_some() {
            let hint = Hint::from_goal(goal);
            if hint.speed
                || goal
                    .split_whitespace()
                    .any(|word| word.eq_ignore_ascii_case("play"))
            {
                return self.player_action(goal, id, surface.workspace, hint).await;
            }
        }
        // A routing call consumes one of the same two inference slots.
        for pass in 0..=usize::from(direct) {
            let discover = direct && pass == 0;
            let observed = Instant::now();
            let live = self.drivers.snapshot_surface(id).await?;
            let caption = live.caption_request(goal);
            let snapshot = live.relevant(goal, pass * observe::MAX_SNAPSHOT_REFS);
            if snapshot.surface_id != id || snapshot.url != surface.location {
                return Err(EngineError::Planner("page changed during command".into()));
            }
            if snapshot.refs.is_empty() && !goal.to_ascii_lowercase().contains("scroll") {
                return Ok(ExecutionOutcome::Ignored("no usable page controls".into()));
            }
            let observation_ms = observed.elapsed().as_millis();
            let refs = RefMap::from_snapshot(&snapshot);
            let inference = Instant::now();
            let dto = if let Some((node, enabled)) = caption {
                crate::types::Tier2ActionDto {
                    action: crate::types::Tier2ActionKind::Toggle,
                    ref_id: snapshot
                        .refs
                        .iter()
                        .find(|r| r.backend_node_id == node)
                        .map(|r| r.ref_id.clone()),
                    text: Some(if enabled { "on" } else { "off" }.into()),
                    reason: None,
                }
            } else {
                self.planner
                    .plan_tier2_step(goal, &snapshot, discover)
                    .await?
            };
            info!(
                direct,
                pass = pass + 1,
                controls = snapshot.refs.len(),
                observation_ms,
                inference_ms = inference.elapsed().as_millis(),
                action = ?dto.action,
                local_caption = caption.is_some(),
                "page decision"
            );
            let Some(step) =
                validate_tier2_action(&dto, Some(id), &refs).map_err(EngineError::Planner)?
            else {
                return Ok(ExecutionOutcome::Ignored(
                    dto.reason.unwrap_or_else(|| "no safe page action".into()),
                ));
            };
            if let Step::DraftRef { text, .. } = &step {
                if !goal.contains(text) {
                    return Err(EngineError::Planner(
                        "draft must be copied from the command".into(),
                    ));
                }
            }
            if matches!(
                step,
                Step::Control {
                    action: ControlAction::Expand,
                    ..
                }
            ) {
                if !discover {
                    return Err(EngineError::Planner("menu discovery limit reached".into()));
                }
                match self.perform_page_step(id, step, refs).await? {
                    ExecutionOutcome::Done(_) => continue,
                    ignored => return Ok(ignored),
                }
            }
            return self.perform_page_step(id, step, refs).await;
        }
        Err(EngineError::Planner("no final page action".into()))
    }

    pub(super) async fn perform_page_step(
        &mut self,
        id: &str,
        step: Step,
        mut refs: RefMap,
    ) -> Result<ExecutionOutcome, EngineError> {
        if self.policy.evaluate_step(&step) != PolicyDecision::ExecuteNow {
            return Err(EngineError::Planner(
                "page action requires confirmation".into(),
            ));
        }
        self.state = EngineState::RunningPlan;
        let start = Instant::now();
        let outcome = self.drivers.execute_step(&step, Some(id), &mut refs).await;
        info!(
            driver_ms = start.elapsed().as_millis(),
            "page execution including verification"
        );
        Ok(outcome?.1)
    }

    pub(super) fn finish_page_action(
        &mut self,
        result: Result<ExecutionOutcome, EngineError>,
        start: Instant,
    ) {
        let total_ms = start.elapsed().as_millis();
        self.status = match &result {
            Ok(ExecutionOutcome::Done(_)) => "Done",
            Ok(ExecutionOutcome::Ignored(why)) if why == "no unique visible item" => {
                "No clear match - try a number"
            }
            Ok(ExecutionOutcome::Ignored(_)) => "No matching control",
            Err(EngineError::Driver(crate::error::DriverError::Unverified(_))) => {
                "Check the page - unverified"
            }
            Err(_) => "Could not complete",
        };
        match result {
            Ok(ExecutionOutcome::Done(detail)) => info!(total_ms, outcome = %detail, "page action"),
            Ok(ExecutionOutcome::Ignored(reason)) => {
                warn!(total_ms, %reason, "page action unsupported")
            }
            Err(EngineError::Driver(crate::error::DriverError::Unverified(reason))) => {
                warn!(total_ms, %reason, "page action unverified");
                play_tone(FeedbackTone::Error);
            }
            Err(e) => {
                warn!(total_ms, error = %e, "page action failed");
                play_tone(FeedbackTone::Error);
            }
        }
        self.state = EngineState::Idle;
    }
}
