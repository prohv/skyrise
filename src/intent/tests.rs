use super::*;

#[test]
fn conservative_edit_distance() {
    for (a, b) in [
        ("opne", "open"),
        ("gitub", "github"),
        ("youttube", "youtube"),
        ("histiry", "history"),
    ] {
        assert!(fuzzy::near(a, b));
        assert!(fuzzy::near(b, a));
    }
    for (a, b) in [
        ("yt", "xt"),
        ("open", "open"),
        ("hist", "history"),
        ("foo1", "foo2"),
        ("opne", "oven"),
    ] {
        assert!(!fuzzy::near(a, b));
    }
}

#[test]
fn score_ties_and_insufficient_evidence_do_not_select_a_route() {
    let choices = ["youtube lists", "youtube lasts"];
    assert!(rank("youtube losts", true, false, choices.into_iter()).is_err());
    assert_eq!(
        rank("youtube lasts", true, false, choices.into_iter()).unwrap(),
        Some("youtube lasts")
    );
    assert_eq!(
        rank("youtube losts", false, false, choices.into_iter()).unwrap(),
        None
    );
}

#[test]
fn leave_other_actions_and_payloads_alone() {
    let cfg = Config::from_toml_str(include_str!("../../config.example.toml")).unwrap();
    for text in [
        "close youtube",
        "don't open gmail",
        "open the second picture",
        "play lofi on youtube",
        "ask gemini open youtube history",
        "draft chatgpt show gmail",
        "opne youtbe history",
        "find cats on youtbe",
        "search npm for ",
        "open gmail drafts and delete them",
        "youtube histroy",
    ] {
        assert!(matches!(interpret(text, &cfg), Ok(None)), "{text}");
    }
}

#[test]
fn vocabulary_targets_exist() {
    let cfg = Config::from_toml_str(include_str!("../../config.example.toml")).unwrap();
    for label in VOCAB.phrases.values() {
        assert!(
            adapters::resolve(&format!("open {label}"), &cfg).is_some(),
            "{label}"
        );
    }
}

#[test]
fn alternative_phrasing_covers_the_catalog() {
    use crate::types::Step;
    let cfg = Config::from_toml_str(include_str!("../../config.example.toml")).unwrap();
    for (command, workspace, url) in adapters::route_examples() {
        let alt = command
            .replacen("open ", "could you bring up ", 1)
            .replacen("search ", "look up ", 1);
        let Some(Resolution::Plan(plan)) = interpret(&alt, &cfg).unwrap() else {
            panic!("{alt}")
        };
        let [Step::Open { target, .. }] = plan.steps.as_slice() else {
            panic!("{alt}")
        };
        assert_eq!(plan.workspace, workspace, "{alt}");
        assert_eq!(
            reqwest::Url::parse(target).unwrap(),
            reqwest::Url::parse(&url).unwrap(),
            "{alt}"
        );
    }
}

#[test]
fn workspace_words_in_a_query_are_data() {
    let cfg = Config::from_toml_str(include_str!("../../config.example.toml")).unwrap();
    let Some(Resolution::Plan(plan)) = interpret("find tabs in Brave on gmail", &cfg).unwrap()
    else {
        panic!()
    };
    assert_eq!(plan.workspace, Workspace::Personal);
    assert!(
        matches!(&plan.steps[..],[crate::types::Step::Open{target,..}] if target.ends_with("tabs%20in%20Brave"))
    );
}

#[test]
#[ignore = "manual local intent latency measurement"]
fn measure_intent_latency() {
    let cfg = Config::from_toml_str(include_str!("../../config.example.toml")).unwrap();
    let mut samples = Vec::new();
    for _ in 0..250 {
        for text in [
            "open youtube history",
            "take me to my yt subscriptions",
            "open gitub",
            "find Rust jobs on linkedin",
            "show my subscriptions on youtube",
            "open history",
            "click the second picture",
            "bring up my yt histroy",
        ] {
            let start = std::time::Instant::now();
            let _ = std::hint::black_box(interpret(text, &cfg));
            samples.push(start.elapsed());
        }
    }
    samples.sort_unstable();
    println!(
        "{} local intent calls: p50 {:?}, p95 {:?}",
        samples.len(),
        samples[samples.len() / 2],
        samples[samples.len() * 95 / 100]
    );
}

#[test]
fn local_search_preserves_queries_and_named_sites_win() {
    let cfg = Config::from_toml_str(include_str!("../../config.example.toml")).unwrap();
    for input in [
        "Search for C++ & Rust?",
        "serach of C++ & Rust?",
        "can you please search for C++ & Rust?",
    ] {
        assert!(interpret(input, &cfg).unwrap().is_none());
        assert_eq!(
            local_search(input).as_deref(),
            Some("search for C++ & Rust?")
        );
    }
    assert!(local_search("search youtube for Rust").is_none());
    for input in [
        "search youtube for Rust",
        "search for Rust on youtube",
        "serach of Rust on youtube",
    ] {
        let Some(Resolution::Plan(plan)) = interpret(input, &cfg).unwrap() else {
            panic!("{input}")
        };
        assert!(
            matches!(&plan.steps[..], [crate::types::Step::Open {target,..}] if target == "https://www.youtube.com/results?search_query=Rust")
        );
    }
}
