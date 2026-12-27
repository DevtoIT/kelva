---
type: added
---

Added `$prevent`, `$stop`, and `$self` JSX event handler modifiers and `lazy$(fn, { preventDefault, stopPropagation, self })` options across `@kelva/core`, `@kelva/vite`, `kelvac`, and `kelvac-view-rs`. Delegated event handlers in `loader.js` now expose `ctx.currentTarget` on `HandlerContext`, and cached handlers run synchronously without a microtask hop.
