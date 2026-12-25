---
type: added
---

Added `SecurityHeaders::with_csp_script_hashes()` to inject SHA-256 hashes for `DocumentHead` inline scripts and the inline loader into `script-src`, and routed `@kelva/core` and `@kelva/router` `innerHTML`, `Worker`, and Service Worker registration sinks through a `kelva` Trusted Types policy.
