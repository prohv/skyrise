//! Context routes are intentionally host-specific. Never interpolate an arbitrary
//! user label into a path or inherit a query, fragment or account from another tab.
use super::github;
use reqwest::Url;

fn slug(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn gmail_account(url: &Url) -> Option<&str> {
    let account = url.path().strip_prefix("/mail/u/")?.split('/').next()?;
    (!account.is_empty() && account.bytes().all(|c| c.is_ascii_digit())).then_some(account)
}

fn search(url: &Url, query: &str) -> Option<String> {
    if query.trim().is_empty() || query.chars().any(char::is_control) {
        return None;
    }
    let host = url.host_str()?;
    let path = match host {
        "mail.google.com" => format!("/mail/u/{}/#search/{{query}}", gmail_account(url)?),
        "www.google.com" | "google.com" | "github.com" | "music.youtube.com" => {
            "/search?q={query}".into()
        }
        "www.youtube.com" | "youtube.com" => "/results?search_query={query}".into(),
        // Reuse only the site's primary search. Never guess between specialized
        // searches or silently drop a numbered Calendar account.
        "calendar.google.com" => return None,
        _ => {
            let (name, site) = super::SITES.iter().find(|(_, site)| site.host == host)?;
            site.search.get(&format!("search {name} for"))?.clone()
        }
    };
    Some(format!(
        "https://{host}{}",
        crate::templates::render_template(&path, query)
    ))
}

pub(crate) fn destination(source: &str, label: &str) -> Option<String> {
    let url = Url::parse(source).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    if let Some(query) = label.strip_prefix("search for ") {
        return search(&url, query);
    }
    let path = match host {
        "github.com" => {
            let (section, None) = github::section(label)? else {
                return None;
            };
            format!("/{}/{section}", github::from_url(source)?)
        }
        "mail.google.com" => {
            let account = gmail_account(&url)?;
            let folder = match label {
                "inbox" | "drafts" | "sent" | "starred" => label,
                "unread" => "search/is%3Aunread",
                _ => return None,
            };
            format!("/mail/u/{account}/#{folder}")
        }
        "vercel.com" => {
            let mut parts = url.path_segments()?;
            let team = parts.next()?;
            let project = parts.next()?;
            if !slug(team)
                || !slug(project)
                || matches!(
                    team,
                    "docs"
                        | "templates"
                        | "blog"
                        | "changelog"
                        | "guides"
                        | "account"
                        | "help"
                        | "kb"
                        | "integrations"
                        | "marketplace"
                        | "new"
                        | "login"
                        | "pricing"
                        | "solutions"
                        | "resources"
                        | "partners"
                )
                || matches!(
                    project,
                    "settings"
                        | "projects"
                        | "domains"
                        | "integrations"
                        | "billing"
                        | "members"
                        | "usage"
                        | "activity"
                )
            {
                return None;
            }
            if !matches!(label, "deployments" | "settings" | "logs" | "analytics") {
                return None;
            }
            format!("/{team}/{project}/{label}")
        }
        "www.youtube.com" | "youtube.com" => match label {
            "history" => "/feed/history".into(),
            "subscriptions" => "/feed/subscriptions".into(),
            "watch later" => "/playlist?list=WL".into(),
            _ => return None,
        },
        "music.youtube.com" => match label {
            "history" => "/history".into(),
            "library" => "/library".into(),
            _ => return None,
        },
        _ => return None,
    };
    Some(format!("https://{host}{path}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_search_keeps_site_account_and_literal_query() {
        for (source, expected) in [
            (
                "https://mail.google.com/mail/u/3/#sent",
                "https://mail.google.com/mail/u/3/#search/",
            ),
            (
                "https://www.google.com/search?q=old",
                "https://www.google.com/search?q=",
            ),
            (
                "https://www.youtube.com/watch?v=x",
                "https://www.youtube.com/results?search_query=",
            ),
            (
                "https://in.pinterest.com/pin/1/",
                "https://in.pinterest.com/search/pins/?q=",
            ),
            (
                "https://github.com/org/repo",
                "https://github.com/search?q=",
            ),
        ] {
            assert_eq!(
                destination(source, "search for C++ & Rust/#"),
                Some(format!("{expected}C%2B%2B%20%26%20Rust%2F%23"))
            );
        }
        for source in [
            "https://mail.google.com/mail/",
            "https://mail.google.com.fake.test/mail/u/0/",
            "https://unknown.test/",
            "http://github.com/",
            "https://www.google.com:8443/",
        ] {
            assert_eq!(destination(source, "search for private"), None);
        }
    }

    #[test]
    fn scoped_destinations() {
        for (source, label, expected) in [
            (
                "https://github.com/Org/Repo/tree/main?tab=1",
                "issues",
                "https://github.com/Org/Repo/issues",
            ),
            (
                "https://mail.google.com/mail/u/2/#inbox/xyz",
                "drafts",
                "https://mail.google.com/mail/u/2/#drafts",
            ),
            (
                "https://vercel.com/my-team/project-1/settings/env",
                "deployments",
                "https://vercel.com/my-team/project-1/deployments",
            ),
            (
                "https://music.youtube.com/watch?v=1",
                "history",
                "https://music.youtube.com/history",
            ),
            (
                "https://www.youtube.com/watch?v=1",
                "history",
                "https://www.youtube.com/feed/history",
            ),
        ] {
            assert_eq!(destination(source, label).as_deref(), Some(expected));
        }
    }
    #[test]
    fn reject_unrelated_origins_and_incomplete_paths() {
        for (source, label) in [
            ("https://github.com.fake.test/a/b", "issues"),
            ("https://github.com/orgs/example", "issues"),
            ("https://vercel.com/docs/builds", "deployments"),
            ("https://vercel.com/user/settings", "deployments"),
            ("https://vercel.com/team/project%2Fbad", "logs"),
            ("https://mail.google.com/mail/", "drafts"),
            ("https://mail.google.com/mail/u/someone/", "drafts"),
            ("https://user@mail.google.com/mail/u/0/", "sent"),
            ("http://music.youtube.com/", "history"),
            ("https://www.youtube.com:8421/", "history"),
            ("https://github.com/team/project", "issues in other/repo"),
        ] {
            assert_eq!(destination(source, label), None);
        }
    }
}
