use std::collections::HashMap;

use crate::config::AliasEntry;
use crate::types::{Intent, MediaAction, Workspace};

/// Deterministic Tier-0 fast-path matcher (0 ms GPU).
pub fn match_tier0(input: &str, aliases: &HashMap<String, AliasEntry>) -> Option<Intent> {
    let normalized = normalize(input);
    if normalized.is_empty() {
        return None;
    }

    // 1. Media commands
    let media = match normalized.as_str() {
        "play" | "resume" | "unpause" | "play music" | "play any music" | "play anymusic"
        | "play some music" | "resume music" => Some(MediaAction::Play),
        "pause" | "pause music" | "stop" | "stop music" => Some(MediaAction::Pause),
        "next" | "next song" | "next track" | "skip" | "skip song" => Some(MediaAction::Next),
        "previous" | "prev" | "last song" | "previous song" | "prev song" => {
            Some(MediaAction::Previous)
        }
        _ => None,
    };
    if let Some(command) = media {
        return Some(Intent::Media { command });
    }

    // 2. Exact alias or `open <alias>` / `go to <alias>` / `switch to <alias>` / `launch <alias>`
    let mut candidate = normalized.strip_prefix("please ").unwrap_or(&normalized);
    for prefix in ["open ", "go to ", "switch to ", "launch "] {
        if let Some(rest) = candidate.strip_prefix(prefix) {
            candidate = rest.trim();
            break;
        }
    }

    let (candidate, ws_override) = extract_workspace_override(candidate);
    let candidate = candidate.strip_suffix(" please").unwrap_or(candidate);

    if let Some(entry) = aliases.get(candidate) {
        return Some(Intent::Open {
            workspace: ws_override.unwrap_or(entry.workspace),
            target: entry.url.clone(),
        });
    }

    None
}

fn normalize(input: &str) -> String {
    input
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .trim()
        .to_lowercase()
}

pub(crate) fn extract_workspace_override(s: &str) -> (&str, Option<Workspace>) {
    let lower = s.to_ascii_lowercase();
    if let Some((body, name)) = lower.rsplit_once(" in ") {
        if let Some(ws) = crate::scopes::lookup(name) {
            return (s[..body.len()].trim(), Some(ws));
        }
    }
    if let Some(ws) = lower.strip_prefix("in ").and_then(crate::scopes::lookup) {
        return ("", Some(ws));
    }
    (s, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn test_aliases() -> HashMap<String, AliasEntry> {
        let cfg = Config::from_toml_str(include_str!("../config.example.toml")).unwrap();
        cfg.aliases
    }

    #[test]
    fn matches_media_commands() {
        let aliases = test_aliases();
        assert_eq!(
            match_tier0("Pause!", &aliases),
            Some(Intent::Media {
                command: MediaAction::Pause
            })
        );
        assert_eq!(
            match_tier0("  next song. ", &aliases),
            Some(Intent::Media {
                command: MediaAction::Next
            })
        );
    }

    #[test]
    fn matches_aliases_and_workspace_overrides() {
        let aliases = test_aliases();
        assert_eq!(
            match_tier0("open github", &aliases),
            Some(Intent::Open {
                workspace: Workspace::Work,
                target: "https://github.com".into()
            })
        );
        assert_eq!(
            match_tier0("open gmail", &aliases),
            Some(Intent::Open {
                workspace: Workspace::Personal,
                target: "https://mail.google.com".into()
            })
        );
        assert_eq!(
            match_tier0("open work gmail", &aliases),
            Some(Intent::Open {
                workspace: Workspace::Work,
                target: "https://mail.google.com".into()
            })
        );
        assert_eq!(
            match_tier0("open gmail in brave", &aliases),
            Some(Intent::Open {
                workspace: Workspace::Work,
                target: "https://mail.google.com".into()
            })
        );
    }

    #[test]
    fn returns_none_for_fuzzy_queries() {
        let aliases = test_aliases();
        assert_eq!(match_tier0("switch to my youtube tab", &aliases), None);
    }
}

#[cfg(test)]
mod replay {
    use super::*;
    #[test]
    fn system_media_requires_a_complete_command() {
        for input in ["pause music", "pause", "STOP MUSIC"] {
            assert!(matches!(
                match_tier0(input, &HashMap::new()),
                Some(Intent::Media {
                    command: MediaAction::Pause
                })
            ));
        }
        for input in ["search for pause music", "pause youtube", "playback speed"] {
            assert!(match_tier0(input, &HashMap::new()).is_none());
        }
    }
    #[test]
    #[ignore = "manual timing"]
    fn local_latency() {
        let aliases = HashMap::new();
        let mut samples = Vec::with_capacity(10000);
        for _ in 0..10000 {
            let start = std::time::Instant::now();
            std::hint::black_box(match_tier0(std::hint::black_box("pause music"), &aliases));
            samples.push(start.elapsed());
        }
        samples.sort_unstable();
        println!("tier0 p95 {:?}", samples[9499]);
    }
}
