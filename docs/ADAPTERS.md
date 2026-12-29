# Adding native site routes

The router checks user aliases, search templates and eligible playback or draft recipes first. The native site resolver then gets a chance to return a single navigation plan. Unmatched input continues through the existing content, player, page and model paths. Diagnostic `--llm-only` bypasses native site routes.

## Fixed destinations and searches

Edit [routes.toml](../src/adapters/routes.toml). It is embedded at compile time. Rebuild after editing. A site needs a hostname, a default workspace and a pages table. The search table is optional.

```toml
[example]
host = "example.org"
workspace = "personal"
[example.pages]
"example archive" = "/archive"
[example.search]
"search example for" = "/search?q={query}"
```

Use unique lowercase phrases and paths beginning with a single slash. Page phrases accept `open`, `show` and `go to`. Search phrases include their verb. The renderer percent-encodes the query once and preserves its case. Use one `{query}` in a query parameter or a service-specific search fragment. Explicit browser or workspace suffixes take precedence, followed by the site alias workspace, the corresponding search template workspace and the bundled default. The bundled host remains fixed.

Run `cargo run --locked -- --list-sites` to inspect the compiled catalog. It groups phrases by host, including separate entries for product websites and their dashboards. The command prints only bundled routes, independent of local aliases or history.

## Intent vocabulary

After existing shortcuts and exact adapter commands, [the parser](../src/intent/mod.rs) uses [bundled TOML](../src/intent/vocabulary.toml) for common phrases, site abbreviations, action verbs and scoring. Edit the vocabulary and rebuild to tune it. Add a sanitized regression case for each recurring phrasing. No usage collection or automatic learning is involved.

The grammar handles both `find <site> for <query>` and `find <query> on <site>`. It extracts the original query before rendering it. A final workspace suffix applies to the command. Page labels also support resource-first wording such as `show subscriptions on yt`.

Exact commands take priority. The remaining navigation candidates receive a label score and an explicit-action bonus, with penalties for a typo or a missing site on selected ambiguous resources. A match must meet the minimum score and beat the runner-up by the configured margin. These weights are heuristics. One edit is allowed in either the verb `open` or one navigation label word with at least four ASCII letters. Ambiguous matches stop before execution. Unrecognized input continues to the existing handlers.

Run `cargo test --locked measure_intent_latency -- --ignored --nocapture` to measure just the parser on a fixed mix of examples. This excludes browser, model and startup latency.

## Context-dependent destinations

Keep site parsing in a small Rust module like [github.rs](../src/adapters/github.rs). Validate the origin and extract only the path fields needed for the destination. Request foreground context only for recognized commands. GitHub supports issues, pull requests, releases and actions, either with `in owner/repo` or with a foreground repository. Missing or incompatible context leaves the request to the existing router.

Return a plan to the engine so policy checks, timeouts and execution stay centralized. A specific destination can focus an exact existing URL or open a new tab. A homepage shortcut can still focus an existing child page. An accepted navigation does not prove the user is logged in or that the destination rendered successfully.

## Testing

Run `cargo test --locked`. Catalog tests check route syntax and exercise every bundled page and search through the normal engine with a mock driver. Add independent expected URLs for new behaviors, plus cases for ambiguous input, workspace handling and invalid origins. Run `node --test tests/*.test.cjs` for the JavaScript regression suite.

For a live check, use a test browser profile. Confirm the final URL and workspace, including with a child page already open. For example, with a repository issue detail open, `open issues` should reach the list. Repeat with an unrelated foreground domain to check that the repository adapter does not claim it.
