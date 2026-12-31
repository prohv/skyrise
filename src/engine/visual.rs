use super::{Engine, EngineState};
use crate::drivers::browser::BrowserDriver as _;
use crate::{
    drivers::{
        dom::{self, Prediction},
        vision,
    },
    input::foreground::Foreground,
    types::Workspace,
};
use std::time::{Duration, Instant};
use tracing::info;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum VisionMode {
    Off,
    Auto,
    Always,
    Shadow,
}

impl Engine {
    pub fn set_vision(&mut self, mode: VisionMode) -> bool {
        if !self
            .planner
            .enable_local_images(&self.config.planner, mode != VisionMode::Off)
        {
            return false;
        }
        self.vision_mode = mode;
        self.status = match mode {
            VisionMode::Off => "Vision off",
            VisionMode::Auto => "Vision auto",
            VisionMode::Always => "Vision always",
            VisionMode::Shadow => "Vision shadow",
        };
        info!(mode=?mode,"vision mode");
        true
    }

    pub(super) fn vision_command(&mut self, text: &str) -> bool {
        let lower = text.trim().to_ascii_lowercase();
        let Some(arg) = lower.strip_prefix("/vision ") else {
            return false;
        };
        match <VisionMode as clap::ValueEnum>::from_str(arg.trim(), true) {
            Ok(mode) if !self.llm_only && self.set_vision(mode) => {}
            _ => {
                self.status = "Check vision mode or endpoint";
                tracing::warn!("invalid vision mode or endpoint");
            }
        }
        self.state = EngineState::Idle;
        true
    }

    // Shadow and always run a separate bounded probe. A slow diagnostic must
    // not consume the ordinary command's inference or execution budget.
    pub(super) async fn preview_command(
        &mut self,
        text: &str,
        origin: Option<&Foreground>,
        ws: Option<Workspace>,
    ) {
        if !matches!(self.vision_mode, VisionMode::Always | VisionMode::Shadow) {
            return;
        }
        let started = Instant::now();
        let limit =
            Duration::from_millis(self.config.general.command_limits.visual_ms.clamp(1, 60000));
        let work = async {
            let (workspace, id, url) =
                if let Some(w) = origin.filter(|w| ws.is_none_or(|s| s == w.workspace)) {
                    let (id, url) = w.target().ok_or("missing pin")?;
                    w.verify(&self.drivers, id).await.map_err(|_| "stale pin")?;
                    (w.workspace, id.to_string(), url.to_string())
                } else {
                    let workspace = ws.unwrap_or(self.config.general.default_workspace);
                    let tabs = self.drivers.browser(workspace).list_surfaces().await;
                    let mut visible = None;
                    for tab in tabs.iter().filter(|t| t.location.starts_with("https://")) {
                        if crate::drivers::observe::foreground_rank(
                            self.drivers.browser(workspace),
                            &tab.id,
                        )
                        .await
                        .map_err(|_| "tab unavailable")?
                            > 0
                        {
                            if visible.is_some() {
                                return Err("multiple visible tabs");
                            }
                            visible = Some(tab);
                        }
                    }
                    let t = visible.ok_or("no visible HTTPS tab")?;
                    (workspace, t.id.clone(), t.location.clone())
                };
            self.predict_page(text, workspace, &id, &url).await
        };
        let result = tokio::time::timeout(limit, work)
            .await
            .unwrap_or(Err("vision deadline"));
        let ms = started.elapsed().as_millis();
        self.vision_ms = Some(ms);
        match result {
            Ok(pred) => {
                self.prediction = Some(pred);
                info!(mode=?self.vision_mode,vision_ms=ms,"vision probe complete");
            }
            Err(reason) => {
                info!(mode=?self.vision_mode,vision_ms=ms,reason,"vision skipped");
            }
        }
    }

    pub(super) async fn predict_page(
        &mut self,
        text: &str,
        workspace: Workspace,
        id: &str,
        url: &str,
    ) -> Result<Prediction, &'static str> {
        if !url.starts_with("https://") {
            return Err("HTTPS required");
        }
        // A field selection never needs the text the user wants to insert.
        let lower = text.trim().to_ascii_lowercase();
        let (body, _) = crate::tier0::extract_workspace_override(&lower);
        let text = if body.starts_with("type ") {
            let (_, field) = body.rsplit_once(" into ").ok_or("private input")?;
            field
        } else {
            crate::intent::contextual_label(body)
                .or_else(|| body.strip_prefix("click on "))
                .or_else(|| body.strip_prefix("click "))
                .or_else(|| body.strip_prefix("focus "))
                .unwrap_or(body)
        };
        let cdp = self.drivers.browser(workspace);
        let started = Instant::now();
        let (ready, inspection) = tokio::join!(self.planner.vision_ready(), dom::inspect(cdp, id));
        if !ready {
            return Err("local vision model unavailable");
        }
        let dom_ms = started.elapsed().as_millis();
        let mut inspection = inspection;
        let mut retry = true;
        let (ctx, refs, ids, controls, sheet) = loop {
            let (ctx, refs) = inspection.map_err(|_| "DOM unavailable")?;
            if ctx.url != url {
                return Err("stale page");
            }
            let (ids, bounds, controls) = ctx.marks(text).ok_or("incomplete DOM")?;
            match vision::viewport(&refs, id, url, &bounds).await {
                Ok(sheet) => break (ctx, refs, ids, controls, sheet),
                Err(crate::error::DriverError::StaleLayout) if retry => {
                    retry = false;
                    inspection = dom::inspect(cdp, id).await;
                }
                Err(crate::error::DriverError::StaleLayout) => return Err("page moving"),
                Err(_) => return Err("capture blocked"),
            }
        };
        let prepare_ms = started.elapsed().as_millis();
        let inference = Instant::now();
        let mark = self
            .planner
            .pick_mark(text, sheet.image, &controls, ids.len())
            .await
            .map_err(|_| "invalid vision response")?;
        let choice = mark.checked_sub(1).and_then(|n| ids.get(n)).copied();
        info!(
            dom_ms,
            prepare_ms,
            inference_ms = inference.elapsed().as_millis(),
            mark,
            element_id = choice.map(|i| i + 1),
            "vision prediction"
        );
        Ok(Prediction {
            tab: id.to_owned(),
            ctx,
            refs,
            choice,
        })
    }
}
