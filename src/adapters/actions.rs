//! Explicit, site-bound actions. Never interpret arguments as commands or JS.
use crate::types::RiskTier;
use reqwest::Url;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Focus,
    Result,
    Seek,
    Prompt,
    Contact,
    Issue,
    Pull,
    Meeting,
    Search,
    Link,
    Locate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Action {
    pub site: &'static str,
    pub op: Operation,
    pub value: String,
}

pub(crate) struct Command {
    pub prefix: &'static str,
    pub site: &'static str,
    pub op: Operation,
    pub example: &'static str,
}

macro_rules! commands {
    ($(($prefix:literal,$site:literal,$op:ident,$example:literal)),* $(,)?) => {
        pub(crate) const COMMANDS: &[Command]=&[$(Command{prefix:$prefix,site:$site,op:Operation::$op,example:$example}),*];
    }
}
commands![
    ("focus github issue search", "github", Focus, ""),
    ("open chatgpt conversation", "chatgpt", Link, "Rust notes"),
    ("open gemini conversation", "gemini", Link, "Rust notes"),
    ("open deepseek conversation", "deepseek", Link, "Rust notes"),
    ("focus google result", "google", Result, "2"),
    ("seek youtube to", "youtube", Seek, "1:30"),
    ("seek youtube music to", "youtube music", Seek, "45"),
    (
        "prepare gemini prompt",
        "gemini",
        Prompt,
        "Explain iterators"
    ),
    (
        "prepare chatgpt prompt",
        "chatgpt",
        Prompt,
        "Explain iterators"
    ),
    (
        "prepare deepseek prompt",
        "deepseek",
        Prompt,
        "Explain iterators"
    ),
    ("open whatsapp chat with", "whatsapp", Contact, "Alex"),
    ("open github issue", "github", Issue, "42"),
    ("open github pr", "github", Pull, "17"),
    ("prepare google meet code", "meet", Meeting, "abc-defg-hij"),
    (
        "prepare youtube music search",
        "youtube music",
        Search,
        "Jazz"
    ),
    (
        "prepare github search",
        "github",
        Search,
        "is:issue is:open"
    ),
    ("prepare gmail search", "gmail", Search, "is:unread"),
    ("prepare linkedin search", "linkedin", Search, "Rust"),
    ("prepare calendar search", "calendar", Search, "Planning"),
    ("open google docs link", "docs", Link, "Project plan"),
    ("open notion link", "notion", Link, "Project plan"),
    ("open vercel link", "vercel", Link, "Preview"),
    ("open render link", "render dashboard", Link, "Preview"),
    ("open linkedin link", "linkedin", Link, "Jobs"),
    ("locate in google docs", "docs", Locate, "Project plan"),
    ("locate in notion", "notion", Locate, "Project plan"),
    ("locate in gmail", "gmail", Locate, "Invoice"),
    ("locate in calendar", "calendar", Locate, "Planning"),
    ("locate in vercel", "vercel", Locate, "Preview"),
    ("locate in render", "render dashboard", Locate, "Preview"),
    ("locate in linkedin", "linkedin", Locate, "Engineer"),
];

fn seconds(value: &str) -> Option<u32> {
    let mut total = 0u32;
    for (i, part) in value.split(':').enumerate() {
        if i > 2 || part.is_empty() || !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let n = part.parse::<u32>().ok()?;
        if i > 0 && (n >= 60 || part.len() != 2) {
            return None;
        }
        total = total.checked_mul(60)?.checked_add(n)?;
    }
    Some(total)
}

impl Action {
    pub(crate) fn parse(input: &str) -> Result<Option<Self>, ()> {
        let input = input.trim();
        let lower = input.to_ascii_lowercase();
        for c in COMMANDS {
            if c.op == Operation::Focus && lower == c.prefix {
                return Ok(Some(Self {
                    site: c.site,
                    op: c.op.clone(),
                    value: String::new(),
                }));
            }
            if lower == c.prefix || (c.op == Operation::Focus && lower.starts_with(c.prefix)) {
                return Err(());
            }
            if !lower
                .strip_prefix(c.prefix)
                .is_some_and(|s| s.starts_with(' '))
            {
                continue;
            }
            let arg = input[c.prefix.len()..].trim();
            if arg.is_empty() || arg.chars().any(char::is_control) || arg.len() > 2048 {
                return Err(());
            }
            let value = match c.op {
                Operation::Seek => seconds(arg).ok_or(())?.to_string(),
                Operation::Issue | Operation::Pull | Operation::Result => {
                    let n = arg.trim_start_matches('#').parse::<u32>().map_err(|_| ())?;
                    if n == 0 || c.op == Operation::Result && n > 50 {
                        return Err(());
                    }
                    n.to_string()
                }
                Operation::Meeting => {
                    if arg.len() != 12
                        || !arg.bytes().enumerate().all(|(i, c)| {
                            if i == 3 || i == 8 {
                                c == b'-'
                            } else {
                                c.is_ascii_alphabetic()
                            }
                        })
                    {
                        return Err(());
                    }
                    arg.to_ascii_lowercase()
                }
                Operation::Prompt => arg.to_owned(),
                _ if arg.chars().count() > 120 => return Err(()),
                _ => arg.to_owned(),
            };
            return Ok(Some(Self {
                site: c.site,
                op: c.op.clone(),
                value,
            }));
        }
        Ok(None)
    }

    pub(crate) fn accepts(&self, location: &str) -> bool {
        let Ok(url) = Url::parse(location) else {
            return false;
        };
        let Some(host) = url.host_str() else {
            return false;
        };
        if url.scheme() != "https"
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return false;
        }
        let primary = super::SITES[self.site].host.as_str();
        let allowed = host == primary
            || primary.strip_prefix("www.") == Some(host)
            || self.site == "notion"
                && matches!(host, "app.notion.com" | "www.notion.com" | "notion.com");
        allowed
            && match self.op {
                Operation::Result => url.path() == "/search",
                Operation::Issue | Operation::Pull => super::github::from_url(location).is_some(),
                _ => true,
            }
    }

    pub(crate) fn risk(&self) -> RiskTier {
        match self.op {
            Operation::Search | Operation::Meeting | Operation::Prompt | Operation::Contact => {
                RiskTier::Draft
            }
            Operation::Focus | Operation::Locate | Operation::Result => RiskTier::Read,
            _ => RiskTier::Navigate,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_command_is_bound_to_a_registered_site() {
        let mut sites = HashSet::new();
        let mut commands = HashSet::new();
        for cmd in COMMANDS {
            assert!(commands.insert(cmd.prefix));
            let example = format!("{} {}", cmd.prefix, cmd.example);
            let action = Action::parse(&example).unwrap().unwrap();
            assert_eq!(action.op, cmd.op);
            assert_eq!(action.site, cmd.site);
            let host = &super::super::SITES[action.site].host;
            let path = if cmd.site == "github" {
                "/owner/repo/issues"
            } else {
                "/search"
            };
            assert!(
                action.accepts(&format!("https://{host}{path}")),
                "{example}"
            );
            for bad in [
                format!("https://{host}.invalid{path}"),
                format!("https://unknown@{host}{path}"),
                format!("http://{host}{path}"),
                format!("https://{host}:9000{path}"),
            ] {
                assert!(!action.accepts(&bad), "{example}");
            }
            sites.insert(cmd.site);
        }
        assert_eq!(sites.len(), 16);
    }

    #[test]
    fn parse_data_without_reinterpreting_commands() {
        let action = Action::parse("Prepare Gemini prompt Seek YouTube to 4:22 in Brave")
            .unwrap()
            .unwrap();
        assert_eq!(action.value, "Seek YouTube to 4:22 in Brave");
        assert_eq!(action.risk(), RiskTier::Draft);
        assert_eq!(seconds("1:02:03"), Some(3723));
        for bad in ["1:60", "1:2", "1:-1", "1:02:03:04", "999999999999"] {
            assert!(seconds(bad).is_none());
        }
        for bad in [
            "open github issue 0",
            "open github pr 2 and submit",
            "focus google result 90",
            "prepare google meet code invalid",
            "prepare chatgpt prompt",
            "prepare gmail search a\nb",
        ] {
            assert!(Action::parse(bad).is_err(), "{bad}");
        }
        for pass in [
            "open github issues",
            "open github",
            "play music",
            "open gmail drafts",
            "search google for cats",
        ] {
            assert!(Action::parse(pass).unwrap().is_none(), "{pass}");
        }
    }
}
