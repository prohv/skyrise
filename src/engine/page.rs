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

fn local_selection(
    goal: &str,
    live: &observe::PageSnapshot,
    discover: bool,
) -> Option<(i64, crate::types::Tier2ActionDto)> {
    use crate::policy::control_tools;
    use crate::types::{Tier2ActionDto, Tier2ActionKind};

    let command = goal.trim().trim_end_matches(['.', '?', '!']).to_lowercase();
    let command = command.trim_start_matches("please ");
    let remove_article = |name: &str| name.trim_start_matches("the ").to_owned();
    let (target, requested_action) = if let Some(label) = command.strip_prefix("select ") {
        (remove_article(label), Tier2ActionKind::Select)
    } else {
        let name = command.strip_prefix("open ")?.strip_suffix(" menu")?;
        (remove_article(name), Tier2ActionKind::Toggle)
    };
    let mut named = live
        .refs
        .iter()
        .filter(|r| r.state.visible && r.name.eq_ignore_ascii_case(&target));
    let (node, action) = if let Some(first) = named.next() {
        if named.next().is_some()
            || (requested_action == Tier2ActionKind::Toggle && !first.state.popup)
            || (requested_action == Tier2ActionKind::Select && first.role == "combobox")
            || !control_tools(first).contains(&requested_action)
        {
            return None;
        }
        (first, requested_action)
    } else if discover && requested_action == Tier2ActionKind::Select {
        // A sole policy-approved menu can be expanded for explicit selection.
        // Keep the user's selection goal and inspect the resulting menu once.
        let mut menus = live.refs.iter().filter(|r| {
            r.state.visible && r.state.popup && control_tools(r).contains(&Tier2ActionKind::Expand)
        });
        let first = menus.next()?;
        if menus.next().is_some() {
            return None;
        }
        (first, Tier2ActionKind::Expand)
    } else {
        return None;
    };
    Some((
        node.backend_node_id,
        Tier2ActionDto {
            action,
            ref_id: None,
            text: (action == Tier2ActionKind::Toggle).then(|| "on".into()),
            reason: None,
        },
    ))
}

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
            self.timeout_stage = "Page inspection timed out";
            let live = self.drivers.snapshot_surface(id, goal).await?;
            let caption = live.caption_request(goal);
            let local = local_selection(goal, &live, discover);
            let snapshot = live.relevant(goal, pass * observe::MAX_SNAPSHOT_REFS);
            let local = local.and_then(|(node, mut dto)| {
                let reference = snapshot.refs.iter().find(|r| r.backend_node_id == node)?;
                dto.ref_id = Some(reference.ref_id.clone());
                Some(dto)
            });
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
            } else if let Some(dto) = local {
                dto
            } else {
                self.timeout_stage = "Page model timed out";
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
        if let Some(origin) = &self.page_origin {
            origin.verify(&self.drivers, id).await?;
        }
        if self.command_clock.as_ref().is_some_and(|(_, deadline)| {
            deadline
                .borrow()
                .saturating_duration_since(tokio::time::Instant::now())
                < std::time::Duration::from_millis(25)
        }) {
            return Ok(ExecutionOutcome::Ignored(
                "deadline reached before dispatch".into(),
            ));
        }
        if self.policy.evaluate_step(&step) != PolicyDecision::ExecuteNow {
            return Err(EngineError::Planner(
                "page action requires confirmation".into(),
            ));
        }
        self.state = EngineState::RunningPlan;
        let start = Instant::now();
        let outcome = self.drivers.execute_step(&step, Some(id), &mut refs).await;
        tracing::debug!(target: "skyrise::stages", driver_ms = start.elapsed().as_millis(),
            result = match &outcome {
                Ok((_, ExecutionOutcome::Done(_))) => "verified",
                Ok((_, ExecutionOutcome::Ignored(_))) => "ignored",
                Err(crate::error::DriverError::Unverified(_)) => "dispatched_unverified",
                Err(_) => "failed",
            }, "page execution");
        info!(
            driver_ms = start.elapsed().as_millis(),
            "page execution including verification"
        );
        let (_, outcome) = outcome?;
        if matches!(outcome, ExecutionOutcome::Done(_)) {
            self.remember_destination(id, &step).await;
        }
        Ok(outcome)
    }

    pub(super) fn finish_page_action(
        &mut self,
        result: Result<ExecutionOutcome, EngineError>,
        start: Instant,
    ) {
        let total_ms = start.elapsed().as_millis();
        self.status = match &result {
            Ok(ExecutionOutcome::Done(_)) => "Done",
            Ok(ExecutionOutcome::Ignored(why)) if why == "no unique supported site target" => {
                "Check the visible target or clear the field"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "no unique navigation link" => {
                "No unique link - narrow the view"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "focus media home" => {
                "Open the home feed first"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "focus requested site" => {
                "Focus the requested site and try again"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "need a foreground tab" => {
                "Focus a browser tab and try again"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "vision unavailable" => {
                "Vision unavailable or blocked"
            }
            Ok(ExecutionOutcome::Ignored(why))
                if why == "vision uncertain" || why == "vision conflict" =>
            {
                "No clear visual match"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "unsupported visible control" => {
                "Found control but cannot verify this action"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "unsupported local search" => {
                "Name a site to search"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "no matching section" => {
                "No matching section on this page"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "no unique visible item" => {
                "No clear match - try a number"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "content destination blocked" => {
                "Content destination blocked"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "no supported visible item" => {
                "No supported visible item"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "unsupported content operation" => {
                "Unsupported content operation"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "no matching visible description" => {
                "No matching description - try a number"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "too many items in view" => {
                "Too many items - narrow the view"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "too many pictures for a visual match" => {
                "Narrow the view to 16 pictures or fewer"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "visual selection unavailable" => {
                "I can open it by position. Which picture?"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "no match in inspected images" => {
                "No match in the inspected pictures"
            }
            Ok(ExecutionOutcome::Ignored(why)) if why == "deadline reached before dispatch" => {
                "Too little time left to act"
            }
            Ok(ExecutionOutcome::Ignored(_)) => "No matching control",
            Err(EngineError::StaleContext) => "Refocus the page and try again",
            Err(EngineError::Driver(crate::error::DriverError::StaleLayout)) => {
                "Layout changed - choose again"
            }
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
