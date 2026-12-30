//! Resolve browser and tab scope from explicit names, foreground context and live probes.
use super::content::Goal;
use super::Engine;
use crate::drivers::observe;
use crate::drivers::player::{self, Hint};
use crate::error::EngineError;
use crate::input::foreground::Foreground;
use crate::types::{ExecutionOutcome, Surface, Workspace};

impl Engine {
    pub(super) async fn media_context(
        &mut self,
        goal: &str,
        surfaces: &[Surface],
        hint: Hint,
    ) -> Result<ExecutionOutcome, EngineError> {
        let lower = goal.to_ascii_lowercase();
        let mut candidates: Vec<_> = surfaces
            .iter()
            .filter(|s| {
                player::site(s)
                    .is_some_and(|host| hint.site.is_none_or(|expected| host == expected))
                    && (!(lower.contains("in brave") || lower.contains("in work"))
                        || s.workspace == Workspace::Work)
                    && (!(lower.contains("in chrome") || lower.contains("in personal"))
                        || s.workspace == Workspace::Personal)
            })
            .collect();
        if hint.home {
            let only_site = candidates
                .first()
                .and_then(|s| player::site(s))
                .filter(|host| candidates.iter().all(|s| player::site(s) == Some(*host)));
            candidates.retain(|s| reqwest::Url::parse(&s.location).is_ok_and(|u| u.path() == "/"));
            if candidates.is_empty() {
                let host = hint.site.or(only_site).ok_or_else(|| {
                    EngineError::Planner(
                        "name YouTube or YouTube Music, or open its homepage".into(),
                    )
                })?;
                let ws = if lower.contains("in brave") || lower.contains("in work") {
                    Workspace::Work
                } else {
                    Workspace::Personal
                };
                let cdp = self.drivers.browser(ws);
                let (id, _) = cdp
                    .open_or_navigate(&format!("https://{host}/"), Some(host))
                    .await?;
                return self.player_action(goal, &id, ws, hint).await;
            }
        }
        let surface = match candidates.as_slice() {
            [] => {
                return Err(EngineError::Planner(
                    "no matching YouTube player or home tab".into(),
                ))
            }
            [one] => *one,
            many if many.len() > 8 => {
                return Err(EngineError::Planner(
                    "too many possible players; specify a service and workspace".into(),
                ))
            }
            many => {
                // CDP's 'attached' flag does not mean foreground. Check live state.
                let mut best = None;
                let mut score = 0;
                for tab in many {
                    let rank =
                        player::probe(self.drivers.browser(tab.workspace), &tab.id, hint.speed)
                            .await
                            .unwrap_or(0);
                    if rank > score {
                        best = Some(*tab);
                        score = rank;
                    } else if rank == score {
                        best = None;
                    }
                }
                best.ok_or_else(|| {
                    EngineError::Planner("ambiguous player; focus it or name the service".into())
                })?
            }
        };
        self.player_action(goal, &surface.id, surface.workspace, hint)
            .await
    }

    pub(super) async fn content_target(
        &mut self,
        goal: &str,
        request: Goal,
        origin: Option<&Foreground>,
    ) -> Result<ExecutionOutcome, EngineError> {
        let workspace = match request.workspace {
            Some(Workspace::Personal) => "in personal",
            Some(Workspace::Work) => "in work",
            None => "",
        };
        let site = request.site.as_deref().unwrap_or_default();
        let site_matches = |location: &str| {
            if site.is_empty() {
                return true;
            }
            let configured = self
                .config
                .aliases
                .get(site)
                .and_then(|a| reqwest::Url::parse(&a.url).ok());
            let host = configured
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or(site)
                .trim_start_matches("www.");
            reqwest::Url::parse(location).is_ok_and(|url| {
                let name = url
                    .host_str()
                    .unwrap_or_default()
                    .trim_start_matches("www.");
                name == host
                    || (!host.contains('.') && name.strip_suffix(".com") == Some(host))
                    || matches!(
                        (host, name),
                        ("twitter" | "twitter.com", "x.com") | ("x" | "x.com", "twitter.com")
                    )
                    || matches!(host, "pinterest" | "pinterest.com" | "in.pinterest.com")
                        && (name == "pinterest.com" || name.ends_with(".pinterest.com"))
            })
        };
        if let Some(window) = origin.filter(|w| {
            request.workspace.is_none_or(|ws| ws == w.workspace)
                && (site.is_empty() || w.target().is_some_and(|(_, url)| site_matches(url)))
        }) {
            let browser = self.drivers.browser(window.workspace);
            let mut tabs = browser.list_surfaces().await;
            if tabs.is_empty() && request.described_image() && self.planner.vision_enabled() {
                tabs = browser.list_surfaces().await;
            }
            let tab = self.foreground_tab(window, &tabs).await?;
            return self.open_content(goal, tab, request).await;
        }
        // Site names scope discovery. Words in the requested caption must not pick a browser.
        let mut tabs = self.drivers.list_surfaces_for(workspace).await;
        tabs.retain(|t| site_matches(&t.location));
        // The first discovery may expire while Chrome is awaiting approval.
        // Retry discovery only, before any model call or interaction.
        if tabs.is_empty() && request.described_image() && self.planner.vision_enabled() {
            tabs = self.drivers.list_surfaces_for(workspace).await;
            tabs.retain(|t| site_matches(&t.location));
        }
        tracing::info!(candidates = tabs.len(), "picture tab discovery");
        let tab = self.page_target(workspace, &tabs).await?;
        self.open_content(goal, tab, request).await
    }

    pub(super) async fn on_foreground(
        &mut self,
        goal: &str,
        window: &Foreground,
        media: bool,
    ) -> Result<ExecutionOutcome, EngineError> {
        let tabs = self.drivers.browser(window.workspace).list_surfaces().await;
        let tab = self.foreground_tab(window, &tabs).await?;
        if let (true, Some(host)) = (media, player::site(tab)) {
            let mut hint = Hint::from_goal(goal);
            hint.site = Some(host);
            if hint.home && reqwest::Url::parse(&tab.location).is_ok_and(|url| url.path() != "/") {
                // A domain-based navigation could reuse a different account or window.
                return Ok(ExecutionOutcome::Ignored("focus media home".into()));
            }
            return self
                .player_action(goal, &tab.id, window.workspace, hint)
                .await;
        }
        self.page_action(goal, &tab.id, &tabs, true).await
    }

    pub(super) async fn foreground_tab<'a>(
        &mut self,
        window: &Foreground,
        tabs: &'a [Surface],
    ) -> Result<&'a Surface, EngineError> {
        let tab = window.pinned(tabs)?;
        window.verify(&self.drivers, &tab.id).await?;
        self.page_origin = Some(window.clone());
        Ok(tab)
    }

    pub(super) async fn page_target<'a>(
        &self,
        goal: &str,
        surfaces: &'a [Surface],
    ) -> Result<&'a Surface, EngineError> {
        let lower = goal.to_ascii_lowercase();
        let words: Vec<_> = lower.split(|c: char| !c.is_alphanumeric()).collect();
        let work = words.contains(&"brave") || lower.contains("in work");
        let personal = words.contains(&"chrome") || lower.contains("in personal");
        let site = Hint::from_goal(goal).site;
        let padded = format!(" {lower} ");
        let alias = self
            .config
            .aliases
            .iter()
            .filter(|(key, _)| padded.contains(&format!(" {key} ")))
            .max_by_key(|(k, _)| k.len())
            .and_then(|(_, a)| reqwest::Url::parse(&a.url).ok())
            .and_then(|u| {
                u.host_str()
                    .map(|h| h.trim_start_matches("www.").to_owned())
            });
        let mut tabs = vec![];
        let mut named = vec![];
        for tab in surfaces {
            if (work && tab.workspace != Workspace::Work)
                || (personal && tab.workspace != Workspace::Personal)
            {
                continue;
            }
            let Ok(url) = reqwest::Url::parse(&tab.location) else {
                continue;
            };
            if !matches!(url.scheme(), "https" | "http") {
                continue;
            }
            let host = url.host_str().unwrap_or("").trim_start_matches("www.");
            if let Some(site) = site {
                if player::site(tab) != Some(site) {
                    continue;
                }
            } else if alias.as_ref().is_some_and(|h| h != host) {
                continue;
            }
            tabs.push(tab);
            if host
                .split('.')
                .rev()
                .skip(1)
                .any(|part| part.len() > 2 && words.contains(&part))
            {
                named.push(tab);
            }
        }
        if !named.is_empty() {
            tabs = named;
        }
        if let [tab] = tabs.as_slice() {
            return Ok(*tab);
        }
        let ambiguous =
            || EngineError::Planner("no unique visible tab; specify the site and workspace".into());
        if tabs.len() > 12 || tabs.is_empty() {
            return Err(ambiguous());
        }
        let mut best = None;
        let mut rank = 0;
        for tab in tabs {
            let current =
                observe::foreground_rank(self.drivers.browser(tab.workspace), &tab.id).await?;
            if current > rank {
                best = Some(tab);
                rank = current;
            } else if current == rank {
                best = None;
            }
        }
        best.ok_or_else(ambiguous)
    }
}
