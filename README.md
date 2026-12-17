# Skyrise

**Windows x64 · 0.1.0-alpha.1 · Text input**

Skyrise is a small, always-on-top command bar for Chrome, Brave and Windows media controls. Open a YouTube tab, click the bar, and try `play the second video`. Once it starts, try `make it 1.5x`. Each command reads the current page again.

This is an early alpha. Opening configured sites and running searches are the most predictable features. In-page actions depend on what the site exposes to accessibility tools. Arbitrary desktop app control, voice input in the npm build, and long autonomous workflows are outside this release.

## What you need

- Windows x64 and Node.js 20 or newer with npm. The package includes the Rust executable.
- A running Chrome browser for the personal workspace or Brave for work. GitHub defaults to Brave. YouTube and YouTube Music default to Chrome.
- For natural language commands, install LM Studio and download a compatible model. The example uses `qwen3.5-4b`. For automatic startup, make the `lms` command available on PATH. You can also run the server yourself.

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

## Connect a browser

1. Open `chrome://inspect/#remote-debugging` or `brave://inspect/#remote-debugging` in the browser you want to control. Enable local remote debugging if your browser offers it.
2. Run `skyrise` and enter `open YouTube` for Chrome or `open GitHub` for Brave. Approve the browser prompt only if you initiated it.
3. If approval takes longer than the command budget, wait for `browser connection ready` in the terminal, then repeat your command. The expired navigation is discarded.

Skyrise reads `DevToolsActivePort` from the configured browser user data directory. If the browser lacks this option or your organization disables debugging, browser commands may be unavailable. Skyrise does not launch a browser or change its debugging settings.

**Privacy** — Remote debugging grants broad access to the connected browser. Use a separate browser profile for testing and disable debugging when finished. The planner can receive command text, tab titles, domains, player metadata, accessible page labels and short excerpts from visible content. Keep the endpoint local for private use. No screenshots are required. Review logs before sharing them.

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
| `open the post about Rust` | Ask the model to match a visible post by its text |
| `pause` | Pause the Windows media session |

Use `skyrise --text` for terminal input, `skyrise --overlay --text` for both, or `skyrise --config "C:\path\config.toml"` for an explicit config. `--text --llm-only` is diagnostic and bypasses shortcuts.

### Known limits

Content navigation works with visible, same-origin HTTPS links in the current tab or a named open site. Clear positions skip the model. Descriptions use up to 12 short text snippets. Images without useful captions or alt text are best selected by number. Skyrise checks that the link still matches before clicking and checks the resulting URL afterward.

Commands have a three-second budget. A page request can use up to two model decisions and one menu refresh. Ads, slow loading, ambiguous tabs, inaccessible controls and changing layouts can prevent verification. If you see **unverified**, check the page before retrying. A click may already have taken effect. Use one command at a time.

## Build from source

On Windows x64 with Rust 1.90+ and the MSVC build tools, run `cargo run --locked -- --overlay`. Source builds use the local `config.toml` or fall back to `config.example.toml`. Run `cargo test --locked` for the offline test suite. Run `npm pack` to build and bundle the default release binary. See [CHANGELOG.md](CHANGELOG.md) for release history.
