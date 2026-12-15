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

pub struct Engine {
    config: Config,
    drivers: DriverRegistry,
    planner: LlmPlanner,
    policy: PolicyGate,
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
                        self.execute_intent(intent, 0, "confirm", 0).await;
                    } else {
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

    async fn process_utterance(&mut self, utterance: String, asr_ms: u128) {
        let total_start = Instant::now();
        self.state = EngineState::Routing;

        let (intent, tier, plan_ms) = if let Some(intent) =
            match_tier0(&utterance, &self.config.aliases)
        {
            (intent, "tier0", 0u128)
        } else {
            let plan_start = Instant::now();
            let surfaces = self.drivers.list_surfaces_for(&utterance).await;
            match self.planner.plan(&utterance, &surfaces).await {
                Ok(intent) => (intent, "tier1", plan_start.elapsed().as_millis()),
                Err(e) => {
                    error!(error = %e, "planner failed");
                    play_tone(FeedbackTone::Error);
                    self.state = EngineState::Idle;
                    return;
                }
            }
        };

        match self.policy.evaluate(&intent) {
            PolicyDecision::ExecuteNow => {
                let total_before_exec = total_start.elapsed().as_millis();
                self.execute_intent(intent, asr_ms, tier, plan_ms).await;
                let _ = total_before_exec;
            }
            PolicyDecision::RequireConfirm => {
                self.state = EngineState::AwaitingConfirm;
                play_tone(FeedbackTone::Confirm);
                warn!(
                    ?intent,
                    "CONFIRM REQUIRED: press confirm hotkey (or type 'confirm') or Esc to cancel"
                );
            }
        }
    }

    async fn execute_intent(&mut self, intent: Intent, asr_ms: u128, tier: &str, plan_ms: u128) {
        self.state = EngineState::Executing;
        let exec_start = Instant::now();

        match self.drivers.execute(&intent).await {
            Ok(ExecutionOutcome::Done(detail)) => {
                let exec_ms = exec_start.elapsed().as_millis();
                let total_ms = asr_ms + plan_ms + exec_ms;
                info!(
                    asr_ms,
                    tier,
                    plan_ms,
                    exec_ms,
                    total_ms,
                    outcome = %detail,
                    "command complete"
                );
            }
            Ok(ExecutionOutcome::Ignored(reason)) => {
                let exec_ms = exec_start.elapsed().as_millis();
                let total_ms = asr_ms + plan_ms + exec_ms;
                info!(
                    asr_ms,
                    tier,
                    plan_ms,
                    exec_ms,
                    total_ms,
                    reason = %reason,
                    "command ignored"
                );
            }
            Err(e) => {
                let exec_ms = exec_start.elapsed().as_millis();
                play_tone(FeedbackTone::Error);
                error!(
                    asr_ms,
                    tier,
                    plan_ms,
                    exec_ms,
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

    #[test]
    fn detects_double_esc_within_400ms() {
        let t0 = Instant::now();
        assert!(!is_double_esc(None, t0));
        assert!(is_double_esc(Some(t0), t0 + Duration::from_millis(250)));
        assert!(!is_double_esc(Some(t0), t0 + Duration::from_millis(500)));
    }
}
