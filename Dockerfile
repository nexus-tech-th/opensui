# syntax=docker/dockerfile:1

FROM node:22-bookworm-slim AS web-builder
WORKDIR /app

RUN npm install --global pnpm@10.13.1

COPY apps/web-ui/package.json apps/web-ui/pnpm-lock.yaml ./apps/web-ui/
RUN pnpm --dir apps/web-ui install --frozen-lockfile

COPY apps/web-ui ./apps/web-ui
RUN pnpm --dir apps/web-ui build

FROM rust:1-bookworm AS rust-builder
WORKDIR /app

COPY rust-toolchain.toml ./
RUN set -eu; \
    channel=$(sed -n -E 's/^channel *= *"([^"]+)".*/\1/p' rust-toolchain.toml); \
    test -n "$channel"; \
    rustup toolchain install "$channel" --profile minimal --component rustfmt,clippy --no-self-update; \
    rustup default "$channel"; \
    rustc --version; \
    cargo --version

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY --from=web-builder /app/apps/web-ui/dist ./apps/web-ui/dist

RUN cargo build --release --locked --bin opensui --features embed-web-ui

FROM debian:bookworm-slim AS runtime

LABEL org.opencontainers.image.title="OpenSUI" \
      org.opencontainers.image.description="The open, secure control plane for persistent autonomous software organizations" \
      org.opencontainers.image.source="https://github.com/nexus-tech-th/opensui" \
      org.opencontainers.image.licenses="MIT"

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        bubblewrap \
        ca-certificates \
        curl \
        git \
    && rm -rf /var/lib/apt/lists/*

RUN groupadd --gid 10001 opensui \
    && useradd --uid 10001 --gid 10001 --create-home --home-dir /home/opensui --shell /usr/sbin/nologin opensui

COPY --from=rust-builder /app/target/release/opensui /usr/local/bin/opensui
RUN chmod 0755 /usr/local/bin/opensui \
    && mkdir -p /data \
    && chown opensui:opensui /data \
    && chmod 0700 /data

ENV OPENSUI_DATA_DIR=/data \
    HOME=/home/opensui \
    TMPDIR=/tmp

EXPOSE 4310

HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD curl -fsS http://127.0.0.1:4310/health || exit 1

USER opensui
ENTRYPOINT ["/usr/local/bin/opensui"]
CMD ["serve", "--bind", "127.0.0.1:4310"]
