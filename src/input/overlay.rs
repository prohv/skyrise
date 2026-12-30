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

const SHOW: u32 = WM_APP + 2;
const RESULT: u32 = WM_APP + 1;
const BG: u32 = 0xfff6ec;
const ACCENT: u32 = 0xa36116;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply(u32, usize);
impl Reply {
    pub fn show(self, status: impl Into<String>) {
        let mut slot = STATUS.lock().unwrap();
        *slot = (self.1, status.into());
        unsafe {
            PostThreadMessageW(self.0, RESULT, self.1, 0);
        }
    }
}
static STATUS: std::sync::Mutex<(usize, String)> = std::sync::Mutex::new((0, String::new()));

fn submission(escape: bool, text: String, origin: Option<Foreground>, reply: Reply) -> InputEvent {
    if escape || text.eq_ignore_ascii_case("cancel") {
        InputEvent::Cancel
    } else {
        InputEvent::Overlay(text, origin, reply)
    }
}

thread_local! {
    static RUNTIME: std::cell::OnceCell<(tokio::runtime::Handle, crate::drivers::DriverRegistry)> = const { std::cell::OnceCell::new() };
    static ORIGIN: std::cell::RefCell<Option<Foreground>> = const { std::cell::RefCell::new(None) };
}

unsafe fn remember(bar: HWND, previous: HWND) {
    SetWindowLongPtrW(bar, GWLP_USERDATA, previous as isize);
    if ORIGIN.with(|slot| slot.borrow().is_some()) {
        return; // A draft still belongs to its original tab.
    }
    let mut origin = Foreground::capture(previous);
    if let Some(window) = origin.as_mut() {
        RUNTIME.with(|state| {
            if let Some((runtime, drivers)) = state.get() {
                // This is the dedicated Win32 thread. Bound hotkey latency
                // even when a browser is waiting for debugging permission.
                runtime.block_on(async {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(180),
                        window.bind(drivers),
                    )
                    .await;
                });
            }
        });
    }
    ORIGIN.replace(origin);
}

pub fn start(
    tx: UnboundedSender<InputEvent>,
    drivers: crate::drivers::DriverRegistry,
) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Handle::current();
    let (ready, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("command-bar".into())
        .spawn(move || unsafe {
            RUNTIME.with(|state| {
                let _ = state.set((runtime, drivers));
            });
            if let Err(e) = run(tx, &ready) {
                let _ = ready.send(Err(e));
            }
        })?;
    rx.recv()?
}

// Rasterize the small cloud once at the monitor scale. GDI bitmaps use BGRA.
fn cloud_pixels(size: i32) -> Vec<u32> {
    let mut pixels = Vec::with_capacity((size * size) as usize);
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t.clamp(0., 1.);
    for row in 0..size {
        for col in 0..size {
            let x = (col as f32 + 0.5) * 2. / size as f32 - 1.;
            let y = (row as f32 + 0.5) * 2. / size as f32 - 1.;
            let radius = x.hypot(y);
            let edge = 0.91 + 0.055 * (6. * y.atan2(x) - 0.8).cos() - radius;
            let opacity = (edge * size as f32 / 2. + 0.5).clamp(0., 1.);
            let rim = (1. - edge / 0.23).clamp(0., 1.);
            let shade = (0.5 + y * 0.64 - x * 0.16).clamp(0., 1.);
            // Rounded, folded pointer facing northwest.
            let mut distance = f32::MAX;
            let points = [(-0.29, -0.32), (0.29, -0.06), (0.07, 0.04), (-0.06, 0.33)];
            let mut inside = false;
            for i in 0..4 {
                let (a, b) = points[i];
                let (c, d) = points[(i + 1) % 4];
                let (dx, dy) = (c - a, d - b);
                let t = (((x - a) * dx + (y - b) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
                distance = distance.min((x - a - t * dx).hypot(y - b - t * dy));
                if (b > y) != (d > y) && x < a + (y - b) * dx / dy {
                    inside = !inside;
                }
            }
            let ink = if inside {
                1.
            } else {
                ((0.095 - distance) * size as f32 / 2. + 0.5).clamp(0., 1.)
            };
            let channel = |bg, top, bottom, dark| {
                let blue = mix(top, bottom, shade);
                let glass = mix(blue, 255., rim) - 52. * (1. - edge / 0.07).clamp(0., 1.);
                mix(bg, mix(glass, dark, ink), opacity).round() as u32
            };
            pixels.push(
                0xff000000
                    | channel(236., 113., 41., 4.) << 16
                    | channel(246., 239., 112., mix(80., 17., shade)) << 8
                    | channel(255., 255., 250., 93.),
            );
        }
    }
    pixels
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    match msg {
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let dc = wp as HDC;
            SetBkColor(dc, BG);
            SetTextColor(
                dc,
                if msg == WM_CTLCOLOREDIT {
                    0x48230b
                } else {
                    ACCENT
                },
            );
            SetDCBrushColor(dc, BG);
            GetStockObject(DC_BRUSH) as isize
        }
        WM_MOUSEACTIVATE => {
            let previous = GetForegroundWindow();
            if previous != hwnd {
                remember(hwnd, previous);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_ACTIVATE if wp & 0xffff == 0 => {
            // A half-written command must not follow focus to another page.
            let edit = FindWindowExW(hwnd, null_mut(), w!("EDIT"), std::ptr::null());
            if edit.is_null() || GetWindowTextLengthW(edit) == 0 {
                ORIGIN.take();
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        // Alt-Tab can activate us without a pre-focus event. Mark that
        // browser unresolved instead of guessing a target after activation.
        WM_ACTIVATE if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 && lp != 0 => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
            if ORIGIN.with(|slot| slot.borrow().is_none()) {
                ORIGIN.replace(Foreground::capture(lp as HWND));
            }
            DefWindowProcW(hwnd, msg, wp, lp)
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
        tracing::warn!("Shortcuts unavailable; click the pinned bar to type");
        "click to focus"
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
    let (width, height) = (px(352), px(60));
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
        CreateRoundRectRgn(0, 0, width + 1, height + 1, px(44), px(44)),
        1,
    );
    let side = px(40);
    let pixels = cloud_pixels(side);
    let bitmap = CreateBitmap(side, side, 1, 32, pixels.as_ptr().cast());
    let icon = CreateWindowExW(
        0,
        w!("STATIC"),
        w!(""),
        WS_CHILD | WS_VISIBLE | 0x0e,
        px(11),
        px(10),
        side,
        side,
        bar,
        null_mut(),
        instance,
        null_mut(),
    );
    SendMessageW(icon, 0x0172, 0, bitmap as isize); // STM_SETIMAGE, IMAGE_BITMAP
    let child = |name, style, y, h, size| {
        let wnd = CreateWindowExW(
            0,
            name,
            w!(""),
            WS_CHILD | WS_VISIBLE | style,
            px(61),
            px(y),
            width - px(80),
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
            if size < 14 { 600 } else { 400 },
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
    let label = child(w!("STATIC"), 0, 8, 16, 12);
    let edit = child(w!("EDIT"), ES_AUTOHSCROLL as u32, 26, 24, 17);
    anyhow::ensure!(
        !edit.is_null() && !label.is_null(),
        "Could not create command field"
    );
    SendMessageW(edit, 0x00c5, 1024, 0); // EM_SETLIMITTEXT
    SendMessageW(edit, 0x1501, 1, w!("Ask Skyrise...") as isize); // EM_SETCUEBANNER
    tracing::info!(shortcut, "Skyrise ready");
    anyhow::ensure!(
        PostThreadMessageW(GetCurrentThreadId(), SHOW, 0, 0) != 0,
        "Could not show command bar"
    );
    ready.send(Ok(()))?;
    let mut msg = MSG::default();
    let mut generation = 0;
    let mut restore_capture = None;
    let header = w!("S K Y R I S E");
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        match msg.message {
            SHOW | WM_HOTKEY => {
                let previous = GetForegroundWindow();
                if previous == bar {
                    SetFocus(edit);
                    continue;
                }
                remember(bar, previous);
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
                    r.bottom - height - px(18),
                    width,
                    height,
                    SWP_SHOWWINDOW,
                );
                SetWindowTextW(label, header);
                SetForegroundWindow(bar);
                SetFocus(edit);
            }
            WM_KEYDOWN if msg.hwnd == edit && matches!(msg.wParam, 13 | 27) => {
                let mut buf = [0u16; 1025];
                let n = GetWindowTextW(edit, buf.as_mut_ptr(), 1025);
                let text = String::from_utf16_lossy(&buf[..n as usize])
                    .trim()
                    .to_owned();
                let previous = GetWindowLongPtrW(bar, GWLP_USERDATA) as HWND;
                let mut origin = ORIGIN.with(|slot| slot.borrow().clone());
                if let Some(window) = &mut origin {
                    window.attach_overlay(bar);
                }
                SetWindowTextW(edit, w!(""));
                SetWindowTextW(label, header);
                // Browser commands run against the captured tab while we type.
                // Dismissals still return immediately.
                if msg.wParam == 27 || text.is_empty() || text.eq_ignore_ascii_case("cancel") {
                    SetForegroundWindow(previous);
                }
                if msg.wParam == 27 || !text.is_empty() {
                    restore_capture = origin.as_ref().map(|window| window.captured);
                    generation += 1;
                    SetWindowTextW(label, w!("Skyrise   \u{00b7}   Working..."));
                    let reply = Reply(GetCurrentThreadId(), generation);
                    let event = submission(msg.wParam == 27, text, origin, reply.clone());
                    if event == InputEvent::Cancel {
                        reply.show("Cancelled - check the page");
                    }
                    if tx.send(event).is_err() {
                        break;
                    }
                }
            }
            RESULT if msg.wParam == generation => {
                let (id, status) = STATUS.lock().unwrap().clone();
                if id != generation {
                    continue;
                }
                SetWindowTextW(
                    label,
                    wide(&format!("Skyrise   \u{00b7}   {status}")).as_ptr(),
                );
                SetTimer(bar, 1, 1350, None);
                // Never steal focus from a newly opened destination, another
                // app, or the user's next draft.
                if GetForegroundWindow() == bar && GetWindowTextLengthW(edit) == 0 {
                    let previous = GetWindowLongPtrW(bar, GWLP_USERDATA) as HWND;
                    let current =
                        ORIGIN.with(|slot| slot.borrow().as_ref().map(|window| window.captured));
                    if current.is_some() && current == restore_capture && !previous.is_null() {
                        SetForegroundWindow(previous);
                    }
                }
            }
            WM_TIMER if msg.hwnd == bar => {
                KillTimer(bar, 1);
                SetWindowTextW(label, header);
            }
            _ => {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_and_typed_cancel_emit_interrupts() {
        for (escape, text) in [(true, ""), (true, "unused"), (false, "CaNcEl")] {
            assert_eq!(
                submission(escape, text.into(), None, Reply(0, 0)),
                InputEvent::Cancel
            );
        }
        assert!(matches!(
            submission(false, "cancel meeting".into(), None, Reply(0, 0)),
            InputEvent::Overlay(..)
        ));
    }
}
