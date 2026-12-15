use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::PlannerConfig;
use crate::error::EngineError;
use crate::types::{Intent, Surface};

/// Byte-identical static system prompt for KV prefix caching (ADR-4 / Section 8.6).
const SYSTEM_PROMPT: &str = "You are Skyrise, a local command router. Convert the user's command into exactly one JSON intent matching the schema. Rules: (1) Workspaces: `personal` is Chrome (default, including Gmail, Gemini, YouTube, WhatsApp, Simplenote, Google Workspace). `work` is Brave (GitHub, Notion, ChatGPT, LeetCode, VTOP, work Gmail). (2) Prefer `focus` on an existing matching `surface_id` over `open`. (3) For `open`, `target` MUST be a full `https://` URL. (4) For messages/emails/prompts, always emit `draft` (never claim to send). (5) If the command is ambiguous or unsupported, emit `unknown`.";

pub struct LlmPlanner {
    client: Client,
    endpoint: String,
    model: String,
    temperature: f32,
    max_tokens: u32,
    schema: Value,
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

        let endpoint = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
        let schema = serde_json::to_value(schemars::schema_for!(Intent))
            .map_err(|e| EngineError::Planner(format!("failed to serialize Intent schema: {e}")))?;

        Ok(Self {
            client,
            endpoint,
            model: cfg.model.clone(),
            temperature: cfg.temperature,
            max_tokens: cfg.max_tokens,
            schema,
        })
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
