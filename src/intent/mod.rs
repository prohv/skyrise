//! Resolve only navigation and search. Existing shortcuts have first refusal.
mod fuzzy;
#[cfg(test)]
mod tests;

use crate::{
    adapters::{self, Resolution},
    config::Config,
    templates::search_plan,
    tier0::{extract_workspace_override, match_tier0},
    types::{Plan, Workspace},
};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vocabulary {
    open: Vec<String>,
    search: Vec<String>,
    needs_site: Vec<String>,
    fillers: Vec<String>,
    aliases: BTreeMap<String, String>,
    phrases: BTreeMap<String, String>,
    weights: Weights,
}

#[derive(Deserialize)]
struct Weights {
    label: i32,
    explicit_action: i32,
    typo_penalty: i32,
    missing_site_penalty: i32,
    minimum: i32,
    margin: i32,
}

static VOCAB: LazyLock<Vocabulary> = LazyLock::new(|| {
    toml::from_str(include_str!("vocabulary.toml")).expect("invalid bundled intent vocabulary")
});

#[derive(Debug)]
pub(crate) struct Ambiguous;

fn after<'a>(text: &'a str, prefixes: &[String]) -> Option<&'a str> {
    prefixes
        .iter()
        .filter_map(|p| text.strip_prefix(p)?.strip_prefix(' '))
        .min_by_key(|s| s.len())
        .map(str::trim_start)
}

fn expand(label: &str) -> String {
    for (short, full) in VOCAB.aliases.iter().rev() {
        if label == short {
            return full.clone();
        }
        if let Some(rest) = label.strip_prefix(short).and_then(|s| s.strip_prefix(' ')) {
            return format!("{full} {rest}");
        }
    }
    label.into()
}

fn workspace_suffix(ws: Option<Workspace>) -> &'static str {
    match ws {
        Some(Workspace::Work) => " in brave",
        Some(Workspace::Personal) => " in chrome",
        None => "",
    }
}

// Slice the original input, never the lowercased query. Only site labels
// participate in alias expansion. Search destinations must match exactly.
fn search(
    input: &str,
    original: &str,
    rest: &str,
    ws: Option<Workspace>,
    cfg: &Config,
) -> Option<Resolution> {
    let raw = &original[original.len() - rest.len()..];
    if let Some((site, q)) = rest.split_once(" for ") {
        let query = raw[rest.len() - q.len()..].trim();
        if let Some(route) = search_destination(input, &expand(site.trim()), query, ws, cfg) {
            return Some(route);
        }
    }
    let (q, site) = rest.rsplit_once(" on ")?;
    let mut site = expand(site.trim());
    let mut query = raw[..q.len()].trim();
    if let Some(payload) = search_payload(q) {
        query = raw[q.len() - payload.len()..q.len()].trim();
    }
    if site == "linkedin" && query.to_ascii_lowercase().ends_with(" jobs") {
        site.push_str(" jobs");
        query = query[..query.len() - 5].trim();
    }
    search_destination(input, &site, query, ws, cfg)
}

fn search_destination(
    input: &str,
    site: &str,
    query: &str,
    ws: Option<Workspace>,
    cfg: &Config,
) -> Option<Resolution> {
    if query.is_empty() || site.contains(" for ") {
        return None;
    }
    let template = match site {
        "youtube" => Some(("youtube_search", "www.youtube.com")),
        "youtube music" => Some(("yt_music_search", "music.youtube.com")),
        "github" => Some(("github_search", "github.com")),
        "google" => Some(("google_search", "www.google.com")),
        _ => None,
    };
    if let Some((key, host)) = template {
        return search_plan(input, key, query, ws, Some(host), &cfg.templates)
            .map(Resolution::Plan);
    }
    adapters::resolve_search(input, site, query, ws, cfg)
}

fn rank(
    label: &str,
    explicit: bool,
    action_typo: bool,
    candidates: impl Iterator<Item = &'static str>,
) -> Result<Option<&'static str>, Ambiguous> {
    let w = &VOCAB.weights;
    let mut best = None;
    let mut runner = None;
    for candidate in candidates {
        let penalty = if candidate == label {
            if action_typo {
                w.typo_penalty
            } else {
                0
            }
        } else if explicit && !action_typo && fuzzy::one_word_off(label, candidate) {
            w.typo_penalty
        } else if explicit
            && VOCAB.needs_site.iter().any(|word| word == label)
            && candidate
                .strip_suffix(label)
                .is_some_and(|s| s.ends_with(' '))
        {
            w.missing_site_penalty
        } else {
            continue;
        };
        let score = w.label + i32::from(explicit) * w.explicit_action - penalty;
        if best.is_none_or(|(value, _)| score > value) {
            runner = best.map(|(value, _)| value);
            best = Some((score, candidate));
        } else {
            runner = Some(runner.unwrap_or(score).max(score));
        }
    }
    let Some((score, choice)) = best else {
        return Ok(None);
    };
    if score < w.minimum || runner.is_some_and(|next| score - next < w.margin) {
        return Err(Ambiguous);
    }
    Ok(Some(choice))
}

pub(crate) fn interpret(input: &str, cfg: &Config) -> Result<Option<Resolution>, Ambiguous> {
    if let Some(route) = adapters::resolve(input, cfg) {
        return Ok(Some(route));
    }
    let raw = input.trim();
    let lower = raw.to_ascii_lowercase();
    let (mut body, ws) = extract_workspace_override(&lower);
    let original = &raw[..body.len()];
    while let Some(rest) = after(body, &VOCAB.fillers) {
        body = rest;
    }
    if let Some(rest) = after(body, &VOCAB.search) {
        return Ok(search(input, original, rest, ws, cfg));
    }
    let clean = body
        .trim_end_matches(['.', '!', '?'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let body = clean
        .strip_suffix(" please")
        .or_else(|| clean.strip_suffix(" pls"))
        .unwrap_or(&clean);
    let verb = after(body, &VOCAB.open);
    let corrected = verb
        .is_none()
        .then(|| body.split_once(' '))
        .flatten()
        .filter(|(v, _)| fuzzy::near(v, "open"));
    let explicit = verb.is_some() || corrected.is_some();
    let text = verb.or_else(|| corrected.map(|(_, s)| s)).unwrap_or(body);
    let suffix = workspace_suffix(ws);
    let resolve = |name: &str| {
        let command = format!("open {name}{suffix}");
        match_tier0(&command, &cfg.aliases)
            .map(|intent| Resolution::Plan(Plan::from(intent)))
            .or_else(|| adapters::resolve(&command, cfg))
    };
    if let Some(page) = VOCAB.phrases.get(text) {
        return Ok(resolve(page));
    }
    let text = text.strip_prefix("my ").unwrap_or(text);
    let label = if let Some((resource, site)) = text.rsplit_once(" on ") {
        format!("{} {resource}", expand(site))
    } else {
        expand(text)
    };
    if corrected.is_none() && (explicit || label != text) {
        if let Some(plan) = resolve(&label) {
            return Ok(Some(plan));
        }
    }
    if !explicit && !label.contains(' ') {
        return Ok(None);
    }
    let choice = rank(
        &label,
        explicit,
        corrected.is_some(),
        adapters::page_labels(cfg),
    )?;
    Ok(choice.and_then(resolve))
}

// Only exact navigation verbs are eligible for contextual browsing.
pub(crate) fn contextual_label(text: &str) -> Option<&str> {
    let mut body = text.trim().trim_end_matches(['.', '!', '?']);
    while let Some(rest) = after(body, &VOCAB.fillers) {
        body = rest;
    }
    let label = after(body, &VOCAB.open)?.trim();
    Some(label.strip_prefix("my ").unwrap_or(label))
}

fn search_payload(rest: &str) -> Option<&str> {
    rest.strip_prefix("for ")
        .or_else(|| rest.strip_prefix("of "))
}

// Called only after explicit destinations have had first refusal. Preserve the
// original query byte-for-byte, including capitalization and punctuation.
pub(crate) fn local_search(input: &str) -> Option<String> {
    let raw = input.trim();
    let lower = raw.to_ascii_lowercase();
    let mut body = lower.as_str();
    while let Some(rest) = after(body, &VOCAB.fillers) {
        body = rest;
    }
    let rest = body
        .strip_prefix("search ")
        .or_else(|| body.strip_prefix("serach "))?;
    let query = search_payload(rest.trim_start())?.trim_start();
    Some(format!("search for {}", &raw[raw.len() - query.len()..]))
}
