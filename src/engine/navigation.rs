use super::{Engine, VisionMode};
use crate::adapters::context;
use crate::drivers::dom::{self, Operation};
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
    op: Operation,
    site: Option<String>,
}

impl Request {
    pub(super) fn section(label: String) -> Self {
        Self {
            label,
            workspace: None,
            link_only: false,
            op: Operation::Open,
            site: None,
        }
    }
    pub(super) fn interaction(input: &str) -> Option<Self> {
        let raw = input.trim();
        let lower = raw.to_ascii_lowercase();
        let (body, workspace) = extract_workspace_override(&lower);
        let (label, op) = if let Some(rest) = body.strip_prefix("type ") {
            let (text, label) = rest.rsplit_once(" into ")?;
            (label, Operation::Type(raw[5..5 + text.len()].to_owned()))
        } else if let Some(label) = body.strip_prefix("focus ") {
            (label, Operation::Focus)
        } else {
            let label = body.strip_prefix("click ")?;
            (label.strip_prefix("on ").unwrap_or(label), Operation::Open)
        };
        Some(Self {
            label: label.into(),
            workspace,
            op,
            link_only: false,
            site: None,
        })
    }
    // Last navigation route after explicit destinations, content and controls.
    // An unresolved page name is never permission to invent a URL.
    pub(super) fn unresolved(input: &str) -> Option<Self> {
        let lower = input.trim().to_ascii_lowercase();
        let (body, workspace) = extract_workspace_override(&lower);
        let label = crate::intent::contextual_label(body)?;
        // Indirect content references still need the grounded item selector.
        if label.ends_with(" one")
            || label.starts_with("https://")
            || (label.contains('.') && !label.contains(' '))
        {
            return None;
        }
        let (label, site) = label
            .rsplit_once(" on ")
            .or_else(|| label.rsplit_once(" in "))
            .map_or((label, None), |(name, site)| (name, Some(site.to_owned())));
        let label = label.strip_prefix("the ").unwrap_or(label);
        Some(Self {
            label: label.into(),
            workspace,
            site,
            link_only: false,
            op: Operation::Open,
        })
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
                op: Operation::Open,
                site: None,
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
        ) {
            return None;
        }
        Some(Self {
            label: label.into(),
            workspace,
            link_only: false,
            op: Operation::Open,
            site: None,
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
        let Some(workspace) = request
            .workspace
            .or_else(|| window.map(|w| w.workspace))
            .or_else(|| {
                (self.vision_mode == VisionMode::Always && self.prediction.is_some())
                    .then_some(self.config.general.default_workspace)
            })
        else {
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
        if let Some(site) = &request.site {
            let matches = reqwest::Url::parse(&tab.location).is_ok_and(|url| {
                url.host_str().is_some_and(|host| {
                    let name = host.trim_start_matches("www.");
                    let domain = format!("{site}.com");
                    name == site || name == domain || name.ends_with(&format!(".{domain}"))
                })
            });
            if !matches {
                return Ok(ExecutionOutcome::Ignored("focus requested site".into()));
            }
        }
        if request.op == Operation::Open
            && !request.link_only
            && context::destination(&tab.location, &request.label).is_some()
        {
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
        self.timeout_stage = "Page inspection timed out";
        if !request.link_only && !channel {
            if let Some(pred) = self
                .prediction
                .take()
                .filter(|p| p.matches(&tab.id, &tab.location))
            {
                tracing::info!(
                    comparison = pred.comparison(&request.label, &request.op),
                    "vision vs DOM"
                );
                if self.vision_mode == VisionMode::Always {
                    let selection = pred
                        .execute(self.drivers.browser(workspace), &request.label, &request.op)
                        .await?;
                    return match selection {
                        Ok((step, refs)) => self.perform_page_step(&tab.id, step, refs).await,
                        Err(reason) => Ok(ExecutionOutcome::Ignored(reason.into())),
                    };
                }
            } else if self.vision_mode == VisionMode::Always {
                return Ok(ExecutionOutcome::Ignored("vision unavailable".into()));
            }
            // A page can hydrate between observation and pinning. Re-observe once
            // before dispatch only. Never retry an input event.
            let resolve = || {
                dom::resolve(
                    self.drivers.browser(workspace),
                    &tab.id,
                    &tab.location,
                    &request.label,
                    &request.op,
                )
            };
            let resolved = match resolve().await {
                Err(crate::error::DriverError::StaleLayout) => resolve().await?,
                result => result?,
            };
            if self.vision_mode == VisionMode::Auto
                && matches!(resolved, Err("no matching section"))
            {
                self.timeout_stage = "Vision selection timed out";
                self.set_command_class(super::state::CommandClass::Visual);
                let start = Instant::now();
                let prediction = self
                    .predict_page(&request.label, workspace, &tab.id, &tab.location)
                    .await;
                self.vision_ms = Some(start.elapsed().as_millis());
                let pred = match prediction {
                    Ok(p) => p,
                    Err(reason) => {
                        tracing::info!(reason, "vision skipped");
                        return Ok(ExecutionOutcome::Ignored("vision unavailable".into()));
                    }
                };
                return match pred
                    .execute(self.drivers.browser(workspace), &request.label, &request.op)
                    .await?
                {
                    Ok((step, refs)) => self.perform_page_step(&tab.id, step, refs).await,
                    Err(reason) => Ok(ExecutionOutcome::Ignored(reason.into())),
                };
            }
            return match resolved {
                Ok((step, refs)) => self.perform_page_step(&tab.id, step, refs).await,
                Err(reason) => Ok(ExecutionOutcome::Ignored(reason.into())),
            };
        }
        let (snapshot, refs) = crate::drivers::content::links(
            self.drivers.browser(workspace),
            &tab.id,
            &request.label,
            channel,
            request.link_only,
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
