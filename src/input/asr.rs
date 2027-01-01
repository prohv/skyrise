use std::path::Path;
use std::sync::{Arc, Mutex};

use tracing::info;
use transcribe_cpp::{Model, ModelOptions, RunOptions, Session, SessionOptions};

use crate::error::EngineError;

#[derive(Clone)]
pub struct AsrEngine {
    session: Arc<Mutex<Session>>,
}

impl AsrEngine {
    pub fn load(model_path: &Path, threads: usize) -> Result<Self, EngineError> {
        if !model_path.exists() {
            return Err(EngineError::Config(format!(
                "ASR model not found at {}",
                model_path.display()
            )));
        }

        let mut opts = SessionOptions::default();
        if threads > 0 {
            opts.n_threads = threads as i32;
        }

        let model = Model::load_with(model_path, &ModelOptions::default())
            .map_err(|e| EngineError::Input(format!("failed to load ASR model: {e}")))?;
        let session = model
            .session_with(&opts)
            .map_err(|e| EngineError::Input(format!("failed to create ASR session: {e}")))?;

        info!(model = %model_path.display(), threads, "Parakeet CPU ASR model loaded");

        Ok(Self {
            session: Arc::new(Mutex::new(session)),
        })
    }

    /// Runs CPU transcription inside `tokio::task::spawn_blocking` (Section 8.8).
    pub async fn transcribe(&self, audio_16k_mono: Vec<f32>) -> Result<String, EngineError> {
        let session = Arc::clone(&self.session);

        tokio::task::spawn_blocking(move || {
            let mut guard = session
                .lock()
                .map_err(|_| EngineError::Input("ASR session mutex poisoned".into()))?;
            let result = guard
                .run(&audio_16k_mono, &RunOptions::default())
                .map_err(|e| EngineError::Input(format!("ASR transcription failed: {e}")))?;
            Ok(result.text.trim().to_string())
        })
        .await
        .map_err(|e| EngineError::Input(format!("ASR spawn_blocking join error: {e}")))?
    }
}
