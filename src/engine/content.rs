//! A single navigation decision over a fresh, visible set of links.
use std::time::Instant;

use super::{state::CommandClass, Engine};
use crate::drivers::content::Snapshot;
use crate::drivers::observe::{sanitize_ax_name, RefMap};
use crate::drivers::vision;
use crate::error::EngineError;
use crate::policy::allowed_item;
use crate::types::{
    ContentDecision, ContentItem, ExecutionOutcome, ItemKind, Step, Surface, Workspace,
};

#[derive(Debug, PartialEq)]
enum Selection {
    Position(usize),
    Last,
    Corner { bottom: bool, right: bool },
    Relative { below: bool, anchor: String },
    Unique,
    Description,
}

pub(super) struct Goal {
    kind: Option<ItemKind>,
    selection: Selection,
    description: Option<String>,
    pub(super) site: Option<String>,
    pub(super) workspace: Option<Workspace>,
}

fn kind(word: &str) -> Option<ItemKind> {
    match word {
        "photo" | "photograph" | "picture" | "image" | "pic" | "pin" => Some(ItemKind::Image),
        "post" | "tweet" => Some(ItemKind::Post),
        "article" | "story" => Some(ItemKind::Article),
        "card" | "item" => Some(ItemKind::Card),
        _ => None,
    }
}

fn position(word: &str) -> Option<usize> {
    match word {
        "any" | "first" => Some(1),
        "second" => Some(2),
        "third" => Some(3),
        "fourth" => Some(4),
        "fifth" => Some(5),
        "sixth" => Some(6),
        "seventh" => Some(7),
        "eighth" => Some(8),
        "ninth" => Some(9),
        "tenth" => Some(10),
        "eleventh" => Some(11),
        "twelfth" => Some(12),
        "thirteenth" => Some(13),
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
        if matches!(words.as_slice(), ["can" | "could" | "would", "you", ..]) {
            words.drain(..2);
        }
        if words.first() == Some(&"please") {
            words.remove(0);
        }
        let prefix_len = match words.as_slice() {
            ["take", "me", "to", ..] | ["let", "me", "see", ..] => 3,
            ["bring" | "pull", "up", ..] => 2,
            ["open" | "click" | "view" | "show" | "pick" | "select", ..] => 1,
            _ => return None,
        };
        words.drain(..prefix_len);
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
            ["last", noun] | [noun, "last"] if kind(noun).is_some() => Selection::Last,
            ["a" | "an", noun] if kind(noun).is_some() => Selection::Unique,
            [noun, "number", n] if kind(noun).is_some() => {
                position(n).map_or(Selection::Description, Selection::Position)
            }
            [noun, "below", anchor @ ..] | [noun, "next", "to", anchor @ ..]
                if kind(noun).is_some() =>
            {
                Selection::Relative {
                    below: words[1] == "below",
                    anchor: anchor.strip_prefix(&["the"]).unwrap_or(anchor).join(" "),
                }
            }
            [vertical @ ("top" | "bottom"), horizontal @ ("left" | "right"), noun]
                if kind(noun).is_some() =>
            {
                Selection::Corner {
                    bottom: *vertical == "bottom",
                    right: *horizontal == "right",
                }
            }
            [corner @ ("top-left" | "top-right" | "bottom-left" | "bottom-right"), noun]
                if kind(noun).is_some() =>
            {
                Selection::Corner {
                    bottom: corner.starts_with("bottom"),
                    right: corner.ends_with("right"),
                }
            }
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
        let description = if selection == Selection::Description {
            match words.as_slice() {
                [noun, "of" | "about" | "with" | "titled" | "called", text @ ..]
                    if kind(noun).is_some() =>
                {
                    Some(
                        text.strip_prefix(&["a"])
                            .or_else(|| text.strip_prefix(&["an"]))
                            .or_else(|| text.strip_prefix(&["the"]))
                            .unwrap_or(text)
                            .join(" "),
                    )
                }
                [text @ .., noun] if kind(noun).is_some() => Some(text.join(" ")),
                _ => None,
            }
        } else {
            None
        }
        .filter(|text| !text.is_empty());
        Some(Self {
            kind: Some(requested),
            selection,
            description,
            site,
            workspace,
        })
    }

    // The general router may recognize indirect wording without a content noun.
    pub(super) fn inferred() -> Self {
        Self {
            kind: None,
            selection: Selection::Description,
            description: None,
            site: None,
            workspace: None,
        }
    }

    pub(super) fn described_image(&self) -> bool {
        self.kind == Some(ItemKind::Image) && self.selection == Selection::Description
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

/// Use the first top edge of each band so a chain of slightly offset cards cannot
/// merge two separate rows. Ties fall back to geometry, destination and index.
const ROW_TOLERANCE: i32 = 16;

fn reading_order(items: &mut [(usize, &ContentItem)], rtl: bool) {
    items.sort_by_key(|(index, item)| (item.bounds.y, item.bounds.x, *index));
    let mut rest = items;
    while let Some((_, first)) = rest.first() {
        let row_end =
            rest.partition_point(|(_, item)| item.bounds.y - first.bounds.y <= ROW_TOLERANCE);
        let (row, tail) = rest.split_at_mut(row_end);
        row.sort_by(|(ai, a), (bi, b)| {
            let x = if rtl {
                b.bounds.x.cmp(&a.bounds.x)
            } else {
                a.bounds.x.cmp(&b.bounds.x)
            };
            x.then(a.bounds.y.cmp(&b.bounds.y))
                .then(a.href.cmp(&b.href))
                .then(ai.cmp(bi))
        });
        rest = tail;
    }
}

fn corner(items: &[(usize, &ContentItem)], bottom: bool, right: bool) -> Option<usize> {
    let y = if bottom {
        items.iter().map(|(_, item)| item.bounds.y).max()
    } else {
        items.iter().map(|(_, item)| item.bounds.y).min()
    }?;
    let x = |item: &ContentItem| {
        if right {
            -(item.bounds.x + item.bounds.width)
        } else {
            item.bounds.x
        }
    };
    let mut row = items
        .iter()
        .enumerate()
        .filter(|(_, (_, item))| (item.bounds.y - y).abs() <= ROW_TOLERANCE)
        .map(|(i, (_, item))| (x(item), i + 1))
        .collect::<Vec<_>>();
    row.sort_unstable();
    unambiguous(&row)
}

fn unambiguous<T: Ord>(ranked: &[(T, usize)]) -> Option<usize> {
    let (score, position) = ranked.first()?;
    if ranked.get(1).is_some_and(|(next, _)| next == score) {
        return None;
    }
    Some(*position)
}

fn relative(
    items: &[(usize, &ContentItem)],
    all: &[ContentItem],
    below: bool,
    anchor: &str,
) -> Option<usize> {
    if anchor.is_empty() || matches!(anchor, "that" | "this" | "it") {
        return None;
    }
    let mut matches = all.iter().enumerate().filter(|(_, item)| {
        item.text
            .split(" | ")
            .any(|label| label.eq_ignore_ascii_case(anchor))
    });
    let (anchor_index, anchor) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let a = anchor.bounds;
    let mut ranked = Vec::new();
    for (i, (index, item)) in items.iter().enumerate() {
        let b = item.bounds;
        if *index == anchor_index {
            continue;
        }
        let dx = (a.x - b.x - b.width).max(b.x - a.x - a.width);
        let dy = (a.y - b.y - b.height).max(b.y - a.y - a.height);
        let center_x = (2 * (a.x - b.x) + a.width - b.width).abs();
        let center_y = (2 * (a.y - b.y) + a.height - b.height).abs();
        if below && b.y >= a.y + a.height {
            ranked.push(((dx >= 0, dy, center_x), i + 1));
        } else if !below && dx >= 0 && dy < 0 {
            ranked.push(((false, dx, center_y), i + 1));
        }
    }
    ranked.sort_unstable();
    unambiguous(&ranked)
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
    async fn resolve_visual(
        &mut self,
        goal: &str,
        tab: &Surface,
        snapshot: &Snapshot,
        refs: &RefMap,
        items: &[(usize, &ContentItem)],
    ) -> Result<usize, &'static str> {
        let visible: Vec<_> = items
            .iter()
            .enumerate()
            .filter(|(_, (_, item))| allowed_item(&snapshot.url, item))
            .collect();
        if snapshot.incomplete || visible.len() > vision::MAX_TILES {
            return Err("incomplete_visual_coverage");
        }
        if visible.is_empty() {
            return Err("policy_blocked");
        }
        self.timeout_stage = "Vision selection timed out";
        self.set_command_class(CommandClass::Visual);
        if !self.planner.vision_ready().await {
            return Err("vision_unavailable");
        }
        if !self.planner.can_infer() {
            return Err("vision_unavailable");
        }
        let bounds: Vec<_> = visible.iter().map(|(_, (_, item))| item.bounds).collect();
        let sheet = vision::contact_sheet(refs, &tab.id, &snapshot.url, &bounds)
            .await
            .map_err(|_| "vision_unavailable")?;
        tracing::debug!(target: "skyrise::stages", inference_count = 1, "visual inference");
        match self
            .planner
            .choose_visual(goal, sheet.image, visible.len())
            .await
        {
            Ok(ContentDecision::OpenItem(label)) => {
                let (position, (_, item)) = visible[label - 1];
                if item.image_source.is_some()
                    && visible.iter().any(|(other, (_, candidate))| {
                        *other != position && candidate.image_source == item.image_source
                    })
                {
                    return Err("no_unique_match");
                }
                Ok(position + 1)
            }
            Ok(ContentDecision::Ambiguous) => Err("no_unique_match"),
            Ok(ContentDecision::InsufficientEvidence) => Err("no_visual_match"),
            _ => Err("vision_unavailable"),
        }
    }

    pub(super) async fn open_content(
        &mut self,
        goal: &str,
        tab: &Surface,
        request: Goal,
    ) -> Result<ExecutionOutcome, EngineError> {
        let started = Instant::now();
        self.timeout_stage = "Content inspection timed out";
        let (snapshot, refs) = self.drivers.visible_content(&tab.id).await?;
        if snapshot.url != tab.location {
            return Err(EngineError::Planner(
                "page changed during content lookup".into(),
            ));
        }
        let mut items: Vec<_> = snapshot
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| request.accepts(item))
            .collect();
        if request.kind == Some(ItemKind::Image) {
            reading_order(&mut items, snapshot.rtl);
        }
        let observation_ms = started.elapsed().as_millis();
        let decisions = Instant::now();
        let mut inference_count = 0;
        let mut shortlist_count = 0;
        let mut model_rejection = None;
        let selected = match request.selection {
            Selection::Description => {
                if let Some(description) = request
                    .description
                    .as_deref()
                    .filter(|_| !snapshot.incomplete)
                {
                    let exact: Vec<_> = items
                        .iter()
                        .enumerate()
                        .filter(|(_, (_, item))| {
                            item.text
                                .split(" | ")
                                .any(|label| label.eq_ignore_ascii_case(description))
                        })
                        .map(|(i, _)| i + 1)
                        .collect();
                    match exact.as_slice() {
                        [one] => Some(*one),
                        [] => None,
                        _ => {
                            model_rejection = Some("no_unique_match");
                            None
                        }
                    }
                } else {
                    None
                }
            }
            _ if snapshot.incomplete => None,
            Selection::Position(n) => Some(n),
            Selection::Last => Some(items.len()),
            Selection::Corner { bottom, right } => corner(&items, bottom, right),
            Selection::Relative { below, ref anchor } => {
                relative(&items, &snapshot.items, below, anchor)
            }
            Selection::Unique if items.len() == 1 => Some(1),
            Selection::Unique => None,
        };
        let selected = if selected.is_none()
            && model_rejection.is_none()
            && request.selection == Selection::Description
        {
            let rows = shortlist(goal, &snapshot.url, &items);
            shortlist_count = rows.len();
            let visual_goal = request.kind == Some(ItemKind::Image)
                && !items.is_empty()
                && (self.vision_mode == super::VisionMode::Always
                    || request.description.is_some()
                        && rows.first().is_none_or(|(_, _, label)| {
                            rows.len() > 1
                                && rows
                                    .iter()
                                    .all(|(_, _, other)| label.eq_ignore_ascii_case(other))
                        }));
            if visual_goal
                && self.planner.vision_enabled()
                && self.vision_mode != super::VisionMode::Shadow
            {
                let start = Instant::now();
                let decision = self
                    .resolve_visual(goal, tab, &snapshot, &refs, &items)
                    .await;
                self.vision_ms = Some(start.elapsed().as_millis());
                match decision {
                    Ok(position) => Some(position),
                    Err(reason) => {
                        model_rejection = Some(reason);
                        None
                    }
                }
            } else if visual_goal {
                model_rejection = Some("vision_unavailable");
                None
            } else if rows.is_empty() {
                None
            } else {
                inference_count = 1;
                tracing::debug!(target: "skyrise::stages", inference_count, screenshots = 0,
                    shortlist_count, "content inference");
                match self.planner.choose_content(goal, &rows).await? {
                    ContentDecision::OpenItem(item) => Some(item),
                    reason => {
                        model_rejection = Some(match reason {
                            ContentDecision::Ambiguous => "no_unique_match",
                            ContentDecision::InsufficientEvidence => "insufficient_evidence",
                            ContentDecision::Unsupported => "unsupported",
                            ContentDecision::OpenItem(_) => unreachable!(),
                        });
                        None
                    }
                }
            }
        } else {
            selected
        };
        let chosen = selected
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| items.get(i));
        let rejection =
            if snapshot.incomplete && !matches!(request.selection, Selection::Description) {
                "incomplete_observation"
            } else if items.is_empty() {
                "no_eligible_owner"
            } else if chosen.is_some_and(|(_, item)| !allowed_item(&snapshot.url, item)) {
                "policy_blocked"
            } else if chosen.is_none() {
                model_rejection.unwrap_or("no_unique_match")
            } else {
                "none"
            };
        tracing::debug!(target: "skyrise::stages", observation_ms, decision_ms = decisions.elapsed().as_millis(),
            workspace = ?tab.workspace, tab = super::state::opaque_tab(&tab.id), inspected = snapshot.inspected,
            visible = snapshot.items.len(), matching_kind = items.len(), shortlist_count, inference_count,
            selected = chosen.map(|(index, _)| index + 1), rejection, "content decision");
        if rejection == "policy_blocked" {
            return Ok(ExecutionOutcome::Ignored(
                "content destination blocked".into(),
            ));
        }
        if rejection == "no_eligible_owner" {
            return Ok(ExecutionOutcome::Ignored(
                "no supported visible item".into(),
            ));
        }
        let Some((index, item)) = chosen else {
            return Ok(ExecutionOutcome::Ignored(
                match rejection {
                    "unsupported" => "unsupported content operation",
                    "insufficient_evidence" => "no matching visible description",
                    "incomplete_observation" => "too many items in view",
                    "incomplete_visual_coverage" => "too many pictures for a visual match",
                    "vision_unavailable" => "visual selection unavailable",
                    "no_visual_match" => "no match in inspected images",
                    _ => "no unique visible item",
                }
                .into(),
            ));
        };
        let step = Step::OpenItem {
            page: snapshot.url,
            index: *index,
            item: (*item).clone(),
        };
        self.perform_page_step(&tab.id, step, refs).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Bounds;

    fn picture(label: &str, x: i32, y: i32, width: i32, height: i32) -> ContentItem {
        ContentItem {
            kind: ItemKind::Image,
            text: label.into(),
            href: format!("https://gallery.example/{label}"),
            image: true,
            image_source: None,
            bounds: Bounds {
                x,
                y,
                width,
                height,
            },
        }
    }

    #[test]
    fn visual_order_and_physical_corners_with_shuffled_masonry_rows() {
        let all = [
            picture("Meadow", 200, 190, 150, 120),
            picture("Sky", 200, 0, 150, 190),
            picture("Lake", 0, 12, 150, 150),
            picture("Canyon", 0, 175, 150, 95),
        ];
        for (rtl, expected) in [(false, [2, 1, 3, 0]), (true, [1, 2, 0, 3])] {
            let mut items: Vec<_> = all.iter().enumerate().collect();
            reading_order(&mut items, rtl);
            assert_eq!(items.iter().map(|(i, _)| *i).collect::<Vec<_>>(), expected);
            let pick = |bottom, right| items[corner(&items, bottom, right).unwrap() - 1].0;
            assert_eq!(pick(false, true), 1);
            assert_eq!(pick(true, false), 3);
        }
    }

    #[test]
    fn below_prefers_overlap_and_relative_selection_requires_a_unique_anchor() {
        let mut all = vec![
            picture("Lake", 210, 30, 150, 100),
            picture("Bay", 0, 135, 150, 80),
            picture("Field", 200, 170, 130, 100),
            picture("Hill", 370, 35, 130, 140),
        ];
        let items: Vec<_> = all.iter().enumerate().collect();
        assert_eq!(relative(&items, &all, true, "lake"), Some(3));
        assert_eq!(relative(&items, &all, false, "lake"), Some(4));
        assert_eq!(relative(&items, &all, true, "that"), None);
        all.push(picture("Lake", 0, 250, 100, 100));
        assert_eq!(
            relative(
                &all.iter().enumerate().collect::<Vec<_>>(),
                &all,
                true,
                "lake"
            ),
            None
        );
    }

    #[test]
    fn position_thirteen_is_resolved_before_the_prompt_limit() {
        let goal = Goal::parse("open the thirteenth picture").unwrap();
        assert_eq!(goal.selection, Selection::Position(13));
        assert_eq!(
            Goal::parse("open the picture below the lake")
                .unwrap()
                .selection,
            Selection::Relative {
                below: true,
                anchor: "lake".into()
            }
        );
    }

    #[test]
    fn descriptions_are_bounded_ranked_and_keep_viewport_numbers() {
        let items: Vec<_> = (1..=64)
            .map(|n| ContentItem {
                kind: ItemKind::Post,
                image: false,
                image_source: None,
                bounds: Default::default(),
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
            image_source: None,
            bounds: Default::default(),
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
