//! Choose one shortcut, live page, player or model route per command.
use crate::drivers::browser::BrowserDriver as _;
use std::time::Instant;

use tracing::{error, info};

use super::content::Goal;
use super::state::{CommandClass, EngineState, StageTimings};
use super::Engine;
use crate::adapters::Resolution;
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
    // TODO(phase 2): Tune the shared base vocabulary during development using
    // recurring phrases from real use. Add sanitized examples as regression
    // tests. Defer automatic vocabulary learning and usage logging.
    pub(super) async fn process_utterance(
        &mut self,
        utterance: String,
        input_ms: u128,
        origin: Option<Foreground>,
    ) {
        let lower = utterance.trim().to_ascii_lowercase();
        if self.llm_only && lower.starts_with("windows ") {
            self.running_plan = None;
            self.state = EngineState::Idle;
            self.status = "Windows commands need local routing";
            self.native_reply = Some(self.status.to_owned());
            return;
        }
        if let Some(result) = (!self.llm_only)
            .then(|| {
                super::windows::parse(&utterance, &lower, |cmd| {
                    if crate::scopes::ambiguous(&self.config, &cmd.to_ascii_lowercase()) {
                        return None;
                    }
                    let mut plan = Plan::from(match_tier0(cmd, &self.config.aliases)?);
                    crate::scopes::route(&self.config, cmd, self.active_scope, &mut plan).ok()?;
                    plan.steps.pop()
                })
            })
            .flatten()
        {
            self.running_plan = None;
            self.page_origin = None;
            self.state = EngineState::Idle;
            let plan = match result {
                Ok(plan) => plan,
                Err(reason) => {
                    self.status = reason;
                    self.native_reply = Some(reason.to_owned());
                    return;
                }
            };
            self.start_plan(
                plan,
                "windows",
                StageTimings {
                    input_ms,
                    ..Default::default()
                },
            )
            .await;
            return;
        }
        if crate::scopes::ambiguous(&self.config, &lower) {
            self.status = "Specify a browser profile";
            self.state = EngineState::Idle;
            return;
        }
        if lower == "reset scope" {
            self.active_scope = None;
            self.status = "Scope reset";
            return;
        }
        if let Some(name) = lower
            .strip_prefix("switch to ")
            .and_then(|s| s.strip_suffix(" mode"))
        {
            if let Some(ws) = crate::scopes::lookup(name) {
                self.active_scope = Some(ws);
                self.status = "Scope activated";
                info!(scope = name, "scope activated");
            } else {
                self.status = "Unknown scope";
            }
            return;
        }
        self.prediction = None;
        self.vision_ms = None;
        self.running_plan = None;
        if self.vision_command(&utterance) {
            return;
        }
        let total = Instant::now();

        self.state = EngineState::Routing;
        // A workspace selected by the user must keep its normal discovery
        // rules, even when a previous command pinned a tab in that browser.
        let (_, workspace) =
            crate::tier0::extract_workspace_override(&utterance.trim().to_ascii_lowercase());
        let origin = if workspace.is_some() && crate::intent::local_search(&utterance).is_none() {
            origin
        } else {
            self.session.resolve(origin)
        };
        // A described picture has its own grounded image picker. Avoid a
        // second, unrelated control screenshot and a second browser scan.
        let picture = Goal::parse(&utterance).is_some_and(|goal| goal.described_image());
        if !picture || self.vision_mode != super::VisionMode::Always {
            self.preview_command(&utterance, origin.as_ref(), workspace)
                .await;
        }
        // Discovery, inference, waits and verification share this single timer.
        self.timeout_stage = "Finding browser tab timed out";
        let started = tokio::time::Instant::now();
        let (budget, calls) = CommandClass::Page.limits(&self.config.general.command_limits);
        let (deadline, mut changes) = tokio::sync::watch::channel(started + budget);
        self.command_clock = Some((started, deadline));
        self.planner.begin_command(calls);
        let expired = {
            let work = self.route_utterance(&utterance, input_ms, origin.as_ref());
            tokio::pin!(work);
            loop {
                let until = *changes.borrow_and_update();
                tokio::select! {
                    biased;
                    Ok(()) = changes.changed() => continue,
                    _ = tokio::time::sleep_until(until) => break true,
                    _ = &mut work => break false,
                }
            }
        };
        self.prediction = None;
        if self.vision_mode != super::VisionMode::Off {
            info!(mode=?self.vision_mode,vision_ms=self.vision_ms.unwrap_or(0),total_ms=total.elapsed().as_millis(),"command timing");
        }
        self.page_origin = None;
        self.command_clock = None;
        self.planner.end_command();
        if expired {
            tracing::warn!(
                stage = self.timeout_stage,
                routing_ms = started.elapsed().as_millis(),
                "command deadline reached"
            );
            self.command_timeout();
        }
    }

    pub(super) fn set_command_class(&mut self, class: CommandClass) {
        let (budget, calls) = class.limits(&self.config.general.command_limits);
        if let Some((started, deadline)) = &self.command_clock {
            if tokio::time::Instant::now() < *deadline.borrow() {
                deadline.send_replace(*started + budget);
            }
        }
        self.planner.update_command_limit(calls);
        tracing::debug!(target:"skyrise::stages", class = ?class,
            deadline_ms = budget.as_millis(), model_limit = calls, "command budget");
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
            if matched.is_none() {
                match crate::adapters::actions::Action::parse(utterance) {
                    Ok(Some(action)) => {
                        let result = self.interact(action, origin).await;
                        self.finish_page_action(result, tier0_start);
                        return;
                    }
                    Err(()) => {
                        self.status = "Check the site command";
                        self.state = EngineState::Idle;
                        info!("invalid site command");
                        return;
                    }
                    Ok(None) => {}
                }
                if let Some(request) =
                    super::navigation::Request::parse(utterance, origin.is_some())
                {
                    self.navigate(request, origin).await;
                    return;
                }
            }
            let matched = match matched {
                Some(plan) => Some(plan),
                None => match crate::intent::interpret(utterance, &self.config) {
                    Ok(Some(Resolution::Plan(plan))) => Some((plan, "site")),
                    Ok(Some(Resolution::Context(label))) => {
                        self.navigate(super::navigation::Request::section(label), origin)
                            .await;
                        return;
                    }
                    Ok(None) => {
                        if let Some(label) = crate::intent::local_search(utterance) {
                            self.navigate(super::navigation::Request::section(label), origin)
                                .await;
                            return;
                        }
                        None
                    }
                    Err(_) => {
                        self.status = "Specify the site and action";
                        self.state = EngineState::Idle;
                        info!("ambiguous navigation; specify the site and action");
                        return;
                    }
                },
            };
            if let Some((plan, tier)) = matched {
                self.set_command_class(if plan.steps.len() > 1 {
                    CommandClass::MultiStep
                } else {
                    CommandClass::Shortcut
                });
                tracing::debug!(target: "skyrise::stages", route = tier, inference_count = 0,
                    screenshots = 0, input_ms, routing_ms = tier0_start.elapsed().as_millis(), "command route");
                let timings = StageTimings {
                    input_ms,
                    tier0_ms: tier0_start.elapsed().as_millis(),
                    ..Default::default()
                };
                let mut plan = plan;
                if let Err(reason) =
                    crate::scopes::route(&self.config, utterance, self.active_scope, &mut plan)
                {
                    self.status = reason;
                    self.state = EngineState::Idle;
                    info!(reason, "routing stopped");
                    return;
                }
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
            self.set_command_class(
                if request.described_image() && self.planner.vision_enabled() {
                    CommandClass::Visual
                } else {
                    CommandClass::Simple
                },
            );
            tracing::debug!(target: "skyrise::stages", route = "content", diagnostic = self.llm_only,
                input_ms, routing_ms = tier0_ms, "command route");
            let result = self.content_target(utterance, request, origin).await;
            self.finish_page_action(result, plan_start);
            return;
        }
        if !self.llm_only
            && (utterance.trim().to_ascii_lowercase().starts_with("type ")
                || origin.is_some()
                || self.vision_mode == super::VisionMode::Always
                || crate::tier0::extract_workspace_override(&utterance.trim().to_ascii_lowercase())
                    .1
                    .is_some())
        {
            if let Some(request) = super::navigation::Request::interaction(utterance) {
                self.navigate(request, origin).await;
                return;
            }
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
            || crate::tier0::extract_workspace_override(&lower).1.is_some();
        // Scope only requests that refer to the page. A named destination overrides focus.
        if let Some(window) = origin
            .filter(|_| !explicit && (context.is_some() || page_request(&lower) || local_pick))
        {
            tracing::debug!(target: "skyrise::stages", route = "foreground", input_ms, routing_ms = tier0_ms, "command route");
            let result = self
                .on_foreground(utterance, window, local_pick || context.is_some())
                .await;
            self.finish_page_action(result, plan_start);
            return;
        }
        // Navigation resolves and verifies its own tab. Avoid probing both
        // workspaces or rechecking the same foreground tab before that.
        if !self.llm_only && context.is_none() && !page_request(utterance) {
            if let Some(request) = super::navigation::Request::unresolved(utterance) {
                self.navigate(request, origin).await;
                return;
            }
        }
        // For an unnamed target, the model can only see the captured tab.
        let surfaces = if let Some(window) = origin.filter(|_| !explicit) {
            let tabs = self.drivers.browser(window.workspace).list_surfaces().await;
            match self.foreground_tab(window, &tabs).await {
                Ok(tab) => vec![tab.clone()],
                Err(e) => {
                    self.finish_page_action(Err(e), plan_start);
                    return;
                }
            }
        } else {
            self.drivers.list_surfaces_for(utterance).await
        };
        if let Some(hint) = context {
            tracing::debug!(target: "skyrise::stages", route = "player", input_ms, routing_ms = tier0_ms, "command route");
            let result = self.media_context(utterance, &surfaces, hint).await;
            self.finish_page_action(result, plan_start);
            return;
        }
        if page_request(utterance) {
            tracing::debug!(target: "skyrise::stages", route = "page", input_ms, routing_ms = tier0_ms, "command route");
            let result = match self.page_target(utterance, &surfaces).await {
                Ok(tab) => self.page_action(utterance, &tab.id, &surfaces, true).await,
                Err(e) => Err(e),
            };
            self.finish_page_action(result, plan_start);
            return;
        }
        tracing::debug!(target: "skyrise::stages", route = "model", inference_count = 1,
            screenshots = 0, input_ms, routing_ms = tier0_ms, "command route");
        self.timeout_stage = "Command planning timed out";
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
            Ok(Route::Execute(plan)) => {
                if plan.steps.len() > 1 {
                    self.set_command_class(CommandClass::MultiStep);
                }
                let mut plan = plan;
                if let Err(reason) =
                    crate::scopes::route(&self.config, utterance, self.active_scope, &mut plan)
                {
                    self.status = reason;
                    self.state = EngineState::Idle;
                    info!(reason, "routing stopped");
                    return;
                }
                self.start_plan(plan, "tier1", timings).await;
            }
            Err(e) => {
                let planner_ms = plan_start.elapsed().as_millis();
                error!(input_ms, tier0_ms, planner_ms, error = %e, "planner failed");
                play_tone(FeedbackTone::Error);
                self.state = EngineState::Idle;
            }
        }
    }
}
