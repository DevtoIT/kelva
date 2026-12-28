---
type: added
---

Emit a slim, precompressed `prefetch-manifest.json` alongside `asset-manifest.json` in `@kelva/vite` (`kelvaSsr()`) containing only client prefetch metadata (`buildHash`, `chunkBase`, `prefetchWorker`, `chunks`, `deps`, and `routes`), exclude it from immutable hashed-asset caching in `kelva`, and attribute it as `prefetch-manifest` in `kelvac inspect`.
