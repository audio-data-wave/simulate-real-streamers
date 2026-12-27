# STAGE 1: BASE (chef)
FROM rust:1.100.1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS chef

# Values are set in docker-compose.yml (build.args)
ARG CARGO_BUILD_JOBS=2
ARG CARGO_PROFILE_RELEASE_CODEGEN_UNITS=2

# cmake: builds the bundled libopus (audiopus_sys)
RUN apt-get update && apt-get install -y \
    cmake \
    && rm -rf /var/lib/apt/lists/*

RUN cargo install cargo-chef

WORKDIR /app


# 2. PLAN (dependency graph)
FROM chef AS planner

COPY Cargo.toml Cargo.lock ./
COPY src ./src

RUN cargo chef prepare --recipe-path recipe.json


# 3. BUILD DEPS (heavy cache layer)
FROM chef AS builder

COPY --from=planner /app/recipe.json recipe.json

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo chef cook --release --recipe-path recipe.json


# 4. FINAL BUILD
COPY Cargo.toml Cargo.lock ./
COPY src ./src

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --release && \
    cp target/release/sim-audio-opus-streamer /app/sim-audio-opus-streamer


# 5. RUNTIME (on glibc)
FROM debian:bookworm-20261218-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c

RUN apt-get update && apt-get install -y \
    ca-certificates \
    curl \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=builder /app/sim-audio-opus-streamer .

# No EXPOSE: the streamer only opens outgoing connections
CMD ["./sim-audio-opus-streamer"]
