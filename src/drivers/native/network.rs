use windows::{
    core::Result,
    Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation},
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Status,
}
pub fn execute(_: Command) -> Result<String> {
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
