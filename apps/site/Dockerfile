# syntax=docker/dockerfile:1

FROM debian:bookworm-slim AS builder

RUN apt-get update \
	&& apt-get install -y --no-install-recommends ca-certificates curl git build-essential musl-tools pkg-config \
	&& rm -rf /var/lib/apt/lists/*

COPY --from=ghcr.io/jdx/mise:2026.12.3-debian /usr/local/bin/mise /usr/local/bin/mise

WORKDIR /app

ENV PATH="/root/.local/share/mise/shims:/root/.local/bin:${PATH}"
ENV pnpm_config_store_dir="/root/.local/share/pnpm/store"

COPY mise.toml rust-toolchain.toml ./
COPY .mise .mise
RUN mise trust /app/mise.toml \
	&& mise install \
	&& rustup target add x86_64-unknown-linux-musl

COPY package.json pnpm-workspace.yaml pnpm-lock.yaml ./
COPY packages/core/package.json packages/core/package.json
COPY packages/kelvac/package.json packages/kelvac/package.json
COPY packages/create-kelva/package.json packages/create-kelva/package.json
COPY packages/vite/package.json packages/vite/package.json
COPY packages/router/package.json packages/router/package.json
COPY apps/site/web/package.json apps/site/web/package.json
RUN --mount=type=cache,id=pnpm-store,target=/root/.local/share/pnpm/store \
	pnpm install --frozen-lockfile

ENV CC_x86_64_unknown_linux_musl="musl-gcc"
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=+crt-static"

COPY Cargo.toml Cargo.lock tsconfig.base.json tsconfig.json ./
COPY crates crates
COPY packages packages
COPY apps/site/server/Cargo.toml apps/site/server/Cargo.lock apps/site/server/

RUN mise run js:build \
	&& cargo build --locked --manifest-path Cargo.toml --bin kelvac \
	&& mkdir -p apps/site/server/src \
	&& echo "fn main() {}" > apps/site/server/src/main.rs \
	&& cargo build --release --locked --target x86_64-unknown-linux-musl --manifest-path apps/site/server/Cargo.toml \
	&& rm -rf apps/site/server/src

COPY apps/site apps/site

RUN node apps/site/scripts/gen-docs-index.ts \
	&& (cd apps/site && ../../target/debug/kelvac build) \
	&& pnpm --dir apps/site/web exec vite build \
	&& touch apps/site/server/src/main.rs \
	&& cargo build --release --locked --target x86_64-unknown-linux-musl --manifest-path apps/site/server/Cargo.toml \
	&& mkdir -p /out \
	&& cp apps/site/server/target/x86_64-unknown-linux-musl/release/kelva-site /out/kelva-site \
	&& if readelf -l /out/kelva-site | grep -q INTERP; then readelf -l /out/kelva-site; exit 1; fi

FROM scratch AS runtime

COPY --from=builder --chmod=0555 /out/kelva-site /kelva-site

ENV HOST=0.0.0.0
ENV PORT=8080

EXPOSE 8080

USER 65532:65532

ENTRYPOINT ["/kelva-site"]
