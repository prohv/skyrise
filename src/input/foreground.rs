use crate::drivers::{observe, DriverRegistry};
use crate::error::EngineError;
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
    hwnd: isize,
    overlay: Option<isize>,
    pid: u32,
    pub(crate) captured: tokio::time::Instant,
    tab: Option<Box<Tab>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Tab {
    id: String,
    url: String,
    window: i64,
}

impl Tab {
    fn matches(&self, tab: &Surface) -> bool {
        self.id == tab.id && self.url == tab.location
    }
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
            Some(Self {
                workspace,
                title,
                hwnd: hwnd as isize,
                overlay: None,
                pid,
                captured: tokio::time::Instant::now(),
                tab: None,
            })
        }
    }

    pub(crate) fn current() -> Option<Self> {
        Self::capture(unsafe { GetForegroundWindow() })
    }

    pub(crate) fn resolved(&self) -> bool {
        self.tab.is_some()
    }

    pub(crate) fn same_window(&self, other: &Self) -> bool {
        self.hwnd == other.hwnd && self.pid == other.pid && self.workspace == other.workspace
    }

    pub(crate) fn target(&self) -> Option<(&str, &str)> {
        self.tab.as_ref().map(|t| (t.id.as_str(), t.url.as_str()))
    }

    // The driver returned an exact target. Corroborate it with the native
    // title too: a separate headless browser can report document focus.
    pub(crate) async fn destination(
        drivers: &DriverRegistry,
        id: &str,
        prior: Option<&Self>,
    ) -> Option<Self> {
        #[cfg(test)]
        if let Some(mock) = &drivers.mock {
            let tabs = mock.surfaces.lock().unwrap();
            return tabs
                .iter()
                .find(|t| t.active && t.id == id)
                .map(Self::simulated);
        }
        // A same-tab navigation can finish before we return keyboard focus.
        // Refresh its URL without accepting a new tab or browser window.
        if let Some(origin) = prior
            .filter(|o| o.overlay_active() && o.target().is_some_and(|(target, _)| target == id))
        {
            let browser = drivers.browser(origin.workspace);
            let tab = browser
                .list_surfaces()
                .await
                .into_iter()
                .find(|t| t.id == id)?;
            let mut updated = origin.clone();
            updated.tab.as_mut()?.url = tab.location;
            updated.verify(drivers, id).await.ok()?;
            updated.overlay = None;
            return Some(updated);
        }
        let mut origin = Self::current()?;
        let (workspace, _) = crate::drivers::cdp::parse_surface_workspace(id)?;
        if workspace != origin.workspace {
            return None;
        }
        let browser = drivers.browser(workspace);
        let tab = browser
            .list_surfaces()
            .await
            .into_iter()
            .find(|t| t.id == id && origin.matches(t))?;
        let window = observe::focused_window(browser, id, &tab.location).await?;
        if !origin.active() {
            return None;
        }
        origin.tab = Some(Box::new(Tab {
            id: tab.id,
            url: tab.location,
            window,
        }));
        Some(origin)
    }

    #[cfg(test)]
    pub(crate) fn simulated(tab: &Surface) -> Self {
        Self {
            workspace: tab.workspace,
            title: tab.title.clone(),
            hwnd: 1,
            overlay: None,
            pid: 1,
            captured: tokio::time::Instant::now(),
            tab: Some(Box::new(Tab {
                id: tab.id.clone(),
                url: tab.location.clone(),
                window: 1,
            })),
        }
    }

    pub(super) fn attach_overlay(&mut self, bar: HWND) {
        self.overlay = Some(bar as isize);
    }

    pub(crate) fn inherit_overlay(&mut self, live: &Self) {
        if self.same_window(live) {
            self.overlay = live.overlay;
        }
    }

    // Only accept our own command bar while it still belongs to this exact
    // browser window. A different app or another browser window invalidates it.
    fn overlay_active(&self) -> bool {
        let Some(bar) = self.overlay else {
            return false;
        };
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(self.hwnd as HWND, &mut pid);
            pid == self.pid
                && GetForegroundWindow() as isize == bar
                && GetWindowLongPtrW(bar as HWND, GWLP_USERDATA) == self.hwnd
        }
    }

    fn active(&self) -> bool {
        unsafe {
            let hwnd = GetForegroundWindow();
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            hwnd as isize == self.hwnd && self.pid == pid
        }
    }

    // Keep an unresolved browser origin on timeout. Never reinterpret it as
    // terminal input, where the engine may choose another open tab.
    pub async fn bind(&mut self, drivers: &DriverRegistry) {
        let browser = drivers.browser(self.workspace);
        let tabs = browser.list_surfaces().await;
        let mut found = None;
        for tab in tabs.iter().filter(|t| self.matches(t)) {
            if !self.active() {
                return;
            }
            if let Some(window) = observe::focused_window(browser, &tab.id, &tab.location).await {
                if found.is_some() {
                    return;
                }
                found = Some(Box::new(Tab {
                    id: tab.id.clone(),
                    url: tab.location.clone(),
                    window,
                }));
            }
        }
        if self.active() {
            self.tab = found;
        }
    }

    pub fn pinned<'a>(&self, tabs: &'a [Surface]) -> Result<&'a Surface, EngineError> {
        let pin = self.tab.as_ref().ok_or(EngineError::StaleContext)?;
        tabs.iter()
            .find(|t| t.workspace == self.workspace && pin.matches(t))
            .ok_or(EngineError::StaleContext)
    }

    pub async fn verify(&self, drivers: &DriverRegistry, id: &str) -> Result<(), EngineError> {
        let pin = self.tab.as_ref().ok_or(EngineError::StaleContext)?;
        #[cfg(test)]
        if let Some(mock) = &drivers.mock {
            let tabs = mock.surfaces.lock().unwrap();
            return self.pinned(&tabs).and_then(|t| {
                if t.active && t.id == id {
                    Ok(())
                } else {
                    Err(EngineError::StaleContext)
                }
            });
        }
        let overlay = self.overlay_active();
        if id != pin.id || !(overlay || self.active()) {
            return Err(EngineError::StaleContext);
        }
        let window =
            observe::document_window(drivers.browser(self.workspace), id, &pin.url, !overlay).await;
        let still_valid = if overlay {
            self.overlay_active()
        } else {
            self.active()
        };
        if window != Some(pin.window) || !still_valid {
            return Err(EngineError::StaleContext);
        }
        Ok(())
    }

    fn matches(&self, tab: &Surface) -> bool {
        tab.workspace == self.workspace
            && !tab.title.is_empty()
            && (self.title == tab.title
                || self
                    .title
                    .strip_prefix(&tab.title)
                    .is_some_and(|rest| rest.starts_with(" - ") || rest.starts_with(" \u{2014} ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_can_only_borrow_overlay_from_the_same_native_window() {
        let tab = Surface {
            workspace: Workspace::Personal,
            id: "personal:1".into(),
            location: "https://www.google.com/".into(),
            title: "Google".into(),
            active: true,
        };
        let mut saved = Foreground::simulated(&tab);
        let mut live = saved.clone();
        live.overlay = Some(99);
        live.hwnd += 1;
        saved.inherit_overlay(&live);
        assert_eq!(saved.overlay, None);
        live.hwnd = saved.hwnd;
        live.pid += 1;
        saved.inherit_overlay(&live);
        assert_eq!(saved.overlay, None);
        live.pid = saved.pid;
        saved.inherit_overlay(&live);
        assert_eq!(saved.overlay, Some(99));
    }

    #[test]
    fn pinned_identity_survives_title_changes_but_never_substitutes_a_tab() {
        let mut window = Foreground {
            workspace: Workspace::Personal,
            title: "Same".into(),
            hwnd: 1,
            overlay: None,
            pid: 42,
            captured: tokio::time::Instant::now(),
            tab: None,
        };
        let mut tabs = ["personal:1", "personal:2"].map(|id| Surface {
            workspace: Workspace::Personal,
            title: "Same".into(),
            id: id.into(),
            location: "https://mail.google.com/mail/u/1/#inbox".into(),
            active: true,
        });
        assert!(window.pinned(&tabs).is_err());
        window.tab = Some(Box::new(Tab {
            id: tabs[1].id.clone(),
            url: tabs[1].location.clone(),
            window: 5,
        }));
        tabs[1].title = "Changed".into();
        tabs[1].active = false;
        assert_eq!(window.pinned(&tabs).unwrap().id, "personal:2");
        assert!(window.pinned(&tabs[..1]).is_err());
        tabs[1].workspace = Workspace::Work;
        assert!(window.pinned(&tabs).is_err());
        tabs[1].workspace = Workspace::Personal;
        tabs[1].location = "https://mail.google.com/mail/u/2/#inbox".into();
        assert!(window.pinned(&tabs).is_err());
    }

    #[test]
    fn capture_is_browser_and_title_specific() {
        let window = Foreground {
            workspace: Workspace::Personal,
            title: "Clip - YouTube - Google Chrome".into(),
            hwnd: 1,
            overlay: None,
            pid: 2,
            captured: tokio::time::Instant::now(),
            tab: None,
        };
        let mut tab = Surface {
            workspace: Workspace::Personal,
            title: "Clip - YouTube".into(),
            id: "personal:1".into(),
            location: "https://www.youtube.com/".into(),
            active: false,
        };
        assert!(window.matches(&tab));
        tab.workspace = Workspace::Work;
        assert!(!window.matches(&tab));
        tab.workspace = Workspace::Personal;
        tab.title = "Other video".into();
        assert!(!window.matches(&tab));
    }
}
