use super::*;
use std::collections::HashSet;

fn config() -> Config {
    Config::from_toml_str(include_str!("../../config.example.toml")).unwrap()
}

fn destination(plan: Plan) -> (Workspace, String) {
    let [Step::Open {
        workspace,
        target,
        reuse_domain: None,
    }] = plan.steps.as_slice()
    else {
        panic!("expected one direct navigation")
    };
    assert_eq!(plan.workspace, *workspace);
    (*workspace, target.clone())
}

#[test]
fn bundled_routes_are_unique_and_reachable() {
    let cfg = config();
    let mut seen = HashSet::new();
    for site in SITES.values() {
        for (key, path) in site.pages.iter().chain(&site.search) {
            assert!(seen.insert(key));
            assert!(path.starts_with('/') && !path.starts_with("//"));
            let command = if site.search.contains_key(key) {
                assert_eq!(path.matches("{query}").count(), 1);
                format!("{key} Rust")
            } else {
                format!("open {key}")
            };
            let Some(Resolution::Plan(plan)) = resolve(&command, &cfg) else {
                panic!("{command}")
            };
            let (_, target) = destination(plan);
            assert_eq!(
                target,
                format!("https://{}{}", site.host, path.replace("{query}", "Rust"))
            );
            assert_eq!(
                reqwest::Url::parse(&target).unwrap().host_str(),
                Some(site.host.as_str())
            );
        }
    }
}

#[test]
fn github_context_requires_a_repository_on_the_exact_origin() {
    for url in [
        "https://github.com.evil.test/a/b",
        "http://github.com/a/b",
        "https://github.com:8443/a/b",
        "https://github.com/settings/profile",
        "https://github.com/orgs/owner/repositories",
        "https://github.com/a",
        "https://github.com/a/b%2Fc",
    ] {
        assert!(github::from_url(url).is_none(), "{url}");
    }
    let input = "show pull requests";
    let Some(Resolution::Repository(section)) = resolve(input, &config()) else {
        panic!()
    };
    let tab = Surface {
        id: "personal:1".into(),
        workspace: Workspace::Personal,
        title: String::new(),
        location: "https://github.com/Ab-C/My.Repo/tree/main/src?x=1#foo".into(),
        active: true,
    };
    assert_eq!(
        destination(from_tab(input, section, &tab).unwrap()),
        (
            Workspace::Personal,
            "https://github.com/Ab-C/My.Repo/pulls".into()
        )
    );
}

#[test]
fn unrelated_or_malformed_requests_fall_through() {
    let cfg = config();
    for input in [
        "play youtube music",
        "open the second picture",
        "open issues in owner/..",
        "open issues in a/b/c",
        "open releases in a/b?x",
        "search google maps for ",
        "open youtube history and delete it",
        "open issues in brave",
    ] {
        assert!(resolve(input, &cfg).is_none(), "{input}");
    }
}

#[test]
fn searches_preserve_query_boundaries_and_workspace() {
    let cfg = config();
    for (input, ws, url) in [
        (
            "search gmail for from:Me + R&D",
            Workspace::Personal,
            "https://mail.google.com/mail/#search/from%3AMe%20%2B%20R%26D",
        ),
        (
            "search npm for @scope/pkg in Chrome",
            Workspace::Personal,
            "https://www.npmjs.com/search?q=%40scope%2Fpkg",
        ),
        (
            "search pinterest for C# & Tea in Brave",
            Workspace::Work,
            "https://in.pinterest.com/search/pins/?q=C%23%20%26%20Tea",
        ),
        (
            "search linkedin jobs for Rust",
            Workspace::Work,
            "https://www.linkedin.com/jobs/search/?keywords=Rust",
        ),
    ] {
        let Some(Resolution::Plan(plan)) = resolve(input, &cfg) else {
            panic!("{input}")
        };
        assert_eq!(destination(plan), (ws, url.into()));
    }
}

#[test]
fn catalog_lists_every_command_and_uses_public_https_hosts() {
    let mut output = Vec::new();
    list_sites(&mut output).unwrap();
    let listing = String::from_utf8(output).unwrap();
    for site in SITES.values() {
        assert!(listing.contains(&format!("({})", site.host)));
        for page in site.pages.keys() {
            assert!(listing.contains(&format!("  open {page}\n")));
        }
        for prefix in site.search.keys() {
            assert!(listing.contains(&format!("  {prefix} <query>\n")));
        }
    }
}
