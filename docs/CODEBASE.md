# Skyrise · agent guide

Windows x64 command bar for CDP, WebDriver BiDi, GSMTC and local Windows actions. npm launches the default Rust text build. **0.2.0-alpha** · [Driver guide](DRIVERS.md) · [Diagrams](DIAGRAMS.md) · [Setup](../README.md) · [Browser benchmark](../BROWSER_BENCHMARK.md)

## Where to look

| Task | Start here | Follow into |
|---|---|---|
| Change first run or startup mode | [bin/skyrise.cjs](../bin/skyrise.cjs) `setup`, `main` | [src/main.rs](../src/main.rs) `Cli`, `main` |
| Trace a Windows workflow | [Local parser](../src/engine/windows.rs) and [execution](../src/engine/execution.rs) | [Typed dispatch](../src/drivers/router.rs) and [resource locks](../src/drivers/native/scheduler.rs) |
| Inspect a visible control | [DOM inspector](../src/drivers/dom.rs) | [Browser interface](../src/drivers/browser.rs) and [Firefox transport](../src/drivers/bidi.rs) |
| Add a shortcut or search | [config.example.toml](../config.example.toml) | [src/tier0.rs](../src/tier0.rs) `match_tier0` · [src/templates.rs](../src/templates.rs) `match_template` |
| Diagnose a wrong route | [src/engine/routing.rs](../src/engine/routing.rs) `process_utterance`, `route_command` | [src/drivers/player.rs](../src/drivers/player.rs) `Hint::for_context` · [src/planner.rs](../src/planner.rs) `resolve` |
| Fix the wrong tab or browser | [src/engine/targeting.rs](../src/engine/targeting.rs) `on_foreground`, `page_target` | [src/drivers/mod.rs](../src/drivers/mod.rs) `list_surfaces_for` · [src/drivers/observe.rs](../src/drivers/observe.rs) `foreground_rank` |
| Add a recipe or step | [src/recipes.rs](../src/recipes.rs) `match_recipe` | [src/types.rs](../src/types.rs) `Step::risk_tier` · [src/drivers/mod.rs](../src/drivers/mod.rs) `execute_step` |
| Change cancellation, confirmation or limits | [src/engine.rs](../src/engine.rs) `run`, `handle_event` | [routing.rs](../src/engine/routing.rs) `set_command_class` · [execution.rs](../src/engine/execution.rs) `confirm_plan` · [config.rs](../src/config.rs) `CommandLimits` |
| Open a picture, post or card | [engine/content.rs](../src/engine/content.rs) `Goal::parse`, `reading_order`, `open_content` | [content.js](../src/drivers/content.js) DOM snapshot · [content.rs](../src/drivers/content.rs) `snapshot`, `open` · [planner.rs](../src/planner.rs) `choose_content` |
| Diagnose a missing image match or denied capture | [engine/content.rs](../src/engine/content.rs) `resolve_visual` | [vision.rs](../src/drivers/vision.rs) `contact_sheet` · [planner.rs](../src/planner.rs) `vision_ready`, `choose_visual`, `check_vision` |
| Fix a missing or unsafe control | [src/engine/page.rs](../src/engine/page.rs) `page_action` | [observe.rs](../src/drivers/observe.rs) `relevant` · [policy.rs](../src/policy.rs) `validate_tier2_action` · [act.rs](../src/drivers/act.rs) `control_on_surface` |
| Debug YouTube or drafts | [player.rs](../src/drivers/player.rs) `inspect`, `execute` · [player.js](../src/drivers/player.js) | [draft.rs](../src/drivers/draft.rs) `insert_draft` · [act.rs](../src/drivers/act.rs) `insert_verified` |
| Debug browser approval or timeouts | [src/drivers/cdp.rs](../src/drivers/cdp.rs) `handle_cmd`, `connect_with_timeout` | [src/engine.rs](../src/engine.rs) `command_timeout` · [src/llm_lifecycle.rs](../src/llm_lifecycle.rs) `ensure_ready` |

## Project layout

Key source files, release inputs and local outputs. Names after each description are jump targets.

```text
skyrise/
├── .gitignore             Local notes, settings, binaries, packages and build outputs
├── README.md              Install, browser approval, examples and known limits
├── CHANGELOG.md           Release history and shipped scope
├── BROWSER_BENCHMARK.md   Baseline, verification, resource costs and limits
├── BROWSER_BENCHMARK_RESULTS.json  Per-case results
├── Cargo.toml             Binary, dependencies, Rust 1.90 minimum, optional voice
├── Cargo.lock             Resolved Rust dependency versions
├── package.json           npm platform, entry point, file list and prepack
├── config.example.toml    Setup defaults, aliases and search URLs
├── config.toml            Local source-run overrides, ignored
├── bin/
│   ├── skyrise.cjs        Create user config once and launch EXE · setup, main
│   └── skyrise.exe        Staged Windows release, ignored
├── scripts/
│   ├── stage.cjs          Platform and version checks, then executable staging
│   └── gallery-replay.cjs Isolated HTTPS browser replays
├── src/
│   ├── main.rs            Parse CLI, wire drivers, planner and inputs · Cli, main
│   ├── config.rs          Parse TOML and merge defaults · Config::load, from_toml_str, default_templates
│   ├── engine.rs          Event loop, cancellation and feedback · run, handle_event, command_timeout
│   ├── engine/
│   │   ├── routing.rs     Shortcut and model selection · process_utterance, route_utterance, route_command
│   │   ├── targeting.rs   Resolve browser scope · on_foreground, media_context, page_target
│   │   ├── execution.rs   Plan limits, pinning and consent · start_plan, advance_running_plan, confirm_plan
│   │   ├── content.rs     Content requests and selection · Goal::parse, shortlist, open_content
│   │   ├── windows.rs     Local Windows commands and workflow parsing
│   │   ├── session.rs     Browser context across commands
│   │   ├── navigation.rs  Current-tab navigation and link selection
│   │   ├── visual.rs      Screenshot decisions and verification
│   │   ├── page.rs        Page and playback decisions · page_action, player_action, perform_page_step
│   │   ├── state.rs       Lifecycle and timing · EngineState, StageTimings, CommandClass, is_double_esc
│   │   └── tests.rs       Offline command replays · test_engine, canned_chat
│   ├── types.rs           Shared contracts · Surface, Intent, Plan::from, Step::risk_tier, Playback, Tier2ActionDto
│   ├── scopes.rs          Profile bindings and navigation rules
│   ├── manage.rs          Discovery, config editing and route preview
│   ├── tier0.rs           Exact media and alias rules · match_tier0, extract_workspace_override
│   ├── templates.rs       Encoded searches · match_template, search_plan, render_template
│   ├── recipes.rs         Built-in sequences · match_recipe, play_search, search_github, whatsapp_draft, draft_prompt
│   ├── planner.rs         Model prompts, schemas, call limits and typed text/vision replies
│   ├── vision_probe.b64   Synthetic image for the runtime capability check
│   ├── llm_lifecycle.rs   Probe LM Studio and start or load locally · ensure_ready, run_lms
│   ├── policy.rs          Confirm close and validate page operations · evaluate_step, control_tools, allowed_item, validate_tier2_action
│   ├── error.rs           Error enums · EngineError, DriverError including Unverified
│   ├── feedback.rs        Windows sounds · play_tone
│   ├── input/
│   │   ├── mod.rs         Event enum and voice feature gates · InputEvent
│   │   ├── overlay.rs     Win32 bar, hotkeys and status · start, run, proc, Reply::show
│   │   ├── foreground.rs  Identify prior browser window · Foreground::capture, matches
│   │   ├── stdin.rs       Terminal commands and confirmation tokens · spawn_stdin_reader
│   │   ├── hotkey.rs      Voice push-to-talk event loop · spawn_hotkey_thread
│   │   ├── audio.rs       Mic buffer and conversion · open_default, stop_and_take_16khz_mono, resample_to_target
│   │   └── asr.rs         CPU speech recognition · AsrEngine::load, transcribe
│   └── drivers/
│       ├── router.rs      Static routing and driver contract
│       ├── browser_steps.rs  Browser execution in a configured workspace
│       ├── native/        Windows actions, resource locks and parallel reads
│       ├── mod.rs         Dispatch and test doubles · DriverRegistry::execute_step, snapshot_surface, MockDriver
│       ├── browser.rs     BrowserDriver interface and scoped sessions
│       ├── chrome_launch.rs  Launch-only Chrome profile shortcuts
│       ├── dom.rs         Visible controls and local inspection
│       ├── interact.rs    Site-specific browser actions
│       ├── bidi.rs        Firefox WebSocket transport and DOM handles
│       ├── cdp.rs         Browser actor, socket and targets · handle_cmd, cmd_open, call_with_reconnect, handle_ws_text
│       ├── observe.rs     Accessibility tree and waits · build_ax_refs, relevant, caption_request, wait_for_condition
│       ├── viewport.js    Inline expression ranking visible labels · querySelectorAll, getBoundingClientRect
│       ├── content.js     Visible links, clipped bounds and live node identity checks
│       ├── content.rs     Read and recheck a page item · snapshot, open
│       ├── vision.rs      Local capture and sheet dispatch · contact_sheet
│       ├── vision_check.js  Sensitive-page and viewport checks in an isolated world
│       ├── vision_sheet.js  Crop and label screenshots in memory
│       ├── act.rs         Live node checks and input · click_point, control_on_surface, insert_verified
│       ├── control.js     Inline control operation and readback · expanded, change
│       ├── whatsapp.js    Check site, visible contact, chat header and editor · matches, find
│       ├── draft.rs       App editors · insert_draft, composer_selectors, sanitize_draft_text
│       ├── player.rs      YouTube context and verification · Hint::for_context, probe, inspect, execute
│       ├── player.js      Inline player operations · watchId, inspect, result, pick, speed, state
│       └── media.rs       Windows media session · GsmtcMediaDriver::execute, execute_blocking
├── tests/
│   ├── content.test.cjs   Viewport order, bounds, stale links and post context · fixture
│   ├── whatsapp.test.cjs  Mock DOM tests for chat selection · fixture
│   └── fixtures/          HTTPS gallery and labeled daily cases
├── docs/                  Architecture and release notes
│   ├── CODEBASE.md        This index
│   ├── DIAGRAMS.md        Product flows, runtime, risks and next changes
│   └── PHASE4.md          Shipped browser scope and remaining work
├── target/                Cargo outputs, ignored
└── *.tgz                  npm package archive, ignored
```

## Before editing

- **Config** — npm uses `%APPDATA%\Skyrise\config.toml` and preserves existing files. Direct Rust runs use `--config`, then local TOML, then the example. Use `--overlay` to match npm's UI.
- **Routing** — aliases and explicit searches win over player hints. Live player hints take priority over recipes. Aliases are data-driven. A new search phrase also needs a matcher. Workspace hints live in several files.
- **Vision** — The content and AX observers share pinning and dispatch. The DOM inspector also reports bounds for visible controls. Vision requires an enabled numeric loopback endpoint, eligible observed links, and verified capture state.
- **Tests** — `cargo test --locked` runs inline tests. Start with `engine::tests::test_engine` for canned model replies and `MockDriver` for steps. Run `node --test tests/content.test.cjs tests/whatsapp.test.cjs` for DOM checks. The live model checks and isolated browser replays are opt-in.
- **Release** — `npm pack` builds the default release and runs staging. The driver scripts compile into Rust via `include_str!`. Rebuild after editing them.
