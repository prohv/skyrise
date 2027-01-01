use windows::{
    core::{Error, Result},
    Win32::Foundation::E_ACCESSDENIED,
    UI::Notifications::{
        Management::{UserNotificationListener, UserNotificationListenerAccessStatus},
        NotificationKinds,
    },
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    List,
    Dismiss(u32),
}
pub fn execute(cmd: Command) -> Result<String> {
    let listener = UserNotificationListener::Current()?;
    if listener.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed {
        return Err(Error::from_hresult(E_ACCESSDENIED));
    }
    match cmd {
        Command::List => {
            let items = listener
                .GetNotificationsAsync(NotificationKinds::Toast)?
                .join()?;
            let count = items.Size()?;
            let mut ids = vec![];
            for i in 0..count.min(10) {
                let item = items.GetAt(i)?;
                let app = item
                    .AppInfo()?
                    .DisplayInfo()?
                    .DisplayName()?
                    .to_string_lossy();
                ids.push(format!("{} ({app})", item.Id()?));
            }
            Ok(format!("{count} notifications {}", ids.join(", ")))
        }
        Command::Dismiss(id) => {
            if listener.GetNotification(id)?.Id()? != id {
                return Err(Error::from_hresult(E_ACCESSDENIED));
            }
            listener.RemoveNotification(id)?;
            Ok("Notification dismissed".into())
        }
    }
}
