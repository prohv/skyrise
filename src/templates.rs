use std::collections::HashMap;

use crate::config::TemplateEntry;
use crate::types::{Plan, Step, Workspace};

/// Renders a parameterized URL template with percent-encoded `{query}`.
pub fn render_template(url_template: &str, query: &str) -> String {
    let encoded = urlencoding::encode(query.trim());
    url_template.replace("{query}", encoded.as_ref())
}

/// Tier-1A deterministic URL-template matcher (0 LLM calls).
pub fn match_template(input: &str, templates: &HashMap<String, TemplateEntry>) -> Option<Plan> {
    let trimmed = input.trim().trim_end_matches(['.', '!', '?']).trim();
    if trimmed.is_empty() {
        return None;
    }

    let (body, ws_override) = extract_workspace_override(trimmed);
    let lower = body.to_ascii_lowercase();

    let (template_key, query, reuse_domain) = if let Some(q) = strip_any_prefix(
        &lower,
        body,
        &[
            "search youtube music for ",
            "search yt music for ",
            "youtube music search ",
            "yt music search ",
        ],
    ) {
        ("yt_music_search", q, Some("music.youtube.com"))
    } else if let Some(q) =
        strip_any_prefix(&lower, body, &["search youtube for ", "youtube search "])
    {
        ("youtube_search", q, Some("www.youtube.com"))
    } else if let Some(q) =
        strip_any_prefix(&lower, body, &["search github for ", "github search "])
    {
        ("github_search", q, Some("github.com"))
    } else if let Some(q) = strip_any_prefix(
        &lower,
        body,
        &["search google for ", "google search ", "google "],
    ) {
        ("google_search", q, Some("www.google.com"))
    } else {
        return None;
    };

    search_plan(
        input,
        template_key,
        query,
        ws_override,
        reuse_domain,
        templates,
    )
}

pub fn search_plan(
    input: &str,
    template_key: &str,
    query: &str,
    ws_override: Option<Workspace>,
    reuse_domain: Option<&str>,
    templates: &HashMap<String, TemplateEntry>,
) -> Option<Plan> {
    if query.trim().is_empty() {
        return None;
    }

    let entry = templates.get(template_key)?;
    let workspace = ws_override.unwrap_or(entry.workspace);
    let url = render_template(&entry.url_template, query);

    Some(Plan {
        goal: input.trim().to_string(),
        workspace,
        steps: vec![Step::Open {
            workspace,
            target: url,
            reuse_domain: reuse_domain.map(ToString::to_string),
        }],
    })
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

fn extract_workspace_override(s: &str) -> (&str, Option<Workspace>) {
    let lower = s.to_ascii_lowercase();
    for (suffix, ws) in [
        (" in work", Workspace::Work),
        (" in brave", Workspace::Work),
        (" in personal", Workspace::Personal),
        (" in chrome", Workspace::Personal),
    ] {
        if lower.ends_with(suffix) {
            let cut = s.len() - suffix.len();
            return (s[..cut].trim(), Some(ws));
        }
    }
    (s, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default_templates;

    #[test]
    fn percent_encodes_spaces_ampersands_equals_and_unicode() {
        let rendered = render_template(
            "https://www.youtube.com/results?search_query={query}",
            "rust & tokio = café",
        );
        assert_eq!(
            rendered,
            "https://www.youtube.com/results?search_query=rust%20%26%20tokio%20%3D%20caf%C3%A9"
        );
    }

    #[test]
    fn matches_youtube_github_and_google_with_workspace_override() {
        let templates = default_templates();

        let yt = match_template("search youtube for lo-fi beats", &templates).unwrap();
        assert_eq!(yt.workspace, Workspace::Personal);
        assert_eq!(
            yt.steps,
            vec![Step::Open {
                workspace: Workspace::Personal,
                target: "https://www.youtube.com/results?search_query=lo-fi%20beats".into(),
                reuse_domain: Some("www.youtube.com".into()),
            }]
        );

        let gh = match_template("search github for skyrise rust", &templates).unwrap();
        assert_eq!(gh.workspace, Workspace::Work);

        let gg = match_template("google rust traits in brave", &templates).unwrap();
        assert_eq!(gg.workspace, Workspace::Work);
        assert_eq!(
            gg.steps,
            vec![Step::Open {
                workspace: Workspace::Work,
                target: "https://www.google.com/search?q=rust%20traits".into(),
                reuse_domain: Some("www.google.com".into()),
            }]
        );
    }
}
