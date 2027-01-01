mod adapters;
mod config;
mod drivers;
mod engine;
mod error;
mod feedback;
mod input;
mod intent;
mod llm_lifecycle;
mod manage;
mod planner;
mod policy;
mod recipes;
mod scopes;
mod templates;
mod tier0;
mod types;

use crate::drivers::browser::BrowserDriver as _;
use std::path::PathBuf;

use anyhow::Context;
use clap::Parser;
use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;

use crate::config::Config;

use crate::drivers::DriverRegistry;
use crate::engine::Engine;
use crate::planner::LlmPlanner;

#[derive(Debug, Parser)]
#[command(
    name = "skyrise",
    version,
    about = "Local-first Windows voice-to-action daemon"
)]
struct Cli {
    /// Local screenshot routing. Use /vision MODE to change it during a session.
    #[arg(long, value_enum, conflicts_with = "llm_only")]
    vision: Option<engine::VisionMode>,
    #[command(subcommand)]
    command: Option<manage::Command>,
    /// List bundled site navigation commands without connecting to a browser or model.
    #[arg(long, conflicts_with_all = ["text", "overlay", "check_vision"])]
    list_sites: bool,

    /// Run in text-stdin mode instead of voice PTT mode.
    #[arg(long)]
    text: bool,

    /// Show the floating command bar with Alt+Space. Add --text for stdin too.
    #[arg(long, conflicts_with = "llm_only")]
    overlay: bool,

    /// Diagnostics only. Bypasses aliases, templates and recipes, including open GitHub.
    #[arg(long, requires = "text")]
    llm_only: bool,

    /// Verify the local Qwen image path using only a synthetic contact sheet.
    #[arg(long, conflicts_with_all = ["text", "overlay", "llm_only"])]
    check_vision: bool,

    /// Path to configuration TOML file.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if cli.list_sites {
        adapters::list_sites(std::io::stdout().lock())?;
        return Ok(());
    }

    let cfg_path = cli.config.unwrap_or_else(|| {
        let local = PathBuf::from("config.toml");
        if local.exists() || matches!(cli.command, Some(manage::Command::Setup)) {
            local
        } else {
            PathBuf::from("config.example.toml")
        }
    });

    if matches!(cli.command, Some(manage::Command::Setup)) && !cfg_path.exists() {
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&cfg_path)
            .and_then(|mut f| {
                std::io::Write::write_all(&mut f, include_bytes!("../config.example.toml"))
            })?;
    }
    let cfg = Config::load(&cfg_path)
        .with_context(|| format!("loading config from {}", cfg_path.display()))?;

    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(cfg.general.log_level.clone()));

    crate::scopes::install(&cfg);
    let browser = match cli.command {
        Some(manage::Command::Inspect { browser }) => Some(browser),
        Some(manage::Command::Probe { connection }) => {
            let id = scopes::lookup(&connection).context("unknown or ambiguous connection")?;
            anyhow::ensure!(
                cfg.browsers[&id].launch_account.is_none(),
                "Launch-only profiles have no debugging connection"
            );
            let browser = drivers::browser::Browser::configured(id, &cfg.browsers[&id]);
            println!("{}", serde_json::to_string_pretty(&browser.probe().await?)?);
            return Ok(());
        }
        Some(cmd) => return manage::run(cmd, &cfg, &cfg_path),
        None => None,
    };
    let diagnostic = browser.is_some();
    let logging = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_target(false);
    if diagnostic {
        logging.with_writer(std::io::stderr).init();
    } else {
        logging.init();
    }

    let drivers = DriverRegistry::new(&cfg);
    if let Some(browser) = browser {
        let ws = match browser {
            Some(name) => scopes::lookup(&name).context("unknown or ambiguous browser")?,
            None => cfg.general.default_workspace,
        };
        let cdp = drivers.browser(ws);
        let mut active = None;
        for tab in cdp
            .list_surfaces()
            .await
            .into_iter()
            .filter(|s| s.location.starts_with("https://"))
        {
            let rank = drivers::observe::foreground_rank(cdp, &tab.id).await?;
            if rank > 0 {
                anyhow::ensure!(
                    active.is_none(),
                    "multiple visible tabs; use one browser window"
                );
                active = Some(tab);
            }
        }
        let tab = active.context("no visible HTTPS tab")?;
        let start = std::time::Instant::now();
        let (ctx, _refs) = drivers::dom::inspect(cdp, &tab.id).await?;
        anyhow::ensure!(ctx.url == tab.location, "tab changed");
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"host":reqwest::Url::parse(&ctx.url)?.host_str(),"inspection_ms":start.elapsed().as_millis(),"context":ctx})
            )?
        );
        return Ok(());
    }

    let mut planner = LlmPlanner::new(&cfg.planner)?;
    if cli.check_vision {
        planner.check_vision().await?;
        println!("Local Qwen vision check passed.");
        return Ok(());
    }
    planner.start(cfg.planner.clone());
    let (tx, rx) = mpsc::unbounded_channel();

    #[allow(unused_mut)]
    let mut engine = Engine::new(cfg.clone(), drivers.clone(), planner).with_llm_only(cli.llm_only);

    if let Some(mode) = cli.vision {
        anyhow::ensure!(
            engine.set_vision(mode),
            "vision requires a numeric loopback LM Studio endpoint"
        );
    }
    if cli.overlay {
        input::overlay::start(tx.clone(), drivers)?;
        if cli.text {
            input::stdin::spawn_stdin_reader(tx);
        }
    } else if cli.text {
        tracing::info!("starting skyrise in --text stdin mode");
        input::stdin::spawn_stdin_reader(tx);
    } else {
        #[cfg(feature = "voice")]
        {
            let audio = input::audio::AudioCapture::open_default(&cfg.audio)?;
            let asr = input::asr::AsrEngine::load(&cfg.asr_model_path(), cfg.asr.threads)?;
            input::hotkey::spawn_hotkey_thread(cfg.hotkeys.clone(), tx)?;
            engine = engine.with_voice(audio, asr);
            tracing::info!("starting skyrise in voice PTT mode");
        }
        #[cfg(not(feature = "voice"))]
        {
            tracing::warn!(
                "voice feature is not enabled in this build; falling back to --text stdin mode"
            );
            input::stdin::spawn_stdin_reader(tx);
        }
    }

    engine.run(rx).await;

    Ok(())
}
