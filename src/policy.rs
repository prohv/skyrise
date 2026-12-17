use crate::drivers::observe::{AxRef, RefMap};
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

fn sensitive_label(label: &str, control: bool) -> bool {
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
        || (control && padded.contains(" post "))
}

/// Content tools may only follow an observed, same-origin HTTPS link.
/// A feed excerpt can mention "post" without being a publishing control.
pub fn allowed_item(page: &str, item: &crate::types::ContentItem) -> bool {
    let (Ok(source), Ok(target)) = (reqwest::Url::parse(page), reqwest::Url::parse(&item.href))
    else {
        return false;
    };
    if sensitive_label(&item.text, false)
        || target.scheme() != "https"
        || source.origin() != target.origin()
        || source == target
        || !target.username().is_empty()
        || target.password().is_some()
    {
        return false;
    }
    let path = format!(
        "{}?{}#{}",
        target.path(),
        target.query().unwrap_or_default(),
        target.fragment().unwrap_or_default()
    );
    let Ok(route) = urlencoding::decode(&path) else {
        return false;
    };
    !sensitive_label(&route, false)
        && !route
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| {
                matches!(
                    part.to_ascii_lowercase().as_str(),
                    "signout" | "revoke" | "follow" | "like" | "share" | "compose"
                )
            })
}

/// The planner and the execution gate use the same role and state constraints.
pub fn control_tools(target: &AxRef) -> Vec<Tier2ActionKind> {
    use Tier2ActionKind::*;
    if sensitive_label(&target.name, true) || sensitive_label(&target.state.context, true) {
        return vec![];
    }
    let role = target.role.as_str();
    let state = &target.state;
    let mut tools = match role {
        "link" | "tab" => vec![Click],
        "textbox" | "searchbox" => vec![Focus, Draft],
        "radio" | "option" | "menuitemradio" | "combobox" => vec![Select],
        "slider" => vec![Adjust],
        "button" if state.expanded.is_some() && state.popup => vec![Click],
        _ => vec![],
    };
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
    ) && (state.toggle.is_some() || state.expanded.is_some() || state.popup)
    {
        tools.push(Toggle);
    }
    if matches!(
        role,
        "button" | "combobox" | "disclosuretriangle" | "menuitem"
    ) && (state.expanded == Some(false) || (state.expanded.is_none() && state.popup))
    {
        tools.push(Expand);
    }
    tools
}

/// Only accept an offered control on this disposable snapshot of the pinned tab.
pub fn validate_tier2_action(
    dto: &Tier2ActionDto,
    pinned_surface_id: Option<&str>,
    ref_map: &RefMap,
) -> Result<Option<Step>, String> {
    use Tier2ActionKind::*;
    let sid = pinned_surface_id.ok_or("missing pinned tab")?;
    ref_map.url_for(sid).map_err(|_| "stale page scope")?;
    if dto.action == Fail {
        return Ok(None);
    }
    let id = dto.ref_id.as_deref().ok_or("missing control ref")?.trim();
    let value = dto.text.as_deref().unwrap_or_default().trim();
    if dto.action == Scroll {
        if id != "@page" || !matches!(value, "up" | "down") {
            return Err("invalid scroll".into());
        }
        return Ok(Some(Step::Control {
            ref_id: id.into(),
            action: ControlAction::Scroll(value.into()),
        }));
    }
    let target = ref_map.get(id).ok_or("unknown or stale control")?;
    if !control_tools(target).contains(&dto.action) {
        return Err("unsafe or incompatible control".into());
    }
    let action = match dto.action {
        Click => return Ok(Some(Step::ClickRef { ref_id: id.into() })),
        Draft if !value.is_empty() => {
            return Ok(Some(Step::DraftRef {
                ref_id: id.into(),
                text: value.into(),
            }))
        }
        Toggle => ControlAction::Toggle(match value {
            "on" | "true" => true,
            "off" | "false" => false,
            _ => return Err("toggle requires on or off".into()),
        }),
        Expand => ControlAction::Expand,
        Focus => ControlAction::Focus,
        Select if target.role != "combobox" || (!value.is_empty() && value.len() <= 120) => {
            ControlAction::Select(value.into())
        }
        Adjust => {
            let raw = value.strip_suffix('%').unwrap_or(value);
            let n = raw.parse::<f64>().map_err(|_| "invalid slider value")?;
            if !n.is_finite() || (value.ends_with('%') && !(0.0..=100.0).contains(&n)) {
                return Err("slider value out of range".into());
            }
            ControlAction::Adjust(value.into())
        }
        _ => return Err("invalid control arguments".into()),
    };
    Ok(Some(Step::Control {
        ref_id: id.into(),
        action,
    }))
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
