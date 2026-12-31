use crate::drivers::browser::BrowserDriver as _;
use serde_json::{json, Value};

use crate::drivers::browser::{Browser, ScopedSession};
use crate::drivers::draft::sanitize_draft_text;
use crate::error::DriverError;
use crate::types::ExecutionOutcome;

const DESCRIBE_NODE_DEPTH: u32 = 4;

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

#[derive(Default)]
struct ClickOptions<'a> {
    fixed: Option<(f64, f64)>,
    expected_href: Option<&'a str>,
    preserve_viewport: bool,
}

pub async fn click_backend_node(cdp: &Browser, session: &str, id: i64) -> Result<(), DriverError> {
    let object = ref_object(cdp, session, id).await?;
    click_object(cdp, session, id, &object, ClickOptions::default()).await
}

async fn click_object(
    cdp: &Browser,
    session: &str,
    id: i64,
    object: &str,
    options: ClickOptions<'_>,
) -> Result<(), DriverError> {
    // Preserve the original viewport for content links and precise slider positions.
    if options.fixed.is_none() && !options.preserve_viewport {
        cdp.send_raw(
            "DOM.scrollIntoViewIfNeeded",
            json!({"objectId":object}),
            Some(session),
        )
        .await?;
    }
    let position = options.fixed.map(|(x, y)| json!({"x":x,"y":y}));
    let probe = format!(
        "function(){{return ({})(this, {}, {}, {})}}",
        include_str!("stable.js"),
        include_str!("viewport.js"),
        json!(position),
        json!(options.expected_href)
    );
    let point = read_ref(cdp, session, object, &probe).await?;
    let (Some(x), Some(y)) = (point["x"].as_f64(), point["y"].as_f64()) else {
        return Err(DriverError::ActionFailed("no stable click point".into()));
    };
    click_point(cdp, session, id, x, y).await
}

async fn click_point(
    cdp: &Browser,
    session_id: &str,
    backend_node_id: i64,
    x: f64,
    y: f64,
) -> Result<(), DriverError> {
    let hit_x = x.round() as i64;
    let hit_y = y.round() as i64;

    if let Browser::Bidi(driver) = cdp {
        return driver
            .click(session_id, backend_node_id, hit_x, hit_y)
            .await;
    }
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
    .await
    .map_err(|_| DriverError::Unverified("pointer press may have been dispatched".into()))?;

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
    .await
    .map_err(|_| DriverError::Unverified("pointer release may have been dispatched".into()))?;

    tracing::debug!(target: "skyrise::stages", dispatched = true, "pointer dispatch");

    Ok(())
}

// Resolve the actual node again at action time. AX labels alone cannot prove
// that something is a navigation target or an editable, non-secret field.
pub(super) async fn ref_object(
    cdp: &Browser,
    session: &str,
    node: i64,
) -> Result<String, DriverError> {
    let result = cdp
        .send_raw(
            "DOM.resolveNode",
            json!({"backendNodeId":node}),
            Some(session),
        )
        .await?;
    result
        .pointer("/object/objectId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| DriverError::ActionFailed("page item is stale".into()))
}

async fn read_ref(
    cdp: &Browser,
    session: &str,
    object: &str,
    body: &str,
) -> Result<Value, DriverError> {
    let result = cdp
        .send_raw(
            "Runtime.callFunctionOn",
            json!({
                "objectId":object, "functionDeclaration":body, "returnByValue":true,"awaitPromise":true
            }),
            Some(session),
        )
        .await?;
    result
        .pointer("/result/value")
        .filter(|v| !v.is_null())
        .cloned()
        .ok_or_else(|| DriverError::ActionFailed("page control unavailable or unsafe".into()))
}

pub(super) async fn page_session(
    cdp: &Browser,
    surface: &str,
    url: &str,
) -> Result<super::browser::ScopedSession, DriverError> {
    let session = super::browser::ScopedSession::attach(cdp, surface).await?;
    let current = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({"expression":"({url:location.href,focused:document.hasFocus()})","returnByValue":true}),
            Some(&session.id),
        )
        .await?;
    if current["result"]["value"]["url"] != url {
        return Err(DriverError::ActionFailed(
            "page changed after observation".into(),
        ));
    }
    if current["result"]["value"]["focused"] != true {
        cdp.focus(surface).await?;
    }
    Ok(session)
}

pub async fn control_on_surface(
    cdp: &Browser,
    surface: &str,
    url: &str,
    node: Option<i64>,
    action: &crate::types::ControlAction,
) -> Result<ExecutionOutcome, DriverError> {
    let session = page_session(cdp, surface, url).await?;
    let object = if let Some(id) = node {
        ref_object(cdp, &session.id, id).await?
    } else {
        cdp.send_raw(
            "Runtime.evaluate",
            json!({"expression":"document.scrollingElement"}),
            Some(&session.id),
        )
        .await?
        .pointer("/result/objectId")
        .and_then(Value::as_str)
        .ok_or_else(|| DriverError::ActionFailed("no scroll target".into()))?
        .to_owned()
    };
    let invoke = |before: Value| {
        let args = json!({"objectId":object,"functionDeclaration":include_str!("control.js"),
            "arguments":[{"value":action},{"value":before}],"returnByValue":true,"userGesture":before.is_null()});
        cdp.send_raw("Runtime.callFunctionOn", args, Some(&session.id))
    };
    let response = invoke(Value::Null).await?;
    let before = &response["result"]["value"];
    match before["status"].as_str() {
        Some("verified") => {
            return Ok(ExecutionOutcome::Done(
                "requested state already active".into(),
            ))
        }
        Some("click") => {
            let id =
                node.ok_or_else(|| DriverError::ActionFailed("missing pointer target".into()))?;
            let fixed = before["x"].as_f64().zip(before["y"].as_f64());
            click_object(
                cdp,
                &session.id,
                id,
                &object,
                ClickOptions {
                    fixed,
                    ..Default::default()
                },
            )
            .await?;
        }
        Some("pending") => {}
        _ => {
            return Err(DriverError::ActionFailed(
                "unsupported or unavailable control".into(),
            ))
        }
    }
    let start = tokio::time::Instant::now();
    // Read immediately for synchronous controls. Only wait for delayed UI updates.
    loop {
        let after = invoke(before.clone())
            .await
            .map_err(|_| DriverError::Unverified("control lost after action".into()))?;
        if after["result"]["value"]["status"] == "verified" {
            tracing::info!(
                verification_ms = start.elapsed().as_millis(),
                "control state confirmed"
            );
            return Ok(ExecutionOutcome::Done("verified control state".into()));
        }
        if start.elapsed() >= std::time::Duration::from_millis(650) {
            tracing::warn!(
                verification_ms = start.elapsed().as_millis(),
                "control state unchanged"
            );
            return Err(DriverError::Unverified(
                "requested control state not observed".into(),
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

pub async fn click_ref_on_surface(
    cdp: &Browser,
    surface_id: &str,
    url: &str,
    backend_node_id: i64,
) -> Result<ExecutionOutcome, DriverError> {
    let guard = page_session(cdp, surface_id, url).await?;
    let session = &guard.id;
    let object = ref_object(cdp, session, backend_node_id).await?;
    click_live_link(cdp, session, backend_node_id, &object, None).await
}

pub(super) async fn click_live_link(
    cdp: &Browser,
    session: &str,
    backend_node_id: i64,
    object: &str,
    expected_href: Option<&str>,
) -> Result<ExecutionOutcome, DriverError> {
    let inspect = r#"function() {
            if (!this.isConnected || this.ownerDocument !== document || window !== top || this.disabled ||
                this.closest('[inert],[aria-disabled=true],[hidden]') || (this.form && this.type === 'submit')) return null;
            if (this.matches('[role="tab"][aria-selected]')) return {selected:this.getAttribute('aria-selected')};
            if (this.matches('[aria-expanded][aria-haspopup="menu"]')) return {menu:this.getAttribute('aria-expanded')};
            if (this.matches('a[href]') && this.protocol === 'https:' && !this.hasAttribute('download')
                && !this.username && !this.password && !document.querySelector('base[target]')
                && !/(?:delete|logout|signout|unsubscribe|checkout|purchase|confirm|authorize|revoke)/i.test(this.pathname)
                && (!this.target || this.target === '_self') && this.href !== location.href)
                return {href:this.href};
            return null;
        }"#;
    let before = read_ref(cdp, session, object, inspect).await?;
    if expected_href.is_some_and(|href| before["href"] != href) {
        return Err(DriverError::ActionFailed("content link changed".into()));
    }
    if before["selected"] == "true" || before["menu"] == "true" {
        return Ok(ExecutionOutcome::Done(
            "requested control already open".into(),
        ));
    }
    click_object(
        cdp,
        session,
        backend_node_id,
        object,
        ClickOptions {
            expected_href: before["href"].as_str(),
            preserve_viewport: expected_href.is_some(),
            ..Default::default()
        },
    )
    .await?;
    let until = tokio::time::Instant::now() + std::time::Duration::from_millis(800);
    loop {
        let changed = if let Some(url) = before["href"].as_str() {
            at_url(cdp, session, url).await
        } else {
            let after = read_ref(cdp, session, object, inspect)
                .await
                .map_err(|_| DriverError::Unverified("control lost after click".into()))?;
            (before["selected"] == "false" && after["selected"] == "true")
                || (before["menu"].is_string()
                    && after["menu"].is_string()
                    && before["menu"] != after["menu"])
        };
        if changed {
            return Ok(ExecutionOutcome::Done(
                "verified page navigation or control change".into(),
            ));
        }
        if tokio::time::Instant::now() >= until {
            return Err(DriverError::Unverified(
                "expected page change not observed".into(),
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }
}

pub async fn draft_ref_on_surface(
    cdp: &Browser,
    surface_id: &str,
    url: &str,
    backend_node_id: i64,
    text: &str,
) -> Result<ExecutionOutcome, DriverError> {
    let safe_text = sanitize_draft_text(text);
    if safe_text.is_empty() {
        return Err(DriverError::ActionFailed("empty draft".into()));
    }
    let session = page_session(cdp, surface_id, url).await?;
    let object = ref_object(cdp, &session.id, backend_node_id).await?;
    insert_verified(cdp, &session.id, Some(object), &safe_text).await?;
    Ok(ExecutionOutcome::Done(
        "verified draft insertion (not sent)".into(),
    ))
}

/// Pin the editable element across insertion. Read-back never moves focus.
pub(super) async fn insert_verified(
    cdp: &Browser,
    session: &str,
    object: Option<String>,
    text: &str,
) -> Result<(), DriverError> {
    insert_with_focus_check(
        cdp,
        session,
        object,
        text,
        "function(){this.focus();return this.getRootNode().activeElement===this}",
    )
    .await
}

pub(super) async fn insert_with_focus_check(
    cdp: &Browser,
    session: &str,
    object: Option<String>,
    text: &str,
    focus_check: &str,
) -> Result<(), DriverError> {
    let object = match object {
        Some(id) => id,
        None => cdp
            .send_raw(
                "Runtime.evaluate",
                json!({"expression":"document.activeElement"}),
                Some(session),
            )
            .await?
            .pointer("/result/objectId")
            .and_then(Value::as_str)
            .ok_or_else(|| DriverError::ActionFailed("no active editor".into()))?
            .to_owned(),
    };
    let inspect = include_str!("editor.js");
    let prepare = format!(
        "async function(){{const inspect=({inspect}); const before=inspect.call(this);
        if(before===null || !await ({focus_check}).call(this)) return null;
        return this.getRootNode().activeElement===this && inspect.call(this)===before && ({})(this) ? before : null}}",
        include_str!("viewport.js")
    );
    let before = read_ref(cdp, session, &object, &prepare).await?;
    cdp.send_raw("Input.insertText", json!({"text":text}), Some(session))
        .await
        .map_err(|_| DriverError::Unverified("text may have been inserted".into()))?;
    let after = read_ref(cdp, session, &object, inspect)
        .await
        .map_err(|_| DriverError::Unverified("editor lost after typing".into()))?;
    if before == after || !after.as_str().is_some_and(|v| v.contains(text)) {
        return Err(DriverError::Unverified("draft text not observed".into()));
    }
    Ok(())
}

/// Resolves the first matching organic selector to its `backendNodeId` and clicks via trusted pointer events.
pub async fn click_selector_on_surface(
    cdp: &Browser,
    surface_id: &str,
    selectors: &[String],
    skip_sponsored: bool,
) -> Result<ExecutionOutcome, DriverError> {
    cdp.focus(surface_id).await?;
    let session = ScopedSession::attach(cdp, surface_id).await?;
    let matched = click_selector_on_session(cdp, &session.id, selectors, skip_sponsored).await?;
    Ok(ExecutionOutcome::Done(format!(
        "clicked '{matched}' on {surface_id}"
    )))
}

async fn click_selector_on_session(
    cdp: &Browser,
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
                    return el;
                }}
            }}
            return null;
        }})()"#
    );

    let eval = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({ "expression": js, "returnByValue": false }),
            Some(session_id),
        )
        .await?;

    let object_id = eval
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

    let matched = read_ref(
        cdp,
        session_id,
        object_id,
        &format!("function(){{return {selectors_json}.find(s=>this.matches(s))}}"),
    )
    .await?;
    let selector = matched
        .as_str()
        .ok_or_else(|| DriverError::ActionFailed("selector changed".into()))?;
    click_object(
        cdp,
        session_id,
        backend_node_id,
        object_id,
        ClickOptions::default(),
    )
    .await?;
    Ok(selector.to_owned())
}

/// Compare and navigate in one browser task so a stale URL cannot switch
/// another repository or mail account. Only the fixed pattern builder supplies URLs.
pub(super) async fn navigate_section(
    cdp: &Browser,
    id: &str,
    source: &str,
    label: &str,
) -> Result<ExecutionOutcome, DriverError> {
    let target =
        crate::adapters::context::destination(source, label).ok_or(DriverError::StaleLayout)?;
    let session = ScopedSession::attach(cdp, id).await?;
    let expression=format!("location.href === {} && document.visibilityState === 'visible' && (location.href === {} || (location.assign({}),true))",json!(source),json!(target),json!(target));
    let result = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({"expression":expression,"returnByValue":true}),
            Some(&session.id),
        )
        .await
        .map_err(|_| DriverError::Unverified("navigation response lost".into()))?;
    if result["result"]["value"] == false {
        return Err(DriverError::StaleLayout);
    }
    let until = tokio::time::Instant::now() + std::time::Duration::from_millis(1500);
    loop {
        if at_url(cdp, &session.id, &target).await {
            return Ok(ExecutionOutcome::Done("verified section navigation".into()));
        }
        if tokio::time::Instant::now() >= until {
            return Err(DriverError::Unverified(
                "expected section not observed".into(),
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }
}

async fn at_url(cdp: &Browser, session: &str, url: &str) -> bool {
    cdp.send_raw(
        "Runtime.evaluate",
        json!({"expression":"location.href","returnByValue":true}),
        Some(session),
    )
    .await
    .ok()
    .is_some_and(|r| r["result"]["value"] == url)
}

#[cfg(test)]
mod tests {
    use super::*;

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
