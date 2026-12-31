use super::{act, browser::Browser, content, draft};
use crate::drivers::browser::BrowserDriver as _;
use crate::{
    adapters::actions::{Action, Operation},
    error::DriverError,
    types::ExecutionOutcome,
};
use serde_json::json;

const SCRIPT: &str = include_str!("interact.js");

pub(super) async fn execute(
    cdp: &Browser,
    id: &str,
    source: &str,
    action: &Action,
) -> Result<ExecutionOutcome, DriverError> {
    if !action.accepts(source) {
        return Err(DriverError::StaleLayout);
    }
    let missing = || ExecutionOutcome::Ignored("no unique supported site target".into());
    if matches!(
        action.op,
        Operation::Issue | Operation::Pull | Operation::Link
    ) {
        let options = if action.op == Operation::Link {
            json!({"label":action.value.to_lowercase(),"site":action.site})
        } else {
            let url = reqwest::Url::parse(source).map_err(|_| DriverError::StaleLayout)?;
            let repo = url.path().split('/').take(3).collect::<Vec<_>>().join("/");
            let kind = if action.op == Operation::Issue {
                "issues"
            } else {
                "pull"
            };
            json!({"path":format!("{repo}/{kind}/{}",action.value)})
        };
        let (snapshot, refs) = content::inspect(cdp, id, options).await?;
        if snapshot.url != source {
            return Err(DriverError::StaleLayout);
        }
        let [item] = snapshot.items.as_slice() else {
            return Ok(missing());
        };
        if snapshot.incomplete || !crate::policy::allowed_item(source, item) {
            return Ok(missing());
        }
        return content::open(cdp, id, source, 0, item, &refs).await;
    }
    let session = act::page_session(cdp, id, source).await?;
    if action.op == Operation::Contact {
        draft::open_contact(&session, &action.value).await?;
        return Ok(ExecutionOutcome::Done("verified WhatsApp chat".into()));
    }
    let editor = matches!(
        action.op,
        Operation::Prompt | Operation::Search | Operation::Meeting
    );
    let args = json!({"site":action.site,"op":action.op,"source":source,
        "value":if editor {""} else {&action.value}});
    let result = cdp
        .send_raw(
            "Runtime.evaluate",
            json!({"expression":format!("{SCRIPT}({args})"),"awaitPromise":true}),
            Some(&session.id),
        )
        .await?;
    let node = &result["result"];
    if editor {
        let Some(object) = node["objectId"]
            .as_str()
            .filter(|_| node["subtype"] == "node")
        else {
            return Ok(missing());
        };
        let check=format!("async function(){{this.focus();return document.activeElement===this && this===await ({SCRIPT})({args})}}");
        act::insert_with_focus_check(
            cdp,
            &session.id,
            Some(object.to_owned()),
            &action.value,
            &check,
        )
        .await?;
        return Ok(ExecutionOutcome::Done(
            "verified field insertion without submission".into(),
        ));
    }
    if result.get("exceptionDetails").is_some() || node["value"] == "unverified" {
        return Err(DriverError::Unverified(
            "site action could not be verified".into(),
        ));
    }
    if node["value"] == true {
        Ok(ExecutionOutcome::Done("verified site interaction".into()))
    } else {
        Ok(missing())
    }
}
