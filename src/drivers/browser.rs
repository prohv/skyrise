//! Shared browser operations. Page helpers use a compatibility adapter for
//! lower-level script results while native operations dispatch directly.
use super::cdp::CdpBrowserDriver;
use crate::{
    error::DriverError,
    types::{ExecutionOutcome, Surface, Workspace},
};
use serde_json::Value;

#[derive(Clone)]
pub enum Browser {
    Cdp(CdpBrowserDriver),
    Bidi(super::bidi::Bidi),
}

impl Browser {
    pub fn configured(ws: Workspace, b: &crate::config::BrowserConfig) -> Self {
        if b.bidi(ws) {
            Self::Bidi(super::bidi::Bidi::new(
                ws,
                b.port.unwrap_or(9222),
                b.profile.clone(),
            ))
        } else {
            Self::spawn(ws, b.user_data_dir.clone().into(), b.handshake_timeout_secs)
        }
    }
    pub fn spawn(ws: Workspace, dir: std::path::PathBuf, timeout: u64) -> Self {
        Self::Cdp(CdpBrowserDriver::spawn(ws, dir, timeout))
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
