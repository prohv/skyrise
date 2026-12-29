use reqwest::Url;

pub(super) const SECTIONS: [(&str, &str); 4] = [
    ("issues", "issues"),
    ("pull requests", "pulls"),
    ("releases", "releases"),
    ("actions", "actions"),
];

pub(super) fn section(page: &str) -> Option<(&'static str, Option<&str>)> {
    for (label, path) in SECTIONS {
        if page == label {
            return Some((path, None));
        }
        if let Some(repo) = page
            .strip_prefix(label)
            .and_then(|s| s.strip_prefix(" in "))
        {
            return Some((path, Some(repo)));
        }
    }
    None
}

pub(super) fn repository(pair: &str) -> Option<&str> {
    let (owner, repo) = pair.split_once('/')?;
    if owner.is_empty()
        || !owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        || matches!(
            owner.to_ascii_lowercase().as_str(),
            "orgs"
                | "users"
                | "settings"
                | "topics"
                | "search"
                | "marketplace"
                | "features"
                | "collections"
                | "sponsors"
                | "notifications"
                | "explore"
                | "trending"
                | "login"
                | "account"
                | "apps"
                | "teams"
                | "enterprises"
                | "pulls"
                | "issues"
        )
        || matches!(repo, "" | "." | "..")
        || !repo
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    {
        return None;
    }
    Some(pair)
}

pub(super) fn from_url(location: &str) -> Option<String> {
    let url = Url::parse(location).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("github.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let mut parts = url.path_segments()?;
    let pair = format!("{}/{}", parts.next()?, parts.next()?);
    repository(&pair)?;
    Some(pair)
}
