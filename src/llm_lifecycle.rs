use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;
use tokio::process::Command;
use tracing::{debug, info};

use crate::config::PlannerConfig;
use crate::error::EngineError;

const LMS_CONTROL_TIMEOUT: Duration = Duration::from_secs(15);
const LMS_LOAD_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Deserialize)]
struct ModelsResponse {
    models: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    loaded_instances: Vec<Instance>,
}

#[derive(Deserialize)]
struct Instance {
    id: String,
}

impl ModelsResponse {
    fn loaded(&self, model: &str) -> bool {
        self.models
            .iter()
            .flat_map(|m| &m.loaded_instances)
            .any(|i| i.id == model)
    }
}

/// LM Studio's OpenAI model list includes unloaded models. Check actual instances
/// before starting inference so a cold load never spends the command timeout.
pub async fn ensure_ready(cfg: &PlannerConfig) -> Result<(), EngineError> {
    if !cfg.auto_start {
        return Ok(());
    }
    let base = reqwest::Url::parse(&cfg.base_url)
        .map_err(|e| EngineError::Planner(format!("invalid planner URL: {e}")))?;
    if !matches!(base.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")) {
        return Ok(());
    }
    let models_url = base
        .join("/api/v1/models")
        .map_err(|e| EngineError::Planner(e.to_string()))?;
    let client = Client::builder()
        .connect_timeout(Duration::from_millis(400))
        .build()
        .map_err(|e| EngineError::Planner(e.to_string()))?;
    let probe = || {
        client
            .get(models_url.clone())
            .timeout(Duration::from_secs(2))
            .send()
    };
    let response = match probe().await {
        Ok(response) => response,
        // On Windows a closed loopback port can time out before connection refused.
        Err(e) if e.is_connect() || e.is_timeout() => {
            run_lms(&["daemon", "up"], LMS_CONTROL_TIMEOUT).await?;
            let port = base.port_or_known_default().unwrap_or(1234).to_string();
            run_lms(
                &["server", "start", "--bind", "127.0.0.1", "--port", &port],
                LMS_CONTROL_TIMEOUT,
            )
            .await?;
            probe()
                .await
                .map_err(|e| EngineError::Planner(format!("LM Studio startup: {e}")))?
        }
        Err(e) => return Err(EngineError::Planner(format!("model probe: {e}"))),
    };
    // Other OpenAI-compatible servers may lack the native API. Warm-up still
    // verifies that they can serve the routing schema.
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(());
    }
    let models: ModelsResponse = response
        .error_for_status()
        .map_err(|e| EngineError::Planner(format!("model probe: {e}")))?
        .json()
        .await
        .map_err(|e| EngineError::Planner(format!("model list: {e}")))?;
    if !models.loaded(&cfg.model) {
        info!(model = %cfg.model, "loading local router");
        run_lms(
            &[
                "load",
                &cfg.model,
                "--gpu",
                "max",
                "--context-length",
                "4096",
                "--parallel",
                "1",
                "--identifier",
                &cfg.model,
                "--yes",
            ],
            LMS_LOAD_TIMEOUT,
        )
        .await?;
    }
    Ok(())
}

async fn run_lms(args: &[&str], timeout: Duration) -> Result<(), EngineError> {
    debug!(?args, timeout_secs = timeout.as_secs(), "running lms");
    let mut cmd = Command::new("lms");
    cmd.args(args).kill_on_drop(true);

    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| {
            EngineError::Planner(format!(
                "'lms {}' timed out after {}s",
                args.join(" "),
                timeout.as_secs()
            ))
        })?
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_downloaded_models_from_loaded_instances() {
        let models: ModelsResponse = serde_json::from_str(
            r#"{"models":[
            {"key":"qwen3.5-4b","loaded_instances":[]},
            {"key":"other","loaded_instances":[{"id":"router"}]}
        ]}"#,
        )
        .unwrap();
        assert!(!models.loaded("qwen3.5-4b"));
        assert!(models.loaded("router"));
    }
}
