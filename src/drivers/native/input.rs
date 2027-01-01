use super::window::Target;
use windows::core::{Error, Result};
use windows_sys::Win32::{
    Foundation::POINT,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Key(u16),
    Wheel(i32),
}
impl Command {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Wheel(n) if *n > 0 => "Scroll up",
            Self::Wheel(_) => "Scroll down",
            Self::Key(VK_TAB) => "Press Tab",
            Self::Key(VK_ESCAPE) => "Press Escape",
            Self::Key(VK_LEFT) => "Press Left",
            Self::Key(VK_RIGHT) => "Press Right",
            Self::Key(VK_UP) => "Press Up",
            Self::Key(VK_DOWN) => "Press Down",
            Self::Key(_) => "Send key",
        }
    }
}
fn command(op: &str) -> Option<Command> {
    Some(match op {
        "press tab" => Command::Key(VK_TAB),
        "press escape" => Command::Key(VK_ESCAPE),
        "press left" => Command::Key(VK_LEFT),
        "press right" => Command::Key(VK_RIGHT),
        "press up" => Command::Key(VK_UP),
        "press down" => Command::Key(VK_DOWN),
        "scroll up" => Command::Wheel(120),
        "scroll down" => Command::Wheel(-120),
        _ => return None,
    })
}
pub fn parse(raw: &str) -> Option<(Target, Command)> {
    let lower = raw.to_ascii_lowercase();
    let (op, title) = lower.split_once(" in ")?;
    let cmd = command(op)?;
    Some((Target::resolve(title)?, cmd))
}
pub fn execute(target: Target, cmd: Command) -> Result<String> {
    let hwnd = target.focus()?;
    let fail = || Error::from_hresult(windows::Win32::Foundation::E_FAIL);
    unsafe {
        if [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
            .iter()
            .any(|key| GetAsyncKeyState(*key as i32) < 0)
        {
            return Err(fail());
        }
        let mut events = [INPUT::default(); 2];
        let count = match cmd {
            Command::Key(key) => {
                for (i, e) in events.iter_mut().enumerate() {
                    e.r#type = INPUT_KEYBOARD;
                    e.Anonymous.ki = KEYBDINPUT {
                        wVk: key,
                        dwFlags: if i == 1 { KEYEVENTF_KEYUP } else { 0 },
                        ..Default::default()
                    };
                }
                2
            }
            Command::Wheel(delta) => {
                let mut p = POINT::default();
                if GetCursorPos(&mut p) == 0 || GetAncestor(WindowFromPoint(p), GA_ROOT) != hwnd {
                    return Err(fail());
                }
                events[0].r#type = INPUT_MOUSE;
                events[0].Anonymous.mi = MOUSEINPUT {
                    mouseData: delta as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    ..Default::default()
                };
                1
            }
        };
        if GetForegroundWindow() != target.verify()? {
            return Err(fail());
        }
        let size = std::mem::size_of::<INPUT>() as i32;
        let sent = SendInput(count, events.as_ptr(), size);
        if sent != count {
            if sent == 1 && count == 2 {
                SendInput(1, &events[1], size);
            }
            return Err(fail());
        }
    }
    Ok("Input sent".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allow_navigation_only() {
        assert_eq!(command("scroll down"), Some(Command::Wheel(-120)));
        assert_eq!(command("press enter"), None);
        assert_eq!(command("press ctrl+v"), None);
    }
}
