use tokio::time::{Duration, Instant};

use crate::drivers::observe::RefMap;
use crate::types::{Intent, RiskTier, Step, Tier2ActionDto, Tier2ActionKind};

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    ExecuteNow,
    RequireConfirm,
}

#[derive(Debug)]
pub struct PolicyGate {
    confirm_close: bool,
    pending: Option<(Intent, Instant)>,
    pending_step: Option<(Step, Instant)>,
}

impl Default for PolicyGate {
    fn default() -> Self {
        Self::new(true)
    }
}

impl PolicyGate {
    pub fn new(confirm_close: bool) -> Self {
        Self {
            confirm_close,
            pending: None,
            pending_step: None,
        }
    }

    #[cfg(test)]
    pub fn evaluate(&mut self, intent: &Intent) -> PolicyDecision {
        let tier = match intent {
            Intent::Close { .. } if self.confirm_close => RiskTier::Commit,
            _ => intent.risk_tier(),
        };
        self.evaluate_tier(intent, tier)
    }

    pub fn evaluate_step(&mut self, step: &Step) -> PolicyDecision {
        let tier = step.risk_tier(self.confirm_close);
        match tier {
            RiskTier::Read | RiskTier::Navigate | RiskTier::Draft => PolicyDecision::ExecuteNow,
            RiskTier::Commit => {
                self.pending_step = Some((step.clone(), Instant::now() + CONFIRM_TIMEOUT));
                PolicyDecision::RequireConfirm
            }
        }
    }

    #[cfg(test)]
    pub fn evaluate_tier(&mut self, intent: &Intent, tier: RiskTier) -> PolicyDecision {
        match tier {
            RiskTier::Read | RiskTier::Navigate | RiskTier::Draft => PolicyDecision::ExecuteNow,
            RiskTier::Commit => {
                self.pending = Some((intent.clone(), Instant::now() + CONFIRM_TIMEOUT));
                PolicyDecision::RequireConfirm
            }
        }
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some() || self.pending_step.is_some()
    }

    pub fn next_expiry(&self) -> Option<Instant> {
        self.pending
            .as_ref()
            .map(|(_, exp)| *exp)
            .or_else(|| self.pending_step.as_ref().map(|(_, exp)| *exp))
    }

    #[allow(dead_code)]
    pub fn take_confirmed(&mut self) -> Option<Intent> {
        let (intent, exp) = self.pending.take()?;
        if Instant::now() <= exp {
            Some(intent)
        } else {
            None
        }
    }

    pub fn take_confirmed_step(&mut self) -> Option<Step> {
        let (step, exp) = self.pending_step.take()?;
        if Instant::now() <= exp {
            Some(step)
        } else {
            None
        }
    }

    pub fn clear(&mut self) {
        self.pending.take();
        self.pending_step.take();
    }
}

/// Rust-enforced Tier-2 prompt-injection guards:
/// - Rejects any cross-tab/cross-workspace switch or arbitrary URL navigation.
/// - Rejects `commit` / `close` actions.
/// - Ensures `ref_id` is in the active disposable `RefMap`.
pub fn validate_tier2_action(
    dto: &Tier2ActionDto,
    pinned_surface_id: Option<&str>,
    ref_map: &RefMap,
) -> Result<Option<Step>, String> {
    if pinned_surface_id.is_none() {
        return Err("Tier-2 action rejected: no pinned target_id".into());
    }
    match dto.action {
        Tier2ActionKind::Fail => Ok(None),
        Tier2ActionKind::Click => {
            let ref_id = dto
                .ref_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Tier-2 click missing ref_id".to_string())?;
            let target = ref_map.get(ref_id).ok_or("unknown or stale click target")?;
            // The driver rechecks live DOM semantics, including menu-only buttons.
            if !matches!(target.role.as_str(), "link" | "tab" | "button") {
                return Err("page click requires a link, tab or menu".into());
            }
            Ok(Some(Step::ClickRef {
                ref_id: ref_id.to_string(),
            }))
        }
        Tier2ActionKind::Draft => {
            let ref_id = dto
                .ref_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Tier-2 draft missing ref_id".to_string())?;
            if !ref_map
                .get(ref_id)
                .is_some_and(|r| matches!(r.role.as_str(), "textbox" | "searchbox"))
            {
                return Err(format!(
                    "Tier-2 draft rejected: unknown or stale ref '{ref_id}'"
                ));
            }
            let text = dto
                .text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Tier-2 draft missing text".to_string())?;
            Ok(Some(Step::DraftRef {
                ref_id: ref_id.to_string(),
                text: text.to_string(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{MediaAction, Workspace};

    #[test]
    fn commit_requires_confirm_and_navigate_executes_now() {
        let mut gate = PolicyGate::default();

        let nav = Intent::Open {
            workspace: Workspace::Personal,
            target: "https://youtube.com".into(),
        };
        assert_eq!(gate.evaluate(&nav), PolicyDecision::ExecuteNow);
        assert!(!gate.has_pending());

        let close = Intent::Close {
            surface_id: "personal:1".into(),
        };
        assert_eq!(gate.evaluate(&close), PolicyDecision::RequireConfirm);
        assert!(gate.has_pending());
        assert_eq!(gate.take_confirmed(), Some(close.clone()));
        assert!(!gate.has_pending());

        let mut no_confirm_gate = PolicyGate::new(false);
        assert_eq!(no_confirm_gate.evaluate(&close), PolicyDecision::ExecuteNow);
        assert!(!no_confirm_gate.has_pending());

        let media = Intent::Media {
            command: MediaAction::Pause,
        };
        assert_eq!(gate.evaluate(&media), PolicyDecision::ExecuteNow);
    }

    #[test]
    fn tier2_validation_rejects_unpinned_or_unknown_refs() {
        let ref_map = RefMap::default();
        let dto = Tier2ActionDto {
            action: Tier2ActionKind::Click,
            ref_id: Some("@e1".into()),
            text: None,
            reason: None,
        };
        assert!(validate_tier2_action(&dto, None, &ref_map).is_err());
        assert!(validate_tier2_action(&dto, Some("personal:1"), &ref_map).is_err());
    }
}
