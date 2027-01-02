# Phase 4 · browser intelligence

## Shipped in 0.1.1-alpha

- Observe visible gallery cards, feed posts and articles. Keep original destinations and live node identities in the command scope.
- Resolve positions and exact captions locally. Use Qwen for descriptive selections when needed, then validate the target and verify the expected navigation.
- Use one opt-in local contact sheet for visual selection when text evidence is weak. Recheck the pinned document and reject sensitive or uncertain captures.
- Apply class-specific budgets, verify menu expansion before a fresh lookup, and stop on stale layout, cancellation or uncertain dispatch.

## Added in 0.2.0-alpha

The [DOM inspector](../README.md#inspect-and-operate-the-current-page) finds visible controls and checks live targets. [Screenshot routing](../README.md#local-screenshot-routing) can use masked viewport images. [Bounded workflows](DRIVERS.md) combine local shortcuts, media controls and Windows actions.

## Remaining scope

Arbitrary multi-action workflows, persistent task memory, cross-frame targets, same-URL detail verification and outside-page search remain future work. The measured paths, skipped cases and remaining model errors are recorded in the [browser benchmark](../BROWSER_BENCHMARK.md).
