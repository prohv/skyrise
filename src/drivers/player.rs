//! Text-only player observation and verified actions on a single CDP target.
use crate::drivers::browser::BrowserDriver as _;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::time::{sleep, Instant};

use super::browser::Browser;
use crate::error::DriverError;
use crate::types::{ExecutionOutcome, Playback, Surface};

const SCRIPT: &str = include_str!("player.js");
const POLL: Duration = Duration::from_millis(75);

#[derive(Debug, Deserialize)]
pub struct Item {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Deserialize)]
pub struct Context {
    pub url: String,
    pub site: String,
    pub path: String,
    pub title: String,
    pub current: Option<String>,
    pub rate: Option<f64>,
    pub playing: bool,
    pub items: Vec<Item>,
}

pub fn site(surface: &Surface) -> Option<&'static str> {
    let url = reqwest::Url::parse(&surface.location).ok()?;
    match (url.scheme(), url.host_str()?) {
        ("https", "youtube.com" | "www.youtube.com") => Some("www.youtube.com"),
        ("https", "music.youtube.com") => Some("music.youtube.com"),
        _ => None,
    }
}

use super::browser::ScopedSession as Session;

impl Session {
    async fn eval(&self, request: &Value) -> Result<Value, DriverError> {
        let gesture = matches!(request["op"].as_str(), Some("pick" | "result" | "speed"));
        let result = self
            .cdp
            .send_raw(
                "Runtime.evaluate",
                json!({
                    "expression": format!("{SCRIPT}({request})"),
                    "returnByValue": true,
                    "userGesture": gesture,
                }),
                Some(&self.id),
            )
            .await?;
        let value = result
            .pointer("/result/value")
            .filter(|v| v.is_object())
            .ok_or_else(|| DriverError::ActionFailed("could not read player state".into()))?;
        if let Some(error) = value["error"].as_str() {
            return Err(DriverError::ActionFailed(error.to_owned()));
        }
        Ok(value.clone())
    }

    // Only repeat reads during navigation. A missing response to a click must
    // never trigger a second click.
    async fn read(&self, request: &Value) -> Result<Value, DriverError> {
        match self.eval(request).await {
            Err(DriverError::ActionFailed(s))
                if s.contains("context was destroyed")
                    || s.contains("Cannot find context")
                    || s.starts_with("Not on YouTube") =>
            {
                Ok(json!({"pending": true}))
            }
            result => result,
        }
    }
}

pub async fn probe(cdp: &Browser, surface: &str, speed: bool) -> Result<u8, DriverError> {
    let v = Session::attach(cdp, surface)
        .await?
        .eval(&json!({"op":"probe"}))
        .await?;
    if speed && v["ready"] != true {
        return Ok(0);
    }
    Ok(1 + 4 * u8::from(v["focused"] == true)
        + 2 * u8::from(v["visible"] == true)
        + u8::from(v["playing"] == true))
}

pub async fn inspect(
    cdp: &Browser,
    surface: &str,
    home: bool,
    speed: bool,
) -> Result<Context, DriverError> {
    let session = Session::attach(cdp, surface).await?;
    let until = Instant::now() + Duration::from_millis(1150);
    loop {
        let v = session
            .read(&json!({"op": if speed {"rateInfo"} else {"inspect"}}))
            .await?;
        if v["pending"] != true && (!home || v["path"] == "/") {
            let ctx: Context = serde_json::from_value(v)
                .map_err(|_| DriverError::ActionFailed("invalid player snapshot".into()))?;
            if speed && ctx.current.is_some() || !speed && !ctx.items.is_empty() {
                return Ok(ctx);
            }
        }
        if Instant::now() >= until {
            let reason = if speed {
                "no loaded, non-ad player"
            } else {
                "no playable cards on the requested page"
            };
            return Err(DriverError::NotFound(reason.into()));
        }
        sleep(POLL).await;
    }
}

// The result script can click. Only a positive pre-click "pending" signal is retryable.
fn playback_response(response: Result<Value, DriverError>) -> Result<Value, DriverError> {
    match response {
        Err(DriverError::ActionFailed(reason)) if reason.starts_with("Not on YouTube") => {
            Ok(json!({"pending":true}))
        }
        Err(error) => Err(DriverError::Unverified(format!("player action: {error}"))),
        Ok(value) => Ok(value),
    }
}

pub async fn execute(
    cdp: &Browser,
    surface: &str,
    action: &Playback,
) -> Result<ExecutionOutcome, DriverError> {
    // A rate change needs no foreground window. Keep a focused player in place.
    let session = Session::attach(cdp, surface).await?;
    if matches!(action, Playback::Item { .. })
        && session.eval(&json!({"op":"probe"})).await?["focused"] != true
    {
        cdp.focus(surface).await?;
    }
    let request = match action {
        Playback::Result { url } => json!({"op":"result", "url":url}),
        Playback::Item { url, id } => json!({"op":"pick", "url":url, "id":id}),
        Playback::Speed { id, hundredths } => {
            json!({"op":"speed","id":id,"rate":f64::from(*hundredths)/100.0})
        }
    };
    let until = Instant::now() + Duration::from_millis(1450);
    let chosen = loop {
        let value = playback_response(session.eval(&request).await)?;
        if value["pending"] != true {
            break value;
        }
        if Instant::now() >= until {
            return Err(DriverError::NotFound(
                "no playable search result for the current query".into(),
            ));
        }
        sleep(POLL).await;
    };
    let id = chosen["id"]
        .as_str()
        .ok_or_else(|| DriverError::ActionFailed("missing media ID".into()))?;
    let until = Instant::now() + Duration::from_millis(2100);
    let mut previous_time = None;
    loop {
        sleep(POLL).await;
        let state = session
            .read(&json!({"op":"state"}))
            .await
            .map_err(|e| DriverError::Unverified(format!("player readback: {e}")))?;
        if state["ready"] == true && state["id"] == id {
            if let Playback::Speed { hundredths, .. } = action {
                let rate = f64::from(*hundredths) / 100.0;
                if state["rate"]
                    .as_f64()
                    .is_some_and(|r| (r - rate).abs() < 0.001)
                {
                    return Ok(ExecutionOutcome::Done(format!(
                        "verified playback speed {rate}x"
                    )));
                }
            } else if state["playing"] == true
                && (state["identified"] == true
                    || chosen["previous"] == id
                    || state["src"] != chosen["previousSrc"])
            {
                if let Some(time) = state["time"].as_f64() {
                    if previous_time.is_some_and(|t: f64| time > t + 0.01) {
                        return Ok(ExecutionOutcome::Done(format!(
                            "verified playback of {}",
                            chosen["title"]
                        )));
                    }
                    previous_time = Some(time);
                }
            }
        }
        if Instant::now() >= until {
            let reason = if state["ad"] == true {
                "ad playing"
            } else if matches!(action, Playback::Speed { .. }) {
                "requested playback rate did not persist"
            } else {
                "selected media did not start advancing"
            };
            return Err(DriverError::Unverified(reason.into()));
        }
    }
}

/// Hints decide which context to fetch, never which item or speed to apply.
#[derive(Clone, Copy, Debug)]
pub struct Hint {
    pub home: bool,
    pub speed: bool,
    pub site: Option<&'static str>,
}

impl Hint {
    pub fn from_goal(goal: &str) -> Self {
        let lower = goal.to_ascii_lowercase();
        let has = |keys: &[&str]| keys.iter().any(|k| lower.contains(k));
        let site = if has(&["youtube music", "yt music", "ytmusic", "music.youtube.com"]) {
            Some("music.youtube.com")
        } else if has(&["youtube", " yt "]) || lower.ends_with(" yt") {
            Some("www.youtube.com")
        } else {
            None
        };
        let speed = has(&[
            "playback rate",
            "playback speed",
            "video speed",
            "faster",
            "slower",
            "slow down",
            "speed up",
        ]) || (has(&["speed"])
            && has(&[
                "set ",
                "change ",
                "adjust ",
                "increase ",
                "decrease ",
                "normal ",
                "double ",
            ]))
            || lower.split_whitespace().any(|w| {
                w.trim_end_matches(['.', '!', '?'])
                    .strip_suffix('x')
                    .is_some_and(|n| n.parse::<f64>().is_ok())
            });
        Self {
            home: has(&[
                "homepage",
                "home page",
                "home screen",
                "home feed",
                "from home",
                "on home",
                "youtube home",
                "music home",
                "yt home",
            ]),
            speed,
            site,
        }
    }

    pub fn for_context(goal: &str) -> Option<Self> {
        let hint = Self::from_goal(goal);
        let lower = goal.to_ascii_lowercase();
        let has = |keys: &[&str]| keys.iter().any(|k| lower.contains(k));
        if lower.starts_with("search ")
            || lower.starts_with("draft ")
            || lower.starts_with("ask ")
            || lower.starts_with("whatsapp ")
        {
            return None;
        }
        let select = lower.split_whitespace().any(|w| w == "play")
            || has(&["put on", "watch ", "listen", "pick ", "choose "])
            || (hint.site.is_some() && has(&["click ", "select "]));
        let refers_to_page = hint.home
            || has(&[
                "recommend",
                "on this page",
                "on the page",
                " here",
                "on my screen",
                "on screen",
                "from this",
                "from the feed",
                "from the list",
                "first ",
                "second ",
                "third ",
                "fourth ",
                "result #",
                "this video",
                "this song",
            ]);
        (hint.speed || (select && refers_to_page)).then_some(hint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lost_click_response_is_never_treated_as_pending() {
        for error in [
            DriverError::ActionFailed("execution context was destroyed".into()),
            DriverError::Transport("lost connection".into()),
        ] {
            assert!(matches!(
                playback_response(Err(error)),
                Err(DriverError::Unverified(_))
            ));
        }
        assert_eq!(
            playback_response(Ok(json!({"pending": true}))).unwrap()["pending"],
            true
        );
    }

    #[test]
    fn distinguishes_live_context_from_a_search() {
        let home = Hint::for_context("Play anything on the YouTube Music home page").unwrap();
        assert!(home.home && !home.speed);
        assert_eq!(home.site, Some("music.youtube.com"));
        assert!(Hint::for_context("make this video 1.5x").unwrap().speed);
        assert!(Hint::for_context("play the second result").is_some());
        assert!(Hint::for_context("search youtube for playback speed").is_none());
        assert!(Hint::for_context("play Speed of Sound on YouTube").is_none());
    }
}
