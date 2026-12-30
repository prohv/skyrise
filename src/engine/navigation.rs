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
    link_only: bool,
}

impl Request {
    pub(super) fn section(label: String) -> Self {
        Self {
            label,
            workspace: None,
            link_only: false,
        }
    }
    pub(super) fn parse(input: &str, foreground: bool) -> Option<Self> {
        let lower = input.trim().to_ascii_lowercase();
        let (body, workspace) = extract_workspace_override(&lower);
        let label = crate::intent::contextual_label(body)?;
        if let Some(text) = label
            .strip_prefix("link ")
            .or_else(|| label.strip_prefix("the link "))
        {
            return Some(Self {
                label: text.split_whitespace().collect::<Vec<_>>().join(" "),
                workspace,
                link_only: true,
            });
        }
        if workspace.is_none() && !foreground {
            return None;
        }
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
                | "this channel"
                | "dashboard"
                | "pricing"
                | "documentation"
                | "notifications"
                | "projects"
                | "billing"
                | "help"
                | "profile"
        ) {
            return None;
        }
        Some(Self {
            label: label.into(),
            workspace,
            link_only: false,
        })
    }
}

impl Engine {
    pub(super) async fn interact(
        &mut self,
        action: crate::adapters::actions::Action,
        origin: Option<&Foreground>,
    ) -> Result<ExecutionOutcome, EngineError> {
        // Never send a private argument to a different tab just because its
        // title resembles the requested site. Terminal use needs a unique tab.
        let tabs = self
            .drivers
            .list_surfaces_for(match origin.map(|w| w.workspace) {
                Some(Workspace::Personal) => "chrome",
                Some(Workspace::Work) => "brave",
                None => "",
            })
            .await;
        let tab = if let Some(window) = origin {
            self.foreground_tab(window, &tabs).await?
        } else {
            let mut matches = tabs.iter().filter(|t| action.accepts(&t.location));
            let Some(tab) = matches.next().filter(|_| matches.next().is_none()) else {
                return Ok(ExecutionOutcome::Ignored("need a foreground tab".into()));
            };
            tab
        };
        if !action.accepts(&tab.location) {
            return Ok(ExecutionOutcome::Ignored("need a foreground tab".into()));
        }
        let step = Step::Interact {
            source: tab.location.clone(),
            action,
        };
        self.perform_page_step(&tab.id, step, RefMap::default())
            .await
    }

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
        if request.workspace.is_none() && !self.session.allow_navigation(origin) {
            return Err(EngineError::StaleContext);
        }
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
        if !request.link_only && context::destination(&tab.location, &request.label).is_some() {
            let step = Step::NavigateSection {
                source: tab.location.clone(),
                label: request.label,
            };
            return self
                .perform_page_step(&tab.id, step, RefMap::default())
                .await;
        }
        // Search terms are data. Never use them as link labels or retry via
        // a global search provider if this site lacks a supported route.
        if !request.link_only && request.label.starts_with("search for ") {
            return Ok(ExecutionOutcome::Ignored("unsupported local search".into()));
        }
        let channel = !request.link_only && request.label == "this channel";
        if request.label.is_empty()
            || request.label.chars().count() > 120
            || !tab.location.starts_with("https://")
        {
            return Ok(ExecutionOutcome::Ignored("no matching section".into()));
        }
        let (snapshot, refs) = crate::drivers::content::links(
            self.drivers.browser(workspace),
            &tab.id,
            &request.label,
            channel,
        )
        .await?;
        if snapshot.url != tab.location {
            return Err(crate::error::DriverError::StaleLayout.into());
        }
        if snapshot.incomplete || snapshot.items.len() > 1 {
            return Ok(ExecutionOutcome::Ignored(
                "no unique navigation link".into(),
            ));
        }
        let Some(item) = snapshot.items.into_iter().next() else {
            return Ok(ExecutionOutcome::Ignored("no matching section".into()));
        };
        if !crate::policy::allowed_item(&snapshot.url, &item) {
            return Ok(ExecutionOutcome::Ignored(
                "content destination blocked".into(),
            ));
        }
        self.perform_page_step(
            &tab.id,
            Step::OpenItem {
                page: snapshot.url,
                index: 0,
                item,
            },
            refs,
        )
        .await
    }
}
