use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use serde_json::{json, Value};

use crate::drivers::cdp::{CdpBrowserDriver, ScopedSession};
use crate::error::DriverError;
use crate::types::WaitPredicate;

pub const MAX_SNAPSHOT_REFS: usize = 24;
pub const MAX_AX_NAME_CHARS: usize = 80;
const AX_TREE_DEPTH: u32 = 28;
const POLL_INTERVAL: Duration = Duration::from_millis(200);

const INTERACTIVE_ROLES: &[&str] = &[
    "button",
    "link",
    "textbox",
    "searchbox",
    "tab",
    "switch",
    "checkbox",
    "radio",
    "slider",
    "combobox",
    "listbox",
    "option",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "togglebutton",
    "disclosuretriangle",
    "spinbutton",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControlState {
    pub toggle: Option<bool>,
    pub expanded: Option<bool>,
    pub selected: Option<bool>,
    pub popup: bool,
    pub focused: bool,
    pub visible: bool,
    pub range: Option<String>,
    pub context: String,
}

fn props(node: &Value, name: &str) -> Option<&'static str> {
    let value = node
        .get("properties")?
        .as_array()?
        .iter()
        .find(|p| p["name"] == name)?
        .pointer("/value/value")?;
    match value {
        v if v == true || v == "true" => Some("true"),
        v if v == false || v == "false" => Some("false"),
        v if v.is_string() && v != "none" => Some("other"),
        _ => None,
    }
}

fn boolean(node: &Value, key: &str) -> Option<bool> {
    match props(node, key)? {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxRef {
    pub ref_id: String,
    pub backend_node_id: i64,
    pub role: String,
    pub name: String,
    pub state: ControlState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSnapshot {
    pub surface_id: String,
    pub url: String,
    pub title: String,
    pub refs: Vec<AxRef>,
}

impl AxRef {
    pub fn line(&self) -> String {
        let s = &self.state;
        let mut line = format!(
            "{} | {} | {}",
            self.ref_id,
            self.role,
            sanitize_ax_name(&self.name)
        );
        for (value, yes, no) in [
            (s.toggle, "on", "off"),
            (s.expanded, "expanded", "collapsed"),
            (s.selected, "selected", "unselected"),
            (s.popup.then_some(true), "popup", ""),
            (s.focused.then_some(true), "focused", ""),
            (s.visible.then_some(true), "visible", ""),
        ] {
            if let Some(v) = value {
                line.push(' ');
                line.push_str(if v { yes } else { no });
            }
        }
        if let Some(v) = &s.range {
            line.push_str(&format!(" [{}]", sanitize_ax_name(v)));
        }
        if !s.context.is_empty() {
            line.push_str(&format!(" in {}", sanitize_ax_name(&s.context)));
        }
        line
    }
}

fn caption_label(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric()).any(|w| {
        matches!(
            w,
            "cc" | "caption" | "captions" | "subtitle" | "subtitles" | "subttile" | "subttiles"
        )
    })
}

impl PageSnapshot {
    // A single observed caption switch with an explicit direction is unambiguous.
    // Feed it through the same policy and live readback as a model selection.
    pub fn caption_request(&self, goal: &str) -> Option<(i64, bool)> {
        let lower = goal.to_ascii_lowercase();
        let mut words = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>();
        words.retain(|w| !matches!(*w, "please" | "the" | "closed"));
        if words.ends_with(&["on", "youtube"]) {
            words.truncate(words.len() - 2);
        }
        let (label, value) = match words.as_slice() {
            ["turn", direction, label] if matches!(*direction, "on" | "off") => {
                (*label, *direction)
            }
            ["turn", label, direction] if matches!(*direction, "on" | "off") => {
                (*label, *direction)
            }
            ["enable", label] => (*label, "on"),
            ["disable", label] => (*label, "off"),
            _ => return None,
        };
        if !caption_label(label) {
            return None;
        }
        let mut matches = self.refs.iter().filter(|r| {
            r.state.toggle.is_some()
                && matches!(
                    r.role.as_str(),
                    "button" | "togglebutton" | "switch" | "checkbox" | "menuitemcheckbox"
                )
                && caption_label(&r.name.to_lowercase())
        });
        let target = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some((target.backend_node_id, value == "on"))
    }

    // Rank before truncation. Keep document order for ordinal commands.
    pub fn relevant(mut self, goal: &str, offset: usize) -> Self {
        let goal = goal.to_lowercase();
        let words: HashSet<_> = goal
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| {
                (w.len() > 2 || *w == "cc" || (!w.is_empty() && w.chars().all(|c| c.is_numeric())))
                    && !matches!(
                        *w,
                        "the" | "and" | "turn" | "this" | "that" | "please" | "for" | "from"
                    )
            })
            .collect();
        let captions = caption_label(&goal);
        let mut ranked: Vec<_> = self.refs.into_iter().enumerate().collect();
        ranked.sort_by_cached_key(|(_, r)| {
            let s = &r.state;
            let name = format!("{} {}", r.name, s.context).to_lowercase();
            let hits = words.iter().filter(|w| name.contains(**w)).count();
            let menu = matches!(
                r.role.as_str(),
                "menuitem" | "menuitemradio" | "menuitemcheckbox" | "option"
            );
            std::cmp::Reverse(
                80 * usize::from(captions && s.toggle.is_some() && caption_label(&name))
                    + 20 * hits
                    + 8 * menu as usize
                    + 5 * s.visible as usize
                    + 3 * (s.popup || s.expanded.is_some()) as usize
                    + 2 * (s.toggle.is_some() || s.range.is_some()) as usize
                    + s.focused as usize,
            )
        });
        let mut budget = 1600usize;
        let mut chosen = vec![];
        for (idx, r) in ranked {
            if chosen.len() == MAX_SNAPSHOT_REFS {
                break;
            }
            if budget < 10 {
                break;
            }
            if let Some(left) = budget.checked_sub(r.line().len() + 1) {
                chosen.push((idx, r));
                budget = left;
            }
        }
        chosen.sort_by_key(|(idx, _)| *idx);
        self.refs = chosen
            .into_iter()
            .enumerate()
            .map(|(i, (_, mut r))| {
                r.ref_id = format!("@e{}", offset + i + 1);
                r
            })
            .collect();
        self
    }
}

/// Disposable per-turn `@eN` reference map. Cleared immediately on any navigation/DOM mutation.
#[derive(Debug, Default, Clone)]
pub struct RefMap {
    surface: String,
    url: String,
    by_id: HashMap<String, AxRef>,
    pub(super) content: Option<std::sync::Arc<super::content::LiveContent>>,
}

impl RefMap {
    pub fn from_snapshot(snapshot: &PageSnapshot) -> Self {
        let by_id = snapshot
            .refs
            .iter()
            .cloned()
            .map(|r| (r.ref_id.clone(), r))
            .collect();
        Self {
            by_id,
            surface: snapshot.surface_id.clone(),
            url: snapshot.url.clone(),
            content: None,
        }
    }

    pub fn url_for(&self, surface: &str) -> Result<&str, DriverError> {
        if self.surface != surface || self.url.is_empty() {
            return Err(DriverError::ActionFailed("page scope expired".into()));
        }
        Ok(&self.url)
    }

    pub fn get(&self, ref_id: &str) -> Option<&AxRef> {
        self.by_id.get(ref_id)
    }

    pub fn clear(&mut self) {
        self.by_id.clear();
        self.surface.clear();
        self.url.clear();
        self.content = None;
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
        goal: &'a str,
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
        goal: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<PageSnapshot, DriverError>> + Send + 'a>> {
        Box::pin(async move { capture_ax_snapshot(&self.cdp, surface_id, goal).await })
    }
}

/// CDP "attached" is a debugger flag, not a foreground signal.
pub async fn foreground_rank(cdp: &CdpBrowserDriver, surface: &str) -> Result<u64, DriverError> {
    let session = super::cdp::ScopedSession::attach(cdp, surface).await?;
    let result=cdp.send_raw("Runtime.evaluate",json!({"expression":"document.hasFocus()?2:document.visibilityState==='visible'?1:0","returnByValue":true}),Some(&session.id)).await?;
    result
        .pointer("/result/value")
        .and_then(Value::as_u64)
        .ok_or_else(|| DriverError::ActionFailed("tab visibility unavailable".into()))
}

/// Require the document itself to have focus. A visible background window
/// or a debugger attachment is insufficient to establish browser identity.
pub(crate) async fn focused_window(
    cdp: &CdpBrowserDriver,
    surface: &str,
    url: &str,
) -> Option<i64> {
    document_window(cdp, surface, url, true).await
}

/// Only an already-pinned tab may be checked while the overlay owns focus.
pub(crate) async fn document_window(
    cdp: &CdpBrowserDriver,
    surface: &str,
    url: &str,
    require_focus: bool,
) -> Option<i64> {
    let (_, target) = super::cdp::parse_surface_workspace(surface)?;
    let window = cdp
        .send_raw(
            "Browser.getWindowForTarget",
            json!({"targetId":target}),
            None,
        )
        .await
        .ok()?;
    let session = super::cdp::ScopedSession::attach(cdp, surface).await.ok()?;
    let result = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({
                "expression":"({focused:document.hasFocus(),visible:document.visibilityState==='visible',url:location.href})",
                "returnByValue":true
            }),
            Some(&session.id),
        )
        .await
        .ok()?;
    let document = result.pointer("/result/value")?;
    if !valid_document(document, url, require_focus) {
        return None;
    }
    window["windowId"].as_i64()
}

fn valid_document(document: &Value, url: &str, require_focus: bool) -> bool {
    document["visible"] == true
        && document["url"] == url
        && (!require_focus || document["focused"] == true)
}

pub async fn capture_ax_snapshot(
    cdp: &CdpBrowserDriver,
    surface_id: &str,
    goal: &str,
) -> Result<PageSnapshot, DriverError> {
    // The engine already has the selected tab and compares its URL to the live snapshot.
    let session = super::cdp::ScopedSession::attach(cdp, surface_id).await?;
    // Detach also releases the Accessibility domain on timeout or cancellation.
    snapshot_on_session(cdp, &session.id, surface_id, goal).await
}

async fn snapshot_on_session(
    cdp: &CdpBrowserDriver,
    session_id: &str,
    surface_id: &str,
    goal: &str,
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

    let nodes = tree.get("nodes").and_then(Value::as_array).ok_or_else(|| {
        DriverError::ActionFailed("Accessibility.getFullAXTree missing nodes".into())
    })?;

    use futures_util::{stream, StreamExt, TryStreamExt};
    let mut refs = build_ax_refs(nodes);
    let indices = probe_indices(&refs, goal);
    // Pipeline node resolution, then measure every candidate in one layout pass.
    // Session detach releases these temporary handles. Never export field values.
    let ids: Vec<_> = indices.iter().map(|&i| refs[i].backend_node_id).collect();
    let objects: Vec<_> = stream::iter(ids)
        .map(|id| super::act::ref_object(cdp, session_id, id))
        .buffered(12)
        .try_collect()
        .await?;
    let result = if let Some(first) = objects.first() {
        let args: Vec<_> = objects.iter().map(|id| json!({"objectId":id})).collect();
        let inspect = format!(
            "function(...nodes) {{
                const point = {};
                return {{url:location.href, title:document.title, visible:nodes.map(n=>!!point(n))}}
            }}",
            include_str!("viewport.js")
        );
        cdp.send_raw(
            "Runtime.callFunctionOn",
            json!({"objectId":first, "arguments":args, "returnByValue":true, "functionDeclaration":inspect}),
            Some(session_id),
        ).await?
    } else {
        cdp.send_raw(
            "Runtime.evaluate",
            json!({"expression":"({url:location.href,title:document.title,visible:[]})","returnByValue":true}),
            Some(session_id),
        ).await?
    };
    let view = &result["result"]["value"];
    let flags = view["visible"]
        .as_array()
        .filter(|v| v.len() == indices.len())
        .ok_or_else(|| DriverError::ActionFailed("page context unavailable".into()))?;
    for (index, flag) in indices.into_iter().zip(flags) {
        refs[index].state.visible = flag == true;
    }
    let url = view["url"].as_str().unwrap_or_default().to_owned();
    let title = view["title"].as_str().unwrap_or_default().to_owned();
    Ok(PageSnapshot {
        surface_id: surface_id.to_string(),
        url,
        title,
        refs,
    })
}

// Bound live DOM work even on pages with thousands of links. Keep every AX
// reference for ranking. Never infer a unique target from a partial set of
// matching names or popup controls.
fn probe_indices(refs: &[AxRef], goal: &str) -> Vec<usize> {
    let goal = goal.to_lowercase();
    let mut priority = Vec::new();
    let mut rest = Vec::new();
    for (i, r) in refs.iter().enumerate() {
        if r.state.popup || (!r.name.is_empty() && goal.contains(&r.name.to_lowercase())) {
            priority.push(i);
        } else if rest.len() < MAX_SNAPSHOT_REFS {
            rest.push(i);
        }
    }
    if priority.len() > MAX_SNAPSHOT_REFS * 2 {
        return Vec::new();
    }
    // Exact selection needs only matching names and discoverable menus.
    if !priority.is_empty() && goal.trim_start_matches("please ").starts_with("select ") {
        return priority;
    }
    priority.extend(
        rest.into_iter()
            .take(MAX_SNAPSHOT_REFS.saturating_sub(priority.len())),
    );
    priority
}

/// Filters `AXNode` array to interactive roles, and sanitizes names.
pub fn build_ax_refs(nodes: &[Value]) -> Vec<AxRef> {
    let mut out = Vec::new();
    let by_id: HashMap<_, _> = nodes
        .iter()
        .filter_map(|n| Some((n["nodeId"].as_str()?, n)))
        .collect();
    let mut seen = HashSet::new();
    for node in nodes {
        if node
            .get("ignored")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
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
        if backend_node_id <= 0
            || !seen.insert(backend_node_id)
            || boolean(node, "disabled") == Some(true)
            || boolean(node, "hidden") == Some(true)
        {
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
        let mut context = String::new();
        let mut parent = node;
        for _ in 0..6 {
            let Some(next) = parent["parentId"].as_str().and_then(|id| by_id.get(id)) else {
                break;
            };
            parent = next;
            if matches!(
                parent.pointer("/role/value").and_then(Value::as_str),
                Some(
                    "group"
                        | "region"
                        | "menu"
                        | "navigation"
                        | "dialog"
                        | "row"
                        | "listbox"
                        | "toolbar"
                )
            ) {
                context = sanitize_ax_name(
                    parent
                        .pointer("/name/value")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                );
                if !context.is_empty() {
                    break;
                }
            }
        }
        let range = if matches!(role.as_str(), "slider" | "spinbutton") {
            let get = |key: &str| {
                node["properties"]
                    .as_array()?
                    .iter()
                    .find(|p| p["name"] == key)?
                    .pointer("/value/value")?
                    .as_f64()
            };
            let current = node.pointer("/value/value").and_then(Value::as_f64);
            current.map(|v| {
                format!(
                    "{v} [{}..{}]",
                    get("valuemin").unwrap_or(0.),
                    get("valuemax").unwrap_or(100.)
                )
            })
        } else {
            None
        };
        let state = ControlState {
            toggle: boolean(node, "checked").or_else(|| boolean(node, "pressed")),
            selected: boolean(node, "selected"),
            expanded: boolean(node, "expanded"),
            popup: matches!(props(node, "hasPopup"), Some("true" | "other")),
            focused: boolean(node, "focused") == Some(true),
            visible: false,
            range,
            context,
        };
        let ref_id = format!("@e{}", out.len() + 1);
        out.push(AxRef {
            ref_id,
            backend_node_id,
            role,
            name,
            state,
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

/// The engine bounds the whole plan step, including polling and session setup.
pub async fn wait_for_condition(
    cdp: &CdpBrowserDriver,
    surface_id: &str,
    predicate: &WaitPredicate,
) -> Result<(), DriverError> {
    let session = ScopedSession::attach(cdp, surface_id).await?;
    let js = match predicate {
        WaitPredicate::AnySelector(sels) => {
            let s = serde_json::to_string(sels).unwrap_or_default();
            format!("{s}.some(sel => Boolean(document.querySelector(sel)))")
        }
    };

    loop {
        let eval = cdp
            .send_raw(
                "Runtime.evaluate",
                json!({ "expression": js, "returnByValue": true }),
                Some(&session.id),
            )
            .await?;

        if eval.pointer("/result/value").and_then(Value::as_bool) == Some(true) {
            return Ok(());
        }

        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn overlay_relaxes_only_document_focus_for_a_pinned_tab() {
        let url = "https://www.google.com/";
        let mut doc = serde_json::json!({"url":url,"visible":true,"focused":false});
        assert!(super::valid_document(&doc, url, false));
        assert!(!super::valid_document(&doc, url, true));
        assert!(!super::valid_document(
            &doc,
            "https://mail.google.com/",
            false
        ));
        doc["visible"] = false.into();
        assert!(!super::valid_document(&doc, url, false));
        doc["visible"] = true.into();
        doc["focused"] = true.into();
        assert!(super::valid_document(&doc, url, true));
    }

    use super::*;

    #[test]
    fn live_probes_keep_all_matches_or_abstain() {
        let nodes: Vec<_> = (1..=100)
            .map(|id| {
                json!({
                    "role":{"value":"button"},"name":{"value":"Item"},"backendDOMNodeId":id
                })
            })
            .collect();
        let mut refs = build_ax_refs(&nodes);
        assert!(probe_indices(&refs, "select item").is_empty());
        assert_eq!(probe_indices(&refs, "scroll down").len(), MAX_SNAPSHOT_REFS);
        refs[50].name = "Wide view".into();
        refs[80].name = "Wide view".into();
        refs[90].state.popup = true;
        assert_eq!(probe_indices(&refs, "select wide view"), vec![50, 80, 90]);
    }

    #[test]
    fn captions_require_a_unique_live_toggle_and_clear_direction() {
        let mut page = PageSnapshot {
            surface_id: "tab".into(),
            url: String::new(),
            title: String::new(),
            refs: build_ax_refs(&[
                json!({"role":{"value":"button"},"name":{"value":"Closed captions (c)"},"backendDOMNodeId":42,"properties":[{"name":"pressed","value":{"value":"true"}}]}),
            ]),
        };
        assert_eq!(page.caption_request("turn off subtitle"), Some((42, false)));
        assert_eq!(page.caption_request("turn CC on"), Some((42, true)));
        assert!(page
            .caption_request("turn off subtitle notifications")
            .is_none());
        page.refs.push(page.refs[0].clone());
        assert!(page.caption_request("disable captions").is_none());
    }

    #[test]
    fn exposes_pressed_state_and_omits_disabled_duplicates() {
        let node = json!({"role":{"value":"button"},"name":{"value":"Captions"},"backendDOMNodeId":19,
            "properties":[{"name":"pressed","value":{"value":"false"}}]});
        let mut disabled = node.clone();
        disabled["backendDOMNodeId"] = json!(20);
        disabled["properties"] = json!([{"name":"disabled","value":{"value":true}}]);
        let controls = build_ax_refs(&[disabled, node.clone(), node]);
        assert_eq!(controls.len(), 1);
        assert!(controls[0].line().contains("Captions off"));
    }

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
        // Add 100 more valid links to test MAX_SNAPSHOT_REFS cap
        for i in 0..100 {
            nodes.push(json!({
                "ignored": false,
                "role": { "value": "link" },
                "name": { "value": format!("Link {i}") },
                "backendDOMNodeId": 100 + i
            }));
        }

        let refs = build_ax_refs(&nodes);
        assert!(refs.len() > MAX_SNAPSHOT_REFS);
        assert_eq!(refs[0].ref_id, "@e1");
        assert_eq!(refs[0].backend_node_id, 12);
        assert_eq!(refs[0].name.chars().count(), MAX_AX_NAME_CHARS);
        assert!(!refs[0].name.contains('\n'));
        assert!(!refs[0].name.contains('\x07'));

        let mut ref_map = RefMap::from_snapshot(
            &PageSnapshot {
                surface_id: "personal:1".into(),
                url: "https://youtube.com".into(),
                title: "YouTube".into(),
                refs,
            }
            .relevant("Link 99", 0),
        );
        assert!(ref_map.by_id.values().any(|r| r.name == "Link 99"));
        assert_eq!(ref_map.len(), MAX_SNAPSHOT_REFS);
        assert!(ref_map.get("@e1").is_some());
        ref_map.clear();
        assert!(ref_map.is_empty());
        assert!(ref_map.get("@e1").is_none());
    }
}
