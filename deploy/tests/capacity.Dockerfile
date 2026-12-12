# Offline capacity fixture only. Build from a verified source snapshot.
FROM node:24-bookworm-slim AS web
WORKDIR /src/web
COPY web/package*.json ./
RUN npm ci --ignore-scripts
COPY web ./
RUN npm run typecheck && npm run lint && npm run build

FROM rust:1-bookworm AS build
WORKDIR /src
COPY rust-toolchain.toml Cargo.toml Cargo.lock clippy.toml ./
COPY crates ./crates
COPY --from=web /src/web/dist ./web/dist
ARG VANE_BUILD_REVISION
ENV VANE_BUILD_REVISION=${VANE_BUILD_REVISION}
ARG TARGETARCH
RUN --mount=type=cache,id=vane-target-${TARGETARCH},target=/src/target,sharing=locked \
    cargo test --release --locked -p vane-server --features capacity-tests --test capacity --no-run --message-format=json > /tmp/artifacts.json \
    && test "$(sed -n '/"name":"capacity"/s/.*"executable":"\([^"]*\)".*/\1/p' /tmp/artifacts.json | wc -l)" -eq 1 \
    && cp "$(sed -n '/"name":"capacity"/s/.*"executable":"\([^"]*\)".*/\1/p' /tmp/artifacts.json)" /usr/local/bin/vane-capacity \
    && cp /src/target/release/vane /usr/local/bin/vane

FROM debian:bookworm-slim
ARG VANE_BUILD_REVISION
LABEL org.opencontainers.image.revision=${VANE_BUILD_REVISION}
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates procps \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /tmp --shell /usr/sbin/nologin vane
COPY --from=build /usr/local/bin/vane-capacity /usr/local/bin/vane-capacity
# CARGO_BIN_EXE_vane in the test artifact names this absolute build path.
COPY --from=build /usr/local/bin/vane /src/target/release/vane
USER vane
ENTRYPOINT ["/usr/local/bin/vane-capacity"]
CMD ["offline_capacity", "--ignored", "--exact", "--nocapture"]
