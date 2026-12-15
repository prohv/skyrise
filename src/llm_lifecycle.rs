use std::time::{Duration, Instant};

use reqwest::Client;
use serde::Deserialize;
use tokio::process::Command;
use tracing::{debug, info, warn};

use crate::config::PlannerConfig;
use crate::error::EngineError;

const LMS_CONTROL_TIMEOUT: Duration = Duration::from_secs(15);
const LMS_LOAD_TIMEOUT: Duration = Duration::from_secs(60);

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

/// Ensures LM Studio (`lms`) daemon, HTTP server, and configured model are ready at startup.
pub async fn ensure_ready(cfg: &PlannerConfig) -> Result<(), EngineError> {
    let client = Client::builder()
        .timeout(Duration::from_millis(1500))
        .build()
        .map_err(|e| EngineError::Planner(format!("failed to build readiness HTTP client: {e}")))?;

    let base_url = cfg.base_url.trim_end_matches('/');
    let models_url = format!("{base_url}/models");

    match check_model_ready(&client, &models_url, &cfg.model).await {
        ModelCheck::Ready => {
            info!(model = %cfg.model, "LM Studio connected and model ready");
            return Ok(());
        }
        state if !cfg.auto_start => {
            let reason = match state {
                ModelCheck::ServerDown => "LM Studio server is not running",
                ModelCheck::ServerUpModelMissing => "configured model is not loaded",
                ModelCheck::Ready => unreachable!(),
            };
            warn!(model = %cfg.model, "{reason} (auto_start=false; Tier-1 will fail until started)");
            return Ok(());
        }
        ModelCheck::ServerDown => {
            info!("LM Studio server offline; starting lms daemon and server...");
            run_lms(&["daemon", "up"], LMS_CONTROL_TIMEOUT).await?;
            run_lms(&["server", "start"], LMS_CONTROL_TIMEOUT).await?;
        }
        ModelCheck::ServerUpModelMissing => {
            info!(model = %cfg.model, "LM Studio server up; loading model...");
        }
    }

    if !matches!(
        check_model_ready(&client, &models_url, &cfg.model).await,
        ModelCheck::Ready
    ) {
        info!(model = %cfg.model, "loading model via lms...");
        run_lms(
            &[
                "load",
                &cfg.model,
                "--gpu",
                "max",
                "--context-length",
                "4096",
                "--identifier",
                &cfg.model,
            ],
            LMS_LOAD_TIMEOUT,
        )
        .await?;
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if matches!(
            check_model_ready(&client, &models_url, &cfg.model).await,
            ModelCheck::Ready
        ) {
            info!(model = %cfg.model, "LM Studio connected and model ready");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    Err(EngineError::Planner(format!(
        "timed out waiting for LM Studio model '{}' at {}",
        cfg.model, models_url
    )))
}

async fn check_model_ready(client: &Client, models_url: &str, model: &str) -> ModelCheck {
    let resp = match client.get(models_url).send().await {
        Ok(r) if r.status().is_success() => r,
        _ => return ModelCheck::ServerDown,
    };

    let Ok(parsed) = resp.json::<ModelsResponse>().await else {
        return ModelCheck::ServerDown;
    };

    if parsed.data.iter().any(|m| m.id == model) {
        ModelCheck::Ready
    } else {
        ModelCheck::ServerUpModelMissing
    }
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
