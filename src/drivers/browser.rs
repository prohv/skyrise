//! Shared browser operations. Page helpers use a compatibility adapter for
//! lower-level script results while native operations dispatch directly.
use super::cdp::CdpBrowserDriver;
use crate::{
    error::DriverError,
    types::{ExecutionOutcome, Surface, Workspace},
};
use serde_json::Value;

#[derive(Debug, serde::Serialize)]
pub struct Capabilities {
    protocol: &'static str,
    tab_discovery: bool,
    script_evaluation: Option<bool>,
    accessibility_tree: Option<bool>,
}

#[derive(Clone)]
pub enum Browser {
    Cdp(CdpBrowserDriver),
    Bidi(super::bidi::Bidi),
}

impl Browser {
    pub fn configured(ws: Workspace, b: &crate::config::BrowserConfig) -> Self {
        if b.launch_account.is_some() {
            return Self::offline();
        }
        if b.bidi(ws) {
            Self::Bidi(super::bidi::Bidi::new(
                ws,
                b.port.unwrap_or(9222),
                b.profile.clone(),
            ))
        } else {
            Self::Cdp(CdpBrowserDriver::spawn(
                ws,
                b.user_data_dir.clone().into(),
                b.handshake_timeout_secs,
                b.profile.clone(),
            ))
        }
    }
    /// Probe read-only operations on one ordinary page. Never navigate or
    /// dispatch input to establish support. None means no page to test.
    pub async fn probe(&self) -> Result<Capabilities, DriverError> {
        let (protocol, tabs) = match self {
            Self::Cdp(cdp) => {
                cdp.send_raw("Browser.getVersion", serde_json::json!({}), None)
                    .await?;
                ("cdp", cdp.list_surfaces().await)
            }
            Self::Bidi(bidi) => ("bidi", bidi.tabs().await?),
        };
        let mut caps = Capabilities {
            protocol,
            tab_discovery: true,
            script_evaluation: None,
            accessibility_tree: None,
        };
        if let Some(tab) = tabs.iter().find(|t| t.location.starts_with("https://")) {
            let session = ScopedSession::attach(self, &tab.id).await?;
            let key = Some(session.id.as_str());
            caps.script_evaluation = Some(
                self.send_raw(
                    "Runtime.evaluate",
                    serde_json::json!({"expression":"1+1","returnByValue":true}),
                    key,
                )
                .await
                .is_ok_and(|r| r["result"]["value"] == 2),
            );
            caps.accessibility_tree = Some(
                matches!(self, Self::Cdp(_))
                    && self
                        .send_raw(
                            "Accessibility.getFullAXTree",
                            serde_json::json!({"depth":1}),
                            key,
                        )
                        .await
                        .is_ok_and(|r| r["nodes"].is_array()),
            );
        }
        if let Self::Bidi(driver) = self {
            driver.disconnect().await;
        }
        Ok(caps)
    }
    pub fn offline() -> Self {
        Self::Cdp(CdpBrowserDriver::offline())
    }
    pub fn connecting(&self) -> bool {
        match self {
            Self::Cdp(d) => d.connecting(),
            Self::Bidi(_) => false,
        }
    }
}

// Declare the common operations once and keep dispatch statically typed.
macro_rules! browser_operations {
 ($($name:ident($($arg:ident:$ty:ty),*) -> $out:ty;)*)=>{
 pub(crate) trait BrowserDriver {
 $(async fn $name(&self,$($arg:$ty),*)->$out;)*
 }
 impl BrowserDriver for Browser {
 $(async fn $name(&self,$($arg:$ty),*)->$out{
 match self{Self::Cdp(d)=>d.$name($($arg),*).await,Self::Bidi(d)=>d.$name($($arg),*).await}
 })*
 }
 };
}
browser_operations! {
 list_surfaces()->Vec<Surface>;
 open_or_navigate(url:&str,reuse:Option<&str>)->Result<(String,ExecutionOutcome),DriverError>;
 focus(id:&str)->Result<ExecutionOutcome,DriverError>;
 close(id:&str)->Result<ExecutionOutcome,DriverError>;
 attach_session(id:&str)->Result<String,DriverError>;
 detach_session(id:&str)->();
 send_raw(method:&str,params:Value,session:Option<&str>)->Result<Value,DriverError>;
}

pub fn parse_surface_workspace(id: &str) -> Option<(Workspace, &str)> {
    let (scope, target) = id.split_once(':')?;
    Some((Workspace::try_from(scope.to_owned()).ok()?, target))
}
pub(super) struct ScopedSession {
    pub(super) cdp: Browser,
    pub(super) id: String,
}

impl Drop for ScopedSession {
    fn drop(&mut self) {
        // Also detach when the command budget expires during observation.
        let cdp = self.cdp.clone();
        let id = self.id.clone();
        tokio::spawn(async move { cdp.detach_session(&id).await });
    }
}

impl ScopedSession {
    pub(super) async fn attach(cdp: &Browser, surface: &str) -> Result<Self, DriverError> {
        let (_, target) = parse_surface_workspace(surface)
            .ok_or_else(|| DriverError::NotFound("invalid tab".into()))?;
        Ok(Self {
            cdp: cdp.clone(),
            id: cdp.attach_session(target).await?,
        })
    }
}
