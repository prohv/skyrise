use super::Engine;
use crate::adapters::context;
use crate::drivers::observe::RefMap;
use crate::error::EngineError;
use crate::input::foreground::Foreground;
use crate::tier0::extract_workspace_override;
use crate::types::{ExecutionOutcome, Step, Workspace};
use std::time::Instant;

pub(super) struct Request {
    label: String,
    workspace: Option<Workspace>,
}

impl Request {
    pub(super) fn section(label: String) -> Self {
        Self {
            label,
            workspace: None,
        }
    }
    pub(super) fn parse(input: &str, foreground: bool) -> Option<Self> {
        let lower = input.trim().to_ascii_lowercase();
        let (body, workspace) = extract_workspace_override(&lower);
        if workspace.is_none() && !foreground {
            return None;
        }
        let label = crate::intent::contextual_label(body)?;
        if !matches!(
            label,
            "issues"
                | "pull requests"
                | "releases"
                | "actions"
                | "drafts"
                | "inbox"
                | "sent"
                | "starred"
                | "unread"
                | "settings"
                | "deployments"
                | "logs"
                | "analytics"
                | "history"
                | "subscriptions"
                | "watch later"
                | "library"
        ) {
            return None;
        }
        Some(Self {
            label: label.into(),
            workspace,
        })
    }
}

impl Engine {
    pub(super) async fn navigate(&mut self, request: Request, origin: Option<&Foreground>) {
        let start = Instant::now();
        let result = self.navigate_inner(request, origin).await;
        self.finish_page_action(result, start);
    }

    async fn navigate_inner(
        &mut self,
        request: Request,
        origin: Option<&Foreground>,
    ) -> Result<ExecutionOutcome, EngineError> {
        let window = origin.filter(|w| request.workspace.is_none_or(|ws| ws == w.workspace));
        let Some(workspace) = request.workspace.or_else(|| window.map(|w| w.workspace)) else {
            return Ok(ExecutionOutcome::Ignored("need a foreground tab".into()));
        };
        let tabs = self
            .drivers
            .list_surfaces_for(match workspace {
                Workspace::Work => "brave",
                Workspace::Personal => "chrome",
            })
            .await;
        let tab = if let Some(window) = window {
            self.foreground_tab(window, &tabs).await?
        } else {
            let mut eligible = tabs
                .iter()
                .filter(|s| s.workspace == workspace && s.location.starts_with("https://"));
            let Some(tab) = eligible.next().filter(|_| eligible.next().is_none()) else {
                return Ok(ExecutionOutcome::Ignored("need a foreground tab".into()));
            };
            tab
        };
        if context::destination(&tab.location, &request.label).is_some() {
            let step = Step::NavigateSection {
                source: tab.location.clone(),
                label: request.label,
            };
            return self
                .perform_page_step(&tab.id, step, RefMap::default())
                .await;
        }
        Ok(ExecutionOutcome::Ignored("no matching section".into()))
    }
}
