use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::drivers::cdp::{parse_surface_workspace, CdpBrowserDriver};
use crate::error::DriverError;
use crate::types::WaitPredicate;

pub const MAX_SNAPSHOT_REFS: usize = 80;
pub const MAX_AX_NAME_CHARS: usize = 80;
const AX_TREE_DEPTH: u32 = 8;
const POLL_INTERVAL: Duration = Duration::from_millis(200);

const INTERACTIVE_ROLES: &[&str] = &[
    "button",
    "link",
    "textbox",
    "searchbox",
    "combobox",
    "menuitem",
    "tab",
    "checkbox",
    "radio",
    "switch",
    "option",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxRef {
    pub ref_id: String,
    pub backend_node_id: i64,
    pub role: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSnapshot {
    pub surface_id: String,
    pub url: String,
    pub title: String,
    pub refs: Vec<AxRef>,
}

/// Disposable per-turn `@eN` reference map. Cleared immediately on any navigation/DOM mutation.
#[derive(Debug, Default, Clone)]
pub struct RefMap {
    by_id: HashMap<String, AxRef>,
}

impl RefMap {
    pub fn from_snapshot(snapshot: &PageSnapshot) -> Self {
        let by_id = snapshot
            .refs
            .iter()
            .cloned()
            .map(|r| (r.ref_id.clone(), r))
            .collect();
        Self { by_id }
    }

    pub fn get(&self, ref_id: &str) -> Option<&AxRef> {
        self.by_id.get(ref_id)
    }

    pub fn clear(&mut self) {
        self.by_id.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }
}

/// Narrow observer boundary so structured protocols (e.g. WebMCP) can plug in ahead of AX snapshots.
pub trait PageObserver: Send + Sync {
    fn snapshot<'a>(
        &'a self,
        surface_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<PageSnapshot, DriverError>> + Send + 'a>>;
}

pub struct CdpAxObserver {
    cdp: CdpBrowserDriver,
}

impl CdpAxObserver {
    pub fn new(cdp: CdpBrowserDriver) -> Self {
        Self { cdp }
    }
}

impl PageObserver for CdpAxObserver {
    fn snapshot<'a>(
        &'a self,
        surface_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<PageSnapshot, DriverError>> + Send + 'a>> {
        Box::pin(async move { capture_ax_snapshot(&self.cdp, surface_id).await })
    }
}

pub async fn capture_ax_snapshot(
    cdp: &CdpBrowserDriver,
    surface_id: &str,
) -> Result<PageSnapshot, DriverError> {
    let (_, raw_target_id) = parse_surface_workspace(surface_id)
        .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {surface_id}")))?;

    let surface_meta = cdp
        .list_surfaces()
        .await
        .into_iter()
        .find(|s| s.id == surface_id);

    let session_id = cdp.attach_session(raw_target_id).await?;

    // Guarantee Accessibility.disable and Target.detachFromTarget always run, even on error.
    let res = snapshot_on_session(cdp, &session_id, surface_id, surface_meta).await;
    let _ = cdp.send_raw("Accessibility.disable", json!({}), Some(&session_id)).await;
    cdp.detach_session(&session_id).await;
    res
}

async fn snapshot_on_session(
    cdp: &CdpBrowserDriver,
    session_id: &str,
    surface_id: &str,
    surface_meta: Option<crate::types::Surface>,
) -> Result<PageSnapshot, DriverError> {
    cdp.send_raw("Accessibility.enable", json!({}), Some(session_id))
        .await?;

    let tree = cdp
        .send_raw(
            "Accessibility.getFullAXTree",
            json!({ "depth": AX_TREE_DEPTH }),
            Some(session_id),
        )
        .await?;

    let nodes = tree
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| DriverError::ActionFailed("Accessibility.getFullAXTree missing nodes".into()))?;

    let refs = build_ax_refs(nodes);
    let (url, title) = match surface_meta {
        Some(s) => (s.location, s.title),
        None => (String::new(), String::new()),
    };

    Ok(PageSnapshot {
        surface_id: surface_id.to_string(),
        url,
        title,
        refs,
    })
}

/// Filters `AXNode` array to interactive roles, caps at `MAX_SNAPSHOT_REFS`, and sanitizes names.
pub fn build_ax_refs(nodes: &[Value]) -> Vec<AxRef> {
    let mut out = Vec::new();
    for node in nodes {
        if out.len() >= MAX_SNAPSHOT_REFS {
            break;
        }
        if node.get("ignored").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let role = node
            .pointer("/role/value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if !INTERACTIVE_ROLES.contains(&role.as_str()) {
            continue;
        }
        let Some(backend_node_id) = node.get("backendDOMNodeId").and_then(Value::as_i64) else {
            continue;
        };
        if backend_node_id <= 0 {
            continue;
        }
        let raw_name = node
            .pointer("/name/value")
            .and_then(Value::as_str)
            .unwrap_or("");
        let name = sanitize_ax_name(raw_name);
        if name.is_empty() && !matches!(role.as_str(), "textbox" | "searchbox" | "combobox") {
            continue;
        }
        let ref_id = format!("@e{}", out.len() + 1);
        out.push(AxRef {
            ref_id,
            backend_node_id,
            role,
            name,
        });
    }
    out
}

/// Truncates to `MAX_AX_NAME_CHARS` chars and strips newlines/control characters.
pub fn sanitize_ax_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let truncated: String = chars.by_ref().take(MAX_AX_NAME_CHARS).collect();
    truncated
}

/// SPA-safe bounded polling wait (never blind sleep; supports cancellation).
pub async fn wait_for_condition(
    cdp: &CdpBrowserDriver,
    surface_id: &str,
    predicate: &WaitPredicate,
    timeout_ms: u64,
) -> Result<(), DriverError> {
    let (_, raw_target_id) = parse_surface_workspace(surface_id)
        .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {surface_id}")))?;

    let session_id = cdp.attach_session(raw_target_id).await?;
    let res = wait_on_session(cdp, &session_id, predicate, timeout_ms).await;
    cdp.detach_session(&session_id).await;
    res
}

async fn wait_on_session(
    cdp: &CdpBrowserDriver,
    session_id: &str,
    predicate: &WaitPredicate,
    timeout_ms: u64,
) -> Result<(), DriverError> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(250));
    let js = match predicate {
        WaitPredicate::AnySelector(sels) => {
            let s = serde_json::to_string(sels).unwrap_or_default();
            format!("{s}.some(sel => Boolean(document.querySelector(sel)))")
        }
        WaitPredicate::AnyInteractive => {
            "Boolean(document.querySelector('a, button, input, textarea, [role=\"textbox\"]'))".to_string()
        }
    };

    loop {
        let eval = cdp
            .send_raw(
                "Runtime.evaluate",
                json!({ "expression": js, "returnByValue": true }),
                Some(session_id),
            )
            .await?;

        if eval.pointer("/result/value").and_then(Value::as_bool) == Some(true) {
            return Ok(());
        }

        if Instant::now() >= deadline {
            return Err(DriverError::ActionFailed(format!(
                "timed out after {timeout_ms}ms waiting for {predicate:?}"
            )));
        }

        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_truncates_caps_and_wipes_ax_refs() {
        let mut nodes = Vec::new();
        // Ignored node should be skipped
        nodes.push(json!({
            "ignored": true,
            "role": { "value": "button" },
            "name": { "value": "Hidden" },
            "backendDOMNodeId": 10
        }));
        // Non-interactive role should be skipped
        nodes.push(json!({
            "ignored": false,
            "role": { "value": "generic" },
            "name": { "value": "Wrapper" },
            "backendDOMNodeId": 11
        }));
        // Valid node with > 80 chars and control chars
        nodes.push(json!({
            "ignored": false,
            "role": { "value": "button" },
            "name": { "value": format!("Play\n\x07 {}", "x".repeat(100)) },
            "backendDOMNodeId": 12
        }));
        // Add 100 more valid links to test MAX_SNAPSHOT_REFS (80) cap
        for i in 0..100 {
            nodes.push(json!({
                "ignored": false,
                "role": { "value": "link" },
                "name": { "value": format!("Link {i}") },
                "backendDOMNodeId": 100 + i
            }));
        }

        let refs = build_ax_refs(&nodes);
        assert_eq!(refs.len(), MAX_SNAPSHOT_REFS);
        assert_eq!(refs[0].ref_id, "@e1");
        assert_eq!(refs[0].backend_node_id, 12);
        assert_eq!(refs[0].name.chars().count(), MAX_AX_NAME_CHARS);
        assert!(!refs[0].name.contains('\n'));
        assert!(!refs[0].name.contains('\x07'));

        let mut ref_map = RefMap::from_snapshot(&PageSnapshot {
            surface_id: "personal:1".into(),
            url: "https://youtube.com".into(),
            title: "YouTube".into(),
            refs,
        });
        assert_eq!(ref_map.len(), MAX_SNAPSHOT_REFS);
        assert!(ref_map.get("@e1").is_some());
        ref_map.clear();
        assert!(ref_map.is_empty());
        assert!(ref_map.get("@e1").is_none());
    }
}
