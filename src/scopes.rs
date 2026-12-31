use crate::{config::Config, types::Workspace};
use std::{collections::HashMap, sync::OnceLock};
static PROCESSES: OnceLock<HashMap<String, Option<Workspace>>> = OnceLock::new();
static NAMES: OnceLock<HashMap<String, Workspace>> = OnceLock::new();
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub browser: Workspace,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub sites: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub domains: Vec<String>,
}
fn names(cfg: &Config) -> Result<HashMap<String, Workspace>, String> {
    let mut names = HashMap::new();
    let mut add = |name: &str, w| {
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || names.insert(name.clone(), w).is_some_and(|old| old != w) {
            return Err(format!("empty or conflicting scope alias: {name}"));
        }
        Ok(())
    };
    for (&w, b) in &cfg.browsers {
        add(w.name(), w)?;
        let process = b.process(w);
        let brand = process.trim_end_matches(".exe");
        if cfg
            .browsers
            .iter()
            .filter(|(id, c)| c.process(**id) == process)
            .count()
            == 1
        {
            add(brand, w)?
        }
        if let Some(p) = &b.profile {
            let label = std::path::Path::new(p)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            if cfg
                .browsers
                .iter()
                .filter(|(id, c)| c.process(**id) == process && c.profile == b.profile)
                .count()
                == 1
            {
                add(&format!("{brand} {label}"), w)?;
            }
        }
    }
    for (id, scope) in &cfg.scopes {
        add(id.name(), scope.browser)?;
        for alias in &scope.aliases {
            add(alias, scope.browser)?
        }
    }
    Ok(names)
}
pub fn validate(cfg: &mut Config) -> Result<(), String> {
    for (id, scope) in &mut cfg.scopes {
        if let Some(profile) = &scope.profile {
            let mut candidates = cfg.browsers.iter().filter(|(key, b)| {
                (**key == scope.browser
                    || b.process(**key) == format!("{}.exe", scope.browser.name()))
                    && b.profile.as_ref() == Some(profile)
            });
            let Some((&key, _)) = candidates.next().filter(|_| candidates.next().is_none()) else {
                return Err(format!(
                    "{} requires one matching browser profile",
                    id.name()
                ));
            };
            scope.browser = key;
        }
        if !cfg.browsers.contains_key(&scope.browser) {
            return Err(format!("unknown browser for {}", id.name()));
        }
        if scope
            .sites
            .iter()
            .chain(&scope.domains)
            .chain(&scope.keywords)
            .any(|s| s.trim().is_empty())
        {
            return Err("empty scope rule".into());
        }
    }
    let names = names(cfg)?;
    let default = cfg
        .general
        .default_scope
        .unwrap_or(cfg.general.default_workspace);
    cfg.general.default_workspace = names
        .get(default.name())
        .copied()
        .or_else(|| {
            (cfg.general.default_scope.is_none()
                && cfg.browsers.len() == 1
                && default == Workspace::Personal)
                .then(|| *cfg.browsers.keys().next().unwrap())
        })
        .ok_or("missing default scope")?;
    Ok(())
}
pub fn install(cfg: &Config) {
    let mut processes = HashMap::new();
    for (&id, b) in &cfg.browsers {
        processes
            .entry(b.process(id))
            .and_modify(|v| *v = None)
            .or_insert(Some(id));
    }
    PROCESSES.set(processes).unwrap();
    NAMES.set(names(cfg).expect("validated scopes")).unwrap();
}

fn domain_matches(host: &str, rule: &str) -> bool {
    let rule = rule.trim().to_ascii_lowercase();
    match rule.strip_prefix("*.") {
        Some(base) => host.strip_suffix(base).is_some_and(|s| s.ends_with('.')),
        None => host == rule,
    }
}
pub fn ambiguous(cfg: &Config, lower: &str) -> bool {
    let Some((_, name)) = lower.trim_end_matches(['.', '!', '?']).rsplit_once(" in ") else {
        return false;
    };
    if lookup(name).is_some() {
        return false;
    }
    cfg.browsers
        .iter()
        .filter(|(w, b)| b.process(**w).trim_end_matches(".exe") == name)
        .count()
        > 1
}
pub fn resolve(
    cfg: &Config,
    input: &str,
    active: Option<Workspace>,
    target: &str,
    legacy: Workspace,
) -> Result<Workspace, &'static str> {
    let lower = input
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .to_ascii_lowercase();
    if ambiguous(cfg, &lower) {
        return Err("Specify a browser profile");
    }
    if let Some(ws) = crate::tier0::extract_workspace_override(&lower)
        .1
        .or(active)
    {
        return Ok(ws);
    }
    let url = reqwest::Url::parse(target).ok();
    let host = url
        .as_ref()
        .and_then(|u| u.host_str())
        .unwrap_or("")
        .trim_start_matches("www.");
    let words = format!(" {lower} ");
    let mut matches = cfg
        .scopes
        .values()
        .filter(|scope| {
            scope.domains.iter().any(|d| domain_matches(host, d))
                || scope.sites.iter().any(|site| {
                    let key = site.trim().to_ascii_lowercase();
                    let alias = cfg
                        .aliases
                        .get(&key)
                        .and_then(|a| reqwest::Url::parse(&a.url).ok());
                    alias
                        .as_ref()
                        .and_then(|u| u.host_str())
                        .is_some_and(|h| h.trim_start_matches("www.") == host)
                        || host.split('.').next() == Some(key.as_str())
                })
                || scope
                    .keywords
                    .iter()
                    .any(|k| words.contains(&format!(" {} ", k.trim().to_ascii_lowercase())))
        })
        .map(|s| s.browser);
    if let Some(w) = matches.next() {
        if matches.any(|other| other != w) {
            return Err("Conflicting rules, specify scope");
        }
        return Ok(w);
    }
    if cfg.general.default_scope.is_some()
        && matches!(legacy, Workspace::Work | Workspace::Personal)
    {
        return Ok(cfg.general.default_workspace);
    }
    if let Some(s) = cfg.scopes.get(&legacy) {
        return Ok(s.browser);
    }
    if cfg.browsers.contains_key(&legacy) {
        return Ok(legacy);
    }
    if !matches!(legacy, Workspace::Personal | Workspace::Work) {
        return Err("Unknown configured scope");
    }
    Ok(cfg.general.default_workspace)
}
pub fn route(
    cfg: &Config,
    input: &str,
    active: Option<Workspace>,
    plan: &mut crate::types::Plan,
) -> Result<(), &'static str> {
    for step in &mut plan.steps {
        if let crate::types::Step::Open {
            workspace, target, ..
        } = step
        {
            *workspace = resolve(cfg, input, active, target, *workspace)?;
            plan.workspace = *workspace;
        } else if let crate::types::Step::Draft {
            workspace,
            surface_id: None,
            ..
        } = step
        {
            *workspace = plan.workspace;
        }
    }
    Ok(())
}

pub fn lookup(s: &str) -> Option<Workspace> {
    if let Some(names) = NAMES.get() {
        return names.get(s).copied();
    }
    match s {
        "personal" | "chrome" => Some(Workspace::Personal),
        "work" | "brave" => Some(Workspace::Work),
        _ => None,
    }
}
pub fn executable(s: &str) -> Option<Workspace> {
    if let Some(p) = PROCESSES.get() {
        return p.get(s).copied().flatten();
    }
    lookup(s.strip_suffix(".exe")?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_default_replaces_legacy_site_assignments() {
        let raw =
            include_str!("../config.example.toml").replace("default_workspace", "default_scope");
        let c = Config::from_toml_str(&raw).unwrap();
        assert_eq!(
            resolve(
                &c,
                "open github",
                None,
                "https://github.com",
                Workspace::Work
            ),
            Ok(Workspace::Personal)
        );
    }
    #[test]
    fn draft_uses_routed_browser_without_typing_the_scope() {
        let cfg = Config::from_toml_str(include_str!("../config.example.toml")).unwrap();
        let input = "ask chatgpt Hello in chrome";
        let mut plan = crate::recipes::match_recipe(input, &cfg.templates).unwrap();
        route(&cfg, input, None, &mut plan).unwrap();
        assert!(
            matches!(&plan.steps[1],crate::types::Step::Draft{workspace:Workspace::Personal,text,..} if text=="Hello")
        );
    }
    #[test]
    fn routing() {
        let raw=format!("{}\n[scopes.jobs]\nbrowser='personal'\naliases=['career']\nsites=['github']\ndomains=['*.jobs.org']",include_str!("../config.example.toml"));
        let c = Config::from_toml_str(&raw).unwrap();
        let pick = |text, url, active| resolve(&c, text, active, url, Workspace::Work).unwrap();
        assert_eq!(names(&c).unwrap()["career"], Workspace::Personal);
        assert_eq!(
            pick("open github", "https://github.com", None),
            Workspace::Personal
        );
        assert_eq!(
            pick(
                "open github in brave",
                "https://github.com",
                Some(Workspace::Personal)
            ),
            Workspace::Work
        );
        assert_eq!(
            pick("open", "https://a.jobs.org", None),
            Workspace::Personal
        );
        assert_eq!(pick("open", "https://notjobs.org", None), Workspace::Work);
        assert!(Config::from_toml_str(&raw.replace("career", "work")).is_err());
    }
}
