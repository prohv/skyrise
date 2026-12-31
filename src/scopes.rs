use crate::{config::Config, types::Workspace};
use std::{collections::HashMap, sync::OnceLock};
static NAMES: OnceLock<HashMap<String, Workspace>> = OnceLock::new();
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub browser: Workspace,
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
    for &w in cfg.browsers.keys() {
        add(w.name(), w)?;
        match w {
            Workspace::Personal => add("chrome", w)?,
            Workspace::Work => add("brave", w)?,
            _ => (),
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
    for (id, scope) in &cfg.scopes {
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
    let default = cfg.general.default_workspace;
    cfg.general.default_workspace = names
        .get(default.name())
        .copied()
        .or_else(|| {
            (cfg.browsers.len() == 1 && default == Workspace::Personal)
                .then(|| *cfg.browsers.keys().next().unwrap())
        })
        .ok_or("missing default scope")?;
    Ok(())
}
pub fn install(cfg: &Config) {
    NAMES.set(names(cfg).expect("validated scopes")).unwrap();
}

fn domain_matches(host: &str, rule: &str) -> bool {
    let rule = rule.trim().to_ascii_lowercase();
    match rule.strip_prefix("*.") {
        Some(base) => host.strip_suffix(base).is_some_and(|s| s.ends_with('.')),
        None => host == rule,
    }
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
    lookup(s.strip_suffix(".exe")?)
}

#[cfg(test)]
mod tests {
    use super::*;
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
