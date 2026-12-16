use serde_json::{json, Value};

use crate::drivers::cdp::{parse_surface_workspace, CdpBrowserDriver};
use crate::drivers::draft::sanitize_draft_text;
use crate::error::DriverError;
use crate::types::ExecutionOutcome;

const DESCRIBE_NODE_DEPTH: u32 = 4;

/// Computes the viewport centroid `(x, y)` of the first non-empty quad from `DOM.getContentQuads`.
pub fn compute_quad_centroid(quads_result: &Value) -> Result<(f64, f64), DriverError> {
    let quads = quads_result
        .get("quads")
        .and_then(Value::as_array)
        .ok_or_else(|| DriverError::ActionFailed("element has no layout quads".into()))?;

    for quad in quads {
        let Some(coords) = quad.as_array() else {
            continue;
        };
        if coords.len() < 8 {
            continue;
        }
        let mut pts = [0.0f64; 8];
        let mut valid = true;
        for (i, v) in coords.iter().take(8).enumerate() {
            match v.as_f64() {
                Some(n) if n.is_finite() => pts[i] = n,
                _ => {
                    valid = false;
                    break;
                }
            }
        }
        if !valid {
            continue;
        }
        let min_x = pts[0].min(pts[2]).min(pts[4]).min(pts[6]);
        let max_x = pts[0].max(pts[2]).max(pts[4]).max(pts[6]);
        let min_y = pts[1].min(pts[3]).min(pts[5]).min(pts[7]);
        let max_y = pts[1].max(pts[3]).max(pts[5]).max(pts[7]);
        if (max_x - min_x) < 1.0 || (max_y - min_y) < 1.0 {
            continue;
        }
        let cx = (pts[0] + pts[2] + pts[4] + pts[6]) / 4.0;
        let cy = (pts[1] + pts[3] + pts[5] + pts[7]) / 4.0;
        if cx < 0.0 || cy < 0.0 {
            continue;
        }
        return Ok((cx, cy));
    }

    Err(DriverError::ActionFailed(
        "element is off-screen or has empty layout quads".into(),
    ))
}

/// Checks whether `target_node` (from `DOM.describeNode` with `depth: 4, pierce: true`)
/// equals or contains `hit_backend_node_id` (covering children and Shadow DOM descendants).
pub fn node_contains_backend_id(node: &Value, hit_backend_node_id: i64) -> bool {
    if node.get("backendNodeId").and_then(Value::as_i64) == Some(hit_backend_node_id) {
        return true;
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        if children
            .iter()
            .any(|child| node_contains_backend_id(child, hit_backend_node_id))
        {
            return true;
        }
    }
    if let Some(shadow_roots) = node.get("shadowRoots").and_then(Value::as_array) {
        if shadow_roots
            .iter()
            .any(|root| node_contains_backend_id(root, hit_backend_node_id))
        {
            return true;
        }
    }
    if let Some(content_doc) = node.get("contentDocument") {
        if node_contains_backend_id(content_doc, hit_backend_node_id) {
            return true;
        }
    }
    false
}

/// Trusted pointer click on a `backendNodeId`: scroll -> quads -> hit-test -> mousePressed/mouseReleased.
pub async fn click_backend_node(
    cdp: &CdpBrowserDriver,
    session_id: &str,
    backend_node_id: i64,
) -> Result<(), DriverError> {
    cdp.send_raw(
        "DOM.scrollIntoViewIfNeeded",
        json!({ "backendNodeId": backend_node_id }),
        Some(session_id),
    )
    .await?;

    let quads = cdp
        .send_raw(
            "DOM.getContentQuads",
            json!({ "backendNodeId": backend_node_id }),
            Some(session_id),
        )
        .await?;

    let (x, y) = compute_quad_centroid(&quads)?;
    let hit_x = x.round() as i64;
    let hit_y = y.round() as i64;

    let hit = cdp
        .send_raw(
            "DOM.getNodeForLocation",
            json!({ "x": hit_x, "y": hit_y, "includeUserAgentShadowDOM": true }),
            Some(session_id),
        )
        .await?;

    let hit_backend_id = hit
        .get("backendNodeId")
        .and_then(Value::as_i64)
        .ok_or_else(|| DriverError::ActionFailed("hit-test returned no backendNodeId".into()))?;

    if hit_backend_id != backend_node_id {
        let described = cdp
            .send_raw(
                "DOM.describeNode",
                json!({
                    "backendNodeId": backend_node_id,
                    "depth": DESCRIBE_NODE_DEPTH,
                    "pierce": true
                }),
                Some(session_id),
            )
            .await?;

        let root_node = described.get("node").unwrap_or(&Value::Null);
        if !node_contains_backend_id(root_node, hit_backend_id) {
            return Err(DriverError::ActionFailed(format!(
                "element backendNodeId={backend_node_id} is occluded at ({hit_x}, {hit_y}) by backendNodeId={hit_backend_id}"
            )));
        }
    }

    cdp.send_raw(
        "Input.dispatchMouseEvent",
        json!({
            "type": "mousePressed",
            "x": x,
            "y": y,
            "button": "left",
            "clickCount": 1
        }),
        Some(session_id),
    )
    .await?;

    cdp.send_raw(
        "Input.dispatchMouseEvent",
        json!({
            "type": "mouseReleased",
            "x": x,
            "y": y,
            "button": "left",
            "clickCount": 1
        }),
        Some(session_id),
    )
    .await?;

    Ok(())
}

/// Clicks a ref (`@eN`) by its `backendNodeId` on the given `surface_id`.
pub async fn click_ref_on_surface(
    cdp: &CdpBrowserDriver,
    surface_id: &str,
    backend_node_id: i64,
) -> Result<ExecutionOutcome, DriverError> {
    let (_, raw_target_id) = parse_surface_workspace(surface_id)
        .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {surface_id}")))?;
    cdp.focus(surface_id).await?;
    let session_id = cdp.attach_session(raw_target_id).await?;
    let res = click_backend_node(cdp, &session_id, backend_node_id).await;
    cdp.detach_session(&session_id).await;
    res?;
    Ok(ExecutionOutcome::Done(format!(
        "clicked backendNodeId={backend_node_id} on {surface_id}"
    )))
}

/// Drafts sanitized text into a ref (`@eN`) by clicking/focusing it first, then `Input.insertText`.
pub async fn draft_ref_on_surface(
    cdp: &CdpBrowserDriver,
    surface_id: &str,
    backend_node_id: i64,
    text: &str,
) -> Result<ExecutionOutcome, DriverError> {
    let safe_text = sanitize_draft_text(text);
    if safe_text.is_empty() {
        return Err(DriverError::ActionFailed(
            "Draft text is empty after control-character sanitization".into(),
        ));
    }

    let (_, raw_target_id) = parse_surface_workspace(surface_id)
        .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {surface_id}")))?;
    cdp.focus(surface_id).await?;
    let session_id = cdp.attach_session(raw_target_id).await?;
    let res = async {
        click_backend_node(cdp, &session_id, backend_node_id).await?;
        cdp.send_raw(
            "Input.insertText",
            json!({ "text": safe_text }),
            Some(&session_id),
        )
        .await?;
        Ok::<(), DriverError>(())
    }
    .await;
    cdp.detach_session(&session_id).await;
    res?;
    Ok(ExecutionOutcome::Done(format!(
        "drafted into backendNodeId={backend_node_id} on {surface_id} (not sent)"
    )))
}

/// Resolves the first matching organic selector to its `backendNodeId` and clicks via trusted pointer events.
pub async fn click_selector_on_surface(
    cdp: &CdpBrowserDriver,
    surface_id: &str,
    selectors: &[String],
    skip_sponsored: bool,
) -> Result<ExecutionOutcome, DriverError> {
    let (_, raw_target_id) = parse_surface_workspace(surface_id)
        .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {surface_id}")))?;

    cdp.focus(surface_id).await?;
    let session_id = cdp.attach_session(raw_target_id).await?;
    let res = click_selector_on_session(cdp, &session_id, selectors, skip_sponsored).await;
    cdp.detach_session(&session_id).await;
    let matched = res?;
    Ok(ExecutionOutcome::Done(format!(
        "clicked '{matched}' on {surface_id}"
    )))
}

async fn click_selector_on_session(
    cdp: &CdpBrowserDriver,
    session_id: &str,
    selectors: &[String],
    skip_sponsored: bool,
) -> Result<String, DriverError> {
    let selectors_json = serde_json::to_string(selectors)
        .map_err(|e| DriverError::ActionFailed(format!("selector encode error: {e}")))?;

    let js = format!(
        r#"(() => {{
            const skipAds = {skip_sponsored};
            const isAd = (el) => Boolean(
                el.closest('ytd-ad-slot-renderer, ytd-promoted-sparkles-web-renderer, ytd-display-ad-renderer, [aria-label*="Sponsored" i]')
            );
            for (const s of {selectors_json}) {{
                const all = document.querySelectorAll(s);
                for (const el of all) {{
                    if (skipAds && isAd(el)) continue;
                    const rect = el.getBoundingClientRect();
                    if (rect.width < 1 || rect.height < 1) continue;
                    window.__skyriseTarget = el;
                    return s;
                }}
            }}
            return null;
        }})()"#
    );

    let eval = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({ "expression": js, "returnByValue": true }),
            Some(session_id),
        )
        .await?;

    let matched_selector = eval
        .pointer("/result/value")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| DriverError::ActionFailed("No matching visible element found".into()))?;

    let obj = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({ "expression": "window.__skyriseTarget", "returnByValue": false }),
            Some(session_id),
        )
        .await?;

    let object_id = obj
        .pointer("/result/objectId")
        .and_then(Value::as_str)
        .ok_or_else(|| DriverError::ActionFailed("Target element missing objectId".into()))?;

    let described = cdp
        .send_raw(
            "DOM.describeNode",
            json!({ "objectId": object_id, "depth": 0 }),
            Some(session_id),
        )
        .await?;

    let backend_node_id = described
        .pointer("/node/backendNodeId")
        .and_then(Value::as_i64)
        .ok_or_else(|| DriverError::ActionFailed("Target element missing backendNodeId".into()))?;

    click_backend_node(cdp, session_id, backend_node_id).await?;
    Ok(matched_selector)
}

/// Focuses and inserts sanitized draft text into the first matching selector on `surface_id`.
pub async fn draft_selector_on_surface(
    cdp: &CdpBrowserDriver,
    surface_id: &str,
    selectors: &[String],
    text: &str,
) -> Result<ExecutionOutcome, DriverError> {
    let safe_text = sanitize_draft_text(text);
    if safe_text.is_empty() {
        return Err(DriverError::ActionFailed(
            "Draft text is empty after control-character sanitization".into(),
        ));
    }

    let (_, raw_target_id) = parse_surface_workspace(surface_id)
        .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {surface_id}")))?;
    cdp.focus(surface_id).await?;
    let session_id = cdp.attach_session(raw_target_id).await?;
    let res = async {
        let selectors_json = serde_json::to_string(selectors)
            .map_err(|e| DriverError::ActionFailed(format!("selector encode error: {e}")))?;
        let js = format!(
            r#"(() => {{
                for (const s of {selectors_json}) {{
                    const el = document.querySelector(s);
                    if (!el) continue;
                    const editable = el.isContentEditable || el.tagName === 'INPUT' || el.tagName === 'TEXTAREA';
                    const disabled = Boolean(el.disabled) || el.getAttribute('aria-disabled') === 'true';
                    const readOnly = Boolean(el.readOnly) || el.getAttribute('aria-readonly') === 'true';
                    if (!editable || disabled || readOnly) continue;
                    el.focus();
                    const active = document.activeElement;
                    if (active === el || el.contains(active)) return true;
                }}
                return false;
            }})()"#
        );
        let eval = cdp
            .send_raw(
                "Runtime.evaluate",
                json!({ "expression": js, "returnByValue": true }),
                Some(&session_id),
            )
            .await?;
        if eval.pointer("/result/value").and_then(Value::as_bool) != Some(true) {
            return Err(DriverError::ActionFailed(
                "Could not focus target input selector".into(),
            ));
        }
        cdp.send_raw(
            "Input.insertText",
            json!({ "text": safe_text }),
            Some(&session_id),
        )
        .await?;
        Ok::<(), DriverError>(())
    }
    .await;
    cdp.detach_session(&session_id).await;
    res?;
    Ok(ExecutionOutcome::Done(format!(
        "drafted text into selector on {surface_id} (not sent)"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_quad_centroid_and_errors_on_empty_quads() {
        let valid = json!({
            "quads": [[100.0, 200.0, 200.0, 200.0, 200.0, 240.0, 100.0, 240.0]]
        });
        assert_eq!(compute_quad_centroid(&valid).unwrap(), (150.0, 220.0));

        let empty = json!({ "quads": [] });
        assert!(compute_quad_centroid(&empty).is_err());

        let zero_area = json!({ "quads": [[10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0]] });
        assert!(compute_quad_centroid(&zero_area).is_err());
    }

    #[test]
    fn verifies_descendant_and_shadow_dom_containment() {
        let tree = json!({
            "backendNodeId": 100,
            "children": [
                { "backendNodeId": 101 }
            ],
            "shadowRoots": [
                {
                    "backendNodeId": 102,
                    "children": [
                        { "backendNodeId": 103 }
                    ]
                }
            ]
        });

        assert!(node_contains_backend_id(&tree, 100));
        assert!(node_contains_backend_id(&tree, 101));
        assert!(node_contains_backend_id(&tree, 103));
        // Unrelated overlay node
        assert!(!node_contains_backend_id(&tree, 999));
    }
}
