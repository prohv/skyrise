//! One viewport read for content goals. Resolve only the chosen node at action time.
use serde::Deserialize;
use serde_json::json;

use super::act::{click_live_link, page_session};
use super::cdp::{CdpBrowserDriver, ScopedSession};
use crate::error::DriverError;
use crate::types::{ContentItem, ExecutionOutcome};

const SCRIPT: &str = include_str!("content.js");

#[derive(Debug, Deserialize)]
pub struct Snapshot {
    pub url: String,
    pub items: Vec<ContentItem>,
}

pub async fn snapshot(cdp: &CdpBrowserDriver, id: &str) -> Result<Snapshot, DriverError> {
    let session = ScopedSession::attach(cdp, id).await?;
    let mut result = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({"expression":format!("{SCRIPT}()"), "returnByValue":true}),
            Some(&session.id),
        )
        .await?;
    serde_json::from_value(result["result"]["value"].take())
        .map_err(|_| DriverError::ActionFailed("content unavailable on this page".into()))
}

pub async fn open(
    cdp: &CdpBrowserDriver,
    id: &str,
    page: &str,
    index: usize,
    item: &ContentItem,
) -> Result<ExecutionOutcome, DriverError> {
    if !crate::policy::allowed_item(page, item) {
        return Err(DriverError::ActionFailed(
            "content destination rejected".into(),
        ));
    }
    let session = page_session(cdp, id, page).await?;
    let mut expected = json!(item);
    expected["page"] = json!(page);
    expected["index"] = json!(index);
    let result = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({"expression":format!("{SCRIPT}({expected})")}),
            Some(&session.id),
        )
        .await?;
    let object = result
        .pointer("/result/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| DriverError::NotFound("content moved or changed".into()))?;
    let node = cdp
        .send_raw(
            "DOM.describeNode",
            json!({"objectId":object,"depth":0}),
            Some(&session.id),
        )
        .await?;
    let backend = node
        .pointer("/node/backendNodeId")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| DriverError::NotFound("content node disappeared".into()))?;
    click_live_link(cdp, &session.id, backend, object, Some(&item.href)).await
}
