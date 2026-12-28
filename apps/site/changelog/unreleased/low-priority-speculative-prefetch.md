---
type: changed
---

Lower speculative chunk prefetch priority in `@kelva/core/prefetch` and `@kelva/core/prefetch-worker`: fetch `prefetch-manifest.json` with `priority: 'low'`, use `<link rel="prefetch" as="script">` for visibility, idle, and route sweeps, and reserve `<link rel="modulepreload">` for direct pointer, focus, or touch intent.
