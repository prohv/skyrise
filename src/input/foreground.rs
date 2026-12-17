use crate::types::{Surface, Workspace};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND},
    System::Threading::*,
    UI::WindowsAndMessaging::*,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Foreground {
    pub workspace: Workspace,
    title: String,
}

impl Foreground {
    // The title stays local. Use the executable to distinguish Chrome and Brave.
    pub fn capture(hwnd: HWND) -> Option<Self> {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let mut path = [0u16; 1024];
            let mut size = path.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut size);
            CloseHandle(process);
            if ok == 0 {
                return None;
            }
            let path = String::from_utf16_lossy(&path[..size as usize]).to_ascii_lowercase();
            let workspace = match path.rsplit('\\').next()? {
                "chrome.exe" => Workspace::Personal,
                "brave.exe" => Workspace::Work,
                _ => return None,
            };
            let mut buf = [0u16; 1024];
            let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            Some(Self { workspace, title })
        }
    }

    pub fn matches(&self, tab: &Surface) -> bool {
        tab.workspace == self.workspace
            && !tab.title.is_empty()
            && (self.title == tab.title
                || self
                    .title
                    .strip_prefix(&tab.title)
                    .is_some_and(|rest| rest.starts_with(" - ") || rest.starts_with(" \u{2014} ")))
    }
}
