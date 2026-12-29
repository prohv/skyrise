//! Context routes are intentionally host-specific. Never interpolate an arbitrary
//! user label into a path or inherit a query, fragment or account from another tab.
use super::github;
use reqwest::Url;

fn slug(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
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
    let path = match host {
        "github.com" => {
            let (section, None) = github::section(label)? else {
                return None;
            };
            format!("/{}/{section}", github::from_url(source)?)
        }
        "mail.google.com" => {
            let account = url.path().strip_prefix("/mail/u/")?.split('/').next()?;
            if account.is_empty() || !account.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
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
