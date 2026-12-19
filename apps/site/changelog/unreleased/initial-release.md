---
type: added
---

- Added `@kelva/core` browser runtime with `signal`, `computed`, `store`, `ref`, `onMountClient`, `effectClient`, `lazy$()` event boundaries, and the zero-hydration `loader.js` runtime with background chunk prefetching.
- Added `@kelva/router` browser router with route groups, nested layouts, `<Slot />`, `<Link activeClass>`, and streaming soft navigation (`application/x-kelva-stream`) with `x-kelva-title` document title updates and scroll reset.
- Added `@kelva/vite` Vite 8 plugin suite (`kelva()`, `kelvaMpa()`, `kelvaRoutes()`, `kelvaMdx()`, `kelvaJsx()`, `kelvaSplit()`, and `kelvaSsr()`) with file-system route discovery, automatic Vite `base` propagation, and client `KBP` struct and enum schema registration.
- Added `kelvac` compiler to lower TypeScript, TSX, and `.mdx` routes with YAML frontmatter (`title`, `description`, `canonical`) into typed streaming `SSR-IR`, client split manifests, syntax-highlighted code blocks, and XML sitemaps.
- Added the stdio JSON plugin protocol (`ViewPlugin` and `TransportPlugin`) with Rust and Hyper codegen plugins (`kelvac-view-rs` and `kelvac-transport-rs-hyper`).
- Added Rust runtime crates (`kelva`, `kelva-hyper`, `kelva-kbp`, `kelva-macros`) with `DocumentHead`, `RouteOutput`, `PageContext`, `RequestContext`, `Vault`, and a Hyper server supporting `static_assets!()`, `br`/`zstd`/`gzip` response compression, ETag caching, security headers, `/healthz`, and graceful shutdown.
- Added `KBP` binary state frames, `KVRQ` binary RPC with struct and enum support, `kelvac` discovery for `#[kelva::action]` handlers, opaque `ServerHandle<T>` tokens (encrypted stateless and keyed-MAC vault modes), and `<AsyncBoundary>` out-of-order streaming.
- Added `kelvac dev` live development proxy with `SSR-IR` hot reload, live CSS updates, and browser diagnostic overlay.
- Added `kelvac inspect` and `kelvac inspect diff` for Chromium CDP performance traces, Web Vitals, phase traffic, and manifest source attribution.
- Added `create-kelva` and `kelvac new` project scaffolding for Layer 0 (MPA), Layer 1 (SPA), and Layer 2 (native SSR) apps with prebuilt native `@kelva/kelvac-*` binaries.
