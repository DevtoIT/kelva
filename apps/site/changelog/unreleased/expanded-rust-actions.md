---
type: added
---

Added recursive directory discovery for `[view].actions` in `kelva.toml`. Expanded `#[kelva::action]` support across `kelvac`, `kelvac-view-rs`, and `kelvac-transport-rs-hyper` for `()`, `Result<()>`, `u8..u64`, `i8..i16`, `usize`, `isize`, `f32`, `SystemTime`, `HashMap`, `HashSet`, module-scoped types, and nested `ServerHandle<T>` inputs.
