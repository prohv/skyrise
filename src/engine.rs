use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::{error, info, warn};

use crate::config::Config;
use crate::drivers::observe::RefMap;
use crate::drivers::player::{self, Hint};
use crate::drivers::DriverRegistry;
use crate::error::EngineError;
use crate::feedback::{play_tone, FeedbackTone};
#[cfg(feature = "voice")]
use crate::input::asr::AsrEngine;
#[cfg(feature = "voice")]
use crate::input::audio::AudioCapture;
use crate::input::InputEvent;
use crate::planner::{LlmPlanner, Route};
use crate::policy::{validate_tier2_action, PolicyDecision, PolicyGate};
use crate::recipes::match_recipe;
use crate::templates::match_template;
use crate::tier0::match_tier0;
use crate::types::{ExecutionOutcome, Plan, Step, Surface, Workspace};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineState {
    Idle,
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    Listening,
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    Transcribing,
    Routing,
    RunningPlan,
    AwaitingConfirm,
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
    pub max_steps: usize,
    pub deadline: Instant,
    pub pinned_target_id: Option<String>,
    pub cancelled: bool,
    tier: &'static str,
    timings: StageTimings,
    ref_map: RefMap,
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

        loop {
            let confirm_sleep = async {
                match self.policy.next_expiry() {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };

            tokio::select! {
                biased;

                _ = tokio::signal::ctrl_c() => {
                    info!("Ctrl+C received, shutting down cleanly");
                    break;
                }

                _ = confirm_sleep, if self.state == EngineState::AwaitingConfirm => {
                    self.abort_active_plan("confirmation timed out; returning to Idle");
                }

                maybe_event = rx.recv() => {
                    let Some(event) = maybe_event else {
                        info!("input channel closed, shutting down");
                        break;
                    };
                    self.handle_event(event).await;
                }
            }
        }
    }

    pub async fn handle_event(&mut self, event: InputEvent) {
        match event {
            InputEvent::Utterance(text) => {
                self.process_utterance(text, 0).await;
            }
            InputEvent::Confirm => {
                if self.state == EngineState::AwaitingConfirm {
                    if let Some(step) = self.policy.take_confirmed_step() {
                        self.resume_confirmed_step(step).await;
                    } else {
                        self.abort_active_plan("pending confirmation expired");
                    }
                }
            }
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

                if double_esc
                    || self.policy.has_pending()
                    || self.running_plan.is_some()
                    || self.state != EngineState::Idle
                {
                    if let Some(rp) = self.running_plan.as_mut() {
                        rp.cancelled = true;
                        rp.ref_map.clear();
                    }
                    self.policy.clear();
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
                                    self.process_utterance(text, asr_ms).await;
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
        self.policy.clear();
        self.running_plan = None;
        self.state = EngineState::Idle;
        play_tone(FeedbackTone::Cancel);
        info!("{msg}");
    }

    async fn process_utterance(&mut self, utterance: String, input_ms: u128) {
        self.state = EngineState::Routing;
        let tier0_start = Instant::now();

        let context = Hint::for_context(&utterance);
        if !self.llm_only && context.is_none() {
            let matched = match_tier0(&utterance, &self.config.aliases)
                .map(|intent| (Plan::from(intent), "tier0"))
                .or_else(|| {
                    match_template(&utterance, &self.config.templates).map(|plan| (plan, "tier1a"))
                })
                .or_else(|| {
                    match_recipe(&utterance, &self.config.templates).map(|plan| (plan, "tier1b"))
                });
            if let Some((plan, tier)) = matched {
                let timings = StageTimings {
                    input_ms,
                    tier0_ms: tier0_start.elapsed().as_millis(),
                    ..Default::default()
                };
                if plan.steps.iter().any(|s| matches!(s, Step::Playback(_))) {
                    if tokio::time::timeout(
                        Duration::from_millis(3000),
                        self.start_plan(plan, tier, timings),
                    )
                    .await
                    .is_err()
                    {
                        self.command_timeout();
                    }
                } else {
                    self.start_plan(plan, tier, timings).await;
                }
                return;
            }
        }

        let tier0_ms = tier0_start.elapsed().as_millis();
        // One wall-clock budget shared by discovery, inference, action and verification.
        if tokio::time::timeout(
            Duration::from_millis(3000),
            self.route_command(&utterance, context, input_ms, tier0_ms),
        )
        .await
        .is_err()
        {
            self.command_timeout();
        }
    }

    fn command_timeout(&mut self) {
        if self.planner.warming_up() {
            warn!("model still warming up; retry when LLM router ready");
        } else {
            warn!("command timed out after 3s; outcome unverified");
        }
        self.running_plan = None;
        self.policy.clear();
        self.state = EngineState::Idle;
        play_tone(FeedbackTone::Error);
    }

    async fn route_command(
        &mut self,
        utterance: &str,
        context: Option<Hint>,
        input_ms: u128,
        tier0_ms: u128,
    ) {
        let plan_start = Instant::now();
        if let Err(e) = self.planner.wait_for_startup().await {
            error!(error = %e, "model initialization failed");
            self.state = EngineState::Idle;
            return;
        }
        let surfaces = self.drivers.list_surfaces_for(utterance).await;
        if let Some(hint) = context {
            let result = self.media_context(utterance, &surfaces, hint).await;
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
                info!(reason = %reason, "unsupported command");
                self.state = EngineState::Idle;
            }
            Ok(Route::Page(id)) => {
                let result = self.page_action(utterance, &id, &surfaces).await;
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
        let timeout_secs = self.config.general.plan_timeout_secs.max(1);
        self.running_plan = Some(RunningPlan {
            plan,
            step_index: 0,
            max_steps,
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

            if rp.step_index >= rp.max_steps {
                warn!(max_steps = rp.max_steps, "RunningPlan hit max_steps limit");
                self.abort_active_plan("plan stopped at max_steps");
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
                    self.state = EngineState::AwaitingConfirm;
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

    async fn resume_confirmed_step(&mut self, step: Step) {
        self.state = EngineState::RunningPlan;
        if self.execute_current_step(step).await {
            self.advance_running_plan().await;
        }
    }

    async fn execute_current_step(&mut self, step: Step) -> bool {
        let Some(rp) = self.running_plan.as_mut() else {
            self.state = EngineState::Idle;
            return false;
        };

        let driver_start = Instant::now();
        let pinned = rp.pinned_target_id.clone();
        let res = self
            .drivers
            .execute_step(&step, pinned.as_deref(), &mut rp.ref_map)
            .await;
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

    async fn page_action(
        &mut self,
        goal: &str,
        id: &str,
        surfaces: &[Surface],
    ) -> Result<ExecutionOutcome, EngineError> {
        let surface = surfaces
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| EngineError::Planner("missing selected tab".into()))?;
        let hint = Hint::from_goal(goal);
        if player::site(surface).is_some()
            && (hint.speed || hint.home || goal.to_lowercase().contains("play"))
        {
            return self.player_action(goal, id, surface.workspace, hint).await;
        }
        let snapshot = self.drivers.snapshot_surface(id).await?.relevant(goal, 0);
        if snapshot.surface_id != id || snapshot.refs.is_empty() {
            return Err(EngineError::Planner("no usable page controls".into()));
        }
        let refs = RefMap::from_snapshot(&snapshot);
        let dto = self.planner.plan_tier2_step(goal, &snapshot).await?;
        let step = validate_tier2_action(&dto, Some(id), &refs)
            .map_err(EngineError::Planner)?
            .ok_or_else(|| {
                EngineError::Planner(dto.reason.unwrap_or_else(|| "no safe page action".into()))
            })?;
        self.perform_page_step(id, step, refs).await
    }

    async fn perform_page_step(
        &mut self,
        id: &str,
        step: Step,
        mut refs: RefMap,
    ) -> Result<ExecutionOutcome, EngineError> {
        if self.policy.evaluate_step(&step) != PolicyDecision::ExecuteNow {
            self.policy.clear();
            return Err(EngineError::Planner(
                "page action requires confirmation".into(),
            ));
        }
        self.state = EngineState::RunningPlan;
        let (_, outcome) = self
            .drivers
            .execute_step(&step, Some(id), &mut refs)
            .await?;
        Ok(outcome)
    }

    fn finish_page_action(
        &mut self,
        result: Result<ExecutionOutcome, EngineError>,
        start: Instant,
    ) {
        let total_ms = start.elapsed().as_millis();
        match result {
            Ok(ExecutionOutcome::Done(detail)) => info!(total_ms,outcome=%detail,"page action"),
            Ok(ExecutionOutcome::Ignored(reason)) => warn!(total_ms,%reason,"page action ignored"),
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
        assert_eq!(engine.state, EngineState::AwaitingConfirm);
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
        assert_eq!(engine.state, EngineState::AwaitingConfirm);
        engine.handle_event(InputEvent::Cancel).await;
        assert_eq!(engine.state, EngineState::Idle);
        assert_eq!(mock.executed_intents().len(), 1);
    }

    #[tokio::test]
    async fn replay_double_esc_resets_to_idle() {
        let canned = vec![canned_chat(r#"{"close":"1"}"#)];
        let (mut engine, mock) = test_engine(canned, work_tabs());

        engine
            .handle_event(InputEvent::Utterance("close tab".into()))
            .await;
        assert_eq!(engine.state, EngineState::AwaitingConfirm);

        engine.handle_event(InputEvent::Cancel).await;
        engine.handle_event(InputEvent::Cancel).await;
        assert_eq!(engine.state, EngineState::Idle);
        assert!(!engine.policy.has_pending());
        assert!(mock.executed_intents().is_empty());
    }

    #[tokio::test]
    async fn running_plan_pauses_on_confirm_resumes_and_stops_at_max_steps() {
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
        assert_eq!(engine.state, EngineState::AwaitingConfirm);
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
        assert_eq!(mock2.executed_steps_list().len(), 2);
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
        let canned = vec![
            canned_chat(r#"{"page":"1"}"#),
            canned_chat(r#"{"action":"click","ref_id":"@e1","text":null,"reason":null}"#),
        ];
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
