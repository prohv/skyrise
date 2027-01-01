use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::EngineError;
use crate::types::Workspace;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub general: GeneralConfig,
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub hotkeys: HotkeysConfig,
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub audio: AudioConfig,
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub asr: AsrConfig,
    pub planner: PlannerConfig,
    #[serde(default)]
    pub scopes: HashMap<Workspace, crate::scopes::Scope>,
    pub browsers: HashMap<Workspace, BrowserConfig>,
    #[serde(default)]
    pub aliases: HashMap<String, AliasEntry>,
    #[serde(default = "default_templates")]
    pub templates: HashMap<String, TemplateEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GeneralConfig {
    #[serde(default)]
    pub default_scope: Option<Workspace>,
    #[serde(default)]
    pub default_workspace: Workspace,
    pub log_level: String,
    #[serde(default = "default_true")]
    pub confirm_close: bool,
    #[serde(default = "default_max_steps")]
    pub max_plan_steps: usize,
    #[serde(default = "default_plan_timeout_secs")]
    pub plan_timeout_secs: u64,
    #[serde(default)]
    pub command_limits: CommandLimits,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CommandLimits {
    pub shortcut_ms: u64,
    pub simple_ms: u64,
    pub page_ms: u64,
    pub visual_ms: u64,
    pub multi_step_ms: u64,
    pub simple_model_calls: usize,
    pub page_model_calls: usize,
    pub visual_model_calls: usize,
    pub multi_step_model_calls: usize,
}

impl Default for CommandLimits {
    fn default() -> Self {
        Self {
            shortcut_ms: 3000,
            simple_ms: 3000,
            page_ms: 3000,
            visual_ms: 6000,
            multi_step_ms: 15_000,
            simple_model_calls: 1,
            page_model_calls: 2,
            visual_model_calls: 2,
            multi_step_model_calls: 3,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(not(feature = "voice"), allow(dead_code))]
pub struct HotkeysConfig {
    pub ptt: String,
    pub confirm: String,
    pub cancel: String,
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(not(feature = "voice"), allow(dead_code))]
pub struct AudioConfig {
    pub min_clip_ms: u64,
    pub max_clip_ms: u64,
    pub target_sample_rate: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(not(feature = "voice"), allow(dead_code))]
pub struct AsrConfig {
    pub model_path: String,
    pub threads: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlannerConfig {
    pub base_url: String,
    pub model: String,
    pub timeout_ms: u64,
    #[serde(default)]
    pub temperature: f32,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "default_true")]
    pub auto_start: bool,
    #[serde(default = "default_reasoning_effort")]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub vision_enabled: bool,
}

fn timeout() -> u64 {
    45
}
fn default_true() -> bool {
    true
}

fn default_max_steps() -> usize {
    5
}

fn default_plan_timeout_secs() -> u64 {
    15
}

fn default_max_tokens() -> u32 {
    256
}

fn default_reasoning_effort() -> Option<String> {
    Some("none".to_string())
}

#[derive(Debug, Default, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Auto,
    Cdp,
    Bidi,
}

impl BrowserConfig {
    pub fn process(&self, id: Workspace) -> String {
        if !self.executable.is_empty() {
            return std::path::Path::new(&self.executable)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
        }
        format!(
            "{}.exe",
            match id {
                Workspace::Personal => "chrome",
                Workspace::Work => "brave",
                _ => id.name(),
            }
        )
    }
    pub fn bidi(&self, id: Workspace) -> bool {
        match self.protocol {
            Protocol::Bidi => true,
            Protocol::Cdp => false,
            Protocol::Auto => {
                self.port.is_some()
                    || matches!(self.process(id).as_str(), "firefox.exe" | "zen.exe")
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct BrowserConfig {
    #[serde(default, alias = "trial_account")]
    pub launch_account: Option<String>,
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default)]
    pub executable: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub user_data_dir: String,
    #[serde(default = "timeout")]
    pub handshake_timeout_secs: u64,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct AliasEntry {
    pub workspace: Workspace,
    pub url: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TemplateEntry {
    pub workspace: Workspace,
    pub url_template: String,
}

pub fn default_templates() -> HashMap<String, TemplateEntry> {
    HashMap::from([
        (
            "youtube_search".to_string(),
            TemplateEntry {
                workspace: Workspace::Personal,
                url_template: "https://www.youtube.com/results?search_query={query}".to_string(),
            },
        ),
        (
            "yt_music_search".to_string(),
            TemplateEntry {
                workspace: Workspace::Personal,
                url_template: "https://music.youtube.com/search?q={query}".to_string(),
            },
        ),
        (
            "github_search".to_string(),
            TemplateEntry {
                workspace: Workspace::Work,
                url_template: "https://github.com/search?q={query}".to_string(),
            },
        ),
        (
            "google_search".to_string(),
            TemplateEntry {
                workspace: Workspace::Personal,
                url_template: "https://www.google.com/search?q={query}".to_string(),
            },
        ),
    ])
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, EngineError> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| EngineError::Config(format!("failed to read {}: {e}", path.display())))?;
        Self::from_toml_str(&raw)
    }

    pub fn from_toml_str(raw: &str) -> Result<Self, EngineError> {
        let mut cfg: Config = toml::from_str(raw)
            .map_err(|e| EngineError::Config(format!("invalid TOML config: {e}")))?;

        cfg.asr.model_path = expand_env_vars(&cfg.asr.model_path);
        let mut roots = std::collections::HashSet::new();
        let mut ports = std::collections::HashSet::new();
        for (&id, b) in &mut cfg.browsers {
            b.executable = expand_env_vars(&b.executable);
            if b.bidi(id) {
                let port = b.port.unwrap_or(9222);
                if port == 0 || !ports.insert(port) {
                    return Err(EngineError::Config(
                        "each BiDi connection needs a unique nonzero port".into(),
                    ));
                }
            } else if b.user_data_dir.trim().is_empty() || b.port.is_some() {
                return Err(EngineError::Config(
                    "CDP requires user_data_dir and no port".into(),
                ));
            }
            if let Some(p) = &mut b.profile {
                *p = expand_env_vars(p);
                if p.trim().is_empty() {
                    return Err(EngineError::Config("empty browser profile".into()));
                }
            }

            b.user_data_dir = expand_env_vars(&b.user_data_dir);
            if let Some(account) = &b.launch_account {
                let valid_folder = b.profile.as_deref().is_some_and(|folder| {
                    Path::new(folder).file_name().and_then(|n| n.to_str()) == Some(folder)
                });
                if account.trim().is_empty()
                    || !valid_folder
                    || b.bidi(id)
                    || !Path::new(&b.executable).is_absolute()
                    || b.process(id) != "chrome.exe"
                    || !Path::new(&b.user_data_dir).is_absolute()
                {
                    return Err(EngineError::Config("launch_account requires an absolute Chrome executable, absolute user data directory and a profile folder name".into()));
                }
            } else if !b.bidi(id) {
                let root = Path::new(&b.user_data_dir);
                let key = root
                    .canonicalize()
                    .unwrap_or_else(|_| root.to_owned())
                    .to_string_lossy()
                    .to_ascii_lowercase();
                if !roots.insert(key) {
                    return Err(EngineError::Config(
                        "duplicate CDP root. Share one browser entry across scopes".into(),
                    ));
                }
            }
        }
        crate::scopes::validate(&mut cfg).map_err(EngineError::Config)?;
        // Normalize alias keys to lowercase for O(1) Tier-0 lookups.
        cfg.aliases = cfg
            .aliases
            .into_iter()
            .map(|(k, v)| (k.trim().to_lowercase(), v))
            .collect();

        // Merge missing default templates with user-configured templates.
        let mut merged_templates = default_templates();
        for (k, v) in cfg.templates {
            merged_templates.insert(k.trim().to_lowercase(), v);
        }
        cfg.templates = merged_templates;

        Ok(cfg)
    }

    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub fn asr_model_path(&self) -> PathBuf {
        PathBuf::from(&self.asr.model_path)
    }
}

/// Expands `%LOCALAPPDATA%` and `%APPDATA%` environment variables in config paths.
pub fn expand_env_vars(input: &str) -> String {
    let mut out = input.to_string();
    for key in ["LOCALAPPDATA", "APPDATA"] {
        let token = format!("%{key}%");
        if out.contains(&token) {
            if let Ok(val) = std::env::var(key) {
                out = out.replace(&token, &val);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example_config_and_expands_env_vars() {
        let raw = include_str!("../config.example.toml");
        let cfg = Config::from_toml_str(raw).expect("example config should parse");

        assert_eq!(cfg.general.default_workspace, Workspace::Personal);
        assert!(cfg.general.confirm_close);
        assert_eq!(cfg.planner.model, "qwen3.5-4b");
        assert_eq!(cfg.planner.reasoning_effort.as_deref(), Some("none"));
        assert!(cfg.aliases.contains_key("github"));
        assert!(cfg.aliases.contains_key("work gmail"));
        assert_eq!(cfg.aliases["github"].workspace, Workspace::Work);
        assert!(!cfg.browsers[&Workspace::Personal]
            .user_data_dir
            .contains("%LOCALAPPDATA%"));
        assert!(!cfg.asr.model_path.contains("%APPDATA%"));

        // Omitting confirm_close must default to true.
        let omitted_confirm = include_str!("../config.example.toml")
            .replace("confirm_close = true\n", "")
            .replace("confirm_close = true\r\n", "");
        let cfg_omitted = Config::from_toml_str(&omitted_confirm).unwrap();
        assert!(cfg_omitted.general.confirm_close);
    }
}
