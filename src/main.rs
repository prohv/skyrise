mod config;
mod error;
mod types;

use std::path::PathBuf;

use anyhow::Context;
use clap::Parser;
use tracing_subscriber::EnvFilter;

use crate::config::Config;

#[derive(Debug, Parser)]
#[command(name = "skyrise", version, about = "Local-first Windows voice-to-action daemon")]
struct Cli {
    /// Run in text-stdin mode instead of voice PTT mode.
    #[arg(long)]
    text: bool,

    /// Path to configuration TOML file.
    #[arg(long, default_value = "config.toml")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let cfg_path = if cli.config.exists() {
        cli.config
    } else if PathBuf::from("config.example.toml").exists() {
        PathBuf::from("config.example.toml")
    } else {
        cli.config
    };

    let cfg = Config::load(&cfg_path)
        .with_context(|| format!("loading config from {}", cfg_path.display()))?;

    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(cfg.general.log_level.clone()));

    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_target(false)
        .init();

    tracing::info!(
        text_mode = cli.text,
        config = %cfg_path.display(),
        "skyrise initialized"
    );

    Ok(())
}
