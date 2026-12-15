pub mod cdp;
pub mod draft;
pub mod media;

use crate::drivers::cdp::{parse_surface_workspace, CdpBrowserDriver};
use crate::drivers::media::GsmtcMediaDriver;
use crate::error::DriverError;
use crate::types::{ExecutionOutcome, Intent, Surface, Workspace};

/// Transport-agnostic driver port using enum dispatch (ADR-8).
#[derive(Clone)]
pub enum Driver {
    CdpBrowser(CdpBrowserDriver),
    GsmtcMedia(GsmtcMediaDriver),
    #[cfg(test)]
    Mock(MockDriver),
}

#[cfg(test)]
#[derive(Clone, Default)]
pub struct MockDriver {
    pub surfaces: std::sync::Arc<std::sync::Mutex<Vec<Surface>>>,
    pub executed: std::sync::Arc<std::sync::Mutex<Vec<Intent>>>,
}

#[cfg(test)]
impl MockDriver {
    pub fn with_surfaces(surfaces: Vec<Surface>) -> Self {
        Self {
            surfaces: std::sync::Arc::new(std::sync::Mutex::new(surfaces)),
            executed: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    pub fn executed_intents(&self) -> Vec<Intent> {
        self.executed.lock().unwrap().clone()
    }

    pub fn execute_intent(&self, intent: &Intent) -> ExecutionOutcome {
        self.executed.lock().unwrap().push(intent.clone());
        match intent {
            Intent::Unknown { reason } => ExecutionOutcome::Ignored(reason.clone()),
            _ => ExecutionOutcome::Done(format!("mock executed {intent:?}")),
        }
    }
}

/// Holds all active drivers for the daemon engine.
#[derive(Clone)]
pub struct DriverRegistry {
    personal: CdpBrowserDriver,
    work: CdpBrowserDriver,
    media: GsmtcMediaDriver,
    #[cfg(test)]
    mock: Option<MockDriver>,
}

impl DriverRegistry {
    pub fn new(personal: CdpBrowserDriver, work: CdpBrowserDriver) -> Self {
        Self {
            personal,
            work,
            media: GsmtcMediaDriver,
            #[cfg(test)]
            mock: None,
        }
    }

    #[cfg(test)]
    pub fn new_mock(mock: MockDriver) -> Self {
        let dummy = CdpBrowserDriver::spawn(Workspace::Personal, std::path::PathBuf::new(), 1);
        Self {
            personal: dummy.clone(),
            work: dummy,
            media: GsmtcMediaDriver,
            mock: Some(mock),
        }
    }

    pub fn driver_for_workspace(&self, workspace: Workspace) -> Driver {
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            return Driver::Mock(mock.clone());
        }

        match workspace {
            Workspace::Personal => Driver::CdpBrowser(self.personal.clone()),
            Workspace::Work => Driver::CdpBrowser(self.work.clone()),
        }
    }

    pub fn media_driver(&self) -> Driver {
        Driver::GsmtcMedia(self.media.clone())
    }

    pub async fn list_surfaces_for(&self, utterance: &str) -> Vec<Surface> {
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            return mock.surfaces.lock().unwrap().clone();
        }

        let lower = utterance.to_ascii_lowercase();
        let mentions_work = ["work", "brave", "github", "notion", "chatgpt", "leetcode", "vtop"]
            .iter()
            .any(|k| lower.contains(k));
        let mentions_personal = [
            "personal",
            "chrome",
            "youtube",
            "music",
            "whatsapp",
            "gemini",
            "simplenote",
            "drive",
            "docs",
            "sheets",
            "meet",
            "calendar",
        ]
        .iter()
        .any(|k| lower.contains(k));

        match (mentions_personal, mentions_work) {
            (true, false) => self.personal.list_surfaces().await,
            (false, true) => self.work.list_surfaces().await,
            _ => {
                let (p, w) =
                    tokio::join!(self.personal.list_surfaces(), self.work.list_surfaces());
                let mut all = Vec::with_capacity(p.len() + w.len());
                all.extend(p);
                all.extend(w);
                all
            }
        }
    }

    pub async fn execute(&self, intent: &Intent) -> Result<ExecutionOutcome, DriverError> {
        #[cfg(test)]
        if self.mock.is_some() {
            if let Driver::Mock(mock) = self.driver_for_workspace(Workspace::Personal) {
                return Ok(mock.execute_intent(intent));
            }
        }

        match intent {
            Intent::Media { command } => match self.media_driver() {
                Driver::GsmtcMedia(m) => m.execute(*command).await,
                _ => unreachable!(),
            },
            Intent::Open { workspace, target } => match self.driver_for_workspace(*workspace) {
                Driver::CdpBrowser(cdp) => cdp.open(target).await,
                _ => unreachable!(),
            },
            Intent::Focus { surface_id } => {
                let (ws, _) = parse_surface_workspace(surface_id).ok_or_else(|| {
                    DriverError::NotFound(format!("invalid surface id: {surface_id}"))
                })?;
                match self.driver_for_workspace(ws) {
                    Driver::CdpBrowser(cdp) => cdp.focus(surface_id).await,
                    _ => unreachable!(),
                }
            }
            Intent::Close { surface_id } => {
                let (ws, _) = parse_surface_workspace(surface_id).ok_or_else(|| {
                    DriverError::NotFound(format!("invalid surface id: {surface_id}"))
                })?;
                match self.driver_for_workspace(ws) {
                    Driver::CdpBrowser(cdp) => cdp.close(surface_id).await,
                    _ => unreachable!(),
                }
            }
            Intent::Draft {
                workspace,
                surface_id,
                app_hint,
                text,
            } => {
                let target_ws = surface_id
                    .as_deref()
                    .and_then(parse_surface_workspace)
                    .map(|(ws, _)| ws)
                    .unwrap_or(*workspace);
                match self.driver_for_workspace(target_ws) {
                    Driver::CdpBrowser(cdp) => {
                        draft::insert_draft(
                            &cdp,
                            surface_id.as_deref(),
                            app_hint.as_deref(),
                            text,
                        )
                        .await
                    }
                    _ => unreachable!(),
                }
            }
            Intent::Unknown { reason } => Ok(ExecutionOutcome::Ignored(reason.clone())),
        }
    }
}
