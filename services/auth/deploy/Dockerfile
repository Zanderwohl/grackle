# check=skip=SecretsUsedInArgOrEnv
# (Docker flags any ENV whose name contains AUTH; these hold an address and a path.)
# The auth service. Build from the repository root:
#
#     docker build -f services/auth/deploy/Dockerfile -t grackle-auth .
#
# The game's sources are copied only because the workspace's root package must be readable for
# cargo to resolve the workspace; nothing of the game is compiled.
FROM rust:1-bookworm AS build
# `--build-arg PROFILE=dev` for a quick unoptimized image to try the Dockerfile with.
ARG PROFILE=release
WORKDIR /build
COPY Cargo.toml Cargo.lock build.rs ./
COPY .cargo .cargo
COPY src src
COPY crates crates
COPY web/static/grackle.css web/static/grackle.css
COPY web/static/fonts web/static/fonts
COPY services/auth services/auth
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    cargo build --locked --profile "$PROFILE" -p grackle_auth \
    && cp "target/$([ "$PROFILE" = dev ] && echo debug || echo "$PROFILE")/grackle_auth" /grackle_auth

FROM debian:bookworm-slim
# Google's token endpoint is reached over TLS, checked against the system's roots.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data auth \
    && mkdir /data && chown auth /data
COPY --from=build /grackle_auth /usr/local/bin/grackle_auth
COPY web/static/fonts/*-LICENSE.txt /usr/share/doc/grackle-auth/
USER auth
WORKDIR /data
ENV AUTH_LISTEN=0.0.0.0:8080 \
    AUTH_DATABASE=/data/auth.sqlite3
VOLUME /data
EXPOSE 8080
STOPSIGNAL SIGTERM
ENTRYPOINT ["grackle_auth"]
