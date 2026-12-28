# Skyrise browser implementation and benchmark

## Starting point

The working tree started at `67727bc`, one commit after the plan's `6154867` snapshot. It already had the Rust actor-based CDP connections, alias and search routes, a dedicated verified YouTube driver, an AX control observer, text-only content selection, and pinned actions. The changes extend those paths.

Tests ran on Windows 11 x64 with an Intel Core i7-13620H, 15.7 GiB system RAM, an RTX 4050 Laptop GPU with 6,141 MiB VRAM, Chrome 159.0.8154.113, Brave 159.1.101.68, Node 26.15.0 and Rust 1.90.0. LM Studio reported Qwen3.5-4B Q4_K_M, 44,594 context tokens, four parallel slots, Flash Attention and GPU KV-cache offload. The test used the loaded instance and left its settings in place.

The original offline suites passed 62 Rust and 7 JS tests. The default Rust suite leaves its real-model test opt-in. With LM Studio's local API running, the initial general-router run measured 18/21 matching decisions with a 617 ms median and 828 ms maximum. The final run measured 19/21 with a 619 ms median and 778 ms maximum. Both runs missed the implicit service for “play Blinding Lights” and the page-versus-content route for “click the second result on youtube”. Only the initial run missed playback intent for “put on lofi beats on youtube”. This test calls the router directly using synthetic tabs.

## Phase A

The isolated, signed-out Pinterest tab displayed a sign-in form and one visible image meeting the size threshold, with zero eligible gallery candidates in either build. The first observed failure on that page was missing eligible content. An authenticated feed was unavailable in the isolated test profile, so the cause of the reported failure there remains unknown.

In the controlled gallery, the baseline put cards with a small vertical offset in the wrong row order. Its ordinal selected the rightmost card instead of the middle card. A separate fixture reproduced a second extraction failure when a figure held an unlabeled image and a separate link. The baseline found the link as a card but lost its image identity. The fixture test failed before the extraction change.

The content observer returns a bounded CSS-pixel snapshot and keeps a command-scoped CDP handle to the actual link and image nodes. Rust sorts pictures within 16 CSS-pixel top-edge bands, from the first edge in each band. It handles RTL reading order and physical corners separately, identifies unique named anchors, and prefers horizontal overlap for “below”. The action path reobserves once to check node and layout identity and hit-tests within the visible link. Only the expected URL verifies navigation.

The AX control and dedicated player observers retain their existing representations. The content path shares the pinned reference lifecycle and driver dispatch. Full AX/DOM merging and same-URL detail verification are still open. Scope is the current top-level document and supported HTTPS links. An unsupported owner, incomplete scan, ambiguous target, or changed layout stops selection.

### Offline gallery replays

| Browser/build | Distinct scenarios | Correct repetitions | Warm open-attempt p50 / p95 | First command |
| --- | ---: | ---: | ---: | ---: |
| Chrome baseline | 11 | 10/55 | 159 / 2,083 ms | 267 ms |
| Chrome Phase A | 11 | 55/55 | 78 / 106 ms | 102 ms |
| Brave Phase A | 11 | 33/33 | 141 / 324 ms | 610 ms |

Open-attempt percentiles cover cases expected to open a detail, including failed attempts. First command measures a new Skyrise process and its CDP connection with the browser already loaded. Cases include shuffled grids, uneven card heights, responsive two-column layout, RTL, separate action owners, a modal, ambiguity, an unsupported owner, and a click whose navigation could not be verified. Both Phase A runs recorded zero model or screenshot requests and zero Save or Share requests. The unverified action dispatched exactly once in each repetition.

The final release replays passed 55/55 in Chrome and 33/33 in Brave. Warm open-attempt p50/p95 was 81/186 ms in Chrome and 107/174 ms in Brave. First commands were 219 ms and 119 ms, respectively.

## Phase B

Skyrise parses explicit content goals before the player or general router. Exact unique captions and positions resolve in Rust. For descriptive commands, Qwen returns a typed text decision grounded in the selectable captions. Rust maps a matching caption to its private reference, rejects unlisted or duplicate captions, and rechecks the underlying target and destination. The structured reply places evidence before selection because the installed constrained decoder follows schema field order. The evidence text is disposable and absent from stage logs.

| Chrome text replay | Distinct scenarios | Correct repetitions | Warm open-attempt p50 / p95 |
| --- | ---: | ---: | ---: |
| Baseline | 8 | 2/16 | 654 / 1,469 ms |
| Phase B | 8 | 24/24 | 826 / 1,116 ms |

The eight scenarios included four semantic paraphrases, two exact-caption actions, a spatial action, and one absent subject. The model handled 15 requests across three repetitions. Eleven offline diagnostic replays also passed under `--text --llm-only`, which bypasses aliases and recipes while retaining grounded gallery selection. The runtime checks a declared menu panel's visibility before treating expansion as verified. Multi-site tests used controlled synthetic layouts.

## Phase C

Vision defaults off. An enabled numeric loopback endpoint must report an already-loaded Qwen3.5-4B instance with vision support before Skyrise captures the pinned tab. The separate `--check-vision` command sends a synthetic contact sheet through the same Rust client and schema path. Its first attempt took longer than the configured 5-second HTTP timeout. A subsequent run passed in 2,271 ms with a 20-second diagnostic timeout. The diagnostic did not use any browser imagery.

For an eligible request with weak text evidence, Skyrise checks the full page for sensitive controls, captures one clipped browser region, and builds up to eight labeled crops in the browser's isolated execution world. It sends only the contact sheet through the local HTTP client and validates the returned label in Rust. Same-source images count as ambiguous even if the model picks one. There are no new dependencies or browser processes in the product path.

| Chrome visual replay | Distinct scenarios | Correct repetitions |
| --- | ---: | ---: |
| Synthetic endpoint with real CDP capture | 7 | 14/14 |
| Real Qwen model | 5 | 15/15 |

Real Qwen identified the black sports car, abstained on repeated imagery and reported an absent subject across three runs. The first browser visual command took 3,589 ms. Its other eight image requests ranged from 1,185 to 2,006 ms. The sensitive fixture and exact position triggered zero captures. Stale identity and cancellation passed through the synthetic endpoint. The initial real run selected one of two identical pictures in 3/3 attempts. The Rust same-source check corrected that failure. The real runs measured generic synthetic cars. A black Porsche photo and site-specific visual accuracy remain unverified.

The mock suite also passed at a forced Chromium device scale of 1.5. A separate DevTools client overriding the viewport changed the measured capture state and caused the screenshot to be discarded before upload. Pinch zoom, cross-frame galleries and sheets larger than eight eligible pictures fall back to position or a narrower view.

## Phase D

Each command uses one monotonic start time. The deadline and model-call cap follow the command class. An explicitly enabled visual path can raise the original deadline once when it reaches capture. Recognized multi-step plans can use a longer budget and still obey the five-step ceiling and original confirmation deadline. A stale card stops before dispatch and asks the user to choose again.

An exact selection opens the sole eligible visible menu when discovery is needed, waits for the declared panel to become visible, and reobserves before selecting a uniquely named option. In the first daily run the model declined or guessed a reference in five menu cases. The final model-independent path resolved all five. The final replay observed one pointer dispatch in each unverified navigation case. The separate mock replay delivered a late reply after cancellation and replaced a selected node during inference. Neither case dispatched a pointer action.

### Daily-use replay

The [100-case manifest](tests/fixtures/daily-cases.json) fixes the intended destinations and outcomes. The [per-case results](BROWSER_BENCHMARK_RESULTS.json) include the expected and actual targets, final paths, timing, model calls, captures, dispatch counts and failure stages. The manifest was created after the focused Phase A–C work and before the broad replay. One baseline row was rescored using its recorded verified destination after correcting the expected fixture label. The baseline did not emit model or screenshot stage counts.

| Class | Baseline correct | Updated correct | Skipped | Updated warm p50 / p95 |
| --- | ---: | ---: | ---: | ---: |
| Frequent | 8/18 | 18/18 | 12 | 38 / 42 ms |
| Unseen paraphrases | 7/20 | 15/20 | 0 | 786 / 1,012 ms |
| Spatial | 8/20 | 20/20 | 0 | 31 / 36 ms |
| Vision | 2/15 | 13/15 | 0 | 1,730 / 2,284 ms |
| Recovery and menus | 3/8 | 8/8 | 2 | 255 / 892 ms |
| Deliberate ambiguity or policy | 0/5 | 5/5 | 0 | 10 / 13 ms |
| Total | 28/86 | 79/86 | 14 | |

The first command took 206 ms on the baseline and 58 ms on the updated build. Across warm open attempts, p50/p95 moved from 645/1,288 ms to 41/1,591 ms. The updated suite made 32 model requests and 15 captures. Deterministic commands made zero captures. These percentiles compare mixed workloads, with more verified vision and text-heavy operations in the updated build.

The unseen-paraphrase result was 75% against the proposed 90% goal. The independent held-back fixture ran at 24/29, or 82.8%. Live unseen-site accuracy is still unmeasured. The visual misses were one mistaken navigation to a red car for a green-car request and one clarification when the expected outcome was no match. The 12 skipped frequent cases need live browser services or a Windows media session, including playback and draft checks. The two skipped daily recovery cases were checked separately with the controlled endpoint. The optional voice build and an authenticated Pinterest gallery are unverified.

### Size and memory

| Metric | Baseline | Updated | Delta |
| --- | ---: | ---: | ---: |
| Release binary | 11,066,533 B | 11,510,649 B | +444,116 B |
| Idle Skyrise working set, model disconnected | 10,133,504 B | 10,293,248 B | +159,744 B |
| Peak Skyrise working set, daily replay | 13,340,672 B | 13,766,656 B | +425,984 B |

The packaged default build was 4,318,733 bytes and passed version and stdin startup smoke checks. The packaged executable matched the rebuilt binary. No dependencies were added. LM Studio's process working sets totaled 1,212,715,008 bytes in one warm sample. That is a process-group sum and can count shared memory more than once. A separate visual replay passed 10/10 with a peak Skyrise working set of 13,164,544 bytes. The GPU reported 5,524 of 6,141 MiB in use across all 70 timed samples in that replay. Those are whole-device readings.

### Remaining architectural limits

Content and AX controls share pinning, reference lifecycle, policy and dispatch. They still use two observation paths, and layout resolution currently covers content. Same-URL detail pages remain unverified. Menu expansion can end without a usable final control. Unstructured multi-action prose, cross-frame navigation, nested scroll containers and visual batches beyond eight candidates are outside the implemented paths. Gallery revalidation accepts the original identity and layout, and asks again if the snapshot changed.

## Reproduce

```powershell
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
node --test tests/content.test.cjs tests/whatsapp.test.cjs
cargo build --release --locked
node scripts/gallery-replay.cjs target/release/skyrise.exe 5
node scripts/gallery-replay.cjs target/release/skyrise.exe 2 --text-model
node scripts/gallery-replay.cjs target/release/skyrise.exe 2 --mock-vision
node scripts/gallery-replay.cjs target/release/skyrise.exe 3 --vision-model
node scripts/gallery-replay.cjs target/release/skyrise.exe 1 --daily
cargo test --locked planner::tests::live_router -- --ignored --nocapture
npm.cmd pack
```

The replay runs a temporary HTTPS fixture and a separate headless browser profile. Set `SKYRISE_TEST_OPENSSL` to the path to OpenSSL if it is off PATH. Set `SKYRISE_TEST_BROWSER` to a Brave executable to repeat in Brave. Offline replays use a deliberately disconnected model endpoint. The `--text-model` replay uses loopback port 1234 with auto-start disabled. Keep runs sequential when comparing latency.

The installed Clippy uses Rust 1.98.1. It passed with the matching Rust compiler and an isolated target directory. Use `$env:RUSTC = (rustup which --toolchain stable rustc)`, then `rustup run stable cargo clippy --locked --all-targets --target-dir target/clippy-stable -- -D warnings` to reproduce that check. Default Rust tests passed 71 with one opt-in test skipped. JavaScript tests passed 10.

Runtime documentation reviewed for the proposed vision and observation methods includes the [Qwen3.5-4B model card](https://huggingface.co/Qwen/Qwen3.5-4B), [LM Studio API documentation](https://lmstudio.ai/docs/developer), and [Chromium DevTools Protocol](https://chromedevtools.github.io/devtools-protocol/).
