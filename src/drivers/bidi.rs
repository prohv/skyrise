//! Firefox Remote Agent. Serialize requests per profile. Dropping an interrupted
//! exchange closes its socket. Never replay a potentially dispatched operation.
use super::{
    browser::parse_surface_workspace,
    cdp::{is_dot_new_url, matches_destination, normalize_open_url},
};
use crate::{
    error::DriverError as Error,
    types::{ExecutionOutcome, Surface, Workspace},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{net::TcpStream, sync::Mutex};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Result<T> = std::result::Result<T, Error>;
#[derive(Clone)]
pub struct Bidi {
    ws: Workspace,
    port: u16,
    profile: Option<String>,
    socket: Arc<Mutex<Option<Socket>>>,
    handles: Arc<Mutex<std::collections::HashMap<i64, (String, String)>>>,
    next: Arc<std::sync::atomic::AtomicI64>,
}
fn transport(e: impl std::fmt::Display) -> Error {
    Error::Transport(e.to_string())
}
fn string(v: &Value) -> Result<&str> {
    v.as_str().ok_or_else(|| transport("invalid BiDi response"))
}

async fn exchange(socket: &mut Socket, method: &str, params: Value) -> Result<Value> {
    socket
        .send(Message::Text(
            json!({"id":1,"method":method,"params":params})
                .to_string()
                .into(),
        ))
        .await
        .map_err(transport)?;
    while let Some(frame) = socket.next().await {
        if let Message::Text(text) = frame.map_err(transport)? {
            let mut reply: Value = serde_json::from_str(&text).map_err(transport)?;
            if reply["type"] == "event" {
                continue;
            }
            if reply["id"] != 1 {
                return Err(transport("unexpected BiDi response id"));
            }
            if reply["type"] == "error" {
                return Err(Error::ActionFailed(format!("{method}: {}", reply["error"])));
            }
            return Ok(reply["result"].take());
        }
    }
    Err(transport("Firefox disconnected"))
}

impl Bidi {
    pub fn new(ws: Workspace, port: u16, profile: Option<String>) -> Self {
        Self {
            ws,
            port,
            profile,
            socket: Default::default(),
            handles: Default::default(),
            next: Default::default(),
        }
    }
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let mut slot = self.socket.lock().await;
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut socket = match slot.take() {
                Some(socket) => socket,
                None => {
                    let (mut socket, _) =
                        connect_async(format!("ws://127.0.0.1:{}/session", self.port))
                            .await
                            .map_err(transport)?;
                    let hello =
                        exchange(&mut socket, "session.new", json!({"capabilities":{}})).await?;
                    if let Some(expected) = &self.profile {
                        let actual = string(&hello["capabilities"]["moz:profile"])?;
                        if !same_profile(expected, actual) {
                            return Err(Error::Unavailable("Firefox profile mismatch".into()));
                        }
                    }
                    socket
                }
            };
            let reply = exchange(&mut socket, method, params).await;
            if !matches!(reply, Err(Error::Transport(_))) {
                *slot = Some(socket)
            }
            reply
        })
        .await
        .map_err(|_| transport("BiDi timeout"))?
    }
    pub(super) async fn disconnect(&self) {
        if let Some(mut socket) = self.socket.lock().await.take() {
            let _ = socket.close(None).await;
        }
    }
    fn target<'a>(&self, id: &'a str) -> Result<&'a str> {
        parse_surface_workspace(id)
            .filter(|(w, _)| *w == self.ws)
            .map(|(_, id)| id)
            .ok_or_else(|| Error::NotFound("wrong browser".into()))
    }
    pub(super) async fn tabs(&self) -> Result<Vec<Surface>> {
        let tree = self
            .call("browsingContext.getTree", json!({"maxDepth":0}))
            .await?;
        let mut tabs = vec![];
        for t in tree["contexts"]
            .as_array()
            .ok_or_else(|| transport("missing contexts"))?
        {
            if t["userContext"] != "default" && !t["userContext"].is_null() {
                continue;
            }
            let id = string(&t["context"])?;
            let location = string(&t["url"])?.to_owned();
            let meta = if location.starts_with("https://") || location.starts_with("http://") {
                self.script(id,"Runtime.evaluate",json!({"expression":"[document.title,document.hasFocus()]","returnByValue":true})).await.unwrap_or_default()
            } else {
                Value::Null
            };
            let info = &meta["result"]["value"];
            tabs.push(Surface {
                id: format!("{}:{id}", self.ws.name()),
                workspace: self.ws,
                title: info[0].as_str().unwrap_or("").into(),
                location,
                active: info[1] == true,
            });
        }
        Ok(tabs)
    }
    pub async fn list_surfaces(&self) -> Vec<Surface> {
        self.tabs().await.unwrap_or_else(|e| {
            tracing::debug!(error=%e,"BiDi discovery failed");
            vec![]
        })
    }
    pub async fn focus(&self, id: &str) -> Result<ExecutionOutcome> {
        self.call(
            "browsingContext.activate",
            json!({"context":self.target(id)?}),
        )
        .await?;
        Ok(ExecutionOutcome::Done(format!("focused {id}")))
    }
    pub async fn close(&self, id: &str) -> Result<ExecutionOutcome> {
        self.call(
            "browsingContext.close",
            json!({"context":self.target(id)?,"promptUnload":true}),
        )
        .await?;
        Ok(ExecutionOutcome::Done(format!("closed {id}")))
    }
    pub async fn open_or_navigate(
        &self,
        url: &str,
        reuse: Option<&str>,
    ) -> Result<(String, ExecutionOutcome)> {
        let url = normalize_open_url(url);
        let tabs = self.tabs().await?;
        let existing = tabs.iter().find(|t| match reuse {
            Some(host) => reqwest::Url::parse(&t.location)
                .is_ok_and(|u| u.scheme() == "https" && u.host_str() == Some(host)),
            None => !is_dot_new_url(&url) && matches_destination(&url, &t.location),
        });
        let id = if let Some(tab) = existing {
            tab.id.clone()
        } else {
            let created = self
                .call(
                    "browsingContext.create",
                    json!({"type":"tab","userContext":"default"}),
                )
                .await?;
            format!("{}:{}", self.ws.name(), string(&created["context"])?)
        };
        if existing.is_none_or(|t| reuse.is_some() && t.location != url) {
            self.call(
                "browsingContext.navigate",
                json!({"context":self.target(&id)?,"url":url,"wait":"none"}),
            )
            .await?;
        }
        let outcome = self.focus(&id).await?;
        Ok((id, outcome))
    }
    pub async fn attach_session(&self, id: &str) -> Result<String> {
        Ok(format!("{}:{id}", self.serial()))
    }
    fn serial(&self) -> i64 {
        self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
    fn context(session: &str) -> Result<&str> {
        session
            .split_once(':')
            .map(|(_, id)| id)
            .ok_or(Error::StaleLayout)
    }
    pub async fn detach_session(&self, session: &str) {
        let Ok(id) = Self::context(session) else {
            return;
        };
        let mut released = vec![];
        self.handles.lock().await.retain(|_, (owner, handle)| {
            if owner == session {
                released.push(handle.clone());
                false
            } else {
                true
            }
        });
        if !released.is_empty() {
            let _ = self
                .call(
                    "script.disown",
                    json!({"target":{"context":id},"handles":released}),
                )
                .await;
        }
    }
    async fn node(&self, session: &str, key: i64) -> Result<String> {
        let id = Self::context(session)?;
        self.handles
            .lock()
            .await
            .get(&key)
            .filter(|(s, _)| Self::context(s).ok() == Some(id))
            .map(|(_, h)| h.clone())
            .ok_or(Error::StaleLayout)
    }
    pub async fn click(&self, session: &str, key: i64, x: i64, y: i64) -> Result<()> {
        let id = Self::context(session)?;
        let object = self.node(session, key).await?;
        let check=self.script(id,"Runtime.callFunctionOn",json!({"objectId":object,"returnByValue":true,
            "functionDeclaration":"function(x,y){return this.isConnected && document.hasFocus() && this.contains(document.elementFromPoint(x,y))}",
            "arguments":[{"value":x},{"value":y}]})).await?;
        if check["result"]["value"] != true {
            return Err(Error::StaleLayout);
        }
        self.call("input.performActions",json!({"context":id,"actions":[{"id":"mouse","type":"pointer","parameters":{"pointerType":"mouse"},"actions":[
        {"type":"pointerMove","x":x,"y":y,"duration":0},{"type":"pointerDown","button":0},{"type":"pointerUp","button":0}]}]}))
        .await.map_err(|_|Error::Unverified("BiDi click may have been dispatched".into()))?;
        Ok(())
    }
    async fn script(&self, id: &str, method: &str, p: Value) -> Result<Value> {
        let by_value = p["returnByValue"] == true;
        let mut params = json!({"target":{"context":id},"awaitPromise":p["awaitPromise"]==true,"resultOwnership":if by_value{"none"}else{"root"},"userActivation":p["userGesture"]==true});
        if !p["contextId"].is_null() || !p["executionContextId"].is_null() {
            params["target"]["sandbox"] = json!("skyrise-visual")
        }
        let op = if method == "Runtime.evaluate" {
            params["expression"] = p["expression"].clone();
            "script.evaluate"
        } else {
            params["functionDeclaration"] = p["functionDeclaration"].clone();
            if let Some(handle) = p["objectId"].as_str() {
                params["this"] = json!({"handle":handle})
            }
            params["arguments"] = Value::Array(
                p["arguments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|v| local(&v["value"]))
                    .collect(),
            );
            "script.callFunction"
        };
        let response = self.call(op, params).await?;
        if response["type"] != "success" {
            return Err(Error::ActionFailed("Firefox script failed".into()));
        }
        let r = &response["result"];
        Ok(json!({"result":{"value":remote(r),"objectId":r["handle"]}}))
    }
    pub async fn send_raw(&self, method: &str, p: Value, session: Option<&str>) -> Result<Value> {
        let id = match session {
            Some(s) => Self::context(s)?,
            None => string(&p["targetId"])?,
        }
        .to_owned();
        let id = id.as_str();
        match method {
            "Runtime.evaluate" | "Runtime.callFunctionOn" => {
                let owner=session.ok_or(Error::StaleLayout)?;
                let result=self.script(id,method,p).await?;
                if let Some(h)=result["result"]["objectId"].as_str(){
                    self.handles.lock().await.insert(self.serial(),(owner.into(),h.into()));
                }
                Ok(result)
            }
            "DOM.describeNode"=>{
                let owner=session.ok_or(Error::StaleLayout)?;
                let object=string(&p["objectId"])?;
                let handles=self.handles.lock().await;
                let (key,_)=handles.iter().find(|(_, (s,h))|s==owner&&h==object).ok_or(Error::StaleLayout)?;
                Ok(json!({"node":{"backendNodeId":key}}))
            }
            "DOM.resolveNode"=>{
                let h=self.node(session.ok_or(Error::StaleLayout)?,p["backendNodeId"].as_i64().ok_or(Error::StaleLayout)?).await?;
                Ok(json!({"object":{"objectId":h}}))
            }
            "DOM.scrollIntoViewIfNeeded"=>self.script(id,"Runtime.callFunctionOn",json!({"objectId":p["objectId"],"returnByValue":true,"functionDeclaration":"function(){this.scrollIntoView({block:'nearest',inline:'nearest'})}"})).await,
            "Input.insertText"=>{
                let text=string(&p["text"])?;
                if text.chars().any(|c|c.is_control()||('\u{e000}'..='\u{f8ff}').contains(&c)){return Err(Error::ActionFailed("unsupported key".into()))}
                let actions:Vec<_>=text.chars().flat_map(|c|[json!({"type":"keyDown","value":c}),json!({"type":"keyUp","value":c})]).collect();
                self.call("input.performActions",json!({"context":id,"actions":[{"id":"keyboard","type":"key","actions":actions}]})).await
            }
            "Page.navigate" => {
                self.call(
                    "browsingContext.navigate",
                    json!({"context":id,"url":p["url"],"wait":"none"}),
                )
                .await
            }
            "Browser.getWindowForTarget" | "Page.getFrameTree" => {
                let tree = self
                    .call("browsingContext.getTree", json!({"root":id,"maxDepth":0}))
                    .await?;
                let t = &tree["contexts"][0];
                if method == "Page.getFrameTree" {
                    return Ok(json!({"frameTree":{"frame":{"id":id,"url":t["url"]}}}));
                }
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                string(&t["clientWindow"])?.hash(&mut h);
                Ok(json!({"windowId":h.finish() as i64}))
            }
            "Page.createIsolatedWorld" => Ok(json!({"executionContextId":1})),
            "Page.captureScreenshot" => {
                let c = &p["clip"];
                if c["scale"].as_f64() != Some(1.) {
                    return Err(Error::Unavailable("BiDi cannot rescale this clip".into()));
                }
                self.call("browsingContext.captureScreenshot",json!({"context":id,"origin":"document","format":{"type":"image/jpeg","quality":0.85},"clip":{"type":"box","x":c["x"],"y":c["y"],"width":c["width"],"height":c["height"]}})).await
            }
            _ => Err(Error::Unavailable(format!("{method} unavailable via BiDi"))),
        }
    }
}
fn same_profile(a: &str, b: &str) -> bool {
    match (Path::new(a).canonicalize(), Path::new(b).canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}
fn remote(v: &Value) -> Value {
    match v["type"].as_str() {
        Some("object") => Value::Object(
            v["value"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|pair| Some((pair[0].as_str()?.to_owned(), remote(&pair[1]))))
                .collect(),
        ),
        Some("array") => Value::Array(
            v["value"]
                .as_array()
                .into_iter()
                .flatten()
                .map(remote)
                .collect(),
        ),
        _ => v["value"].clone(),
    }
}
fn local(v: &Value) -> Value {
    match v {
        Value::Null => json!({"type":"null"}),
        Value::Bool(_) => json!({"type":"boolean","value":v}),
        Value::Number(_) => json!({"type":"number","value":v}),
        Value::String(_) => json!({"type":"string","value":v}),
        Value::Array(items) => {
            json!({"type":"array","value":items.iter().map(local).collect::<Vec<_>>()})
        }
        Value::Object(map) => {
            json!({"type":"object","value":map.iter().map(|(k,v)|json!([k,local(v)])).collect::<Vec<_>>()})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn opens_in_bound_context() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let driver = Bidi::new(Workspace::Work, server.local_addr().unwrap().port(), None);
        let task = tokio::spawn(async move {
            let mut socket = tokio_tungstenite::accept_async(server.accept().await.unwrap().0)
                .await
                .unwrap();
            for (op, result) in [
                ("session.new", json!({})),
                ("browsingContext.getTree", json!({"contexts":[]})),
                ("browsingContext.create", json!({"context":"abc"})),
                ("browsingContext.navigate", json!({})),
                ("browsingContext.activate", json!({})),
            ] {
                let msg = socket.next().await.unwrap().unwrap();
                let req: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
                assert_eq!(req["method"], op);
                if op == "browsingContext.navigate" {
                    assert_eq!(req["params"]["context"], "abc");
                    assert_eq!(req["params"]["url"], "https://example.org")
                }
                socket
                    .send(Message::Text(
                        json!({"id":1,"type":"success","result":result})
                            .to_string()
                            .into(),
                    ))
                    .await
                    .unwrap();
            }
        });
        assert_eq!(
            driver
                .open_or_navigate("https://example.org", None)
                .await
                .unwrap()
                .0,
            "work:abc"
        );
        task.await.unwrap();
        assert!(driver.close("personal:abc").await.is_err());
    }
    #[tokio::test]
    async fn rejects_unverified_profile_before_discovery() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let driver = Bidi::new(
            Workspace::Work,
            server.local_addr().unwrap().port(),
            Some("missing".into()),
        );
        let task = tokio::spawn(async move {
            let mut socket = tokio_tungstenite::accept_async(server.accept().await.unwrap().0)
                .await
                .unwrap();
            socket.next().await.unwrap().unwrap();
            socket.send(Message::Text(json!({"type":"success","id":1,"result":{"capabilities":{"moz:profile":"other"}}}).to_string().into())).await.unwrap();
        });
        assert!(matches!(driver.tabs().await, Err(Error::Unavailable(_))));
        task.await.unwrap();
    }
    #[tokio::test]
    async fn nodes_cannot_cross_tabs() {
        let driver = Bidi::new(Workspace::Work, 9222, None);
        driver
            .handles
            .lock()
            .await
            .insert(1, ("0:abc".into(), "handle".into()));
        assert_eq!(driver.node("2:abc", 1).await.unwrap(), "handle");
        assert!(driver.node("2:def", 1).await.is_err());
        assert!(driver
            .send_raw(
                "Input.insertText",
                json!({"text":"\u{e007}"}),
                Some("2:abc")
            )
            .await
            .is_err());
    }
    #[test]
    fn values() {
        let v = json!({"a":[true,1,"x",null]});
        assert_eq!(remote(&local(&v)), v);
    }
}
