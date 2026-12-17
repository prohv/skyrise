use crate::drivers::observe::RefMap;
use crate::types::{ControlAction, RiskTier, Step, Tier2ActionDto, Tier2ActionKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    ExecuteNow,
    RequireConfirm,
}

#[derive(Debug)]
pub struct PolicyGate {
    confirm_close: bool,
}

impl PolicyGate {
    pub fn new(confirm_close: bool) -> Self {
        Self { confirm_close }
    }

    pub fn evaluate_step(&self, step: &Step) -> PolicyDecision {
        match step.risk_tier(self.confirm_close) {
            RiskTier::Read | RiskTier::Navigate | RiskTier::Draft => PolicyDecision::ExecuteNow,
            RiskTier::Commit => PolicyDecision::RequireConfirm,
        }
    }
}

fn sensitive_label(label: &str) -> bool {
    let normalized = label
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let padded = format!(" {normalized} ");
    [
        "password",
        "passcode",
        "secret",
        "otp",
        "verification code",
        "credit card",
        "log in",
        "login",
        "log out",
        "logout",
        "sign in",
        "sign out",
        "sign up",
        "delete",
        "remove",
        "subscribe",
        "unsubscribe",
        "purchase",
        "buy",
        "checkout",
        "pay",
        "transfer",
        "submit",
        "send",
        "post",
        "publish",
        "confirm",
        "authorize",
        "grant access",
        "allow permissions",
        "place order",
        "accept terms",
        "reset account",
    ]
    .iter()
    .any(|term| padded.contains(&format!(" {term} ")))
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
    let sid = pinned_surface_id.ok_or("missing pinned tab")?;
    ref_map.url_for(sid).map_err(|_| "stale page scope")?;
    if let Some(r) = dto.ref_id.as_deref().and_then(|id| ref_map.get(id.trim())) {
        if sensitive_label(&r.name) || sensitive_label(&r.state.context) {
            return Err("sensitive control blocked".into());
        }
    }
    match dto.action {
        Tier2ActionKind::Fail => Ok(None),
        Tier2ActionKind::Scroll
            if dto.ref_id.as_deref() == Some("@page")
                && matches!(dto.text.as_deref(), Some("up" | "down")) =>
        {
            Ok(Some(Step::Control {
                ref_id: "@page".into(),
                action: ControlAction::Scroll(dto.text.clone().unwrap()),
            }))
        }
        Tier2ActionKind::Click => {
            let ref_id = dto
                .ref_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Tier-2 click missing ref_id".to_string())?;
            let target = ref_map.get(ref_id).ok_or("unknown or stale click target")?;
            // The driver rechecks live DOM semantics, including menu-only buttons.
            if !matches!(target.role.as_str(), "link" | "tab")
                && !(target.role == "button"
                    && target.state.expanded.is_some()
                    && target.state.popup)
            {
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
        kind => {
            let id = dto.ref_id.as_deref().ok_or("missing control ref")?;
            let target = ref_map.get(id).ok_or("unknown or stale control")?;
            let role = target.role.as_str();
            let state = &target.state;
            let value = dto.text.as_deref().unwrap_or_default().trim();
            let action = match kind {
                Tier2ActionKind::Toggle
                    if matches!(
                        role,
                        "button"
                            | "checkbox"
                            | "switch"
                            | "togglebutton"
                            | "menuitemcheckbox"
                            | "disclosuretriangle"
                            | "combobox"
                            | "menuitem"
                    ) && (state.toggle.is_some() || state.expanded.is_some() || state.popup) =>
                {
                    ControlAction::Toggle(match value {
                        "on" | "true" => true,
                        "off" | "false" => false,
                        _ => return Err("toggle requires on or off".into()),
                    })
                }
                Tier2ActionKind::Expand
                    if (state.expanded == Some(false)
                        || (state.expanded.is_none() && state.popup))
                        && matches!(
                            role,
                            "button" | "combobox" | "disclosuretriangle" | "menuitem"
                        ) =>
                {
                    ControlAction::Expand
                }
                Tier2ActionKind::Focus if matches!(role, "textbox" | "searchbox") => {
                    ControlAction::Focus
                }
                Tier2ActionKind::Select
                    if matches!(role, "radio" | "option" | "menuitemradio")
                        || (role == "combobox" && !value.is_empty() && value.len() <= 120) =>
                {
                    ControlAction::Select(value.into())
                }
                Tier2ActionKind::Adjust if role == "slider" => {
                    let raw = value.strip_suffix('%').unwrap_or(value);
                    let n = raw.parse::<f64>().map_err(|_| "invalid slider value")?;
                    if !n.is_finite() || (value.ends_with('%') && !(0.0..=100.0).contains(&n)) {
                        return Err("slider value out of range".into());
                    }
                    ControlAction::Adjust(value.into())
                }
                _ => return Err("operation incompatible with observed control".into()),
            };
            Ok(Some(Step::Control {
                ref_id: id.into(),
                action,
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
        let gate = PolicyGate::new(true);
        let close = Step::Close {
            surface_id: "personal:1".into(),
        };
        assert_eq!(gate.evaluate_step(&close), PolicyDecision::RequireConfirm);
        assert_eq!(
            PolicyGate::new(false).evaluate_step(&close),
            PolicyDecision::ExecuteNow
        );
        let open = Step::Open {
            workspace: Workspace::Personal,
            target: "https://example.com".into(),
            reuse_domain: None,
        };
        assert_eq!(gate.evaluate_step(&open), PolicyDecision::ExecuteNow);
        let media = Step::Media {
            command: MediaAction::Pause,
        };
        assert_eq!(gate.evaluate_step(&media), PolicyDecision::ExecuteNow);
    }

    #[test]
    fn only_safe_compatible_controls_on_original_tab() {
        use crate::drivers::observe::{AxRef, ControlState, PageSnapshot};
        let mut snap = PageSnapshot {
            surface_id: "work:a".into(),
            url: "https://example.org/".into(),
            title: String::new(),
            refs: vec![AxRef {
                ref_id: "@e1".into(),
                backend_node_id: 1,
                role: "switch".into(),
                name: "Captions".into(),
                state: ControlState {
                    toggle: Some(false),
                    ..Default::default()
                },
            }],
        };
        let mut dto = Tier2ActionDto {
            action: Tier2ActionKind::Toggle,
            ref_id: Some("@e1".into()),
            text: Some("on".into()),
            reason: None,
        };
        let refs = RefMap::from_snapshot(&snap);
        assert!(validate_tier2_action(&dto, Some("work:a"), &refs).is_ok());
        assert!(validate_tier2_action(&dto, Some("personal:a"), &refs).is_err());
        snap.refs[0].name = "Send payment".into();
        assert!(
            validate_tier2_action(&dto, Some("work:a"), &RefMap::from_snapshot(&snap)).is_err()
        );
        dto.action = Tier2ActionKind::Adjust;
        assert!(validate_tier2_action(&dto, Some("work:a"), &refs).is_err());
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
