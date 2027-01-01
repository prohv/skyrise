use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String")]
pub enum Workspace {
    #[default]
    Personal,
    Work,
    Named([u8; 32]),
}

impl TryFrom<String> for Workspace {
    type Error = String;
    fn try_from(name: String) -> Result<Self, String> {
        match name.as_str() {
            "personal" => Ok(Self::Personal),
            "work" => Ok(Self::Work),
            _ if !name.is_empty()
                && name.len() <= 32
                && name.bytes().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_')
                }) =>
            {
                let mut buf = [0; 32];
                buf[..name.len()].copy_from_slice(name.as_bytes());
                Ok(Self::Named(buf))
            }
            _ => Err(format!(
                "invalid scope {name:?}, use 1-32 lowercase letters, digits, - or _"
            )),
        }
    }
}
impl Workspace {
    pub fn name(&self) -> &str {
        match self {
            Self::Personal => "personal",
            Self::Work => "work",
            Self::Named(b) => std::str::from_utf8(b)
                .unwrap()
                .trim_end_matches(char::from(0)),
        }
    }
}
impl From<Workspace> for String {
    fn from(ws: Workspace) -> Self {
        ws.name().into()
    }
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

/// A single externally tagged action keeps generation short and unambiguous.
/// Surface arguments are one-based indices into the current request only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PlannerActionDto {
    Focus(String),
    Close(String),
    Open(String),
    OpenWork(String),
    Media(MediaAction),
    #[serde(rename = "play_yt_music")]
    PlayMusic(String),
    #[serde(rename = "play_youtube")]
    PlayVideo(String),
    #[serde(rename = "search_yt_music")]
    SearchMusic(String),
    SearchYoutube(String),
    SearchGoogle(String),
    SearchGithub(String),
    Draft {
        tab: String,
        text: String,
    },
    Page(String),
    Browse(String),
    Unknown(String),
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

/// Grounded navigation decisions carry only references from the current prompt.
#[derive(Debug, PartialEq, Eq)]
pub enum ContentDecision {
    OpenItem(usize),
    Ambiguous,
    InsufficientEvidence,
    Unsupported,
}

/// Transport-agnostic predicate used by bounded SPA-safe waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitPredicate {
    AnySelector(Vec<String>),
}

/// Transport-agnostic multi-step plan executed by the Engine FSM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub goal: String,
    pub workspace: Workspace,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Playback {
    Result { url: String },
    Item { url: String, id: String },
    Speed { id: String, hundredths: u16 },
}

/// The driver receives a bounded operation, never executable model output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ControlAction {
    Toggle(bool),
    Select(String),
    Adjust(String),
    Focus,
    Scroll(String),
    Expand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Image,
    Post,
    Article,
    Card,
}

/// Viewport-clipped bounds in browser CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Local snapshot identity. Only a numbered description goes to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentItem {
    pub href: String,
    pub kind: ItemKind,
    pub text: String,
    pub image: bool,
    pub bounds: Bounds,
    /// Same-image grouping within this observation. This is never a URL.
    pub image_source: Option<u16>,
}

/// A single policy-checked step inside a `Plan` (no browser/CDP types).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Windows(crate::drivers::native::Action),
    Parallel(crate::drivers::native::ParallelReads),
    Interact {
        source: String,
        action: crate::adapters::actions::Action,
    },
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
    Playback(Playback),
    WaitFor {
        predicate: WaitPredicate,
    },
    ClickTarget {
        selectors: Vec<String>,
        skip_sponsored: bool,
    },
    WhatsAppDraft {
        contact: String,
        text: String,
    },
    Control {
        ref_id: String,
        action: ControlAction,
    },
    NavigateSection {
        source: String,
        label: String,
    },
    OpenItem {
        page: String,
        index: usize,
        item: ContentItem,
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
            Step::Windows(action) => action.risk(),
            Step::Parallel(_) => RiskTier::Read,
            Step::Interact { action, .. } => action.risk(),
            Step::WaitFor { .. } | Step::Unknown { .. } => RiskTier::Read,
            Step::Close { .. } if confirm_close => RiskTier::Commit,
            Step::Open { .. }
            | Step::Focus { .. }
            | Step::Close { .. }
            | Step::Media { .. }
            | Step::Playback(_)
            | Step::ClickTarget { .. }
            | Step::Control { .. }
            | Step::NavigateSection { .. }
            | Step::OpenItem { .. }
            | Step::ClickRef { .. } => RiskTier::Navigate,
            Step::Draft { .. } | Step::WhatsAppDraft { .. } | Step::DraftRef { .. } => {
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
    Toggle,
    Expand,
    Adjust,
    Select,
    Focus,
    Scroll,
    Click,
    Draft,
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
    fn intent_roundtrip_and_single_action_contract() {
        let intent = Intent::Open {
            workspace: Workspace::Work,
            target: "https://github.com".into(),
        };
        let json = serde_json::to_string(&intent).unwrap();
        let parsed: Intent = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, intent);

        let dto: PlannerActionDto =
            serde_json::from_str(r#"{"play_yt_music":"The Weeknd"}"#).unwrap();
        assert_eq!(dto, PlannerActionDto::PlayMusic("The Weeknd".into()));
        assert!(serde_json::from_str::<PlannerActionDto>(r#"{"focus":"1","close":"1"}"#).is_err());
    }
}
