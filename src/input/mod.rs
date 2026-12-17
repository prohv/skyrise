pub mod foreground;
pub mod overlay;
pub mod stdin;

#[cfg(feature = "voice")]
pub mod asr;
#[cfg(feature = "voice")]
pub mod audio;
#[cfg(feature = "voice")]
pub mod hotkey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    /// Complete text utterance (from --text stdin mode).
    Utterance(String),
    Overlay(String, Option<foreground::Foreground>, overlay::Reply),
    /// Push-to-talk key pressed (start recording).
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    PttPressed,
    /// Push-to-talk key released (stop recording, transcribe, route).
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    PttReleased,
    /// Confirm pending commit action.
    Confirm,
    /// Cancel / Escape pressed.
    Cancel,
}
