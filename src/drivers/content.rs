//! One viewport read for content goals. Resolve only the chosen node at action time.
use serde::Deserialize;
use serde_json::json;

use std::sync::Arc;

use super::act::click_live_link;
use super::cdp::{CdpBrowserDriver, ScopedSession};
use super::observe::RefMap;
use crate::error::DriverError;
use crate::types::{ContentItem, ExecutionOutcome};

const SCRIPT: &str = include_str!("content.js");

#[derive(Debug, Default, Deserialize)]
pub struct Snapshot {
    pub url: String,
    pub items: Vec<ContentItem>,
    pub inspected: usize,
    pub incomplete: bool,
    pub rtl: bool,
}

pub(super) struct LiveContent {
    pub(super) session: ScopedSession,
    pub(super) root: String,
    pub(super) tab: String,
}

impl std::fmt::Debug for LiveContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveContent")
    }
}

pub async fn snapshot(cdp: &CdpBrowserDriver, id: &str) -> Result<(Snapshot, RefMap), DriverError> {
    inspect(cdp, id, serde_json::Value::Null).await
}

pub async fn links(
    cdp: &CdpBrowserDriver,
    id: &str,
    label: &str,
    channel: bool,
    exact: bool,
) -> Result<(Snapshot, RefMap), DriverError> {
    inspect(
        cdp,
        id,
        json!({"label":label,"channel":channel,"section":!exact}),
    )
    .await
}

pub(super) async fn inspect(
    cdp: &CdpBrowserDriver,
    id: &str,
    options: serde_json::Value,
) -> Result<(Snapshot, RefMap), DriverError> {
    capture(cdp, id, format!("{SCRIPT}({options})")).await
}

pub(super) async fn capture<T: serde::de::DeserializeOwned>(
    cdp: &CdpBrowserDriver,
    id: &str,
    expression: String,
) -> Result<(T, RefMap), DriverError> {
    let session = ScopedSession::attach(cdp, id).await?;
    let result = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({"expression":expression}),
            Some(&session.id),
        )
        .await?;
    let unavailable = || DriverError::ActionFailed("content unavailable on this page".into());
    let root = result
        .pointer("/result/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(unavailable)?
        .to_owned();
    let mut result = cdp
        .send_raw(
            "Runtime.callFunctionOn",
            json!({"objectId":root,"functionDeclaration":"function(){return this.data}","returnByValue":true}),
            Some(&session.id),
        )
        .await?;
    let snapshot =
        serde_json::from_value(result["result"]["value"].take()).map_err(|_| unavailable())?;
    let mut refs = RefMap::default();
    refs.content = Some(Arc::new(LiveContent {
        session,
        root,
        tab: id.to_owned(),
    }));
    Ok((snapshot, refs))
}

pub async fn open(
    cdp: &CdpBrowserDriver,
    id: &str,
    page: &str,
    index: usize,
    item: &ContentItem,
    refs: &RefMap,
) -> Result<ExecutionOutcome, DriverError> {
    if !crate::policy::allowed_item(page, item) {
        return Err(DriverError::ActionFailed(
            "content destination rejected".into(),
        ));
    }
    let (session, backend, object) = pinned(cdp, id, index, refs).await?;
    click_live_link(cdp, session, backend, &object, Some(&item.href)).await
}

pub(super) async fn pinned<'a>(
    cdp: &CdpBrowserDriver,
    id: &str,
    index: usize,
    refs: &'a RefMap,
) -> Result<(&'a str, i64, String), DriverError> {
    let live = refs
        .content
        .as_ref()
        .filter(|live| live.tab == id)
        .ok_or_else(|| DriverError::NotFound("content scope expired".into()))?;
    let session = &live.session.id;
    let focused = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({"expression":"document.hasFocus()", "returnByValue":true}),
            Some(session),
        )
        .await?;
    if focused["result"]["value"] != true {
        cdp.focus(id).await?;
    }
    let result = cdp
        .send_raw(
            "Runtime.callFunctionOn",
            json!({"objectId":live.root,"functionDeclaration":"function(index){return this.pick(index)}",
                   "arguments":[{"value":index}]}),
            Some(session),
        )
        .await?;
    let object = result
        .pointer("/result/objectId")
        .and_then(|v| v.as_str())
        .ok_or(DriverError::StaleLayout)?;
    let node = cdp
        .send_raw(
            "DOM.describeNode",
            json!({"objectId":object,"depth":0}),
            Some(session),
        )
        .await?;
    let backend = node
        .pointer("/node/backendNodeId")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| DriverError::NotFound("content node disappeared".into()))?;
    Ok((session, backend, object.to_owned()))
}
