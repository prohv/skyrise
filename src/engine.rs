use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::{error, info, warn};

use crate::config::Config;
use crate::drivers::DriverRegistry;
use crate::feedback::{play_tone, FeedbackTone};
use crate::input::InputEvent;
use crate::planner::LlmPlanner;
use crate::policy::{PolicyDecision, PolicyGate};
use crate::tier0::match_tier0;
use crate::types::{ExecutionOutcome, Intent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineState {
    Idle,
    Listening,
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
}

impl Engine {
    pub fn new(config: Config, drivers: DriverRegistry, planner: LlmPlanner) -> Self {
        Self {
            config,
            drivers,
            planner,
            policy: PolicyGate::default(),
            state: EngineState::Idle,
        }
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
                if self.policy.has_pending() || self.state != EngineState::Idle {
                    self.policy.clear();
                    self.state = EngineState::Idle;
                    play_tone(FeedbackTone::Cancel);
                    info!("cancelled; state = Idle");
                }
            }
            InputEvent::PttPressed | InputEvent::PttReleased => {
                // Handled when voice feature is active (Milestone 2).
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
            let surfaces = self.drivers.list_all_surfaces().await;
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
                play_tone(FeedbackTone::Done);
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

#[allow(dead_code)]
pub fn is_double_esc(last_esc: Option<Instant>, now: Instant) -> bool {
    last_esc
        .map(|prev| now.duration_since(prev) <= Duration::from_millis(400))
        .unwrap_or(false)
}
