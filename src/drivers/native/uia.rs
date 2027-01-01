use super::window::Target;
use windows::{
    core::{Error, Result, BSTR},
    Win32::{
        Foundation::{E_FAIL, HWND},
        System::{
            Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
            Variant::VARIANT,
        },
        UI::Accessibility::*,
    },
};
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Invoke(String),
    Replace(String, String),
}
fn split(raw: &str) -> Option<(&str, Command)> {
    let lower = raw.to_ascii_lowercase();
    let i = lower.find(" in ")?;
    let start = if lower.starts_with("invoke ") { 7 } else { 8 };
    let name = raw.get(start..i)?.trim();
    if name.is_empty() {
        return None;
    }
    let rest = &raw[i + 4..];
    if lower.starts_with("invoke ") {
        return Some((rest, Command::Invoke(name.into())));
    }
    let (title, text) = rest.split_once(" = ")?;
    if text.is_empty() {
        return None;
    }
    Some((title, Command::Replace(name.into(), text.into())))
}
pub fn parse(raw: &str) -> Option<(Target, Command)> {
    let (title, cmd) = split(raw)?;
    Some((Target::resolve(title)?, cmd))
}
pub fn execute(target: Target, cmd: Command) -> Result<String> {
    let label = match &cmd {
        Command::Invoke(s) | Command::Replace(s, _) => s,
    };
    unsafe {
        let api: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let root = api.ElementFromHandle(HWND(target.verify()?))?;
        let condition =
            api.CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(label.as_str()))?;
        let items = root.FindAll(TreeScope_Descendants, &condition)?;
        if items.Length()? != 1 {
            return Err(Error::from_hresult(E_FAIL));
        }
        let item = items.GetElement(0)?;
        if item.CurrentIsPassword()?.as_bool()
            || item.CurrentIsOffscreen()?.as_bool()
            || !item.CurrentIsEnabled()?.as_bool()
            || item.CurrentProcessId()? != root.CurrentProcessId()?
        {
            return Err(Error::from_hresult(E_FAIL));
        }
        target.verify()?;
        match cmd {
            Command::Invoke(_) => item
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)?
                .Invoke()?,
            Command::Replace(_, text) => {
                let value =
                    item.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)?;
                if value.CurrentIsReadOnly()?.as_bool() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                value.SetValue(&BSTR::from(text.as_str()))?;
            }
        }
    }
    Ok("Control updated".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_control() {
        assert_eq!(
            split("replace Body in Editor = A = b"),
            Some(("Editor", Command::Replace("Body".into(), "A = b".into())))
        );
        assert!(split("invoke Save").is_none());
    }
}
