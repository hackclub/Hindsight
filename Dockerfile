# hindsight-server. Built and published to ghcr.io by .github/workflows/server-image.yml;
# see deploy/README.md to run it.
#
#   docker build -t hindsight-server .

# The docs site (docs/, built with Blume). It ends up in website/docs, so the server serves it
# at /docs along with the rest of the website.
FROM node:24-bookworm-slim AS docs
WORKDIR /docs
COPY docs/package.json docs/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY docs/ ./
RUN npm run docs:build

FROM rust:1-bookworm AS build
# aws-lc-sys (rustls' crypto) may need cmake to build.
RUN apt-get update && apt-get install -y --no-install-recommends cmake \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
COPY --from=docs /docs/dist website/docs
# Build with the image's toolchain; the toolchain file only adds rustfmt and clippy.
RUN rm -f rust-toolchain.toml
# The workspace aborts on a panic, which suits the apps. Here it would end every request in flight
# instead of the one that panicked.
ENV CARGO_PROFILE_RELEASE_PANIC=unwind
# Nor does its size matter here, as it does for the apps people download.
ENV CARGO_PROFILE_RELEASE_OPT_LEVEL=3
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p hindsight-server \
    && cp target/release/hindsight-server /hindsight-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home hindsight
COPY --from=build /hindsight-server /usr/local/bin/hindsight-server
USER hindsight
ENV BIND_ADDR=0.0.0.0:8080 \
    RUST_LOG=hindsight_server=info,tower_http=info
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/health || exit 1
ENTRYPOINT ["hindsight-server"]
