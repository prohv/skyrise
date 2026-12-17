//! Command states and timing shared by routing and execution.
use std::time::{Duration, Instant};

pub(super) const COMMAND_BUDGET: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EngineState {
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
pub(super) struct StageTimings {
    pub(super) input_ms: u128,
    pub(super) tier0_ms: u128,
    pub(super) planner_ms: u128,
    pub(super) policy_ms: u128,
    pub(super) driver_ms: u128,
}

pub(super) fn is_double_esc(last_esc: Option<Instant>, now: Instant) -> bool {
    last_esc
        .map(|prev| now.duration_since(prev) <= Duration::from_millis(400))
        .unwrap_or(false)
}
