use super::*;
pub(super) type Result = std::result::Result<(Option<String>, ExecutionOutcome), DriverError>;
pub(super) trait Driver<A>: Send + Sync {
    async fn run(&self, action: &A, pinned: Option<&str>, refs: &mut RefMap) -> Result;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    Browser,
    Media,
    Windows,
    Ignore,
}
impl Route {
    pub fn for_step(step: &Step) -> Self {
        match step {
            Step::Parallel(_) | Step::Windows(_) => Self::Windows,
            Step::Media { .. } => Self::Media,
            Step::Unknown { .. } => Self::Ignore,
            Step::Open { .. }
            | Step::Focus { .. }
            | Step::Close { .. }
            | Step::Draft { .. }
            | Step::WaitFor { .. }
            | Step::Playback(_)
            | Step::Interact { .. }
            | Step::ClickTarget { .. }
            | Step::WhatsAppDraft { .. }
            | Step::Control { .. }
            | Step::NavigateSection { .. }
            | Step::OpenItem { .. }
            | Step::ClickRef { .. }
            | Step::DraftRef { .. } => Self::Browser,
        }
    }
}
impl Driver<Step> for GsmtcMediaDriver {
    async fn run(&self, step: &Step, pinned: Option<&str>, _: &mut RefMap) -> Result {
        let Step::Media { command } = step else {
            return Err(DriverError::Unavailable("expected media command".into()));
        };
        Ok((pinned.map(str::to_owned), self.execute(*command).await?))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::MediaAction;
    #[test]
    fn typed_routes() {
        assert_eq!(
            Route::for_step(&Step::Media {
                command: MediaAction::Pause
            }),
            Route::Media
        );
        assert_eq!(
            Route::for_step(&Step::Focus {
                surface_id: "work:1".into()
            }),
            Route::Browser
        );
        assert_eq!(
            Route::for_step(&Step::Unknown {
                reason: String::new()
            }),
            Route::Ignore
        );
    }
    #[test]
    #[ignore = "manual timing"]
    fn route_latency() {
        let steps = [
            Step::Media {
                command: MediaAction::Pause,
            },
            Step::Focus {
                surface_id: "work:1".into(),
            },
        ];
        let mut times = Vec::with_capacity(10000);
        for i in 0..10000 {
            let start = std::time::Instant::now();
            std::hint::black_box(Route::for_step(std::hint::black_box(&steps[i % 2])));
            times.push(start.elapsed());
        }
        times.sort_unstable();
        println!("route p95 {:?}", times[9499]);
    }
}
