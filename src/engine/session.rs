//! A single short-lived destination, never a transcript or a list of tabs.
use super::Engine;
use crate::input::foreground::Foreground;
use crate::types::Step;
use std::time::Duration;
use tokio::time::Instant;

const TTL: Duration = Duration::from_secs(180);

#[derive(Default)]
pub(super) struct Session {
    last: Option<(Instant, Foreground)>,
    pending: Option<(Instant, String, Step)>,
}

impl Session {
    // Target.createTarget may succeed even when the OS refused focus.
    // Don't let the previous page receive the next implicit navigation.
    pub(super) fn allow_navigation(&mut self, origin: Option<&Foreground>) -> bool {
        let Some((at, id, step)) = self.pending.take() else {
            return true;
        };
        at.elapsed() >= TTL
            || origin
                .and_then(Foreground::target)
                .is_some_and(|(current, url)| current == id && expected(&step, url))
    }

    pub(super) fn resolve(&mut self, live: Option<Foreground>) -> Option<Foreground> {
        if self
            .last
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() >= TTL)
        {
            self.last = None;
        }
        let Some((at, saved)) = &self.last else {
            return live;
        };
        // A newly selected tab wins. An incomplete capture may only borrow a
        // pin from the same native window. foreground_tab rechecks it live.
        match live {
            // A command queued while the preceding navigation was still in
            // flight can carry a capture of the page we just left.
            Some(now) if now.captured >= *at && (now.resolved() || !now.same_window(saved)) => {
                Some(now)
            }
            _ => {
                let mut pin = saved.clone();
                if let Some(live) = live.as_ref() {
                    pin.inherit_overlay(live);
                }
                Some(pin)
            }
        }
    }
}

fn expected(step: &Step, current: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(current) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match step {
        Step::Open { target, .. } => reqwest::Url::parse(target).is_ok_and(|requested| {
            requested == url
                || (requested.origin() == url.origin()
                    && requested.path() == "/"
                    && requested.query().is_none()
                    && requested.fragment().is_none())
        }),
        Step::NavigateSection { source, label } => {
            crate::adapters::context::destination(source, label).as_deref() == Some(current)
        }
        Step::OpenItem { item, .. } => item.href == current,
        Step::Focus { .. } => true,
        _ => false,
    }
}

impl Engine {
    pub(super) async fn remember_destination(&mut self, id: &str, step: &Step) {
        if !matches!(
            step,
            Step::Open { .. }
                | Step::Focus { .. }
                | Step::NavigateSection { .. }
                | Step::OpenItem { .. }
        ) {
            return;
        }
        // A successful navigation supersedes any older destination. Never
        // fall back to an old account if the new document cannot be verified.
        self.session.last = None;
        self.session.pending = matches!(step, Step::Open { .. } | Step::Focus { .. })
            .then(|| (Instant::now(), id.to_owned(), step.clone()));
        let mut budget = Duration::from_millis(450);
        if let Some((_, deadline)) = &self.command_clock {
            budget = budget.min(
                deadline
                    .borrow()
                    .saturating_duration_since(Instant::now())
                    .saturating_sub(Duration::from_millis(40)),
            );
        }
        if budget.is_zero() {
            return;
        }
        let probe = async {
            loop {
                if let Some(tab) =
                    Foreground::destination(&self.drivers, id, self.page_origin.as_ref()).await
                {
                    if tab.target().is_some_and(|(_, url)| expected(step, url)) {
                        return Some(tab);
                    }
                }
                #[cfg(test)]
                if self.drivers.mock.is_some() {
                    return None;
                }
                if !matches!(step, Step::Open { .. }) {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        };
        if let Ok(Some(tab)) = tokio::time::timeout(budget, probe).await {
            self.session.pending = None;
            self.session.last = Some((Instant::now(), tab));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Surface, Workspace};

    #[test]
    fn expired_destination_does_not_supply_a_tab() {
        let tab = Foreground::simulated(&Surface {
            id: "personal:1".into(),
            title: String::new(),
            workspace: Workspace::Personal,
            location: "https://www.google.com/".into(),
            active: true,
        });
        let mut session = Session {
            last: Some((Instant::now() - TTL, tab)),
            pending: None,
        };
        assert!(session.resolve(None).is_none());
        assert!(session.last.is_none());
    }

    #[test]
    fn verify_origin_and_specific_resource_before_handoff() {
        let mut open = Step::Open {
            workspace: Workspace::Personal,
            target: "https://www.google.com/".into(),
            reuse_domain: None,
        };
        assert!(expected(&open, "https://www.google.com/search?q=Rust"));
        assert!(!expected(&open, "https://www.google.com.example.org/"));
        assert!(!expected(&open, "http://www.google.com/"));
        if let Step::Open { target, .. } = &mut open {
            *target = "https://github.com/org/project".into();
        }
        assert!(!expected(&open, "https://github.com/other/project"));
    }
}
