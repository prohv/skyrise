//! Resolve navigation only. Policy, cancellation and CDP stay in the engine.
pub(crate) mod actions;
pub(crate) mod context;
mod github;
#[cfg(test)]
mod tests;

use crate::{
    config::Config,
    templates::render_template,
    tier0::extract_workspace_override,
    types::{Plan, Step, Workspace},
};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Site {
    host: String,
    workspace: Workspace,
    pages: BTreeMap<String, String>,
    #[serde(default)]
    search: BTreeMap<String, String>,
}

static SITES: LazyLock<BTreeMap<String, Site>> = LazyLock::new(|| {
    toml::from_str(include_str!("routes.toml")).expect("invalid bundled site routes")
});

pub(crate) enum Resolution {
    Plan(Plan),
    Context(String),
}

pub(crate) fn page_labels(cfg: &Config) -> impl Iterator<Item = &'static str> + '_ {
    SITES.iter().flat_map(|(name, site)| {
        let home = cfg.aliases.contains_key(name) && !site.pages.contains_key(name);
        site.pages
            .keys()
            .chain(home.then_some(name))
            .map(String::as_str)
    })
}

pub(crate) fn list_sites(mut out: impl std::io::Write) -> std::io::Result<()> {
    for (name, site) in SITES.iter() {
        writeln!(out, "{name} ({})", site.host)?;
        for cmd in actions::COMMANDS.iter().filter(|cmd| cmd.site == name) {
            writeln!(
                out,
                "  {}",
                format!("{} {}", cmd.prefix, cmd.example).trim_end()
            )?;
        }
        for page in site.pages.keys() {
            writeln!(out, "  open {page}")?;
        }
        for prefix in site.search.keys() {
            writeln!(out, "  {prefix} <query>")?;
        }
        if name == "github" {
            for (label, _) in github::SECTIONS {
                writeln!(out, "  open {label} in <owner>/<repo>")?;
            }
        }
    }
    Ok(())
}

fn open(goal: &str, workspace: Workspace, target: String) -> Plan {
    Plan {
        goal: goal.trim().into(),
        workspace,
        steps: vec![Step::Open {
            workspace,
            target,
            reuse_domain: None,
        }],
    }
}

// Already parsed queries must not be interpreted again as workspace suffixes.
pub(crate) fn resolve_search(
    input: &str,
    label: &str,
    query: &str,
    ws: Option<Workspace>,
    cfg: &Config,
) -> Option<Resolution> {
    let prefix = format!("search {label} for");
    SITES.iter().find_map(|(name, site)| {
        let template = site.search.get(&prefix)?;
        Some(site.plan(input, name, &render_template(template, query), ws, cfg))
    })
}

impl Site {
    fn plan(
        &self,
        input: &str,
        name: &str,
        path: &str,
        ws: Option<Workspace>,
        cfg: &Config,
    ) -> Resolution {
        let workspace = ws
            .or_else(|| cfg.aliases.get(name).map(|a| a.workspace))
            .or_else(|| {
                cfg.templates
                    .get(&format!("{name}_search"))
                    .map(|t| t.workspace)
            })
            .unwrap_or(self.workspace);
        Resolution::Plan(open(
            input,
            workspace,
            format!("https://{}{path}", self.host),
        ))
    }
}

pub(crate) fn resolve(input: &str, cfg: &Config) -> Option<Resolution> {
    let trimmed = input.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (body, ws) = extract_workspace_override(&lower);
    let page = ["open ", "show ", "go to "]
        .iter()
        .find_map(|prefix| body.strip_prefix(prefix))
        .map(|p| p.trim_end_matches(['.', '!', '?']).trim());
    for (name, site) in SITES.iter() {
        let plan = |path: &str| site.plan(input, name, path, ws, cfg);
        if let Some(path) = page.and_then(|p| site.pages.get(p)) {
            return Some(plan(path));
        }
        for (prefix, template) in &site.search {
            if let Some(rest) = body.strip_prefix(prefix).and_then(|s| s.strip_prefix(' ')) {
                let query = &trimmed[body.len() - rest.len()..body.len()];
                if !query.trim().is_empty() {
                    return Some(plan(&render_template(template, query)));
                }
            }
        }
        if name == "github" {
            if let Some((section, repo)) = page.and_then(github::section) {
                if let Some(repo) = repo {
                    return Some(plan(&format!("/{}/{section}", github::repository(repo)?)));
                }
                if ws.is_none() {
                    return Some(Resolution::Context(page?.to_owned()));
                }
            }
        }
    }
    None
}

#[cfg(test)]
pub(crate) fn route_examples() -> Vec<(String, Workspace, String)> {
    let mut cases = Vec::new();
    for site in SITES.values() {
        for (label, path) in &site.pages {
            cases.push((
                format!("open {label}"),
                site.workspace,
                format!("https://{}{path}", site.host),
            ));
        }
        for (prefix, template) in &site.search {
            cases.push((
                format!("{prefix} Rust"),
                site.workspace,
                format!(
                    "https://{}{}",
                    site.host,
                    template.replace("{query}", "Rust")
                ),
            ));
        }
    }
    cases
}
