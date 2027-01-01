use windows::{
    core::Result,
    Win32::{
        Media::Audio::{Endpoints::IAudioEndpointVolume, *},
        System::Com::{CoCreateInstance, CLSCTX_ALL},
    },
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Level(u8),
    Mute(bool, bool),
    Read,
}
pub fn parse(text: &str) -> Option<Command> {
    Some(match text {
        "volume" => Command::Read,
        "mute" => Command::Mute(false, true),
        "unmute" => Command::Mute(false, false),
        "mute microphone" => Command::Mute(true, true),
        "unmute microphone" => Command::Mute(true, false),
        _ => {
            let n = text
                .strip_prefix("volume ")?
                .strip_suffix('%')
                .unwrap_or(&text[7..])
                .parse::<u8>()
                .ok()?;
            if n > 100 {
                return None;
            }
            Command::Level(n)
        }
    })
}
pub fn execute(cmd: Command) -> Result<String> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let flow = if matches!(cmd, Command::Mute(true, _)) {
            eCapture
        } else {
            eRender
        };
        let endpoint: IAudioEndpointVolume = devices
            .GetDefaultAudioEndpoint(flow, eMultimedia)?
            .Activate(CLSCTX_ALL, None)?;
        match cmd {
            Command::Level(n) => {
                endpoint.SetMasterVolumeLevelScalar(n as f32 / 100., std::ptr::null())?
            }
            Command::Mute(_, on) => endpoint.SetMute(on, std::ptr::null())?,
            Command::Read => {
                return Ok(format!(
                    "Volume {:.0}%",
                    endpoint.GetMasterVolumeLevelScalar()? * 100.
                ))
            }
        }
    }
    Ok("Audio updated".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds() {
        assert_eq!(parse("volume 100%"), Some(Command::Level(100)));
        for bad in ["volume 101", "volume -1", "volume high", "mute all"] {
            assert_eq!(parse(bad), None);
        }
    }
}
