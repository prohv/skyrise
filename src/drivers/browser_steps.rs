use super::*;
pub(super) struct BrowserSteps<'a>(pub &'a DriverRegistry);
impl Driver<Step> for BrowserSteps<'_> {
    async fn run(
        &self,
        step: &Step,
        pinned_surface_id: Option<&str>,
        ref_map: &mut RefMap,
    ) -> router::Result {
        match step {
            Step::Open {
                workspace, target, ..
            } if self.0.launch_only(*workspace) => {
                chrome_launch::open(&self.0.launchers[workspace], target)
                    .await
                    .map_err(|e| {
                        DriverError::Unavailable(format!("Chrome profile launch failed: {e}"))
                    })?;
                Ok((
                    None,
                    ExecutionOutcome::Done(format!("sent to Chrome profile {}", workspace.name())),
                ))
            }
            Step::Open {
                workspace,
                target,
                reuse_domain,
            } => {
                let cdp = self.0.browser(*workspace);
                let (sid, outcome) = cdp
                    .open_or_navigate(target, reuse_domain.as_deref())
                    .await?;
                Ok((Some(sid), outcome))
            }
            Step::Focus { surface_id } => {
                let (ws, _) = parse_surface_workspace(surface_id).ok_or_else(|| {
                    DriverError::NotFound(format!("invalid surface id: {surface_id}"))
                })?;
                {
                    let cdp = self.0.browser(ws);
                    let outcome = cdp.focus(surface_id).await?;
                    Ok((Some(surface_id.clone()), outcome))
                }
            }
            Step::Close { surface_id } => {
                let (ws, _) = parse_surface_workspace(surface_id).ok_or_else(|| {
                    DriverError::NotFound(format!("invalid surface id: {surface_id}"))
                })?;
                {
                    let cdp = self.0.browser(ws);
                    let outcome = cdp.close(surface_id).await?;
                    Ok((None, outcome))
                }
            }
            Step::Draft {
                workspace,
                surface_id,
                app_hint,
                text,
            } => {
                let target_ws = surface_id
                    .as_deref()
                    .or(pinned_surface_id)
                    .and_then(parse_surface_workspace)
                    .map(|(ws, _)| ws)
                    .unwrap_or(*workspace);
                {
                    let cdp = self.0.browser(target_ws);
                    let outcome = draft::insert_draft(
                        cdp,
                        surface_id.as_deref().or(pinned_surface_id),
                        app_hint.as_deref(),
                        text,
                    )
                    .await?;
                    Ok((pinned_surface_id.map(ToString::to_string), outcome))
                }
            }
            Step::Playback(action) => {
                let sid = pinned_surface_id
                    .ok_or_else(|| DriverError::NotFound("no pinned media tab".into()))?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound("invalid media tab".into()))?;
                let outcome = player::execute(self.0.browser(ws), sid, action).await?;
                Ok((Some(sid.to_string()), outcome))
            }
            Step::WaitFor { predicate } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("WaitFor requires a pinned surface".into())
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {sid}")))?;
                {
                    let cdp = self.0.browser(ws);
                    wait_for_condition(cdp, sid, predicate).await?;
                    Ok((
                        Some(sid.to_string()),
                        ExecutionOutcome::Done(format!("wait satisfied on {sid}")),
                    ))
                }
            }
            Step::ClickTarget {
                selectors,
                skip_sponsored,
            } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("ClickTarget requires a pinned surface".into())
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {sid}")))?;
                {
                    let cdp = self.0.browser(ws);
                    let outcome =
                        click_selector_on_surface(cdp, sid, selectors, *skip_sponsored).await?;
                    Ok((Some(sid.to_string()), outcome))
                }
            }
            Step::WhatsAppDraft { contact, text } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("WhatsAppDraft requires a pinned surface".into())
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {sid}")))?;
                {
                    let cdp = self.0.browser(ws);
                    let outcome = draft::whatsapp_draft(cdp, sid, contact, text).await?;
                    Ok((Some(sid.to_string()), outcome))
                }
            }
            Step::Control { ref_id, action } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("control requires a pinned tab".into())
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound("invalid tab".into()))?;
                let node = ref_map.get(ref_id).map(|r| r.backend_node_id);
                if node.is_none()
                    && !(ref_id == "@page"
                        && matches!(action, crate::types::ControlAction::Scroll(_)))
                {
                    return Err(DriverError::ActionFailed("stale control".into()));
                }
                let outcome = act::control_on_surface(
                    self.0.browser(ws),
                    sid,
                    ref_map.url_for(sid)?,
                    node,
                    action,
                )
                .await?;
                Ok((Some(sid.to_owned()), outcome))
            }
            Step::Interact { source, action } => {
                let sid = pinned_surface_id
                    .ok_or_else(|| DriverError::NotFound("no pinned interaction tab".into()))?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound("invalid interaction tab".into()))?;
                let result = interact::execute(self.0.browser(ws), sid, source, action).await?;
                Ok((Some(sid.to_owned()), result))
            }
            Step::NavigateSection { source, label } => {
                let sid = pinned_surface_id
                    .ok_or_else(|| DriverError::NotFound("no pinned navigation tab".into()))?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound("invalid navigation tab".into()))?;
                let result = act::navigate_section(self.0.browser(ws), sid, source, label).await?;
                Ok((Some(sid.to_owned()), result))
            }
            Step::OpenItem { page, index, item } => {
                let sid = pinned_surface_id
                    .ok_or_else(|| DriverError::NotFound("no pinned content tab".into()))?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound("invalid content tab".into()))?;
                let result =
                    content::open(self.0.browser(ws), sid, page, *index, item, ref_map).await?;
                Ok((Some(sid.to_owned()), result))
            }
            Step::ClickRef { ref_id } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("ClickRef requires a pinned surface".into())
                })?;
                let ax_ref = ref_map.get(ref_id).cloned().ok_or_else(|| {
                    DriverError::ActionFailed(format!("stale or unknown ref '{ref_id}'"))
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {sid}")))?;
                {
                    let cdp = self.0.browser(ws);
                    let outcome = click_ref_on_surface(
                        cdp,
                        sid,
                        ref_map.url_for(sid)?,
                        ax_ref.backend_node_id,
                    )
                    .await?;
                    Ok((Some(sid.to_string()), outcome))
                }
            }
            Step::DraftRef { ref_id, text } => {
                let sid = pinned_surface_id.ok_or_else(|| {
                    DriverError::ActionFailed("DraftRef requires a pinned surface".into())
                })?;
                let ax_ref = ref_map.get(ref_id).cloned().ok_or_else(|| {
                    DriverError::ActionFailed(format!("stale or unknown ref '{ref_id}'"))
                })?;
                let (ws, _) = parse_surface_workspace(sid)
                    .ok_or_else(|| DriverError::NotFound(format!("invalid surface id: {sid}")))?;
                {
                    let cdp = self.0.browser(ws);
                    let outcome = draft_ref_on_surface(
                        cdp,
                        sid,
                        ref_map.url_for(sid)?,
                        ax_ref.backend_node_id,
                        text,
                    )
                    .await?;
                    Ok((Some(sid.to_string()), outcome))
                }
            }
            Step::Parallel(_) | Step::Windows(_) | Step::Unknown { .. } | Step::Media { .. } => {
                Err(DriverError::Unavailable("expected browser action".into()))
            }
        }
    }
}
