# Changelog

## 0.2.0-alpha — 2027-01-02

### Added

- Named browser connections, profile discovery, custom scopes, offline route previews and connection probes. Firefox and Zen use WebDriver BiDi. Chrome can launch HTTPS shortcuts in a checked profile without debugging.
- Site shortcuts and interactions across 16 services, contextual navigation, visible link selection, local DOM inspection and optional masked screenshot routing.
- Local Windows commands for windows, apps, keyboard input, UI Automation, clipboard, files, audio, display, notifications, battery, lock, connectivity, radios, screenshots and OCR.
- Sequences and repeats of up to five steps, parallel status reads and confirmed copying of a previous status result.

### Changed

- The overlay captures the foreground tab before taking focus. Browser actions recheck their target and stop on ambiguous matches.
- Typed steps use browser, Windows media and native Windows drivers. Native workflows validate the plan before execution and request approval for each change or sensitive read.

### Fixed

- Keep resource locks while cancelled Windows calls finish. Reject file reparse points and show the intended action and target in Windows prompts.
- Preserve the selected browser for drafts and playback navigation. Close Firefox probe connections and update optional voice support for locked dependencies.

## 0.1.1-alpha — 2026-12-28

### Added

- Offline gallery selection by ordinal, corner or named spatial anchor. Exact unique captions also resolve locally.
- Opt-in local vision with Qwen3.5-4B, bounded in-memory contact sheets and a synthetic `--check-vision` diagnostic.
- Configurable command deadlines and model-call caps, privacy-scoped stage tracing, and a repeatable browser benchmark.

### Changed

- Gallery actions recheck the original node and layout before dispatch and verify the expected destination.
- Exact menu selections can expand one eligible menu, verify visibility and reobserve before selecting. Uncertain dispatch asks the user to check the page.

### Known limits

The daily fixture replay passed 79 of 86 runnable cases. The authenticated Pinterest gallery, live playback and optional voice build remain unverified for this release. See [browser benchmark and limitations](BROWSER_BENCHMARK.md).

## 0.1.0-alpha.1 — 2026-12-17

First Windows x64 text-mode alpha.

### Added

- Native bottom-center command bar, terminal input and foreground browser context.
- Chrome and Brave workspaces, configurable shortcuts, search templates and Windows media control.
- Local model routing with text-only page observations and a bounded menu refresh.
- YouTube and YouTube Music playback selection, speed control and outcome checks.
- npm executable, per-user setup and configurable model startup.

### Fixed

- Browser approval can finish after a command expires without replaying the expired navigation.
- Submitting from the overlay no longer deliberately focuses the launching terminal.
- Caption requests recognize subtitle and CC labels and check for an unambiguous switch.

### Known issues

Custom controls and slow playback transitions can still produce unverified outcomes. Voice is excluded from the packaged build.
