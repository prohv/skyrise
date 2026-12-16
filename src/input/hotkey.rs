use std::str::FromStr;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tokio::sync::mpsc;
use tracing::{error, info};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

use crate::config::HotkeysConfig;
use crate::error::EngineError;
use crate::input::InputEvent;

/// Spawns a dedicated OS thread with a Win32 message loop for global hotkeys (Section 8.8).
pub fn spawn_hotkey_thread(
    cfg: HotkeysConfig,
    tx: mpsc::UnboundedSender<InputEvent>,
) -> Result<(), EngineError> {
    let ptt_hk = HotKey::from_str(&cfg.ptt)
        .map_err(|e| EngineError::Config(format!("invalid ptt hotkey '{}': {e}", cfg.ptt)))?;
    let confirm_hk = HotKey::from_str(&cfg.confirm).map_err(|e| {
        EngineError::Config(format!("invalid confirm hotkey '{}': {e}", cfg.confirm))
    })?;
    let cancel_hk = HotKey::from_str(&cfg.cancel).map_err(|e| {
        EngineError::Config(format!("invalid cancel hotkey '{}': {e}", cfg.cancel))
    })?;

    let ptt_id = ptt_hk.id();
    let confirm_id = confirm_hk.id();
    let cancel_id = cancel_hk.id();

    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);

    std::thread::Builder::new()
        .name("skyrise-hotkey".into())
        .spawn(move || {
            let manager = match GlobalHotKeyManager::new() {
                Ok(m) => m,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("GlobalHotKeyManager::new failed: {e}")));
                    return;
                }
            };

            if let Err(e) = manager.register_all(&[ptt_hk, confirm_hk, cancel_hk]) {
                let _ = ready_tx.send(Err(format!("failed to register hotkeys: {e}")));
                return;
            }

            let _ = ready_tx.send(Ok(()));
            info!(
                ptt = %cfg.ptt,
                confirm = %cfg.confirm,
                cancel = %cfg.cancel,
                "global hotkeys registered on dedicated Win32 thread"
            );

            let rx = GlobalHotKeyEvent::receiver();
            let mut msg = MSG::default();
            unsafe {
                loop {
                    let ret = GetMessageW(&mut msg, None, 0, 0).0;
                    if ret == 0 {
                        break;
                    }
                    if ret < 0 {
                        error!("GetMessageW returned -1; exiting hotkey loop");
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);

                    while let Ok(ev) = rx.try_recv() {
                        let mapped = if ev.id == ptt_id {
                            match ev.state {
                                HotKeyState::Pressed => Some(InputEvent::PttPressed),
                                HotKeyState::Released => Some(InputEvent::PttReleased),
                            }
                        } else if ev.id == confirm_id && ev.state == HotKeyState::Pressed {
                            Some(InputEvent::Confirm)
                        } else if ev.id == cancel_id && ev.state == HotKeyState::Pressed {
                            Some(InputEvent::Cancel)
                        } else {
                            None
                        };

                        if let Some(input_ev) = mapped {
                            if tx.send(input_ev).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        })
        .map_err(|e| EngineError::Input(format!("failed to spawn hotkey thread: {e}")))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(msg)) => {
            error!(error = %msg, "hotkey thread initialization failed");
            Err(EngineError::Input(msg))
        }
        Err(e) => Err(EngineError::Input(format!(
            "hotkey thread exited before ready: {e}"
        ))),
    }
}
