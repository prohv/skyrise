use windows::core::{Error, Result};
use windows_sys::Win32::{
    Devices::Display::*, Foundation::POINT, Graphics::Gdi::*, UI::WindowsAndMessaging::*,
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Info,
    Brightness(u8),
}
pub fn level(raw: &str) -> Option<Command> {
    let n = raw.strip_suffix('%').unwrap_or(raw).parse::<u8>().ok()?;
    (n <= 100).then_some(Command::Brightness(n))
}
pub fn execute(cmd: Command) -> Result<String> {
    unsafe {
        let Command::Brightness(level) = cmd else {
            let n = GetSystemMetrics(SM_CMONITORS);
            let suffix = if n == 1 { "" } else { "s" };
            return Ok(format!(
                "{n} display{suffix}, primary {} x {}",
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN)
            ));
        };
        let mon = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut count = 0;
        let mut physical = PHYSICAL_MONITOR::default();
        if GetNumberOfPhysicalMonitorsFromHMONITOR(mon, &mut count) == 0
            || count != 1
            || GetPhysicalMonitorsFromHMONITOR(mon, 1, &mut physical) == 0
        {
            return Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL));
        }
        let handle = physical.hPhysicalMonitor;
        let (mut min, mut current, mut max) = (0, 0, 0);
        let success = GetMonitorBrightness(handle, &mut min, &mut current, &mut max) != 0
            && max > min
            && SetMonitorBrightness(
                handle,
                min + (((max - min) as u64 * level as u64) / 100) as u32,
            ) != 0;
        DestroyPhysicalMonitors(1, &physical);
        if !success {
            return Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL));
        }
        Ok("Brightness updated".into())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn brightness_range() {
        assert_eq!(level("50%"), Some(Command::Brightness(50)));
        assert!(level("101").is_none());
    }
}
