# syntax=docker/dockerfile:1
# Vane — multi-stage Linux build (docs/architecture.md).
#
# Build stage: official Rust image; `rust-toolchain.toml` pins 1.98.1 and the
# image's rustup installs it on first use. Runtime stage: Debian slim — the
# binary links rustls (webpki-roots) and never touches the system OpenSSL.
# `--locked` keeps Cargo.lock the single source of dependency truth.

FROM node:24-bookworm-slim AS web
WORKDIR /src/web
COPY web/package*.json ./
RUN npm ci --ignore-scripts
COPY web ./
RUN npm run typecheck && npm run lint && npm run build

FROM rust:1-bookworm AS build
WORKDIR /src
# Version probe fails fast if the pinned toolchain cannot be installed.
COPY rust-toolchain.toml ./
RUN rustc --version && cargo --version
COPY Cargo.toml Cargo.lock clippy.toml ./
COPY crates ./crates
COPY --from=web /src/web/dist ./web/dist
# .git is excluded from the context. Supply a verified SHA for release images.
ARG VANE_BUILD_REVISION=unknown
ENV VANE_BUILD_REVISION=${VANE_BUILD_REVISION}
ARG TARGETARCH
# BuildKit cache mount keeps compiled dependencies across rebuilds.
RUN --mount=type=cache,id=vane-target-${TARGETARCH},target=/src/target,sharing=locked \
    cargo build --release --locked -p vane-server --bin vane \
    && cp /src/target/release/vane /usr/local/bin/vane

FROM debian:bookworm-slim AS runtime
ARG VANE_BUILD_REVISION=unknown
ARG VANE_IMAGE_SOURCE=https://github.com/JuneRat/vane
LABEL org.opencontainers.image.source=${VANE_IMAGE_SOURCE} \
      org.opencontainers.image.revision=${VANE_BUILD_REVISION}
RUN useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin vane && command -v setpriv
COPY --chmod=755 deploy/nas/entrypoint.sh /usr/local/bin/vane-entry
COPY --from=build /usr/local/bin/vane /usr/local/bin/vane
ENV VANE_DATA_DIR=/data \
    VANE_PROXY_LISTEN=0.0.0.0:19797 \
    VANE_ADMIN_LISTEN=0.0.0.0:19799 \
    VANE_INTERNAL_BASE=http://vane:19799 \
    PUID=1000 \
    PGID=1000 \
    UMASK=022
RUN mkdir -p /data && chown 1000:1000 /data
VOLUME /data
# :19797 reverse proxy (8097 in source compose), :19799 Admin UI + LAN /p/ resolver.
STOPSIGNAL SIGTERM
EXPOSE 19797 19799 8097
# Uses the binary itself: no curl/wget in the slim image.
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["vane", "healthcheck", "--url", "http://127.0.0.1:19799/healthz"]
ENTRYPOINT ["vane-entry"]
CMD ["all"]
