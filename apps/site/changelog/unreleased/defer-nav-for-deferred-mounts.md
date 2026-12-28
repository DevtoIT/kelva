---
type: changed
---

Defer `nav.js` loading in `@kelva/core` `loader.js` until `window.load` and `requestIdleCallback` when only `idle` or `visible` mount triggers are queued, keeping navigation scripts out of the pre-load critical path.
