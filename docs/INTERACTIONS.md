# Interactions with open tabs

Run `skyrise --list-sites` to see example commands. These actions require an open site on a connected browser. Launch-only Chrome profiles cannot inspect or operate tabs. See [browser setup](../README.md#browser-connections-and-scopes). The overlay checks the foreground tab. Terminal input requires one matching tab across the connected browsers. Commands stop on an invalid argument, wrong origin, ambiguous target or unsupported control. They do not ask a model to choose another action.

## What works in the controlled tests

| Site | Example | Behavior and limits |
| --- | --- | --- |
| Google | `focus google result 2` | Focus the second visible HTTPS heading link in DOM order. Does not follow the link. This is not a guarantee of organic ranking. |
| YouTube | `seek youtube to 1:30` | Seek a single ready media element to an absolute time. Rejects detected ads, multiple players and unavailable positions. |
| Gemini | `prepare gemini prompt Explain iterators` | Fill an empty prompt. Use `open gemini conversation Rust notes` for a visible conversation link. |
| WhatsApp Web | `open whatsapp chat with Alex` | Search for an exact contact, open one match and verify the chat header and editor. Opening a conversation may mark it read. |
| GitHub | `open github issue 42` | Follow a visible issue link in the current repository. Also supports `open github pr 17`, `focus github issue search` and `prepare github search is:issue`. |
| YouTube Music | `seek youtube music to 45` | Seek by seconds or use `prepare youtube music search Jazz` with the search field visible. |
| Google Docs | `locate in google docs Project plan` | Find loaded HTML text such as a title. Use `open google docs link Project plan` for a visible same-origin link. Canvas document text is unsupported. |
| ChatGPT | `prepare chatgpt prompt Explain iterators` | Fill an empty prompt or use `open chatgpt conversation Rust notes`. |
| Google Meet | `prepare google meet code abc-defg-hij` | Fill a labeled meeting-code field. Does not join or enable devices. |
| LinkedIn | `prepare linkedin search Rust` | Fill an empty search field. Also supports `locate in linkedin Engineer` and `open linkedin link Jobs`. |
| Gmail | `prepare gmail search is:unread` | Fill an empty search field or use `locate in gmail Invoice` for loaded text. |
| Notion | `open notion link Project plan` | Follow a visible link or use `locate in notion Planning` for noneditable text. |
| Google Calendar | `locate in calendar Planning` | Scroll to matching text or use `prepare calendar search Planning` with search already open. |
| Vercel | `open vercel link Preview` | Follow a visible link or use `locate in vercel Preview`. |
| DeepSeek Chat | `prepare deepseek prompt Explain iterators` | Fill an empty prompt or use `open deepseek conversation Rust notes`. |
| Render | `open render link Preview` | Follow a visible dashboard link or use `locate in render Preview` on dashboard.render.com. |

Link actions require a unique eligible destination, recheck the node and URL, and verify the resulting URL. Links that open new tabs or cross origins are excluded. Conversation commands also check the link path. Search and prompt commands require a single visible matching empty field and verify text insertion without pressing Enter. Existing text is left alone. A focus command can focus an occupied field without editing it.

Locate searches up to 12,000 loaded text nodes in the top-level document. It requires one matching text fragment, scrolls it into view and briefly outlines the containing element. Forms, editable regions, canvas text, frames and unloaded virtual rows are excluded. No document text is returned to a model. A command that times out after dispatch may already have taken effect. Inspect the tab before retrying.

## Evidence and reproduction

Live public-page checks exercised the browser-side focus scripts on Google Search and GitHub issues, and the locate script on Vercel. The Gemini, ChatGPT and YouTube Music probes found editor nodes without typing. These checks do not establish authenticated end-to-end compatibility. Sign-in redirects, localized labels and changing layouts can prevent a match. In particular, signed-in chat history, mailbox, dashboard, meeting and document workflows still need live validation.

For deterministic tests, run `cargo test --locked`, `node --test tests/*.test.cjs`, then `cargo build --locked` and `node scripts/gallery-replay.cjs target/debug/skyrise.exe 1 --interactions`. The last command launches a disposable Chromium profile and intercepts requests with CDP. The local fixtures exercise the real engine and browser against synthetic controls, including a silent media buffer. They do not use accounts. Set `SKYRISE_TEST_BROWSER` to the Brave executable for the second browser. See [adapter testing](ADAPTERS.md) for prerequisites.
