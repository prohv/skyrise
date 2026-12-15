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

/// Canonical intent emitted by BOTH Tier-0 and the LLM Planner.
/// Never include browser-specific terms like "cdp" or "tab" here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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

impl Intent {
    pub fn risk_tier(&self) -> RiskTier {
        match self {
            Intent::Media { .. }
            | Intent::Focus { .. }
            | Intent::Open { .. }
            | Intent::Unknown { .. } => RiskTier::Navigate,
            Intent::Draft { .. } => RiskTier::Draft,
            Intent::Close { .. } => RiskTier::Commit,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionOutcome {
    Done(String),
    Ignored(String),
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
            RiskTier::Commit
        );
    }

    #[test]
    fn intent_json_roundtrip_and_schema() {
        let intent = Intent::Open {
            workspace: Workspace::Work,
            target: "https://github.com".into(),
        };
        let json = serde_json::to_string(&intent).unwrap();
        let parsed: Intent = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, intent);

        let schema = schemars::schema_for!(Intent);
        let schema_json = serde_json::to_value(&schema).unwrap();
        assert!(schema_json.get("oneOf").is_some() || schema_json.get("anyOf").is_some());
    }
}
