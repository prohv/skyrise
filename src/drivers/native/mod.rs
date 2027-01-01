//! Explicit local commands. Native actions never come from model JSON.
use super::{router, Driver, DriverError, ExecutionOutcome, RefMap, Step};
use crate::types::RiskTier;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
mod application;
mod audio;
mod clipboard;
mod display;
mod files;
mod input;
mod network;
mod notification;
mod screen;
mod system;
mod uia;
mod window;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Screen(screen::Command),
    Network(network::Command),
    System(system::Command),
    Notification(notification::Command),
    Display(display::Command),
    Files(files::Command),
    App(application::Command),
    Audio(audio::Command),
    Ui(window::Target, uia::Command),
    Input(window::Target, input::Command),
    Window(window::Target, window::Command),
    Clipboard(clipboard::Command),
}
impl Action {
    pub fn copy_result() -> Self {
        Self::Clipboard(clipboard::Command::Previous)
    }
    pub fn bind_result(&mut self, value: Option<&String>) -> bool {
        if matches!(self, Self::Clipboard(clipboard::Command::Previous)) {
            let Some(text) = value else { return false };
            *self = Self::Clipboard(clipboard::Command::Write(text.clone()));
        }
        true
    }
    pub fn label(&self) -> String {
        let text = match self {
            Self::Window(t, cmd) => format!("{cmd:?} {}", t.title()),
            Self::Ui(t, uia::Command::Invoke(name)) => format!("Invoke {name} in {}", t.title()),
            Self::Ui(t, uia::Command::Replace(name, _)) => {
                format!("Replace {name} in {}", t.title())
            }
            Self::Input(t, cmd) => format!("{} in {}", cmd.label(), t.title()),
            Self::Audio(audio::Command::Level(n)) => format!("Set volume to {n}%"),
            Self::Audio(audio::Command::Mute(mic, on)) => format!(
                "{} {}",
                if *on { "Mute" } else { "Unmute" },
                if *mic { "microphone" } else { "speakers" }
            ),
            Self::App(application::Command::Close(t)) => format!("Close {}", t.title()),
            Self::App(application::Command::Launch(app)) => format!("Launch {app}"),
            Self::Files(files::Command::Move(from, to)) => format!("Move {from} to {to}"),
            Self::Display(display::Command::Brightness(n)) => format!("Set brightness to {n}%"),
            Self::Notification(notification::Command::Dismiss(id)) => {
                format!("Dismiss notification {id}")
            }
            _ => self.description().to_owned(),
        };
        text.chars().filter(|c| !c.is_control()).collect()
    }
    fn description(&self) -> &'static str {
        match self {
            Self::Clipboard(clipboard::Command::Read) => "Show clipboard text",
            Self::Clipboard(_) => "Replace clipboard",
            Self::Window(..) => "Change window",
            Self::Ui(_, uia::Command::Replace(..)) => "Replace control text",
            Self::Ui(..) => "Invoke control",
            Self::Input(..) => "Send input",
            Self::Audio(_) => "Audio",
            Self::App(application::Command::Close(_)) => "Close window",
            Self::App(_) => "Application",
            Self::Files(files::Command::Find(_)) => "Find files",
            Self::Files(_) => "Move file",
            Self::Display(_) => "Display",
            Self::Notification(notification::Command::Dismiss(_)) => "Dismiss notification",
            Self::Notification(_) => "List notifications",
            Self::System(system::Command::Lock) => "Lock computer",
            Self::System(_) => "Power",
            Self::Screen(screen::Command::Capture) => "Save screenshot",
            Self::Screen(_) => "Read screen text",
            Self::Network(network::Command::Wifi(Some(false))) => "Turn off Wi-Fi",
            Self::Network(network::Command::Wifi(Some(true))) => "Turn on Wi-Fi",
            Self::Network(network::Command::Bluetooth(Some(false))) => "Turn off Bluetooth",
            Self::Network(network::Command::Bluetooth(Some(true))) => "Turn on Bluetooth",
            Self::Network(_) => "Network",
        }
    }
    pub fn risk(&self) -> RiskTier {
        match self {
            Self::System(system::Command::Power)
            | Self::Network(
                network::Command::Status
                | network::Command::Wifi(None)
                | network::Command::Bluetooth(None),
            )
            | Self::Audio(audio::Command::Read)
            | Self::Display(display::Command::Info) => RiskTier::Read,
            _ => RiskTier::Commit,
        }
    }
    fn execute(self) -> windows::core::Result<String> {
        match self {
            Self::Window(target, cmd) => window::execute(target, cmd),
            Self::Input(target, cmd) => input::execute(target, cmd),
            Self::Ui(target, cmd) => uia::execute(target, cmd),
            Self::Audio(cmd) => audio::execute(cmd),
            Self::App(cmd) => application::execute(cmd),
            Self::Files(cmd) => files::execute(cmd),
            Self::Display(cmd) => display::execute(cmd),
            Self::Notification(cmd) => notification::execute(cmd),
            Self::System(cmd) => system::execute(cmd),
            Self::Network(cmd) => network::execute(cmd),
            Self::Screen(cmd) => screen::execute(cmd),
            Self::Clipboard(cmd) => clipboard::execute(cmd),
        }
    }
}
pub fn parse(raw: &str) -> Option<Action> {
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "read clipboard" => Some(Action::Clipboard(clipboard::Command::Read)),
        _ if lower.starts_with("copy ") => Some(Action::Clipboard(clipboard::Command::Write(
            raw[5..].to_owned(),
        ))),
        _ if matches!(
            lower.split_whitespace().next(),
            Some("focus" | "maximize" | "minimize" | "restore" | "resize")
        ) =>
        {
            window::parse(raw).map(|(t, c)| Action::Window(t, c))
        }
        _ if lower.starts_with("press ") || lower.starts_with("scroll ") => {
            input::parse(raw).map(|(t, c)| Action::Input(t, c))
        }
        _ if lower.starts_with("invoke ") || lower.starts_with("replace ") => {
            uia::parse(raw).map(|(t, c)| Action::Ui(t, c))
        }

        "apps" => Some(Action::App(application::Command::List)),
        _ if lower.starts_with("launch ") => application::launch(&lower[7..]).map(Action::App),
        _ if lower.starts_with("close window ") => {
            window::Target::resolve(&raw[13..]).map(|t| Action::App(application::Command::Close(t)))
        }
        _ if lower.starts_with("find file ")
            || lower.starts_with("move file ")
            || lower.starts_with("rename file ") =>
        {
            files::parse(raw).map(Action::Files)
        }
        "display" | "monitors" => Some(Action::Display(display::Command::Info)),
        _ if lower.starts_with("brightness ") => display::level(&lower[11..]).map(Action::Display),
        "notifications" => Some(Action::Notification(notification::Command::List)),
        _ if lower.starts_with("dismiss notification ") => lower[21..]
            .parse()
            .ok()
            .map(|id| Action::Notification(notification::Command::Dismiss(id))),
        "battery" | "power" => Some(Action::System(system::Command::Power)),
        "lock computer" => Some(Action::System(system::Command::Lock)),
        "network" => Some(Action::Network(network::Command::Status)),
        "wifi status" | "wifi on" | "wifi off" | "bluetooth status" | "bluetooth on"
        | "bluetooth off" => {
            let (name, verb) = lower.split_once(' ')?;
            let state = match verb {
                "on" => Some(true),
                "off" => Some(false),
                _ => None,
            };
            Some(Action::Network(if name == "wifi" {
                network::Command::Wifi(state)
            } else {
                network::Command::Bluetooth(state)
            }))
        }
        "screenshot" => Some(Action::Screen(screen::Command::Capture)),
        "ocr" => Some(Action::Screen(screen::Command::Ocr)),
        _ => audio::parse(&lower).map(Action::Audio),
    }
}
mod scheduler;
pub use scheduler::ParallelReads;
pub(super) struct Windows;
// WinRT caches agile activation factories across commands. Keep the MTA
// alive for the process even when the last blocking worker uninitializes.
pub(crate) fn keep_mta_alive() -> windows::core::Result<()> {
    static START: std::sync::OnceLock<windows::core::Result<()>> = std::sync::OnceLock::new();
    START
        .get_or_init(|| unsafe { windows::Win32::System::Com::CoIncrementMTAUsage().map(|_| ()) })
        .clone()
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}
impl Driver<Step> for Windows {
    async fn run(&self, step: &Step, _: Option<&str>, _: &mut RefMap) -> router::Result {
        let detail = match step {
            Step::Windows(action) => scheduler::run(action.clone()).await?,
            Step::Parallel(batch) => batch.run().await?,
            _ => return Err(DriverError::Unavailable("expected Windows action".into())),
        };
        Ok((None, ExecutionOutcome::Done(detail)))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn radio_changes_always_need_confirmation() {
        for radio in ["wifi", "bluetooth"] {
            for state in ["on", "off"] {
                assert_eq!(
                    parse(&format!("{radio} {state}")).unwrap().risk(),
                    RiskTier::Commit
                );
            }
            assert_eq!(
                parse(&format!("{radio} status")).unwrap().risk(),
                RiskTier::Read
            );
        }
    }
    #[test]
    fn prompt_describes_action_without_private_text() {
        assert_eq!(parse("copy PRIVATE").unwrap().label(), "Replace clipboard");
        assert_eq!(parse("volume 25").unwrap().label(), "Set volume to 25%");
    }
    #[test]
    fn clipboard_preserves_case() {
        assert_eq!(
            parse("COPY A b"),
            Some(Action::Clipboard(clipboard::Command::Write("A b".into())))
        );
        assert_eq!(parse("copy"), None);
    }
}
