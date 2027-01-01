pub mod act;
mod bidi;
pub mod browser;
pub mod cdp;
mod chrome_launch;
pub mod content;
pub mod dom;
pub mod draft;
mod interact;
pub mod media;
pub mod native;
pub mod observe;
pub mod player;
pub mod vision;

use crate::drivers::act::{click_ref_on_surface, click_selector_on_surface, draft_ref_on_surface};
use crate::drivers::browser::BrowserDriver as _;
use crate::drivers::browser::{parse_surface_workspace, Browser};
use crate::drivers::media::GsmtcMediaDriver;
use crate::drivers::observe::{
    wait_for_condition, BrowserObserver, PageObserver, PageSnapshot, RefMap,
};
use crate::error::DriverError;
use crate::types::{ExecutionOutcome, Intent, Step, Surface, Workspace};

mod browser_steps;
mod router;
use router::{Driver, Route};

#[cfg(test)]
#[derive(Clone, Default)]
pub struct MockDriver {
    pub surfaces: std::sync::Arc<std::sync::Mutex<Vec<Surface>>>,
    pub executed: std::sync::Arc<std::sync::Mutex<Vec<Intent>>>,
    pub executed_steps: std::sync::Arc<std::sync::Mutex<Vec<Step>>>,
    pub content: std::sync::Arc<std::sync::Mutex<Option<content::Snapshot>>>,
    pub snapshots: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<PageSnapshot>>>,
}

#[cfg(test)]
impl MockDriver {
    pub fn with_surfaces(surfaces: Vec<Surface>) -> Self {
        Self {
            surfaces: std::sync::Arc::new(std::sync::Mutex::new(surfaces)),
            executed: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            executed_steps: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            content: Default::default(),
            snapshots: std::sync::Arc::new(std::sync::Mutex::new(Default::default())),
        }
    }

    pub fn executed_intents(&self) -> Vec<Intent> {
        self.executed.lock().unwrap().clone()
    }

    pub fn executed_steps_list(&self) -> Vec<Step> {
        self.executed_steps.lock().unwrap().clone()
    }

    pub fn push_snapshot(&self, snap: PageSnapshot) {
        self.snapshots.lock().unwrap().push_back(snap);
    }

    pub fn execute_step_mock(
        &self,
        step: &Step,
        pinned_surface_id: Option<&str>,
    ) -> Result<(Option<String>, ExecutionOutcome), DriverError> {
        self.executed_steps.lock().unwrap().push(step.clone());
        if let (Step::NavigateSection { source, label }, Some(id)) = (step, pinned_surface_id) {
            let mut tabs = self.surfaces.lock().unwrap();
            if let Some(tab) = tabs
                .iter_mut()
                .find(|t| t.id == id && t.location == *source)
            {
                if let Some(url) = crate::adapters::context::destination(source, label) {
                    tab.location = url;
                }
            }
        }
        let legacy = match step {
            Step::Open {
                workspace, target, ..
            } => Some(Intent::Open {
                workspace: *workspace,
                target: target.clone(),
            }),
            Step::Focus { surface_id } => Some(Intent::Focus {
                surface_id: surface_id.clone(),
            }),
            Step::Close { surface_id } => Some(Intent::Close {
                surface_id: surface_id.clone(),
            }),
            Step::Draft {
                workspace,
                surface_id,
                app_hint,
                text,
            } => Some(Intent::Draft {
                workspace: *workspace,
                surface_id: surface_id.clone(),
                app_hint: app_hint.clone(),
                text: text.clone(),
            }),
            Step::Media { command } => Some(Intent::Media { command: *command }),
            Step::Unknown { reason } => Some(Intent::Unknown {
                reason: reason.clone(),
            }),
            _ => None,
        };
        if let Some(intent) = legacy {
            self.executed.lock().unwrap().push(intent);
        }
        let resolved = match step {
            Step::Open { workspace, .. } => Some(
                pinned_surface_id
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("{}:mock1", workspace.name())),
            ),
            Step::Focus { surface_id } => Some(surface_id.clone()),
            _ => pinned_surface_id.map(ToString::to_string),
        };
        let outcome = match step {
            Step::Unknown { reason } => ExecutionOutcome::Ignored(reason.clone()),
            _ => ExecutionOutcome::Done(format!("mock step {step:?}")),
        };
        Ok((resolved, outcome))
    }
}

/// Holds all active drivers for the daemon engine.
#[derive(Clone)]
pub struct DriverRegistry {
    browsers: std::collections::HashMap<Workspace, Browser>,
    launchers: std::collections::HashMap<Workspace, crate::config::BrowserConfig>,
    unavailable: Browser,
    media: GsmtcMediaDriver,
    #[cfg(test)]
    pub(crate) mock: Option<MockDriver>,
}

impl DriverRegistry {
    pub fn new(cfg: &crate::config::Config) -> Self {
        let browsers = cfg
            .browsers
            .iter()
            .filter(|(_, b)| b.launch_account.is_none())
            .map(|(&ws, b)| (ws, Browser::configured(ws, b)))
            .collect();
        Self {
            browsers,
            launchers: cfg
                .browsers
                .iter()
                .filter(|(_, b)| b.launch_account.is_some())
                .map(|(&ws, b)| (ws, b.clone()))
                .collect(),
            unavailable: Browser::offline(),
            media: GsmtcMediaDriver,
            #[cfg(test)]
            mock: None,
        }
    }

    #[cfg(test)]
    pub fn new_mock(mock: MockDriver) -> Self {
        let dummy = Browser::offline();
        Self {
            browsers: Default::default(),
            launchers: Default::default(),
            unavailable: dummy,
            media: GsmtcMediaDriver,
            mock: Some(mock),
        }
    }

    pub fn launch_only(&self, ws: Workspace) -> bool {
        self.launchers.contains_key(&ws)
    }
    pub fn connecting(&self) -> bool {
        self.browsers.values().any(|b| b.connecting())
    }

    pub async fn list_surfaces_for(&self, utterance: &str) -> Vec<Surface> {
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            return mock.surfaces.lock().unwrap().clone();
        }

        let selected = crate::tier0::extract_workspace_override(utterance).1;
        let futures = self
            .browsers
            .iter()
            .filter(|(ws, _)| selected.is_none_or(|w| w == **ws))
            .map(|(_, b)| b.list_surfaces());
        futures_util::future::join_all(futures)
            .await
            .into_iter()
            .flatten()
            .collect()
    }
    pub fn browser(&self, workspace: Workspace) -> &Browser {
        self.browsers.get(&workspace).unwrap_or(&self.unavailable)
    }

    pub async fn visible_content(
        &self,
        id: &str,
    ) -> Result<(content::Snapshot, RefMap), DriverError> {
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            return mock
                .content
                .lock()
                .unwrap()
                .take()
                .map(|snapshot| (snapshot, RefMap::default()))
                .ok_or_else(|| DriverError::NotFound("no mock content".into()));
        }
        let (ws, _) = parse_surface_workspace(id)
            .ok_or_else(|| DriverError::NotFound("invalid content tab".into()))?;
        content::snapshot(self.browser(ws), id).await
    }

    pub async fn snapshot_surface(
        &self,
        surface_id: &str,
        goal: &str,
    ) -> Result<PageSnapshot, DriverError> {
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            return mock
                .snapshots
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| DriverError::ActionFailed("no mock snapshot queued".into()));
        }

        let (ws, _) = parse_surface_workspace(surface_id)
            .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {surface_id}")))?;
        BrowserObserver::new(self.browser(ws).clone())
            .snapshot(surface_id, goal)
            .await
    }

    pub async fn execute_step(
        &self,
        step: &Step,
        pinned_surface_id: Option<&str>,
        ref_map: &mut RefMap,
    ) -> Result<(Option<String>, ExecutionOutcome), DriverError> {
        let route = Route::for_step(step);
        tracing::debug!(?route, "driver selected");
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            let result = mock.execute_step_mock(step, pinned_surface_id);
            if step_mutates_dom_or_nav(step) {
                ref_map.clear();
            }
            return result;
        }
        let result = match route {
            Route::Windows => native::Windows.run(step, pinned_surface_id, ref_map).await,
            Route::Browser => {
                browser_steps::BrowserSteps(self)
                    .run(step, pinned_surface_id, ref_map)
                    .await
            }
            Route::Media => self.media.run(step, pinned_surface_id, ref_map).await,
            Route::Ignore => {
                if let Step::Unknown { reason } = step {
                    Ok((None, ExecutionOutcome::Ignored(reason.clone())))
                } else {
                    unreachable!()
                }
            }
        };
        // Disposable refs: wipe immediately after any navigation or DOM-mutating step.
        if step_mutates_dom_or_nav(step) {
            ref_map.clear();
        }
        result
    }

    #[allow(dead_code)]
    pub async fn execute(&self, intent: &Intent) -> Result<ExecutionOutcome, DriverError> {
        let plan = crate::types::Plan::from(intent.clone());
        let mut ref_map = RefMap::default();
        if let Some(step) = plan.steps.first() {
            let (_, outcome) = self.execute_step(step, None, &mut ref_map).await?;
            Ok(outcome)
        } else {
            Ok(ExecutionOutcome::Ignored("empty plan".into()))
        }
    }
}

fn step_mutates_dom_or_nav(step: &Step) -> bool {
    matches!(
        step,
        Step::Open { .. }
            | Step::Interact { .. }
            | Step::Close { .. }
            | Step::Draft { .. }
            | Step::Playback(_)
            | Step::ClickTarget { .. }
            | Step::WhatsAppDraft { .. }
            | Step::Control { .. }
            | Step::NavigateSection { .. }
            | Step::OpenItem { .. }
            | Step::ClickRef { .. }
            | Step::DraftRef { .. }
    )
}
