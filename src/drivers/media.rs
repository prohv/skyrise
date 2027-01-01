use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;

use crate::error::DriverError;
use crate::types::{ExecutionOutcome, MediaAction};

#[derive(Debug, Default, Clone)]
pub struct GsmtcMediaDriver;

impl GsmtcMediaDriver {
    pub async fn execute(&self, action: MediaAction) -> Result<ExecutionOutcome, DriverError> {
        tokio::task::spawn_blocking(move || execute_blocking(action))
            .await
            .map_err(|e| DriverError::ActionFailed(format!("GSMTC task join error: {e}")))?
    }
}

fn execute_blocking(action: MediaAction) -> Result<ExecutionOutcome, DriverError> {
    super::native::keep_mta_alive()
        .map_err(|_| DriverError::Unavailable("Windows MTA unavailable".into()))?;
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .map_err(|e| DriverError::Unavailable(format!("GSMTC RequestAsync failed: {e}")))?
        .join()
        .map_err(|e| DriverError::Unavailable(format!("GSMTC session manager error: {e}")))?;

    let session = match manager.GetCurrentSession() {
        Ok(s) => s,
        Err(_) => {
            return Ok(ExecutionOutcome::Ignored(
                "No active media session".to_string(),
            ))
        }
    };

    let op = match action {
        MediaAction::Play => session.TryPlayAsync(),
        MediaAction::Pause => session.TryPauseAsync(),
        MediaAction::Toggle => session.TryTogglePlayPauseAsync(),
        MediaAction::Next => session.TrySkipNextAsync(),
        MediaAction::Previous => session.TrySkipPreviousAsync(),
    }
    .map_err(|e| DriverError::ActionFailed(format!("GSMTC command failed: {e}")))?;

    let ok = op
        .join()
        .map_err(|e| DriverError::ActionFailed(format!("GSMTC operation error: {e}")))?;

    if ok {
        Ok(ExecutionOutcome::Done(format!("media:{action:?}")))
    } else {
        Ok(ExecutionOutcome::Ignored(format!(
            "Media session declined {action:?}"
        )))
    }
}
