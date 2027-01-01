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

/// Transport-agnostic driver port using enum dispatch (ADR-8).
#[derive(Clone)]
pub enum Driver {
    Browser(Browser),
    GsmtcMedia(GsmtcMediaDriver),
    #[cfg(test)]
    Mock(MockDriver),
}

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

    pub fn driver_for_workspace(&self, workspace: Workspace) -> Driver {
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            return Driver::Mock(mock.clone());
        }

        Driver::Browser(self.browser(workspace).clone())
    }
    pub fn launch_only(&self, ws: Workspace) -> bool {
        self.launchers.contains_key(&ws)
    }
    pub fn connecting(&self) -> bool {
        self.browsers.values().any(|b| b.connecting())
    }

    pub fn media_driver(&self) -> Driver {
        Driver::GsmtcMedia(self.media.clone())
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
        match self.driver_for_workspace(ws) {
            Driver::Browser(cdp) => {
                let observer = BrowserObserver::new(cdp);
                observer.snapshot(surface_id, goal).await
            }
            _ => Err(DriverError::Unavailable(
                "no browser driver for workspace".into(),
            )),
        }
    }

    pub async fn execute_step(
        &self,
        step: &Step,
        pinned_surface_id: Option<&str>,
        ref_map: &mut RefMap,
    ) -> Result<(Option<String>, ExecutionOutcome), DriverError> {
        #[cfg(test)]
        if self.mock.is_some() {
            if let Driver::Mock(mock) = self.driver_for_workspace(Workspace::Personal) {
                let res = mock.execute_step_mock(step, pinned_surface_id);
                if step_mutates_dom_or_nav(step) {
                    ref_map.clear();
                }
                return res;
            }
        }

        let result = match step {
            Step::Open {
                workspace, target, ..
            } if self.launch_only(*workspace) => {
                chrome_launch::open(&self.launchers[workspace], target)
                    .await
                    .map_err(|e| {
                        DriverError::Unavailable(format!("Chrome profile launch failed: {e}"))
                    })?;
                Ok((
                    None,
                    ExecutionOutcome::Done(format!("sent to Chrome profile {}", workspace.name())),
                ))
            }
            Step::Open {
                workspace,
                target,
                reuse_domain,
            } => match self.driver_for_workspace(*workspace) {
                Driver::Browser(cdp) => {
                    let (sid, outcome) = cdp
                        .open_or_navigate(target, reuse_domain.as_deref())
                        .await?;
                    Ok((Some(sid), outcome))
                }
                _ => unreachable!(),
            },
            Step::Focus { surface_id } => {
                let (ws, _) = parse_surface_workspace(surface_id).ok_or_else(|| {
                    DriverError::NotFound(format!("invalid surface id: {surface_id}"))
                })?;
                match self.driver_for_workspace(ws) {
                    Driver::Browser(cdp) => {
                        let outcome = cdp.focus(surface_id).await?;
                        Ok((Some(surface_id.clone()), outcome))
                    }
                    _ => unreachable!(),
                }
            }
            Step::Close { surface_id } => {
                let (ws, _) = parse_surface_workspace(surface_id).ok_or_else(|| {
                    DriverError::NotFound(format!("invalid surface id: {surface_id}"))
                })?;
                match self.driver_for_workspace(ws) {
                    Driver::Browser(cdp) => {
                        let outcome = cdp.close(surface_id).await?;
                        Ok((None, outcome))
                    }
                    _ => unreachable!(),
                }
            }
            Step::Draft {
                workspace,
                surface_id,
                app_hint,
                text,
            } => {
                let target_ws = surface_id
                    .as_deref()
                    .or(pinned_surface_id)
                    .and_then(parse_surface_workspace)
                    .map(|(ws, _)| ws)
                    .unwrap_or(*workspace);
                match self.driver_for_workspace(target_ws) {
                    Driver::Browser(cdp) => {
                        let outcome = draft::insert_draft(
                            &cdp,
                            surface_id.as_deref().or(pinned_surface_id),
                            app_hint.as_deref(),
                            text,
                        )
                        .await?;
                        Ok((pinned_surface_id.map(ToString::to_string), outcome))
                    }
                    _ => unreachable!(),
                }
            }
            Step::Media { command } => match self.media_driver() {
                Driver::GsmtcMedia(m) => {
                    let outcome = m.execute(*command).await?;
                    Ok((pinned_surface_id.map(ToString::to_string), outcome))
                }
                _ => unreachable!(),
            },
            Step::Playback(action) => {
                let sid = pinned_surface_id
                    .ok_or_else(|| DriverError::NotFound("no pinned media tab".into()))?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound("invalid media tab".into()))?;
                let outcome = player::execute(self.browser(ws), sid, action).await?;
                Ok((Some(sid.to_string()), outcome))
            }
            Step::WaitFor { predicate } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("WaitFor requires a pinned surface".into())
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {sid}")))?;
                match self.driver_for_workspace(ws) {
                    Driver::Browser(cdp) => {
                        wait_for_condition(&cdp, sid, predicate).await?;
                        Ok((
                            Some(sid.to_string()),
                            ExecutionOutcome::Done(format!("wait satisfied on {sid}")),
                        ))
                    }
                    _ => unreachable!(),
                }
            }
            Step::ClickTarget {
                selectors,
                skip_sponsored,
            } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("ClickTarget requires a pinned surface".into())
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {sid}")))?;
                match self.driver_for_workspace(ws) {
                    Driver::Browser(cdp) => {
                        let outcome =
                            click_selector_on_surface(&cdp, sid, selectors, *skip_sponsored)
                                .await?;
                        Ok((Some(sid.to_string()), outcome))
                    }
                    _ => unreachable!(),
                }
            }
            Step::WhatsAppDraft { contact, text } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("WhatsAppDraft requires a pinned surface".into())
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {sid}")))?;
                match self.driver_for_workspace(ws) {
                    Driver::Browser(cdp) => {
                        let outcome = draft::whatsapp_draft(&cdp, sid, contact, text).await?;
                        Ok((Some(sid.to_string()), outcome))
                    }
                    _ => unreachable!(),
                }
            }
            Step::Control { ref_id, action } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("control requires a pinned tab".into())
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound("invalid tab".into()))?;
                let node = ref_map.get(ref_id).map(|r| r.backend_node_id);
                if node.is_none()
                    && !(ref_id == "@page"
                        && matches!(action, crate::types::ControlAction::Scroll(_)))
                {
                    return Err(DriverError::ActionFailed("stale control".into()));
                }
                let outcome = act::control_on_surface(
                    self.browser(ws),
                    sid,
                    ref_map.url_for(sid)?,
                    node,
                    action,
                )
                .await?;
                Ok((Some(sid.to_owned()), outcome))
            }
            Step::Interact { source, action } => {
                let sid = pinned_surface_id
                    .ok_or_else(|| DriverError::NotFound("no pinned interaction tab".into()))?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound("invalid interaction tab".into()))?;
                let result = interact::execute(self.browser(ws), sid, source, action).await?;
                Ok((Some(sid.to_owned()), result))
            }
            Step::NavigateSection { source, label } => {
                let sid = pinned_surface_id
                    .ok_or_else(|| DriverError::NotFound("no pinned navigation tab".into()))?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound("invalid navigation tab".into()))?;
                let result = act::navigate_section(self.browser(ws), sid, source, label).await?;
                Ok((Some(sid.to_owned()), result))
            }
            Step::OpenItem { page, index, item } => {
                let sid = pinned_surface_id
                    .ok_or_else(|| DriverError::NotFound("no pinned content tab".into()))?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound("invalid content tab".into()))?;
                let result =
                    content::open(self.browser(ws), sid, page, *index, item, ref_map).await?;
                Ok((Some(sid.to_owned()), result))
            }
            Step::ClickRef { ref_id } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("ClickRef requires a pinned surface".into())
                })?;
                let ax_ref = ref_map.get(ref_id).cloned().ok_or_else(|| {
                    DriverError::ActionFailed(format!("stale or unknown ref '{ref_id}'"))
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {sid}")))?;
                match self.driver_for_workspace(ws) {
                    Driver::Browser(cdp) => {
                        let outcome = click_ref_on_surface(
                            &cdp,
                            sid,
                            ref_map.url_for(sid)?,
                            ax_ref.backend_node_id,
                        )
                        .await?;
                        Ok((Some(sid.to_string()), outcome))
                    }
                    _ => unreachable!(),
                }
            }
            Step::DraftRef { ref_id, text } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("DraftRef requires a pinned surface".into())
                })?;
                let ax_ref = ref_map.get(ref_id).cloned().ok_or_else(|| {
                    DriverError::ActionFailed(format!("stale or unknown ref '{ref_id}'"))
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {sid}")))?;
                match self.driver_for_workspace(ws) {
                    Driver::Browser(cdp) => {
                        let outcome = draft_ref_on_surface(
                            &cdp,
                            sid,
                            ref_map.url_for(sid)?,
                            ax_ref.backend_node_id,
                            text,
                        )
                        .await?;
                        Ok((Some(sid.to_string()), outcome))
                    }
                    _ => unreachable!(),
                }
            }
            Step::Unknown { reason } => Ok((None, ExecutionOutcome::Ignored(reason.clone()))),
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
