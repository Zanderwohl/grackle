# A dedicated Grackle server. Build from the repository root:
#
#     docker build -f deploy/Dockerfile -t grackle-server .
#
# The release profile: with the crate itself unoptimized a server misses ticks during play.
FROM rust:1-bookworm AS build
RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config libasound2-dev libudev-dev libwayland-dev libxkbcommon-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY Cargo.toml Cargo.lock build.rs ./
COPY .cargo .cargo
COPY crates crates
COPY services services
COPY src src
# The humanoid rig and a few defaults are compiled in from the default pack.
COPY assets/default assets/default
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    cargo build --locked --release --bin grackle_server \
    && cp target/release/grackle_server /grackle_server

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libasound2 libudev1 \
    && rm -rf /var/lib/apt/lists/*
# The packs are read from the working directory. The image carries the default pack, and a
# volume mounted at /srv/grackle/assets (read-only) replaces it, shared by any number of servers.
WORKDIR /srv/grackle
COPY --from=build /grackle_server /usr/local/bin/grackle_server
COPY assets/default assets/default
COPY deploy/server-config.toml server-config.toml
# cache/, logs/ and downloads/: one volume per server.
ENV GRACKLE_WRITE_DIR=/data
VOLUME /data
EXPOSE 27100/udp
STOPSIGNAL SIGTERM
ENTRYPOINT ["grackle_server"]
