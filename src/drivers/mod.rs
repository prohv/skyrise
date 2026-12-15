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
}

/// Holds all active drivers for the daemon engine.
#[derive(Clone)]
pub struct DriverRegistry {
    personal: CdpBrowserDriver,
    work: CdpBrowserDriver,
    media: GsmtcMediaDriver,
}

impl DriverRegistry {
    pub fn new(personal: CdpBrowserDriver, work: CdpBrowserDriver) -> Self {
        Self {
            personal,
            work,
            media: GsmtcMediaDriver,
        }
    }

    pub fn driver_for_workspace(&self, workspace: Workspace) -> Driver {
        match workspace {
            Workspace::Personal => Driver::CdpBrowser(self.personal.clone()),
            Workspace::Work => Driver::CdpBrowser(self.work.clone()),
        }
    }

    pub fn media_driver(&self) -> Driver {
        Driver::GsmtcMedia(self.media.clone())
    }

    pub async fn list_surfaces_for(&self, utterance: &str) -> Vec<Surface> {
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
