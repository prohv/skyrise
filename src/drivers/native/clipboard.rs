use windows::{
    core::{Result, HSTRING},
    ApplicationModel::DataTransfer::{Clipboard, DataPackage},
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Previous,
    Read,
    Write(String),
}
pub fn execute(cmd: Command) -> Result<String> {
    match cmd {
        Command::Previous => Err(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_INVALIDARG,
        )),
        Command::Read => {
            let text = Clipboard::GetContent()?.GetTextAsync()?.join()?;
            Ok(text.to_string_lossy().chars().take(160).collect())
        }
        Command::Write(text) => {
            let data = DataPackage::new()?;
            data.SetText(&HSTRING::from(text))?;
            Clipboard::SetContent(&data)?;
            Clipboard::Flush()?;
            Ok("Copied".into())
        }
    }
}
