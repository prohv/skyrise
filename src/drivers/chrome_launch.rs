//! Open HTTPS destinations in existing Chrome profiles without a debugger.
use crate::config::BrowserConfig;
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{collections::HashMap, path::Path, process::Command};

// Ignore unrelated Chrome state. Never cache a successful account check.
#[derive(Deserialize)]
struct State {
    profile: Profiles,
}
#[derive(Deserialize)]
struct Profiles {
    info_cache: HashMap<String, Account>,
}
#[derive(Deserialize)]
struct Account {
    #[serde(default)]
    user_name: String,
    #[serde(default)]
    is_signin_required: bool,
}
fn verify(raw: &[u8], folder: &str, email: &str) -> Result<()> {
    let state: State = serde_json::from_slice(raw)?;
    ensure!(
        state
            .profile
            .info_cache
            .get(folder)
            .is_some_and(|p| !p.is_signin_required
                && !email.is_empty()
                && p.user_name.eq_ignore_ascii_case(email)),
        "profile changed or unavailable"
    );
    Ok(())
}
fn destination(target: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(target)?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "expected HTTPS without credentials"
    );
    Ok(url)
}
pub(super) async fn open(b: &BrowserConfig, target: &str) -> Result<()> {
    let url = destination(target)?;
    let root = Path::new(&b.user_data_dir);
    let folder = b.profile.as_deref().context("missing folder")?;
    let email = b.launch_account.as_deref().context("missing account")?;
    ensure!(
        tokio::fs::metadata(root.join(folder).join("Preferences"))
            .await?
            .is_file(),
        "profile missing"
    );
    let raw = tokio::fs::read(root.join("Local State")).await?;
    verify(&raw, folder, email)?;
    Command::new(&b.executable)
        .arg(format!("--user-data-dir={}", root.display()))
        .arg(format!("--profile-directory={folder}"))
        .arg(url.as_str())
        .spawn()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_exact_unlocked_profile() {
        let state=br#"{"profile":{"info_cache":{"Default":{"user_name":"one@example.org"},"Profile 2":{"user_name":"two@example.org","is_signin_required":true}}}}"#;
        assert!(verify(state, "Default", "ONE@example.org").is_ok());
        assert!(verify(state, "Default", "two@example.org").is_err());
        assert!(verify(state, "Profile 2", "two@example.org").is_err());
        assert!(verify(state, "missing", "one@example.org").is_err());
    }
    #[test]
    fn only_https_destinations() {
        assert!(destination("https://example.org").is_ok());
        for value in [
            "--incognito",
            "file:///x",
            "http://example.org",
            "https://user@example.org",
        ] {
            assert!(destination(value).is_err())
        }
    }
}
