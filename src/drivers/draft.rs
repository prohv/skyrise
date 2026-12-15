use serde_json::{json, Value};

use crate::drivers::cdp::{parse_surface_workspace, CdpBrowserDriver};
use crate::error::DriverError;
use crate::types::{ExecutionOutcome, Surface};

/// Inserts `text` into a supported composer WITHOUT submitting/pressing Enter (Section 8.3).
pub async fn insert_draft(
    cdp: &CdpBrowserDriver,
    surface_id: Option<&str>,
    app_hint: Option<&str>,
    text: &str,
) -> Result<ExecutionOutcome, DriverError> {
    let surfaces = cdp.list_surfaces().await;
    let target = resolve_target_surface(&surfaces, surface_id, app_hint)?;

    // Always bring the target tab to focus first.
    cdp.focus(&target.id).await?;

    let (_, raw_target_id) = parse_surface_workspace(&target.id)
        .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {}", target.id)))?;

    let attach_res = cdp
        .send_raw(
            "Target.attachToTarget",
            json!({ "targetId": raw_target_id, "flatten": true }),
            None,
        )
        .await?;

    let session_id = attach_res
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| DriverError::ActionFailed("Target.attachToTarget missing sessionId".into()))?
        .to_string();

    let result = insert_into_session(cdp, &session_id, &target.location, app_hint, text).await;

    // Always detach the flattened target session.
    let _ = cdp
        .send_raw(
            "Target.detachFromTarget",
            json!({ "sessionId": session_id }),
            None,
        )
        .await;

    result?;
    Ok(ExecutionOutcome::Done(format!(
        "draft inserted into {} (not sent)",
        target.id
    )))
}

async fn insert_into_session(
    cdp: &CdpBrowserDriver,
    session_id: &str,
    location: &str,
    app_hint: Option<&str>,
    text: &str,
) -> Result<(), DriverError> {
    let selectors = composer_selectors(app_hint, location);
    if selectors.is_empty() {
        return Err(DriverError::ActionFailed(
            "Could not locate input box; tab focused for manual typing".into(),
        ));
    }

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
                if (active === el || el.contains(active)) {{
                    return true;
                }}
            }}
            return false;
        }})()"#
    );

    let eval_res = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({ "expression": js, "returnByValue": true }),
            Some(session_id),
        )
        .await?;

    let focused = eval_res
        .pointer("/result/value")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if !focused {
        return Err(DriverError::ActionFailed(
            "Could not locate or focus editable input box; tab focused for manual typing".into(),
        ));
    }

    let safe_text = sanitize_draft_text(text);
    if safe_text.is_empty() {
        return Err(DriverError::ActionFailed(
            "Draft text is empty after control-character sanitization".into(),
        ));
    }

    // Input.insertText is safer than .innerText on React/contenteditable editors.
    // STRICT RULE: Never press Enter or dispatch a submit event.
    cdp.send_raw(
        "Input.insertText",
        json!({ "text": safe_text }),
        Some(session_id),
    )
    .await?;

    Ok(())
}

/// Replaces newlines with spaces and strips ASCII control chars so `Input.insertText` cannot submit.
pub fn sanitize_draft_text(text: &str) -> String {
    let collapsed = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
    collapsed
        .chars()
        .filter(|c| !c.is_ascii_control())
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn composer_selectors(app_hint: Option<&str>, location: &str) -> &'static [&'static str] {
    let hint = app_hint.unwrap_or("").to_ascii_lowercase();
    let loc = location.to_ascii_lowercase();

    if hint.contains("whatsapp") || loc.contains("web.whatsapp.com") {
        &[
            r#"div[contenteditable="true"][data-tab="10"]"#,
            r#"footer div[contenteditable="true"][role="textbox"]"#,
            r#"div[contenteditable="true"][aria-placeholder*="message" i]"#,
        ]
    } else if hint.contains("gemini") || loc.contains("gemini.google.com") {
        &[
            r#"div.ql-editor[contenteditable="true"]"#,
            r#"rich-textarea div[contenteditable="true"]"#,
        ]
    } else if hint.contains("chatgpt") || loc.contains("chatgpt.com") {
        &["#prompt-textarea"]
    } else if hint.contains("gmail") || loc.contains("mail.google.com") {
        &[r#"div[aria-label="Message Body"][contenteditable="true"]"#]
    } else {
        &[]
    }
}

fn resolve_target_surface<'a>(
    surfaces: &'a [Surface],
    surface_id: Option<&str>,
    app_hint: Option<&str>,
) -> Result<&'a Surface, DriverError> {
    if let Some(sid) = surface_id {
        if let Some(found) = surfaces.iter().find(|s| s.id == sid) {
            return Ok(found);
        }
    }

    if let Some(hint) = app_hint {
        let needle = hint.trim().to_ascii_lowercase();
        let domain_hint = match needle.as_str() {
            "whatsapp" => "web.whatsapp.com",
            "gemini" => "gemini.google.com",
            "chatgpt" => "chatgpt.com",
            "gmail" => "mail.google.com",
            other => other,
        };
        if let Some(found) = surfaces.iter().find(|s| {
            s.location.to_ascii_lowercase().contains(domain_hint)
                || s.title.to_ascii_lowercase().contains(&needle)
        }) {
            return Ok(found);
        }
    }

    Err(DriverError::NotFound(
        "No matching open surface found for draft".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Workspace;

    #[test]
    fn maps_composer_selectors() {
        assert!(!composer_selectors(Some("whatsapp"), "").is_empty());
        assert_eq!(
            composer_selectors(None, "https://chatgpt.com/c/123"),
            &["#prompt-textarea"]
        );
        assert!(composer_selectors(Some("unknown"), "https://example.com").is_empty());
    }

    #[test]
    fn sanitizes_newlines_and_control_chars_from_draft_text() {
        assert_eq!(
            sanitize_draft_text("hello\r\nworld\nnext\x07line\t!"),
            "hello world nextline!"
        );
        assert_eq!(sanitize_draft_text("\n\r\x1b"), "");
    }

    #[test]
    fn resolves_surface_by_id_or_hint() {
        let surfaces = vec![Surface {
            id: "personal:1".into(),
            workspace: Workspace::Personal,
            title: "WhatsApp".into(),
            location: "https://web.whatsapp.com/".into(),
            active: false,
        }];
        assert_eq!(
            resolve_target_surface(&surfaces, None, Some("whatsapp"))
                .unwrap()
                .id,
            "personal:1"
        );
        assert_eq!(
            resolve_target_surface(&surfaces, Some("personal:1"), None)
                .unwrap()
                .id,
            "personal:1"
        );
    }
}
