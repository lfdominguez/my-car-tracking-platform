# syntax=docker/dockerfile:1

# -----------------------------------------------------------------------------
# Stage 1: build Leptos CSR SPA (trunk + wasm32)
# -----------------------------------------------------------------------------
FROM rust:1-bookworm AS web-builder

RUN rustup target add wasm32-unknown-unknown

# Prefer a release binary over `cargo install` (much faster in CI). Checksums are
# pinned here, not fetched next to the tarballs, so a tampered release cannot vouch
# for itself. Bump the version and both checksums together.
ARG TRUNK_VERSION=0.21.14
ARG TRUNK_SHA256_AMD64=f2b4680cd239693a646a2795e4633c625328d7b2a044fbe749fa3a2fe9e7036b
ARG TRUNK_SHA256_ARM64=b1d8e60e454f7fc182d9a4d95d1506ffbae947d8ba90f8f6f02da93b60f980f9
ARG TARGETARCH
RUN case "${TARGETARCH}" in \
      amd64) trunk_arch=x86_64; trunk_sha="${TRUNK_SHA256_AMD64}" ;; \
      arm64) trunk_arch=aarch64; trunk_sha="${TRUNK_SHA256_ARM64}" ;; \
      *) echo "Unsupported TARGETARCH: ${TARGETARCH}" >&2; exit 1 ;; \
    esac \
 && curl -fsSL -o /tmp/trunk.tar.gz \
      "https://github.com/trunk-rs/trunk/releases/download/v${TRUNK_VERSION}/trunk-${trunk_arch}-unknown-linux-gnu.tar.gz" \
 && echo "${trunk_sha}  /tmp/trunk.tar.gz" | sha256sum -c - \
 && tar -xzf /tmp/trunk.tar.gz -C /usr/local/bin \
 && rm /tmp/trunk.tar.gz \
 && trunk --version

WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY scripts/verify-web-dist-sri.sh /app/scripts/verify-web-dist-sri.sh
RUN chmod +x /app/scripts/verify-web-dist-sri.sh

WORKDIR /app/crates/web
RUN trunk build --release \
 && test -f dist/qrcode.min.js \
 && grep -q 'src="/qrcode.min.js"' dist/index.html \
 && /app/scripts/verify-web-dist-sri.sh /app/crates/web/dist

# -----------------------------------------------------------------------------
# Stage 2: build Axum server binary
# -----------------------------------------------------------------------------
FROM rust:1-bookworm AS server-builder

WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY migrations ./migrations

RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,target=/app/target,sharing=locked \
    cargo build --release -p server \
 && cp /app/target/release/server /app/server

# -----------------------------------------------------------------------------
# Stage 3: runtime image
# -----------------------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --create-home --home-dir /home/app --shell /usr/sbin/nologin app

WORKDIR /app

COPY --from=server-builder /app/server /app/server
COPY --from=web-builder /app/crates/web/dist /app/web/dist

RUN mkdir -p /app/data/uploads \
 && chown -R app:app /app

USER app

ENV RUST_LOG=info,tower_http=info \
    LISTEN_ADDR=0.0.0.0:8080 \
    WEB_DIST=/app/web/dist \
    UPLOAD_DIR=/app/data/uploads

EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
  CMD ["/app/server", "healthcheck"]

ENTRYPOINT ["/app/server"]
