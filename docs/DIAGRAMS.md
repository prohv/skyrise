# Skyrise · visual guide

**0.2.0-alpha** · [File and function index](CODEBASE.md) · Open in a Mermaid-capable Markdown preview.

[Product](#1-product) · [Runtime](#2-runtime) · [Routing](#3-routing) · [Page](#4-page-controls) · [Playback](#5-playback) · [Approval](#6-browser-approval) · [Limits](#7-time-and-step-limits) · [Risks](#8-confirmation-and-cancellation) · [Future](#9-where-to-grow)

## 1. Product

Start with one command. Each follow-up reads the current context again.

```mermaid
flowchart LR
    U["Command bar"] --> A["Open GitHub"]
    U --> B["Search YouTube for Rust"]
    U --> C["Play the second video"]
    U --> D["Pause"]
    A --> W["Brave · work"]
    B --> P["Chrome · personal"]
    C --> F["Inspect foreground YouTube tab"]
    F --> V["Check selected video is playing"]
    D --> M["Current Windows media session"]
```

Default workspaces shown. Open and search support overrides such as `in Brave`. Drafting inserts text for manual review. No send step.

## 2. Runtime

```mermaid
flowchart TB
    N["npm launcher · user TOML"] --> B["Rust process · Tokio"]
    S["Direct EXE · local TOML or explicit path"] --> B
    B --> I["Win32 bar or stdin"]
    B -. optional build .-> V["Push to talk · mic · CPU transcription"]
    I --> E["Engine · one command at a time"]
    V --> E
    E <-->|"Typed JSON over HTTP"| L["Planner endpoint · LM Studio by default"]
    E --> G["PolicyGate · Step"]
    G --> R["DriverRegistry"]
    R --> C["Browser steps · named connection"]
    C --> D["Chromium · CDP"]
    C --> F["Firefox or Zen · WebDriver BiDi"]
    C --> H["Chrome launch only · HTTPS shortcuts"]
    R --> M["Windows media · GSMTC"]
    R --> A["Native Windows adapter"]
    A --> K["Resource locks and blocking workers"]
```

The [registry](../src/drivers/mod.rs) dispatches typed steps through [static adapters](../src/drivers/router.rs). CDP means Chrome DevTools Protocol. GSMTC controls Windows media sessions. Launch-only profiles cannot inspect tabs or operate page controls.

**Privacy** — The text endpoint can receive commands, tab titles, hosts, page labels, short content excerpts and player metadata. Browser IDs stay local. Vision is opt-in and sends an eligible contact sheet only to the verified local endpoint. The scoped stage trace reports timings, counts and opaque references. Ordinary logs can contain speech, titles and connection URLs.

## 3. Routing

[Routing](../src/engine/routing.rs) · [Rules](../src/tier0.rs) · [Planner](../src/planner.rs)

```mermaid
flowchart TD
    A["Command text"] --> W{"Local Windows request?"}
    W -->|Recognized| N["Validate workflow and step budget"]
    N --> G
    W -->|Invalid explicit Windows command| U
    W -->|No| B["Resolve browser scope and foreground context"]
    B --> F{"Exact rule or search?"}
    F -->|Site action| I["Pin matching tab and check origin"]
    I --> G
    F -->|"0 · media or alias"| P["Plan"]
    F -->|"1A · search URL"| P
    F -->|Miss| H{"Live player hint?"}
    H -->|Yes| T{"Choose content, player or page context"}
    H -->|No| R{"Recipe?"}
    R -->|"1B · matched"| P
    R -->|Miss| T
    T -->|"Player"| Y["Inspect media"]
    T -->|Explicit content goal| C["Pinned gallery snapshot"]
    C -->|Position or exact caption| J["Recheck item and destination"]
    C -->|Description| K["Ground text or use eligible local vision"]
    K -->|Pick| J
    J --> G
    T -->|"Page"| X["Observe controls"]
    T -->|"Other"| L["Model sees up to 20 tabs"]
    L -->|Execute| P
    L -->|Browse| C
    L -->|Page| X
    L -->|Unknown| U["Stop"]
    P --> G["Check each step"]
    X --> G
    Y --> G
    G --> D["Driver and result"]
```

- **Scope** — The overlay captures the foreground window and tab before taking focus. Explicit scopes take priority. For ambiguous page targets the engine checks live focus and visibility.
- **Cost** — Exact matches skip inference. Auto-start may still warm the model in parallel. A general route spends one of two model decisions. `--text --llm-only` bypasses the three shortcut matchers.
- **Precedence** — `google how to speed up rust` stays a search. An explicit gallery request takes precedence over player hints. The engine waits for warm-up only when a prediction is needed.

## 4. Page controls

[Observer](../src/drivers/observe.rs) · [Validation](../src/policy.rs) · [Live checks](../src/drivers/act.rs)

```mermaid
sequenceDiagram
    participant E as Engine
    participant B as Pinned browser tab
    participant M as Model
    participant P as Rust policy
    E->>B: Read accessibility tree and visible labels
    B-->>E: URL, roles, state and node IDs
    Note over E: Keep up to 24 refs with a 1600-byte line budget
    alt Clear caption toggle or exact selection
        E->>E: Build typed operation locally
    else Other control
        E->>M: Goal and compact labels
        M-->>E: One operation and short ref, or fail
    end
    E->>P: Check tab, ref, sensitivity, role and value
    P-->>E: Allowed step or stop
    opt Direct request needs a menu
        E->>B: Expand once and verify
        B-->>E: Fresh snapshot with new refs
        E->>E: Match exact option or ask model for final operation
        E->>P: Validate again
    end
    E->>B: Recheck URL and live target, then act
    B-->>E: Read back state, navigation or inserted text
```

The browser runs fixed scripts. Rust keeps the mapping from `@eN` to a node. An indirect page request has no menu refresh left. A changed URL or stale reference stops the action.

### Visible controls and screenshot routing

```mermaid
flowchart TD
    A["Pin HTTPS tab"] --> B["Inspect visible DOM and open shadow roots"]
    B --> C{"Unique supported target?"}
    C -->|Yes| D["Resolve local node reference"]
    C -->|Needs visual evidence| E{"Vision enabled and capture eligible?"}
    E -->|Yes| F["Mask sensitive regions and number controls"]
    F --> G{"Local model selects a listed control?"}
    G -->|Yes| D
    G -->|No| X["Stop"]
    E -->|No| X
    C -->|Incomplete scan| X
    D --> H["Check policy and live node identity"]
    H --> I["Dispatch and verify URL, state or text"]
```

### Gallery selection and optional vision

```mermaid
flowchart TD
    A["Pinned tab and scoped DOM snapshot"] --> B{"Enough evidence?"}
    B -->|Position or exact caption| E["Resolve locally"]
    B -->|Descriptive captions| T["Match a caption with Qwen"]
    B -->|Weak text| V{"Vision enabled, eligible and local?"}
    V -->|Yes| S["Capture one region and label up to eight crops"]
    S --> Q["Qwen selects a tile or abstains"]
    V -->|No| X["Ask for a position"]
    E --> R["Recheck live node, layout and destination"]
    T --> R
    Q --> R
    R -->|Valid| D["Hit-test, dispatch once and verify URL"]
    R -->|Stale| X
```

The DOM gallery and AX control observers share the pinned action lifecycle. Vision checks the loaded model, page sensitivity and viewport before upload. Capture bytes stay in memory.

## 5. Playback

[Player driver](../src/drivers/player.rs) · [Browser script](../src/drivers/player.js) · [Windows media](../src/drivers/media.rs)

```mermaid
flowchart TD
    A["Pause"] --> M["GSMTC · accepted or declined"]
    B["Play Yellow on YouTube Music"] --> S["Recipe · search and pick first playable result"]
    C["Play the second video"] --> I["Inspect up to 12 cards"]
    I --> J["Model chooses listed number"]
    S --> K["Check media ID and advancing time"]
    J --> K
    D["Make it 1.5x"] --> R["Read current ID and rate"]
    R --> T["Model picks rate from 0.25x to 4x"]
    T --> V["Check same ID and requested rate"]
    K --> O{"Observed?"}
    V --> O
    O -->|Yes| Y["Done"]
    O -->|No| N["Unverified or timeout · inspect first"]
```

**What success proves** — Playback checks the selected ID. The first search result can still be the wrong song. A selector click only confirms input dispatch. A draft readback checks text, leaving recipient identity a separate concern.

## 6. Browser approval

[One CDP actor per configured CDP connection](../src/drivers/cdp.rs) · 32 queued commands each · one socket each, opened on demand

```mermaid
sequenceDiagram
    participant E as Engine
    participant C as CDP actor
    participant B as Browser
    E->>C: Open URL and await reply
    C->>C: Read DevToolsActivePort
    C->>B: Connect over loopback WebSocket
    alt Approval before command expires
        B-->>C: Connected
        C->>B: Discover tabs, reuse or create, focus
        C-->>E: Surface ID and outcome
    else Command expires first
        E->>E: Drop reply receiver at the command deadline
        B-->>C: Later approval
        C->>C: Keep socket, skip expired Open
        Note over E,C: User can issue a fresh command
    end
```

Tab events maintain the cache. Reconnect retries only selected browser calls. Session loss stops session calls. The expired-open check cannot undo an action already sent.

## 7. Time and step limits

```mermaid
flowchart TB
    A["Start one monotonic command clock"] --> C{"Command class"}
    C -->|Shortcut, simple or general page| L["Default deadline 3 s"]
    C -->|Eligible vision| V["Default deadline 6 s from original start"]
    C -->|Recognized multi-step plan| M["Default deadline 15 s from original start"]
    L --> B{"Plan fits step and model-call limits?"}
    V --> B
    M --> B
    B -->|No| X["Stop before any action"]
    B -->|Yes| D["Observe, decide, validate, dispatch and verify"]
```

Configure deadlines and call caps under `[general.command_limits]`. The five-step ceiling and original plan deadline also apply. Confirmation pauses the command timer. Resumed work gets up to three seconds within the original plan deadline of 15 seconds by default.

## 8. Confirmation and cancellation

[Event loop](../src/engine.rs) · [Overlay](../src/input/overlay.rs) · [Policy](../src/policy.rs)

```mermaid
flowchart TD
    C["Close tab · default policy"] --> W["Pause plan · up to 15 s"]
    W -->|Valid confirmation| A["Execute paused close on its original tab"]
    W -->|Cancel or expiry| D["Discard plan"]
    W -->|Replacement command| D
    D --> I["Later confirm does nothing"]
```

Esc in the bar or typed `cancel` interrupts active work. Check the page for actions already sent. [Plan execution](../src/engine/execution.rs) keeps confirmation tied to the paused step.

### Native workflows

```mermaid
flowchart TD
    A["Parse all actions and expand repeats"] --> B{"Within step limit and valid?"}
    B -->|No| X["Stop"]
    B -->|Yes| C{"Parallel group?"}
    C -->|Yes| D{"Independent allowed status reads?"}
    D -->|No| X
    D -->|Yes| E["Acquire resource locks and run reads concurrently"]
    E --> F["Return results in input order"]
    C -->|No| G["Resolve next step and any previous result"]
    G --> H{"Policy requires approval?"}
    H -->|Yes| I{"Confirmed before expiry?"}
    I -->|No| X
    I -->|Yes| J["Dispatch typed step"]
    H -->|No| J
    J -->|Success with more steps| G
    J -->|Failure or cancellation| X
    J -->|Final success| K["Done"]
```

The [scheduler](../src/drivers/native/scheduler.rs) keeps busy resources locked until dispatched workers finish, even after cancellation. Each Windows change or sensitive read needs its own confirmation. The plan deadline includes approval time. Completed actions stay in effect.

For example, `windows sequence battery ; copy previous result` reads battery status, binds that result to the clipboard step and waits for approval. Clipboard reads and OCR text cannot supply that value. See the [driver guide](DRIVERS.md) for allowed combinations.

## 9. Where to grow

**Recommendation** — Keep one local executable. The most expensive growth is supporting more sites, browser setups and ways to phrase the same command.

```mermaid
flowchart LR
    A["Personal daily use"] --> B["Windows pilot"] --> C["Broader release"]
    A --- D["Frequent shortcuts and safe drafts"]
    B --- E["One-browser setup and readiness checks"]
    C --- F["Signed installer, updates and recovery"]
```

| Priority | Change | Proof it helped |
|---|---|---|
| Speed | Preserve shortcuts and measure before changing the model. | Compare warm and cold p50/p95, timeouts, target accuracy and verified outcomes. |
| Maintainability | Group site-specific selectors and outcome checks. | Site changes leave the command loop unchanged. |
| Rust | Bound the remaining input-channel buffering and stress-test the capped pending queue. | Busy status under load, cancellation still works. |
| Release | Run Windows tests, formatting, [Clippy](https://doc.rust-lang.org/clippy/continuous_integration/index.html) and a separate voice build. Isolate Win32 calls with [explicit unsafe blocks](https://doc.rust-lang.org/edition-guide/rust-2024/unsafe-op-in-unsafe-fn.html) and safety comments. | Both feature sets compile. A clean machine can run shortcuts without loading a model. |

**Scope** — Make everyday browser and media tasks dependable first. Offer model setup after the first successful shortcut. Keep remote endpoints opt-in and redact diagnostic content. Extend Windows actions only with explicit permission checks and verifiable outcomes.

### Historical benchmark · 0.1.1-alpha

The default build passed 71 Rust tests, ten JS tests and strict Clippy. Chrome and Brave passed 55 and 33 offline gallery repetitions respectively. The opt-in router, real vision, skipped workflows and resource readings are reported separately in the [browser benchmark](../BROWSER_BENCHMARK.md).
