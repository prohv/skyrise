use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::{error, info, warn};

use crate::config::Config;
use crate::drivers::observe::{self, RefMap};
use crate::drivers::player::{self, Hint};
use crate::drivers::DriverRegistry;
use crate::error::EngineError;
use crate::feedback::{play_tone, FeedbackTone};
#[cfg(feature = "voice")]
use crate::input::asr::AsrEngine;
#[cfg(feature = "voice")]
use crate::input::audio::AudioCapture;
use crate::input::{foreground::Foreground, InputEvent};
use crate::planner::{LlmPlanner, Route};
use crate::policy::{validate_tier2_action, PolicyDecision, PolicyGate};
use crate::recipes::match_recipe;
use crate::templates::match_template;
use crate::tier0::match_tier0;
use crate::types::{ControlAction, ExecutionOutcome, Plan, Step, Surface, Workspace};

const COMMAND_BUDGET: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineState {
    Idle,
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    Listening,
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    Transcribing,
    Routing,
    RunningPlan,
    AwaitingConfirm {
        until: tokio::time::Instant,
    },
}

#[derive(Debug, Clone, Copy, Default)]
struct StageTimings {
    input_ms: u128,
    tier0_ms: u128,
    planner_ms: u128,
    policy_ms: u128,
    driver_ms: u128,
}

#[derive(Debug, Clone)]
pub struct RunningPlan {
    pub plan: Plan,
    pub step_index: usize,
    pub deadline: Instant,
    pub pinned_target_id: Option<String>,
    pub cancelled: bool,
    tier: &'static str,
    timings: StageTimings,
    ref_map: RefMap,
}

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

pub struct Engine {
    config: Config,
    drivers: DriverRegistry,
    planner: LlmPlanner,
    policy: PolicyGate,
    running_plan: Option<RunningPlan>,
    state: EngineState,
    last_esc: Option<Instant>,
    llm_only: bool,
    status: &'static str,
    #[cfg(feature = "voice")]
    voice: Option<VoicePipeline>,
}

#[cfg(feature = "voice")]
pub struct VoicePipeline {
    pub audio: AudioCapture,
    pub asr: AsrEngine,
}

impl Engine {
    pub fn new(config: Config, drivers: DriverRegistry, planner: LlmPlanner) -> Self {
        let policy = PolicyGate::new(config.general.confirm_close);
        Self {
            config,
            drivers,
            planner,
            policy,
            running_plan: None,
            state: EngineState::Idle,
            last_esc: None,
            llm_only: false,
            status: "Ready",
            #[cfg(feature = "voice")]
            voice: None,
        }
    }

    #[cfg(feature = "voice")]
    pub fn with_voice(mut self, audio: AudioCapture, asr: AsrEngine) -> Self {
        self.voice = Some(VoicePipeline { audio, asr });
        self
    }

    pub fn with_llm_only(mut self, enabled: bool) -> Self {
        self.llm_only = enabled;
        self
    }

    pub async fn run(mut self, mut rx: mpsc::UnboundedReceiver<InputEvent>) {
        info!("engine started (state = Idle)");
        let mut pending = std::collections::VecDeque::new();

        loop {
            let confirm_sleep = async {
                match self.state {
                    EngineState::AwaitingConfirm { until } => tokio::time::sleep_until(until).await,
                    _ => std::future::pending::<()>().await,
                }
            };

            tokio::select! {
                biased;

                _ = tokio::signal::ctrl_c() => {
                    info!("Ctrl+C received, shutting down cleanly");
                    break;
                }

                _ = confirm_sleep => {
                    self.abort_active_plan("confirmation timed out; returning to Idle");
                }

                maybe_event = async {match pending.pop_front(){Some(event)=>Some(event), None=>rx.recv().await}} => {
                    let Some(event) = maybe_event else {
                        info!("input channel closed, shutting down");
                        break;
                    };
                    // Keep receiving cancellation while inference or CDP is in flight.
                    let cancelled={
                        let work=self.handle_event(event);
                        tokio::pin!(work);
                        let mut open=true;
                        loop {
                            tokio::select!{
                                biased;
                                _=tokio::signal::ctrl_c()=>return,
                                next=rx.recv(), if open=>match next {
                                    Some(InputEvent::Cancel)=>break true,
                                    // Never queue consent before the user sees a prompt.
                                    Some(InputEvent::Confirm) => continue,
                                    Some(InputEvent::Overlay(text, _, reply)) if text.eq_ignore_ascii_case("confirm") => {
                                        reply.show("Wait for confirmation prompt");
                                    }
                                    Some(event)=>pending.push_back(event),
                                    None=>open=false,
                                },
                                _=&mut work=>break false,
                            }
                        }
                    };
                    if cancelled {
                        pending.clear();
                        self.handle_event(InputEvent::Cancel).await;
                    }
                }
            }
        }
    }

    pub async fn handle_event(&mut self, event: InputEvent) {
        match event {
            InputEvent::Overlay(text, origin, reply) => {
                self.status = "Could not complete";
                match text.to_ascii_lowercase().as_str() {
                    "confirm" => self.confirm_plan().await,
                    _ => self.process_utterance(text, 0, origin).await,
                }
                reply.show(self.status);
            }
            InputEvent::Utterance(text) => {
                self.process_utterance(text, 0, None).await;
            }
            InputEvent::Confirm => self.confirm_plan().await,
            InputEvent::Cancel => {
                let now = Instant::now();
                let double_esc = is_double_esc(self.last_esc, now);
                self.last_esc = Some(now);

                #[cfg(feature = "voice")]
                if self.state == EngineState::Listening {
                    if let Some(voice) = self.voice.as_mut() {
                        voice.audio.cancel_recording();
                    }
                }

                if double_esc || self.running_plan.is_some() || self.state != EngineState::Idle {
                    if let Some(rp) = self.running_plan.as_mut() {
                        rp.cancelled = true;
                        rp.ref_map.clear();
                    }
                    self.running_plan = None;
                    self.state = EngineState::Idle;
                    play_tone(FeedbackTone::Cancel);
                    if double_esc {
                        info!("double-Esc kill switch triggered; reset to Idle");
                    } else {
                        info!("cancelled; state = Idle");
                    }
                }
            }
            InputEvent::PttPressed =>
            {
                #[cfg(feature = "voice")]
                if let Some(voice) = self.voice.as_mut() {
                    if self.state == EngineState::Idle {
                        self.state = EngineState::Listening;
                        voice.audio.start_recording();
                        play_tone(FeedbackTone::Ready);
                    }
                }
            }
            InputEvent::PttReleased =>
            {
                #[cfg(feature = "voice")]
                if self.state == EngineState::Listening {
                    let clip = self
                        .voice
                        .as_mut()
                        .map(|v| v.audio.stop_and_take_16khz_mono());
                    match clip {
                        Some(Ok(Some(samples))) => {
                            self.state = EngineState::Transcribing;
                            let asr_start = Instant::now();
                            let asr = self.voice.as_ref().unwrap().asr.clone();
                            match asr.transcribe(samples).await {
                                Ok(text) if !text.is_empty() => {
                                    let asr_ms = asr_start.elapsed().as_millis();
                                    info!(asr_ms, text = %text, "transcribed utterance");
                                    self.process_utterance(text, asr_ms, None).await;
                                }
                                Ok(_) => {
                                    self.state = EngineState::Idle;
                                }
                                Err(e) => {
                                    error!(error = %e, "ASR transcription failed");
                                    play_tone(FeedbackTone::Error);
                                    self.state = EngineState::Idle;
                                }
                            }
                        }
                        Some(Ok(None)) => {
                            self.state = EngineState::Idle;
                        }
                        Some(Err(e)) => {
                            error!(error = %e, "audio capture failed");
                            play_tone(FeedbackTone::Error);
                            self.state = EngineState::Idle;
                        }
                        None => {
                            self.state = EngineState::Idle;
                        }
                    }
                }
            }
        }
    }

    fn abort_active_plan(&mut self, msg: &str) {
        if let Some(rp) = self.running_plan.as_mut() {
            rp.cancelled = true;
            rp.ref_map.clear();
        }
        self.running_plan = None;
        self.state = EngineState::Idle;
        play_tone(FeedbackTone::Cancel);
        info!("{msg}");
    }

    async fn process_utterance(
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

    fn command_timeout(&mut self) {
        let connecting = self.drivers.browser(Workspace::Personal).connecting()
            || self.drivers.browser(Workspace::Work).connecting();
        if connecting {
            self.status = "Allow browser access, then retry";
            warn!("browser connection pending; approve access and retry when ready");
        } else {
            self.status = "Timed out - check the page";
            if self.planner.warming_up() {
                warn!("model still warming up; retry when LLM router ready");
            } else {
                warn!("command timed out after 3s; outcome unverified");
            }
            play_tone(FeedbackTone::Error);
        }
        self.running_plan = None;
        self.state = EngineState::Idle;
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

    async fn start_plan(&mut self, plan: Plan, tier: &'static str, timings: StageTimings) {
        let max_steps = self.config.general.max_plan_steps.max(1);
        if plan.steps.len() > max_steps {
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
            plan,
            step_index: 0,
            deadline: Instant::now() + Duration::from_secs(timeout_secs),
            pinned_target_id: None,
            cancelled: false,
            tier,
            timings,
            ref_map: RefMap::default(),
        });
        self.advance_running_plan().await;
    }

    async fn advance_running_plan(&mut self) {
        self.state = EngineState::RunningPlan;

        loop {
            let Some(rp) = self.running_plan.as_ref() else {
                self.state = EngineState::Idle;
                return;
            };

            if rp.cancelled || rp.step_index >= rp.plan.steps.len() {
                let rp = self.running_plan.take().unwrap();
                self.status = "Done";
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
                self.state = EngineState::Idle;
                return;
            }

            if Instant::now() >= rp.deadline {
                warn!("RunningPlan exceeded wall-clock deadline");
                self.abort_active_plan("plan timed out");
                return;
            }

            let step = rp.plan.steps[rp.step_index].clone();
            let policy_start = Instant::now();
            let decision = self.policy.evaluate_step(&step);
            let policy_ms = policy_start.elapsed().as_millis();

            if let Some(rp) = self.running_plan.as_mut() {
                rp.timings.policy_ms += policy_ms;
            }

            match decision {
                PolicyDecision::RequireConfirm => {
                    self.status = "Type confirm or cancel";
                    self.state = EngineState::AwaitingConfirm {
                        until: tokio::time::Instant::now() + Duration::from_secs(15),
                    };
                    play_tone(FeedbackTone::Confirm);
                    warn!(
                        ?step,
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

    async fn confirm_plan(&mut self) {
        let EngineState::AwaitingConfirm { until } = self.state else {
            self.status = "Nothing to confirm";
            return;
        };
        // The paused plan owns the only copy of the action and its exact tab ID.
        let step = self
            .running_plan
            .as_ref()
            .filter(|p| {
                !p.cancelled && Instant::now() < p.deadline && tokio::time::Instant::now() < until
            })
            .and_then(|p| p.plan.steps.get(p.step_index))
            .cloned();
        let Some(step) = step else {
            self.abort_active_plan("pending confirmation expired");
            self.status = "Confirmation expired";
            return;
        };
        self.state = EngineState::RunningPlan;
        // User think time is outside the command budget. The original plan deadline still applies.
        let resume = async {
            if self.execute_current_step(step).await {
                self.advance_running_plan().await;
            }
        };
        if tokio::time::timeout(COMMAND_BUDGET, resume).await.is_err() {
            self.command_timeout();
        }
    }

    async fn execute_current_step(&mut self, step: Step) -> bool {
        let Some(rp) = self.running_plan.as_mut() else {
            self.state = EngineState::Idle;
            return false;
        };

        let driver_start = Instant::now();
        let pinned = rp.pinned_target_id.clone();
        let execution = self
            .drivers
            .execute_step(&step, pinned.as_deref(), &mut rp.ref_map);
        let Ok(res) = tokio::time::timeout_at(rp.deadline.into(), execution).await else {
            self.status = "Plan timed out - check the page";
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
                info!(step_index = rp.step_index, outcome = %detail, "step complete");
                true
            }
            Ok((_, ExecutionOutcome::Ignored(reason))) => {
                info!(reason = %reason, "step ignored");
                self.running_plan = None;
                self.state = EngineState::Idle;
                false
            }
            Err(e) => {
                if matches!(e, crate::error::DriverError::Unverified(_)) {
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

    async fn media_context(
        &mut self,
        goal: &str,
        surfaces: &[Surface],
        hint: Hint,
    ) -> Result<ExecutionOutcome, EngineError> {
        let lower = goal.to_ascii_lowercase();
        let mut candidates: Vec<_> = surfaces
            .iter()
            .filter(|s| {
                player::site(s)
                    .is_some_and(|host| hint.site.is_none_or(|expected| host == expected))
                    && (!(lower.contains("in brave") || lower.contains("in work"))
                        || s.workspace == Workspace::Work)
                    && (!(lower.contains("in chrome") || lower.contains("in personal"))
                        || s.workspace == Workspace::Personal)
            })
            .collect();
        if hint.home {
            let only_site = candidates
                .first()
                .and_then(|s| player::site(s))
                .filter(|host| candidates.iter().all(|s| player::site(s) == Some(*host)));
            candidates.retain(|s| reqwest::Url::parse(&s.location).is_ok_and(|u| u.path() == "/"));
            if candidates.is_empty() {
                let host = hint.site.or(only_site).ok_or_else(|| {
                    EngineError::Planner(
                        "name YouTube or YouTube Music, or open its homepage".into(),
                    )
                })?;
                let ws = if lower.contains("in brave") || lower.contains("in work") {
                    Workspace::Work
                } else {
                    Workspace::Personal
                };
                let cdp = self.drivers.browser(ws);
                let (id, _) = cdp
                    .open_or_navigate(&format!("https://{host}/"), Some(host))
                    .await?;
                return self.player_action(goal, &id, ws, hint).await;
            }
        }
        let surface = match candidates.as_slice() {
            [] => {
                return Err(EngineError::Planner(
                    "no matching YouTube player or home tab".into(),
                ))
            }
            [one] => *one,
            many if many.len() > 8 => {
                return Err(EngineError::Planner(
                    "too many possible players; specify a service and workspace".into(),
                ))
            }
            many => {
                // CDP's 'attached' flag does not mean foreground. Check live state.
                let mut best = None;
                let mut score = 0;
                for tab in many {
                    let rank =
                        player::probe(self.drivers.browser(tab.workspace), &tab.id, hint.speed)
                            .await
                            .unwrap_or(0);
                    if rank > score {
                        best = Some(*tab);
                        score = rank;
                    } else if rank == score {
                        best = None;
                    }
                }
                best.ok_or_else(|| {
                    EngineError::Planner("ambiguous player; focus it or name the service".into())
                })?
            }
        };
        self.player_action(goal, &surface.id, surface.workspace, hint)
            .await
    }

    async fn player_action(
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
        info!(site=%ctx.site, items=ctx.items.len(), inference_ms=start.elapsed().as_millis(),"player decision");
        self.perform_page_step(id, Step::Playback(action), RefMap::default())
            .await
    }

    async fn on_foreground(
        &mut self,
        goal: &str,
        window: &Foreground,
        media: bool,
    ) -> Result<ExecutionOutcome, EngineError> {
        let browser = self.drivers.browser(window.workspace);
        let tabs = browser.list_surfaces().await;
        let mut possible: Vec<_> = tabs.iter().filter(|tab| window.matches(tab)).collect();
        if possible.is_empty() {
            // Dynamic titles can change during typing. Require actual document focus.
            possible = tabs.iter().collect();
        }
        if possible.len() > 12 {
            return Err(EngineError::Planner(
                "name the site to narrow the tab list".into(),
            ));
        }
        // Try the last activated tab first, but require a fresh foreground signal.
        possible.sort_by_key(|tab| !tab.active);
        let mut found = None;
        for tab in possible {
            let rank = observe::foreground_rank(browser, &tab.id)
                .await
                .unwrap_or(0);
            if rank == 2 {
                found = Some(tab);
                break;
            }
            if rank == 1 && window.matches(tab) {
                if found.is_some() {
                    return Err(EngineError::Planner("multiple visible tabs match".into()));
                }
                found = Some(tab);
            }
        }
        let tab =
            found.ok_or_else(|| EngineError::Planner("could not identify active tab".into()))?;
        if media && player::site(tab).is_some() {
            let mut hint = Hint::from_goal(goal);
            hint.site = player::site(tab);
            if hint.home && reqwest::Url::parse(&tab.location).is_ok_and(|url| url.path() != "/") {
                let host = hint.site.unwrap();
                let (id, _) = browser
                    .open_or_navigate(&format!("https://{host}/"), Some(host))
                    .await?;
                return self.player_action(goal, &id, window.workspace, hint).await;
            }
            return self
                .player_action(goal, &tab.id, window.workspace, hint)
                .await;
        }
        self.page_action(goal, &tab.id, &tabs, true).await
    }

    async fn page_target<'a>(
        &self,
        goal: &str,
        surfaces: &'a [Surface],
    ) -> Result<&'a Surface, EngineError> {
        let lower = goal.to_ascii_lowercase();
        let words: Vec<_> = lower.split(|c: char| !c.is_alphanumeric()).collect();
        let work = words.contains(&"brave") || lower.contains("in work");
        let personal = words.contains(&"chrome") || lower.contains("in personal");
        let site = Hint::from_goal(goal).site;
        let padded = format!(" {lower} ");
        let alias = self
            .config
            .aliases
            .iter()
            .filter(|(key, _)| padded.contains(&format!(" {key} ")))
            .max_by_key(|(k, _)| k.len())
            .and_then(|(_, a)| reqwest::Url::parse(&a.url).ok())
            .and_then(|u| {
                u.host_str()
                    .map(|h| h.trim_start_matches("www.").to_owned())
            });
        let mut tabs = vec![];
        let mut named = vec![];
        for tab in surfaces {
            if (work && tab.workspace != Workspace::Work)
                || (personal && tab.workspace != Workspace::Personal)
            {
                continue;
            }
            let Ok(url) = reqwest::Url::parse(&tab.location) else {
                continue;
            };
            if !matches!(url.scheme(), "https" | "http") {
                continue;
            }
            let host = url.host_str().unwrap_or("").trim_start_matches("www.");
            if let Some(site) = site {
                if player::site(tab) != Some(site) {
                    continue;
                }
            } else if alias.as_ref().is_some_and(|h| h != host) {
                continue;
            }
            tabs.push(tab);
            if host
                .split('.')
                .rev()
                .skip(1)
                .any(|part| part.len() > 2 && words.contains(&part))
            {
                named.push(tab);
            }
        }
        if !named.is_empty() {
            tabs = named;
        }
        if let [tab] = tabs.as_slice() {
            return Ok(*tab);
        }
        let ambiguous =
            || EngineError::Planner("no unique visible tab; specify the site and workspace".into());
        if tabs.len() > 12 || tabs.is_empty() {
            return Err(ambiguous());
        }
        let mut best = None;
        let mut rank = 0;
        for tab in tabs {
            let current =
                observe::foreground_rank(self.drivers.browser(tab.workspace), &tab.id).await?;
            if current > rank {
                best = Some(tab);
                rank = current;
            } else if current == rank {
                best = None;
            }
        }
        best.ok_or_else(ambiguous)
    }

    async fn page_action(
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

    async fn perform_page_step(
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

    fn finish_page_action(
        &mut self,
        result: Result<ExecutionOutcome, EngineError>,
        start: Instant,
    ) {
        let total_ms = start.elapsed().as_millis();
        self.status = match &result {
            Ok(ExecutionOutcome::Done(_)) => "Done",
            Ok(ExecutionOutcome::Ignored(_)) => "No matching control",
            Err(EngineError::Driver(crate::error::DriverError::Unverified(_))) => {
                "Check the page - unverified"
            }
            Err(_) => "Could not complete",
        };
        match result {
            Ok(ExecutionOutcome::Done(detail)) => info!(total_ms,outcome=%detail,"page action"),
            Ok(ExecutionOutcome::Ignored(reason)) => {
                warn!(total_ms,%reason,"page action unsupported")
            }
            Err(EngineError::Driver(crate::error::DriverError::Unverified(reason))) => {
                warn!(total_ms,%reason,"page action unverified");
                play_tone(FeedbackTone::Error);
            }
            Err(e) => {
                warn!(total_ms,error=%e,"page action failed");
                play_tone(FeedbackTone::Error);
            }
        }
        self.state = EngineState::Idle;
    }
}

pub fn is_double_esc(last_esc: Option<Instant>, now: Instant) -> bool {
    last_esc
        .map(|prev| now.duration_since(prev) <= Duration::from_millis(400))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::observe::{AxRef, PageSnapshot};
    use crate::drivers::MockDriver;
    use crate::types::{Intent, MediaAction, Surface, Workspace};

    fn test_config() -> Config {
        Config::from_toml_str(include_str!("../config.example.toml")).unwrap()
    }

    fn test_engine(canned_responses: Vec<String>, surfaces: Vec<Surface>) -> (Engine, MockDriver) {
        let cfg = test_config();
        let mock = MockDriver::with_surfaces(surfaces);
        let drivers = DriverRegistry::new_mock(mock.clone());
        let planner = LlmPlanner::with_canned_responses(&cfg.planner, canned_responses);
        (Engine::new(cfg, drivers, planner), mock)
    }

    fn canned_chat(dto_json: &str) -> String {
        serde_json::json!({
            "choices": [{
                "finish_reason": "stop",
                "message": { "content": dto_json }
            }]
        })
        .to_string()
    }

    #[test]
    fn detects_double_esc_within_400ms() {
        let t0 = Instant::now();
        assert!(!is_double_esc(None, t0));
        assert!(is_double_esc(Some(t0), t0 + Duration::from_millis(250)));
        assert!(!is_double_esc(Some(t0), t0 + Duration::from_millis(500)));
    }

    #[tokio::test]
    async fn replay_tier0_alias_media_and_workspace_override() {
        let (mut engine, mock) = test_engine(vec![], vec![]);

        engine
            .handle_event(InputEvent::Utterance("pause music".into()))
            .await;
        engine
            .handle_event(InputEvent::Utterance("open gmail".into()))
            .await;
        engine
            .handle_event(InputEvent::Utterance("open gmail in brave".into()))
            .await;

        assert_eq!(engine.state, EngineState::Idle);
        assert_eq!(
            mock.executed_intents(),
            vec![
                Intent::Media {
                    command: MediaAction::Pause
                },
                Intent::Open {
                    workspace: Workspace::Personal,
                    target: "https://mail.google.com".into()
                },
                Intent::Open {
                    workspace: Workspace::Work,
                    target: "https://mail.google.com".into()
                },
            ]
        );
    }

    #[tokio::test]
    async fn replay_tier1_llm_routed_focus_and_draft_only() {
        let surfaces = vec![Surface {
            id: "personal:wa1".into(),
            workspace: Workspace::Personal,
            title: "WhatsApp".into(),
            location: "https://web.whatsapp.com/".into(),
            active: true,
        }];
        let canned = vec![
            canned_chat(r#"{"focus":"1"}"#),
            canned_chat(r#"{"draft":{"tab":"1","text":"on my way"}}"#),
        ];
        let (mut engine, mock) = test_engine(canned, surfaces);

        engine
            .handle_event(InputEvent::Utterance("switch to my whatsapp chat".into()))
            .await;
        engine
            .handle_event(InputEvent::Utterance("message whatsapp on my way".into()))
            .await;

        assert_eq!(engine.state, EngineState::Idle);
        assert_eq!(
            mock.executed_intents(),
            vec![
                Intent::Focus {
                    surface_id: "personal:wa1".into()
                },
                Intent::Draft {
                    workspace: Workspace::Personal,
                    surface_id: Some("personal:wa1".into()),
                    app_hint: None,
                    text: "on my way".into(),
                },
            ]
        );
    }

    fn work_tabs() -> Vec<Surface> {
        ["work:1", "work:2"]
            .into_iter()
            .map(|id| Surface {
                id: id.into(),
                workspace: Workspace::Work,
                title: id.into(),
                location: "https://github.com".into(),
                active: false,
            })
            .collect()
    }

    #[tokio::test]
    async fn daily_commands_need_no_model() {
        let (mut engine, mock) = test_engine(vec![], vec![]);
        for cmd in [
            "open GitHub",
            "please open GitHub",
            "search GitHub for rust",
            "pause",
        ] {
            engine.handle_event(InputEvent::Utterance(cmd.into())).await;
        }
        let steps = mock.executed_steps_list();
        assert_eq!(steps.len(), 4);
        for step in &steps[..2] {
            assert!(
                matches!(step,Step::Open{workspace:Workspace::Work,target,..} if target.trim_end_matches('/')=="https://github.com")
            );
        }
        assert!(matches!(&steps[2],Step::Open{target,..} if target.contains("github.com/search")));
        assert!(matches!(
            steps[3],
            Step::Media {
                command: MediaAction::Pause
            }
        ));
    }

    #[tokio::test]
    async fn explicit_search_preserves_player_words_in_query() {
        let (mut engine, mock) = test_engine(vec![], vec![]);
        for command in [
            "google how to speed up rust",
            "youtube search play second video",
            "make it 1.5x",
        ] {
            engine
                .handle_event(InputEvent::Utterance(command.into()))
                .await;
        }
        let steps = mock.executed_steps_list();
        assert_eq!(steps.len(), 2);
        assert!(
            matches!(&steps[0], Step::Open { target, .. } if target.ends_with("q=how%20to%20speed%20up%20rust"))
        );
        assert!(
            matches!(&steps[1], Step::Open { target, .. } if target.ends_with("search_query=play%20second%20video"))
        );
        assert!(Hint::for_context("make it 1.5x").unwrap().speed);
    }

    #[tokio::test]
    async fn llm_only_bypasses_recipes_and_reuses_the_chosen_plan() {
        let (engine, mock) = test_engine(
            vec![
                canned_chat(r#"{"play_yt_music":"A & B"}"#),
                canned_chat(r#"{"search_github":"a+b"}"#),
            ],
            vec![],
        );
        let mut engine = engine.with_llm_only(true);
        engine
            .handle_event(InputEvent::Utterance("play youtube music A & B".into()))
            .await;
        engine
            .handle_event(InputEvent::Utterance("search github for a+b".into()))
            .await;
        let steps = mock.executed_steps_list();
        assert_eq!(steps.len(), 3);
        assert!(matches!(&steps[0], Step::Open { target, .. }
            if target == "https://music.youtube.com/search?q=A%20%26%20B"));
        assert!(matches!(steps[1], Step::Playback(_)));
        assert!(
            matches!(&steps[2], Step::Open { target, workspace: Workspace::Work, .. }
            if target == "https://github.com/search?q=a%2Bb")
        );
    }

    #[tokio::test]
    async fn unknown_does_not_start_page_actions() {
        let (mut engine, mock) =
            test_engine(vec![canned_chat(r#"{"unknown":"ambiguous"}"#)], work_tabs());
        mock.push_snapshot(PageSnapshot {
            surface_id: "work:1".into(),
            url: String::new(),
            title: String::new(),
            refs: vec![],
        });
        engine
            .handle_event(InputEvent::Utterance("do it".into()))
            .await;
        assert_eq!(mock.snapshots.lock().unwrap().len(), 1);
        assert!(mock.executed_steps_list().is_empty());
    }

    #[tokio::test]
    async fn replay_close_confirmation_and_cancel() {
        let canned = vec![
            canned_chat(r#"{"close":"1"}"#),
            canned_chat(r#"{"close":"2"}"#),
        ];
        let (mut engine, mock) = test_engine(canned, work_tabs());

        engine
            .handle_event(InputEvent::Utterance("close work tab 1".into()))
            .await;
        assert!(matches!(engine.state, EngineState::AwaitingConfirm { .. }));
        assert!(mock.executed_intents().is_empty());

        engine.handle_event(InputEvent::Confirm).await;
        assert_eq!(engine.state, EngineState::Idle);
        assert_eq!(
            mock.executed_intents(),
            vec![Intent::Close {
                surface_id: "work:1".into()
            }]
        );

        engine
            .handle_event(InputEvent::Utterance("close work tab 2".into()))
            .await;
        assert!(matches!(engine.state, EngineState::AwaitingConfirm { .. }));
        engine.handle_event(InputEvent::Cancel).await;
        assert_eq!(engine.state, EngineState::Idle);
        assert_eq!(mock.executed_intents().len(), 1);
    }

    #[tokio::test]
    async fn replacement_or_expiry_invalidates_close() {
        let close = canned_chat(r#"{"close":"1"}"#);
        let unknown = canned_chat(r#"{"unknown":"unsupported"}"#);
        let (mut engine, mock) = test_engine(vec![close.clone(), unknown, close], work_tabs());
        engine
            .handle_event(InputEvent::Utterance("close tab".into()))
            .await;
        engine
            .handle_event(InputEvent::Utterance("do something strange".into()))
            .await;
        assert!(engine.running_plan.is_none());
        engine.confirm_plan().await;
        assert_eq!(engine.status, "Nothing to confirm");

        engine
            .handle_event(InputEvent::Utterance("close tab".into()))
            .await;
        engine.state = EngineState::AwaitingConfirm {
            until: tokio::time::Instant::now(),
        };
        engine.handle_event(InputEvent::Confirm).await;
        assert_eq!(engine.state, EngineState::Idle);
        assert!(engine.running_plan.is_none());
        assert!(mock.executed_steps_list().is_empty());
    }

    #[tokio::test]
    async fn replay_double_esc_resets_to_idle() {
        let canned = vec![canned_chat(r#"{"close":"1"}"#)];
        let (mut engine, mock) = test_engine(canned, work_tabs());

        engine
            .handle_event(InputEvent::Utterance("close tab".into()))
            .await;
        assert!(matches!(engine.state, EngineState::AwaitingConfirm { .. }));

        engine.handle_event(InputEvent::Cancel).await;
        engine.handle_event(InputEvent::Cancel).await;
        assert_eq!(engine.state, EngineState::Idle);
        assert!(engine.running_plan.is_none());
        assert!(mock.executed_intents().is_empty());
    }

    #[tokio::test]
    async fn plan_resumes_after_confirm_and_rejects_oversized_plans_up_front() {
        let (mut engine, mock) = test_engine(vec![], vec![]);
        let plan = Plan {
            goal: "pause-resume".into(),
            workspace: Workspace::Personal,
            steps: vec![
                Step::Open {
                    workspace: Workspace::Personal,
                    target: "https://example.com".into(),
                    reuse_domain: None,
                },
                Step::Close {
                    surface_id: "personal:mock1".into(),
                },
                Step::Media {
                    command: MediaAction::Play,
                },
            ],
        };

        engine
            .start_plan(plan, "test", StageTimings::default())
            .await;
        assert!(matches!(engine.state, EngineState::AwaitingConfirm { .. }));
        assert_eq!(mock.executed_steps_list().len(), 1);

        engine.handle_event(InputEvent::Confirm).await;
        assert_eq!(engine.state, EngineState::Idle);
        assert_eq!(mock.executed_steps_list().len(), 3);

        // Enforce max_steps stop
        let mut cfg = test_config();
        cfg.general.max_plan_steps = 2;
        let mock2 = MockDriver::with_surfaces(vec![]);
        let mut bounded = Engine::new(
            cfg.clone(),
            DriverRegistry::new_mock(mock2.clone()),
            LlmPlanner::with_canned_responses(&cfg.planner, vec![]),
        );
        let long_plan = Plan {
            goal: "too-long".into(),
            workspace: Workspace::Personal,
            steps: vec![
                Step::Media {
                    command: MediaAction::Play,
                },
                Step::Media {
                    command: MediaAction::Pause,
                },
                Step::Media {
                    command: MediaAction::Next,
                },
            ],
        };
        bounded
            .start_plan(long_plan, "test", StageTimings::default())
            .await;
        assert_eq!(bounded.state, EngineState::Idle);
        assert!(mock2.executed_steps_list().is_empty());
        assert_eq!(bounded.status, "Too many steps");
    }

    #[tokio::test]
    async fn timed_out_inference_returns_to_idle_without_replaying() {
        let (mut engine, mock) = test_engine(vec![], work_tabs());
        engine.planner.simulate_cold_start();
        engine
            .handle_event(InputEvent::Utterance("close tab".into()))
            .await;
        assert_eq!(engine.state, EngineState::Idle);
        assert_eq!(engine.status, "Timed out - check the page");
        engine.handle_event(InputEvent::Confirm).await;
        engine
            .handle_event(InputEvent::Utterance("pause".into()))
            .await;
        assert_eq!(
            mock.executed_steps_list(),
            vec![Step::Media {
                command: MediaAction::Pause
            }]
        );
    }

    #[tokio::test]
    async fn cancel_interrupts_inference_and_drops_queued_commands() {
        let (mut engine, mock) = test_engine(vec![], work_tabs());
        engine.planner.simulate_cold_start();
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(InputEvent::Utterance("close tab".into())).unwrap();
        let events = async move {
            tokio::task::yield_now().await;
            tx.send(InputEvent::Utterance("pause".into())).unwrap();
            tx.send(InputEvent::Cancel).unwrap();
            tx.send(InputEvent::Utterance("next".into())).unwrap();
        };
        tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(engine.run(rx), events);
        })
        .await
        .expect("cancel should interrupt a stalled model");
        assert_eq!(
            mock.executed_steps_list(),
            vec![Step::Media {
                command: MediaAction::Next
            }]
        );
    }

    #[tokio::test]
    async fn queued_confirmation_cannot_authorize_a_future_close() {
        let (engine, mock) = test_engine(vec![canned_chat(r#"{"close":"1"}"#)], work_tabs());
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(InputEvent::Utterance("close tab".into())).unwrap();
        tx.send(InputEvent::Confirm).unwrap();
        drop(tx);
        engine.run(rx).await;
        assert!(mock.executed_steps_list().is_empty());
    }

    #[tokio::test]
    async fn local_captions_do_not_wait_for_model_warmup() {
        let tab = work_tabs().remove(0);
        let (mut engine, mock) = test_engine(vec![], vec![tab.clone()]);
        engine.planner.simulate_cold_start();
        mock.push_snapshot(PageSnapshot {
            surface_id: tab.id,
            url: tab.location,
            title: tab.title,
            refs: vec![AxRef {
                ref_id: "@e1".into(),
                backend_node_id: 1,
                role: "button".into(),
                name: "CC".into(),
                state: observe::ControlState {
                    toggle: Some(false),
                    ..Default::default()
                },
            }],
        });
        engine
            .handle_event(InputEvent::Utterance("enable captions".into()))
            .await;
        assert!(engine.planner.warming_up());
        assert!(matches!(
            mock.executed_steps_list().as_slice(),
            [Step::Control {
                action: ControlAction::Toggle(true),
                ..
            }]
        ));
    }

    #[tokio::test]
    async fn menu_uses_one_refresh_and_fresh_ids() {
        let tab = Surface {
            id: "work:menu".into(),
            workspace: Workspace::Work,
            title: "Player".into(),
            location: "https://example.org/watch".into(),
            active: true,
        };
        let (mut engine, mock) = test_engine(
            vec![
                canned_chat(r#"{"action":"expand","ref_id":"@e1"}"#),
                canned_chat(r#"{"action":"toggle","ref_id":"@e25","text":"on"}"#),
            ],
            vec![tab.clone()],
        );
        for (name, state) in [
            (
                "Options",
                observe::ControlState {
                    expanded: Some(false),
                    popup: true,
                    ..Default::default()
                },
            ),
            (
                "Captions",
                observe::ControlState {
                    toggle: Some(false),
                    ..Default::default()
                },
            ),
        ] {
            mock.push_snapshot(PageSnapshot {
                surface_id: tab.id.clone(),
                url: tab.location.clone(),
                title: tab.title.clone(),
                refs: vec![AxRef {
                    ref_id: "@e1".into(),
                    backend_node_id: if state.popup { 1 } else { 2 },
                    role: "button".into(),
                    name: name.into(),
                    state,
                }],
            });
        }
        engine
            .handle_event(InputEvent::Utterance("enable captions".into()))
            .await;
        assert_eq!(
            mock.executed_steps_list(),
            vec![
                Step::Control {
                    ref_id: "@e1".into(),
                    action: ControlAction::Expand
                },
                Step::Control {
                    ref_id: "@e25".into(),
                    action: ControlAction::Toggle(true)
                }
            ]
        );
    }

    #[tokio::test]
    async fn page_executes_one_decision_without_model_confirmation() {
        let surfaces = vec![Surface {
            id: "personal:tab1".into(),
            workspace: Workspace::Personal,
            title: "Settings".into(),
            location: "https://example.com/settings".into(),
            active: true,
        }];
        let canned = vec![canned_chat(
            r#"{"action":"click","ref_id":"@e1","text":null,"reason":null}"#,
        )];
        let (mut engine, mock) = test_engine(canned, surfaces);
        let snap = PageSnapshot {
            surface_id: "personal:tab1".into(),
            url: "https://example.com/settings".into(),
            title: "Settings".into(),
            refs: vec![AxRef {
                ref_id: "@e1".into(),
                backend_node_id: 42,
                role: "link".into(),
                name: "Account".into(),
                state: Default::default(),
            }],
        };
        mock.push_snapshot(snap);

        engine
            .handle_event(InputEvent::Utterance("click account link".into()))
            .await;

        assert_eq!(engine.state, EngineState::Idle);
        assert_eq!(
            mock.executed_steps_list(),
            vec![Step::ClickRef {
                ref_id: "@e1".into()
            }]
        );
    }
}
