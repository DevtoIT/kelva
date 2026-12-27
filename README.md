# Kelva

Ahead-of-time compiled, resumable web framework. Kelva pairs a compact ES2022+ browser runtime with a Rust compiler (`kelvac`) that lowers TypeScript, TSX, and MDX into native streaming SSR code.

Pages load as server-rendered HTML with zero component hydration. Event handlers split into lazy chunks through `lazy$()` and load on interaction.

Documentation: [kelva.dev/docs](https://kelva.dev/docs)

## Quick start

Scaffold a new project:

```sh
pnpm create kelva my-app
```

You can also use `npm create kelva@latest my-app`, `yarn create kelva my-app`, or `bun create kelva my-app`.

## Architecture

Kelva is split into three incremental layers. Adopt only the layer your application needs.

| Layer | Packages | Model |
| :--- | :--- | :--- |
| Layer 0 (MPA) | `@kelva/core`, `@kelva/vite` | Static HTML with resumable islands |
| Layer 1 (SPA) | `@kelva/core`, `@kelva/router`, `@kelva/vite` | Client router, nested layouts, route loaders |
| Layer 2 (SSR) | `kelvac`, `@kelva/core`, `@kelva/router`, `@kelva/vite`, host runtime | Native streaming SSR, binary KBP state, KVRQ RPC |

## Repository layout

- `packages/` - Browser runtime (`@kelva/core`), router (`@kelva/router`), Vite plugin (`@kelva/vite`), and scaffolder (`create-kelva`).
- `crates/compiler/` - Compiler CLI (`kelvac-cli`), TSX/TS/MDX frontend (`kelvac-frontend`), and SSR-IR (`kelvac-ir`).
- `crates/runtime/` - Rust host runtime (`kelva`), Hyper server (`kelva-hyper`), binary protocol (`kelva-kbp`), and macros (`kelva-macros`).
- `crates/plugins/rs/` - Rust view and Hyper transport codegen plugins.
- `apps/site/` - Documentation site ([kelva.dev](https://kelva.dev)).
- `e2e/` - Contract and browser end-to-end test suite.

## Development

Tool versions are managed with [mise](https://mise.jdx.dev/).

```sh
mise install
pnpm install
mise run build
```

Common tasks:

```sh
mise run check       # Lint, typecheck, and validate changelog entries
mise run e2e         # Run contract and browser end-to-end tests
mise run site:dev    # Start the documentation site in dev mode
```

## License

[ISC](LICENSE)
