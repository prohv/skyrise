//! Command states and timing shared by routing and execution.
use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use crate::config::CommandLimits;

#[derive(Debug, Clone, Copy)]
pub(super) enum CommandClass {
    Shortcut,
    Simple,
    Page,
    Visual,
    MultiStep,
}

impl CommandClass {
    pub(super) fn limits(self, config: &CommandLimits) -> (Duration, usize) {
        let (ms, models) = match self {
            Self::Shortcut => (config.shortcut_ms, 0),
            Self::Simple => (config.simple_ms, config.simple_model_calls),
            Self::Page => (config.page_ms, config.page_model_calls),
            Self::Visual => (config.visual_ms, config.visual_model_calls),
            Self::MultiStep => (config.multi_step_ms, config.multi_step_model_calls),
        };
        (Duration::from_millis(ms.clamp(1, 60_000)), models.min(3))
    }
}

pub(super) fn opaque_tab(id: &str) -> u64 {
    static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    KEY.hash_one(id)
}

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
