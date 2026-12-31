use crate::{config::Config, types::Workspace};
use std::{collections::HashMap, sync::OnceLock};
static NAMES: OnceLock<HashMap<String, Workspace>> = OnceLock::new();
pub fn install(cfg: &Config) {
    let mut names = HashMap::new();
    for &w in cfg.browsers.keys() {
        names.insert(w.name().to_owned(), w);
        if let Some(alias) = match w {
            Workspace::Personal => Some("chrome"),
            Workspace::Work => Some("brave"),
            _ => None,
        } {
            names.insert(alias.into(), w);
        }
    }
    NAMES.set(names).unwrap();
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
