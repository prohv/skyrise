use super::window::Target;
use windows::core::{Error, Result};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    List,
    Launch(&'static str),
    Close(Target),
}
pub fn launch(app: &str) -> Option<Command> {
    Some(Command::Launch(match app {
        "notepad" => "notepad.exe",
        "calculator" => "calc.exe",
        "paint" => "mspaint.exe",
        _ => return None,
    }))
}
pub fn execute(cmd: Command) -> Result<String> {
    match cmd {
        Command::List => {
            let all = Target::all().ok_or_else(Error::from_thread)?;
            Ok(all
                .iter()
                .map(Target::title)
                .take(8)
                .collect::<Vec<_>>()
                .join(" | "))
        }
        Command::Launch(app) => {
            let folder = std::env::var_os("SystemRoot").ok_or_else(Error::from_thread)?;
            let path = std::path::PathBuf::from(folder).join("System32").join(app);
            let mut child = std::process::Command::new(path)
                .spawn()
                .map_err(|_| Error::from_thread())?;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok("Launch requested".into())
        }
        Command::Close(t) => {
            if unsafe { PostMessageW(t.verify()?, WM_CLOSE, 0, 0) } == 0 {
                return Err(Error::from_thread());
            }
            Ok("Close requested".into())
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allowlist_only() {
        assert!(launch("calculator").is_some());
        for name in ["cmd", "notepad /a", "../notepad"] {
            assert!(launch(name).is_none())
        }
    }
}
