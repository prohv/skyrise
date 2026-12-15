use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::{error, info, warn};

use crate::config::Config;
use crate::drivers::DriverRegistry;
use crate::feedback::{play_tone, FeedbackTone};
#[cfg(feature = "voice")]
use crate::input::asr::AsrEngine;
#[cfg(feature = "voice")]
use crate::input::audio::AudioCapture;
use crate::input::InputEvent;
use crate::planner::LlmPlanner;
use crate::policy::{PolicyDecision, PolicyGate};
use crate::tier0::match_tier0;
use crate::types::{ExecutionOutcome, Intent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineState {
    Idle,
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    Listening,
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    Transcribing,
    Routing,
    AwaitingConfirm,
    Executing,
}

#[derive(Debug, Clone, Copy, Default)]
struct StageTimings {
    input_ms: u128,
    tier0_ms: u128,
    planner_ms: u128,
    policy_ms: u128,
}

pub struct Engine {
    config: Config,
    drivers: DriverRegistry,
    planner: LlmPlanner,
    policy: PolicyGate,
    pending_timings: Option<StageTimings>,
    state: EngineState,
    last_esc: Option<Instant>,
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
            pending_timings: None,
            state: EngineState::Idle,
            last_esc: None,
            #[cfg(feature = "voice")]
            voice: None,
        }
    }

    #[cfg(feature = "voice")]
    pub fn with_voice(mut self, audio: AudioCapture, asr: AsrEngine) -> Self {
        self.voice = Some(VoicePipeline { audio, asr });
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
                    self.policy.clear();
                    self.pending_timings = None;
                    self.state = EngineState::Idle;
                    play_tone(FeedbackTone::Cancel);
                    info!("confirmation timed out; returning to Idle");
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

    async fn handle_event(&mut self, event: InputEvent) {
        match event {
            InputEvent::Utterance(text) => {
                self.process_utterance(text, 0).await;
            }
            InputEvent::Confirm => {
                if self.state == EngineState::AwaitingConfirm {
                    if let Some(intent) = self.policy.take_confirmed() {
                        let timings = self.pending_timings.take().unwrap_or_default();
                        self.execute_intent(intent, "confirm", timings).await;
                    } else {
                        self.pending_timings = None;
                        self.state = EngineState::Idle;
                        play_tone(FeedbackTone::Cancel);
                        info!("pending confirmation expired");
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

                if double_esc || self.policy.has_pending() || self.state != EngineState::Idle {
                    self.policy.clear();
                    self.pending_timings = None;
                    self.state = EngineState::Idle;
                    play_tone(FeedbackTone::Cancel);
                    if double_esc {
                        info!("double-Esc kill switch triggered; reset to Idle");
                    } else {
                        info!("cancelled; state = Idle");
                    }
                }
            }
            InputEvent::PttPressed => {
                #[cfg(feature = "voice")]
                if let Some(voice) = self.voice.as_mut() {
                    if self.state == EngineState::Idle {
                        self.state = EngineState::Listening;
                        voice.audio.start_recording();
                        play_tone(FeedbackTone::Ready);
                    }
                }
            }
            InputEvent::PttReleased => {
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
                            // < min_clip_ms: discard silently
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

    async fn process_utterance(&mut self, utterance: String, input_ms: u128) {
        self.state = EngineState::Routing;

        let tier0_start = Instant::now();
        let tier0_hit = match_tier0(&utterance, &self.config.aliases);
        let tier0_ms = tier0_start.elapsed().as_millis();

        let (intent, tier, planner_ms) = if let Some(intent) = tier0_hit {
            (intent, "tier0", 0u128)
        } else {
            let plan_start = Instant::now();
            let surfaces = self.drivers.list_surfaces_for(&utterance).await;
            match self.planner.plan(&utterance, &surfaces).await {
                Ok(intent) => (intent, "tier1", plan_start.elapsed().as_millis()),
                Err(e) => {
                    let planner_ms = plan_start.elapsed().as_millis();
                    error!(
                        input_ms,
                        tier0_ms,
                        planner_ms,
                        error = %e,
                        "planner failed"
                    );
                    play_tone(FeedbackTone::Error);
                    self.state = EngineState::Idle;
                    return;
                }
            }
        };

        let policy_start = Instant::now();
        let decision = self.policy.evaluate(&intent);
        let policy_ms = policy_start.elapsed().as_millis();

        let timings = StageTimings {
            input_ms,
            tier0_ms,
            planner_ms,
            policy_ms,
        };

        match decision {
            PolicyDecision::ExecuteNow => {
                self.execute_intent(intent, tier, timings).await;
            }
            PolicyDecision::RequireConfirm => {
                self.pending_timings = Some(timings);
                self.state = EngineState::AwaitingConfirm;
                play_tone(FeedbackTone::Confirm);
                warn!(
                    input_ms,
                    tier0_ms,
                    planner_ms,
                    policy_ms,
                    ?intent,
                    "CONFIRM REQUIRED: press confirm hotkey (or type 'confirm') or Esc to cancel"
                );
            }
        }
    }

    async fn execute_intent(&mut self, intent: Intent, tier: &str, timings: StageTimings) {
        self.state = EngineState::Executing;
        let driver_start = Instant::now();

        match self.drivers.execute(&intent).await {
            Ok(ExecutionOutcome::Done(detail)) => {
                let driver_ms = driver_start.elapsed().as_millis();
                let total_ms = timings.input_ms
                    + timings.tier0_ms
                    + timings.planner_ms
                    + timings.policy_ms
                    + driver_ms;
                info!(
                    input_ms = timings.input_ms,
                    tier0_ms = timings.tier0_ms,
                    planner_ms = timings.planner_ms,
                    policy_ms = timings.policy_ms,
                    driver_ms,
                    total_ms,
                    tier,
                    outcome = %detail,
                    "command complete"
                );
            }
            Ok(ExecutionOutcome::Ignored(reason)) => {
                let driver_ms = driver_start.elapsed().as_millis();
                let total_ms = timings.input_ms
                    + timings.tier0_ms
                    + timings.planner_ms
                    + timings.policy_ms
                    + driver_ms;
                info!(
                    input_ms = timings.input_ms,
                    tier0_ms = timings.tier0_ms,
                    planner_ms = timings.planner_ms,
                    policy_ms = timings.policy_ms,
                    driver_ms,
                    total_ms,
                    tier,
                    reason = %reason,
                    "command ignored"
                );
            }
            Err(e) => {
                let driver_ms = driver_start.elapsed().as_millis();
                play_tone(FeedbackTone::Error);
                error!(
                    input_ms = timings.input_ms,
                    tier0_ms = timings.tier0_ms,
                    planner_ms = timings.planner_ms,
                    policy_ms = timings.policy_ms,
                    driver_ms,
                    tier,
                    error = %e,
                    "command execution failed"
                );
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
    use crate::drivers::MockDriver;
    use crate::types::{MediaAction, Surface, Workspace};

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
            canned_chat(r#"{"action":"focus","surface_id":"personal:wa1"}"#),
            canned_chat(
                r#"{"action":"draft","workspace":"personal","app_hint":"whatsapp","text":"on my way"}"#,
            ),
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
                    surface_id: None,
                    app_hint: Some("whatsapp".into()),
                    text: "on my way".into(),
                },
            ]
        );
    }

    #[tokio::test]
    async fn replay_close_confirmation_and_cancel() {
        let canned = vec![
            canned_chat(r#"{"action":"close","surface_id":"work:1"}"#),
            canned_chat(r#"{"action":"close","surface_id":"work:2"}"#),
        ];
        let (mut engine, mock) = test_engine(canned, vec![]);

        // First close: paused in AwaitingConfirm, then confirmed.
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

        // Second close: cancelled via Esc without executing.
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
        let canned = vec![canned_chat(r#"{"action":"close","surface_id":"personal:9"}"#)];
        let (mut engine, mock) = test_engine(canned, vec![]);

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
}
