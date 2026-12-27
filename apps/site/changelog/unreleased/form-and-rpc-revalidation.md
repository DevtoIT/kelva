---
type: added
---

Added `<Form>` and `useFormStatus()` to `@kelva/core` with progressive `application/x-www-form-urlencoded` `POST /_kv/rpc?id=<hex>` fallback, CSRF origin verification, and `303 See Other` redirects. Added `req.redirect()`, `req.revalidate()`, and `req.revalidate_path()` on `RequestContext` so server actions redirect or stream revalidated route updates in a single HTTP round trip.
