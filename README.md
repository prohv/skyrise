# Skyrise

**Windows x64 · 0.2.0-alpha · Text input**

Skyrise is a small, always-on-top command bar for browser tasks, media playback and Windows automation. Open a YouTube tab, click the bar, and try `play the second video`. Once it starts, try `make it 1.5x`. Each command reads the current page again.

This is an early alpha. Opening configured sites and running searches are the most predictable features. In-page actions depend on what the site exposes to accessibility tools. Arbitrary desktop app control, voice input in the npm build, and long autonomous workflows are outside this release.

## Windows commands

Run `skyrise --text` after installation. Try these read-only commands in the bar or terminal. They work without a browser or model.

```text
windows battery
windows parallel battery ; display
windows repeat 2 volume
```

Try `windows sequence battery ; copy previous result` to copy the battery report. Review the prompt and type `confirm` or `cancel`. Each Windows change and sensitive read needs separate approval. Cancellation cannot undo earlier steps or stop an OS call already in progress.

Plans allow up to five steps. Independent status reads can run together. See the [driver guide](https://github.com/prohv/skyrise/blob/main/docs/DRIVERS.md) for window controls, files, audio, network radios, screenshots, OCR and workflows combining browser shortcuts with media and Windows actions.

## What you need

- Windows x64 and Node.js 20 or newer with npm. The package includes the Rust executable.
- For browser commands, use Chrome for launch-only shortcuts, or a running browser with local debugging enabled for tab control. The sample retains Chrome for personal sites and Brave for work.
- For model-assisted commands, install LM Studio and download a compatible model. The example uses `qwen3.5-4b`. For automatic startup, make the `lms` command available on PATH. You can also run the server yourself.

## Install

Run immediately with npm

```powershell
npx skyrise
```

For a global command, run `npm i -g skyrise` and then `skyrise`. For a local installation, run `npm i skyrise` in your project and then `npx skyrise`.

The first launch creates `%APPDATA%\Skyrise\config.toml`. To choose a different loaded model and manage the server yourself, run the following before first launch.

```powershell
skyrise --setup --model your-model-id --manual-server
```

Setup never overwrites existing settings. Edit the TOML file to change the model, server URL, aliases, browser directories or workspace assignments. The default server is `http://127.0.0.1:1234/v1`. Manual mode disables automatic loading. Aliases, search templates, playback recipes and basic Windows media commands can run without a model.

## Browser connections and scopes

```powershell
skyrise browsers
skyrise profiles
skyrise setup
skyrise scope add
skyrise scope list
skyrise route "open gmail in career"
skyrise probe firefox
```

Discovery checks standard Windows directories. Leftover profiles can appear after uninstalling a browser. Setup accepts custom executable paths for window identification. Start debugging sessions yourself. Restart Skyrise after editing settings.

Each browser entry names one connection. Several scopes can share it. One connection works without scopes. Keep the other settings and add these tables.

```toml
[browsers.firefox]
protocol = "bidi"
executable = "firefox.exe"
port = 9223
# profile = '%APPDATA%\Mozilla\Firefox\Profiles\your-profile-folder'

[scopes.jobs]
browser = "firefox"
aliases = ["career", "job hunt"]
sites = ["linkedin", "indeed"]
domains = ["*.jobs.example.org"]
keywords = ["internship"]
```

End commands with `in jobs`, `in career` or `in firefox`. Say `switch to jobs mode` for a temporary navigation override. Say `reset scope` to clear it. Explicit choices win over active mode. Site, domain and keyword rules come next. Conflicts require an explicit choice. Rules route known destinations. Teach new URLs through `[aliases]`.

Use `skyrise scope edit jobs`, `skyrise scope default jobs` and `skyrise scope remove jobs` to maintain scopes. Change the default before removing its scope. Legacy `general.default_workspace` preserves work/personal assignments. Setting `general.default_scope` replaces those assignments for unmatched navigation. Live page actions use verified tab context.

### Firefox and Zen

Start Firefox with `firefox.exe --remote-debugging-port 9223` after closing that instance. Use a unique local port per profile. A profile pin requires its full path and a matching `moz:profile` response. Skyrise uses [WebDriver BiDi](https://developer.mozilla.org/en-US/docs/Web/WebDriver/How_to/Create_BiDi_connection) directly without extensions.

Gecko support is experimental. The driver handles default-container tabs, navigation, DOM scripts, pointer and keyboard actions, and unscaled screenshot clips. CDP accessibility-tree operations and scaled captures are unavailable. Zen needs separate testing. `probe` tests discovery, scripts and accessibility on a live connection. Null means untested. `route` previews deterministic navigation offline.

### Chrome profiles without debugging

For open and search commands, configure one entry per existing Chrome profile. They can share the same user data directory. Use the folder name from `skyrise profiles` and the Chrome profile's sign-in email. Keep real emails in your local configuration.

```toml
[browsers.pro]
executable = 'C:\Program Files\Google\Chrome\Application\chrome.exe'
user_data_dir = '%LOCALAPPDATA%\Google\Chrome\User Data'
profile = "Profile 2"
launch_account = "pro@example.org"
```

Try `open Gmail in pro` or `switch to pro mode`. Use `reset scope` to restore normal routing. Skyrise checks Chrome's local account metadata before each launch. A missing, locked or mismatched profile stops the command. Chrome handles the destination directly, without a verification tab. The profile selects a browser session. A site with several signed-in accounts can still show its own default account.

Launch-only entries do not support existing-tab control, multi-step actions or debugging probes. For two launch-only profiles, configure both entries this way and use their distinct names.

### Chromium profiles with debugging

Use one dedicated user data root per pinned CDP profile. Add a connection for an isolated Chromium session.

```toml
[browsers.office]
executable = "chrome.exe"
protocol = "cdp"
user_data_dir = '%LOCALAPPDATA%\Skyrise\Office'
profile = "Default"
```

Use `in office` to select this connection. A pin checks the folder against Chromium's local profile list. Skyrise refuses a pin when sibling profiles share the root. Unpinned legacy connections provide no account guarantee. Connections sharing an executable disable automatic foreground matching for that executable. Use explicit names.

With `protocol = "auto"` or no protocol, a configured port or Firefox/Zen executable selects BiDi. Other entries use CDP. Custom browsers need compatible endpoints.

## Connect Chrome or Brave

1. Open `chrome://inspect/#remote-debugging` or `brave://inspect/#remote-debugging` in the browser you want to control. Enable local remote debugging if your browser offers it.
2. Run `skyrise` and enter `open YouTube` for Chrome or `open GitHub` for Brave. Approve the browser prompt only if you initiated it.
3. If approval takes longer than the command budget, wait for `browser connection ready` in the terminal, then repeat your command. The expired navigation is discarded.

Skyrise reads `DevToolsActivePort` from the configured browser user data directory. If the browser lacks this option or your organization disables debugging, browser commands may be unavailable. Skyrise does not change debugging settings. Only launch-only Chrome entries start a browser.

**Privacy** — Remote debugging grants broad access to the connected browser. Use a separate browser profile for testing and disable debugging when finished. The text planner can receive commands, tab titles, domains, player metadata, accessible labels and short content excerpts. With vision enabled, eligible requests can send one in-memory contact sheet to the local model. Review logs before sharing them.

## Use the bar

The bar opens above the taskbar. Click it to type, press Enter to run, or Esc to clear and cancel. Typing `cancel` also interrupts active work. Check the page before retrying because an action may already have happened. Alt+Space focuses it when available. Ctrl+Alt+Space is the fallback. Close the terminal process with Ctrl+C.

| Try | Expected behavior |
| --- | --- |
| `open GitHub` | Open or focus GitHub in Brave |
| `search YouTube for rust tutorials` | Open matching results in Chrome |
| `play Yellow on YouTube Music` | Search and attempt playback |
| `play the second video` | Use the foreground YouTube page |
| `turn off subtitles` | Set a recognized caption toggle to off |
| `open the second picture on Pinterest` | Use visible linked pictures on an open Pinterest tab, in reading order |
| `open the top-right picture` | Open the upper-right picture in the visible grid |
| `open the picture below Lake` | Use a uniquely named visible anchor and prefer a picture directly beneath it |
| `open the post about Rust` | Ask the model to match a visible post by its text |
| `pause` | Pause the Windows media session |

Use `skyrise --text` for terminal input, `skyrise --overlay --text` for both, or `skyrise --config "C:\path\config.toml"` for an explicit config. `--text --llm-only` is diagnostic and bypasses shortcuts.

### Native site shortcuts

You can also use conversational phrasing. Try `take me to my yt subscriptions`, `show my history on yt music`, `find Rust jobs on LinkedIn in Brave`, or `look up @types/node on npm`. For a shared destination such as `open history`, name the site to disambiguate. Use `in Chrome` or `in Brave` at the end to select a browser.

Navigation accepts a single typo in a supported label with an explicit action, such as `open gitub`. Search destinations require an exact name or abbreviation. The [base vocabulary](https://github.com/prohv/skyrise/blob/main/src/intent/vocabulary.toml) is bundled at build time.

### Interact with an open site

Focus a supported site and activate the overlay. Try `focus google result 2`, `seek youtube to 1:30`, `open github issue 42` or `prepare chatgpt prompt Explain iterators`. In terminal mode, leave only one matching tab open across connected workspaces. The text after a prompt or search command is literal, including words such as “in Chrome”.

See [site commands and verification limits](https://github.com/prohv/skyrise/blob/main/docs/INTERACTIONS.md) for all 16 services. Prepared fields do not submit. Sites can still save drafts or request suggestions while you type.

### Navigate the current tab

Click inside the page and use the overlay hotkey or click the bar. Skyrise captures the focused browser window, tab and URL before the bar takes focus. If the tab or URL differs at dispatch, Skyrise asks you to refocus the page. An address bar, a browser permission prompt or switching to the overlay with Alt+Tab can also prevent capture.

Use `search for …` in the overlay to search a supported current site. For example, `search for internship` in Gmail keeps the account shown in the URL. If the site has no supported search, Skyrise asks you to name one. An explicit destination such as `search YouTube for Rust` takes priority.

Try `open Google`, then `search for internships`, then `search for Rust jobs` as separate commands in one running session. Skyrise keeps the last verified destination in memory for up to three minutes. A fresh overlay capture after a manual switch takes priority. If the destination never received focus, click inside the intended page and invoke the overlay again. Follow-ups require a focused browser document, so typing into a terminal can prevent verification.

| Command | Context |
| --- | --- |
| `show my drafts` | Keeps the numbered Gmail account in the current URL |
| `open deployments` | Keeps the Vercel team and project |
| `open issues` | Keeps the current GitHub repository |
| `open history` | Uses the current YouTube or YouTube Music site |
| `open this channel` | Follows the visible channel owner link on a YouTube watch page |
| `open settings` | Uses a supported URL pattern or looks for a visible Settings link |
| `open link Quick Start` | Looks only for a link with that exact label |

For terminal input, append `in Chrome` or `in Brave` and keep just one HTTPS tab open there. Link discovery stays in the visible top-level document and requires one distinct, same-origin HTTPS destination. It cannot open a hidden menu or infer a destination from a JavaScript-only button. If verification fails, check the tab before retrying.

Run `skyrise --list-sites` (or `cargo run --locked -- --list-sites` from source) to see the bundled navigation commands without starting browser or model connections. Append `in Chrome` or `in Brave` to choose the browser. Configured aliases take priority.

| Example | Destination |
| --- | --- |
| `search npm for @types/node` | npm package search |
| `open Gmail drafts` | Gmail drafts folder |
| `search LinkedIn jobs for Rust` | LinkedIn job results |
| `open calendar week` | Google Calendar week view |
| `search Pinterest for desk setups` | Pinterest pin search |
| `open Vercel projects` | Projects in the current Vercel account |
| `open AWS EC2` | EC2 console in Mumbai (ap-south-1) |

Some sites require sign-in. These shortcuts request a destination URL, so account selection and redirects depend on the browser session. Search text goes to the named service in the URL.

Try `open GitHub notifications`, `show YouTube subscriptions in Brave`, `open YouTube Music library`, or `search Google Maps for New Delhi`. These commands build a destination locally and use the existing browser connection. No OpenCLI installation or model is required.

Use `open releases in prohv/skyrise` to specify a repository. With a GitHub repository in the foreground when you activate the overlay, try `show pull requests` or `open issues`. These use the foreground browser's workspace. `open GitHub issues` opens the account-wide view. Use the explicit repository form from the terminal.

See the [route catalog](https://github.com/prohv/skyrise/blob/main/src/adapters/routes.toml) and [adapter guide](https://github.com/prohv/skyrise/blob/main/docs/ADAPTERS.md).

### Known limits

Content navigation works with visible, same-origin HTTPS links in the current tab or a named open site. Skyrise groups picture top edges within 16 CSS pixels into rows and follows the reading direction of the gallery. Corners use physical screen directions. An unqualified request like `open a picture` asks for a position when several pictures are available. Clear positions and exact unique captions skip the model. Other descriptions use up to 12 short text snippets.

Skyrise keeps the observed card and its link together for the duration of the command. It checks the live layout and hit-tests the original link before the click, then verifies the expected destination. Galleries implemented entirely with canvas or arbitrary click handlers need a supported action owner.

To view only the opt-in stage trace in PowerShell, set `$env:RUST_LOG = 'off,skyrise::stages=debug'` before starting Skyrise. This stream records timings, opaque references and result codes. See [BROWSER_BENCHMARK.md](https://github.com/prohv/skyrise/blob/main/BROWSER_BENCHMARK.md) for replay commands and results.

### Local vision

Set `vision_enabled = true` under `[planner]` to opt in. Use a numeric loopback endpoint such as `http://127.0.0.1:1234/v1` and load the vision-capable Qwen3.5-4B instance in LM Studio. Run `skyrise --check-vision` to verify that the model can choose the correct tile from a synthetic image.

For requests like `open the picture of the black sports car`, Skyrise can use one in-memory contact sheet when visible text is missing or cannot distinguish the pictures. The sheet covers up to eight eligible pictures in the pinned tab. Sensitive or uncertain pages are excluded. Image requests go to the local model without redirects or proxies. Set `vision_enabled = false` to return to text and position selection.

Shortcuts, simple requests and general page operations have a three-second budget by default. Local visual selection can extend the original command deadline to six seconds. Recognized multi-step plans can use up to fifteen seconds and five actions. Configure the deadlines and model-call caps under `[general.command_limits]`. A general page request defaults to two model decisions and one menu refresh. If you see **unverified**, check the page before retrying. A click may already have taken effect.

For slower vision workloads, increase the content lookup, visual command and HTTP request timeouts in your local config. Add or update these keys in the existing sections, then restart Skyrise.

```toml
[general.command_limits]
simple_ms = 6000
visual_ms = 15000

[planner]
vision_enabled = true
timeout_ms = 15000
```

## Build from source

On Windows x64 with Rust 1.90+ and the MSVC build tools, run `cargo run --locked -- --overlay`. Source builds use the local `config.toml` or fall back to `config.example.toml`. Run `cargo test --locked` for the offline test suite. Run `npm pack` to build and bundle the default release binary. See [CHANGELOG.md](https://github.com/prohv/skyrise/blob/main/CHANGELOG.md) for release history.

[Codebase guide](https://github.com/prohv/skyrise/blob/main/docs/CODEBASE.md) · [Architecture diagrams](https://github.com/prohv/skyrise/blob/main/docs/DIAGRAMS.md) · [Browser benchmark](https://github.com/prohv/skyrise/blob/main/BROWSER_BENCHMARK.md)

## Inspect and operate the current page

Connect a browser with debugging enabled, then run these commands.

```powershell
skyrise inspect --browser chrome
skyrise inspect --browser brave
skyrise --overlay --text
```

The inspector prints local JSON for a single visible HTTPS tab in the selected browser. Chrome is the default. Each numbered row describes a control, its region, label sources, evidence weights, state and CSS-pixel bounds. Weights express evidence strength, not measured accuracy. The report includes inspection time, skipped element counts and an incomplete flag. It omits destination URLs and input values. Visible names can still contain private information. Review the output before sharing it.

Try `open my profile`, `open create page`, `click All`, `focus Search` or `type Skyrise Demo into Search`. Use the overlay from the intended browser window. For stdin, append `in chrome` or `in brave` with one eligible tab in that workspace. Typing inserts at the current selection without pressing Enter.

Known shortcuts and site routes take precedence. For general navigation, Skyrise reads the visible document and open shadow roots on demand. It checks up to 24,000 elements and 400 visible controls, with computed accessibility names for up to 16 weakly labelled controls. It refuses incomplete scans and ambiguous matches. It rechecks node identity before dispatch, then checks the destination URL, control state or inserted text. It does not click an arbitrary button whose outcome it cannot verify. Frames, closed shadow roots, off-screen controls and links targeting another tab are outside this path.

### Optional public-site checks

```powershell
cargo build --locked
npm.cmd install --prefix target/browser-tests playwright@1.66.1
node scripts/public-dom.cjs pinterest
node scripts/public-dom.cjs
```

Playwright uses installed Chrome with disposable profiles and observes Skyrise's actual actions. The optional argument filters hosts. These checks contact public sites and enter sample search text, which sites may receive through autocomplete. Challenges, unavailable targets and verification failures produce a nonzero exit. No Playwright installation is needed to run Skyrise.

## Local screenshot routing

Load Qwen3.5-4B with image support in LM Studio and start its local server. Skyrise uses the configured numeric loopback endpoint. Start a new instance with vision enabled.

```powershell
skyrise --overlay --text --vision always
```

Use the overlay on the intended HTTPS tab, or append `in chrome` or `in brave` in stdin with a single eligible tab. Enter one of these commands in either input to switch modes for the current process.

| Command | Behavior |
| --- | --- |
| `/vision off` | Disable model image requests, including picture selection. |
| `/vision auto` | Use local matches first. Ask vision about a missing section or a supported picture request. |
| `/vision always` | Attempt a visual prediction before each eligible command. Use it to choose the target for general page navigation and field commands. |
| `/vision shadow` | Measure a prediction before ordinary routing. Only the ordinary route can execute. This adds latency. |

Without the CLI flag the existing picture-selection configuration remains in effect. The runtime switch does not edit configuration. Known shortcuts, site actions, explicit links, media and specialized content requests retain their own execution paths. Their general visual prediction is diagnostic. Shadow mode disables the separate picture-model fallback. In always mode, an unavailable or inconclusive visual selection stops general DOM actions. Attempts can be skipped on sensitive pages, changing layouts, missing browser context or an unavailable model.

The overlay reports vision time. Terminal logs include capture, annotation, inference, selected number, agreement when comparable and overall command timing. Preparation includes DOM inspection, model readiness, capture and annotation. These durations overlap. A skipped probe has a duration too. Check for a vision prediction line to confirm the model answered.

The local model receives the command or target description, a bounded control list and an annotated viewport screenshot. Skyrise masks detected forms, editor areas and embedded frames and blocks several sensitive page types. Other visible information can still appear, including messages, names and account data. Use off mode for private browsing. Skyrise does not write screenshots to disk. Local model server logging is separate.

The model chooses a numbered control or abstains. Skyrise validates live browser identity, policy, and the actual URL or control state. Raw coordinate clicks and screenshot-only success judgments are disabled.

Optional checks with the same test-only Playwright installation as above:

```powershell
node scripts/vision-local.cjs
node scripts/vision-local.cjs --conflict
$env:SKYRISE_TEST_VISION = 'always'
node scripts/public-dom.cjs pinterest
Remove-Item Env:SKYRISE_TEST_VISION
```
