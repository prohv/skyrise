use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};
use tracing::{debug, warn};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowTextW, IsWindowVisible, SetForegroundWindow,
};

use crate::error::DriverError;
use crate::types::{ExecutionOutcome, Surface, Workspace};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone)]
pub struct CdpBrowserDriver {
    tx: mpsc::Sender<CdpCmd>,
}

enum CdpCmd {
    ListSurfaces {
        reply: oneshot::Sender<Vec<Surface>>,
    },
    Focus {
        target_id: String,
        reply: oneshot::Sender<Result<ExecutionOutcome, DriverError>>,
    },
    Open {
        url: String,
        reply: oneshot::Sender<Result<ExecutionOutcome, DriverError>>,
    },
    Close {
        target_id: String,
        reply: oneshot::Sender<Result<ExecutionOutcome, DriverError>>,
    },
    #[allow(dead_code)]
    SendRaw {
        method: String,
        params: Value,
        session_id: Option<String>,
        reply: oneshot::Sender<Result<Value, DriverError>>,
    },
}

struct WsConn {
    write: SplitSink<WsStream, Message>,
    read: SplitStream<WsStream>,
    next_id: u64,
    pending: HashMap<u64, oneshot::Sender<Result<Value, DriverError>>>,
}

struct CdpActor {
    workspace: Workspace,
    browser_name: &'static str,
    user_data_dir: PathBuf,
    handshake_timeout: Duration,
    surfaces: HashMap<String, Surface>,
    conn: Option<WsConn>,
    last_probe_fail: Option<Instant>,
}

impl CdpBrowserDriver {
    pub fn spawn(
        workspace: Workspace,
        user_data_dir: PathBuf,
        handshake_timeout_secs: u64,
    ) -> Self {
        let (tx, rx) = mpsc::channel(32);
        let browser_name = match workspace {
            Workspace::Personal => "Chrome",
            Workspace::Work => "Brave",
        };
        let actor = CdpActor {
            workspace,
            browser_name,
            user_data_dir,
            handshake_timeout: Duration::from_secs(handshake_timeout_secs),
            surfaces: HashMap::new(),
            conn: None,
            last_probe_fail: None,
        };
        tokio::spawn(actor.run(rx));
        Self { tx }
    }

    pub async fn list_surfaces(&self) -> Vec<Surface> {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(CdpCmd::ListSurfaces { reply }).await.is_err() {
            return Vec::new();
        }
        rx.await.unwrap_or_default()
    }

    pub async fn focus(&self, target_id: &str) -> Result<ExecutionOutcome, DriverError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(CdpCmd::Focus {
                target_id: target_id.to_string(),
                reply,
            })
            .await
            .map_err(|_| DriverError::Transport("CDP actor closed".into()))?;
        rx.await
            .map_err(|_| DriverError::Transport("CDP actor dropped reply".into()))?
    }

    pub async fn open(&self, url: &str) -> Result<ExecutionOutcome, DriverError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(CdpCmd::Open {
                url: url.to_string(),
                reply,
            })
            .await
            .map_err(|_| DriverError::Transport("CDP actor closed".into()))?;
        rx.await
            .map_err(|_| DriverError::Transport("CDP actor dropped reply".into()))?
    }

    pub async fn close(&self, target_id: &str) -> Result<ExecutionOutcome, DriverError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(CdpCmd::Close {
                target_id: target_id.to_string(),
                reply,
            })
            .await
            .map_err(|_| DriverError::Transport("CDP actor closed".into()))?;
        rx.await
            .map_err(|_| DriverError::Transport("CDP actor dropped reply".into()))?
    }

    #[allow(dead_code)]
    pub async fn send_raw(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, DriverError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(CdpCmd::SendRaw {
                method: method.to_string(),
                params,
                session_id: session_id.map(ToString::to_string),
                reply,
            })
            .await
            .map_err(|_| DriverError::Transport("CDP actor closed".into()))?;
        rx.await
            .map_err(|_| DriverError::Transport("CDP actor dropped reply".into()))?
    }
}

impl CdpActor {
    async fn run(mut self, mut rx: mpsc::Receiver<CdpCmd>) {
        loop {
            if let Some(conn) = self.conn.as_mut() {
                tokio::select! {
                    cmd = rx.recv() => {
                        match cmd {
                            Some(cmd) => self.handle_cmd(cmd).await,
                            None => break,
                        }
                    }
                    msg = conn.read.next() => {
                        match msg {
                            Some(Ok(Message::Text(text))) => {
                                self.handle_ws_text(&text);
                            }
                            Some(Ok(Message::Close(_))) | None => {
                                debug!(browser = self.browser_name, "CDP WebSocket closed");
                                self.disconnect("WebSocket closed");
                            }
                            Some(Err(e)) => {
                                warn!(browser = self.browser_name, error = %e, "CDP WebSocket read error");
                                self.disconnect(&format!("WebSocket read error: {e}"));
                            }
                            Some(Ok(_)) => {}
                        }
                    }
                }
            } else {
                match rx.recv().await {
                    Some(cmd) => self.handle_cmd(cmd).await,
                    None => break,
                }
            }
        }
    }

    async fn handle_cmd(&mut self, cmd: CdpCmd) {
        match cmd {
            CdpCmd::ListSurfaces { reply } => {
                if self.conn.is_none() {
                    let in_cooldown = self
                        .last_probe_fail
                        .map(|t| t.elapsed() < Duration::from_secs(30))
                        .unwrap_or(false);
                    if !in_cooldown {
                        // Never block Tier-1 routing for 45s waiting on an un-allowed browser.
                        if self
                            .connect_with_timeout(Duration::from_millis(1500))
                            .await
                            .is_err()
                        {
                            self.last_probe_fail = Some(Instant::now());
                        } else {
                            self.last_probe_fail = None;
                        }
                    }
                }
                let list = self.surfaces.values().cloned().collect();
                let _ = reply.send(list);
            }
            CdpCmd::Focus { target_id, reply } => {
                let res = self.cmd_focus(&target_id).await;
                let _ = reply.send(res);
            }
            CdpCmd::Open { url, reply } => {
                let res = self.cmd_open(&url).await;
                let _ = reply.send(res);
            }
            CdpCmd::Close { target_id, reply } => {
                let res = self.cmd_close(&target_id).await;
                let _ = reply.send(res);
            }
            CdpCmd::SendRaw {
                method,
                params,
                session_id,
                reply,
            } => {
                let res = self
                    .call_with_reconnect(&method, params, session_id.as_deref())
                    .await;
                let _ = reply.send(res);
            }
        }
    }

    async fn cmd_focus(&mut self, raw_id: &str) -> Result<ExecutionOutcome, DriverError> {
        let target_id = strip_workspace_prefix(self.workspace, raw_id);

        self.call_with_reconnect(
            "Target.activateTarget",
            json!({ "targetId": target_id }),
            None,
        )
        .await?;

        if let Ok(win) = self
            .call_with_reconnect(
                "Browser.getWindowForTarget",
                json!({ "targetId": target_id }),
                None,
            )
            .await
        {
            if let Some(window_id) = win.get("windowId").and_then(Value::as_i64) {
                let is_minimized = win
                    .pointer("/bounds/windowState")
                    .and_then(Value::as_str)
                    == Some("minimized");
                if is_minimized {
                    let _ = self
                        .call_with_reconnect(
                            "Browser.setWindowBounds",
                            json!({
                                "windowId": window_id,
                                "bounds": { "windowState": "normal" }
                            }),
                            None,
                        )
                        .await;
                }
            }
        }

        let title_hint = self
            .surfaces
            .get(&self.prefixed_id(target_id))
            .map(|s| s.title.clone())
            .unwrap_or_default();
        best_effort_foreground(&title_hint);

        Ok(ExecutionOutcome::Done(format!(
            "focused {}",
            self.prefixed_id(target_id)
        )))
    }

    async fn cmd_open(&mut self, raw_url: &str) -> Result<ExecutionOutcome, DriverError> {
        self.ensure_connected().await?;
        let url = normalize_open_url(raw_url);

        if !is_dot_new_url(&url) {
            let existing = self
                .surfaces
                .values()
                .find(|s| s.location.starts_with(&url))
                .map(|s| s.id.clone());
            if let Some(surface_id) = existing {
                return self.cmd_focus(&surface_id).await;
            }
        }

        let created = self
            .call_with_reconnect("Target.createTarget", json!({ "url": url }), None)
            .await?;
        let target_id = created
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| DriverError::ActionFailed("Target.createTarget missing targetId".into()))?
            .to_string();

        if let Err(e) = self.cmd_focus(&target_id).await {
            debug!(browser = self.browser_name, error = %e, "post-create focus skipped");
        }
        Ok(ExecutionOutcome::Done(format!(
            "opened {}",
            self.prefixed_id(&target_id)
        )))
    }

    async fn cmd_close(&mut self, raw_id: &str) -> Result<ExecutionOutcome, DriverError> {
        let target_id = strip_workspace_prefix(self.workspace, raw_id);
        let res = self
            .call_with_reconnect("Target.closeTarget", json!({ "targetId": target_id }), None)
            .await?;

        let success = res.get("success").and_then(Value::as_bool).unwrap_or(true);
        if success {
            self.surfaces.remove(&self.prefixed_id(target_id));
            Ok(ExecutionOutcome::Done(format!(
                "closed {}",
                self.prefixed_id(target_id)
            )))
        } else {
            Err(DriverError::ActionFailed(format!(
                "Failed to close {}",
                self.prefixed_id(target_id)
            )))
        }
    }

    async fn ensure_connected(&mut self) -> Result<(), DriverError> {
        if self.conn.is_some() {
            return Ok(());
        }
        self.connect_once().await
    }

    async fn connect_once(&mut self) -> Result<(), DriverError> {
        self.connect_with_timeout(self.handshake_timeout).await
    }

    async fn connect_with_timeout(&mut self, timeout: Duration) -> Result<(), DriverError> {
        let ws_url = read_devtools_ws_url(&self.user_data_dir).map_err(|_| {
            DriverError::Unavailable(format!(
                "{} is not running or remote debugging is disabled",
                self.browser_name
            ))
        })?;

        debug!(browser = self.browser_name, url = %ws_url, "connecting to CDP");

        let connect_fut = connect_async(&ws_url);
        let (ws_stream, _) = tokio::time::timeout(timeout, connect_fut)
            .await
            .map_err(|_| {
                DriverError::Unavailable(format!(
                    "{} CDP handshake timed out after {}s",
                    self.browser_name,
                    timeout.as_secs()
                ))
            })?
            .map_err(|e| {
                DriverError::Unavailable(format!(
                    "{} is not running or remote debugging is disabled ({e})",
                    self.browser_name
                ))
            })?;

        let (write, read) = ws_stream.split();
        self.conn = Some(WsConn {
            write,
            read,
            next_id: 1,
            pending: HashMap::new(),
        });
        self.surfaces.clear();

        self.send_on_current("Target.setDiscoverTargets", json!({ "discover": true }), None)
            .await?;
        let targets = self
            .send_on_current("Target.getTargets", json!({}), None)
            .await?;

        if let Some(infos) = targets.get("targetInfos").and_then(Value::as_array) {
            for info in infos {
                self.upsert_target_info(info);
            }
        }

        Ok(())
    }

    async fn call_with_reconnect(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, DriverError> {
        if self.conn.is_none() {
            self.connect_once().await?;
        }

        match self.send_on_current(method, params.clone(), session_id).await {
            Ok(val) => Ok(val),
            Err(DriverError::Transport(_)) => {
                self.disconnect("reconnecting after transport error");
                self.connect_once().await?;
                self.send_on_current(method, params, session_id).await
            }
            Err(e) => Err(e),
        }
    }

    async fn send_on_current(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, DriverError> {
        let conn = self
            .conn
            .as_mut()
            .ok_or_else(|| DriverError::Transport("not connected".into()))?;

        let id = conn.next_id;
        conn.next_id += 1;

        let mut payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            payload["sessionId"] = Value::String(sid.to_string());
        }

        let (tx, mut rx) = oneshot::channel();
        conn.pending.insert(id, tx);

        if let Err(e) = conn.write.send(Message::Text(payload.to_string().into())).await {
            if let Some(conn) = self.conn.as_mut() {
                conn.pending.remove(&id);
            }
            return Err(DriverError::Transport(format!("WebSocket send error: {e}")));
        }

        // Pump WebSocket reads until our `id` resolves, handling interleaved events cleanly.
        loop {
            if let Ok(res) = rx.try_recv() {
                return res;
            }

            let next_msg = {
                let conn = self
                    .conn
                    .as_mut()
                    .ok_or_else(|| DriverError::Transport("connection lost".into()))?;
                tokio::time::timeout(Duration::from_secs(10), conn.read.next()).await
            };

            match next_msg {
                Ok(Some(Ok(Message::Text(text)))) => {
                    self.handle_ws_text(&text);
                }
                Ok(Some(Ok(Message::Close(_)))) | Ok(None) => {
                    self.disconnect("WebSocket closed during request");
                    return Err(DriverError::Transport("WebSocket closed".into()));
                }
                Ok(Some(Err(e))) => {
                    self.disconnect("WebSocket error during request");
                    return Err(DriverError::Transport(format!("WebSocket read error: {e}")));
                }
                Ok(Some(Ok(_))) => {}
                Err(_) => {
                    if let Some(conn) = self.conn.as_mut() {
                        conn.pending.remove(&id);
                    }
                    return Err(DriverError::ActionFailed(format!(
                        "CDP call timed out: {method}"
                    )));
                }
            }
        }
    }

    fn handle_ws_text(&mut self, text: &str) {
        let Ok(val) = serde_json::from_str::<Value>(text) else {
            return;
        };

        if let Some(id) = val.get("id").and_then(Value::as_u64) {
            let sender = self.conn.as_mut().and_then(|c| c.pending.remove(&id));
            if let Some(tx) = sender {
                if let Some(err) = val.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown CDP error");
                    let _ = tx.send(Err(DriverError::ActionFailed(msg.to_string())));
                } else {
                    let res = val.get("result").cloned().unwrap_or(Value::Null);
                    let _ = tx.send(Ok(res));
                }
            }
            return;
        }

        let Some(method) = val.get("method").and_then(Value::as_str) else {
            return;
        };
        let params = val.get("params").unwrap_or(&Value::Null);

        match method {
            "Target.targetCreated" | "Target.targetInfoChanged" => {
                if let Some(info) = params.get("targetInfo") {
                    self.upsert_target_info(info);
                }
            }
            "Target.targetDestroyed" => {
                if let Some(tid) = params.get("targetId").and_then(Value::as_str) {
                    self.surfaces.remove(&self.prefixed_id(tid));
                }
            }
            _ => {}
        }
    }

    fn upsert_target_info(&mut self, info: &Value) {
        let target_type = info.get("type").and_then(Value::as_str).unwrap_or("");
        if target_type != "page" {
            return;
        }
        let Some(target_id) = info.get("targetId").and_then(Value::as_str) else {
            return;
        };
        let title = info
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let location = info
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let attached = info
            .get("attached")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let id = self.prefixed_id(target_id);
        self.surfaces.insert(
            id.clone(),
            Surface {
                id,
                workspace: self.workspace,
                title,
                location,
                active: attached,
            },
        );
    }

    fn prefixed_id(&self, target_id: &str) -> String {
        format!("{}:{target_id}", workspace_prefix(self.workspace))
    }

    fn disconnect(&mut self, reason: &str) {
        if let Some(mut conn) = self.conn.take() {
            for (_, tx) in conn.pending.drain() {
                let _ = tx.send(Err(DriverError::Transport(reason.to_string())));
            }
        }
        self.surfaces.clear();
    }
}

pub fn workspace_prefix(workspace: Workspace) -> &'static str {
    match workspace {
        Workspace::Personal => "personal",
        Workspace::Work => "work",
    }
}

pub fn parse_surface_workspace(surface_id: &str) -> Option<(Workspace, &str)> {
    if let Some(rest) = surface_id.strip_prefix("personal:") {
        Some((Workspace::Personal, rest))
    } else if let Some(rest) = surface_id.strip_prefix("work:") {
        Some((Workspace::Work, rest))
    } else {
        None
    }
}

fn strip_workspace_prefix<'a>(workspace: Workspace, raw_id: &'a str) -> &'a str {
    let prefix = match workspace {
        Workspace::Personal => "personal:",
        Workspace::Work => "work:",
    };
    raw_id.strip_prefix(prefix).unwrap_or(raw_id)
}

pub fn read_devtools_ws_url(user_data_dir: &Path) -> Result<String, DriverError> {
    let port_file = user_data_dir.join("DevToolsActivePort");
    let raw = std::fs::read_to_string(&port_file)
        .map_err(|e| DriverError::Unavailable(format!("cannot read {}: {e}", port_file.display())))?;
    parse_devtools_active_port(&raw)
}

pub fn parse_devtools_active_port(raw: &str) -> Result<String, DriverError> {
    let mut lines = raw.lines().map(str::trim).filter(|l| !l.is_empty());
    let port: u16 = lines
        .next()
        .ok_or_else(|| DriverError::Unavailable("empty DevToolsActivePort".into()))?
        .parse()
        .map_err(|_| DriverError::Unavailable("invalid port in DevToolsActivePort".into()))?;
    let path = lines
        .next()
        .ok_or_else(|| DriverError::Unavailable("missing WS path in DevToolsActivePort".into()))?;
    Ok(format!("ws://127.0.0.1:{port}{path}"))
}

fn normalize_open_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains("://") || trimmed.starts_with("about:") {
        return trimmed.to_string();
    }
    if trimmed.contains('.') && !trimmed.contains(' ') {
        return format!("https://{trimmed}");
    }
    let encoded: String = trimmed
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("https://www.google.com/search?q={encoded}")
}

fn is_dot_new_url(url: &str) -> bool {
    let trimmed = url.trim_end_matches('/');
    trimmed.ends_with(".new")
}

fn best_effort_foreground(title_hint: &str) {
    struct SearchCtx<'a> {
        hint: &'a str,
        found: Option<HWND>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut cls = [0u16; 64];
        let cls_len = GetClassNameW(hwnd, &mut cls);
        let cls_name = String::from_utf16_lossy(&cls[..cls_len as usize]);
        if cls_name != "Chrome_WidgetWin_1" {
            return BOOL(1);
        }

        let ctx = &mut *(lparam.0 as *mut SearchCtx<'_>);
        if ctx.hint.is_empty() {
            ctx.found = Some(hwnd);
            return BOOL(0);
        }

        let mut title = [0u16; 256];
        let title_len = GetWindowTextW(hwnd, &mut title);
        let title_str = String::from_utf16_lossy(&title[..title_len as usize]);
        if title_str.contains(ctx.hint) {
            ctx.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut ctx = SearchCtx {
        hint: title_hint,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut SearchCtx<'_> as isize));
        if let Some(hwnd) = ctx.found {
            let ok = SetForegroundWindow(hwnd).as_bool();
            if !ok {
                debug!(title_hint, "SetForegroundWindow returned false (Windows focus policy)");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_devtools_active_port_file() {
        let content = "9222\n/devtools/browser/abc-123\n";
        let url = parse_devtools_active_port(content).unwrap();
        assert_eq!(url, "ws://127.0.0.1:9222/devtools/browser/abc-123");
    }

    #[test]
    fn detects_dot_new_urls() {
        assert!(is_dot_new_url("https://docs.new"));
        assert!(is_dot_new_url("https://cal.new/"));
        assert!(!is_dot_new_url("https://mail.google.com"));
    }
}
