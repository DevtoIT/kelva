---
type: added
---

Added `Server::route`, `Server::middleware`, and `Server::secure_cookie` to `kelva-hyper`, plus `Cookie`, `seal_cookie`, `open_cookie`, `query_param`, `query_pairs`, `peer_addr`, and `extensions` on `PageContext` and `RequestContext` in `kelva`. Added zero-dependency `#[derive(HandlePayload, VaultPayload)]` macros in `kelva-macros` and built-in `HandlePayload` and `HandleFieldCodec` implementations in `kelva`. Changed `PageContext` sealing and vault minting methods to return `Result<SealedHandle<()>>` for direct prop assignment without `.cast()`.
