//! A single navigation decision over a fresh, visible set of links.
use std::time::Instant;

use super::Engine;
use crate::drivers::observe::{sanitize_ax_name, RefMap};
use crate::error::EngineError;
use crate::policy::allowed_item;
use crate::types::{ContentItem, ExecutionOutcome, ItemKind, Step, Surface, Workspace};

#[derive(Debug, PartialEq)]
enum Selection {
    Position(usize),
    Unique,
    Description,
}

pub(super) struct Goal {
    kind: Option<ItemKind>,
    selection: Selection,
    pub(super) site: Option<String>,
    pub(super) workspace: Option<Workspace>,
}

fn kind(word: &str) -> Option<ItemKind> {
    match word {
        "photo" | "picture" | "image" | "pic" | "pin" => Some(ItemKind::Image),
        "post" | "tweet" => Some(ItemKind::Post),
        "article" | "story" => Some(ItemKind::Article),
        "card" | "item" => Some(ItemKind::Card),
        _ => None,
    }
}

fn position(word: &str) -> Option<usize> {
    match word {
        "a" | "an" | "any" | "first" => Some(1),
        "second" => Some(2),
        "third" => Some(3),
        "fourth" => Some(4),
        "fifth" => Some(5),
        _ => {
            let digits = word.strip_prefix('#').unwrap_or(word);
            ["st", "nd", "rd", "th"]
                .iter()
                .find_map(|suffix| digits.strip_suffix(suffix))
                .unwrap_or(digits)
                .parse()
                .ok()
        }
    }
}

impl Goal {
    pub(super) fn parse(command: &str) -> Option<Self> {
        let lower = command
            .trim()
            .trim_end_matches(['.', '!', '?'])
            .to_ascii_lowercase();
        let (command, workspace) = crate::tier0::extract_workspace_override(&lower);
        let mut words: Vec<_> = command.split_whitespace().collect();
        if words.starts_with(&["can", "you"]) {
            words.drain(..2);
        }
        if words.first() == Some(&"please") {
            words.remove(0);
        }
        if !matches!(
            words.first()?,
            &"open" | &"click" | &"view" | &"show" | &"pick" | &"select"
        ) {
            return None;
        }
        words.remove(0);
        if matches!(words.first(), Some(&"me" | &"on")) {
            words.remove(0);
        }
        for suffix in [
            &["on", "this", "page"][..],
            &["on", "my", "screen"],
            &["on", "screen"],
            &["here"],
        ] {
            if words.ends_with(suffix) {
                words.truncate(words.len() - suffix.len());
                break;
            }
        }
        let site = match words.as_slice() {
            [.., "on", host] if kind(host).is_none() => Some((*host).to_owned()),
            _ => None,
        };
        if site.is_some() {
            words.truncate(words.len() - 2);
        }
        if matches!(
            words.last(),
            Some(&"button" | &"menu" | &"settings" | &"tab")
        ) {
            return None;
        }
        let requested = words.iter().find_map(|w| kind(w))?;
        if words.first() == Some(&"the") {
            words.remove(0);
        }
        let selection = match words.as_slice() {
            [noun] if kind(noun).is_some() => Selection::Unique,
            [a, b] => {
                let n = if kind(a).is_some() {
                    position(b)
                } else {
                    position(a)
                };
                n.map_or(Selection::Description, Selection::Position)
            }
            _ => Selection::Description,
        };
        Some(Self {
            kind: Some(requested),
            selection,
            site,
            workspace,
        })
    }

    // The general router may recognize indirect wording without a content noun.
    pub(super) fn inferred() -> Self {
        Self {
            kind: None,
            selection: Selection::Description,
            site: None,
            workspace: None,
        }
    }

    fn accepts(&self, item: &ContentItem) -> bool {
        match self.kind {
            Some(ItemKind::Image) => item.image,
            Some(ItemKind::Post) => item.kind == ItemKind::Post,
            Some(ItemKind::Article) => item.kind == ItemKind::Article,
            Some(ItemKind::Card) | None => true,
        }
    }
}

// Rank before truncating, preserving the real viewport numbers even when rows are omitted.
fn shortlist(
    goal: &str,
    page: &str,
    items: &[(usize, &ContentItem)],
) -> Vec<(usize, ItemKind, String)> {
    let lower = goal.to_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| {
            w.len() > 1
                && kind(w).is_none()
                && !matches!(
                    *w,
                    "the"
                        | "an"
                        | "open"
                        | "show"
                        | "click"
                        | "view"
                        | "about"
                        | "with"
                        | "of"
                        | "on"
                        | "me"
                        | "please"
                )
        })
        .collect();
    let mut ranked: Vec<_> = items
        .iter()
        .enumerate()
        .filter_map(|(i, (_, item))| {
            let label = item
                .text
                .split_whitespace()
                .filter(|w| !w.contains("://"))
                .collect::<Vec<_>>()
                .join(" ");
            if label.is_empty() || !allowed_item(page, item) {
                return None;
            }
            // Match words, not substrings. Keep late matches inside the model's short excerpt.
            let lower = label.to_lowercase();
            if kind(lower.trim()).is_some() {
                return None;
            }
            let tokens: Vec<_> = lower.split(|c: char| !c.is_alphanumeric()).collect();
            let hits: Vec<_> = words.iter().filter(|w| tokens.contains(w)).collect();
            let score = hits.len();
            let start = hits
                .iter()
                .filter_map(|w| lower.find(**w))
                .min()
                .map(|n| lower[..n].chars().count().saturating_sub(32))
                .unwrap_or(0);
            let text = sanitize_ax_name(&label.chars().skip(start).collect::<String>());
            Some((score, i + 1, item.kind, text))
        })
        .collect();
    ranked.sort_by_key(|r| std::cmp::Reverse(r.0));
    ranked.truncate(12);
    ranked.sort_by_key(|r| r.1);
    ranked
        .into_iter()
        .map(|(_, n, kind, text)| (n, kind, text))
        .collect()
}

impl Engine {
    pub(super) async fn open_content(
        &mut self,
        goal: &str,
        tab: &Surface,
        request: Goal,
    ) -> Result<ExecutionOutcome, EngineError> {
        let started = Instant::now();
        let snapshot = self.drivers.visible_content(&tab.id).await?;
        if snapshot.url != tab.location {
            return Err(EngineError::Planner(
                "page changed during content lookup".into(),
            ));
        }
        let items: Vec<_> = snapshot
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| request.accepts(item))
            .collect();
        let observation_ms = started.elapsed().as_millis();
        let selected = match request.selection {
            Selection::Position(n) => Some(n),
            Selection::Unique if items.len() == 1 => Some(1),
            Selection::Unique => None,
            Selection::Description => {
                let rows = shortlist(goal, &snapshot.url, &items);
                if rows.is_empty() {
                    None
                } else {
                    self.planner.choose_content(goal, &rows).await?
                }
            }
        };
        tracing::info!(observation_ms, candidates = items.len(), selection = ?request.selection, selected, "content decision");
        let Some((index, item)) = selected
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| items.get(i))
            .filter(|(_, item)| allowed_item(&snapshot.url, item))
        else {
            return Ok(ExecutionOutcome::Ignored("no unique visible item".into()));
        };
        let step = Step::OpenItem {
            page: snapshot.url,
            index: *index,
            item: (*item).clone(),
        };
        self.perform_page_step(&tab.id, step, RefMap::default())
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_are_bounded_ranked_and_keep_viewport_numbers() {
        let items: Vec<_> = (1..=64)
            .map(|n| ContentItem {
                kind: ItemKind::Post,
                image: false,
                href: format!("https://example.com/{n}"),
                text: match n {
                    1 => "Send payment".into(),
                    2 => "https://private.example/".into(),
                    63 => "Image".into(),
                    64 => "Rust conference https://private.example/".into(),
                    _ => "Other news".into(),
                },
            })
            .collect();
        let all: Vec<_> = items.iter().enumerate().collect();
        let rows = shortlist("open the post about Rust", "https://example.com/", &all);
        assert_eq!(rows.len(), 12);
        assert_eq!(rows[0].0, 3);
        assert_eq!(rows[11], (64, ItemKind::Post, "Rust conference".into()));
    }

    #[test]
    fn generic_labels_cannot_ground_a_description() {
        let mut item = ContentItem {
            kind: ItemKind::Image,
            image: true,
            href: "https://example.com/pin/42".into(),
            text: "Image".into(),
        };
        let rows = |item: &ContentItem| {
            shortlist(
                "open the sunset picture",
                "https://example.com/",
                &[(0, item)],
            )
        };
        assert!(rows(&item).is_empty());
        item.text = format!("{} Sunset at the lake", "山".repeat(90));
        assert!(rows(&item)[0].2.contains("Sunset"));
    }

    #[test]
    fn unrelated_controls_and_searches_stay_on_their_existing_routes() {
        for goal in [
            "click post button",
            "open image settings",
            "search for a pic",
            "play second video",
        ] {
            assert!(Goal::parse(goal).is_none());
        }
    }
}
