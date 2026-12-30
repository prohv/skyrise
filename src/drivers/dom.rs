//! Command-scoped interaction context. Scores rank evidence, not probabilities.
use super::{
    cdp::CdpBrowserDriver,
    content,
    observe::{AxRef, ControlState, PageSnapshot, RefMap},
};
use crate::{
    error::DriverError,
    types::{Bounds, ContentItem, ItemKind, Step, Tier2ActionDto, Tier2ActionKind as Action},
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct Evidence {
    source: String,
    text: String,
    weight: u8,
}
#[derive(Deserialize, Serialize)]
struct Element {
    id: usize,
    role: String,
    evidence: Vec<Evidence>,
    region: String,
    bounds: Bounds,
    #[serde(skip_serializing)]
    href: Option<String>,
    expanded: Option<bool>,
    selected: Option<bool>,
    popup: bool,
    blocked: bool,
    focused: bool,
}
#[derive(Deserialize, Serialize)]
pub struct Context {
    #[serde(skip_serializing)]
    pub url: String,
    rows: Vec<Element>,
    rejected: serde_json::Value,
    incomplete: bool,
    visited: usize,
}
pub async fn inspect(cdp: &CdpBrowserDriver, id: &str) -> Result<(Context, RefMap), DriverError> {
    let script = format!(
        "{}({})",
        include_str!("dom.js"),
        include_str!("viewport.js")
    );
    let (mut ctx, refs): (Context, RefMap) = content::capture(cdp, id, script).await?;
    if let Some(live) = refs.content.as_deref() {
        // Keep expensive computed accessibility lookups off the normal labelled path.
        use futures_util::{stream, StreamExt};
        let ids: Vec<_> = ctx
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.evidence.iter().all(|e| e.weight < 85))
            .map(|(i, _)| i)
            .take(16)
            .collect();
        let names = stream::iter(ids)
            .map(|i| async move { (i, accessible_name(cdp, live, i).await) })
            .buffer_unordered(4)
            .collect::<Vec<_>>()
            .await;
        for (i, name) in names {
            if let Some(text) = name {
                ctx.rows[i].evidence.insert(
                    0,
                    Evidence {
                        source: "accessibility".into(),
                        text,
                        weight: 100,
                    },
                );
            }
        }
    }
    Ok((ctx, refs))
}

async fn accessible_name(
    cdp: &CdpBrowserDriver,
    live: &content::LiveContent,
    index: usize,
) -> Option<String> {
    use serde_json::json;
    let session = Some(live.session.id.as_str());
    let result = cdp
        .send_raw(
            "Runtime.callFunctionOn",
            json!({
                "objectId":live.root,"functionDeclaration":"function(i){return this.candidate(i)}",
                "arguments":[{"value":index}]
            }),
            session,
        )
        .await
        .ok()?;
    let object = result.pointer("/result/objectId")?.as_str()?;
    let tree = cdp
        .send_raw(
            "Accessibility.getPartialAXTree",
            json!({"objectId":object,"fetchRelatives":false}),
            session,
        )
        .await
        .ok()?;
    let node = tree.pointer("/nodes/0")?;
    if node["ignored"] == true {
        return None;
    }
    let name = node.pointer("/name/value")?.as_str()?.trim();
    (!name.is_empty() && name.chars().count() < 120).then(|| name.to_owned())
}

fn normalize(text: &str) -> String {
    let s = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let s = ["view your ", "view my ", "your ", "my ", "the "]
        .iter()
        .find_map(|p| s.strip_prefix(p))
        .unwrap_or(&s);
    s.strip_suffix(" page").unwrap_or(s).to_owned()
}

#[derive(Default, PartialEq)]
pub enum Operation {
    #[default]
    Open,
    Focus,
    Type(String),
}

impl Context {
    fn choose(&self, label: &str, op: &Operation) -> Result<usize, &'static str> {
        if self.incomplete {
            return Err("no unique navigation link");
        }
        let query = normalize(label);
        let mut best: Option<(usize, u8)> = None;
        if query.is_empty() {
            return Err("no matching section");
        }
        for (i, row) in self.rows.iter().enumerate() {
            if *op != Operation::Open && !matches!(row.role.as_str(), "textbox" | "searchbox") {
                continue;
            }
            let Some(score) = row
                .evidence
                .iter()
                .filter(|e| e.weight >= 85 && normalize(&e.text) == query)
                .map(|e| e.weight)
                .max()
            else {
                continue;
            };
            if let Some((j, _)) = best {
                if row.href.is_none() || row.href != self.rows[j].href {
                    return Err("no unique navigation link");
                }
            }
            if best.is_none_or(|(_, old)| score > old) {
                best = Some((i, score))
            }
        }
        best.map(|(i, _)| i).ok_or("no matching section")
    }
}

pub async fn resolve(
    cdp: &CdpBrowserDriver,
    id: &str,
    url: &str,
    label: &str,
    op: &Operation,
) -> Result<Result<(Step, RefMap), &'static str>, DriverError> {
    let (ctx, refs) = inspect(cdp, id).await?;
    if ctx.url != url {
        return Err(DriverError::StaleLayout);
    }
    let i = match ctx.choose(label, op) {
        Ok(i) => i,
        Err(reason) => return Ok(Err(reason)),
    };
    let row = &ctx.rows[i];
    let name = row
        .evidence
        .iter()
        .filter(|e| e.weight >= 85)
        .map(|e| e.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(href) = &row.href {
        let item = ContentItem {
            href: href.clone(),
            kind: ItemKind::Card,
            text: name,
            image: false,
            bounds: row.bounds,
            image_source: None,
        };
        if !crate::policy::allowed_item(url, &item) {
            return Ok(Err("content destination blocked"));
        }
        return Ok(Ok((
            Step::OpenItem {
                page: ctx.url,
                index: i,
                item,
            },
            refs,
        )));
    }
    if row.blocked {
        return Ok(Err("content destination blocked"));
    }
    let action = match op {
        Operation::Focus => Action::Focus,
        Operation::Type(_) => Action::Draft,
        Operation::Open if row.role == "tab" && row.selected == Some(false) => Action::Click,
        Operation::Open if row.expanded == Some(false) => Action::Expand,
        Operation::Open if matches!(row.role.as_str(), "textbox" | "searchbox") => Action::Focus,
        _ => return Ok(Err("unsupported visible control")),
    };
    let (_, node, _) = content::pinned(cdp, id, i, &refs).await?;
    let target = AxRef {
        ref_id: "@e1".into(),
        backend_node_id: node,
        role: row.role.clone(),
        name,
        state: ControlState {
            visible: true,
            expanded: row.expanded,
            selected: row.selected,
            popup: row.popup,
            context: row.region.clone(),
            focused: row.focused,
            ..Default::default()
        },
    };
    let refs = RefMap::from_snapshot(&PageSnapshot {
        surface_id: id.into(),
        url: ctx.url,
        title: String::new(),
        refs: vec![target],
    });
    let dto = Tier2ActionDto {
        action,
        ref_id: Some("@e1".into()),
        text: match op {
            Operation::Type(t) => Some(t.clone()),
            _ => None,
        },
        reason: None,
    };
    Ok(
        match crate::policy::validate_tier2_action(&dto, Some(id), &refs) {
            Ok(Some(step)) => Ok((step, refs)),
            _ => Err("unsupported visible control"),
        },
    )
}
