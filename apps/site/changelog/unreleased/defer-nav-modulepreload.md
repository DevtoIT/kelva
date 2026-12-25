---
type: changed
---

Stopped emitting `<link rel="modulepreload">` tags for `nav` and its dependencies in `<head>` so deferred navigation scripts do not compete with stylesheets and fonts before First Paint.
