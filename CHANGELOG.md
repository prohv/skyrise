# Changelog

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
