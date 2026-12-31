//! On-demand, in-memory browser capture. No bytes are returned for an uncertain page.
use crate::drivers::browser::BrowserDriver as _;
use serde::Deserialize;
use serde_json::{json, Value};

use super::content::LiveContent;
use super::observe::RefMap;
use crate::error::DriverError;
use crate::types::Bounds;

pub const MAX_TILES: usize = 16;
const MAX_CAPTURE_BASE64: usize = 4_000_000;
const CHECK: &str = include_str!("vision_check.js");
const SHEET: &str = include_str!("vision_sheet.js");

#[derive(Deserialize, PartialEq)]
struct CaptureState {
    #[serde(default)]
    masks: Vec<[f64; 4]>,
    generation: f64,
    scroll_x: f64,
    scroll_y: f64,
    width: i32,
    height: i32,
    dpr: f64,
}

#[derive(Deserialize)]
pub struct Sheet {
    pub image: String,
    pub width: u16,
    pub height: u16,
}

fn denied() -> DriverError {
    DriverError::ActionFailed("visual capture unavailable or unsafe on this page".into())
}

fn enclosing(bounds: &[Bounds], width: i32, height: i32) -> Option<Bounds> {
    if !(1..=MAX_TILES).contains(&bounds.len()) {
        return None;
    }
    let mut left = width;
    let mut top = height;
    let mut right = 0;
    let mut bottom = 0;
    for b in bounds {
        let x2 = b.x.checked_add(b.width)?;
        let y2 = b.y.checked_add(b.height)?;
        if b.x < 0 || b.y < 0 || b.width < 32 || b.height < 24 || x2 > width || y2 > height {
            return None;
        }
        left = left.min(b.x);
        top = top.min(b.y);
        right = right.max(x2);
        bottom = bottom.max(y2);
    }
    Some(Bounds {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

async fn unchanged(live: &LiveContent) -> Result<(), DriverError> {
    let result = live
        .session
        .cdp
        .send_raw(
            "Runtime.callFunctionOn",
            json!({
                "objectId":live.root, "functionDeclaration":"function(){return this.unchanged()}",
                "returnByValue":true,
            }),
            Some(&live.session.id),
        )
        .await?;
    if result["result"]["value"] == true {
        Ok(())
    } else {
        Err(DriverError::StaleLayout)
    }
}

pub async fn contact_sheet(
    refs: &RefMap,
    tab: &str,
    page: &str,
    bounds: &[Bounds],
) -> Result<Sheet, DriverError> {
    capture(refs, tab, page, Some(bounds), &[]).await
}

pub async fn viewport(
    refs: &RefMap,
    tab: &str,
    page: &str,
    marks: &[Bounds],
) -> Result<Sheet, DriverError> {
    capture(refs, tab, page, None, marks).await
}

async fn capture(
    refs: &RefMap,
    tab: &str,
    page: &str,
    tiles: Option<&[Bounds]>,
    marks: &[Bounds],
) -> Result<Sheet, DriverError> {
    let live = refs
        .content
        .as_ref()
        .filter(|live| live.tab == tab)
        .ok_or_else(denied)?;
    let cdp = &live.session.cdp;
    let session = Some(live.session.id.as_str());
    let tree = cdp
        .send_raw("Page.getFrameTree", json!({}), session)
        .await?;
    let frame = &tree["frameTree"]["frame"];
    if frame["url"] != page {
        return Err(denied());
    }
    let context = cdp
        .send_raw(
            "Page.createIsolatedWorld",
            json!({
                "frameId":frame["id"].as_str().ok_or_else(denied)?, "worldName":"skyrise-visual",
            }),
            session,
        )
        .await?["executionContextId"]
        .as_i64()
        .ok_or_else(denied)?;
    let guard = format!("{CHECK}({}, {})", json!(page), tiles.is_none());
    let read_state = || async {
        let mut result = cdp
            .send_raw(
                "Runtime.evaluate",
                json!({
                    "expression":guard,"contextId":context,"returnByValue":true,
                }),
                session,
            )
            .await?;
        serde_json::from_value::<CaptureState>(result["result"]["value"].take())
            .map_err(|_| denied())
    };
    unchanged(live).await?;
    let before = read_state().await?;
    // The image sheet exports only the selected crops. Never include a
    // crop that touches a mask, even at fractional CSS pixel boundaries.
    if let Some(items) = tiles {
        for b in items {
            if before.masks.iter().any(|&[x, y, w, h]| {
                f64::from(b.x) < x + w + 5.
                    && f64::from(b.y) < y + h + 5.
                    && f64::from(b.x) + f64::from(b.width) > x - 5.
                    && f64::from(b.y) + f64::from(b.height) > y - 5.
            }) {
                return Err(denied());
            }
        }
    }
    let (clip, bounds, script) = match tiles {
        Some(bounds) => (
            enclosing(bounds, before.width, before.height).ok_or_else(denied)?,
            bounds,
            SHEET,
        ),
        None => (
            Bounds {
                x: 0,
                y: 0,
                width: before.width,
                height: before.height,
            },
            marks,
            include_str!("vision_marks.js"),
        ),
    };
    let limit = if tiles.is_some() {
        1200.0
    } else if bounds.len() > 16 {
        1280.0
    } else {
        960.0
    };
    let scale = (limit / f64::from(clip.width.max(clip.height))).min(1.0);
    let start = std::time::Instant::now();
    tracing::debug!(target:"skyrise::stages", screenshots = 1, "visual capture requested");
    let mut response = cdp.send_raw("Page.captureScreenshot", json!({
        "format":"jpeg", "quality":85, "captureBeyondViewport":false,
        "clip":{"x":before.scroll_x + f64::from(clip.x), "y":before.scroll_y + f64::from(clip.y),
            "width":clip.width,"height":clip.height,"scale":scale},
    }), session).await.map_err(|_| denied())?;
    if before != read_state().await? {
        tracing::debug!(target:"skyrise::stages", rejection = "viewport_changed", "visual capture discarded");
        return Err(DriverError::StaleLayout);
    }
    unchanged(live).await?;
    let Value::String(capture) = response["data"].take() else {
        return Err(denied());
    };
    if capture.len() > MAX_CAPTURE_BASE64 {
        return Err(denied());
    }
    let capture_ms = start.elapsed().as_millis();
    let draw = std::time::Instant::now();
    let mut response = cdp
        .send_raw(
            "Runtime.callFunctionOn",
            json!({
                "functionDeclaration":script,"executionContextId":context,
                "arguments":[{"value":capture},{"value":clip},{"value":bounds},{"value":before.masks}],
                "awaitPromise":true,"returnByValue":true,
            }),
            session,
        )
        .await
        .map_err(|_| denied())?;
    let value = response["result"]["value"].take();
    if !value["image"].is_string() {
        tracing::debug!(target:"skyrise::stages", rejection = "sheet_geometry",
            capture_width = value["width"].as_u64(), capture_height = value["height"].as_u64(),
            clip_width = clip.width, clip_height = clip.height, "visual capture discarded");
        return Err(denied());
    }
    let sheet: Sheet = serde_json::from_value(value).map_err(|_| denied())?;
    if sheet.image.len() > 1_000_000 || !sheet.image.starts_with("data:image/jpeg;base64,") {
        return Err(denied());
    }
    tracing::debug!(target:"skyrise::stages", capture_ms = start.elapsed().as_millis(),
        width = sheet.width, height = sheet.height, encoded_bytes = sheet.image.len(), coverage = bounds.len(),
        "visual contact sheet ready");
    if tiles.is_none() {
        tracing::info!(
            capture_ms,
            annotate_ms = draw.elapsed().as_millis(),
            width = sheet.width,
            height = sheet.height,
            marks = bounds.len(),
            "vision image"
        );
    }
    Ok(sheet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_encloses_each_visible_picture_and_rejects_invalid_geometry() {
        let a = Bounds {
            x: 5,
            y: 20,
            width: 130,
            height: 80,
        };
        let b = Bounds {
            x: 200,
            y: 15,
            width: 100,
            height: 140,
        };
        assert_eq!(
            enclosing(&[a, b], 400, 300),
            Some(Bounds {
                x: 5,
                y: 15,
                width: 295,
                height: 140
            })
        );
        assert!(enclosing(&[a, b], 299, 300).is_none());
        assert!(enclosing(&[a; MAX_TILES + 1], 400, 300).is_none());
        assert!(enclosing(&[Bounds { y: -1, ..a }], 400, 300).is_none());
    }
}
