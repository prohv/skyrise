use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum Workspace {
    #[default]
    Personal,
    Work,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    Read,
    Navigate,
    Draft,
    Commit,
}

/// Transport-agnostic representation of a controllable surface (a browser tab in V0,
/// a Warp pane or T3 thread in V1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Surface {
    /// Opaque ID prefixed by driver, e.g., "personal:ABC123" or "work:DEF456"
    pub id: String,
    pub workspace: Workspace,
    pub title: String,
    /// Optional URL or identifier (empty for non-web apps in V1)
    pub location: String,
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MediaAction {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Focus,
    Open,
    Close,
    Draft,
    Media,
    Unknown,
}

/// Flat wire DTO for constrained JSON-schema decoding on local 4B models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlannerActionDto {
    pub action: ActionKind,
    pub workspace: Option<Workspace>,
    pub surface_id: Option<String>,
    pub target: Option<String>,
    pub app_hint: Option<String>,
    pub text: Option<String>,
    pub command: Option<MediaAction>,
    pub reason: Option<String>,
}

fn normalize_opt(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

impl TryFrom<PlannerActionDto> for Intent {
    type Error = String;

    fn try_from(dto: PlannerActionDto) -> Result<Self, Self::Error> {
        let surface_id = normalize_opt(dto.surface_id);
        let target = normalize_opt(dto.target);
        let app_hint = normalize_opt(dto.app_hint);
        let text = normalize_opt(dto.text);
        let reason = normalize_opt(dto.reason);

        match dto.action {
            ActionKind::Focus => {
                let surface_id =
                    surface_id.ok_or_else(|| "focus action missing surface_id".to_string())?;
                Ok(Intent::Focus { surface_id })
            }
            ActionKind::Open => {
                let target = target.ok_or_else(|| "open action missing target".to_string())?;
                Ok(Intent::Open {
                    workspace: dto.workspace.unwrap_or_default(),
                    target,
                })
            }
            ActionKind::Close => {
                let surface_id =
                    surface_id.ok_or_else(|| "close action missing surface_id".to_string())?;
                Ok(Intent::Close { surface_id })
            }
            ActionKind::Draft => {
                let text = text.ok_or_else(|| "draft action missing text".to_string())?;
                Ok(Intent::Draft {
                    workspace: dto.workspace.unwrap_or_default(),
                    surface_id,
                    app_hint,
                    text,
                })
            }
            ActionKind::Media => {
                let command = dto
                    .command
                    .ok_or_else(|| "media action missing command".to_string())?;
                Ok(Intent::Media { command })
            }
            ActionKind::Unknown => Ok(Intent::Unknown {
                reason: reason.unwrap_or_else(|| "unsupported command".to_string()),
            }),
        }
    }
}

/// Canonical intent emitted by BOTH Tier-0 and the LLM Planner.
/// Never include browser-specific terms like "cdp" or "tab" here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Intent {
    /// Bring an existing surface to focus by its opaque `Surface.id`.
    Focus { surface_id: String },
    /// Open a URL or known alias in the target workspace.
    Open {
        workspace: Workspace,
        target: String,
    },
    /// Close an existing surface by its opaque `Surface.id`.
    Close { surface_id: String },
    /// Insert draft text into a supported composer WITHOUT submitting/pressing Enter.
    Draft {
        workspace: Workspace,
        /// Target surface_id if already open, or None to match by app_hint (e.g., "whatsapp", "gmail", "gemini", "chatgpt")
        surface_id: Option<String>,
        app_hint: Option<String>,
        text: String,
    },
    /// Control system-wide media playback (YouTube, YT Music, etc.).
    Media { command: MediaAction },
    /// The command could not be matched or is outside V0 capabilities.
    Unknown { reason: String },
}

#[cfg(test)]
impl Intent {
    pub fn risk_tier(&self) -> RiskTier {
        match self {
            Intent::Media { .. }
            | Intent::Focus { .. }
            | Intent::Open { .. }
            | Intent::Close { .. }
            | Intent::Unknown { .. } => RiskTier::Navigate,
            Intent::Draft { .. } => RiskTier::Draft,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionOutcome {
    Done(String),
    Ignored(String),
}

/// Transport-agnostic predicate used by bounded SPA-safe waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitPredicate {
    AnySelector(Vec<String>),
    AnyInteractive,
}

/// Transport-agnostic multi-step plan executed by the Engine FSM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub goal: String,
    pub workspace: Workspace,
    pub steps: Vec<Step>,
}

/// A single policy-checked step inside a `Plan` (no browser/CDP types).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Open {
        workspace: Workspace,
        target: String,
        reuse_domain: Option<String>,
    },
    Focus {
        surface_id: String,
    },
    Close {
        surface_id: String,
    },
    Draft {
        workspace: Workspace,
        surface_id: Option<String>,
        app_hint: Option<String>,
        text: String,
    },
    Media {
        command: MediaAction,
    },
    WaitFor {
        predicate: WaitPredicate,
        timeout_ms: u64,
    },
    ClickTarget {
        selectors: Vec<String>,
        skip_sponsored: bool,
    },
    DraftTarget {
        selectors: Vec<String>,
        text: String,
    },
    ClickRef {
        ref_id: String,
    },
    DraftRef {
        ref_id: String,
        text: String,
    },
    Unknown {
        reason: String,
    },
}

impl Step {
    pub fn risk_tier(&self, confirm_close: bool) -> RiskTier {
        match self {
            Step::WaitFor { .. } | Step::Unknown { .. } => RiskTier::Read,
            Step::Close { .. } if confirm_close => RiskTier::Commit,
            Step::Open { .. }
            | Step::Focus { .. }
            | Step::Close { .. }
            | Step::Media { .. }
            | Step::ClickTarget { .. }
            | Step::ClickRef { .. } => RiskTier::Navigate,
            Step::Draft { .. } | Step::DraftTarget { .. } | Step::DraftRef { .. } => {
                RiskTier::Draft
            }
        }
    }
}

impl From<Intent> for Plan {
    fn from(intent: Intent) -> Self {
        let workspace = match &intent {
            Intent::Open { workspace, .. } | Intent::Draft { workspace, .. } => *workspace,
            _ => Workspace::default(),
        };
        let step = match intent {
            Intent::Focus { surface_id } => Step::Focus { surface_id },
            Intent::Open { workspace, target } => Step::Open {
                workspace,
                target,
                reuse_domain: None,
            },
            Intent::Close { surface_id } => Step::Close { surface_id },
            Intent::Draft {
                workspace,
                surface_id,
                app_hint,
                text,
            } => Step::Draft {
                workspace,
                surface_id,
                app_hint,
                text,
            },
            Intent::Media { command } => Step::Media { command },
            Intent::Unknown { reason } => Step::Unknown { reason },
        };
        Plan {
            goal: String::new(),
            workspace,
            steps: vec![step],
        }
    }
}

/// Flat wire DTO for Tier-2 observe-act loop (1 action per step).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tier2ActionKind {
    Click,
    Draft,
    Wait,
    Done,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Tier2ActionDto {
    pub action: Tier2ActionKind,
    pub ref_id: Option<String>,
    pub text: Option<String>,
    pub reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intent_risk_tiers_match_policy() {
        assert_eq!(
            Intent::Media {
                command: MediaAction::Pause
            }
            .risk_tier(),
            RiskTier::Navigate
        );
        assert_eq!(
            Intent::Focus {
                surface_id: "personal:1".into()
            }
            .risk_tier(),
            RiskTier::Navigate
        );
        assert_eq!(
            Intent::Draft {
                workspace: Workspace::Personal,
                surface_id: None,
                app_hint: Some("whatsapp".into()),
                text: "hi".into(),
            }
            .risk_tier(),
            RiskTier::Draft
        );
        assert_eq!(
            Intent::Close {
                surface_id: "work:2".into()
            }
            .risk_tier(),
            RiskTier::Navigate
        );
    }

    #[test]
    fn intent_json_roundtrip_and_flat_dto_conversion() {
        let intent = Intent::Open {
            workspace: Workspace::Work,
            target: "https://github.com".into(),
        };
        let json = serde_json::to_string(&intent).unwrap();
        let parsed: Intent = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, intent);

        let dto = PlannerActionDto {
            action: ActionKind::Open,
            workspace: Some(Workspace::Work),
            surface_id: Some("   ".into()),
            target: Some("  https://github.com  ".into()),
            app_hint: Some("".into()),
            text: None,
            command: None,
            reason: None,
        };
        assert_eq!(Intent::try_from(dto).unwrap(), intent);

        let blank_focus = PlannerActionDto {
            action: ActionKind::Focus,
            workspace: Some(Workspace::Personal),
            surface_id: Some("  \t ".into()),
            target: None,
            app_hint: None,
            text: None,
            command: None,
            reason: None,
        };
        assert!(Intent::try_from(blank_focus)
            .unwrap_err()
            .contains("focus action missing surface_id"));
    }
}
