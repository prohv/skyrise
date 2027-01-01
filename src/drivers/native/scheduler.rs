use super::*;
use std::sync::Mutex;
use windows::core::HRESULT;

// Keep the lock inside the blocking worker. A timeout can drop the future
// while Windows is still servicing an already dispatched call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resource {
    Desktop,
    Audio,
    Clipboard,
    Files,
    Notification,
    Network,
    Power,
    Display,
}
static LOCKS: [Mutex<()>; 8] = [const { Mutex::new(()) }; 8];
impl Action {
    fn resource(&self) -> Resource {
        match self {
            Self::Window(..)
            | Self::Ui(..)
            | Self::App(_)
            | Self::Input(..)
            | Self::Screen(_)
            | Self::System(system::Command::Lock)
            | Self::Display(display::Command::Brightness(_)) => Resource::Desktop,
            Self::Audio(_) => Resource::Audio,
            Self::Clipboard(_) => Resource::Clipboard,
            Self::Files(_) => Resource::Files,
            Self::Notification(_) => Resource::Notification,
            Self::Network(_) => Resource::Network,
            Self::System(_) => Resource::Power,
            Self::Display(_) => Resource::Display,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParallelReads(Vec<Action>);
impl ParallelReads {
    pub fn new(actions: Vec<Action>) -> Option<Self> {
        if !(2..=5).contains(&actions.len()) {
            return None;
        }
        for (i, a) in actions.iter().enumerate() {
            if a.risk() != RiskTier::Read
                || actions[..i].iter().any(|b| a.resource() == b.resource())
            {
                return None;
            }
        }
        Some(Self(actions))
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub(super) async fn run(&self) -> Result<String, DriverError> {
        let results = futures_util::future::join_all(self.0.iter().cloned().map(run)).await;
        Ok(results
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?
            .join(" | "))
    }
}
struct AbortQueued(tokio::task::AbortHandle);
impl Drop for AbortQueued {
    fn drop(&mut self) {
        self.0.abort()
    }
}
fn retryable(action: &Action, code: HRESULT) -> bool {
    // RPC_E_CALL_REJECTED and RPC_E_SERVERCALL_RETRYLATER.
    action.risk() == RiskTier::Read && matches!(code.0 as u32, 0x80010001 | 0x8001010A)
}
pub(super) async fn run(action: Action) -> Result<String, DriverError> {
    let resource = action.resource();
    tracing::debug!(?resource, "native driver selected");
    let task = tokio::task::spawn_blocking(move || {
        let _lock = LOCKS[resource as usize]
            .try_lock()
            .map_err(|_| DriverError::Unavailable("resource busy".into()))?;
        let api_error = |e: windows::core::Error| {
            DriverError::ActionFailed(format!("Windows API {:?}", e.code()))
        };
        keep_mta_alive().map_err(api_error)?;
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(api_error)?;
        let _guard = Apartment;
        if action.risk() != RiskTier::Read {
            return action.execute().map_err(api_error);
        }
        match action.clone().execute() {
            Err(e) if retryable(&action, e.code()) => action.execute().map_err(api_error),
            other => other.map_err(api_error),
        }
    });
    let _abort = AbortQueued(task.abort_handle());
    task.await
        .map_err(|_| DriverError::ActionFailed("Windows worker stopped".into()))?
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolate_resources() {
        let batch = |a, b| ParallelReads::new(vec![parse(a).unwrap(), parse(b).unwrap()]);
        assert!(batch("volume", "battery").is_some());
        assert!(batch("power", "battery").is_none());
        assert!(batch("mute", "battery").is_none());
        let busy = HRESULT(0x8001010Au32 as i32);
        assert!(retryable(&parse("battery").unwrap(), busy));
        assert!(!retryable(&parse("lock computer").unwrap(), busy));
    }
    #[test]
    fn busy_resource_is_exclusive() {
        let lock = &LOCKS[Resource::Clipboard as usize];
        let _held = lock.lock().unwrap();
        assert!(lock.try_lock().is_err());
    }
    #[tokio::test]
    async fn winrt_factory_survives_between_worker_calls() {
        // Some hosts have no active connection. A second activation must
        // still be safe after the first worker drops its apartment guard.
        for _ in 0..3 {
            let result = run(Action::Network(network::Command::Status)).await;
            assert!(matches!(result, Ok(_) | Err(DriverError::ActionFailed(_))));
        }
    }
    #[tokio::test]
    async fn live_read_only_windows() {
        let batch =
            ParallelReads::new(vec![parse("battery").unwrap(), parse("display").unwrap()]).unwrap();
        let output = batch.run().await.unwrap();
        assert!(output.starts_with("Power ") && output.contains("display"));
    }
}
