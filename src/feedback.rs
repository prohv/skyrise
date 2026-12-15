#[cfg(not(test))]
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONEXCLAMATION, MB_ICONHAND, MB_OK};

#[derive(Debug, Clone, Copy)]
pub enum FeedbackTone {
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    Ready,
    Confirm,
    Cancel,
    Error,
}

/// Plays a non-blocking Windows system sound for headless feedback.
pub fn play_tone(tone: FeedbackTone) {
    let style = match tone {
        FeedbackTone::Ready => MB_OK,
        FeedbackTone::Confirm => MB_ICONEXCLAMATION,
        FeedbackTone::Cancel => MB_OK,
        FeedbackTone::Error => MB_ICONHAND,
    };

    // MessageBeep is non-blocking; ignore failures in headless/no-audio sessions.
    #[cfg(not(test))]
    let _ = unsafe { MessageBeep(style) };
    #[cfg(test)]
    let _ = style;
}
