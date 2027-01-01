//! Coordinate input, cancellation and the lifetime of a single active command.
mod content;
mod execution;
mod navigation;
mod page;
mod routing;
mod session;
mod state;
mod targeting;
mod visual;
mod windows;
pub use visual::VisionMode;
#[cfg(test)]
mod tests;

use std::time::Instant;

use tokio::sync::mpsc;
#[cfg(feature = "voice")]
use tracing::error;
use tracing::{info, warn};

use self::execution::RunningPlan;
use self::state::{is_double_esc, EngineState};
use crate::config::Config;
use crate::drivers::DriverRegistry;
use crate::feedback::{play_tone, FeedbackTone};
#[cfg(feature = "voice")]
use crate::input::asr::AsrEngine;
#[cfg(feature = "voice")]
use crate::input::audio::AudioCapture;
use crate::input::InputEvent;
use crate::planner::LlmPlanner;
use crate::policy::PolicyGate;
use crate::types::Workspace;

const MAX_PENDING_COMMANDS: usize = 16;

pub struct Engine {
    active_scope: Option<Workspace>,
    config: Config,
    drivers: DriverRegistry,
    planner: LlmPlanner,
    policy: PolicyGate,
    running_plan: Option<RunningPlan>,
    state: EngineState,
    last_esc: Option<Instant>,
    llm_only: bool,
    session: session::Session,
    page_origin: Option<crate::input::foreground::Foreground>,
    command_clock: Option<(
        tokio::time::Instant,
        tokio::sync::watch::Sender<tokio::time::Instant>,
    )>,
    native_reply: Option<String>,
    status: &'static str,
    timeout_stage: &'static str,
    vision_mode: VisionMode,
    prediction: Option<crate::drivers::dom::Prediction>,
    vision_ms: Option<u128>,
    #[cfg(feature = "voice")]
    voice: Option<VoicePipeline>,
}

#[cfg(feature = "voice")]
struct VoicePipeline {
    audio: AudioCapture,
    asr: AsrEngine,
}

impl Engine {
    pub fn new(config: Config, drivers: DriverRegistry, planner: LlmPlanner) -> Self {
        let policy = PolicyGate::new(config.general.confirm_close);
        Self {
            active_scope: None,
            config,
            drivers,
            planner,
            policy,
            running_plan: None,
            state: EngineState::Idle,
            last_esc: None,
            llm_only: false,
            session: session::Session::default(),
            page_origin: None,
            command_clock: None,
            native_reply: None,
            status: "Ready",
            timeout_stage: "Command timed out",
            vision_mode: VisionMode::Off,
            prediction: None,
            vision_ms: None,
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

                maybe_event = async {
                    match pending.pop_front() {
                        Some(event) => Some(event),
                        None => rx.recv().await,
                    }
                } => {
                    let Some(event) = maybe_event else {
                        info!("input channel closed, shutting down");
                        break;
                    };
                    // Keep receiving cancellation while inference or CDP is in flight.
                    let cancelled = {
                        let work = self.handle_event(event);
                        tokio::pin!(work);
                        let mut open = true;
                        loop {
                            tokio::select! {
                                biased;
                                _ = tokio::signal::ctrl_c() => return,
                                next = rx.recv(), if open => match next {
                                    Some(InputEvent::Cancel) => break true,
                                    // Never queue consent before the user sees a prompt.
                                    Some(InputEvent::Confirm) => continue,
                                    Some(InputEvent::Overlay(text, _, reply)) if text.eq_ignore_ascii_case("confirm") => {
                                        reply.show("Wait for confirmation prompt");
                                    }
                                    Some(InputEvent::Overlay(_, _, reply)) if pending.len() >= MAX_PENDING_COMMANDS => {
                                        reply.show("Command queue is full");
                                    }
                                    Some(InputEvent::Utterance(_)) if pending.len() >= MAX_PENDING_COMMANDS => {
                                        tracing::debug!(target:"skyrise::stages", rejection = "queue_full", "command dropped");
                                    }
                                    Some(event) => pending.push_back(event),
                                    None => open = false,
                                },
                                _ = &mut work => break false,
                            }
                        }
                    };
                    if cancelled {
                        pending.clear();
                        self.prediction = None;
                        self.vision_ms = None;
                        self.handle_event(InputEvent::Cancel).await;
                    }
                }
            }
        }
    }

    async fn handle_event(&mut self, event: InputEvent) {
        self.native_reply = None;
        let text_event = matches!(event, InputEvent::Utterance(_) | InputEvent::Confirm);
        match event {
            InputEvent::Overlay(text, origin, reply) => {
                self.vision_ms = None;
                self.status = "Could not complete";
                match text.to_ascii_lowercase().as_str() {
                    "confirm" => self.confirm_plan().await,
                    _ => self.process_utterance(text, 0, origin).await,
                }
                if let Some(reply_text) = self.native_reply.take() {
                    reply.show(reply_text);
                } else if let Some(ms) = self.vision_ms.take() {
                    reply.show(format!(
                        "{} | {:?} {} ms",
                        self.status, self.vision_mode, ms
                    ));
                } else {
                    reply.show(self.status);
                }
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
                    self.status = if self.state == EngineState::RunningPlan {
                        "Cancelled - check the page"
                    } else {
                        "Cancelled"
                    };
                    self.running_plan = None;
                    self.page_origin = None;
                    self.command_clock = None;
                    self.planner.end_command();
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
                    let Some(voice) = self.voice.as_mut() else {
                        self.state = EngineState::Idle;
                        return;
                    };
                    match voice.audio.stop_and_take_16khz_mono() {
                        Ok(Some(samples)) => {
                            self.state = EngineState::Transcribing;
                            let asr_start = Instant::now();
                            let asr = voice.asr.clone();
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
                        Ok(None) => {
                            self.state = EngineState::Idle;
                        }
                        Err(e) => {
                            error!(error = %e, "audio capture failed");
                            play_tone(FeedbackTone::Error);
                            self.state = EngineState::Idle;
                        }
                    }
                }
            }
        }
        if text_event {
            if let Some(reply) = self.native_reply.take() {
                println!(
                    "{}",
                    reply
                        .chars()
                        .filter(|c| !c.is_control())
                        .collect::<String>()
                );
            }
        }
    }

    fn abort_active_plan(&mut self, msg: &str) {
        self.running_plan = None;
        self.state = EngineState::Idle;
        play_tone(FeedbackTone::Cancel);
        info!("{msg}");
    }

    fn command_timeout(&mut self) {
        let connecting = self.drivers.connecting();
        if connecting {
            self.status = "Allow browser access, then retry";
            warn!("browser connection pending; approve access and retry when ready");
        } else {
            self.status = if self.state == EngineState::Routing {
                if self.planner.warming_up() {
                    "Model still warming up"
                } else {
                    self.timeout_stage
                }
            } else {
                "Timed out - check the page"
            };
            if self.planner.warming_up() {
                warn!("model still warming up; retry when LLM router ready");
            } else {
                warn!("command timed out; check the page before retrying");
            }
            play_tone(FeedbackTone::Error);
        }
        self.running_plan = None;
        self.state = EngineState::Idle;
    }
}
