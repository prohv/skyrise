use thiserror::Error;

/// Errors returned by transport and OS drivers.
#[derive(Debug, Error)]
pub enum DriverError {
    #[error("driver unavailable: {0}")]
    Unavailable(String),

    #[error("target not found: {0}")]
    NotFound(String),

    #[error("action failed: {0}")]
    ActionFailed(String),

    #[error("outcome unverified: {0}")]
    Unverified(String),

    #[error("content layout changed before dispatch")]
    StaleLayout,

    #[error("transport error: {0}")]
    Transport(String),

    #[error("session detached: {0}")]
    SessionDetached(String),
}

/// Top-level daemon engine errors.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("could not verify the original browser tab")]
    StaleContext,

    #[error("configuration error: {0}")]
    Config(String),

    #[error("planner error: {0}")]
    Planner(String),

    #[error("input error: {0}")]
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    Input(String),

    #[error(transparent)]
    Driver(#[from] DriverError),
}
