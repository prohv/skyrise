//! One native window on a dedicated blocking message loop. No polling or webview.
use super::{foreground::Foreground, InputEvent};
use std::{ptr::null_mut, sync::mpsc};
use tokio::sync::mpsc::UnboundedSender;
use windows_sys::{
    core::w,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

const RESULT: u32 = WM_APP + 1;
const BG: u32 = 0x211b19;
const ACCENT: u32 = 0xffbda6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply(u32, usize);
impl Reply {
    pub fn show(self, status: &'static str) {
        let mut slot = STATUS.lock().unwrap();
        *slot = (self.1, status);
        unsafe {
            PostThreadMessageW(self.0, RESULT, self.1, 0);
        }
    }
}
static STATUS: std::sync::Mutex<(usize, &str)> = std::sync::Mutex::new((0, ""));

pub fn start(tx: UnboundedSender<InputEvent>) -> anyhow::Result<()> {
    let (ready, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("command-bar".into())
        .spawn(move || unsafe {
            if let Err(e) = run(tx, &ready) {
                let _ = ready.send(Err(e));
            }
        })?;
    rx.recv()?
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    match msg {
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let dc = wp as HDC;
            SetBkColor(dc, BG);
            SetTextColor(
                dc,
                if msg == WM_CTLCOLOREDIT {
                    0xfffafa
                } else {
                    ACCENT
                },
            );
            SetDCBrushColor(dc, BG);
            GetStockObject(DC_BRUSH) as isize
        }
        WM_ACTIVATE if wp & 0xffff == 0 => {
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
unsafe fn run(
    tx: UnboundedSender<InputEvent>,
    ready: &mpsc::SyncSender<anyhow::Result<()>>,
) -> anyhow::Result<()> {
    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
    let mods = MOD_ALT | MOD_NOREPEAT;
    let shortcut = if RegisterHotKey(null_mut(), 1, mods, VK_SPACE as u32) != 0 {
        "Alt+Space"
    } else if RegisterHotKey(null_mut(), 1, mods | MOD_CONTROL, VK_SPACE as u32) != 0 {
        "Ctrl+Alt+Space"
    } else {
        anyhow::bail!("Both overlay shortcuts are in use")
    };
    let instance = GetModuleHandleW(null_mut());
    let class = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: instance,
        lpszClassName: w!("SkyriseBar"),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: CreateSolidBrush(BG),
        ..Default::default()
    };
    anyhow::ensure!(RegisterClassW(&class) != 0, "Could not register overlay");
    let dpi = GetDpiForSystem() as i32;
    let px = |v: i32| v * dpi / 96;
    let (width, height) = (px(568), px(92));
    let bar = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class.lpszClassName,
        w!("Skyrise"),
        WS_POPUP,
        0,
        0,
        width,
        height,
        null_mut(),
        null_mut(),
        instance,
        null_mut(),
    );
    anyhow::ensure!(!bar.is_null(), "Could not create overlay");
    SetWindowRgn(
        bar,
        CreateRoundRectRgn(0, 0, width + 1, height + 1, px(30), px(30)),
        1,
    );
    let child = |name, style, y, h, size| {
        let wnd = CreateWindowExW(
            0,
            name,
            w!(""),
            WS_CHILD | WS_VISIBLE | style,
            px(22),
            px(y),
            width - px(44),
            px(h),
            bar,
            null_mut(),
            instance,
            null_mut(),
        );
        let font = CreateFontW(
            -px(size),
            0,
            0,
            0,
            if size < 18 { 600 } else { 400 },
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            w!("Segoe UI"),
        );
        SendMessageW(wnd, WM_SETFONT, font as usize, 1);
        wnd
    };
    let label = child(w!("STATIC"), 0, 14, 22, 14);
    let edit = child(w!("EDIT"), ES_AUTOHSCROLL as u32, 42, 36, 23);
    anyhow::ensure!(
        !edit.is_null() && !label.is_null(),
        "Could not create command field"
    );
    SendMessageW(edit, 0x00c5, 1024, 0); // EM_SETLIMITTEXT
    SendMessageW(edit, 0x1501, 1, w!("What would you like to do?") as isize); // EM_SETCUEBANNER
    tracing::info!(shortcut, "Skyrise ready");
    ready.send(Ok(()))?;
    let mut msg = MSG::default();
    let mut previous = null_mut();
    let mut origin = None;
    let mut generation = 0;
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        match msg.message {
            WM_HOTKEY => {
                if GetForegroundWindow() == bar {
                    ShowWindow(bar, SW_HIDE);
                    SetForegroundWindow(previous);
                    continue;
                }
                generation += 1;
                KillTimer(bar, 1);
                previous = GetForegroundWindow();
                origin = Foreground::capture(previous);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                GetMonitorInfoW(
                    MonitorFromWindow(previous, MONITOR_DEFAULTTONEAREST),
                    &mut mi,
                );
                let r = mi.rcWork;
                SetWindowPos(
                    bar,
                    HWND_TOPMOST,
                    (r.left + r.right - width) / 2,
                    r.top + (r.bottom - r.top - height) / 3,
                    width,
                    height,
                    SWP_NOACTIVATE,
                );
                SetWindowTextW(label,w!("\u{2726}   S K Y R I S E       /       Enter to run     \u{00b7}     Esc to dismiss"));
                SetWindowTextW(edit, w!(""));
                ShowWindow(edit, SW_SHOW);
                ShowWindow(bar, SW_SHOW);
                SetForegroundWindow(bar);
                SetFocus(edit);
            }
            WM_KEYDOWN if msg.hwnd == edit && matches!(msg.wParam, 13 | 27) => {
                let mut buf = [0u16; 1025];
                let n = GetWindowTextW(edit, buf.as_mut_ptr(), 1025);
                let text = String::from_utf16_lossy(&buf[..n as usize])
                    .trim()
                    .to_owned();
                ShowWindow(bar, SW_HIDE);
                SetForegroundWindow(previous);
                if msg.wParam == 13 && !text.is_empty() {
                    let reply = Reply(GetCurrentThreadId(), generation);
                    if tx
                        .send(InputEvent::Overlay(text, origin.take(), reply))
                        .is_err()
                    {
                        break;
                    }
                }
            }
            RESULT if msg.wParam == generation => {
                let (id, status) = *STATUS.lock().unwrap();
                if id != generation {
                    continue;
                }
                ShowWindow(edit, SW_HIDE);
                SetWindowTextW(label, wide(&format!("SKYRISE     /     {status}")).as_ptr());
                SetWindowPos(
                    bar,
                    HWND_TOPMOST,
                    0,
                    0,
                    width,
                    px(50),
                    SWP_NOMOVE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                SetTimer(bar, 1, 1350, None);
            }
            WM_TIMER if msg.hwnd == bar && GetForegroundWindow() != bar => {
                KillTimer(bar, 1);
                ShowWindow(bar, SW_HIDE);
            }
            _ => {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}
