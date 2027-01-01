use windows::{
    core::{Error, Result},
    Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState},
    Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation},
    Win32::Foundation::{E_ACCESSDENIED, E_FAIL},
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Status,
    Wifi(Option<bool>),
    Bluetooth(Option<bool>),
}
pub fn execute(cmd: Command) -> Result<String> {
    match cmd {
        Command::Wifi(state) => return radio("Wi-Fi", RadioKind::WiFi, state),
        Command::Bluetooth(state) => return radio("Bluetooth", RadioKind::Bluetooth, state),
        Command::Status => {}
    }
    let profile = NetworkInformation::GetInternetConnectionProfile()?;
    let kind = if profile.IsWlanConnectionProfile()? {
        "Wi-Fi"
    } else {
        "Network"
    };
    let level = match profile.GetNetworkConnectivityLevel()? {
        NetworkConnectivityLevel::InternetAccess => "internet",
        NetworkConnectivityLevel::LocalAccess => "local only",
        NetworkConnectivityLevel::ConstrainedInternetAccess => "limited",
        _ => "offline",
    };
    Ok(format!("{kind} {level}"))
}

fn radio(name: &str, kind: RadioKind, state: Option<bool>) -> Result<String> {
    let radios = Radio::GetRadiosAsync()?.join()?;
    let mut found = None;
    for i in 0..radios.Size()? {
        let item = radios.GetAt(i)?;
        if item.Kind()? == kind && found.replace(item).is_some() {
            return Err(Error::from_hresult(E_FAIL));
        }
    }
    let item = found.ok_or_else(|| Error::from_hresult(E_FAIL))?;
    if let Some(on) = state {
        let requested = if on { RadioState::On } else { RadioState::Off };
        if item.SetStateAsync(requested)?.join()? != RadioAccessStatus::Allowed {
            return Err(Error::from_hresult(E_ACCESSDENIED));
        }
        return Ok(format!("{name} change requested"));
    }
    let status = match item.State()? {
        RadioState::On => "on",
        RadioState::Off => "off",
        _ => "unavailable",
    };
    Ok(format!("{name} {status}"))
}
