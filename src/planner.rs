use std::time::{Duration, Instant};

use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::process::Command;
use tracing::{debug, info, warn};

use crate::config::PlannerConfig;
use crate::error::EngineError;
use crate::types::{Intent, Surface};

/// Byte-identical static system prompt for KV prefix caching (ADR-4 / Section 8.6).
const SYSTEM_PROMPT: &str = "You are Skyrise, a local command router. Convert the user's command into exactly one JSON intent matching the schema. Rules: (1) Workspaces: `personal` is Chrome (default, including Gmail, Gemini, YouTube, WhatsApp, Simplenote, Google Workspace). `work` is Brave (GitHub, Notion, ChatGPT, LeetCode, VTOP, work Gmail). (2) Prefer `focus` on an existing matching `surface_id` over `open`. (3) For `open`, `target` MUST be a full `https://` URL. (4) For messages/emails/prompts, always emit `draft` (never claim to send). (5) If the command is ambiguous or unsupported, emit `unknown`.";

pub struct LlmPlanner {
    client: Client,
    base_url: String,
    endpoint: String,
    model: String,
    temperature: f32,
    max_tokens: u32,
    schema: Value,
}

#[derive(Deserialize)]
struct ModelsResponse {
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

enum ModelCheck {
    Ready,
    ServerUpModelMissing,
    ServerDown,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
}

#[derive(Deserialize)]
struct ChatMessage {
    content: String,
}

impl LlmPlanner {
    pub fn new(cfg: &PlannerConfig) -> Result<Self, EngineError> {
        let client = Client::builder()
            .timeout(Duration::from_millis(cfg.timeout_ms))
            .build()
            .map_err(|e| EngineError::Planner(format!("failed to build HTTP client: {e}")))?;

        let base_url = cfg.base_url.trim_end_matches('/').to_string();
        let endpoint = format!("{base_url}/chat/completions");
        let schema = serde_json::to_value(schemars::schema_for!(Intent))
            .map_err(|e| EngineError::Planner(format!("failed to serialize Intent schema: {e}")))?;

        Ok(Self {
            client,
            base_url,
            endpoint,
            model: cfg.model.clone(),
            temperature: cfg.temperature,
            max_tokens: cfg.max_tokens,
            schema,
        })
    }

    /// Checks LM Studio readiness and optionally auto-starts the daemon, server, and model.
    pub async fn ensure_ready(&self, auto_start: bool) -> Result<(), EngineError> {
        let models_url = format!("{}/models", self.base_url);

        match self.check_model_ready(&models_url).await {
            ModelCheck::Ready => {
                info!(model = %self.model, "LM Studio connected and model ready");
                return Ok(());
            }
            state if !auto_start => {
                let reason = match state {
                    ModelCheck::ServerDown => "LM Studio server is not running",
                    ModelCheck::ServerUpModelMissing => "configured model is not loaded",
                    ModelCheck::Ready => unreachable!(),
                };
                warn!(model = %self.model, "{reason} (auto_start=false; Tier-1 will fail until started)");
                return Ok(());
            }
            ModelCheck::ServerDown => {
                info!("LM Studio server offline; starting lms daemon and server...");
                run_lms(&["daemon", "up"]).await?;
                run_lms(&["server", "start"]).await?;
            }
            ModelCheck::ServerUpModelMissing => {
                info!(model = %self.model, "LM Studio server up; loading model...");
            }
        }

        if !matches!(self.check_model_ready(&models_url).await, ModelCheck::Ready) {
            info!(model = %self.model, "loading model via lms...");
            run_lms(&[
                "load",
                &self.model,
                "--gpu",
                "max",
                "--context-length",
                "4096",
                "--identifier",
                &self.model,
            ])
            .await?;
        }

        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if matches!(self.check_model_ready(&models_url).await, ModelCheck::Ready) {
                info!(model = %self.model, "LM Studio connected and model ready");
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }

        Err(EngineError::Planner(format!(
            "timed out waiting for LM Studio model '{}' at {}",
            self.model, models_url
        )))
    }

    async fn check_model_ready(&self, models_url: &str) -> ModelCheck {
        let resp = match self
            .client
            .get(models_url)
            .timeout(Duration::from_millis(1500))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            _ => return ModelCheck::ServerDown,
        };

        let Ok(parsed) = resp.json::<ModelsResponse>().await else {
            return ModelCheck::ServerDown;
        };

        if parsed.data.iter().any(|m| m.id == self.model) {
            ModelCheck::Ready
        } else {
            ModelCheck::ServerUpModelMissing
        }
    }

    pub async fn plan(&self, utterance: &str, surfaces: &[Surface]) -> Result<Intent, EngineError> {
        let user_content = format_user_prompt(utterance, surfaces);

        let body = json!({
            "model": self.model,
            "temperature": self.temperature,
            "max_tokens": self.max_tokens,
            "messages": [
                { "role": "system", "content": SYSTEM_PROMPT },
                { "role": "user", "content": user_content }
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": "skyrise_intent",
                    "strict": true,
                    "schema": self.schema
                }
            }
        });

        let resp = self
            .client
            .post(&self.endpoint)
            .json(&body)
            .send()
            .await
            .map_err(|e| EngineError::Planner(format!("llmster request failed: {e}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(EngineError::Planner(format!(
                "llmster HTTP {status}: {text}"
            )));
        }

        let parsed: ChatResponse = resp
            .json()
            .await
            .map_err(|e| EngineError::Planner(format!("invalid llmster response JSON: {e}")))?;

        let content = parsed
            .choices
            .into_iter()
            .next()
            .map(|c| c.message.content)
            .ok_or_else(|| EngineError::Planner("llmster returned empty choices".into()))?;

        serde_json::from_str::<Intent>(&content).map_err(|e| {
            EngineError::Planner(format!("failed to parse Intent JSON ({content}): {e}"))
        })
    }
}

async fn run_lms(args: &[&str]) -> Result<(), EngineError> {
    debug!(?args, "running lms");
    let output = Command::new("lms")
        .args(args)
        .output()
        .await
        .map_err(|e| {
            EngineError::Planner(format!(
                "failed to execute 'lms {}': {e} (is LM Studio CLI installed?)",
                args.join(" ")
            ))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(EngineError::Planner(format!(
            "'lms {}' failed ({}): {}{}",
            args.join(" "),
            output.status,
            stdout.trim(),
            stderr.trim()
        )));
    }
    Ok(())
}

pub fn format_user_prompt(utterance: &str, surfaces: &[Surface]) -> String {
    let mut out = String::from("Open surfaces:\n");
    if surfaces.is_empty() {
        out.push_str("(none)\n");
    } else {
        for s in surfaces {
            let title = truncate_chars(&s.title, 60);
            let loc = truncate_chars(&s.location, 80);
            out.push_str(&format!("- {} | {} | {}\n", s.id, title, loc));
        }
    }
    out.push_str("\nCommand: ");
    out.push_str(utterance.trim());
    out
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Workspace;

    #[test]
    fn formats_compact_surfaces_with_truncation() {
        let surfaces = vec![Surface {
            id: "personal:A1".into(),
            workspace: Workspace::Personal,
            title: "A".repeat(80),
            location: "https://example.com/".to_string() + &"x".repeat(90),
            active: true,
        }];
        let prompt = format_user_prompt("switch to example", &surfaces);
        assert!(prompt.contains("Open surfaces:\n- personal:A1 | "));
        assert!(prompt.contains("\n\nCommand: switch to example"));
        assert!(!prompt.contains(&"A".repeat(80)));
    }
}
