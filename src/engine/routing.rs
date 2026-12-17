//! Choose one shortcut, live page, player or model route per command.
use std::time::Instant;

use tracing::{error, info};

use super::content::Goal;
use super::state::{EngineState, StageTimings, COMMAND_BUDGET};
use super::Engine;
use crate::drivers::player::Hint;
use crate::feedback::{play_tone, FeedbackTone};
use crate::input::foreground::Foreground;
use crate::planner::Route;
use crate::recipes::match_recipe;
use crate::templates::match_template;
use crate::tier0::match_tier0;
use crate::types::Plan;

// This only chooses which context to send. The model still chooses the operation and target.
fn page_request(goal: &str) -> bool {
    let lower = goal.trim().to_ascii_lowercase();
    let command = lower
        .trim_start_matches("please ")
        .trim_start_matches("can you ")
        .trim_start_matches("please ");
    if command.starts_with("show me ") {
        return false;
    }
    [
        "click ",
        "enable ",
        "disable ",
        "turn on ",
        "turn off ",
        "toggle ",
        "scroll ",
        "adjust ",
        "select ",
        "expand ",
        "collapse ",
        "set ",
        "show ",
        "hide ",
        "check ",
        "uncheck ",
        "focus the ",
        "change ",
        "increase ",
        "decrease ",
    ]
    .iter()
    .any(|prefix| command.starts_with(prefix))
        || (command.starts_with("open ") && command.contains(" menu"))
        || (command.starts_with("turn ") && (command.ends_with(" on") || command.ends_with(" off")))
}

impl Engine {
    pub(super) async fn process_utterance(
        &mut self,
        utterance: String,
        input_ms: u128,
        origin: Option<Foreground>,
    ) {
        // A new command supersedes the entire pending plan, even if routing fails.
        self.running_plan = None;
        self.state = EngineState::Routing;
        // Discovery, inference, waits and verification share this single timer.
        let work = self.route_utterance(&utterance, input_ms, origin.as_ref());
        if tokio::time::timeout(COMMAND_BUDGET, work).await.is_err() {
            self.command_timeout();
        }
    }

    async fn route_utterance(
        &mut self,
        utterance: &str,
        input_ms: u128,
        origin: Option<&Foreground>,
    ) {
        let tier0_start = Instant::now();

        let context = Hint::for_context(utterance)
            .filter(|hint| hint.speed || hint.site.is_some() || !page_request(utterance));
        if !self.llm_only {
            let matched = match_tier0(utterance, &self.config.aliases)
                .map(|intent| (Plan::from(intent), "tier0"))
                .or_else(|| {
                    match_template(utterance, &self.config.templates).map(|plan| (plan, "tier1a"))
                })
                .or_else(|| {
                    // A query may mention speed or an ordinal. Only player recipes
                    // compete with live player hints, never explicit search templates.
                    if context.is_some() {
                        return None;
                    }
                    match_recipe(utterance, &self.config.templates).map(|plan| (plan, "tier1b"))
                });
            if let Some((plan, tier)) = matched {
                let timings = StageTimings {
                    input_ms,
                    tier0_ms: tier0_start.elapsed().as_millis(),
                    ..Default::default()
                };
                self.start_plan(plan, tier, timings).await;
                return;
            }
        }

        let tier0_ms = tier0_start.elapsed().as_millis();
        self.route_command(utterance, context, input_ms, tier0_ms, origin)
            .await;
    }

    async fn route_command(
        &mut self,
        utterance: &str,
        context: Option<Hint>,
        input_ms: u128,
        tier0_ms: u128,
        origin: Option<&Foreground>,
    ) {
        let plan_start = Instant::now();
        if let Some(request) = Goal::parse(utterance) {
            let result = self.content_target(utterance, request, origin).await;
            self.finish_page_action(result, plan_start);
            return;
        }
        let lower = utterance
            .trim()
            .trim_end_matches(['.', '!', '?'])
            .to_ascii_lowercase();
        let local_pick = matches!(
            lower.as_str(),
            "play video"
                | "play a video"
                | "play any video"
                | "play something"
                | "play anything"
                | "play a song"
                | "play any song"
        );
        let hint = Hint::from_goal(&lower);
        let padded = format!(" {lower} ");
        let explicit = hint.site.is_some()
            || self
                .config
                .aliases
                .keys()
                .any(|k| padded.contains(&format!(" {k} ")))
            || [" in work ", " in personal ", " in chrome ", " in brave "]
                .iter()
                .any(|m| padded.contains(m));
        // Scope only requests that refer to the page. A named destination overrides focus.
        if let Some(window) = origin
            .filter(|_| !explicit && (context.is_some() || page_request(&lower) || local_pick))
        {
            let result = self
                .on_foreground(utterance, window, local_pick || context.is_some())
                .await;
            self.finish_page_action(result, plan_start);
            return;
        }
        let surfaces = self.drivers.list_surfaces_for(utterance).await;
        if let Some(hint) = context {
            let result = self.media_context(utterance, &surfaces, hint).await;
            self.finish_page_action(result, plan_start);
            return;
        }
        if page_request(utterance) {
            let result = match self.page_target(utterance, &surfaces).await {
                Ok(tab) => self.page_action(utterance, &tab.id, &surfaces, true).await,
                Err(e) => Err(e),
            };
            self.finish_page_action(result, plan_start);
            return;
        }
        let route = self
            .planner
            .plan(utterance, &surfaces, &self.config.templates)
            .await;
        let timings = StageTimings {
            input_ms,
            tier0_ms,
            planner_ms: plan_start.elapsed().as_millis(),
            ..Default::default()
        };
        match route {
            Ok(Route::Unknown(reason)) => {
                self.status = "Unsupported command";
                info!(reason = %reason, "unsupported command");
                self.state = EngineState::Idle;
            }
            Ok(Route::Browse(id)) => {
                if let Some(tab) = surfaces.iter().find(|tab| tab.id == id) {
                    let result = self.open_content(utterance, tab, Goal::inferred()).await;
                    self.finish_page_action(result, plan_start);
                } else {
                    self.state = EngineState::Idle;
                }
            }
            Ok(Route::Page(id)) => {
                let result = self.page_action(utterance, &id, &surfaces, false).await;
                self.finish_page_action(result, plan_start);
            }
            Ok(Route::Execute(plan)) => self.start_plan(plan, "tier1", timings).await,
            Err(e) => {
                let planner_ms = plan_start.elapsed().as_millis();
                error!(input_ms, tier0_ms, planner_ms, error = %e, "planner failed");
                play_tone(FeedbackTone::Error);
                self.state = EngineState::Idle;
            }
        }
    }
}
