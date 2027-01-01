use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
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
    connecting: Arc<AtomicBool>,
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
        reuse_domain: Option<String>,
        reply: oneshot::Sender<Result<(String, ExecutionOutcome), DriverError>>,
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

struct PendingCall {
    session_id: Option<String>,
    tx: oneshot::Sender<Result<Value, DriverError>>,
}

struct WsConn {
    write: SplitSink<WsStream, Message>,
    read: SplitStream<WsStream>,
    next_id: u64,
    pending: HashMap<u64, PendingCall>,
}

struct CdpActor {
    connecting: Arc<AtomicBool>,
    workspace: Workspace,
    browser_name: String,
    profile: Option<String>,
    user_data_dir: PathBuf,
    handshake_timeout: Duration,
    surfaces: HashMap<String, Surface>,
    attached_sessions: HashMap<String, String>,
    conn: Option<WsConn>,
    last_probe_fail: Option<Instant>,
}

impl CdpBrowserDriver {
    pub fn offline() -> Self {
        Self {
            tx: mpsc::channel(1).0,
            connecting: Arc::new(AtomicBool::new(false)),
        }
    }
    pub fn spawn(
        workspace: Workspace,
        user_data_dir: PathBuf,
        handshake_timeout_secs: u64,
        profile: Option<String>,
    ) -> Self {
        let (tx, rx) = mpsc::channel(32);
        let browser_name = workspace.name().to_owned();
        let connecting = Arc::new(AtomicBool::new(false));
        let actor = CdpActor {
            connecting: connecting.clone(),
            workspace,
            browser_name,
            profile,
            user_data_dir,
            handshake_timeout: Duration::from_secs(handshake_timeout_secs),
            surfaces: HashMap::new(),
            attached_sessions: HashMap::new(),
            conn: None,
            last_probe_fail: None,
        };
        tokio::spawn(actor.run(rx));
        Self { tx, connecting }
    }

    pub fn connecting(&self) -> bool {
        self.connecting.load(Ordering::Relaxed)
    }

    pub async fn list_surfaces(&self) -> Vec<Surface> {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(CdpCmd::ListSurfaces { reply }).await.is_err() {
            return Vec::new();
        }
        // Bound discovery latency without dropping an in-progress permission prompt.
        match tokio::time::timeout(Duration::from_millis(1500), rx).await {
            Ok(Ok(tabs)) => tabs,
            _ => {
                warn!(
                    connecting = self.connecting(),
                    "tab discovery did not answer within 1500 ms"
                );
                Vec::new()
            }
        }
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

    pub async fn open_or_navigate(
        &self,
        url: &str,
        reuse_domain: Option<&str>,
    ) -> Result<(String, ExecutionOutcome), DriverError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(CdpCmd::Open {
                url: url.to_string(),
                reuse_domain: reuse_domain.map(ToString::to_string),
                reply,
            })
            .await
            .map_err(|_| DriverError::Transport("CDP actor closed".into()))?;
        rx.await
            .map_err(|_| DriverError::Transport("CDP actor dropped reply".into()))?
    }

    pub async fn attach_session(&self, raw_target_id: &str) -> Result<String, DriverError> {
        let attach_res = self
            .send_raw(
                "Target.attachToTarget",
                json!({ "targetId": raw_target_id, "flatten": true }),
                None,
            )
            .await?;

        attach_res
            .get("sessionId")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .ok_or_else(|| {
                DriverError::ActionFailed("Target.attachToTarget missing sessionId".into())
            })
    }

    pub async fn detach_session(&self, session_id: &str) {
        let _ = self
            .send_raw(
                "Target.detachFromTarget",
                json!({ "sessionId": session_id }),
                None,
            )
            .await;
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
        if let Some(profile) = &self.profile {
            if !profile_matches(&self.user_data_dir, profile) {
                let err = DriverError::Unavailable(format!(
                    "Cannot isolate {profile}. Use a dedicated Chromium user data directory."
                ));
                self.disconnect("profile unavailable");
                match cmd {
                    CdpCmd::ListSurfaces { reply } => {
                        let _ = reply.send(vec![]);
                    }
                    CdpCmd::Focus { reply, .. } | CdpCmd::Close { reply, .. } => {
                        let _ = reply.send(Err(err));
                    }
                    CdpCmd::Open { reply, .. } => {
                        let _ = reply.send(Err(err));
                    }
                    CdpCmd::SendRaw { reply, .. } => {
                        let _ = reply.send(Err(err));
                    }
                }
                return;
            }
        }
        match cmd {
            CdpCmd::ListSurfaces { reply } => {
                if self.conn.is_none() {
                    let in_cooldown = self
                        .last_probe_fail
                        .map(|t| t.elapsed() < Duration::from_secs(30))
                        .unwrap_or(false);
                    if !in_cooldown {
                        if self.connect_once().await.is_err() {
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
                if reply.is_closed() {
                    return;
                }
                if let Err(error) = self.ensure_connected().await {
                    let _ = reply.send(Err(error));
                    return;
                }
                if reply.is_closed() {
                    return;
                }
                let res = self.cmd_focus(&target_id).await;
                let _ = reply.send(res);
            }
            CdpCmd::Open {
                url,
                reuse_domain,
                reply,
            } => {
                if reply.is_closed() {
                    return;
                }
                // The browser actor owns approval, even when a command times out.
                // Keep the approved socket, but never run an expired navigation.
                if let Err(error) = self.ensure_connected().await {
                    let _ = reply.send(Err(error));
                    return;
                }
                if reply.is_closed() {
                    return;
                }
                let res = self.cmd_open(&url, reuse_domain.as_deref()).await;
                let _ = reply.send(res);
            }
            CdpCmd::Close { target_id, reply } => {
                if reply.is_closed() {
                    return;
                }
                if let Err(error) = self.ensure_connected().await {
                    let _ = reply.send(Err(error));
                    return;
                }
                if reply.is_closed() {
                    return;
                }
                let res = self.cmd_close(&target_id).await;
                let _ = reply.send(res);
            }
            CdpCmd::SendRaw {
                method,
                params,
                session_id,
                reply,
            } => {
                if reply.is_closed() {
                    return;
                }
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
                let is_minimized =
                    win.pointer("/bounds/windowState").and_then(Value::as_str) == Some("minimized");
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

        let active_prefixed = self.prefixed_id(target_id);
        for (id, surface) in &mut self.surfaces {
            surface.active = *id == active_prefixed;
        }

        let title_hint = self
            .surfaces
            .get(&active_prefixed)
            .map(|s| s.title.clone())
            .unwrap_or_default();
        best_effort_foreground(self.workspace, &title_hint);

        Ok(ExecutionOutcome::Done(format!("focused {active_prefixed}")))
    }

    async fn cmd_open(
        &mut self,
        raw_url: &str,
        reuse_domain: Option<&str>,
    ) -> Result<(String, ExecutionOutcome), DriverError> {
        let url = normalize_open_url(raw_url);

        if let Some(domain) = reuse_domain {
            let existing = self
                .surfaces
                .values()
                .filter(|s| {
                    reqwest::Url::parse(&s.location)
                        .is_ok_and(|u| u.scheme() == "https" && u.host_str() == Some(domain))
                })
                .max_by_key(|s| (s.location == url, s.active))
                .map(|s| (s.id.clone(), s.location.clone()));
            if let Some((surface_id, current_loc)) = existing {
                let raw_tid = strip_workspace_prefix(self.workspace, &surface_id).to_string();
                if current_loc != url {
                    let attach_res = self
                        .call_with_reconnect(
                            "Target.attachToTarget",
                            json!({ "targetId": raw_tid, "flatten": true }),
                            None,
                        )
                        .await?;
                    if let Some(sid) = attach_res.get("sessionId").and_then(Value::as_str) {
                        let nav_res = self
                            .call_with_reconnect("Page.navigate", json!({ "url": url }), Some(sid))
                            .await;
                        let _ = self
                            .call_with_reconnect(
                                "Target.detachFromTarget",
                                json!({ "sessionId": sid }),
                                None,
                            )
                            .await;
                        if let Some(reason) = nav_res?.get("errorText").and_then(Value::as_str) {
                            return Err(DriverError::ActionFailed(format!(
                                "navigation failed: {reason}"
                            )));
                        }
                    }
                }
                let outcome = self.cmd_focus(&surface_id).await?;
                return Ok((surface_id, outcome));
            }
        }

        if !is_dot_new_url(&url) {
            let existing = self
                .surfaces
                .values()
                .find(|s| matches_destination(&url, &s.location))
                .map(|s| s.id.clone());
            if let Some(surface_id) = existing {
                let outcome = self.cmd_focus(&surface_id).await?;
                return Ok((surface_id, outcome));
            }
        }

        let created = self
            .call_with_reconnect("Target.createTarget", json!({ "url": url }), None)
            .await?;
        let target_id = created
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                DriverError::ActionFailed("Target.createTarget missing targetId".into())
            })?
            .to_string();

        if let Err(e) = self.cmd_focus(&target_id).await {
            debug!(browser = self.browser_name, error = %e, "post-create focus skipped");
        }
        let prefixed = self.prefixed_id(&target_id);
        Ok((
            prefixed.clone(),
            ExecutionOutcome::Done(format!("opened {prefixed}")),
        ))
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
        self.connecting.store(true, Ordering::Relaxed);
        let result = self.connect_with_timeout(self.handshake_timeout).await;
        self.connecting.store(false, Ordering::Relaxed);
        if result.is_err() {
            self.disconnect("browser connection failed during setup");
        } else {
            self.last_probe_fail = None;
            tracing::info!(browser = self.browser_name, "browser connection ready");
        }
        result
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
        self.attached_sessions.clear();

        self.send_on_current(
            "Target.setDiscoverTargets",
            json!({ "discover": true }),
            None,
        )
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
        if let Some(sid) = session_id {
            if self.conn.is_none() {
                return Err(DriverError::SessionDetached(format!(
                    "connection closed before {method} on session {sid}"
                )));
            }
            return match self.send_on_current(method, params, Some(sid)).await {
                Ok(val) => Ok(val),
                Err(DriverError::Transport(reason)) => {
                    self.disconnect(&format!("transport lost during session call: {reason}"));
                    Err(DriverError::SessionDetached(format!(
                        "session {sid} lost on disconnect: {reason}"
                    )))
                }
                Err(e) => Err(e),
            };
        }

        if self.conn.is_none() {
            self.connect_once().await?;
        }

        match self.send_on_current(method, params.clone(), None).await {
            Ok(val) => Ok(val),
            Err(DriverError::Transport(_)) if is_idempotent_browser_call(method) => {
                self.disconnect("reconnecting after transport error");
                self.connect_once().await?;
                self.send_on_current(method, params, None).await
            }
            Err(DriverError::Transport(reason)) => {
                self.disconnect(&format!(
                    "transport error on non-idempotent {method}: {reason}"
                ));
                Err(DriverError::Transport(reason))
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
        conn.pending.insert(
            id,
            PendingCall {
                session_id: session_id.map(ToString::to_string),
                tx,
            },
        );

        let attach_target_id = if method == "Target.attachToTarget" {
            params
                .get("targetId")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        } else {
            None
        };
        let detach_session_id = if method == "Target.detachFromTarget" {
            params
                .get("sessionId")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        } else {
            None
        };

        if let Err(e) = conn
            .write
            .send(Message::Text(payload.to_string().into()))
            .await
        {
            if let Some(conn) = self.conn.as_mut() {
                conn.pending.remove(&id);
            }
            return Err(DriverError::Transport(format!("WebSocket send error: {e}")));
        }

        // Background target events must not reset the timeout of a stalled
        // request and keep every later tab lookup waiting behind it.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        // Pump WebSocket reads until our `id` resolves, handling interleaved events cleanly.
        loop {
            if let Ok(res) = rx.try_recv() {
                if let Ok(val) = &res {
                    if let Some(tid) = attach_target_id.as_deref() {
                        if let Some(sid) = val.get("sessionId").and_then(Value::as_str) {
                            self.attached_sessions
                                .insert(sid.to_string(), tid.to_string());
                        }
                    }
                    if let Some(sid) = detach_session_id.as_deref() {
                        self.attached_sessions.remove(sid);
                    }
                }
                return res;
            }

            let next_msg = {
                let conn = self
                    .conn
                    .as_mut()
                    .ok_or_else(|| DriverError::Transport("connection lost".into()))?;
                tokio::time::timeout_at(deadline, conn.read.next()).await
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
                    warn!(browser = self.browser_name, method, "CDP call timed out");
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
            let pending = self.conn.as_mut().and_then(|c| c.pending.remove(&id));
            if let Some(call) = pending {
                if let Some(err) = val.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown CDP error");
                    let _ = call
                        .tx
                        .send(Err(DriverError::ActionFailed(msg.to_string())));
                } else {
                    let res = val.get("result").cloned().unwrap_or(Value::Null);
                    let _ = call.tx.send(Ok(res));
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
                    self.fail_sessions_for_target(tid, "target destroyed");
                }
            }
            "Target.detachedFromTarget" => {
                if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
                    self.fail_session(sid, "Target.detachedFromTarget");
                }
            }
            "Target.targetCrashed" => {
                if let Some(tid) = params.get("targetId").and_then(Value::as_str) {
                    self.fail_sessions_for_target(tid, "Target.targetCrashed");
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
        let active = self.surfaces.get(&id).map(|s| s.active).unwrap_or(attached);
        self.surfaces.insert(
            id.clone(),
            Surface {
                id,
                workspace: self.workspace,
                title,
                location,
                active,
            },
        );
    }

    fn prefixed_id(&self, target_id: &str) -> String {
        format!("{}:{target_id}", self.workspace.name())
    }

    fn fail_session(&mut self, session_id: &str, reason: &str) {
        self.attached_sessions.remove(session_id);
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        let matching_ids: Vec<u64> = conn
            .pending
            .iter()
            .filter_map(|(id, call)| {
                (call.session_id.as_deref() == Some(session_id)).then_some(*id)
            })
            .collect();
        for id in matching_ids {
            if let Some(call) = conn.pending.remove(&id) {
                let _ = call.tx.send(Err(DriverError::SessionDetached(format!(
                    "{reason} (sessionId={session_id})"
                ))));
            }
        }
    }

    fn fail_sessions_for_target(&mut self, target_id: &str, reason: &str) {
        let sids: Vec<String> = self
            .attached_sessions
            .iter()
            .filter_map(|(sid, tid)| (tid == target_id).then_some(sid.clone()))
            .collect();
        for sid in sids {
            self.fail_session(&sid, reason);
        }
    }

    fn disconnect(&mut self, reason: &str) {
        if let Some(mut conn) = self.conn.take() {
            for (_, call) in conn.pending.drain() {
                let err = if let Some(sid) = call.session_id {
                    DriverError::SessionDetached(format!("{reason} (sessionId={sid})"))
                } else {
                    DriverError::Transport(reason.to_string())
                };
                let _ = call.tx.send(Err(err));
            }
        }
        self.attached_sessions.clear();
        self.surfaces.clear();
    }
}

fn is_idempotent_browser_call(method: &str) -> bool {
    matches!(
        method,
        "Target.setDiscoverTargets"
            | "Target.getTargets"
            | "Target.activateTarget"
            | "Browser.getWindowForTarget"
            | "Browser.setWindowBounds"
    )
}

fn strip_workspace_prefix(workspace: Workspace, id: &str) -> &str {
    id.strip_prefix(workspace.name())
        .and_then(|s| s.strip_prefix(':'))
        .unwrap_or(id)
}

// A debugging socket belongs to a user-data root. Its port alone cannot
// distinguish sibling profiles. Refuse ambiguous roots for pinned accounts.
pub(crate) fn profile_matches(root: &Path, name: &str) -> bool {
    std::fs::read(root.join("Local State"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .is_some_and(|v| single_profile(&v, name) && root.join(name).is_dir())
}
fn single_profile(state: &Value, name: &str) -> bool {
    state
        .pointer("/profile/info_cache")
        .and_then(Value::as_object)
        .is_some_and(|profiles| profiles.len() == 1 && profiles.contains_key(name))
}
pub fn read_devtools_ws_url(user_data_dir: &Path) -> Result<String, DriverError> {
    let port_file = user_data_dir.join("DevToolsActivePort");
    let raw = std::fs::read_to_string(&port_file).map_err(|e| {
        DriverError::Unavailable(format!("cannot read {}: {e}", port_file.display()))
    })?;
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
    if port == 0 || !path.starts_with("/devtools/browser/") {
        return Err(DriverError::Unavailable("invalid browser endpoint".into()));
    }
    Ok(format!("ws://127.0.0.1:{port}{path}"))
}

// A homepage shortcut may focus a child page. A specific destination must
// not accidentally focus a different resource (e.g. /issues/42 for /issues).
pub(super) fn matches_destination(target: &str, current: &str) -> bool {
    current == target
        || (current
            .strip_prefix(target)
            .is_some_and(|suffix| suffix.starts_with(['/', '?', '#']))
            && reqwest::Url::parse(target).is_ok_and(|url| {
                url.path() == "/" && url.query().is_none() && url.fragment().is_none()
            }))
}

pub(super) fn normalize_open_url(raw: &str) -> String {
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

pub(super) fn is_dot_new_url(url: &str) -> bool {
    let trimmed = url.trim_end_matches('/');
    trimmed.ends_with(".new")
}

fn best_effort_foreground(workspace: Workspace, title_hint: &str) {
    struct SearchCtx<'a> {
        workspace: Workspace,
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
        // Chrome, Brave and Electron all use the same Win32 window class.
        if !crate::input::foreground::Foreground::capture(hwnd.0)
            .is_some_and(|window| window.workspace == ctx.workspace)
        {
            return BOOL(1);
        }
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
        workspace,
        hint: title_hint,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut ctx as *mut SearchCtx<'_> as isize),
        );
        if let Some(hwnd) = ctx.found {
            let ok = SetForegroundWindow(hwnd).as_bool();
            if !ok {
                debug!(
                    title_hint,
                    "SetForegroundWindow returned false (Windows focus policy)"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn specific_routes_do_not_match_child_pages() {
        assert!(super::matches_destination(
            "https://github.com",
            "https://github.com/a/b"
        ));
        assert!(!super::matches_destination(
            "https://github.com/a/b/issues",
            "https://github.com/a/b/issues/42"
        ));
        assert!(!super::matches_destination(
            "https://github.com/a/b/issues",
            "https://github.com/a/b/issues?q=test"
        ));
    }
    use super::*;

    #[test]
    fn rejects_ambiguous_profiles() {
        let mut state = json!({"profile":{"info_cache":{"Default":{}}}});
        assert!(single_profile(&state, "Default"));
        assert!(!single_profile(&state, "Profile 1"));
        state["profile"]["info_cache"]["Profile 1"] = json!({});
        assert!(!single_profile(&state, "Default"));
    }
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

    #[test]
    fn idempotent_retry_excludes_mutating_target_calls() {
        assert!(is_idempotent_browser_call("Target.activateTarget"));
        assert!(is_idempotent_browser_call("Target.getTargets"));
        assert!(!is_idempotent_browser_call("Target.closeTarget"));
        assert!(!is_idempotent_browser_call("Target.createTarget"));
    }
}

// Local actor fixture keeps WebSocket, Chrome startup and user profiles out of the sample.
#[cfg(test)]
#[tokio::test]
#[ignore = "manual timing"]
async fn cdp_dispatch_latency() {
    use crate::drivers::{Browser, DriverRegistry, MockDriver, RefMap};
    use crate::types::Step;
    let (tx, mut rx) = mpsc::channel(4);
    let mut drivers = DriverRegistry::new_mock(MockDriver::default());
    drivers.mock = None;
    drivers.browsers.insert(
        Workspace::Personal,
        Browser::Cdp(CdpBrowserDriver {
            tx,
            connecting: Arc::new(AtomicBool::new(false)),
        }),
    );
    let actor = tokio::spawn(async move {
        while let Some(cmd) = rx.recv().await {
            let CdpCmd::Focus { target_id, reply } = cmd else {
                panic!("wrong command")
            };
            assert_eq!(target_id, "personal:fixture");
            reply
                .send(Ok(ExecutionOutcome::Done(String::new())))
                .unwrap();
        }
    });
    let step = Step::Focus {
        surface_id: "personal:fixture".into(),
    };
    let mut refs = RefMap::default();
    let mut samples = Vec::with_capacity(20000);
    for n in 0..21000 {
        let started = Instant::now();
        let (id, _) = drivers.execute_step(&step, None, &mut refs).await.unwrap();
        let elapsed = started.elapsed();
        assert_eq!(id.as_deref(), Some("personal:fixture"));
        if n >= 1000 {
            samples.push(elapsed)
        }
    }
    samples.sort_unstable();
    println!(
        "CDP focus fixture p50 {:?}, p95 {:?}",
        samples[9999], samples[18999]
    );
    drop(drivers);
    actor.await.unwrap();
}
