use tokio::io::{self, AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use crate::input::InputEvent;

/// Spawns an async stdin line reader for `--text` mode.
pub fn spawn_stdin_reader(tx: mpsc::UnboundedSender<InputEvent>) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(io::stdin()).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let event = match trimmed.to_ascii_lowercase().as_str() {
                "confirm" | "y" | "yes" => InputEvent::Confirm,
                "cancel" | "n" | "no" | "esc" => InputEvent::Cancel,
                _ => InputEvent::Utterance(trimmed.to_string()),
            };
            if tx.send(event).is_err() {
                break;
            }
        }
    });
}
