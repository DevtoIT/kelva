# syntax=docker/dockerfile:1

FROM debian:bookworm-slim AS builder

RUN apt-get update \
	&& apt-get install -y --no-install-recommends ca-certificates curl git build-essential pkg-config \
	&& rm -rf /var/lib/apt/lists/*

COPY --from=ghcr.io/jdx/mise:2026.12.3-debian /usr/local/bin/mise /usr/local/bin/mise

WORKDIR /app

ENV PATH="/root/.local/share/mise/shims:/root/.local/bin:${PATH}"
ENV pnpm_config_store_dir="/root/.local/share/pnpm/store"

COPY mise.toml rust-toolchain.toml ./
COPY .mise .mise
RUN mise trust /app/mise.toml && mise install

COPY package.json pnpm-workspace.yaml pnpm-lock.yaml ./
COPY packages/core/package.json packages/core/package.json
COPY packages/create-kelva/package.json packages/create-kelva/package.json
COPY packages/vite/package.json packages/vite/package.json
COPY packages/router/package.json packages/router/package.json
COPY apps/site/web/package.json apps/site/web/package.json
RUN --mount=type=cache,id=pnpm-store,target=/root/.local/share/pnpm/store \
	pnpm install --frozen-lockfile

COPY Cargo.toml Cargo.lock tsconfig.base.json tsconfig.json ./
COPY crates crates
COPY packages packages
COPY apps/site apps/site

RUN --mount=type=cache,id=cargo-registry,target=/root/.cargo/registry \
	--mount=type=cache,id=cargo-git,target=/root/.cargo/git \
	--mount=type=cache,id=cargo-target-root,target=/app/target \
	--mount=type=cache,id=cargo-target-site,target=/app/apps/site/server/target \
	mise run js:build \
	&& node apps/site/scripts/gen-docs-index.ts \
	&& (cd apps/site && cargo run --locked --manifest-path ../../Cargo.toml --bin kelvac -- build) \
	&& pnpm --dir apps/site/web exec vite build \
	&& cargo build --release --locked --manifest-path apps/site/server/Cargo.toml \
	&& mkdir -p /out \
	&& cp apps/site/server/target/release/kelva-site /out/kelva-site

FROM gcr.io/distroless/cc-debian12:nonroot AS runtime

COPY --from=builder /out/kelva-site /kelva-site

ENV HOST=0.0.0.0
ENV PORT=8080

EXPOSE 8080

ENTRYPOINT ["/kelva-site"]
