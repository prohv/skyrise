use windows::{
    core::Result,
    Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Power,
    Lock,
}
pub fn execute(cmd: Command) -> Result<String> {
    match cmd {
        Command::Power => {
            let mut status = SYSTEM_POWER_STATUS::default();
            unsafe { GetSystemPowerStatus(&mut status)? };
            let battery = if status.BatteryLifePercent <= 100 {
                format!("{}%", status.BatteryLifePercent)
            } else {
                "unavailable".into()
            };
            let ac = match status.ACLineStatus {
                1 => "AC",
                0 => "battery",
                _ => "unknown source",
            };
            Ok(format!("Power {ac}, battery {battery}"))
        }
        Command::Lock => {
            #[link(name = "user32")]
            extern "system" {
                fn LockWorkStation() -> i32;
            }
            if unsafe { LockWorkStation() } == 0 {
                return Err(windows::core::Error::from_thread());
            }
            Ok("Lock requested".into())
        }
    }
}
