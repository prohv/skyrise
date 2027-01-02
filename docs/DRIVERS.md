# Driver guide

Run `skyrise --text` in a terminal or `skyrise` for the bar. From source, use `cargo run --locked -- --text` or `cargo run --locked -- --overlay`. No additional service is needed for local Windows commands. Set `auto_start = false` in the planner section to skip the optional model warm-up. The diagnostic `--llm-only` mode disables local Windows dispatch.

## Try it

Start with read-only commands.

```text
windows battery
windows parallel display ; battery
windows repeat 2 volume
windows sequence battery ; copy previous result
windows sequence shortcut open youtube ; shortcut pause music ; volume
```

Type `confirm` after a prompt or `cancel` to stop. Each mutation and sensitive read requires its own confirmation. Already dispatched OS calls can finish after cancellation. Earlier steps are never rolled back. A timeout or failure should prompt a check of the actual target before repeating a write.

The explicit prefix reserves a command for local execution. An unknown Windows command stops there. Some complete requests also work without the prefix, including `please check network`, `set system volume to 40 percent` and `how much battery is left?`. Browser search text and draft contents are never searched for embedded Windows instructions. Use the explicit prefix when in doubt. Natural language outside these patterns follows the usual browser and model pipeline.

## Commands

Prepend `windows ` to entries below. Replace angle brackets with literal values. Matching a window requires one visible window with the full title. Skyrise checks the handle, process ID and title again before acting. Window operations can fail if Windows prevents focus, the window runs elevated, or the title changes.

| Area | Examples | Scope |
|---|---|---|
| Window | `focus <title>`, `minimize <title>`, `maximize <title>`, `restore <title>`, `resize 900x600 <title>` | Resize keeps the window position |
| Input | `press tab in <title>`, `scroll down in <title>` | Tab, Escape, arrow keys and vertical wheel. Scrolling requires the pointer over the window |
| UI Automation | `invoke <name> in <title>`, `replace <name> in <title> = Hello` | Exact accessible name, one enabled on-screen control. Requires Invoke or writable Value support. Password fields are excluded |
| Clipboard | `copy Hello`, `read clipboard` | Text only. Read previews show up to 160 characters |
| Audio | `volume`, `volume 35`, `mute`, `unmute microphone` | Default multimedia endpoints. Volume accepts 0 through 100. Mute and unmute work for output and microphone |
| Applications | `apps`, `launch notepad`, `close window <title>` | Lists up to eight titles. Launch allows Notepad, Calculator and Paint. Close requests normal app shutdown |
| Files | `find file report`, `rename file Documents/a.txt to b.txt`, `move file Downloads/a.txt to Documents/b.txt` | Direct children of Documents and Downloads under the user profile. No overwrite, deletion, subfolders or redirected folders. Search checks at most 4,096 entries per folder and returns five hits |
| Display | `display`, `brightness 55` | Display count and primary dimensions. Brightness needs one compatible physical primary monitor |
| Notifications | `notifications`, `dismiss notification 123` | Up to ten toast IDs and app names. Requires existing Windows listener access and supported app identity |
| System | `battery`, `lock computer` | Power status and workstation lock |
| Network | `network`, `wifi status`, `bluetooth status`, `wifi off`, `bluetooth on` | On and off require access and one matching radio. Disabling a radio can disconnect devices |
| Screen | `screenshot`, `ocr` | Primary screen only. Saves a new BMP in the profile Pictures folder or previews up to 160 characters with installed Windows OCR languages |

Results appear in the overlay or terminal. Clipboard, screenshot and OCR operations can expose private content. The overlay can appear in a capture. Nothing automatically interprets screen text as a command. Captures saved to Pictures persist, and Windows may sync that folder.

## Workflows

Use the literal separator ` ; ` inside a sequence or parallel group. All commands must parse before execution. There is no shell expansion, nested workflow or arbitrary executable path.

- `sequence` takes two to five actions. Use `shortcut` with a Tier 0 alias or media command inside a sequence. Browser scope selection and launch-only restrictions still apply. All window titles must exist when the plan is built.
- `copy previous result` inside a sequence binds to the preceding non-sensitive Windows status result before confirmation. It cannot consume clipboard text, OCR output or arbitrary model output.
- `repeat N` expands a single Windows action one to five times. Every iteration goes through policy.
- `parallel` accepts independent status reads for power, audio, display and network. Two reads of the same resource are rejected. Results preserve input order. All branches count toward the step budget.
- `general.max_plan_steps` can lower the five-step ceiling. The entire workflow shares `general.plan_timeout_secs`, including time spent confirming. Each confirmation lasts at most 15 seconds.

## Extending the code

1. Keep language mapping in [engine/windows.rs](../src/engine/windows.rs). Keep the action payload typed. Test phrases that must stay with the browser.
2. For a native capability, add its command enum and API calls under [native](../src/drivers/native). Register parsing, prompt, risk and execution in [native/mod.rs](../src/drivers/native/mod.rs). Use the existing Windows adapter for blocking API calls.
3. Assign its shared resource in [scheduler.rs](../src/drivers/native/scheduler.rs). Only explicitly safe reads are eligible for parallel execution or one retry on a rejected or busy COM call. Locks stay with running workers, even after an engine timeout.
4. For a new transport family, implement the static [Driver trait](../src/drivers/router.rs), map typed steps exhaustively and wire the adapter into [DriverRegistry](../src/drivers/mod.rs). There is no plugin scan or driver selection model call. Browser steps use [BrowserSteps](../src/drivers/browser_steps.rs) and the existing workspace-specific CDP or BiDi connection. System media uses GSMTC.
5. Test dispatch, ambiguity, missing permissions, mutation confirmation, cancellation and failures before trying a real write. Add a command example here.

## Verification

```powershell
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked
node --test tests/content.test.cjs tests/whatsapp.test.cjs
cargo test --locked latency -- --ignored --nocapture --test-threads=1
```

The suite includes live read-only power, display and network queries, temporary file moves, mocked multi-driver workflows, 1,515 generated volume phrases and a 1,000-step replay. The local model integration test remains opt-in. Use a disposable Windows account or VM for real UI input, radio changes, files, clipboard replacement, lock, screenshots, audio and notification dismissal. Verify the action hits only the selected target, reject duplicate titles, change focus during confirmation, deny OS access and repeat after cancellation. Check content and logs for unintended disclosure.

A separate CLI stress check with model startup disabled completed 100 consecutive four-way reads of display, volume, power and network in one process. Eight fresh processes each completed 14 mixed read workflows, including Wi-Fi and Bluetooth status. Test interactive writes only in an isolated desktop session.

The CDP timing test sends 1,000 warm-up and 20,000 measured focus requests through the registry and CDP channel to a local fixture. It excludes the browser, WebSocket and model. In five alternating debug runs with the same fixture on baseline `f3de499` and the revised registry, median p95 was 38.4 and 37.7 microseconds respectively. Individual runs varied substantially. These measurements indicate no clear dispatch regression and do not establish live browser speed.
