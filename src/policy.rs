use tokio::time::{Duration, Instant};

use crate::types::{Intent, RiskTier};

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
        }
    }

    pub fn evaluate(&mut self, intent: &Intent) -> PolicyDecision {
        let tier = match intent {
            Intent::Close { .. } if self.confirm_close => RiskTier::Commit,
            _ => intent.risk_tier(),
        };
        self.evaluate_tier(intent, tier)
    }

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
        self.pending.is_some()
    }

    pub fn next_expiry(&self) -> Option<Instant> {
        self.pending.as_ref().map(|(_, exp)| *exp)
    }

    pub fn take_confirmed(&mut self) -> Option<Intent> {
        let (intent, exp) = self.pending.take()?;
        if Instant::now() <= exp {
            Some(intent)
        } else {
            None
        }
    }

    pub fn clear(&mut self) -> Option<Intent> {
        self.pending.take().map(|(intent, _)| intent)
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
}
