use std::collections::HashMap;

use crate::config::TemplateEntry;
use crate::templates::render_template;
use crate::types::{Plan, Step, WaitPredicate, Workspace};

const DEFAULT_WAIT_TIMEOUT_MS: u64 = 6000;

/// Tier-1B bounded deterministic recipes (2-3 steps max).
pub fn match_recipe(
    input: &str,
    templates: &HashMap<String, TemplateEntry>,
) -> Option<Plan> {
    let trimmed = input.trim().trim_end_matches(['.', '!', '?']).trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();

    // Exclude manual/sensitive flows explicitly (VTOP login/CAPTCHA, Google Meet join/unmute).
    if lower.contains("vtop")
        || lower.contains("captcha")
        || lower.contains("join meet")
        || lower.contains("unmute meet")
    {
        return None;
    }

    // 1. play_yt_music(query)
    if let Some(query) = strip_any_prefix(
        &lower,
        trimmed,
        &[
            "play music ",
            "play on youtube music ",
            "play on yt music ",
            "youtube music play ",
        ],
    ) {
        return Some(play_yt_music(query, templates));
    }
    if let Some(query) = strip_suffix_ci(&lower, trimmed, " on youtube music")
        .or_else(|| strip_suffix_ci(&lower, trimmed, " on yt music"))
    {
        if let Some(q) = strip_any_prefix(&query.to_ascii_lowercase(), query, &["play "]) {
            return Some(play_yt_music(q, templates));
        }
    }

    // 2. play_youtube(query)
    if let Some(query) = strip_any_prefix(
        &lower,
        trimmed,
        &["play youtube ", "play on youtube ", "youtube play "],
    ) {
        return Some(play_youtube(query, templates));
    }
    if let Some(query) = strip_suffix_ci(&lower, trimmed, " on youtube") {
        if let Some(q) = strip_any_prefix(&query.to_ascii_lowercase(), query, &["play "]) {
            return Some(play_youtube(q, templates));
        }
    }

    // 3. search_github(query, open_first = true)
    if let Some(query) = strip_any_prefix(
        &lower,
        trimmed,
        &[
            "open first github repo for ",
            "open top github repo for ",
            "open first github result for ",
        ],
    ) {
        return Some(search_github(query, true, templates));
    }

    // 4. whatsapp_draft(contact, message): "whatsapp <contact>: <message>" or "message <contact> on whatsapp <message>"
    if let Some((contact, message)) = parse_whatsapp_draft(&lower, trimmed) {
        return Some(whatsapp_draft(contact, message));
    }

    // 5. draft_prompt(service, text): "ask gemini <text>" / "draft gemini <text>" / "ask chatgpt <text>"
    if let Some(text) = strip_any_prefix(&lower, trimmed, &["ask gemini ", "draft gemini ", "gemini draft "]) {
        return Some(draft_prompt(Workspace::Personal, "gemini", text));
    }
    if let Some(text) = strip_any_prefix(&lower, trimmed, &["ask chatgpt ", "draft chatgpt ", "chatgpt draft "]) {
        return Some(draft_prompt(Workspace::Work, "chatgpt", text));
    }

    None
}

pub fn play_youtube(query: &str, templates: &HashMap<String, TemplateEntry>) -> Plan {
    let tmpl = templates
        .get("youtube_search")
        .map(|t| t.url_template.as_str())
        .unwrap_or("https://www.youtube.com/results?search_query={query}");
    let url = render_template(tmpl, query);
    let selectors = vec![
        "ytd-video-renderer a#video-title".to_string(),
        "a#video-title".to_string(),
    ];
    Plan {
        goal: format!("play_youtube({query})"),
        workspace: Workspace::Personal,
        steps: vec![
            Step::Open {
                workspace: Workspace::Personal,
                target: url,
                reuse_domain: Some("www.youtube.com".into()),
            },
            Step::WaitFor {
                predicate: WaitPredicate::AnySelector(selectors.clone()),
                timeout_ms: DEFAULT_WAIT_TIMEOUT_MS,
            },
            Step::ClickTarget {
                selectors,
                skip_sponsored: true,
            },
        ],
    }
}

pub fn play_yt_music(query: &str, templates: &HashMap<String, TemplateEntry>) -> Plan {
    let tmpl = templates
        .get("yt_music_search")
        .map(|t| t.url_template.as_str())
        .unwrap_or("https://music.youtube.com/search?q={query}");
    let url = render_template(tmpl, query);
    let selectors = vec![
        "ytmusic-shelf-renderer ytmusic-responsive-list-item-renderer a.yt-simple-endpoint".to_string(),
        "ytmusic-card-shelf-renderer a.yt-simple-endpoint".to_string(),
        "ytmusic-play-button-renderer".to_string(),
    ];
    Plan {
        goal: format!("play_yt_music({query})"),
        workspace: Workspace::Personal,
        steps: vec![
            Step::Open {
                workspace: Workspace::Personal,
                target: url,
                reuse_domain: Some("music.youtube.com".into()),
            },
            Step::WaitFor {
                predicate: WaitPredicate::AnySelector(selectors.clone()),
                timeout_ms: DEFAULT_WAIT_TIMEOUT_MS,
            },
            Step::ClickTarget {
                selectors,
                skip_sponsored: true,
            },
        ],
    }
}

pub fn search_github(
    query: &str,
    open_first: bool,
    templates: &HashMap<String, TemplateEntry>,
) -> Plan {
    let tmpl = templates
        .get("github_search")
        .map(|t| t.url_template.as_str())
        .unwrap_or("https://github.com/search?q={query}");
    let url = render_template(tmpl, query);
    let mut steps = vec![Step::Open {
        workspace: Workspace::Work,
        target: url,
        reuse_domain: Some("github.com".into()),
    }];
    if open_first {
        let selectors = vec![
            "div[data-testid=\"results-list\"] a[href^=\"/\"]".to_string(),
            ".search-title a".to_string(),
        ];
        steps.push(Step::WaitFor {
            predicate: WaitPredicate::AnySelector(selectors.clone()),
            timeout_ms: DEFAULT_WAIT_TIMEOUT_MS,
        });
        steps.push(Step::ClickTarget {
            selectors,
            skip_sponsored: false,
        });
    }
    Plan {
        goal: format!("search_github({query}, open_first={open_first})"),
        workspace: Workspace::Work,
        steps,
    }
}

pub fn whatsapp_draft(contact: &str, message: &str) -> Plan {
    let search_selectors = vec![
        r#"div[contenteditable="true"][data-tab="3"]"#.to_string(),
        r#"div[role="textbox"][aria-label*="Search" i]"#.to_string(),
    ];
    let chat_result_selectors = vec![
        r#"div[role="listitem"] span[title]"#.to_string(),
        r#"div[data-testid="cell-frame-container"]"#.to_string(),
    ];
    Plan {
        goal: format!("whatsapp_draft({contact})"),
        workspace: Workspace::Personal,
        steps: vec![
            Step::Open {
                workspace: Workspace::Personal,
                target: "https://web.whatsapp.com".into(),
                reuse_domain: Some("web.whatsapp.com".into()),
            },
            Step::WaitFor {
                predicate: WaitPredicate::AnySelector(search_selectors.clone()),
                timeout_ms: DEFAULT_WAIT_TIMEOUT_MS,
            },
            Step::DraftTarget {
                selectors: search_selectors,
                text: contact.to_string(),
            },
            Step::WaitFor {
                predicate: WaitPredicate::AnySelector(chat_result_selectors.clone()),
                timeout_ms: DEFAULT_WAIT_TIMEOUT_MS,
            },
            Step::ClickTarget {
                selectors: chat_result_selectors,
                skip_sponsored: false,
            },
            Step::Draft {
                workspace: Workspace::Personal,
                surface_id: None,
                app_hint: Some("whatsapp".into()),
                text: message.to_string(),
            },
        ],
    }
}

pub fn draft_prompt(workspace: Workspace, service: &str, text: &str) -> Plan {
    let url = match service {
        "gemini" => "https://gemini.google.com",
        "chatgpt" => "https://chatgpt.com",
        _ => "https://gemini.google.com",
    };
    Plan {
        goal: format!("draft_prompt({service})"),
        workspace,
        steps: vec![
            Step::Open {
                workspace,
                target: url.into(),
                reuse_domain: Some(url.trim_start_matches("https://").into()),
            },
            Step::Draft {
                workspace,
                surface_id: None,
                app_hint: Some(service.into()),
                text: text.to_string(),
            },
        ],
    }
}

fn parse_whatsapp_draft<'a>(lower: &str, original: &'a str) -> Option<(&'a str, &'a str)> {
    // Form: "whatsapp <contact>: <message>"
    if let Some(rest) = strip_any_prefix(lower, original, &["whatsapp ", "draft whatsapp "]) {
        if let Some((contact, msg)) = rest.split_once(':') {
            let c = contact.trim();
            let m = msg.trim();
            if !c.is_empty() && !m.is_empty() {
                return Some((c, m));
            }
        }
    }
    None
}

fn strip_any_prefix<'a>(lower: &str, original: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    for prefix in prefixes {
        if lower.starts_with(prefix) {
            let rest = original[prefix.len()..].trim();
            if !rest.is_empty() {
                return Some(rest);
            }
        }
    }
    None
}

fn strip_suffix_ci<'a>(lower: &str, original: &'a str, suffix: &str) -> Option<&'a str> {
    if lower.ends_with(suffix) {
        let cut = original.len() - suffix.len();
        let rest = original[..cut].trim();
        if !rest.is_empty() {
            return Some(rest);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default_templates;

    #[test]
    fn matches_play_youtube_and_yt_music_recipes() {
        let templates = default_templates();

        let yt = match_recipe("play lofi hip hop on youtube", &templates).unwrap();
        assert_eq!(yt.workspace, Workspace::Personal);
        assert_eq!(yt.steps.len(), 3);

        let ytm = match_recipe("play music blinding lights", &templates).unwrap();
        assert_eq!(ytm.workspace, Workspace::Personal);
        assert_eq!(ytm.steps.len(), 3);
    }

    #[test]
    fn matches_whatsapp_draft_and_draft_prompt_and_excludes_vtop() {
        let templates = default_templates();

        let wa = match_recipe("whatsapp Mom: reached safely", &templates).unwrap();
        assert_eq!(wa.workspace, Workspace::Personal);
        assert!(matches!(wa.steps.last(), Some(Step::Draft { .. })));

        let gem = match_recipe("ask gemini explain ownership in rust", &templates).unwrap();
        assert_eq!(gem.workspace, Workspace::Personal);

        assert!(match_recipe("login to vtop", &templates).is_none());
        assert!(match_recipe("join meet now", &templates).is_none());
    }
}
