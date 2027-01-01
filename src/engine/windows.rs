//! Recognize complete local requests. Never search a query or draft for command words.
use crate::drivers::native::{self, Action};
use crate::types::{Plan, Step};

#[cfg(test)]
fn route(input: &str) -> Option<Result<Plan, &'static str>> {
    parse(input, &input.trim().to_ascii_lowercase(), |_| None)
}
pub(super) fn parse(
    input: &str,
    lower: &str,
    shortcut: impl Fn(&str) -> Option<Step>,
) -> Option<Result<Plan, &'static str>> {
    let raw = input.trim();
    let mut text = lower;
    for prefix in ["could you ", "can you ", "would you ", "please "] {
        if let Some(body) = text.strip_prefix(prefix) {
            text = body.trim_start();
        }
    }
    let explicit = text.starts_with("windows ");
    if explicit {
        text = text[8..].trim_start();
    }
    let original = &raw[raw.len() - text.len()..];
    if explicit {
        if let Some(result) = workflow(original, shortcut) {
            return Some(result);
        }
    }
    // Preserve punctuation and case in user-supplied data.
    let action = if explicit {
        native::parse(original)
    } else {
        None
    };
    let action = action.or_else(|| phrase(text, explicit));
    if !explicit && action.is_none() {
        return None;
    }
    Some(
        action
            .map(|a| plan(vec![Step::Windows(a)]))
            .ok_or("Unknown Windows command"),
    )
}
// Parse the whole workflow before executing any step. Only an explicit
// workflow introducer gives separators meaning inside user data.
fn workflow(
    raw: &str,
    shortcut: impl Fn(&str) -> Option<Step>,
) -> Option<Result<Plan, &'static str>> {
    let (kind, body) = raw.split_once(' ')?;
    let kind = kind.to_ascii_lowercase();
    let bad = Err("Invalid Windows workflow");
    let actions = || {
        body.split(" ; ")
            .take(6)
            .map(|s| native::parse(s.trim()))
            .collect::<Option<Vec<_>>>()
    };
    Some(match kind.as_str() {
        "parallel" => actions()
            .and_then(native::ParallelReads::new)
            .map(|batch| plan(vec![Step::Parallel(batch)]))
            .ok_or("Use independent read-only actions"),
        "sequence" => {
            let mut steps = vec![];
            for part in body.split(" ; ").map(str::trim).take(6) {
                let step = if let Some(cmd) = part.strip_prefix("shortcut ") {
                    shortcut(cmd)
                } else if part == "copy previous result" {
                    if !matches!(steps.last(),Some(Step::Windows(a)) if a.risk()==crate::types::RiskTier::Read)
                    {
                        return Some(bad);
                    }
                    Some(Step::Windows(native::Action::copy_result()))
                } else {
                    native::parse(part).map(Step::Windows)
                };
                let Some(step) = step else { return Some(bad) };
                steps.push(step);
            }
            if !(2..=5).contains(&steps.len()) {
                return Some(bad);
            }
            Ok(plan(steps))
        }
        "repeat" => {
            let Some((count, cmd)) = body.split_once(' ') else {
                return Some(bad);
            };
            let Ok(n) = count.parse::<usize>() else {
                return Some(bad);
            };
            if !(1..=5).contains(&n) {
                return Some(bad);
            }
            let Some(action) = native::parse(cmd) else {
                return Some(bad);
            };
            Ok(plan(vec![Step::Windows(action); n]))
        }
        _ => return None,
    })
}

fn plan(steps: Vec<Step>) -> Plan {
    Plan {
        goal: String::new(),
        workspace: Default::default(),
        steps,
    }
}
fn phrase(text: &str, explicit: bool) -> Option<Action> {
    let text = text.trim_end_matches(['?', '!', '.']).trim_end();
    let text = text.strip_suffix(" please").unwrap_or(text);
    let normalized = match text {
        "check battery"
        | "battery status"
        | "show battery level"
        | "what is my battery level"
        | "how much battery is left" => "battery",
        "show displays" | "monitor count" | "screen resolution" => "display",
        "network status" | "check network" => "network",
        "check wifi" | "wi-fi status" => "wifi status",
        "check bluetooth" => "bluetooth status",
        "show system volume" | "what is the system volume" => "volume",
        "mute system audio" | "mute speakers" => "mute",
        "unmute system audio" | "unmute speakers" => "unmute",
        "show notifications" => "notifications",
        "list open windows" => "apps",
        "take a screenshot" => "screenshot",
        "read the screen" => "ocr",
        "mute my microphone" => "mute microphone",
        "unmute my microphone" => "unmute microphone",
        _ => {
            for prefix in [
                "set system volume to ",
                "set the system volume to ",
                "set windows volume to ",
                "change system volume to ",
                "set screen brightness to ",
            ] {
                if let Some(value) = text.strip_prefix(prefix) {
                    let op = if prefix.contains("brightness") {
                        "brightness"
                    } else {
                        "volume"
                    };
                    let value = value.strip_suffix(" percent").unwrap_or(value);
                    return native::parse(&format!("{op} {value}"));
                }
            }
            if explicit
                && [
                    "volume",
                    "battery",
                    "network",
                    "monitors",
                    "display",
                    "power",
                    "apps",
                    "notifications",
                ]
                .contains(&text)
            {
                return native::parse(text);
            }
            return None;
        }
    };
    native::parse(normalized)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn match_complete_phrases_across_domains() {
        for (phrase, canonical) in [
            ("How much battery is left?", "battery"),
            ("Could you mute my microphone please?", "mute microphone"),
            ("Show displays", "display"),
            ("Please check network", "network"),
            ("Can you check WiFi?", "wifi status"),
            ("Show notifications", "notifications"),
            ("List open windows", "apps"),
            ("Take a screenshot", "screenshot"),
            ("Read the screen", "ocr"),
            ("Set screen brightness to 33 percent", "brightness 33"),
            ("Windows COPY a ; b", "copy a ; b"),
            ("Windows launch calculator", "launch calculator"),
            ("Windows find file Foo", "find file Foo"),
        ] {
            let expected = native::parse(canonical).unwrap();
            assert_eq!(
                route(phrase).unwrap().unwrap().steps,
                vec![Step::Windows(expected)],
                "{phrase}"
            );
        }
    }
    #[test]
    fn utterance_matrix() {
        let mut count = 0;
        for intro in ["", "please ", "could you ", "can you ", "would you please "] {
            for tail in ["", "?", " please!"] {
                for n in 0..=100 {
                    let command = format!("{intro}set system volume to {n} percent{tail}");
                    let expected = native::parse(&format!("volume {n}")).unwrap();
                    assert_eq!(
                        route(&command).unwrap().unwrap().steps,
                        vec![Step::Windows(expected)]
                    );
                    count += 1;
                }
            }
        }
        assert_eq!(count, 1515);
    }
    #[test]
    fn preserve_domains() {
        for s in [
            "pause youtube",
            "search for mute speakers",
            "open windows settings",
            "write set system volume to 10",
            "mute",
            "open youtube",
            "pause music",
        ] {
            assert!(route(s).is_none(), "{s}")
        }
        assert!(route("windows volume 101").unwrap().is_err());
        assert_eq!(
            route("please windows copy Hello!").unwrap().unwrap().steps,
            vec![Step::Windows(native::parse("copy Hello!").unwrap())]
        );
    }
}
