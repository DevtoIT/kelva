---
type: added
---

Added `AsyncComponent<LoadedProps, InputProps>` in `@kelva/core` and parameterized `<AsyncBoundary>` child loaders (`args: <Slot>Args`) in `kelvac`, `kelvac-view-rs`, and `kelvac-transport-rs-hyper`. Populated route parameters into `PageContext` (`ctx.param()`, `ctx.params()`, and `<Layout>Params` on parameterized layouts) and enabled layout `<AsyncBoundary>` streaming during soft navigation and `kelvac dev`.
