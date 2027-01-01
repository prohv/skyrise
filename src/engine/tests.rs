use std::time::Duration;

use super::state::StageTimings;
use super::*;
use crate::drivers::observe::{self, AxRef, PageSnapshot};
use crate::drivers::player::Hint;
use crate::drivers::MockDriver;
use crate::types::{ControlAction, Intent, MediaAction, Plan, Step, Surface, Workspace};

fn test_config() -> Config {
    Config::from_toml_str(include_str!("../../config.example.toml")).unwrap()
}

fn test_engine(canned_responses: Vec<String>, surfaces: Vec<Surface>) -> (Engine, MockDriver) {
    let cfg = test_config();
    let mock = MockDriver::with_surfaces(surfaces);
    let drivers = DriverRegistry::new_mock(mock.clone());
    let planner = LlmPlanner::with_canned_responses(&cfg.planner, canned_responses);
    (Engine::new(cfg, drivers, planner), mock)
}

fn canned_chat(dto_json: &str) -> String {
    serde_json::json!({
        "choices": [{
            "finish_reason": "stop",
            "message": { "content": dto_json }
        }]
    })
    .to_string()
}

#[test]
fn detects_double_esc_within_400ms() {
    let t0 = Instant::now();
    assert!(!is_double_esc(None, t0));
    assert!(is_double_esc(Some(t0), t0 + Duration::from_millis(250)));
    assert!(!is_double_esc(Some(t0), t0 + Duration::from_millis(500)));
}

#[tokio::test]
async fn replay_tier0_alias_media_and_workspace_override() {
    let (mut engine, mock) = test_engine(vec![], vec![]);

    engine
        .handle_event(InputEvent::Utterance("pause music".into()))
        .await;
    engine
        .handle_event(InputEvent::Utterance("open gmail".into()))
        .await;
    engine
        .handle_event(InputEvent::Utterance("open gmail in brave".into()))
        .await;

    assert_eq!(engine.state, EngineState::Idle);
    assert_eq!(
        mock.executed_intents(),
        vec![
            Intent::Media {
                command: MediaAction::Pause
            },
            Intent::Open {
                workspace: Workspace::Personal,
                target: "https://mail.google.com".into()
            },
            Intent::Open {
                workspace: Workspace::Work,
                target: "https://mail.google.com".into()
            },
        ]
    );
}

#[tokio::test]
async fn replay_tier1_llm_routed_focus_and_draft_only() {
    let surfaces = vec![Surface {
        id: "personal:wa1".into(),
        workspace: Workspace::Personal,
        title: "WhatsApp".into(),
        location: "https://web.whatsapp.com/".into(),
        active: true,
    }];
    let canned = vec![
        canned_chat(r#"{"focus":"1"}"#),
        canned_chat(r#"{"draft":{"tab":"1","text":"on my way"}}"#),
    ];
    let (mut engine, mock) = test_engine(canned, surfaces);

    engine
        .handle_event(InputEvent::Utterance("switch to my whatsapp chat".into()))
        .await;
    engine
        .handle_event(InputEvent::Utterance("message whatsapp on my way".into()))
        .await;

    assert_eq!(engine.state, EngineState::Idle);
    assert_eq!(
        mock.executed_intents(),
        vec![
            Intent::Focus {
                surface_id: "personal:wa1".into()
            },
            Intent::Draft {
                workspace: Workspace::Personal,
                surface_id: Some("personal:wa1".into()),
                app_hint: None,
                text: "on my way".into(),
            },
        ]
    );
}

fn work_tabs() -> Vec<Surface> {
    ["work:1", "work:2"]
        .into_iter()
        .map(|id| Surface {
            id: id.into(),
            workspace: Workspace::Work,
            title: id.into(),
            location: "https://github.com".into(),
            active: false,
        })
        .collect()
}

#[tokio::test]
async fn daily_commands_need_no_model() {
    let (mut engine, mock) = test_engine(vec![], vec![]);
    for cmd in [
        "open GitHub",
        "please open GitHub",
        "search GitHub for rust",
        "pause",
    ] {
        engine.handle_event(InputEvent::Utterance(cmd.into())).await;
    }
    let steps = mock.executed_steps_list();
    assert_eq!(steps.len(), 4);
    for step in &steps[..2] {
        assert!(
            matches!(step,Step::Open{workspace:Workspace::Work,target,..} if target.trim_end_matches('/')=="https://github.com")
        );
    }
    assert!(matches!(&steps[2],Step::Open{target,..} if target.contains("github.com/search")));
    assert!(matches!(
        steps[3],
        Step::Media {
            command: MediaAction::Pause
        }
    ));
}

#[tokio::test]
async fn explicit_search_preserves_player_words_in_query() {
    let (mut engine, mock) = test_engine(vec![], vec![]);
    for command in [
        "google how to speed up rust",
        "youtube search play second video",
        "make it 1.5x",
    ] {
        engine
            .handle_event(InputEvent::Utterance(command.into()))
            .await;
    }
    let steps = mock.executed_steps_list();
    assert_eq!(steps.len(), 2);
    assert!(
        matches!(&steps[0], Step::Open { target, .. } if target.ends_with("q=how%20to%20speed%20up%20rust"))
    );
    assert!(
        matches!(&steps[1], Step::Open { target, .. } if target.ends_with("search_query=play%20second%20video"))
    );
    assert!(Hint::for_context("make it 1.5x").unwrap().speed);
}

#[tokio::test]
async fn llm_only_bypasses_recipes_and_reuses_the_chosen_plan() {
    let (engine, mock) = test_engine(
        vec![
            canned_chat(r#"{"play_yt_music":"A & B"}"#),
            canned_chat(r#"{"search_github":"a+b"}"#),
        ],
        vec![],
    );
    let mut engine = engine.with_llm_only(true);
    engine
        .handle_event(InputEvent::Utterance("play youtube music A & B".into()))
        .await;
    engine
        .handle_event(InputEvent::Utterance("search github for a+b".into()))
        .await;
    let steps = mock.executed_steps_list();
    assert_eq!(steps.len(), 3);
    assert!(matches!(&steps[0], Step::Open { target, .. }
        if target == "https://music.youtube.com/search?q=A%20%26%20B"));
    assert!(matches!(steps[1], Step::Playback(_)));
    assert!(
        matches!(&steps[2], Step::Open { target, workspace: Workspace::Work, .. }
        if target == "https://github.com/search?q=a%2Bb")
    );
}

#[tokio::test]
async fn unknown_does_not_start_page_actions() {
    let (mut engine, mock) =
        test_engine(vec![canned_chat(r#"{"unknown":"ambiguous"}"#)], work_tabs());
    mock.push_snapshot(PageSnapshot {
        surface_id: "work:1".into(),
        url: String::new(),
        title: String::new(),
        refs: vec![],
    });
    engine
        .handle_event(InputEvent::Utterance("do it".into()))
        .await;
    assert_eq!(mock.snapshots.lock().unwrap().len(), 1);
    assert!(mock.executed_steps_list().is_empty());
}

#[tokio::test]
async fn replay_close_confirmation_and_cancel() {
    let canned = vec![
        canned_chat(r#"{"close":"1"}"#),
        canned_chat(r#"{"close":"2"}"#),
    ];
    let (mut engine, mock) = test_engine(canned, work_tabs());

    engine
        .handle_event(InputEvent::Utterance("close work tab 1".into()))
        .await;
    assert!(matches!(engine.state, EngineState::AwaitingConfirm { .. }));
    assert!(mock.executed_intents().is_empty());

    engine.handle_event(InputEvent::Confirm).await;
    assert_eq!(engine.state, EngineState::Idle);
    assert_eq!(
        mock.executed_intents(),
        vec![Intent::Close {
            surface_id: "work:1".into()
        }]
    );

    engine
        .handle_event(InputEvent::Utterance("close work tab 2".into()))
        .await;
    assert!(matches!(engine.state, EngineState::AwaitingConfirm { .. }));
    engine.handle_event(InputEvent::Cancel).await;
    assert_eq!(engine.state, EngineState::Idle);
    assert_eq!(mock.executed_intents().len(), 1);
}

#[tokio::test]
async fn replacement_or_expiry_invalidates_close() {
    let close = canned_chat(r#"{"close":"1"}"#);
    let unknown = canned_chat(r#"{"unknown":"unsupported"}"#);
    let (mut engine, mock) = test_engine(vec![close.clone(), unknown, close], work_tabs());
    engine
        .handle_event(InputEvent::Utterance("close tab".into()))
        .await;
    engine
        .handle_event(InputEvent::Utterance("do something strange".into()))
        .await;
    assert!(engine.running_plan.is_none());
    engine.confirm_plan().await;
    assert_eq!(engine.status, "Nothing to confirm");

    engine
        .handle_event(InputEvent::Utterance("close tab".into()))
        .await;
    engine.state = EngineState::AwaitingConfirm {
        until: tokio::time::Instant::now(),
    };
    engine.handle_event(InputEvent::Confirm).await;
    assert_eq!(engine.state, EngineState::Idle);
    assert!(engine.running_plan.is_none());
    assert!(mock.executed_steps_list().is_empty());
}

#[tokio::test]
async fn replay_double_esc_resets_to_idle() {
    let canned = vec![canned_chat(r#"{"close":"1"}"#)];
    let (mut engine, mock) = test_engine(canned, work_tabs());

    engine
        .handle_event(InputEvent::Utterance("close tab".into()))
        .await;
    assert!(matches!(engine.state, EngineState::AwaitingConfirm { .. }));

    engine.handle_event(InputEvent::Cancel).await;
    engine.handle_event(InputEvent::Cancel).await;
    assert_eq!(engine.state, EngineState::Idle);
    assert!(engine.running_plan.is_none());
    assert!(mock.executed_intents().is_empty());
}

#[tokio::test]
async fn plan_resumes_after_confirm_and_rejects_oversized_plans_up_front() {
    let (mut engine, mock) = test_engine(vec![], vec![]);
    let plan = Plan {
        goal: "pause-resume".into(),
        workspace: Workspace::Personal,
        steps: vec![
            Step::Open {
                workspace: Workspace::Personal,
                target: "https://example.com".into(),
                reuse_domain: None,
            },
            Step::Close {
                surface_id: "personal:mock1".into(),
            },
            Step::Media {
                command: MediaAction::Play,
            },
        ],
    };

    engine
        .start_plan(plan, "test", StageTimings::default())
        .await;
    assert!(matches!(engine.state, EngineState::AwaitingConfirm { .. }));
    assert_eq!(mock.executed_steps_list().len(), 1);

    engine.handle_event(InputEvent::Confirm).await;
    assert_eq!(engine.state, EngineState::Idle);
    assert_eq!(mock.executed_steps_list().len(), 3);

    // Enforce max_steps stop
    let mut cfg = test_config();
    cfg.general.max_plan_steps = 2;
    let mock2 = MockDriver::with_surfaces(vec![]);
    let mut bounded = Engine::new(
        cfg.clone(),
        DriverRegistry::new_mock(mock2.clone()),
        LlmPlanner::with_canned_responses(&cfg.planner, vec![]),
    );
    let long_plan = Plan {
        goal: "too-long".into(),
        workspace: Workspace::Personal,
        steps: vec![
            Step::Media {
                command: MediaAction::Play,
            },
            Step::Media {
                command: MediaAction::Pause,
            },
            Step::Media {
                command: MediaAction::Next,
            },
        ],
    };
    bounded
        .start_plan(long_plan, "test", StageTimings::default())
        .await;
    assert_eq!(bounded.state, EngineState::Idle);
    assert!(mock2.executed_steps_list().is_empty());
    assert_eq!(bounded.status, "Too many steps");
}

#[tokio::test]
async fn timed_out_inference_returns_to_idle_without_replaying() {
    let (mut engine, mock) = test_engine(vec![], work_tabs());
    engine.config.general.command_limits.page_ms = 40;
    engine.planner.simulate_cold_start();
    engine
        .handle_event(InputEvent::Utterance("close tab".into()))
        .await;
    assert_eq!(engine.state, EngineState::Idle);
    assert_eq!(engine.status, "Model still warming up");
    engine.handle_event(InputEvent::Confirm).await;
    engine
        .handle_event(InputEvent::Utterance("pause".into()))
        .await;
    assert_eq!(
        mock.executed_steps_list(),
        vec![Step::Media {
            command: MediaAction::Pause
        }]
    );
}

#[tokio::test]
async fn configured_model_limit_prevents_an_extra_decision() {
    let (mut engine, mock) = feed(vec![]);
    engine.config.general.command_limits.simple_model_calls = 0;
    engine
        .handle_event(InputEvent::Utterance(
            "show me the mountain landscape picture".into(),
        ))
        .await;
    assert!(mock.executed_steps_list().is_empty());
    engine
        .handle_event(InputEvent::Utterance("pause".into()))
        .await;
    assert!(matches!(
        mock.executed_steps_list().as_slice(),
        [Step::Media {
            command: MediaAction::Pause
        }]
    ));
}

#[tokio::test]
async fn cancel_interrupts_inference_and_drops_queued_commands() {
    let (mut engine, mock) = test_engine(vec![], work_tabs());
    engine.planner.simulate_cold_start();
    let (tx, rx) = mpsc::unbounded_channel();
    tx.send(InputEvent::Utterance("close tab".into())).unwrap();
    let events = async move {
        tokio::task::yield_now().await;
        tx.send(InputEvent::Utterance("pause".into())).unwrap();
        tx.send(InputEvent::Cancel).unwrap();
        tx.send(InputEvent::Utterance("next".into())).unwrap();
    };
    tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(engine.run(rx), events);
    })
    .await
    .expect("cancel should interrupt a stalled model");
    assert_eq!(
        mock.executed_steps_list(),
        vec![Step::Media {
            command: MediaAction::Next
        }]
    );
}

#[tokio::test]
async fn queued_confirmation_cannot_authorize_a_future_close() {
    let (engine, mock) = test_engine(vec![canned_chat(r#"{"close":"1"}"#)], work_tabs());
    let (tx, rx) = mpsc::unbounded_channel();
    tx.send(InputEvent::Utterance("close tab".into())).unwrap();
    tx.send(InputEvent::Confirm).unwrap();
    drop(tx);
    engine.run(rx).await;
    assert!(mock.executed_steps_list().is_empty());
}

#[tokio::test]
async fn local_captions_do_not_wait_for_model_warmup() {
    let tab = work_tabs().remove(0);
    let (mut engine, mock) = test_engine(vec![], vec![tab.clone()]);
    engine.planner.simulate_cold_start();
    mock.push_snapshot(PageSnapshot {
        surface_id: tab.id,
        url: tab.location,
        title: tab.title,
        refs: vec![AxRef {
            ref_id: "@e1".into(),
            backend_node_id: 1,
            role: "button".into(),
            name: "CC".into(),
            state: observe::ControlState {
                toggle: Some(false),
                ..Default::default()
            },
        }],
    });
    engine
        .handle_event(InputEvent::Utterance("enable captions".into()))
        .await;
    assert!(engine.planner.warming_up());
    assert!(matches!(
        mock.executed_steps_list().as_slice(),
        [Step::Control {
            action: ControlAction::Toggle(true),
            ..
        }]
    ));
}

#[tokio::test]
async fn menu_uses_one_refresh_and_fresh_ids() {
    let tab = Surface {
        id: "work:menu".into(),
        workspace: Workspace::Work,
        title: "Player".into(),
        location: "https://example.org/watch".into(),
        active: true,
    };
    let (mut engine, mock) = test_engine(
        vec![
            canned_chat(r#"{"action":"expand","ref_id":"@e1"}"#),
            canned_chat(r#"{"action":"toggle","ref_id":"@e25","text":"on"}"#),
        ],
        vec![tab.clone()],
    );
    for (name, state) in [
        (
            "Options",
            observe::ControlState {
                expanded: Some(false),
                popup: true,
                ..Default::default()
            },
        ),
        (
            "Captions",
            observe::ControlState {
                toggle: Some(false),
                ..Default::default()
            },
        ),
    ] {
        mock.push_snapshot(PageSnapshot {
            surface_id: tab.id.clone(),
            url: tab.location.clone(),
            title: tab.title.clone(),
            refs: vec![AxRef {
                ref_id: "@e1".into(),
                backend_node_id: if state.popup { 1 } else { 2 },
                role: "button".into(),
                name: name.into(),
                state,
            }],
        });
    }
    engine
        .handle_event(InputEvent::Utterance("enable captions".into()))
        .await;
    assert_eq!(
        mock.executed_steps_list(),
        vec![
            Step::Control {
                ref_id: "@e1".into(),
                action: ControlAction::Expand
            },
            Step::Control {
                ref_id: "@e25".into(),
                action: ControlAction::Toggle(true)
            }
        ]
    );
}

#[tokio::test]
async fn exact_selection_uses_the_only_visible_menu_and_reobserves_without_inference() {
    let tab = work_tabs().remove(0);
    let (mut engine, mock) = test_engine(vec![], vec![tab.clone()]);
    for (role, name, state) in [
        (
            "button",
            "Display options",
            observe::ControlState {
                visible: true,
                expanded: Some(false),
                popup: true,
                ..Default::default()
            },
        ),
        (
            "menuitemradio",
            "Compact view",
            observe::ControlState {
                visible: true,
                toggle: Some(false),
                ..Default::default()
            },
        ),
    ] {
        mock.push_snapshot(PageSnapshot {
            surface_id: tab.id.clone(),
            url: tab.location.clone(),
            title: tab.title.clone(),
            refs: vec![AxRef {
                ref_id: "@e1".into(),
                backend_node_id: if state.popup { 1 } else { 2 },
                role: role.into(),
                name: name.into(),
                state,
            }],
        });
    }
    engine
        .handle_event(InputEvent::Utterance("select compact view".into()))
        .await;
    assert!(matches!(mock.executed_steps_list().as_slice(), [
        Step::Control { action: ControlAction::Expand, .. },
        Step::Control { ref_id, action: ControlAction::Select(_) }
    ] if ref_id == "@e25"));
}

#[tokio::test]
async fn page_executes_one_decision_without_model_confirmation() {
    let surfaces = vec![Surface {
        id: "personal:tab1".into(),
        workspace: Workspace::Personal,
        title: "Settings".into(),
        location: "https://example.com/settings".into(),
        active: true,
    }];
    let canned = vec![canned_chat(
        r#"{"action":"click","ref_id":"@e1","text":null,"reason":null}"#,
    )];
    let (mut engine, mock) = test_engine(canned, surfaces);
    let snap = PageSnapshot {
        surface_id: "personal:tab1".into(),
        url: "https://example.com/settings".into(),
        title: "Settings".into(),
        refs: vec![AxRef {
            ref_id: "@e1".into(),
            backend_node_id: 42,
            role: "link".into(),
            name: "Account".into(),
            state: Default::default(),
        }],
    };
    mock.push_snapshot(snap);

    engine
        .handle_event(InputEvent::Utterance("click account link".into()))
        .await;

    assert_eq!(engine.state, EngineState::Idle);
    assert_eq!(
        mock.executed_steps_list(),
        vec![Step::ClickRef {
            ref_id: "@e1".into()
        }]
    );
}

fn feed(canned: Vec<String>) -> (Engine, MockDriver) {
    use crate::types::{ContentItem, ItemKind};
    let url = "https://www.pinterest.com/";
    let tab = Surface {
        id: "work:feed".into(),
        workspace: Workspace::Work,
        title: "Feed".into(),
        location: url.into(),
        active: true,
    };
    let (engine, mock) = test_engine(canned, vec![tab]);
    let items = [
        ("news/1", ItemKind::Post, "Rust news"),
        ("pin/11", ItemKind::Image, "Lake"),
        ("pin/22", ItemKind::Image, "Mountain"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (path, kind, text))| ContentItem {
        href: format!("{url}{path}"),
        kind,
        text: text.into(),
        image: kind == ItemKind::Image,
        image_source: None,
        bounds: crate::types::Bounds {
            x: (i as i32) * 120,
            y: 0,
            width: 100,
            height: 100,
        },
    })
    .collect();
    *mock.content.lock().unwrap() = Some(crate::drivers::content::Snapshot {
        url: url.into(),
        items,
        ..Default::default()
    });
    (engine, mock)
}

#[tokio::test]
async fn positions_use_visible_order_by_kind_without_inference() {
    for (command, index) in [
        ("open any pic on Pinterest", 1),
        ("open the second picture on Pinterest in Brave!", 2),
        ("open the top-right picture on Pinterest", 2),
        ("click on image #2 here", 2),
        ("show me the post on this page", 0),
        ("open the 3rd item", 2),
    ] {
        let (mut engine, mock) = feed(vec![]);
        engine
            .handle_event(InputEvent::Utterance(command.into()))
            .await;
        assert!(
            matches!(mock.executed_steps_list().as_slice(),
            [Step::OpenItem {index:i, ..}] if *i == index),
            "{command}"
        );
    }
}

#[tokio::test]
async fn content_requires_a_clear_target_and_the_original_page() {
    for command in [
        "open picture",
        "open a picture",
        "open image 0",
        "open fourth pin",
        "open any pic on X",
        "open any pic in Chrome",
        "open any pic on pinterest.com.evil",
    ] {
        let (mut engine, mock) = feed(vec![]);
        engine
            .handle_event(InputEvent::Utterance(command.into()))
            .await;
        assert!(mock.executed_steps_list().is_empty(), "{command}");
    }
    let (mut engine, mock) = feed(vec![]);
    mock.content
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .url
        .push_str("changed");
    engine
        .handle_event(InputEvent::Utterance("open any pic".into()))
        .await;
    assert!(mock.executed_steps_list().is_empty());
}

#[tokio::test]
async fn blocked_item_never_renumbers_later_items() {
    for href in [
        "https://other.example/pin",
        "https://www.pinterest.com/%64elete/1",
        "https://www.pinterest.com/?action=send",
        "https://user@www.pinterest.com/pin/1",
        "http://www.pinterest.com/pin",
        "javascript:alert(1)",
        "https://www.pinterest.com/#logout",
    ] {
        let (mut engine, mock) = feed(vec![]);
        mock.content.lock().unwrap().as_mut().unwrap().items[1].href = href.into();
        engine
            .handle_event(InputEvent::Utterance("open first picture".into()))
            .await;
        assert!(mock.executed_steps_list().is_empty(), "{href}");
    }
}

#[tokio::test]
async fn descriptions_use_only_listed_items_and_keep_qualifiers() {
    for (command, reply, expected) in [
        (
            "could you pull up the alpine picture",
            r#"{"evidence":"Alpine describes mountains","selection":"Mountain"}"#,
            Some(2),
        ),
        (
            "open the post about Rust",
            r#"{"evidence":"Rust news","selection":"Rust news"}"#,
            Some(0),
        ),
        (
            "open the second picture of a car",
            r#"{"evidence":"No label mentions cars","selection":""}"#,
            None,
        ),
        (
            "open the riverside pic",
            r#"{"evidence":"Unlisted candidate","selection":"Does not exist"}"#,
            None,
        ),
        (
            "open the riverside pic",
            r#"{"evidence":"Lake","selection":"Lake","url":"https://other.test"}"#,
            None,
        ),
        (
            "open the riverside pic",
            r#"{"evidence":"","selection":"Lake"}"#,
            None,
        ),
        (
            "open the riverside pic",
            r#"{"evidence":"More than one match","selection":"@ambiguous"}"#,
            None,
        ),
    ] {
        let (mut engine, mock) = feed(vec![canned_chat(reply)]);
        engine
            .handle_event(InputEvent::Utterance(command.into()))
            .await;
        let steps = mock.executed_steps_list();
        match expected {
            Some(index) => assert!(
                matches!(steps.as_slice(), [Step::OpenItem {index:i,..}] if *i==index),
                "{command}"
            ),
            None => assert!(steps.is_empty(), "{command}"),
        }
    }
}

#[tokio::test]
async fn indirect_content_uses_router_then_one_grounded_choice() {
    let (mut engine, mock) = feed(vec![
        canned_chat(r#"{"browse":"1"}"#),
        canned_chat(r#"{"evidence":"Mountain photo","selection":"Mountain"}"#),
    ]);
    engine
        .handle_event(InputEvent::Utterance("take me to the mountain one".into()))
        .await;
    assert!(matches!(
        mock.executed_steps_list().as_slice(),
        [Step::OpenItem { index: 2, .. }]
    ));
}

#[tokio::test]
async fn a_unique_exact_caption_uses_no_model() {
    let (mut engine, mock) = feed(vec![]);
    engine
        .handle_event(InputEvent::Utterance(
            "open the picture of a mountain".into(),
        ))
        .await;
    assert!(matches!(
        mock.executed_steps_list().as_slice(),
        [Step::OpenItem { index: 2, .. }]
    ));
}

#[tokio::test]
async fn named_gallery_ordinal_takes_precedence_over_active_player() {
    let (mut engine, mock) = feed(vec![]);
    mock.surfaces.lock().unwrap().push(Surface {
        id: "personal:player".into(),
        workspace: Workspace::Personal,
        title: "Playing video - YouTube".into(),
        location: "https://www.youtube.com/watch?v=fixture".into(),
        active: true,
    });
    engine
        .handle_event(InputEvent::Utterance(
            "open the second picture on Pinterest".into(),
        ))
        .await;
    assert!(
        matches!(mock.executed_steps_list().as_slice(), [Step::OpenItem { index: 2, item, .. }]
        if item.href.ends_with("/pin/22"))
    );
}

#[tokio::test]
async fn native_site_routes_run_without_a_planner() {
    let (mut engine, mock) = test_engine(vec![], vec![]);
    for (input, workspace, target) in [
        (
            "show YouTube subscriptions in Brave",
            Workspace::Work,
            "https://www.youtube.com/feed/subscriptions",
        ),
        (
            "open youtube music library",
            Workspace::Personal,
            "https://music.youtube.com/library",
        ),
        (
            "search Google Maps for C++ & Tea? in Brave",
            Workspace::Work,
            "https://www.google.com/maps/search/?api=1&query=C%2B%2B%20%26%20Tea%3F",
        ),
        (
            "open releases in prohv/skyrise",
            Workspace::Work,
            "https://github.com/prohv/skyrise/releases",
        ),
        (
            "open github notifications in chrome",
            Workspace::Personal,
            "https://github.com/notifications",
        ),
    ] {
        engine
            .handle_event(InputEvent::Utterance(input.into()))
            .await;
        assert_eq!(
            mock.executed_intents().last(),
            Some(&Intent::Open {
                workspace,
                target: target.into()
            }),
            "{input}"
        );
    }
    assert_eq!(mock.executed_steps_list().len(), 5);
}

#[tokio::test]
async fn bundled_sites_reach_the_driver_through_normal_routing() {
    for (input, workspace, target) in crate::adapters::route_examples() {
        let (mut engine, mock) = test_engine(vec![], vec![]);
        engine
            .handle_event(InputEvent::Utterance(input.clone()))
            .await;
        let intents = mock.executed_intents();
        let [Intent::Open {
            workspace: actual,
            target: url,
        }] = intents.as_slice()
        else {
            panic!("{input}: expected exactly one navigation, got {intents:?}");
        };
        assert_eq!(workspace, *actual, "{input}");
        // Configured aliases may omit a homepage's trailing slash.
        assert_eq!(
            reqwest::Url::parse(url).unwrap(),
            reqwest::Url::parse(&target).unwrap(),
            "{input}"
        );
    }
}

#[tokio::test]
async fn flexible_navigation_and_search_use_the_normal_driver() {
    for (input, target, workspace) in [
        ("open gitub", "https://github.com", Workspace::Work),
        (
            "yt subscriptions please",
            "https://www.youtube.com/feed/subscriptions",
            Workspace::Personal,
        ),
        (
            "find tips for Rust on gh",
            "https://github.com/search?q=tips%20for%20Rust",
            Workspace::Work,
        ),
        (
            "hey can u please opne my yt subscriptions",
            "https://www.youtube.com/feed/subscriptions",
            Workspace::Personal,
        ),
        (
            "pull up my subs",
            "https://www.youtube.com/feed/subscriptions",
            Workspace::Personal,
        ),
        (
            "take me to my yt subscriptions",
            "https://www.youtube.com/feed/subscriptions",
            Workspace::Personal,
        ),
        (
            "subscriptions on yt please",
            "https://www.youtube.com/feed/subscriptions",
            Workspace::Personal,
        ),
        (
            "show my history on yt music",
            "https://music.youtube.com/history",
            Workspace::Personal,
        ),
        (
            "bring up youtbe history in Brave",
            "https://www.youtube.com/feed/history",
            Workspace::Work,
        ),
        (
            "open github notifcations",
            "https://github.com/notifications",
            Workspace::Work,
        ),
        (
            "find remote Rust developer jobs on linkedin in brave",
            "https://www.linkedin.com/jobs/search/?keywords=remote%20Rust%20developer",
            Workspace::Work,
        ),
        (
            "look up play  C++ & Rust? on yt",
            "https://www.youtube.com/results?search_query=play%20%20C%2B%2B%20%26%20Rust%3F",
            Workspace::Personal,
        ),
        (
            "please find npm for @scope/Lib",
            "https://www.npmjs.com/search?q=%40scope%2FLib",
            Workspace::Work,
        ),
    ] {
        let (mut engine, mock) = test_engine(vec![], vec![]);
        engine
            .handle_event(InputEvent::Utterance(input.into()))
            .await;
        assert_eq!(
            mock.executed_intents(),
            vec![Intent::Open {
                workspace,
                target: target.into()
            }],
            "{input}"
        );
    }
}

#[tokio::test]
async fn ambiguous_history_does_not_guess_or_call_the_planner() {
    let (mut engine, mock) = test_engine(vec![], vec![]);
    engine
        .handle_event(InputEvent::Utterance("open history".into()))
        .await;
    assert!(mock.executed_steps_list().is_empty());
    assert_eq!(engine.status, "Specify the site and action");
}

#[tokio::test]
async fn context_navigation_keeps_account_and_rejects_multiple_tabs() {
    let tab = Surface {
        id: "personal:1".into(),
        workspace: Workspace::Personal,
        title: String::new(),
        location: "https://mail.google.com/mail/u/3/#inbox".into(),
        active: true,
    };
    let (mut engine, mock) = test_engine(vec![], vec![tab.clone()]);
    engine
        .handle_event(InputEvent::Utterance("show my drafts in chrome".into()))
        .await;
    assert_eq!(
        mock.executed_steps_list(),
        vec![Step::NavigateSection {
            source: tab.location.clone(),
            label: "drafts".into()
        }]
    );
    let (mut engine, mock) = test_engine(
        vec![],
        vec![
            tab.clone(),
            Surface {
                id: "personal:2".into(),
                ..tab
            },
        ],
    );
    engine
        .handle_event(InputEvent::Utterance("show drafts in chrome".into()))
        .await;
    assert!(mock.executed_steps_list().is_empty());
    assert_eq!(engine.status, "Focus a browser tab and try again");
}

#[tokio::test]
async fn site_interactions_never_guess_between_tabs_or_reinterpret_private_text() {
    let mk = |id: &str| Surface {
        id: id.into(),
        workspace: Workspace::Work,
        title: String::new(),
        location: "https://chatgpt.com/".into(),
        active: true,
    };
    let (mut engine, mock) = test_engine(vec![], vec![mk("work:1"), mk("work:2")]);
    let input = "prepare chatgpt prompt open GitHub in Chrome";
    engine
        .handle_event(InputEvent::Utterance(input.into()))
        .await;
    assert_eq!(engine.status, "Focus a browser tab and try again");
    assert!(mock.executed_steps_list().is_empty());
    let (mut engine, mock) = test_engine(vec![], vec![mk("work:1")]);
    engine
        .handle_event(InputEvent::Utterance(input.into()))
        .await;
    assert!(
        matches!(mock.executed_steps_list().as_slice(),[Step::Interact{action,..}] if action.value=="open GitHub in Chrome")
    );
}

fn chain_tab(id: &str, url: &str, active: bool) -> Surface {
    Surface {
        workspace: Workspace::Personal,
        id: format!("personal:{id}"),
        location: url.into(),
        title: "same title".into(),
        active,
    }
}

#[tokio::test]
async fn open_google_hands_off_to_search_and_refreshes_the_pin() {
    let google = chain_tab("mock1", "https://www.google.com/", true);
    let gmail = chain_tab("other", "https://mail.google.com/mail/u/2/#inbox", false);
    let queued = crate::input::foreground::Foreground::simulated(&gmail);
    let (mut engine, mock) = test_engine(vec![], vec![gmail, google]);
    engine
        .process_utterance("open google".into(), 0, None)
        .await;
    engine
        .process_utterance("search for Rust & Go".into(), 0, Some(queued))
        .await;
    engine
        .process_utterance("search for internships".into(), 0, None)
        .await;
    let steps = mock.executed_steps_list();
    assert!(
        matches!(&steps[..], [
        Step::Open {target,..}, Step::NavigateSection {source,label}, Step::NavigateSection {source:next,..}
    ] if target == "https://www.google.com/" && source == target && label == "search for Rust & Go" && next == "https://www.google.com/search?q=Rust%20%26%20Go"),
        "{steps:?}"
    );
}

#[tokio::test]
async fn manual_switch_wins_and_explicit_search_still_overrides_it() {
    let google = chain_tab("mock1", "https://www.google.com/", true);
    let gmail = chain_tab("other", "https://mail.google.com/mail/u/2/#inbox", false);
    let (mut engine, mock) = test_engine(vec![], vec![google, gmail]);
    engine
        .process_utterance("open Google".into(), 0, None)
        .await;
    let switched = {
        let mut tabs = mock.surfaces.lock().unwrap();
        tabs[0].active = false;
        tabs[1].active = true;
        crate::input::foreground::Foreground::simulated(&tabs[1])
    };
    engine
        .process_utterance("search for mail".into(), 0, Some(switched))
        .await;
    engine
        .process_utterance("search youtube for Rust".into(), 0, None)
        .await;
    let steps = mock.executed_steps_list();
    assert!(
        matches!(&steps[..],[Step::Open {..}, Step::NavigateSection {source,..}, Step::Open {target,..}] if source.contains("/mail/u/2/") && target == "https://www.youtube.com/results?search_query=Rust"),
        "{steps:?}"
    );
}

#[tokio::test]
async fn unverified_open_cannot_send_a_search_to_the_previous_site() {
    let gmail = chain_tab("other", "https://mail.google.com/mail/u/2/#inbox", true);
    let (mut engine, mock) = test_engine(vec![], vec![gmail.clone()]);
    engine
        .process_utterance("open Google".into(), 0, None)
        .await;
    engine
        .process_utterance(
            "search for private".into(),
            0,
            Some(crate::input::foreground::Foreground::simulated(&gmail)),
        )
        .await;
    assert_eq!(mock.executed_steps_list().len(), 1);
    assert_eq!(engine.status, "Refocus the page and try again");
}

#[tokio::test]
async fn stale_session_never_targets_a_replacement_tab() {
    let google = chain_tab("mock1", "https://www.google.com/", true);
    let (mut engine, mock) = test_engine(vec![], vec![google]);
    engine
        .process_utterance("open Google".into(), 0, None)
        .await;
    mock.surfaces.lock().unwrap()[0].id = "personal:replacement".into();
    engine
        .process_utterance("search for private".into(), 0, None)
        .await;
    assert_eq!(mock.executed_steps_list().len(), 1);
    assert_eq!(engine.status, "Refocus the page and try again");
}

#[tokio::test]
async fn rejected_command_does_not_replace_the_last_verified_destination() {
    let google = chain_tab("mock1", "https://www.google.com/", true);
    let (mut engine, mock) = test_engine(vec![], vec![google]);
    engine
        .process_utterance("open googel".into(), 0, None)
        .await;
    engine
        .process_utterance("focus google result 90".into(), 0, None)
        .await;
    assert_eq!(engine.status, "Check the site command");
    engine
        .process_utterance("serach of jobs".into(), 0, None)
        .await;
    let steps = mock.executed_steps_list();
    assert!(
        matches!(&steps[..], [Step::Open {..}, Step::NavigateSection {source,..}] if source == "https://www.google.com/"),
        "{steps:?}"
    );
}

#[tokio::test]
async fn explicit_browser_does_not_inherit_a_stale_session_pin() {
    let google = chain_tab("mock1", "https://www.google.com/", true);
    let (mut engine, mock) = test_engine(vec![], vec![google]);
    engine
        .process_utterance("open Google".into(), 0, None)
        .await;
    mock.surfaces.lock().unwrap()[0].location = "https://github.com/org/project".into();
    engine
        .process_utterance("open issues in chrome".into(), 0, None)
        .await;
    let steps = mock.executed_steps_list();
    assert!(
        matches!(&steps[..], [Step::Open {..}, Step::NavigateSection {source,label}] if source == "https://github.com/org/project" && label == "issues")
    );
}

#[tokio::test]
async fn profile_and_create_do_not_launch_a_site_or_claim_success_without_context() {
    for goal in [
        "open my profile",
        "open create page",
        "open my profile in pinterest",
        "open the create page on pinterest",
    ] {
        let (mut engine, mock) = test_engine(vec![], vec![]);
        engine.process_utterance(goal.into(), 0, None).await;
        assert_eq!(engine.status, "Focus a browser tab and try again", "{goal}");
        assert!(mock.executed_steps_list().is_empty());
    }
    let other = chain_tab("mock1", "https://notpinterest.com/", true);
    let (mut engine, mock) = test_engine(vec![], vec![other]);
    engine
        .process_utterance("open my profile on pinterest in chrome".into(), 0, None)
        .await;
    assert_eq!(engine.status, "Focus the requested site and try again");
    assert!(mock.executed_steps_list().is_empty());
}

#[tokio::test]
async fn regional_pinterest_picture_keeps_the_selected_tab() {
    let (mut engine, mock) = feed(vec![]);
    let url = "https://in.pinterest.com/";
    mock.surfaces.lock().unwrap()[0].location = url.into();
    {
        let mut content = mock.content.lock().unwrap();
        let snapshot = content.as_mut().unwrap();
        snapshot.url = url.into();
        for item in &mut snapshot.items {
            item.href = item.href.replace("www.pinterest.com", "in.pinterest.com");
        }
    }
    engine
        .handle_event(InputEvent::Utterance(
            "open the second picture on Pinterest".into(),
        ))
        .await;
    assert!(matches!(
        mock.executed_steps_list().as_slice(),
        [Step::OpenItem { index: 2, .. }]
    ));
}

#[tokio::test]
async fn windows_confirmation_and_no_fallback() {
    let (mut engine, mock) = test_engine(vec![], vec![]);
    engine
        .handle_event(InputEvent::Utterance("windows copy Example".into()))
        .await;
    assert!(mock.executed_steps_list().is_empty());
    engine.handle_event(InputEvent::Confirm).await;
    assert!(matches!(
        mock.executed_steps_list().as_slice(),
        [Step::Windows(_)]
    ));
    engine
        .handle_event(InputEvent::Utterance("windows unsupported".into()))
        .await;
    assert_eq!(engine.status, "Unknown Windows command");
    assert_eq!(mock.executed_steps_list().len(), 1);
}

#[tokio::test]
async fn windows_sequences_are_validated_and_confirmed_per_step() {
    let (mut engine, mock) = test_engine(vec![], vec![]);
    for command in [
        "sequence battery ; bad",
        "repeat 6 battery",
        "repeat 0 battery",
        "repeat 2 repeat 2 battery",
    ] {
        engine
            .handle_event(InputEvent::Utterance(format!("windows {command}")))
            .await;
        assert!(mock.executed_steps_list().is_empty());
    }
    engine
        .handle_event(InputEvent::Utterance(
            "windows sequence battery ; volume 40 ; display".into(),
        ))
        .await;
    assert_eq!(mock.executed_steps_list().len(), 1);
    engine.handle_event(InputEvent::Confirm).await;
    assert_eq!(mock.executed_steps_list().len(), 3);
    engine
        .handle_event(InputEvent::Utterance("windows repeat 3 mute".into()))
        .await;
    engine.handle_event(InputEvent::Confirm).await;
    engine.handle_event(InputEvent::Cancel).await;
    engine.handle_event(InputEvent::Confirm).await;
    assert_eq!(mock.executed_steps_list().len(), 4);
}

#[tokio::test]
async fn workflow_mixes_browser_media_and_native_steps() {
    let (mut engine, mock) = test_engine(vec![], vec![]);
    engine.handle_event(InputEvent::Utterance("windows sequence shortcut open youtube ; shortcut pause music ; battery ; copy previous result".into())).await;
    assert!(matches!(
        mock.executed_steps_list().as_slice(),
        [Step::Open { .. }, Step::Media { .. }, Step::Windows(_)]
    ));
    engine.handle_event(InputEvent::Confirm).await;
    let steps = mock.executed_steps_list();
    assert_eq!(steps.len(), 4);
    assert_eq!(
        steps[3],
        Step::Windows(
            crate::drivers::native::parse(&format!("copy mock step {:?}", steps[2])).unwrap()
        )
    );
}
#[tokio::test]
async fn parallel_does_not_bypass_limits_or_confirmation() {
    let (mut engine, mock) = test_engine(vec![], vec![]);
    engine.config.general.max_plan_steps = 2;
    for body in [
        "battery ; volume ; display",
        "battery ; power",
        "battery ; mute",
        "battery ; shortcut pause",
    ] {
        engine
            .handle_event(InputEvent::Utterance(format!("windows parallel {body}")))
            .await;
        assert!(mock.executed_steps_list().is_empty());
    }
    engine
        .handle_event(InputEvent::Utterance(
            "windows parallel battery ; volume".into(),
        ))
        .await;
    assert!(matches!(
        mock.executed_steps_list().as_slice(),
        [Step::Parallel(_)]
    ));
}

#[tokio::test]
async fn windows_stress_replay_and_fail_closed() {
    let (mut engine, mock) = test_engine(vec![], vec![]);
    for _ in 0..200 {
        engine
            .process_utterance("windows repeat 5 battery".into(), 0, None)
            .await;
        assert!(engine.running_plan.is_none());
    }
    assert_eq!(mock.executed_steps_list().len(), 1000);
    engine
        .process_utterance("windows copy pending".into(), 0, None)
        .await;
    engine
        .process_utterance(
            "windows sequence battery ; shortcut missing".into(),
            0,
            None,
        )
        .await;
    engine.handle_event(InputEvent::Confirm).await;
    assert_eq!(mock.executed_steps_list().len(), 1000);
    let mut engine = engine.with_llm_only(true);
    engine
        .process_utterance("windows copy local".into(), 0, None)
        .await;
    assert_eq!(engine.status, "Windows commands need local routing");
}
