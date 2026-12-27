---
type: changed
---

Upgraded `StaticResponseCache` in `kelva` and `kelva-hyper` to a 16-shard arena LRU cache (`64 MiB` default total budget) with background `br`, `zstd`, and `gzip` precompression.
