use windows::core::{Error, Result};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    UI::WindowsAndMessaging::*,
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    hwnd: isize,
    pid: u32,
    title: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Focus,
    Minimize,
    Maximize,
    Restore,
    Resize(i32, i32),
}
fn inspect(hwnd: HWND) -> Option<Target> {
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), 1024);
        if !(1..1023).contains(&len) {
            return None;
        }
        Some(Target {
            hwnd: hwnd as isize,
            pid,
            title: String::from_utf16_lossy(&buf[..len as usize]),
        })
    }
}
unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
    if let Some(t) = inspect(hwnd) {
        unsafe { &mut *(data as *mut Vec<Target>) }.push(t)
    }
    1
}
fn unique(items: Vec<Target>, name: &str) -> Option<Target> {
    let mut found = items
        .into_iter()
        .filter(|t| t.title.eq_ignore_ascii_case(name));
    let target = found.next()?;
    found.next().is_none().then_some(target)
}
impl Target {
    pub(super) fn all() -> Option<Vec<Target>> {
        let mut all = Vec::<Target>::new();
        if unsafe { EnumWindows(Some(collect), &mut all as *mut _ as isize) } == 0 {
            return None;
        }
        Some(all)
    }
    pub(super) fn title(&self) -> &str {
        &self.title
    }
    pub fn resolve(name: &str) -> Option<Self> {
        unique(Self::all()?, name)
    }
    pub fn verify(&self) -> Result<HWND> {
        let hwnd = self.hwnd as HWND;
        if inspect(hwnd).as_ref() != Some(self) {
            return Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL));
        }
        Ok(hwnd)
    }
    pub fn focus(&self) -> Result<HWND> {
        let hwnd = self.verify()?;
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindowAsync(hwnd, SW_RESTORE);
            }
            if GetForegroundWindow() != hwnd {
                SetForegroundWindow(hwnd);
            }
            if GetForegroundWindow() != hwnd {
                return Err(Error::from_hresult(
                    windows::Win32::Foundation::E_ACCESSDENIED,
                ));
            }
        }
        self.verify()
    }
}
pub fn parse(raw: &str) -> Option<(Target, Command)> {
    let (op, name) = raw.split_once(' ')?;
    let (cmd, name) = match op.to_ascii_lowercase().as_str() {
        "focus" => (Command::Focus, name),
        "minimize" => (Command::Minimize, name),
        "maximize" => (Command::Maximize, name),
        "restore" => (Command::Restore, name),
        "resize" => {
            let (size, name) = name.split_once(' ')?;
            let (w, h) = size.split_once('x')?;
            let (w, h) = (w.parse().ok()?, h.parse().ok()?);
            if !(100..=16384).contains(&w) || !(100..=16384).contains(&h) {
                return None;
            }
            (Command::Resize(w, h), name)
        }
        _ => return None,
    };
    Some((Target::resolve(name)?, cmd))
}
pub fn execute(target: Target, cmd: Command) -> Result<String> {
    let hwnd = target.verify()?;
    let ok = unsafe {
        match cmd {
            Command::Focus => {
                target.focus()?;
                1
            }
            Command::Minimize => ShowWindowAsync(hwnd, SW_MINIMIZE),
            Command::Maximize => ShowWindowAsync(hwnd, SW_MAXIMIZE),
            Command::Restore => ShowWindowAsync(hwnd, SW_RESTORE),
            Command::Resize(w, h) => SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                w,
                h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            ),
        }
    };
    if ok == 0 {
        return Err(Error::from_thread());
    }
    Ok("Window request sent".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_unique_title_only() {
        let t = Target {
            hwnd: 1,
            pid: 2,
            title: "Editor".into(),
        };
        assert_eq!(unique(vec![t.clone()], "editor"), Some(t.clone()));
        assert!(unique(vec![t.clone()], "Edit").is_none());
        assert!(unique(vec![t.clone(), t], "Editor").is_none());
    }
}
