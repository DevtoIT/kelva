---
type: breaking
---

Replaced `--mise yes|no` in `kelvac new` and `create-kelva` with `--tasks mise|makefile|package-json`. Non-mise Layer 2 projects now use a root workspace `package.json` for `@kelva/kelvac`, `@biomejs/biome`, and `biome.json` instead of placing them in `web/`.
